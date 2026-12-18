// SPDX-License-Identifier: MIT OR Apache-2.0
//! TPM interfaces and the commands platform firmware sends.
//!
//! - [`tis`]: the FIFO interface of the TCG PC Client TIS 1.3 (TPM 1.2) and
//!   PTP (TPM 2.0), memory mapped at `FED4_0000h`.
//! - [`tpm12`], [`tpm20`]: the subset of the TPM 1.2 Main and TPM 2.0
//!   Library command sets that firmware needs for measured boot (startup,
//!   self test, PCR extend, physical presence and the platform hierarchy).
//!
//! Commands go through a [`Transport`], so the command sets do not depend
//! on how the TPM is attached.
#![no_std]

mod command;
pub mod crb;
pub mod tis;
pub mod tpm12;
pub mod tpm20;

pub use command::{Command, TpmCommandHeader, TpmResponseHeader};
use zerocopy::big_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

/// TPM failures as the firmware sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The interface did not reach the expected state in time.
    Timeout,
    /// The locality could not be claimed.
    Locality,
    /// The interface broke the transfer protocol (unexpected `Expect` or
    /// `dataAvail`).
    Protocol,
    /// The response is malformed or longer than the buffer.
    Response,
    /// The TPM returned this nonzero response code.
    Code(u32),
}

/// Byte transport of whole commands and responses.
pub trait Transport {
    /// Send `command` and read the response into `response`; returns the
    /// response length.
    fn transmit(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, Error>;

    /// Wait `ms` milliseconds before a command is retried.
    fn wait_ms(&mut self, ms: u32);

    /// Give the TPM up until the next command (relinquish the locality,
    /// go idle); the next `transmit` claims it again.
    fn release(&mut self) {}
}

/// TPM family, as the interface reports it or `TPM2_Startup` proves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Tpm12,
    Tpm20,
}

/// Restore the state the OS saved before S3, then relinquish the transport.
///
/// This is independent of measured boot: do not use cold-boot startup,
/// reset PCRs, or start a new event log on the way back to the OS. A TPM
/// that retained power may already be started; only that family's exact
/// already-started response is accepted. Other failures must prevent an
/// OS resume with an unrestored TPM.
pub fn resume<T: Transport + ?Sized>(tpm: &mut T, family: Family) -> Result<(), Error> {
    startup(tpm, family, true)
}

/// Firmware owns startup on both cold and retained paths. CLEAR is never used
/// as a fallback for a failed STATE command. Both relinquish locality.
pub fn startup<T: Transport + ?Sized>(
    tpm: &mut T,
    family: Family,
    resume: bool,
) -> Result<(), Error> {
    let (result, already_started) = match family {
        Family::Tpm12 => (
            tpm12::startup(
                tpm,
                if resume {
                    tpm12::StartupType::State
                } else {
                    tpm12::StartupType::Clear
                },
            ),
            tpm12::rc::INVALID_POSTINIT,
        ),
        Family::Tpm20 => (
            tpm20::startup(
                tpm,
                if resume {
                    tpm20::StartupType::State
                } else {
                    tpm20::StartupType::Clear
                },
            ),
            tpm20::rc::INITIALIZE,
        ),
    };
    tpm.release();
    match result {
        Err(Error::Code(code)) if code == already_started => Ok(()),
        result => result,
    }
}

/// TPM 2.0 hash algorithm identifiers (`TPM_ALG_ID`), also used for the
/// SHA-1 log of TPM 1.2.
pub mod alg {
    pub const SHA1: u16 = 0x0004;
    pub const SHA256: u16 = 0x000B;
    pub const SHA384: u16 = 0x000C;
    pub const SHA512: u16 = 0x000D;

    /// Digest size of a supported hash algorithm.
    pub const fn digest_size(alg: u16) -> Option<usize> {
        match alg {
            SHA1 => Some(20),
            SHA256 => Some(32),
            SHA384 => Some(48),
            SHA512 => Some(64),
            _ => None,
        }
    }
}

/// Largest command or response this crate builds or accepts.
pub const BUFFER_SIZE: usize = 1024;

/// Response header: tag, size and response code (both families).
pub(crate) const HEADER_SIZE: usize = core::mem::size_of::<TpmResponseHeader>();

/// Check the header of `response` and return the parameter area.
pub(crate) fn response_body(response: &[u8]) -> Result<&[u8], Error> {
    let (header, body) =
        TpmResponseHeader::ref_from_prefix(response).map_err(|_| Error::Response)?;
    if header.size.get() as usize != response.len() {
        return Err(Error::Response);
    }
    let code = header.code.get();
    if code != 0 {
        return Err(Error::Code(code));
    }
    Ok(body)
}

/// Codes that ask to send the command again later: TPM 2.0
/// `TPM_RC_YIELDED`, `TPM_RC_TESTING` (a self test runs, PFP §8.3) and
/// `TPM_RC_RETRY`; TPM 1.2 `TPM_RETRY` and `TPM_DOING_SELFTEST`.
const RETRY_CODES: [u32; 5] = [0x908, 0x90A, 0x922, 0x800, 0x802];
/// Retries of one command, 10 ms apart: longer than any self test.
pub(crate) const RETRIES: u32 = 500;

