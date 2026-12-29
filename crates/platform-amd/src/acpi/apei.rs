// SPDX-License-Identifier: MIT OR Apache-2.0

use alloc::vec::Vec;

use fstart_acpi::cper::{self, Entry, Severity};
use fstart_acpi::hest::{self, Bank, MachineCheck};
use fstart_driver_amd::apob::event::AblError;
use fstart_driver_amd::ccx::ras::Record;

const POLL_MS: u32 = 5000;

/// Maximum boot error region Linux prints and decodes (`ACPI_BERT_PRINT_MAX_LEN`
/// is 1 KiB in `drivers/acpi/apei/bert.c`; 3 MCA entries = 908 bytes).
pub const PRINTABLE: usize = 1023;

#[derive(Debug, Clone, Copy)]
pub struct Apei {
    pub mcg_cap: u64,
    pub threshold: u16,
    pub boot_errors: (u64, u32),
}

pub fn tables(apei: &Apei) -> Vec<Vec<u8>> {
    let count = (apei.mcg_cap & 0xff).min(64) as u8;
    let banks: Vec<Bank> = (0..count).map(Bank::smca).collect();
    let sources = [
        (
            MachineCheck::Exception {
                source_id: 1,
                flags: 0,
                global_capability: apei.mcg_cap,
                global_control: u64::MAX,
            },
            &banks[..],
        ),
        (
            MachineCheck::Corrected {
                source_id: 2,
                flags: 0,
                poll_ms: POLL_MS,
                threshold: apei.threshold.into(),
            },
            &banks[..],
        ),
    ];
    let hest = hest::table(
        fstart_acpi::OEM_ID,
        fstart_acpi::OEM_TABLE_ID,
        fstart_acpi::OEM_REVISION,
        &sources,
    );
    let (address, length) = apei.boot_errors;
    let mut bert = Vec::new();
    fstart_acpi::Aml::to_aml_bytes(
        &fstart_acpi::bert::BERT::new(
            fstart_acpi::OEM_ID,
            fstart_acpi::OEM_TABLE_ID,
            fstart_acpi::OEM_REVISION,
            length,
            address,
        ),
        &mut bert,
    );
    alloc::vec![hest, bert]
}

fn severity(record: &Record) -> Severity {
    if record.fatal() {
        Severity::Fatal
    } else if record.uncorrected() {
        Severity::Recoverable
    } else {
        Severity::Corrected
    }
}

/// fstart's section of an error the ABL logged (an OEM section: UEFI
/// N.2.3 lets a producer define its own), next to the standard section
/// that classifies it, with what that one has no field for. 16 bytes,
/// little endian:
///
/// | Offset | Size | |
/// |---|---|---|
/// | 0 | 4 | the ABL's event id (`apob::event::id`) |
/// | 4 | 4 | its data A, as the ABL logged it |
/// | 8 | 4 | its data B, as the ABL logged it |
/// | 12 | 3 | socket, channel, DIMM it names; FFh where it names none |
/// | 15 | 1 | 0 |
pub const ABL_EVENT: [u8; 16] = cper::guid(
    0x7dea_91eb,
    0xa65e,
    0x4cb6,
    [0xb0, 0x03, 0x6f, 0xb4, 0x40, 0x86, 0xc0, 0x0e],
);

/// Wire layout of [`ABL_EVENT`] (16 bytes, little-endian).
#[repr(C)]
#[derive(
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
    zerocopy::Unaligned,
)]
struct AblEventSection {
    event: zerocopy::little_endian::U32,
    data_a: zerocopy::little_endian::U32,
    data_b: zerocopy::little_endian::U32,
    place: [u8; 3],
    reserved: u8,
}

const _: () = assert!(core::mem::size_of::<AblEventSection>() == 16);

