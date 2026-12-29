// SPDX-License-Identifier: MIT OR Apache-2.0

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reset {
    Cold,
    Warm,
    /// One of the platform-specific requests, 3 to 8. The platform's
    /// integration guide says what each means.
    Platform(u8),
}

/// An `EFI_STATUS` error code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Status(pub u32);

impl core::fmt::Debug for Status {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    ResetRequired(Reset),
    Status(Status),
    MissingHobs,
}

impl Error {
    #[cfg_attr(
        not(target_arch = "x86_64"),
        expect(dead_code, reason = "only long mode calls the FSP")
    )]
    pub(crate) fn check(status: u32) -> Result<(), Self> {
        match status {
            0 => Ok(()),
            0x4000_0001 => Err(Self::ResetRequired(Reset::Cold)),
            0x4000_0002 => Err(Self::ResetRequired(Reset::Warm)),
            0x4000_0003..=0x4000_0008 => {
                Err(Self::ResetRequired(Reset::Platform((status & 0xf) as u8)))
            }
            error => Err(Self::Status(Status(error))),
        }
    }
}
