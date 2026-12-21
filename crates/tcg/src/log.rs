// SPDX-License-Identifier: MIT OR Apache-2.0
//! The TCG event log in a caller-provided buffer.
//!
//! - SHA-1 format (TPM 1.2): `TCG_PCClientPCREvent` entries (Conventional
//!   BIOS 1.21 §11.1.1, EFI Platform 1.22), after its Spec ID events.
//! - Crypto-agile format (TPM 2.0): a `TCG_PCClientPCREvent` carrying
//!   `TCG_EfiSpecIdEvent`, then `TCG_PCR_EVENT2` entries (PFP 1.06 §10).
//!
//! All fields are little-endian. The buffer past the last entry stays zero,
//! so a later boot component can find the end by the first entry whose PCR
//! index and event type are both zero (`EV_PREBOOT_CERT` is reserved).

use fstart_crypto::pcr::{MAX_DIGEST_SIZE, digest_size};
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::event::EV_NO_ACTION;

/// Wire header of a legacy SHA-1 `TCG_PCClientPCREvent` entry (32 bytes).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct PcrEvent {
    pub pcr_index: U32,
    pub event_type: U32,
    pub digest: [u8; 20],
    pub event_size: U32,
}

/// Wire prefix of a crypto-agile `TCG_PCR_EVENT2` entry (12 bytes).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct PcrEvent2Prefix {
    pub pcr_index: U32,
    pub event_type: U32,
    pub digest_count: U32,
}

/// Common 24-byte wire prefix of `TCG_PCClientSpecIdEventStruct` / `TCG_EfiSpecIdEvent`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct SpecIdEventPrefix {
    pub signature: [u8; 16],
    pub platform_class: U32,
    pub spec_version_minor: u8,
    pub spec_version_major: u8,
    pub spec_errata: u8,
    pub uintn_size: u8,
}

/// Wire entry of `TCG_EfiSpecIdEventAlgorithmSize` (4 bytes).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct AlgorithmSize {
    pub algorithm_id: U16,
    pub digest_size: U16,
}

/// Banks a log can describe.
pub const MAX_BANKS: usize = 4;

/// Log entry layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Sha1,
    CryptoAgile,
}

/// The log does not have room for an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// Why a digest bank rejected a push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushError {
    /// The algorithm is unknown or its digest length does not match.
    InvalidDigest,
    /// All [`MAX_BANKS`] slots are occupied.
    Full,
}

/// One digest per bank of a measurement.
#[derive(Clone, Copy)]
pub struct Digests {
    entries: [(u16, [u8; MAX_DIGEST_SIZE]); MAX_BANKS],
    count: usize,
}

impl Digests {
    pub const fn new() -> Self {
        Self {
            entries: [(0, [0; MAX_DIGEST_SIZE]); MAX_BANKS],
            count: 0,
        }
    }

    /// Add `digest` for `alg`, or return why the bank rejected it.
    pub fn push(&mut self, alg: u16, digest: &[u8]) -> Result<(), PushError> {
        let expected = digest_size(alg).ok_or(PushError::InvalidDigest)?;
        if digest.len() != expected {
            return Err(PushError::InvalidDigest);
        }
        let (slot_alg, slot) = self.entries.get_mut(self.count).ok_or(PushError::Full)?;
        *slot_alg = alg;
        slot[..expected].copy_from_slice(digest);
        self.count += 1;
        Ok(())
    }

    /// `(algorithm, digest)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (u16, &[u8])> {
        self.entries[..self.count]
            .iter()
            .map(|(alg, digest)| (*alg, &digest[..digest_size(*alg).unwrap_or(0)]))
    }

    pub fn get(&self, alg: u16) -> Option<&[u8]> {
        self.iter().find(|(a, _)| *a == alg).map(|(_, d)| d)
    }
}

impl Default for Digests {
    fn default() -> Self {
        Self::new()
    }
}

/// An event log being written.
pub struct EventLog {
    buf: &'static mut [u8],
    used: usize,
    last: Option<usize>,
    format: Format,
}

/// `TCG_EfiSpecIdEvent.platformClass` (TCG ACPI client/server).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum PlatformClass {
    Client = 0,
    Server = 1,
}

