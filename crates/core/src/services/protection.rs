//! Hardware protection for a read-only boot image within a writable flash.

use super::ServiceError;
use core::ops::Range;

pub trait FlashProtection {
    /// Lock `ro` against host writes until reset, without locking the rest of
    /// `bios`. Both ranges use physical chip offsets and an exclusive end.
    /// Return an error if the controller cannot enforce and verify this split.
    /// This does not certify the flash part's own write-enable state.
    ///
    /// # Safety
    /// The caller owns the idle controller and its live PCI and MMIO mappings.
    /// Use the trusted image layout, before opening writers or handing control
    /// to another stage. A failed operation may have latched a partial lock.
    unsafe fn protect_ro(&self, bios: Range<u32>, ro: Range<u32>) -> Result<(), ServiceError>;
}
