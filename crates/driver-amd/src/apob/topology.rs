// SPDX-License-Identifier: MIT OR Apache-2.0
//! Common 3/3 APOB topology record, with the CCD/complex/core array
//! dimensions supplied by the I/O die. Positions are logical; bytes name
//! physical units. These two identities cannot be interchanged.
use heapless::Vec;
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

use super::{Apob, ApobError, group, instance};

#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawCore {
    id: u8,
    threads: [u8; 2],
}

#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawCcx<const CORES: usize> {
    id: u8,
    cores: [RawCore; CORES],
}

#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RawCcd<const CCXS: usize, const CORES: usize> {
    id: u8,
    ccxs: [RawCcx<CORES>; CCXS],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Core {
    pub logical: u8,
    pub id: u8,
    pub threads: [bool; 2],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ccx<const CORES: usize> {
    pub logical: u8,
    pub id: u8,
    pub cores: Vec<Core, CORES>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ccd<const CCXS: usize, const CORES: usize> {
    pub logical: u8,
    pub id: u8,
    pub ccxs: Vec<Ccx<CORES>, CCXS>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CoreMap<const CCDS: usize, const CCXS: usize, const CORES: usize> {
    pub ccds: Vec<Ccd<CCXS, CORES>, CCDS>,
}

impl<const CCDS: usize, const CCXS: usize, const CORES: usize> CoreMap<CCDS, CCXS, CORES> {
    pub fn threads(&self) -> usize {
        self.cores()
            .map(|(_, _, c)| c.threads.iter().filter(|&&t| t).count())
            .sum()
    }

    pub fn cores(&self) -> impl Iterator<Item = (&Ccd<CCXS, CORES>, &Ccx<CORES>, &Core)> {
        self.ccds.iter().flat_map(|d| {
            d.ccxs
                .iter()
                .flat_map(move |x| x.cores.iter().map(move |c| (d, x, c)))
        })
    }

    /// The observed Brh consumers count leading entries. A hole in a
    /// logical array is not a sparse physical ID; it would truncate their
    /// walk. Existing Rs users can keep their original sparse-array rule.
    pub(crate) fn read(apob: &Apob<'_>, socket: u8, compact: bool) -> Result<Self, ApobError> {
        let entry = apob.find(group::CCX, 3, instance(socket, 0))?;
        let raw: &[RawCcd<CCXS, CORES>; CCDS] = entry.at(0x30)?;
        let bad = |value: u8| ApobError::Value {
            group: group::CCX,
            kind: 3,
            value: value.into(),
        };
        let check = |ids: &mut u16, logical: u8, id: u8, limit: usize| {
            if usize::from(id) >= limit
                || id >= u16::BITS as u8
                || *ids & 1 << id != 0
                || (compact && logical as u32 != ids.count_ones())
            {
                return Err(bad(id));
            }
            *ids |= 1 << id;
            Ok(())
        };
        const ABSENT: u8 = super::ccx::ABSENT;
        let mut map = Self::default();
        let mut ccd_ids = 0;
        for (logical, d) in (0u8..).zip(raw).filter(|(_, d)| d.id != ABSENT) {
            check(&mut ccd_ids, logical, d.id, CCDS)?;
            let mut ccd = Ccd {
                logical,
                id: d.id,
                ccxs: Vec::new(),
            };
            let mut ccx_ids = 0;
            for (logical, x) in (0u8..).zip(&d.ccxs).filter(|(_, x)| x.id != ABSENT) {
                check(&mut ccx_ids, logical, x.id, CCXS)?;
                let mut ccx = Ccx {
                    logical,
                    id: x.id,
                    cores: Vec::new(),
                };
                let mut core_ids = 0;
                for (logical, c) in (0u8..).zip(&x.cores).filter(|(_, c)| c.id != ABSENT) {
                    check(&mut core_ids, logical, c.id, CORES)?;
                    if compact && c.threads[0] == 0 {
                        return Err(bad(c.id));
                    }
                    // Capacity follows the dimensions of the input arrays.
                    let _ = ccx.cores.push(Core {
                        logical,
                        id: c.id,
                        threads: c.threads.map(|t| t != 0),
                    });
                }
                if compact && ccx.cores.is_empty() {
                    return Err(bad(x.id));
                }
                let _ = ccd.ccxs.push(ccx);
            }
            if compact && ccd.ccxs.is_empty() {
                return Err(bad(d.id));
            }
            let _ = map.ccds.push(ccd);
        }
        Ok(map)
    }
}
