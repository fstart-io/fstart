//! Hardware write protection for a split flash layout.

use super::ServiceError;
use core::ops::Range;

/// The requested split on one physical flash device. Ranges count bytes from
/// chip offset zero and exclude their end. Bytes outside the two extents have
/// no generic protection policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectionLayout {
    chip_size: u32,
    immutable: Range<u32>,
    writable: Range<u32>,
}

impl ProtectionLayout {
    pub fn new(
        chip_size: u32,
        immutable: Range<u32>,
        writable: Range<u32>,
    ) -> Result<Self, ServiceError> {
        if immutable.is_empty()
            || writable.is_empty()
            || immutable.end > chip_size
            || writable.end > chip_size
            || (immutable.start < writable.end && writable.start < immutable.end)
        {
            return Err(ServiceError::InvalidParam);
        }
        Ok(Self {
            chip_size,
            immutable,
            writable,
        })
    }

    pub fn chip_size(&self) -> u32 {
        self.chip_size
    }

    pub fn immutable(&self) -> Range<u32> {
        self.immutable.clone()
    }

    pub fn writable(&self) -> Range<u32> {
        self.writable.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectionAction {
    /// Program and verify the split, or verify it if already locked.
    Install,
    /// Read and verify an existing split without changing its configuration.
    Verify,
}

/// Evidence that hardware enforces the requested split for host writes until
/// reset. This is not a writer and does not certify the flash part's current
/// write-enable state. Do not reuse it across reset or for another device.
#[derive(Debug)]
pub struct VerifiedProtection(ProtectionLayout);

impl VerifiedProtection {
    /// Record the result of a successful hardware protection check.
    ///
    /// # Safety
    /// The driver must have read back hardware that prevents writes to the
    /// immutable extent until reset without that protection blocking writes to
    /// the writable extent. This includes checking device-specific access,
    /// command granularity and any locks that make the policy permanent.
    pub unsafe fn from_hardware(layout: ProtectionLayout) -> Self {
        Self(layout)
    }

    pub fn layout(&self) -> &ProtectionLayout {
        &self.0
    }

    /// Both the complete recovery image and every writable slot must be
    /// covered by the same device's verified policy.
    pub fn covers(&self, expected: &ProtectionLayout) -> bool {
        let actual = self.layout();
        actual.chip_size == expected.chip_size
            && actual.immutable.start <= expected.immutable.start
            && actual.immutable.end >= expected.immutable.end
            && actual.writable.start <= expected.writable.start
            && actual.writable.end >= expected.writable.end
    }
}

pub trait FlashProtection {
    /// Verify that the hardware enforces `layout`, installing it if requested.
    /// A failed install may have latched a partial lock. `NotSupported` means
    /// this driver cannot enforce the split; it must not return evidence.
    ///
    /// # Safety
    /// Use the trusted linked layout. The caller owns the idle device and its
    /// live mappings and serializes access with other firmware users. Install
    /// before opening writers or handing control to another stage.
    unsafe fn protect(
        &self,
        action: ProtectionAction,
        layout: ProtectionLayout,
    ) -> Result<VerifiedProtection, ServiceError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_writer_must_protect_the_actual_recovery_image() {
        let expected =
            ProtectionLayout::new(0x800000, 0x780000..0x800000, 0x400000..0x780000).unwrap();
        let proof = |size, ro, rw| VerifiedProtection(ProtectionLayout::new(size, ro, rw).unwrap());
        assert!(proof(0x800000, 0x780000..0x800000, 0x300000..0x780000).covers(&expected));
        for wrong in [
            proof(0x800000, 0..0x1000, expected.writable()),
            proof(0x800000, 0x781000..0x800000, expected.writable()),
            proof(0x800000, 0x780000..0x7ff000, expected.writable()),
            proof(0x800000, expected.immutable(), 0x400000..0x77f000),
            proof(0x1000000, expected.immutable(), expected.writable()),
        ] {
            assert!(!wrong.covers(&expected));
        }
    }

    #[test]
    fn immutable_and_writable_extents_must_be_disjoint_and_within_the_chip() {
        assert!(ProtectionLayout::new(0x800000, 0x780000..0x800000, 0x400000..0x780000).is_ok());
        assert!(ProtectionLayout::new(0x800000, 0..0x80000, 0x80000..0x800000).is_ok());
        for (immutable, writable) in [
            (0x780000..0x800000, 0x400000..0x780001),
            (0x780000..0x800001, 0x400000..0x780000),
            (0x780000..0x780000, 0x400000..0x780000),
            (0x780000..0x800000, 0x400000..0x400000),
        ] {
            assert_eq!(
                ProtectionLayout::new(0x800000, immutable, writable),
                Err(ServiceError::InvalidParam)
            );
        }
    }
}
