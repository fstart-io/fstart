//! Signed UEFI FMP capsules for slot-independent (`RW_SLOT`) and
//! slot-specific (`SLOT_A` / `SLOT_A\nSLOT_B`) FFS updates.

use crabefi_efi_types::capsule::{
    RawCapsuleHeader, RawFirmwareImageAuth, RawFmpCapsuleHeader, RawFmpImageHeaderV1,
    RawFmpImageHeaderV2, RawFmpImageHeaderV3, RawFmpPayloadHeader,
};
use fstart_core::ffs::SIGNATURE_SIZE;
use fstart_ffs::capsule::{P384_CERT_TYPE, RW_SLOT, firmware_class};
use fstart_ffs::root::{ROOT_SIZE, Root};
use p384::ecdsa::{Signature, SigningKey, signature::MultipartSigner};
use zerocopy::IntoBytes;

/// EFI_FIRMWARE_MANAGEMENT_CAPSULE_ID_GUID, UEFI 2.10 section 23.1.
const FMP: [u8; 16] = [
    0xed, 0xd5, 0xcb, 0x6d, 0x2d, 0xe8, 0x44, 0x4c, 0xbd, 0xa1, 0x71, 0x94, 0x19, 0x9a, 0xd9, 0x2a,
];

/// Build the canonical trailing RMAP manifest (`<name>\n...`) and return
/// `(manifest, payload_bytes, manifest_len_le)`.
fn build_rmap_manifest(targets: &[(&str, &[u8])]) -> Result<(String, usize, [u8; 4]), String> {
    if targets.is_empty() {
        return Err("RMAP update requires at least one target slot".into());
    }
    let mut manifest = String::new();
    let mut payload_bytes = 0usize;
    for (name, bytes) in targets {
        manifest.push_str(name);
        manifest.push('\n');
        payload_bytes = payload_bytes
            .checked_add(bytes.len())
            .ok_or("RMAP update exceeds address space")?;
    }
    let manifest_len = u32::try_from(manifest.len()).map_err(|_| "RMAP manifest exceeds u32")?;
    Ok((manifest, payload_bytes, manifest_len.to_le_bytes()))
}

/// Pack one or more named slot images with a trailing RMAP manifest
/// (`<image_0>...<manifest><manifest_len:u32>`).
pub fn pack_rmap(targets: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    let (manifest, payload_bytes, manifest_len_bytes) = build_rmap_manifest(targets)?;
    let mut out = Vec::with_capacity(payload_bytes + manifest.len() + manifest_len_bytes.len());
    for (_, bytes) in targets {
        out.extend_from_slice(bytes);
    }
    out.extend_from_slice(manifest.as_bytes());
    out.extend_from_slice(&manifest_len_bytes);
    Ok(out)
}

/// Sign a slot-independent `RW_SLOT` FMP capsule.
/// `slot` includes erased padding up to the deployed slot extent. All version
/// and product metadata comes from its signed Root, never a second CLI input.
pub fn sign(slot: &[u8], key: &SigningKey) -> Result<Vec<u8>, String> {
    sign_targets(&[(RW_SLOT, slot)], key)
}

