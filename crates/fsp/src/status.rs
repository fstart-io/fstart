// SPDX-License-Identifier: MIT OR Apache-2.0
//! What an FSP call returns.

/// A reset the FSP asks the boot firmware to perform before going on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reset {
    Cold,
    Warm,
    /// One of the platform-specific requests, 3 to 8. The platform's
    /// integration guide says what each means.
    Platform(u8),
}

/// Why an FSP call did not succeed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a failure: the FSP finished a step that takes effect at reset.
    ResetRequired(Reset),
    /// An `EFI_STATUS` error code.
    Status(u32),
    /// The call succeeded without the hand-off blocks it must leave.
    MissingHobs,
}

impl Error {
    /// Decode the `EFI_STATUS` of a 32-bit FSP.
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
            error => Err(Self::Status(error)),
        }
    }
}
