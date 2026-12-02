// SPDX-License-Identifier: MIT OR Apache-2.0
//! Host UEFI FMP Capsule-on-Disk builder and RO/A(/B) flash layout packer.
//!
//! Produces standard UEFI 2.10 FMP capsules (`EFI_CAPSULE_HEADER` ->
//! `EFI_FIRMWARE_MANAGEMENT_CAPSULE_HEADER` -> v3 image header ->
//! `EFI_FIRMWARE_IMAGE_AUTHENTICATION` (PKCS#7) -> `MSS1` payload header ->
//! padded RW FFS slot image + RMAP manifest `"RW_SLOT\n"`), compatible with
//! `fwupd`/LVFS and CrabEFI's `efi/capsule/apply.rs`.

use fstart_ffs::root::{ROOT_SIZE, Root};
use fstart_ffs::slot_state::{
    ERASED_BYTE, SECTOR_SIZE, Slot, SlotExtent, SlotLayout, SlotStateRecord,
};
use serde::{Deserialize, Serialize};
use zerocopy::byteorder::{LE, U16, U32, U64};
use zerocopy::{Immutable, IntoBytes, KnownLayout, Unaligned};

/// Serde-serializable mirror of [`SlotLayout`] for [`crate::build_plan::BuildPlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AbSlotLayout {
    RoA {
        state_sector_0: u32,
        state_sector_1: u32,
        slot_a_offset: u32,
        slot_a_size: u32,
    },
    RoAB {
        state_sector_0: u32,
        state_sector_1: u32,
        slot_a_offset: u32,
        slot_a_size: u32,
        slot_b_offset: u32,
        slot_b_size: u32,
    },
}

impl AbSlotLayout {
    pub const fn to_slot_layout(self) -> SlotLayout {
        match self {
            Self::RoA {
                state_sector_0,
                state_sector_1,
                slot_a_offset,
                slot_a_size,
            } => SlotLayout::RoA {
                state_sector_0,
                state_sector_1,
                slot_a: SlotExtent {
                    offset: slot_a_offset,
                    size: slot_a_size,
                },
            },
            Self::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a_offset,
                slot_a_size,
                slot_b_offset,
                slot_b_size,
            } => SlotLayout::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a: SlotExtent {
                    offset: slot_a_offset,
                    size: slot_a_size,
                },
                slot_b: SlotExtent {
                    offset: slot_b_offset,
                    size: slot_b_size,
                },
            },
        }
    }

    pub const fn from_slot_layout(layout: SlotLayout) -> Self {
        match layout {
            SlotLayout::RoA {
                state_sector_0,
                state_sector_1,
                slot_a,
            } => Self::RoA {
                state_sector_0,
                state_sector_1,
                slot_a_offset: slot_a.offset,
                slot_a_size: slot_a.size,
            },
            SlotLayout::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a,
                slot_b,
            } => Self::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a_offset: slot_a.offset,
                slot_a_size: slot_a.size,
                slot_b_offset: slot_b.offset,
                slot_b_size: slot_b.size,
            },
        }
    }

    /// Flash offset of `Slot::A` in bytes.
    pub const fn slot_a_offset(self) -> u32 {
        match self {
            Self::RoA { slot_a_offset, .. } | Self::RoAB { slot_a_offset, .. } => slot_a_offset,
        }
    }

    /// Size of each RW slot in bytes (`Slot::A` extent size; equal to `Slot::B` in valid `RoAB`).
    pub const fn rw_slot_size(self) -> u32 {
        match self {
            Self::RoA { slot_a_size, .. } | Self::RoAB { slot_a_size, .. } => slot_a_size,
        }
    }

    /// Validate that all `SLOT_STATE` sectors and RW slots satisfy [`SlotLayout::validate`]
    /// and lie strictly within `[min_offset, max_offset)`.
    pub fn validate_within(self, min_offset: u32, max_offset: u32) -> Result<(), String> {
        let layout = self.to_slot_layout();
        layout
            .validate(max_offset)
            .map_err(|e| format!("invalid A/B slot layout: {e:?}"))?;
        let starts: &[u32] = match self {
            Self::RoA {
                state_sector_0,
                state_sector_1,
                slot_a_offset,
                ..
            } => &[state_sector_0, state_sector_1, slot_a_offset],
            Self::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a_offset,
                slot_b_offset,
                ..
            } => &[state_sector_0, state_sector_1, slot_a_offset, slot_b_offset],
        };
        if starts.iter().any(|&start| start < min_offset) {
            return Err(format!(
                "A/B slot layout overlaps reserved prefix below {min_offset:#x}"
            ));
        }
        Ok(())
    }

    /// Authenticate a signed RW FFS slot image's `Root` against a finalized RO `TrustBlock`.
    pub fn verify_rw_root_against_trust(
        trust_bytes: &[u8; fstart_core::ffs::trust::TRUST_SIZE],
        rw_ffs: &[u8],
    ) -> Result<(), String> {
        let trust = fstart_core::ffs::trust::TrustBlock::parse(trust_bytes)
            .filter(|t| t.key_count.get() > 0)
            .ok_or("invalid or empty TrustBlock from FFS step")?;
        if rw_ffs.len() < ROOT_SIZE {
            return Err("RW FFS image smaller than Root".into());
        }
        let policy = fstart_ffs::root::RootPolicy {
            image_family: trust.image_family,
            minimum_security_version: trust.minimum_security_version.get(),
            image_size: rw_ffs.len() as u64,
            // Matches `fstart_stage::directory::MAX_DIRECTORY_SIZE`.
            max_directory_size: 64 * 1024,
            keys: trust.valid_keys(),
        };
        fstart_ffs::root::authenticate_root(&policy, &rw_ffs[..ROOT_SIZE])
            .map_err(|e| format!("RW slot Root failed RO TrustBlock auth: {e:?}"))?;
        Ok(())
    }
}