/// Sign one FMP capsule covering one (`RW_SLOT` or `SLOT_A`) or two
/// (`SLOT_A`, `SLOT_B`) slot-specific FFS images of the same release.
pub fn sign_targets(targets: &[(&str, &[u8])], key: &SigningKey) -> Result<Vec<u8>, String> {
    let (manifest, payload_bytes, manifest_len_bytes) = build_rmap_manifest(targets)?;
    let (_, first) = targets[0];
    let root = Root::parse(first.get(..ROOT_SIZE).ok_or("missing slot Root")?)
        .map_err(|e| format!("invalid slot Root: {e:?}"))?;
    for (_, slot) in targets {
        let other = Root::parse(slot.get(..ROOT_SIZE).ok_or("missing slot Root")?)
            .map_err(|e| format!("invalid slot Root: {e:?}"))?;
        if other.fw_version != root.fw_version
            || other.security_version != root.security_version
            || other.image_family != root.image_family
        {
            return Err("capsule targets disagree on release metadata".into());
        }
    }
    let count = u64::from(root.fw_version);
    let payload = RawFmpPayloadHeader {
        signature: *b"MSS1",
        header_size: (size_of::<RawFmpPayloadHeader>() as u32).into(),
        firmware_version: root.fw_version.into(),
        lowest_supported_version: 0.into(),
    };
    let count_bytes = count.to_le_bytes();

    let mut sign_parts: Vec<&[u8]> = Vec::with_capacity(targets.len() + 4);
    sign_parts.push(payload.as_bytes());
    for (_, slot) in targets {
        sign_parts.push(slot);
    }
    sign_parts.push(manifest.as_bytes());
    sign_parts.push(&manifest_len_bytes);
    sign_parts.push(&count_bytes);

    let signature: Signature = key
        .try_multipart_sign(&sign_parts)
        .map_err(|_| "failed to sign FMP payload")?;
    let auth = RawFirmwareImageAuth {
        monotonic_count: count.into(),
        // WIN_CERTIFICATE excludes the preceding 64-bit MonotonicCount.
        dw_length: ((size_of::<RawFirmwareImageAuth>() - size_of::<u64>() + SIGNATURE_SIZE) as u32)
            .into(),
        w_revision: 0x0200.into(),
        w_certificate_type: 0x0ef1.into(),
        cert_type: P384_CERT_TYPE,
    };
    let update_size = u32::try_from(payload_bytes)
        .ok()
        .and_then(|n| {
            n.checked_add(
                (size_of_val(&auth)
                    + SIGNATURE_SIZE
                    + size_of_val(&payload)
                    + manifest.len()
                    + manifest_len_bytes.len()) as u32,
            )
        })
        .ok_or("FMP payload exceeds 4 GiB")?;
    let image = RawFmpImageHeaderV3 {
        v2: RawFmpImageHeaderV2 {
            v1: RawFmpImageHeaderV1 {
                version: 3.into(),
                update_image_type_id: firmware_class(root.image_family),
                update_image_index: 1,
                reserved: [0; 3],
                update_image_size: update_size.into(),
                update_vendor_code_size: 0.into(),
            },
            update_hardware_instance: 0.into(),
        },
        image_capsule_support: 1.into(), // CAPSULE_SUPPORT_AUTHENTICATION
    };
    let fmp = RawFmpCapsuleHeader {
        version: 1.into(),
        embedded_driver_count: 0.into(),
        payload_item_count: 1.into(),
    };
    let offset = (size_of_val(&fmp) + size_of::<u64>()) as u64;
    let total = update_size
        .checked_add((size_of::<RawCapsuleHeader>() + size_of_val(&image)) as u32 + offset as u32)
        .ok_or("FMP capsule exceeds 4 GiB")?;
    let header = RawCapsuleHeader {
        capsule_guid: FMP,
        header_size: (size_of::<RawCapsuleHeader>() as u32).into(),
        flags: 0x0001_0000.into(), // CAPSULE_FLAGS_PERSIST_ACROSS_RESET
        capsule_image_size: total.into(),
    };
    let mut bytes = Vec::with_capacity(total as usize);
    for part in [
        header.as_bytes(),
        fmp.as_bytes(),
        &offset.to_le_bytes(),
        image.as_bytes(),
        auth.as_bytes(),
        &signature.to_bytes(),
        payload.as_bytes(),
    ] {
        bytes.extend_from_slice(part);
    }
    for (_, slot) in targets {
        bytes.extend_from_slice(slot);
    }
    bytes.extend_from_slice(manifest.as_bytes());
    bytes.extend_from_slice(&manifest_len_bytes);
    Ok(bytes)
}
