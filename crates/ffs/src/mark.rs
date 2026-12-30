// SPDX-License-Identifier: MIT OR Apache-2.0
//! The mark of a slot that has booted well, in the last bytes of its first
//! sector. The image builder leaves them erased, and no digest covers them. A
//! new root needs that sector erased, so the marks go with the old one.
//!
//! Only the firmware that runs from a slot marks it ([`confirm`]), and the image
//! builder those of a whole flash image ([`mark_new_flash`]). Of two marked
//! slots, the one with the higher counter was confirmed last.
//!
//! There is room for several marks, so that nothing is ever programmed twice:
//! one that a power cut left torn stays as it is, and the next goes after it.

use crate::root::ROOT_SIZE;
use crate::slot_state::{ERASED_BYTE, SECTOR_SIZE, SlotExtent, crc32c};
pub use crate::slot_state::{MARKS_OFFSET, MARKS_SIZE};
use fstart_core::services::{FlashRegion, ServiceError};
use zerocopy::byteorder::{LE, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

pub const MARK_SIZE: usize = core::mem::size_of::<MarkWire>();
const _: () = assert!(MARKS_SIZE == 4 * MARK_SIZE && ROOT_SIZE <= MARKS_OFFSET);

/// Written after the rest has read back right, on a 16-byte line of its own:
/// some flash parts take one write per line.
const COMMIT: [u8; 16] = *b"FSTART CONFIRMED";
const BODY_SIZE: usize = MARK_SIZE - COMMIT.len();
const CRC_END: usize = BODY_SIZE - 4;

#[derive(FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned)]
#[repr(C)]
struct MarkWire {
    root_digest: [u8; 32],
    counter: U32<LE>,
    /// Zero. A reader ignores it, so that later firmware may use it.
    reserved: [u8; 8],
    /// CRC32C of the bytes before it.
    crc32c: U32<LE>,
    commit: [u8; 16],
}

impl MarkWire {
    fn new(root_digest: &[u8; 32], counter: u32) -> Self {
        let mut wire = Self {
            root_digest: *root_digest,
            counter: counter.into(),
            reserved: [0; 8],
            crc32c: 0.into(),
            commit: COMMIT,
        };
        wire.crc32c = crc32c(&wire.as_bytes()[..CRC_END]).into();
        wire
    }
}

/// Mark `slot` in an image of the whole flash: who writes that vouches for it.
/// A slot image or a capsule stays without.
#[cfg(feature = "std")]
pub fn mark_new_flash(slot: &mut [u8]) {
    let root = fstart_crypto::digest::hash_sha256(&slot[..ROOT_SIZE]);
    slot[MARKS_OFFSET..][..MARK_SIZE].copy_from_slice(MarkWire::new(&root, 1).as_bytes());
}

/// Whether nothing lies where the marks of the slot `image` go.
pub fn place_is_erased(image: &[u8]) -> bool {
    image
        .get(MARKS_OFFSET..SECTOR_SIZE)
        .is_some_and(|marks| marks.iter().all(|&byte| byte == ERASED_BYTE))
}

/// The highest counter of the whole marks for the root with this SHA-256.
pub fn counter(marks: &[u8; MARKS_SIZE], root_digest: &[u8; 32]) -> Option<u32> {
    let whole = |mark: &[u8; MARK_SIZE]| {
        let wire = MarkWire::ref_from_bytes(mark).ok()?;
        (wire.commit == COMMIT
            && wire.crc32c.get() == crc32c(&mark[..CRC_END])
            && wire.root_digest == *root_digest)
            .then(|| wire.counter.get())
    };
    marks.as_chunks().0.iter().filter_map(whole).max()
}

fn read<const N: usize>(
    flash: &mut (impl FlashRegion + ?Sized),
    at: u32,
) -> Result<[u8; N], ServiceError> {
    let mut bytes = [0; N];
    flash.read(at, &mut bytes)?;
    Ok(bytes)
}

/// Mark the slot this firmware runs from, `root_digest` being the root it was
/// started with. Its counter is one more than that of a marked `peer`. A slot
/// that has its mark keeps it.
///
/// Erases nothing. If power fails, the slot has no mark, and the next call
/// writes one behind the torn one. Fails without room for one.
pub fn confirm(
    flash: &mut (impl FlashRegion + ?Sized),
    running: SlotExtent,
    root_digest: &[u8; 32],
    peer: Option<SlotExtent>,
) -> Result<(), ServiceError> {
    let place = running.offset + MARKS_OFFSET as u32;
    let marks = read(flash, place)?;
    if counter(&marks, root_digest).is_some() {
        return Ok(());
    }
    let free = (marks.as_chunks::<MARK_SIZE>().0.iter())
        .position(|mark| mark.iter().all(|&byte| byte == ERASED_BYTE))
        .ok_or(ServiceError::HardwareError)?;
    let last = match peer {
        Some(peer) => {
            let root = fstart_crypto::digest::hash_sha256(&read::<ROOT_SIZE>(flash, peer.offset)?);
            counter(&read(flash, peer.offset + MARKS_OFFSET as u32)?, &root).unwrap_or(0)
        }
        None => 0,
    };
    let counter_now = last.checked_add(1).ok_or(ServiceError::InvalidParam)?;
    let wire = MarkWire::new(root_digest, counter_now);
    let (body, commit) = wire.as_bytes().split_at(BODY_SIZE);
    let at = place + (free * MARK_SIZE) as u32;
    flash.program(at, body)?;
    if read::<BODY_SIZE>(flash, at)? != body {
        return Err(ServiceError::HardwareError);
    }
    flash.program(at + BODY_SIZE as u32, commit)?;
    counter(&read(flash, place)?, root_digest)
        .map(|_| ())
        .ok_or(ServiceError::HardwareError)
}