/// `EFI_FIRMWARE_MANAGEMENT_CAPSULE_ID_GUID` (6DCBD5ED-E82D-4C44-BDA1-7194199AD92A).
pub const EFI_FMP_CAPSULE_GUID: [u8; 16] = [
    0xed, 0xd5, 0xcb, 0x6d, 0x2d, 0xe8, 0x44, 0x4c, 0xbd, 0xa1, 0x71, 0x94, 0x19, 0x9a, 0xd9, 0x2a,
];

/// `EFI_CERT_TYPE_PKCS7_GUID` (4AAFD29D-68DF-49EE-8AA9-347D375665A7).
pub const EFI_CERT_TYPE_PKCS7_GUID: [u8; 16] = [
    0x9d, 0xd2, 0xaf, 0x4a, 0xdf, 0x68, 0xee, 0x49, 0x8a, 0xa9, 0x34, 0x7d, 0x37, 0x56, 0x65, 0xa7,
];

pub const CAPSULE_FLAGS_PERSIST_ACROSS_RESET: u32 = 0x0001_0000;
const WIN_CERT_REVISION_2: u16 = 0x0200;
const WIN_CERT_TYPE_EFI_GUID: u16 = 0x0ef1;
const FMP_PAYLOAD_MAGIC: [u8; 4] = *b"MSS1";

#[derive(Clone, Copy, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct EfiCapsuleHeaderWire {
    capsule_guid: [u8; 16],
    header_size: U32<LE>,
    flags: U32<LE>,
    capsule_image_size: U32<LE>,
}

#[derive(Clone, Copy, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct FmpCapsuleHeaderWire {
    version: U32<LE>,
    embedded_driver_count: U16<LE>,
    payload_item_count: U16<LE>,
    item_offset_0: U64<LE>,
}

#[derive(Clone, Copy, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct FmpImageHeaderV3Wire {
    version: U32<LE>,
    update_image_type_id: [u8; 16],
    update_image_index: u8,
    reserved: [u8; 3],
    update_image_size: U32<LE>,
    update_vendor_code_size: U32<LE>,
    update_hardware_instance: U64<LE>,
    image_capsule_support: U64<LE>,
}

#[derive(Clone, Copy, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct FmpAuthHeaderWire {
    monotonic_count: U64<LE>,
    dw_length: U32<LE>,
    w_revision: U16<LE>,
    w_certificate_type: U16<LE>,
    cert_type: [u8; 16],
}

#[derive(Clone, Copy, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct FmpPayloadHeaderWire {
    signature: [u8; 4],
    header_size: U32<LE>,
    fw_version: U32<LE>,
    lowest_supported_version: U32<LE>,
}

const _: () = assert!(core::mem::size_of::<EfiCapsuleHeaderWire>() == 28);
const _: () = assert!(core::mem::size_of::<FmpCapsuleHeaderWire>() == 16);
const _: () = assert!(core::mem::size_of::<FmpImageHeaderV3Wire>() == 48);
const _: () = assert!(core::mem::size_of::<FmpAuthHeaderWire>() == 32);
const _: () = assert!(core::mem::size_of::<FmpPayloadHeaderWire>() == 16);

