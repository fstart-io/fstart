// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared RS/Brh DDR5 record reader, not SP3's DDR4 schema.
//! Wire definitions: openSIL ApobCmn.h APOB_D5_SPD_STRUCT and Apob.h
//! APOB_MEM_DMI_PHYSICAL_DIMM: 40ch strides, SPD at +0ch, 12 described
//! positions in 24 allocated records, matching the 8/8 seeds.
//! Allocation capacity is not population. No EEPROM/controller accesses.
use crate::apob::{Apob, ApobError, group};
use tock_registers::{LocalRegisterCopy, register_bitfields};
use zerocopy::{
    FromBytes, Immutable, KnownLayout, Unaligned,
    little_endian::{U16, U32},
};
register_bitfields![u8,
    /// APOB_MEM_DMI_PHYSICAL_DIMM byte 0.
    Location [
        SOCKET OFFSET(0) NUMBITS(2) [],
        CHANNEL OFFSET(2) NUMBITS(4) [],
        DIMM OFFSET(6) NUMBITS(1) [],
        PRESENT OFFSET(7) NUMBITS(1) []
    ]
];
pub const MAX_POSITIONS: usize = 48;
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct SpdRecord {
    dram_down: u8,
    present: u8,
    _padding: [u8; 2],
    _address: U32,
    pub socket: u8,
    pub channel: u8,
    pub dimm: u8,
    shadow: u8,
    pub data: [u8; 1024],
}
#[derive(FromBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
pub struct Position {
    location: u8,
    _spd_address: u8,
    _handle: U16,
    clock_mhz: U16,
    voltage_mv: U16,
}
impl Position {
    pub fn socket(&self) -> u8 {
        LocalRegisterCopy::<u8, Location::Register>::new(self.location).read(Location::SOCKET)
    }
    pub fn channel(&self) -> u8 {
        LocalRegisterCopy::<u8, Location::Register>::new(self.location).read(Location::CHANNEL)
    }
    pub fn dimm(&self) -> u8 {
        LocalRegisterCopy::<u8, Location::Register>::new(self.location).read(Location::DIMM)
    }
    pub fn present(&self) -> bool {
        LocalRegisterCopy::<u8, Location::Register>::new(self.location).is_set(Location::PRESENT)
    }
    pub fn configured_mts(&self) -> Option<u16> {
        self.clock_mhz.get().checked_mul(2)
    }
    pub fn voltage_mv(&self) -> u16 {
        self.voltage_mv.get()
    }
}
pub struct Memory<'a> {
    pub positions: &'a [Position],
    records: [&'a [SpdRecord]; 2],
    /// Capability only; this does not prove active Chipkill/SECDED policy.
    pub ecc_capable: bool,
}
fn find_spd<'a>(
    sets: [&'a [SpdRecord]; 2],
    socket: u8,
    channel: u8,
    dimm: u8,
    present_match: Option<bool>,
) -> Option<&'a SpdRecord> {
    let records = if socket == 1 && !sets[1].is_empty() {
        sets[1]
    } else {
        sets[0]
    };
    records.iter().find(|r| {
        present_match.is_none_or(|p| (r.present == 1) == p)
            && (r.socket, r.channel, r.dimm) == (socket, channel, dimm)
    })
}

impl Memory<'_> {
    pub fn spd(&self, position: &Position) -> Option<&SpdRecord> {
        find_spd(
            self.records,
            position.socket(),
            position.channel(),
            position.dimm(),
            Some(position.present()),
        )
    }
}
/// Strict one-socket Genoa 18h profile. Do not silently accept Siena/other
/// versions, orphan SPDs, duplicate slots, stale shadow presence or truncation.
pub fn read<'a>(apob: &Apob<'a>) -> Result<Memory<'a>, ApobError> {
    if apob.version() != 0x18 {
        return Err(ApobError::Version(apob.version()));
    }
    read_ddr5(apob, false)
}