impl EventLog {
    /// A SHA-1 log, starting with the Specification ID events (not
    /// extended): "Spec ID Event00" of the Conventional BIOS spec 1.21
    /// (§11.3.4.1) and, for a UEFI payload, "Spec ID Event02" of the EFI
    /// Platform spec 1.22 (§7.4); clears `buf`.
    pub fn sha1(buf: &'static mut [u8], class: PlatformClass, uefi: bool) -> Result<Self, Full> {
        buf.fill(0);
        let mut log = Self {
            buf,
            used: 0,
            last: None,
            format: Format::Sha1,
        };
        // signature, platformClass, specVersionMinor 2, specVersionMajor 1,
        // specErrata, reserved (Event00) or uintnSize (Event02),
        // vendorInfoSize 0.
        #[derive(Clone, Copy, IntoBytes, Immutable)]
        #[repr(C)]
        struct Sha1SpecIdEvent {
            prefix: SpecIdEventPrefix,
            vendor_info_size: u8,
        }
        let spec_id = |signature: &[u8; 16], errata: u8, fifth: u8| Sha1SpecIdEvent {
            prefix: SpecIdEventPrefix {
                signature: *signature,
                platform_class: U32::new(class as u32),
                spec_version_minor: 2,
                spec_version_major: 1,
                spec_errata: errata,
                uintn_size: fifth,
            },
            vendor_info_size: 0,
        };
        log.append_sha1_entry(
            0,
            EV_NO_ACTION,
            &[0; 20],
            spec_id(b"Spec ID Event00\0", 1, 0).as_bytes(),
        )?;
        if uefi {
            log.append_sha1_entry(
                0,
                EV_NO_ACTION,
                &[0; 20],
                spec_id(b"Spec ID Event02\0", 2, 2).as_bytes(),
            )?;
        }
        Ok(log)
    }

