// SPDX-License-Identifier: MIT OR Apache-2.0
//! Zen 5 thread launch on the Breithorn I/O die (S4056 V241,
//! AmdSocSp5BrhPei release service at 0x75d353a8).
use super::thread_launch::{self, ThreadEnable};
use crate::{
    apob::brh::CoreMap,
    smn::{SmnAccess, SmnReg},
};

pub use super::thread_launch::{Launch, LaunchError};

/// CCD SMN register (32 bits): 203c0020h OR physical CCD index in bits 26:23.
pub const fn thread_enable(ccd: u8) -> Option<SmnReg<ThreadEnable::Register>> {
    if ccd < 16 {
        Some(SmnReg::new(0x203c_0020 | ((ccd as u32) << 23)))
    } else {
        None
    }
}

/// The one complex occupies the entire word. The BSP's SMT width sets the
/// bit spacing; the output is bounded by the board's AP capacity.
pub fn launch_order<const N: usize>(
    map: &CoreMap,
) -> Result<heapless::Vec<Launch, N>, LaunchError> {
    thread_launch::order(map, 32)
}

/// CPUID topology widths for the one-socket, one-complex-per-CCD path.
#[derive(Clone, Copy)]
pub struct ApicLayout {
    core: u8,
    ccd: u8,
    socket: u8,
}

impl ApicLayout {
    /// CPUID 80000026h levels 1–4 and the SMT shift from CPUID Bh:0.
    /// CalcLocalApicBrh (openSIL) and V241 AmdCcxZen5Dxe 7214h.
    pub fn decode(leaves: [(u32, u32); 4], smt_shift: u8) -> Option<Self> {
        let mut shifts = [None; 4];
        for (eax, ecx) in leaves {
            let index = usize::try_from((ecx >> 8 & 0xff).checked_sub(1)?).ok()?;
            let entry = shifts.get_mut(index)?;
            if entry.replace((eax & 31) as u8).is_some() {
                return None;
            }
        }
        let [Some(core), Some(complex), Some(ccd), Some(socket)] = shifts else {
            return None;
        };
        (smt_shift <= 1
            && core == smt_shift
            && core < ccd
            && ccd < socket
            && core <= complex
            && complex <= ccd)
            .then_some(Self { core, ccd, socket })
    }

    /// Expected IDs in release order. Reject APOB/CPUID width disagreement
    /// instead of permitting one logical field to spill into the next.
    pub fn expected<const N: usize>(self, map: &CoreMap) -> Option<heapless::Vec<u32, N>> {
        let mut ids = heapless::Vec::new();
        for (ccd, ccx, core) in map.cores() {
            if ccx.logical != 0
                || !core.threads[0]
                || core.threads[1] != (self.core == 1)
                || u32::from(core.logical) >= 1 << (self.ccd - self.core)
                || u32::from(ccd.logical) >= 1 << (self.socket - self.ccd)
            {
                return None;
            }
            let id = (u32::from(ccd.logical) << self.ccd) | (u32::from(core.logical) << self.core);
            ids.push(id).ok()?;
            if self.core != 0 {
                ids.push(id | 1).ok()?;
            }
        }
        (ids.first() == Some(&0)).then_some(ids)
    }
}

/// The caller must arm the AP entry and rendezvous before starting a thread.
pub fn release(smn: &impl SmnAccess, ap: Launch) -> bool {
    thread_enable(ap.ccd).is_some_and(|address| thread_launch::release(smn, address, ap.bit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        apob::{Apob, brh, build::Builder},
        psp::Variant,
    };

    const STRIDE: usize = 0x32;
    fn topology() -> [u8; 16 * STRIDE] {
        let mut body = [0xff; 16 * STRIDE];
        // Twelve fully populated logical CCDs, with sparse physical IDs.
        for (c, physical) in [9, 12, 2, 3, 4, 5, 6, 7, 8, 10, 14, 15]
            .into_iter()
            .enumerate()
        {
            let offset = c * STRIDE;
            body[offset] = physical;
            body[offset + 1] = 0;
            for k in 0..16 {
                let at = offset + 2 + k * 3;
                body[at..at + 3].copy_from_slice(&[15 - k as u8, 1, 1]);
            }
        }
        body
    }

    fn parse(body: &[u8]) -> Result<CoreMap, crate::apob::ApobError> {
        let bytes = Builder::new(5).entry(3, 3, 0, body).build();
        brh::core_map(&Apob::new(&bytes, Variant::Gn)?, 0)
    }

    #[test]
    fn dense_cpu_preserves_slot_order_and_uses_physical_ccd_for_smn() {
        let map = parse(&topology()).unwrap();
        assert_eq!(map.threads(), 384);
        let aps = launch_order::<383>(&map).unwrap();
        assert_eq!(aps.len(), 383);
        assert_eq!(aps[0], Launch { ccd: 9, bit: 1 });
        assert_eq!(aps[30], Launch { ccd: 9, bit: 31 });
        assert_eq!(aps[31], Launch { ccd: 12, bit: 0 });
        assert_eq!(aps[382], Launch { ccd: 15, bit: 31 });
        assert_eq!(thread_enable(15).unwrap().address(), 0x27bc_0020);
        assert!(thread_enable(16).is_none());
        assert_eq!(launch_order::<382>(&map), Err(LaunchError::Capacity));
        let leaves = [(1, 0x100), (5, 0x200), (5, 0x300), (9, 0x400)];
        let layout = ApicLayout::decode(leaves, 1).unwrap();
        let ids = layout.expected::<384>(&map).unwrap();
        assert!(ids.iter().copied().eq(0..384));
        assert!(layout.expected::<383>(&map).is_none());
        assert!(ApicLayout::decode(leaves, 0).is_none());
        let narrow =
            ApicLayout::decode([(1, 0x100), (4, 0x200), (4, 0x300), (9, 0x400)], 1).unwrap();
        assert!(narrow.expected::<384>(&map).is_none());
    }

    #[test]
    fn refuses_truncation_logical_holes_and_duplicate_physical_ids() {
        let body = topology();
        assert!(parse(&body[..body.len() - 1]).is_err());
        for (at, value) in [(STRIDE, 9), (STRIDE, 0xff), (2 + 3, 15), (3, 0)] {
            let mut invalid = body;
            invalid[at] = value;
            assert!(parse(&invalid).is_err());
        }
    }
}