fn abl_event(error: &AblError) -> Vec<u8> {
    use zerocopy::{IntoBytes, little_endian::U32};
    let (event, data_a, data_b, place) = match *error {
        AblError::Dimm {
            event,
            socket,
            channel,
            dimm,
            data_a,
            data_b,
        } => (event, data_a, data_b, [socket, channel, dimm]),
        AblError::CcdBist { data_a, data_b } => (
            fstart_driver_amd::apob::event::id::CCD_BIST,
            data_a,
            data_b,
            [0xff; 3],
        ),
        AblError::Pmic {
            event,
            socket,
            channel,
            dimm,
            data_a,
            data_b,
            ..
        } => (event, data_a, data_b, [socket, channel, dimm]),
    };
    AblEventSection {
        event: U32::new(event),
        data_a: U32::new(data_a),
        data_b: U32::new(data_b),
        place,
        reserved: 0,
    }
    .as_bytes()
    .to_vec()
}

fn fru_text(socket: u8, channel: u8, dimm: u8, what: &str) -> [u8; 20] {
    let mut text = [0u8; 20];
    let mut out = &mut text[..];
    let _ = core::fmt::Write::write_fmt(
        &mut Cursor(&mut out),
        format_args!("S{socket} C{channel} D{dimm} {what}"),
    );
    text
}

struct Cursor<'a, 'b>(&'a mut &'b mut [u8]);

impl core::fmt::Write for Cursor<'_, '_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let n = s.len().min(self.0.len());
        let (head, tail) = core::mem::take(self.0).split_at_mut(n);
        head.copy_from_slice(&s.as_bytes()[..n]);
        *self.0 = tail;
        Ok(())
    }
}

fn abl_entries(error: &AblError, cpuid: u32, brand: &[u8; 48]) -> Vec<Entry> {
    use fstart_driver_amd::apob::event::id;
    let dimm = |socket: u8, channel: u8, dimm: u8, kind| {
        cper::platform_memory(&cper::MemoryError {
            status: Some(cper::MEMORY_DATA_ERROR),
            node: Some(socket.into()),
            card: Some(channel.into()),
            module: Some(dimm.into()),
            kind,
        })
    };
    let standard = match *error {
        AblError::Dimm {
            event,
            socket,
            channel,
            dimm: module,
            ..
        } => Entry {
            section: cper::PLATFORM_MEMORY,
            severity: Severity::Fatal,
            data: dimm(socket, channel, module, Some(cper::MEMORY_MAP_OUT)),
            fru_text: Some(fru_text(
                socket,
                channel,
                module,
                if event == id::PMU_TRAINING {
                    "train"
                } else {
                    "test"
                },
            )),
        },
        // Its data is not documented: the ABL event section has it, not
        // the processor section's target address.
        AblError::CcdBist { .. } => Entry {
            section: cper::PROCESSOR_GENERIC,
            severity: Severity::Fatal,
            data: cper::processor_generic(cpuid, brand),
            fru_text: None,
        },
        AblError::Pmic {
            event,
            socket,
            channel,
            dimm: module,
            fatal,
            ..
        } => Entry {
            section: cper::PLATFORM_MEMORY,
            severity: if fatal {
                Severity::Fatal
            } else {
                Severity::Recoverable
            },
            data: dimm(socket, channel, module, None),
            fru_text: Some(fru_text(
                socket,
                channel,
                module,
                if event == id::PMIC { "PMIC" } else { "PMIC RT" },
            )),
        },
    };
    let event = Entry {
        section: ABL_EVENT,
        severity: standard.severity,
        data: abl_event(error),
        fru_text: standard.fru_text,
    };
    alloc::vec![standard, event]
}

pub fn abl_errors(
    apob: &fstart_driver_amd::apob::Apob<'_>,
    bits: fstart_driver_amd::apob::event::DimmBits,
) -> Vec<AblError> {
    let mut events = 0u32;
    let errors: Vec<AblError> = fstart_driver_amd::apob::event::all_events(apob)
        .flatten()
        .inspect(|_| events += 1)
        .flat_map(|(_, event)| event.errors(bits))
        .collect();
    fstart_log::info!(
        "ras: the ABL's event log: {} events, {} errors",
        events,
        errors.len() as u32
    );
    errors
}