/// Send `command` built in a scratch buffer and return the checked body,
/// retrying while the TPM is busy.
pub(crate) fn execute<'a, T: Transport + ?Sized>(
    tpm: &mut T,
    command: &[u8],
    response: &'a mut [u8; BUFFER_SIZE],
) -> Result<&'a [u8], Error> {
    let mut len = tpm.transmit(command, response)?;
    for _ in 0..RETRIES {
        match response_body(&response[..len]) {
            Err(Error::Code(code)) if RETRY_CODES.contains(&code) => {
                tpm.wait_ms(10);
                len = tpm.transmit(command, response)?;
            }
            _ => break,
        }
    }
    response_body(&response[..len])
}

/// TIS and CRB have a delay, not a clock. Check again after the last delay.
fn poll_us<T>(
    delay: &mut impl embedded_hal::delay::DelayNs,
    timeout_us: u32,
    mut check: impl FnMut() -> Option<T>,
) -> Option<T> {
    const POLL_US: u32 = 10;
    for _ in 0..timeout_us.div_ceil(POLL_US) {
        if let Some(value) = check() {
            return Some(value);
        }
        delay.delay_us(POLL_US);
    }
    check()
}

/// Big-endian reader over a response body.
pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }
    pub(crate) fn read<T: FromBytes + KnownLayout + Immutable + Unaligned>(
        &mut self,
    ) -> Result<&'a T, Error> {
        let (value, rest) = T::ref_from_prefix(self.0).map_err(|_| Error::Response)?;
        self.0 = rest;
        Ok(value)
    }
    pub(crate) fn bytes(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let (head, tail) = self.0.split_at_checked(len).ok_or(Error::Response)?;
        self.0 = tail;
        Ok(head)
    }
    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        Ok(self.read::<U16>()?.get())
    }
    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        Ok(self.read::<U32>()?.get())
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;

    struct Tpm {
        result: Result<(), Error>,
        command: [u8; 12],
        commands: usize,
        released: bool,
    }

    impl Tpm {
        fn new(result: Result<(), Error>) -> Self {
            Self {
                result,
                command: [0; 12],
                commands: 0,
                released: false,
            }
        }
    }

    impl Transport for Tpm {
        fn transmit(&mut self, command: &[u8], response: &mut [u8]) -> Result<usize, Error> {
            assert!(!self.released);
            self.command.copy_from_slice(command);
            self.commands += 1;
            let code = match self.result {
                Ok(()) => 0,
                Err(Error::Code(code)) => code,
                Err(error) => return Err(error),
            };
            let tag: u16 = if command[..2] == [0x80, 0x01] {
                0x8001
            } else {
                0x00C4
            };
            response[..2].copy_from_slice(&tag.to_be_bytes());
            response[2..6].copy_from_slice(&10u32.to_be_bytes());
            response[6..10].copy_from_slice(&code.to_be_bytes());
            Ok(10)
        }

        fn wait_ms(&mut self, _: u32) {}

        fn release(&mut self) {
            assert!(!self.released);
            self.released = true;
        }
    }

    #[test]
    fn resume_sends_only_startup_state_for_each_family() {
        for (family, command) in [
            (Family::Tpm12, [0, 0xC1, 0, 0, 0, 12, 0, 0, 0, 0x99, 0, 2]),
            (Family::Tpm20, [0x80, 1, 0, 0, 0, 12, 0, 0, 1, 0x44, 0, 1]),
        ] {
            let mut tpm = Tpm::new(Ok(()));
            assert_eq!(resume(&mut tpm, family), Ok(()));
            assert_eq!(tpm.command, command);
            assert_eq!(tpm.commands, 1);
            assert!(tpm.released);
        }
    }

    #[test]
    fn cold_startup_sends_clear_and_releases_locality() {
        for (family, typ) in [(Family::Tpm12, 1), (Family::Tpm20, 0)] {
            let mut tpm = Tpm::new(Ok(()));
            startup(&mut tpm, family, false).unwrap();
            assert_eq!(&tpm.command[10..], &[0, typ]);
            assert_eq!(tpm.commands, 1);
            assert!(tpm.released);
        }
    }

    #[test]
    fn resume_accepts_only_the_matching_already_started_response() {
        for (family, accepted, rejected) in [
            (
                Family::Tpm12,
                tpm12::rc::INVALID_POSTINIT,
                tpm20::rc::INITIALIZE,
            ),
            (
                Family::Tpm20,
                tpm20::rc::INITIALIZE,
                tpm12::rc::INVALID_POSTINIT,
            ),
        ] {
            for (code, expected) in [(accepted, Ok(())), (rejected, Err(Error::Code(rejected)))] {
                let mut tpm = Tpm::new(Err(Error::Code(code)));
                assert_eq!(resume(&mut tpm, family), expected);
                assert_eq!(tpm.commands, 1);
                assert!(tpm.released);
            }
        }
    }

    #[test]
    fn resume_propagates_other_failures_and_releases_the_transport() {
        for family in [Family::Tpm12, Family::Tpm20] {
            for error in [
                Error::Timeout,
                Error::Locality,
                Error::Protocol,
                Error::Response,
                Error::Code(3),
            ] {
                let mut tpm = Tpm::new(Err(error));
                assert_eq!(resume(&mut tpm, family), Err(error));
                assert_eq!(tpm.commands, 1);
                assert!(tpm.released);
            }
        }
    }
}