/// The 1/11h lookup of the dies that walk the complete stored array rather
/// than using the SPD header's product as the array length: Brh (V241
/// ApobBrhDxe; openSIL ApobGetDimmSpdDataBrh) and Phx. The DMI list still
/// determines physical slot inventory. Shadow flags cannot add a DIMM.
#[cfg(any(test, feature = "smbios"))]
fn read_all<'a>(apob: &Apob<'a>) -> Result<Memory<'a>, ApobError> {
    read_ddr5(apob, true)
}

fn read_ddr5<'a>(apob: &Apob<'a>, brh: bool) -> Result<Memory<'a>, ApobError> {
    let spd = apob.find(group::MEMORY, 17, 0)?;
    let dmi = apob.find(8, 8, 0)?;
    let bad = || ApobError::Value {
        group: 8,
        kind: 8,
        value: 0,
    };
    let dimms = spd.byte(0x30)?;
    let channels = spd.byte(0x31)?;
    let per_socket = usize::from(dimms) * usize::from(channels);
    let count = usize::from(dmi.byte(0x31)?);
    let sockets = if per_socket != 0 && count.is_multiple_of(per_socket) {
        count / per_socket
    } else {
        0
    };
    let kind = dmi.byte(0x30)?;
    if dimms == 0
        || dimms > 2
        || channels == 0
        || channels > 12
        || !matches!(sockets, 1 | 2)
        || kind & 0x7f != 0x22
        || spd.bytes().len() < 0x34
        || !(spd.bytes().len() - 0x34).is_multiple_of(size_of::<SpdRecord>())
    {
        return Err(bad());
    }
    let sockets = sockets as u8;
    let capacity = (spd.bytes().len() - 0x34) / size_of::<SpdRecord>();
    if capacity > MAX_POSITIONS {
        return Err(bad());
    }
    let all = spd.slice::<SpdRecord>(0x34, capacity)?;
    let records0 = if brh {
        all
    } else {
        &all[..count.min(capacity)]
    };
    // On 2P Brh, socket 1's SPD array may live in record 1/17 instance 0x100
    // while 8/8 covers both sockets (measured on 2P Turin2D24TM3).
    let (records1, cap1): (&[SpdRecord], usize) = if brh && sockets == 2 {
        match apob.find(group::MEMORY, 17, 0x100) {
            Ok(spd1) => {
                if spd1.byte(0x30)? != dimms
                    || spd1.byte(0x31)? != channels
                    || spd1.bytes().len() < 0x34
                    || !(spd1.bytes().len() - 0x34).is_multiple_of(size_of::<SpdRecord>())
                {
                    return Err(bad());
                }
                let cap1 = (spd1.bytes().len() - 0x34) / size_of::<SpdRecord>();
                if cap1 > MAX_POSITIONS {
                    return Err(bad());
                }
                (spd1.slice::<SpdRecord>(0x34, cap1)?, cap1)
            }
            Err(ApobError::NotFound { .. }) => (&[], 0),
            Err(err) => return Err(err),
        }
    } else {
        (&[], 0)
    };
    if if records1.is_empty() {
        capacity < count
    } else {
        capacity.saturating_add(cap1) < count
    } {
        return Err(bad());
    }
    let record_sets = [records0, records1];
    // Extra storage is not another socket or more installed DIMMs.
    if !brh
        && all[count..]
            .iter()
            .any(|r| r.present != 0 || r.dram_down != 0 || r.shadow != 0)
    {
        return Err(bad());
    }
    let mut present_records = 0usize;
    for (set_idx, &records) in record_sets.iter().enumerate() {
        for (i, r) in records.iter().enumerate() {
            if brh && r.present == 0 {
                continue;
            }
            if r.socket >= sockets
                || r.channel >= channels
                || r.dimm >= dimms
                || r.present > 1
                || r.dram_down != 0
                || (!brh && r.shadow != 0)
                || records[..i].iter().any(|p| {
                    (!brh || p.present == 1)
                        && (p.socket, p.channel, p.dimm) == (r.socket, r.channel, r.dimm)
                })
                || (set_idx == 1
                    && records0.iter().any(|p| {
                        p.present == 1
                            && (p.socket, p.channel, p.dimm) == (r.socket, r.channel, r.dimm)
                    }))
            {
                return Err(bad());
            }
            if r.present == 1 {
                present_records += 1;
            }
        }
    }
    let positions = dmi.slice::<Position>(0x34, count)?;
    for (i, p) in positions.iter().enumerate() {
        if p.socket() >= sockets
            || p.channel() >= channels
            || p.dimm() >= dimms
            || p.configured_mts().is_none()
            || positions[..i]
                .iter()
                .any(|q| (p.socket(), p.channel(), p.dimm()) == (q.socket(), q.channel(), q.dimm()))
        {
            return Err(bad());
        }
        let r = find_spd(
            record_sets,
            p.socket(),
            p.channel(),
            p.dimm(),
            brh.then_some(true),
        );
        if brh {
            if p.present() != r.is_some() {
                return Err(bad());
            }
        } else if r.is_none_or(|r| p.present() != (r.present == 1)) {
            return Err(bad());
        }
    }
    if brh && present_records != positions.iter().filter(|p| p.present()).count() {
        return Err(bad());
    }
    Ok(Memory {
        positions,
        records: record_sets,
        ecc_capable: kind & 0x80 != 0,
    })
}
#[cfg(feature = "smbios")]
pub fn inventory(
    apob: &Apob<'_>,
) -> Result<heapless::Vec<crate::apob::smbios::Dimm, MAX_POSITIONS>, ApobError> {
    inventory_from(&read(apob)?)
}