/// Inputs for building a signed UEFI FMP capsule wrapping one RW FFS slot image.
///
/// The ESRT `fw_version` is derived directly from the signed `Root` at byte 0
/// of `rw_slot_image`, so outer FMP metadata and inner Ed25519 `Root` cannot
/// drift.
pub struct CapsuleSpec<'a> {
    /// Stable board/product ESRT system-firmware class GUID (16 bytes, UEFI mixed-endian).
    pub fw_class_guid: [u8; 16],
    /// Lowest supported ESRT `u32` version advertised in the FMP `MSS1` header.
    pub lowest_supported_version: u32,
    /// `EFI_FIRMWARE_IMAGE_AUTHENTICATION.MonotonicCount`.
    pub monotonic_count: u64,
    /// RMAP region name(s), newline-separated (typically `"RW_SLOT\n"`).
    pub rmap_manifest: &'a str,
    /// Target slot size in bytes; `rw_slot_image` is padded with `0xFF` to
    /// this exact size so CrabEFI's whole-region check succeeds.
    pub slot_size: usize,
    /// Self-contained RW FFS slot image bytes (starting with its 512-byte `Root`).
    pub rw_slot_image: &'a [u8],
}

/// Construct the authenticated FMP payload bytes (`MSS1` header + padded
/// `rw_slot_image` + RMAP manifest + manifest length) and the exact buffer
/// signed by PKCS#7 (`payload || monotonic_count.to_le_bytes()`).
pub fn build_fmp_payload_to_sign(spec: &CapsuleSpec<'_>) -> Result<(Vec<u8>, Vec<u8>), String> {
    if spec.rw_slot_image.len() < ROOT_SIZE {
        return Err("RW slot image smaller than 512-byte Root".into());
    }
    if spec.rw_slot_image.len() > spec.slot_size || !spec.slot_size.is_multiple_of(SECTOR_SIZE) {
        return Err("RW slot image exceeds or is misaligned with slot_size".into());
    }
    let root = Root::parse(&spec.rw_slot_image[..ROOT_SIZE])
        .map_err(|e| format!("invalid RW Root in capsule image: {e:?}"))?;

    let manifest_bytes = spec.rmap_manifest.as_bytes();
    let manifest_len =
        u32::try_from(manifest_bytes.len()).map_err(|_| "RMAP manifest exceeds u32")?;

    let hdr = FmpPayloadHeaderWire {
        signature: FMP_PAYLOAD_MAGIC,
        header_size: U32::new(core::mem::size_of::<FmpPayloadHeaderWire>() as u32),
        fw_version: U32::new(root.fw_version),
        lowest_supported_version: U32::new(spec.lowest_supported_version),
    };

    let mut payload = Vec::with_capacity(
        core::mem::size_of::<FmpPayloadHeaderWire>() + spec.slot_size + manifest_bytes.len() + 4,
    );
    payload.extend_from_slice(hdr.as_bytes());
    payload.extend_from_slice(spec.rw_slot_image);
    payload.resize(
        core::mem::size_of::<FmpPayloadHeaderWire>() + spec.slot_size,
        ERASED_BYTE,
    );
    payload.extend_from_slice(manifest_bytes);
    payload.extend_from_slice(&manifest_len.to_le_bytes());

    let mut signed_buf = Vec::with_capacity(payload.len() + 8);
    signed_buf.extend_from_slice(&payload);
    signed_buf.extend_from_slice(&spec.monotonic_count.to_le_bytes());
    Ok((payload, signed_buf))
}