pub fn boot_error_region(
    records: &[Record],
    abl: &[AblError],
    cpuid: [u32; 4],
    brand: &[u8; 48],
    capacity: usize,
) -> (Vec<u8>, usize) {
    let mut errors: Vec<Vec<Entry>> = records
        .iter()
        .flat_map(|record| mca_entries(record, cpuid))
        .map(|entry| alloc::vec![entry])
        .chain(abl.iter().map(|error| abl_entries(error, cpuid[0], brand)))
        .collect();
    errors.sort_by_key(|entries| entries.iter().map(|e| rank(e.severity)).min());
    within(errors, capacity)
}

pub(crate) fn within(errors: Vec<Vec<Entry>>, capacity: usize) -> (Vec<u8>, usize) {
    let mut length = cper::STATUS_HEADER;
    let fit = errors
        .iter()
        .take_while(|entries| {
            length += entries.iter().map(Entry::encoded_len).sum::<usize>();
            length <= capacity
        })
        .count();
    let omitted = errors.len() - fit;
    let entries: Vec<Entry> = errors.into_iter().take(fit).flatten().collect();
    (cper::status_block(&entries), omitted)
}

pub(crate) const fn rank(severity: Severity) -> u8 {
    match severity {
        Severity::Fatal => 0,
        Severity::Recoverable => 1,
        Severity::Corrected => 2,
        Severity::Informational => 3,
    }
}

/// The data entries of an MCA bank's errors: its SMCA registers from
/// MCA_STATUS to MCA_MISC1, as Linux's decoding reads them
/// (arch/x86/kernel/cpu/mce/apei.c, `apei_smca_report_x86_error`): the
/// error from the first two, MCA_STATUS and MCA_ADDR, with MCA_MISC0,
/// MCA_IPID and MCA_SYND; MCA_DESTAT and MCA_DEADDR it does not read. So
/// a deferred error that only MCA_DESTAT holds goes in the first two too
/// (the raw registers stay where they are), and a bank with two errors,
/// one in each log, is two entries. A deferred error logged in both
/// (MCA_CONFIG[LogDeferredInMcaStat]) is one.
fn mca_entries(record: &Record, cpuid: [u32; 4]) -> impl Iterator<Item = Entry> {
    errors(record).map(move |error| mca_entry(&error, cpuid))
}

pub fn errors(record: &Record) -> impl Iterator<Item = Record> {
    use fstart_driver_amd::ccx::ras::McaStatus;
    let in_status = McaStatus::VALID.is_set(record.status);
    let in_destat = McaStatus::VALID.is_set(record.deferred_status);
    let logged_twice = McaStatus::DEFERRED.is_set(record.status)
        && (record.status, record.address) == (record.deferred_status, record.deferred_address);
    let status = in_status.then_some(*record);
    let deferred = (in_destat && !(in_status && logged_twice)).then_some(Record {
        status: record.deferred_status,
        address: record.deferred_address,
        ..*record
    });
    status.into_iter().chain(deferred)
}

pub fn alone(error: &Record) -> Record {
    Record {
        deferred_status: 0,
        deferred_address: 0,
        ..*error
    }
}

