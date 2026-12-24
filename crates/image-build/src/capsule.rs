//! One signed, slot-relative FFS image in a UEFI FMP capsule. Neither the
//! file nor its manifest selects a physical flash address.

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

/// `slot` includes erased padding up to the deployed slot extent. All version
/// and product metadata comes from its signed Root, never a second CLI input.
pub fn sign(slot: &[u8], key: &SigningKey) -> Result<Vec<u8>, String> {
    let root = Root::parse(slot.get(..ROOT_SIZE).ok_or("missing slot Root")?)
        .map_err(|e| format!("invalid slot Root: {e:?}"))?;
    let count = u64::from(root.fw_version);
    let manifest = format!("{RW_SLOT}\n");
    let payload = RawFmpPayloadHeader {
        signature: *b"MSS1",
        header_size: (size_of::<RawFmpPayloadHeader>() as u32).into(),
        firmware_version: root.fw_version.into(),
        lowest_supported_version: 0.into(),
    };
    let manifest_len = (manifest.len() as u32).to_le_bytes();
    let body = [payload.as_bytes(), slot, manifest.as_bytes(), &manifest_len];
    let signature: Signature = key
        .try_multipart_sign(&[body[0], body[1], body[2], body[3], &count.to_le_bytes()])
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
    let update_size = u32::try_from(slot.len())
        .ok()
        .and_then(|n| {
            n.checked_add(
                (size_of_val(&auth)
                    + SIGNATURE_SIZE
                    + size_of_val(&payload)
                    + manifest.len()
                    + manifest_len.len()) as u32,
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
    ] {
        bytes.extend_from_slice(part);
    }
    for part in body {
        bytes.extend_from_slice(part);
    }
    Ok(bytes)
}