/// Assemble a complete UEFI 2.10 FMP `.cap` binary from `spec` and a DER
/// PKCS#7 detached signature over `build_fmp_payload_to_sign(spec)?.1`.
pub fn assemble_fmp_capsule(spec: &CapsuleSpec<'_>, pkcs7_der: &[u8]) -> Result<Vec<u8>, String> {
    let (payload, _) = build_fmp_payload_to_sign(spec)?;

    let win_cert_len = u32::try_from(4 + 2 + 2 + 16 + pkcs7_der.len())
        .map_err(|_| "PKCS#7 signature exceeds u32")?;
    let auth_len = 8u32
        .checked_add(win_cert_len)
        .ok_or("auth header length overflow")?;
    let update_image_size = auth_len
        .checked_add(u32::try_from(payload.len()).map_err(|_| "payload exceeds u32")?)
        .ok_or("update image size overflow")?;

    let cap_hdr_sz = core::mem::size_of::<EfiCapsuleHeaderWire>() as u32;
    let fmp_hdr_sz = core::mem::size_of::<FmpCapsuleHeaderWire>() as u32;
    let img_hdr_sz = core::mem::size_of::<FmpImageHeaderV3Wire>() as u32;
    let total_size = cap_hdr_sz
        .checked_add(fmp_hdr_sz)
        .and_then(|v| v.checked_add(img_hdr_sz))
        .and_then(|v| v.checked_add(update_image_size))
        .ok_or("capsule size overflow")?;

    let cap_hdr = EfiCapsuleHeaderWire {
        capsule_guid: EFI_FMP_CAPSULE_GUID,
        header_size: U32::new(cap_hdr_sz),
        flags: U32::new(CAPSULE_FLAGS_PERSIST_ACROSS_RESET),
        capsule_image_size: U32::new(total_size),
    };
    let fmp_hdr = FmpCapsuleHeaderWire {
        version: U32::new(1),
        embedded_driver_count: U16::new(0),
        payload_item_count: U16::new(1),
        item_offset_0: U64::new(u64::from(fmp_hdr_sz)),
    };
    let img_hdr = FmpImageHeaderV3Wire {
        version: U32::new(3),
        update_image_type_id: spec.fw_class_guid,
        update_image_index: 1,
        reserved: [0; 3],
        update_image_size: U32::new(update_image_size),
        update_vendor_code_size: U32::new(0),
        update_hardware_instance: U64::new(0),
        // UEFI 2.10 Table 23.8: bit 0 = CAPSULE_SUPPORT_AUTHENTICATION.
        image_capsule_support: U64::new(1),
    };
    let auth_hdr = FmpAuthHeaderWire {
        monotonic_count: U64::new(spec.monotonic_count),
        dw_length: U32::new(win_cert_len),
        w_revision: U16::new(WIN_CERT_REVISION_2),
        w_certificate_type: U16::new(WIN_CERT_TYPE_EFI_GUID),
        cert_type: EFI_CERT_TYPE_PKCS7_GUID,
    };

    let mut out = Vec::with_capacity(total_size as usize);
    out.extend_from_slice(cap_hdr.as_bytes());
    out.extend_from_slice(fmp_hdr.as_bytes());
    out.extend_from_slice(img_hdr.as_bytes());
    out.extend_from_slice(auth_hdr.as_bytes());
    out.extend_from_slice(pkcs7_der);
    out.extend_from_slice(&payload);

    debug_assert_eq!(out.len(), total_size as usize);
    Ok(out)
}

/// `EFI_GLOBAL_VARIABLE_GUID` (`8BE4DF61-93CA-11D2-AA0D-00E098032B8C`, UEFI mixed-endian).
pub const EFI_GLOBAL_VARIABLE_GUID: [u8; 16] = [
    0x61, 0xdf, 0xe4, 0x8b, 0xca, 0x93, 0xd2, 0x11, 0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c,
];

/// `EFI_OS_INDICATIONS_FILE_CAPSULE_DELIVERY_SUPPORTED` (UEFI 2.10 §8.5.4).
pub const EFI_OS_INDICATIONS_FILE_CAPSULE_DELIVERY_SUPPORTED: u64 = 0x0000_0000_0000_0004;

/// Build and PKCS#7-sign a complete UEFI 2.10 FMP `.cap` binary using the
/// pure-Rust RSA-SHA256 signer ([`crate::pkcs7_sign`]).
pub fn sign_fmp_capsule(
    spec: &CapsuleSpec<'_>,
    key: &crate::pkcs7_sign::RsaPrivateKey,
    cert_der: &[u8],
) -> Result<Vec<u8>, String> {
    let (_, signed_buf) = build_fmp_payload_to_sign(spec)?;
    let pkcs7_der = key.sign_pkcs7_detached_sha256(cert_der, &signed_buf)?;
    assemble_fmp_capsule(spec, &pkcs7_der)
}

/// Build an EDK2 authenticated variable store of `size` bytes (4 KiB multiple)
/// seeded with `OsIndications = EFI_OS_INDICATIONS_FILE_CAPSULE_DELIVERY_SUPPORTED`
/// so CrabEFI scans `\EFI\UpdateCapsule\` on the next boot.
pub fn seed_os_indications_varstore(size: usize) -> Result<Vec<u8>, String> {
    use fstart_options::varstore::{Variable, store};
    let var = Variable {
        guid: EFI_GLOBAL_VARIABLE_GUID,
        name: "OsIndications",
        attributes: Variable::ATTRIBUTES,
        data: EFI_OS_INDICATIONS_FILE_CAPSULE_DELIVERY_SUPPORTED
            .to_le_bytes()
            .to_vec(),
    };
    store(size, &[var])
        .ok_or_else(|| format!("failed to build {size:#x}-byte NVRAM variable store"))
}

