//! `SLOT_STATE` journal record parsing and two-sector scanning: arbitrary
//! flash contents never panic, and any accepted record round-trips through
//! `encode`/`parse`.
#![no_main]

use fstart_ffs::slot_state::{
    ERASED_BYTE, RECORD_SIZE, SECTOR_SIZE, SlotStateRecord, scan_journal, scan_sector,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(rec) = SlotStateRecord::parse(data) {
        assert_eq!(SlotStateRecord::parse(&rec.encode()), Ok(rec));
    }

    // Exercise arbitrary-length rejection paths.
    let _ = scan_sector(data);
    let mid = data.len() / 2;
    let _ = scan_journal(&data[..mid], &data[mid..]);

    // Populate two full 4 KiB erased sectors from `data` so libFuzzer reaches
    // multi-record scanning, conflict detection, and torn-write handling even
    // under the default 4096-byte `-max_len`.
    let mut sector0 = [ERASED_BYTE; SECTOR_SIZE];
    let mut sector1 = [ERASED_BYTE; SECTOR_SIZE];
    let s0 = &data[..mid.min(SECTOR_SIZE)];
    let s1 = &data[mid..data.len().min(mid + SECTOR_SIZE)];
    sector0[..s0.len()].copy_from_slice(s0);
    sector1[..s1.len()].copy_from_slice(s1);

    let _ = scan_sector(&sector0);
    let scan = scan_journal(&sector0, &sector1);
    if let Some(rec) = scan.record() {
        assert_eq!(SlotStateRecord::parse(&rec.encode()), Ok(rec));
    }

    if data.len() >= RECORD_SIZE
        && let Ok(rec) = SlotStateRecord::parse(&data[..RECORD_SIZE])
    {
        assert_eq!(SlotStateRecord::parse(&rec.encode()), Ok(rec));
    }
});