    /// A crypto-agile log for `banks`, starting with the Specification ID
    /// Version event (PFP §10.4.5.1); clears `buf`.
    pub fn crypto_agile(
        buf: &'static mut [u8],
        banks: &[u16],
        class: PlatformClass,
    ) -> Result<Self, Full> {
        buf.fill(0);
        let mut log = Self {
            buf,
            used: 0,
            last: None,
            format: Format::CryptoAgile,
        };
        let banks = &banks[..banks.len().min(MAX_BANKS)];
        #[derive(Clone, Copy, IntoBytes, Immutable)]
        #[repr(C)]
        struct SpecId03Header {
            prefix: SpecIdEventPrefix,
            number_of_algorithms: U32,
        }
        let header = SpecId03Header {
            prefix: SpecIdEventPrefix {
                signature: *b"Spec ID Event03\0",
                platform_class: U32::new(class as u32),
                // familyVersionMinor 0, familyVersionMajor 2, specRevision 106,
                // uintnSize 2 (UINT64).
                spec_version_minor: 0,
                spec_version_major: 2,
                spec_errata: 106,
                uintn_size: 2,
            },
            number_of_algorithms: U32::new(banks.len() as u32),
        };
        let mut spec_id = [0u8; core::mem::size_of::<SpecId03Header>()
            + core::mem::size_of::<AlgorithmSize>() * MAX_BANKS
            + 1];
        let hdr_len = core::mem::size_of::<SpecId03Header>();
        spec_id[..hdr_len].copy_from_slice(header.as_bytes());
        let mut at = hdr_len;
        for &alg in banks {
            let entry = AlgorithmSize {
                algorithm_id: U16::new(alg),
                digest_size: U16::new(digest_size(alg).unwrap_or(0) as u16),
            };
            let entry_bytes = entry.as_bytes();
            spec_id[at..at + entry_bytes.len()].copy_from_slice(entry_bytes);
            at += entry_bytes.len();
        }
        // vendorInfoSize 0.
        at += 1;
        log.append_sha1_entry(0, EV_NO_ACTION, &[0; 20], &spec_id[..at])?;
        Ok(log)
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// Physical address of the log.
    pub fn base(&self) -> u64 {
        self.buf.as_ptr() as u64
    }

    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    /// Bytes written so far.
    pub fn used(&self) -> usize {
        self.used
    }

    /// Offset of the last entry.
    pub fn last_entry(&self) -> Option<usize> {
        self.last
    }

    /// Give the log area back: the whole buffer and the bytes used.
    pub fn into_area(self) -> (&'static mut [u8], usize) {
        (self.buf, self.used)
    }

    /// The entries written so far.
    pub fn bytes(&self) -> &[u8] {
        &self.buf[..self.used]
    }

    fn reserve(&mut self, size: usize) -> Result<&mut [u8], Full> {
        let start = self.used;
        let end = start.checked_add(size).ok_or(Full)?;
        if end > self.buf.len() {
            return Err(Full);
        }
        self.last = Some(start);
        self.used = end;
        Ok(&mut self.buf[start..end])
    }

    fn append_sha1_entry(
        &mut self,
        pcr: u32,
        event_type: u32,
        digest: &[u8],
        event: &[u8],
    ) -> Result<(), Full> {
        let mut digest_arr = [0u8; 20];
        digest_arr.copy_from_slice(&digest[..20]);
        let header = PcrEvent {
            pcr_index: U32::new(pcr),
            event_type: U32::new(event_type),
            digest: digest_arr,
            event_size: U32::new(event.len() as u32),
        };
        let hdr_len = core::mem::size_of::<PcrEvent>();
        let entry = self.reserve(hdr_len + event.len())?;
        entry[..hdr_len].copy_from_slice(header.as_bytes());
        entry[hdr_len..].copy_from_slice(event);
        Ok(())
    }

    /// Append an entry with the digests of every bank (only SHA-1 for the
    /// SHA-1 format).
    pub fn append(
        &mut self,
        pcr: u32,
        event_type: u32,
        digests: &Digests,
        event: &[u8],
    ) -> Result<(), Full> {
        match self.format {
            Format::Sha1 => {
                let digest = digests
                    .get(fstart_crypto::pcr::ALG_SHA1)
                    .unwrap_or(&[0; 20]);
                self.append_sha1_entry(pcr, event_type, digest, event)
            }
            Format::CryptoAgile => {
                let digest_bytes: usize = digests.iter().map(|(_, d)| 2 + d.len()).sum();
                let prefix = PcrEvent2Prefix {
                    pcr_index: U32::new(pcr),
                    event_type: U32::new(event_type),
                    digest_count: U32::new(digests.count as u32),
                };
                let prefix_len = core::mem::size_of::<PcrEvent2Prefix>();
                let entry = self.reserve(prefix_len + digest_bytes + 4 + event.len())?;
                entry[..prefix_len].copy_from_slice(prefix.as_bytes());
                let mut at = prefix_len;
                for (alg, digest) in digests.iter() {
                    entry[at..at + 2].copy_from_slice(U16::new(alg).as_bytes());
                    entry[at + 2..at + 2 + digest.len()].copy_from_slice(digest);
                    at += 2 + digest.len();
                }
                entry[at..at + 4].copy_from_slice(U32::new(event.len() as u32).as_bytes());
                entry[at + 4..].copy_from_slice(event);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_crypto::pcr::ALG_SHA1;

    fn leak(size: usize) -> &'static mut [u8] {
        Box::leak(vec![0xAAu8; size].into_boxed_slice())
    }

    extern crate std;
    use std::boxed::Box;
    use std::vec;

    #[test]
    fn full_log_is_refused() {
        let mut log = EventLog::sha1(leak(32 + 25 + 40), PlatformClass::Client, false).unwrap();
        let mut digests = Digests::new();
        digests.push(ALG_SHA1, &[1; 20]).unwrap();
        assert_eq!(log.append(0, 1, &digests, &[0; 8]), Ok(()));
        assert_eq!(log.append(0, 1, &digests, &[]), Err(Full));
    }

    #[test]
    fn digest_bank_errors_are_explicit() {
        let mut digests = Digests::new();
        for (alg, digest) in [
            (fstart_crypto::pcr::ALG_SHA512, &[0u8; 65][..]),
            (ALG_SHA1, &[0u8; 19][..]),
            (0xffff, &[0u8; 20][..]),
        ] {
            assert_eq!(digests.push(alg, digest), Err(PushError::InvalidDigest));
            assert_eq!(digests.iter().count(), 0);
        }

        for _ in 0..MAX_BANKS {
            digests.push(ALG_SHA1, &[1; 20]).unwrap();
        }
        assert_eq!(digests.push(ALG_SHA1, &[1; 20]), Err(PushError::Full));
        assert_eq!(digests.iter().count(), MAX_BANKS);
    }
}