/// Populate `SLOT_STATE_0`, `SLOT_STATE_1`, `RW_A`, and (in RO/A/B) `RW_B`
/// inside a full flash image buffer using one self-contained RW FFS image.
///
/// Validates `layout` against `flash.len()` and derives `fw_version` and
/// `security_version` directly from the `Root` at byte 0 of `rw_slot_image`.
pub fn populate_rw_slots(
    flash: &mut [u8],
    layout: SlotLayout,
    rw_slot_image: &[u8],
) -> Result<(), String> {
    let capacity = u32::try_from(flash.len()).map_err(|_| "flash exceeds u32")?;
    layout
        .validate(capacity)
        .map_err(|e| format!("invalid slot layout: {e:?}"))?;
    if rw_slot_image.len() < ROOT_SIZE {
        return Err("RW slot image smaller than 512-byte Root".into());
    }
    let root =
        Root::parse(&rw_slot_image[..ROOT_SIZE]).map_err(|e| format!("invalid RW Root: {e:?}"))?;
    for slot in [Slot::A, Slot::B] {
        if let Some(ext) = layout.extent(slot)
            && rw_slot_image.len() > ext.size as usize
        {
            return Err(format!(
                "RW image ({} bytes) exceeds {:?} slot size ({} bytes)",
                rw_slot_image.len(),
                slot,
                ext.size
            ));
        }
    }

    let root_digest = fstart_crypto::digest::hash_sha256(&rw_slot_image[..ROOT_SIZE]);
    let (s0, s1) = layout.state_sectors();
    for sector in [s0, s1] {
        let start = sector as usize;
        flash[start..start + SECTOR_SIZE].fill(ERASED_BYTE);
    }

    let fallback = if layout.is_ab() {
        Slot::B
    } else {
        Slot::Recovery
    };
    let initial = SlotStateRecord::initial(
        Slot::A,
        fallback,
        root.fw_version,
        root.security_version,
        &root_digest,
    );
    let encoded = initial.encode();
    flash[s0 as usize..s0 as usize + encoded.len()].copy_from_slice(&encoded);

    for slot in [Slot::A, Slot::B] {
        let Some(ext) = layout.extent(slot) else {
            continue;
        };
        let start = ext.offset as usize;
        let end = start + ext.size as usize;
        flash[start..end].fill(ERASED_BYTE);
        flash[start..start + rw_slot_image.len()].copy_from_slice(rw_slot_image);
    }

    Ok(())
}

/// Format version for [`AbDeploymentManifest`].
pub const AB_MANIFEST_VERSION: u32 = 1;

/// Self-describing deployment manifest for an assembled RO/A or RO/A/B image.
///
/// Emitted alongside full ROM builds (`{board}-ab-manifest.json`) and also
/// reconstructible directly from an existing full fstart A/B ROM dump
/// ([`Self::from_full_rom`]) so subsequent RW-slot updates and UEFI FMP
/// capsules pin to the exact deployed flash geometry and `image_family`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbDeploymentManifest {
    pub format_version: u32,
    pub board: String,
    pub firmware_guid: [u8; 16],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_family: Option<[u8; 16]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bios_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ro_offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ro_size: Option<u32>,
    pub slot_layout: AbSlotLayout,
    pub lowest_supported_version: u32,
}

