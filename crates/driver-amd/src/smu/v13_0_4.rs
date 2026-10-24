// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMU v13.0.4, the Phoenix die's BIOS mailbox (openSIL `SmuPhx`, AGESA
//! AmdNbioSmuV13). Only the response register moved from V10; the message
//! numbers are their own namespace (the OS driver's channel is another
//! one). The common transport is [`super::Smu`] with [`MAILBOX`].
//!
//! The vendor and openSIL clear the previous response without waiting for
//! it to be nonzero; the mailbox waits for it first, as coreboot does
//! ([`Mailbox::wait_before`]). After the PSP's ABL the response holds the
//! last message's status.
use crate::smn::SmnReg;
use crate::smu::Mailbox;

pub const MESSAGE: SmnReg = SmnReg::new(0x03b1_0528);
pub const RESPONSE: SmnReg = SmnReg::new(0x03b1_0578);
pub const ARGUMENTS: SmnReg = SmnReg::new(0x03b1_0998);
pub use crate::smu::TEST;
/// The CPU name string, dword `argument 0` ([`crate::ccx::brand::read`]).
pub const GET_NAME: u32 = 0x04;
/// Messages at or above this count are rejected by the firmware (openSIL
/// `SMC_Message_Count_PHX`).
pub const MESSAGE_COUNT: u32 = 0x69;
pub const MAILBOX: Mailbox = Mailbox {
    message: MESSAGE,
    response: RESPONSE,
    arguments: ARGUMENTS,
    wait_before: true,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_register() {
        assert_eq!(MAILBOX.response.address(), 0x03b1_0578);
        assert_eq!(MAILBOX.argument(5).address(), 0x03b1_09ac);
    }
}