fn mca_entry(error: &Record, cpuid: [u32; 4]) -> Entry {
    let registers = [
        error.status,
        error.address,
        error.misc0,
        error.config,
        error.ipid,
        error.syndrome,
        0,
        error.deferred_status,
        error.deferred_address,
        error.misc1,
    ];
    Entry {
        section: cper::PROCESSOR_IA,
        severity: severity(&alone(error)),
        data: cper::processor_ia(
            error.cpu.into(),
            cpuid,
            0xc000_2001 + 16 * error.bank,
            &registers,
        ),
        fru_text: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_driver_amd::ccx::ras::Kind;

    struct Decoded {
        block_status: u32,
        severity: u32,
        entries: Vec<(u32, [u8; 16], Vec<u8>)>,
    }

    fn decode(region: &[u8]) -> Decoded {
        let u32_at =
            |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let block_status = u32_at(region, 0);
        let (raw_offset, raw_length) = (u32_at(region, 4), u32_at(region, 8));
        let data_length = u32_at(region, 12) as usize;
        let severity = u32_at(region, 16);
        assert_eq!((raw_offset, raw_length), (0, 0), "no raw data");
        assert_eq!(
            region.len(),
            20 + data_length,
            "one block, nothing after it"
        );
        let mut entries = Vec::new();
        let mut at = 20;
        while at < region.len() {
            let entry = &region[at..];
            let section: [u8; 16] = entry[..16].try_into().unwrap();
            let severity = u32_at(entry, 16);
            let revision = u16::from_le_bytes([entry[20], entry[21]]);
            let length = u32_at(entry, 24) as usize;
            assert!(revision >= 0x300, "a 72-byte header");
            entries.push((severity, section, entry[72..72 + length].to_vec()));
            at += 72 + length;
        }
        assert_eq!(at, region.len(), "the entries fill the block exactly");
        // Block status: entry count in bits 13:4, matching the entries.
        assert_eq!((block_status >> 4 & 0x3ff) as usize, entries.len());
        Decoded {
            block_status,
            severity,
            entries,
        }
    }

    fn context(section: &[u8]) -> (u32, Vec<u64>) {
        let validation = u64::from_le_bytes(section[..8].try_into().unwrap());
        let (infos, contexts) = (validation >> 2 & 0x3f, validation >> 8 & 0x3f);
        assert_eq!((infos, contexts), (1, 1));
        let context = &section[16 + 48 + 64 * infos as usize..];
        assert_eq!(
            u16::from_le_bytes([context[0], context[1]]),
            1,
            "MSR registers"
        );
        let size = u16::from_le_bytes([context[2], context[3]]) as usize;
        let msr = u32::from_le_bytes(context[4..8].try_into().unwrap());
        let registers = context[16..16 + size]
            .chunks(8)
            .map(|r| u64::from_le_bytes(r.try_into().unwrap()))
            .collect();
        (msr, registers)
    }

    #[test]
    fn several_errors_are_one_block_worst_first() {
        let error = |bank, status| Record {
            kind: Kind::Boot,
            cpu: 1,
            bank,
            status,
            ..Record::EMPTY
        };
        let corrected = 1 << 63;
        let deferred = 1 << 63 | 1 << 44;
        let fatal = 1 << 63 | 1 << 61 | 1 << 57;
        let records = [
            error(1, corrected),
            error(2, deferred),
            error(3, fatal),
            error(4, deferred),
        ];
        let (region, omitted) = boot_error_region(&records, &[], [0; 4], &[0; 48], 16 << 10);
        assert_eq!(omitted, 0);
        let decoded = decode(&region);
        assert_eq!(decoded.severity, Severity::Fatal as u32);
        assert_eq!(decoded.block_status & 0xf, 0b0111);
        let banks: Vec<u32> = decoded
            .entries
            .iter()
            .map(|(_, section, data)| {
                assert_eq!(section, &cper::PROCESSOR_IA);
                (context(data).0 - 0xc000_2001) / 16
            })
            .collect();
        assert_eq!(banks, [3, 2, 4, 1]);
        let severities: Vec<u32> = decoded.entries.iter().map(|e| e.0).collect();
        assert_eq!(severities, [1, 0, 0, 2]);
        let (three, _) = boot_error_region(&records[..3], &[], [0; 4], &[0; 48], 16 << 10);
        assert!(three.len() < 1024);
        let (two, omitted) = boot_error_region(&records, &[], [0; 4], &[0; 48], 20 + 2 * 296 + 295);
        assert_eq!(omitted, 2);
        let decoded = decode(&two);
        assert_eq!(decoded.entries.len(), 2);
        assert_eq!(decoded.entries[0].0, Severity::Fatal as u32);
    }

    #[test]
    fn the_abls_errors_keep_their_events() {
        let abl = [
            AblError::Dimm {
                event: 0x4001,
                socket: 0,
                channel: 3,
                dimm: 1,
                data_a: 0x2_0300,
                data_b: 0x77,
            },
            AblError::Pmic {
                event: 0x406b,
                socket: 1,
                channel: 11,
                dimm: 0,
                fatal: false,
                data_a: 0x10b01,
                data_b: 0x20,
            },
            AblError::CcdBist {
                data_a: 5,
                data_b: 0xdead_0001,
            },
        ];
        let (region, omitted) =
            boot_error_region(&[], &abl, [0xa10f11, 0, 0, 0], &[b'x'; 48], 16 << 10);
        assert_eq!(omitted, 0);
        let decoded = decode(&region);
        let sections: Vec<[u8; 16]> = decoded.entries.iter().map(|e| e.1).collect();
        assert_eq!(
            sections,
            [
                cper::PLATFORM_MEMORY,
                ABL_EVENT,
                cper::PROCESSOR_GENERIC,
                ABL_EVENT,
                cper::PLATFORM_MEMORY,
                ABL_EVENT
            ]
        );
        assert_eq!(decoded.entries[4].0, Severity::Recoverable as u32);
    }

    #[test]
    fn a_full_region_leaves_whole_errors_out() {
        let mca = |bank, status| Record {
            kind: Kind::Boot,
            cpu: 1,
            bank,
            status,
            ..Record::EMPTY
        };
        let records = [mca(1, 1 << 63 | 1 << 61 | 1 << 57), mca(2, 1 << 63)];
        let abl = [
            AblError::Pmic {
                event: 0x406e,
                socket: 0,
                channel: 1,
                dimm: 1,
                fatal: false,
                data_a: 0x10100,
                data_b: 0x8,
            },
            AblError::CcdBist {
                data_a: 9,
                data_b: 0,
            },
        ];
        let (all, omitted) = boot_error_region(&records, &abl, [0; 4], &[0; 48], 16 << 10);
        assert_eq!(omitted, 0);
        let (region, omitted) = boot_error_region(&records, &abl, [0; 4], &[0; 48], all.len() - 1);
        assert_eq!(omitted, 1);
        let decoded = decode(&region);
        assert_eq!(decoded.entries.len(), 5);
        assert_eq!(region.len(), all.len() - 296);
        let fatal = 20 + 296 + (72 + 192) + (72 + 16);
        let (region, omitted) = boot_error_region(&records, &abl, [0; 4], &[0; 48], fatal + 100);
        assert_eq!((omitted, decode(&region).entries.len()), (2, 3));
    }

    fn linux_mce(section: &[u8]) -> (u32, u64, u64, u64) {
        let (msr, registers) = context(section);
        assert_eq!(msr & 0xc000_2001, 0xc000_2001, "an SMCA MCA_STATUS");
        assert!(registers.len() >= 6);
        let bank = msr >> 4 & 0xff;
        (bank, registers[0], registers[1], registers[4])
    }

    #[test]
    fn deferred_errors_reach_the_os_as_linux_decodes_them() {
        let region =
            |records: &[Record]| boot_error_region(records, &[], [0; 4], &[0; 48], PRINTABLE).0;
        let deferred = 1 << 63 | 1 << 58 | 1 << 44 | 0x9b;
        let destat_only = Record {
            kind: Kind::Boot,
            cpu: 2,
            bank: 21,
            deferred_status: deferred,
            deferred_address: 0x2000,
            ipid: 0x96 << 32,
            ..Record::EMPTY
        };
        let decoded = decode(&region(&[destat_only]));
        assert_eq!(decoded.entries.len(), 1);
        assert_eq!(decoded.entries[0].0, Severity::Recoverable as u32);
        let section = &decoded.entries[0].2;
        assert_eq!(linux_mce(section), (21, deferred, 0x2000, 0x96 << 32));
        let (_, raw) = context(section);
        assert_eq!((raw[7], raw[8]), (deferred, 0x2000));

        let uc = 1 << 63 | 1 << 61 | 1 << 58 | 1 << 57 | 0x11b;
        let two = Record {
            status: uc,
            address: 0x1000,
            ..destat_only
        };
        let errors: Vec<_> = decode(&region(&[two]))
            .entries
            .iter()
            .map(|(severity, _, section)| (*severity, linux_mce(section)))
            .collect();
        assert_eq!(
            errors,
            [
                (Severity::Fatal as u32, (21, uc, 0x1000, 0x96 << 32)),
                (
                    Severity::Recoverable as u32,
                    (21, deferred, 0x2000, 0x96 << 32)
                ),
            ]
        );

        let twice = Record {
            status: deferred,
            address: 0x2000,
            ..destat_only
        };
        assert_eq!(decode(&region(&[twice])).entries.len(), 1);
    }

    #[test]
    fn four_errors_leave_the_least_out_of_a_printable_region() {
        let error = |bank, status| Record {
            kind: Kind::Boot,
            cpu: 1,
            bank,
            status,
            ..Record::EMPTY
        };
        let records = [
            error(1, 1 << 63),
            error(2, 1 << 63 | 1 << 44),
            error(3, 1 << 63 | 1 << 61 | 1 << 57),
            error(4, 1 << 63 | 1 << 44),
        ];
        let (region, omitted) = boot_error_region(&records, &[], [0; 4], &[0; 48], PRINTABLE);
        assert!(region.len() <= PRINTABLE);
        assert_eq!(omitted, 1);
        let banks: Vec<u32> = decode(&region)
            .entries
            .iter()
            .map(|(_, _, section)| linux_mce(section).0)
            .collect();
        assert_eq!(banks, [3, 2, 4], "the corrected one left out");
    }

    #[test]
    fn the_log_and_the_bmc_get_the_berts_errors() {
        use crate::smm::ras::{Event, sel};
        use zerocopy::IntoBytes;
        let deferred = 1 << 63 | 1 << 58 | 1 << 44 | 0x9b;
        let uc = 1 << 63 | 1 << 61 | 1 << 58 | 1 << 57 | 0x11b;
        let bank = Record {
            kind: Kind::Boot,
            cpu: 2,
            bank: 21,
            status: uc,
            address: 0x1000,
            deferred_status: deferred,
            deferred_address: 0x2000,
            ipid: 0x96 << 32,
            ..Record::EMPTY
        };
        let found: Vec<_> = errors(&bank).map(|e| (e.status, e.address)).collect();
        assert_eq!(found, [(uc, 0x1000), (deferred, 0x2000)]);
        let destat_only = Record {
            status: 0,
            address: 0,
            ..bank
        };
        let found: Vec<_> = errors(&destat_only).collect();
        assert_eq!(
            (found.len(), found[0].status, found[0].address),
            (1, deferred, 0x2000)
        );
        let event = sel(&Event::Mca(&alone(&found[0])));
        assert_eq!(&event.as_bytes()[10..], &[0x0c, 0xff, 0x6f, 0xa1, 2, 21]);
        let ce = Record {
            status: 1 << 63 | 0x11b,
            ..bank
        };
        let first = errors(&ce).next().unwrap();
        assert!(!alone(&first).uncorrected());
        assert!(errors(&ce).nth(1).unwrap().uncorrected());
    }

    #[test]
    fn mca_and_abl_errors_share_the_printable_region() {
        let mca = |bank, status| Record {
            kind: Kind::Boot,
            cpu: 1,
            bank,
            status,
            ..Record::EMPTY
        };
        let records = [mca(1, 1 << 63 | 1 << 61 | 1 << 57), mca(2, 1 << 63)];
        let abl = [
            AblError::Pmic {
                event: 0x406e,
                socket: 0,
                channel: 1,
                dimm: 1,
                fatal: false,
                data_a: 0x10100,
                data_b: 0x8,
            },
            AblError::CcdBist {
                data_a: 9,
                data_b: 3,
            },
        ];
        let (region, omitted) = boot_error_region(&records, &abl, [0; 4], &[0; 48], PRINTABLE);
        assert!(region.len() <= PRINTABLE);
        assert_eq!(omitted, 1);
        let sections: Vec<[u8; 16]> = decode(&region).entries.iter().map(|e| e.1).collect();
        assert_eq!(
            sections,
            [
                cper::PROCESSOR_IA,
                cper::PROCESSOR_GENERIC,
                ABL_EVENT,
                cper::PLATFORM_MEMORY,
                ABL_EVENT
            ],
            "the corrected MCA error left out"
        );
    }
}