impl AbDeploymentManifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.format_version != AB_MANIFEST_VERSION {
            return Err(format!(
                "unsupported A/B deployment manifest format_version {} (expected {AB_MANIFEST_VERSION})",
                self.format_version
            ));
        }
        if self.board.is_empty() {
            return Err("A/B deployment manifest board must be non-empty".into());
        }
        if self.firmware_guid == [0u8; 16] {
            return Err("A/B deployment manifest firmware_guid must be non-zero".into());
        }
        let slot_size = self.slot_layout.rw_slot_size();
        if (slot_size as usize) < ROOT_SIZE
            || slot_size > crate::build_plan::MAX_UPDATE_SLOT_SIZE
            || !(slot_size as usize).is_multiple_of(SECTOR_SIZE)
        {
            return Err(format!(
                "A/B deployment manifest slot_size {slot_size:#x} is out of range or misaligned"
            ));
        }
        let max_limit = self.ro_offset.or(self.bios_size).unwrap_or(u32::MAX);
        self.slot_layout.validate_within(0, max_limit)?;
        if let (Some(bios), Some(ro_off), Some(ro_sz)) =
            (self.bios_size, self.ro_offset, self.ro_size)
            && ro_off.checked_add(ro_sz) != Some(bios)
        {
            return Err(format!(
                "A/B deployment manifest ro_offset ({ro_off:#x}) + ro_size ({ro_sz:#x}) != bios_size ({bios:#x})"
            ));
        }
        Ok(())
    }

    pub fn to_json_pretty(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        serde_json::to_vec_pretty(self).map_err(|e| format!("serialize A/B manifest: {e}"))
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|e| format!("parse A/B manifest JSON: {e}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Reconstruct an [`AbDeploymentManifest`] by inspecting an existing full
    /// fstart A/B ROM dump (either a complete Intel IFD SPI image, a BIOS-region
    /// slice, a QEMU `.pflash`, or an AMD `.rom`).
    pub fn from_full_rom(
        rom: &[u8],
        board: &str,
        contract: &crate::build_plan::FirmwareUpdateContract,
    ) -> Result<Self, String> {
        let region = match crate::intel_flash::extract_bios_region(rom) {
            Some(range) => &rom[range],
            None => rom,
        };
        if region.len() < SECTOR_SIZE {
            return Err("ROM image is too small to contain an fstart A/B layout".into());
        }
        let bios_size = u32::try_from(region.len()).map_err(|_| "ROM BIOS region exceeds 4 GiB")?;

        // Locate build-patched FSTART_TRUST in immutable RO (if present).
        let trust = find_trust_block(region);

        // Scan 4 KiB-aligned sectors for SLOT_STATE journal records (FSSL) and
        // signed RW slot Roots (FSTARTBR).
        let mut state_sectors: Vec<u32> = Vec::new();
        let mut roots: Vec<(u32, Root)> = Vec::new();
        let sector_count = region.len() / SECTOR_SIZE;
        for idx in 0..sector_count {
            let off = idx * SECTOR_SIZE;
            let sector = &region[off..off + SECTOR_SIZE];
            if sector.starts_with(&fstart_ffs::slot_state::RECORD_MAGIC)
                && SlotStateRecord::parse(&sector[..fstart_ffs::slot_state::RECORD_SIZE]).is_ok()
            {
                state_sectors.push(off as u32);
            }
            if sector.starts_with(&fstart_ffs::root::ROOT_MAGIC)
                && let Ok(root) = Root::parse(&sector[..ROOT_SIZE])
            {
                let auth_ok = match &trust {
                    Some(t) => {
                        let policy = fstart_ffs::root::RootPolicy {
                            image_family: t.image_family,
                            minimum_security_version: t.minimum_security_version.get(),
                            image_size: (region.len() - off) as u64,
                            max_directory_size: 64 * 1024,
                            keys: t.valid_keys(),
                        };
                        fstart_ffs::root::authenticate_root(&policy, &sector[..ROOT_SIZE]).is_ok()
                    }
                    None => true,
                };
                if auth_ok {
                    roots.push((off as u32, root));
                }
            }
        }

        let (state_sector_0, state_sector_1) = match state_sectors.as_slice() {
            [s0, s1, ..] => (*s0, *s1),
            [s0] => {
                let next = s0.checked_add(SECTOR_SIZE as u32);
                let prev = s0.checked_sub(SECTOR_SIZE as u32);
                let is_erased = |off: u32| {
                    let start = off as usize;
                    region
                        .get(start..start + SECTOR_SIZE)
                        .is_some_and(|s| s.iter().all(|&b| b == ERASED_BYTE))
                };
                if let Some(s1) = next.filter(|&o| is_erased(o)) {
                    (*s0, s1)
                } else if let Some(s1) = prev.filter(|&o| is_erased(o)) {
                    (s1, *s0)
                } else {
                    return Err(
                        "found only one SLOT_STATE sector and no adjacent erased ping-pong sector"
                            .into(),
                    );
                }
            }
            [] => return Err("no fstart SLOT_STATE journal (FSSL) found in ROM".into()),
        };

        let slot_layout = if contract.ab {
            match roots.as_slice() {
                [(off_a, _), (off_b, _), ..] => {
                    let slot_size = off_b
                        .checked_sub(*off_a)
                        .filter(|&s| s >= SECTOR_SIZE as u32)
                        .ok_or("invalid RW slot spacing in ROM")?;
                    AbSlotLayout::RoAB {
                        state_sector_0,
                        state_sector_1,
                        slot_a_offset: *off_a,
                        slot_a_size: slot_size,
                        slot_b_offset: *off_b,
                        slot_b_size: slot_size,
                    }
                }
                [(off_a, _)] => {
                    let slot_size = contract.slot_size;
                    let off_b = off_a
                        .checked_add(slot_size)
                        .ok_or("RW_B offset overflow while inspecting ROM")?;
                    AbSlotLayout::RoAB {
                        state_sector_0,
                        state_sector_1,
                        slot_a_offset: *off_a,
                        slot_a_size: slot_size,
                        slot_b_offset: off_b,
                        slot_b_size: slot_size,
                    }
                }
                [] => return Err("no signed fstart RW slot Root (FSTARTBR) found in ROM".into()),
            }
        } else {
            let (off_a, _) = roots
                .first()
                .ok_or("no signed fstart RW slot Root (FSTARTBR) found in ROM")?;
            AbSlotLayout::RoA {
                state_sector_0,
                state_sector_1,
                slot_a_offset: *off_a,
                slot_a_size: contract.slot_size,
            }
        };

        slot_layout.validate_within(0, bios_size)?;
        let image_family = trust
            .map(|t| t.image_family)
            .or_else(|| roots.first().map(|(_, r)| r.image_family));

        let manifest = Self {
            format_version: AB_MANIFEST_VERSION,
            board: board.to_string(),
            firmware_guid: contract.firmware_guid,
            image_family,
            bios_size: Some(bios_size),
            ro_offset: None,
            ro_size: None,
            slot_layout,
            lowest_supported_version: contract.lowest_supported_version,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parse either an `ab-manifest.json` file or an existing full fstart A/B ROM dump.
    pub fn from_json_or_rom(
        bytes: &[u8],
        board: &str,
        contract: &crate::build_plan::FirmwareUpdateContract,
    ) -> Result<Self, String> {
        let trimmed = bytes
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .map_or(&[][..], |i| &bytes[i..]);
        if trimmed.starts_with(b"{") {
            Self::from_json(bytes)
        } else {
            Self::from_full_rom(bytes, board, contract)
        }
    }
}

fn find_trust_block(region: &[u8]) -> Option<fstart_core::ffs::trust::TrustBlock> {
    use fstart_core::ffs::trust::{TRUST_MAGIC, TRUST_SIZE, TrustBlock};
    let mut off = 0usize;
    while off + TRUST_SIZE <= region.len() {
        if region[off..off + TRUST_MAGIC.len()] == TRUST_MAGIC
            && let Some(trust) =
                TrustBlock::parse(&region[off..off + TRUST_SIZE]).filter(|t| t.key_count.get() > 0)
        {
            return Some(trust);
        }
        off += 4;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_ffs::root::DirectoryRef;
    use fstart_ffs::slot_state::{Phase, ScanStatus, SlotExtent, scan_journal};

    fn fake_rw_image(fw_version: u32, sec_version: u64) -> Vec<u8> {
        let root = Root {
            security_version: sec_version,
            fw_version,
            image_family: *b"TEST-CAPSULE-001",
            key_id: 0,
            descriptors: [None, None],
            directory: DirectoryRef {
                offset: ROOT_SIZE as u64,
                size: 64,
                digest: [0x22; 32],
            },
            signature: [0x33; 64],
        };
        let mut img = vec![0x77u8; 0x1000];
        img[..ROOT_SIZE].copy_from_slice(&root.encode());
        img
    }

    #[test]
    fn capsule_header_binds_root_version_and_pads_to_slot_size() {
        let rw_img = fake_rw_image(0x0001_0002, 5);
        let spec = CapsuleSpec {
            fw_class_guid: [0x11; 16],
            lowest_supported_version: 0x0001_0000,
            monotonic_count: 1,
            rmap_manifest: "RW_SLOT\n",
            slot_size: 0x2000,
            rw_slot_image: &rw_img,
        };
        let cap = assemble_fmp_capsule(&spec, &[0x30, 0x82, 0x01, 0x00]).unwrap();
        assert_eq!(&cap[..16], &EFI_FMP_CAPSULE_GUID);
        let cap_size = u32::from_le_bytes(cap[24..28].try_into().unwrap()) as usize;
        assert_eq!(cap_size, cap.len());
        // FMP image header v3 (48 bytes) starts at 28 + 16 = 44; image_capsule_support is at +40..+48.
        let image_capsule_support = u64::from_le_bytes(cap[84..92].try_into().unwrap());
        assert_eq!(image_capsule_support & 1, 1);
        // MSS1 payload header sits right after 28 + 16 + 48 + 32 + 4 = 128 bytes.
        assert_eq!(&cap[128..132], b"MSS1");
        let mss_ver = u32::from_le_bytes(cap[136..140].try_into().unwrap());
        assert_eq!(mss_ver, 0x0001_0002);
        // Trailing 4 bytes are the RMAP manifest length (8 for "RW_SLOT\n").
        let rmap_len = u32::from_le_bytes(cap[cap.len() - 4..].try_into().unwrap());
        assert_eq!(rmap_len, 8);
        assert_eq!(&cap[cap.len() - 12..cap.len() - 4], b"RW_SLOT\n");
    }

    #[test]
    fn populate_rw_slots_derives_root_versions_and_validates_layout() {
        let layout = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x2000,
                size: 0x2000,
            },
            slot_b: SlotExtent {
                offset: 0x4000,
                size: 0x2000,
            },
        };
        let mut flash = vec![0u8; 0x6000];
        let rw_img = fake_rw_image(42, 3);
        populate_rw_slots(&mut flash, layout, &rw_img).unwrap();

        let scan = scan_journal(&flash[0..0x1000], &flash[0x1000..0x2000]);
        let ScanStatus::Valid {
            active_sector,
            record,
        } = scan.status
        else {
            panic!("expected valid initial journal");
        };
        assert_eq!(active_sector, 0);
        assert_eq!(record.phase, Phase::Stable);
        assert_eq!(record.active_slot, Slot::A);
        assert_eq!(record.fallback_slot, Slot::B);
        assert_eq!(record.fw_version, 42);
        assert_eq!(record.sec_version, 3);
        assert_eq!(&flash[0x2000..0x4000], &flash[0x4000..0x6000]);
    }

    #[test]
    fn sign_fmp_capsule_produces_verifiable_pkcs7_capsule() {
        let (key, cert_der) = crate::pkcs7_sign::dev_capsule_key_and_cert().unwrap();
        let rw_img = fake_rw_image(7, 2);
        let spec = CapsuleSpec {
            fw_class_guid: [0x55; 16],
            lowest_supported_version: 1,
            monotonic_count: 3,
            rmap_manifest: "RW_SLOT\n",
            slot_size: 0x2000,
            rw_slot_image: &rw_img,
        };
        let cap = sign_fmp_capsule(&spec, &key, &cert_der).unwrap();
        let (payload, signed_buf) = build_fmp_payload_to_sign(&spec).unwrap();
        // Auth header begins at 28 + 16 + 48 = 92; dwLength at 100..104; PKCS#7 at 124..
        let win_cert_len = u32::from_le_bytes(cap[100..104].try_into().unwrap()) as usize;
        let pkcs7_len = win_cert_len - (4 + 2 + 2 + 16);
        let pkcs7_der = &cap[124..124 + pkcs7_len];
        assert_eq!(&cap[124 + pkcs7_len..], payload.as_slice());
        let signed = crabefi_pkcs7::cms::SignedData::parse(pkcs7_der).unwrap();
        let cert = crabefi_pkcs7::x509::Certificate::parse(&cert_der).unwrap();
        let rsa_pub = cert.rsa_public_key().unwrap();
        let signers: Vec<_> = signed.signers().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(signers.len(), 1);
        let attrs = signers[0].signed_attributes.unwrap();
        assert_eq!(
            attrs.message_digest().unwrap(),
            fstart_crypto::digest::hash_sha256(&signed_buf).as_slice()
        );
        let attrs_digest = attrs.digest();
        assert!(rsa_pub.verify_pkcs1v15_sha256::<64>(signers[0].signature, &attrs_digest));
    }

    #[test]
    fn ab_manifest_json_and_full_rom_round_trip() {
        let layout = SlotLayout::RoAB {
            state_sector_0: 0x0000,
            state_sector_1: 0x1000,
            slot_a: SlotExtent {
                offset: 0x1_0000,
                size: 0x4_0000,
            },
            slot_b: SlotExtent {
                offset: 0x5_0000,
                size: 0x4_0000,
            },
        };
        let contract = crate::build_plan::FirmwareUpdateContract {
            firmware_guid: [0x42; 16],
            // Intentionally different from the deployed ROM's 0x4_0000 slots so we
            // verify from_full_rom recovers the deployed geometry rather than defaults.
            slot_size: 0x8_0000,
            ab: true,
            lowest_supported_version: 2,
            rmap_region: crate::build_plan::UPDATE_RMAP_REGION.into(),
            capsule_trust_provisioned: false,
        };
        let mut bios = vec![ERASED_BYTE; 0xa_0000];
        let rw_img = fake_rw_image(10, 4);
        populate_rw_slots(&mut bios, layout, &rw_img).unwrap();

        let from_bios =
            AbDeploymentManifest::from_json_or_rom(&bios, "intel-minnowmax", &contract).unwrap();
        assert_eq!(
            from_bios.slot_layout,
            AbSlotLayout::from_slot_layout(layout)
        );
        assert_eq!(from_bios.slot_layout.rw_slot_size(), 0x4_0000);
        assert_eq!(from_bios.image_family, Some(*b"TEST-CAPSULE-001"));
        assert_eq!(from_bios.bios_size, Some(0xa_0000));

        // JSON round-trip via from_json_or_rom.
        let json = from_bios.to_json_pretty().unwrap();
        let from_json =
            AbDeploymentManifest::from_json_or_rom(&json, "intel-minnowmax", &contract).unwrap();
        assert_eq!(from_json, from_bios);

        // Wrap the BIOS region inside an Intel IFD image (descriptor at 0..0x1000,
        // ME at 0x1000..0x10_0000, BIOS at 0x10_0000..0x1a_0000).
        let mut ifd_rom = vec![0x55u8; 0x1a_0000];
        for (at, word) in [
            (0x10, 0x0ff0_a55au32),
            (0x14, 0x0004_0003), // FRBA = 0x40
            (0x44, 0x019f_0100), // FLREG1 (BIOS): 0x10_0000 .. 0x1a_0000
        ] {
            ifd_rom[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        ifd_rom[0x10_0000..0x1a_0000].copy_from_slice(&bios);

        let from_ifd =
            AbDeploymentManifest::from_json_or_rom(&ifd_rom, "intel-minnowmax", &contract).unwrap();
        assert_eq!(from_ifd, from_bios);
    }
}