/// Physical DIMM inventory, and whether the memory is ECC capable, from
/// the cached DDR5 SPD (1/17) and DMI (8/8) records of a die whose lookup
/// walks the complete stored array ([`read_all`]).
#[cfg(feature = "smbios")]
pub fn dimms(
    apob: &Apob<'_>,
) -> Result<
    (
        heapless::Vec<crate::apob::smbios::Dimm, MAX_POSITIONS>,
        bool,
    ),
    ApobError,
> {
    let memory = read_all(apob)?;
    Ok((inventory_from(&memory)?, memory.ecc_capable))
}

#[cfg(feature = "smbios")]
fn inventory_from(
    memory: &Memory<'_>,
) -> Result<heapless::Vec<crate::apob::smbios::Dimm, MAX_POSITIONS>, ApobError> {
    use fstart_core::memory_info::MemoryDevice;
    let mut dimms = heapless::Vec::new();
    for p in memory.positions {
        let device = if p.present() {
            let mut device = fstart_driver_spd::ddr5::inventory(
                &memory
                    .spd(p)
                    .ok_or(ApobError::Value {
                        group: 1,
                        kind: 17,
                        value: 0,
                    })?
                    .data,
                p.configured_mts().unwrap(),
                p.channel(),
                p.dimm(),
            )
            .map_err(|_| ApobError::Value {
                group: 1,
                kind: 17,
                value: p.channel().into(),
            })?;
            device.voltage_mv = p.voltage_mv().into();
            device
        } else {
            MemoryDevice::empty(p.channel(), p.dimm())
        };
        dimms
            .push(crate::apob::smbios::Dimm {
                socket: p.socket(),
                die: 0,
                device,
            })
            .map_err(|_| ApobError::Value {
                group: 8,
                kind: 8,
                value: dimms.len() as u32,
            })?;
    }
    Ok(dimms)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::apob::build::Builder;
    fn records() -> (Vec<u8>, Vec<u8>) {
        let mut s = vec![0; 4 + 24 * 0x40c];
        s[..2].copy_from_slice(&[1, 12]);
        let mut d = vec![0; 4 + 12 * 8];
        d[..3].copy_from_slice(&[0xa2, 12, 24]);
        for i in 0..12 {
            s[4 + i * 0x40c + 9] = i as u8;
            d[4 + i * 8] = (i as u8) << 2;
        }
        s[4 + 3 * 0x40c + 1] = 1;
        d[4 + 3 * 8] |= 0x80;
        d[4 + 3 * 8 + 4..4 + 3 * 8 + 6].copy_from_slice(&2400u16.to_le_bytes());
        d[4 + 3 * 8 + 6..4 + 3 * 8 + 8].copy_from_slice(&1100u16.to_le_bytes());
        (s, d)
    }
    fn blob(s: &[u8], d: &[u8]) -> Vec<u8> {
        Builder::new(0x18)
            .entry(1, 17, 0, s)
            .entry(8, 8, 0, d)
            .build()
    }
    #[test]
    fn allocation_capacity_is_not_population_and_seeds_match_by_coordinates() {
        let (s, d) = records();
        let b = blob(&s, &d);
        let a = Apob::new(&b, crate::psp::Variant::Gn).unwrap();
        let m = read(&a).unwrap();
        assert_eq!(m.positions.len(), 12);
        assert_eq!(m.positions.iter().filter(|p| p.present()).count(), 1);
        let p = &m.positions[3];
        assert_eq!(
            (
                p.socket(),
                p.channel(),
                p.dimm(),
                p.configured_mts(),
                p.voltage_mv()
            ),
            (0, 3, 0, Some(4800), 1100)
        );
        assert!(m.ecc_capable);
        assert_eq!(m.spd(p).unwrap().channel, 3);
        let mut reordered = s;
        for j in 0..0x40c {
            reordered.swap(4 + j, 4 + 3 * 0x40c + j);
        }
        let b = blob(&reordered, &d);
        assert!(read(&Apob::new(&b, crate::psp::Variant::Gn).unwrap()).is_ok());
    }
    #[test]
    fn brh_searches_all_spd_records_but_requires_current_dmi_presence() {
        let (mut s, d) = records();
        let record = 4 + 3 * size_of::<SpdRecord>();
        let tail = 4 + 23 * size_of::<SpdRecord>();
        for offset in 0..size_of::<SpdRecord>() {
            s.swap(record + offset, tail + offset);
        }
        // A shadow flag for the moved record does not replace the live present bit.
        s[tail + 11] = 1;
        let b = blob(&s, &d);
        let a = Apob::new(&b, crate::psp::Variant::Gn).unwrap();
        let m = read_all(&a).unwrap();
        assert!(m.ecc_capable);
        assert_eq!(m.spd(&m.positions[3]).unwrap().channel, 3);
        s[tail + 1] = 0;
        let b = blob(&s, &d);
        assert!(read_all(&Apob::new(&b, crate::psp::Variant::Gn).unwrap()).is_err());
    }

    #[test]
    fn rejects_foreign_versions_mismatch_duplicate_and_orphan_records() {
        let (s, d) = records();
        for (offset, value) in [
            (0, 0),
            (1, 13),
            (4 + 1, 1),
            (4 + 0x40c + 9, 0),
            (4 + 3 * 0x40c + 8, 1),
            (4 + 3 * 0x40c + 1, 0),
            (4 + 3 * 0x40c + 11, 1),
            (4 + 12 * 0x40c + 1, 1),
        ] {
            let mut bad = s.clone();
            bad[offset] = value;
            let b = blob(&bad, &d);
            assert!(
                read(&Apob::new(&b, crate::psp::Variant::Gn).unwrap()).is_err(),
                "{offset}"
            );
        }
        for offset in [0, 1, 4 + 8, 4 + 3 * 8] {
            let mut bad = d.clone();
            bad[offset] = 0;
            let b = blob(&s, &bad);
            assert!(
                read(&Apob::new(&b, crate::psp::Variant::Gn).unwrap()).is_err(),
                "{offset}"
            );
        }
        for n in [0, 3, s.len() - 1] {
            let b = blob(&s[..n], &d);
            assert!(read(&Apob::new(&b, crate::psp::Variant::Gn).unwrap()).is_err());
        }
        let b = Builder::new(0x19)
            .entry(1, 17, 0, &s)
            .entry(8, 8, 0, &d)
            .build();
        assert!(read(&Apob::new(&b, crate::psp::Variant::Gn).unwrap()).is_err());
    }
}
