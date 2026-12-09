// SPDX-License-Identifier: MIT OR Apache-2.0
//! Flat AMD microcode patches as the BIOS directory (type 0x66 entries) and
//! the FFS carry them: concatenated, without a container. A patch's size
//! follows from the CPU it is for, which its header names (the equivalence
//! ID at +0x18), so one blob can carry the patches of several generations.

/// Offset of the processor revision (equivalence) ID in a patch header.
const EQUIVALENCE_ID: usize = 0x18;

/// The patch size for CPUs of an equivalence ID, `None` for families whose
/// patch format is not known here.
pub const fn patch_size(equivalence_id: u16) -> Option<usize> {
    // Bits 15:12 are the extended family, 11:8 the extended model.
    match equivalence_id >> 8 {
        // Family 17h: Zeppelin, Raven/Picasso, Rome, ...
        0x80..=0x8f => Some(0xc80),
        // Family 19h models 00h-0Fh (Milan) and 10h-1Fh (Genoa).
        // Genoa's installed flat A110 patch is also exactly 5568 bytes.
        0xa0..=0xa1 => Some(0x15c0),
        // Family 19h models 70h-7Fh: Phoenix, Hawk Point. The Framework 16
        // 4.05 and GMKtec K11 BIOS directories carry them in a signed
        // wrapper ([`unwrap_signed`]) around a 5568-byte patch.
        0xa7 => Some(0x15c0),
        // Family 19h models A0h-AFh: Siena. NFX BIOS directory type 0x66
        // instances 0..2 are each exactly 5568 bytes (A0 and A2 patches).
        0xaa => Some(0x15c0),
        // Family 1Ah models 00h–1Fh, V241 BIOS directory type 66h.
        0xb0..=0xb1 => Some(0x3820),
        _ => None,
    }
}

/// The size of the signed wrapper's header (`$PS1` at +0x10, the body size
/// at +0x14) and of the signature after the body.
const SIGNED_HEADER: usize = 0x100;
const SIGNED_SIGNATURE: usize = 0x100;

/// The patch inside a signed BIOS directory 0x66 entry (Phoenix: 0x100-byte
/// `$PS1` header, the flat patch, a 0x100-byte signature), `None` if
/// `entry` is not one. The PSP checks the signature when the vendor BIOS
/// asks it to (C2P 0x38); the core checks the patch's own signature when
/// it is loaded, wrapped or not.
pub fn unwrap_signed(entry: &[u8]) -> Option<&[u8]> {
    if entry.get(0x10..0x14)? != b"$PS1" {
        return None;
    }
    let size = u32::from_le_bytes(entry.get(0x14..0x18)?.try_into().ok()?) as usize;
    if entry.len() != SIGNED_HEADER + size + SIGNED_SIGNATURE {
        return None;
    }
    entry.get(SIGNED_HEADER..SIGNED_HEADER + size)
}

/// The equivalence ID a patch is for.
pub fn equivalence_id(patch: &[u8]) -> Option<u16> {
    patch
        .get(EQUIVALENCE_ID..EQUIVALENCE_ID + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
}

/// The patches of a blob, in order. `Err(offset)` for a patch whose size is
/// unknown or that runs past the end; the walk stops there.
pub fn patches(blob: &[u8]) -> impl Iterator<Item = Result<&[u8], usize>> {
    let mut offset = 0;
    core::iter::from_fn(move || {
        let rest = blob.get(offset..).filter(|rest| !rest.is_empty())?;
        let patch = equivalence_id(rest)
            .and_then(patch_size)
            .and_then(|size| rest.get(..size));
        match patch {
            Some(patch) => {
                offset += patch.len();
                Some(Ok(patch))
            }
            None => {
                let at = offset;
                offset = blob.len();
                Some(Err(at))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn patch(id: u16, size: usize) -> Vec<u8> {
        let mut p = std::vec![0u8; size];
        p[EQUIVALENCE_ID..EQUIVALENCE_ID + 2].copy_from_slice(&id.to_le_bytes());
        p
    }

    #[test]
    fn walks_patches_of_several_generations() {
        let blob = [
            patch(0x8310, 0xc80),
            patch(0xa011, 0x15c0),
            patch(0xa110, 0x15c0),
            patch(0xaa02, 0x15c0),
            patch(0xb020, 0x3820),
            patch(0xb110, 0x3820),
            patch(0x8012, 0xc80),
        ]
        .concat();
        let ids: Vec<_> = patches(&blob)
            .map(|p| equivalence_id(p.unwrap()).unwrap())
            .collect();
        assert_eq!(
            ids,
            [0x8310, 0xa011, 0xa110, 0xaa02, 0xb020, 0xb110, 0x8012]
        );
        assert!(patches(&[]).next().is_none());
    }

    #[test]
    fn stops_at_an_unknown_or_truncated_patch() {
        let blob = [patch(0x8310, 0xc80), patch(0xa120, 0x100)].concat();
        let walk: Vec<_> = patches(&blob).map(|p| p.map(<[u8]>::len)).collect();
        assert_eq!(walk, [Ok(0xc80), Err(0xc80)]);
        let short = patch(0xa011, 0x1000);
        assert_eq!(patches(&short).collect::<Vec<_>>(), [Err(0)]);
    }
}
