//! The final address map: rank boundaries, channel interleaving, and the
//! memory below 4 GiB that graphics, SMM and MMIO take.

use super::super::regs::{Channel, Esmramc, Ggc, HostBridge};
use super::controller::Controller;
use super::speed::Dram;
use crate::gmch::uma;
use fstart_core::services::ServiceError;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

impl Controller<'_> {
    pub(super) fn total_mib(&self) -> u32 {
        (Channel::ALL.into_iter())
            .map(|channel| self.setup.topology.channel_mib(channel))
            .sum()
    }

    pub(super) fn map_ranks(&self) {
        let topology = &self.setup.topology;
        for channel in Channel::ALL {
            let ch = channel.window(self.mch);
            let attributes = topology
                .ranks(channel)
                .filter_map(|rank| {
                    let attribute = topology.rank(channel, rank)?.rank_attribute()?;
                    Some(u32::from(attribute) << (rank * 8))
                })
                .fold(0, |all, attribute| all | attribute);
            ch.write32(0x208, attributes);
            let populated = topology
                .ranks(channel)
                .fold(0u8, |mask, rank| mask | 1 << rank);
            ch.clrsetbits8(0x262, 0xf0, populated << 4);
        }
        for (channel, ch) in self.channels() {
            if self.dram() == Dram::Ddr3 {
                // Periodic ZQ calibration.
                ch.setbits32(0x269, 1 << 26);
            }
            if !topology.both_slots(channel) {
                ch.setbits8(0x260, 1);
            }
        }
        let total_mib = self.total_mib();
        for channel in Channel::ALL {
            let ch = channel.window(self.mch);
            let ranks_mib = [0, 1, 2, 3]
                .map(|rank| topology.rank(channel, rank).map_or(0, |dimm| dimm.rank_mib));
            let stacked_total = (self.setup.stacked && channel == Channel::B).then_some(total_mib);
            for (offset, end) in (0x200..)
                .step_by(2)
                .zip(rank_boundaries(ranks_mib, stacked_total))
            {
                ch.write16(offset, end);
            }
        }
        self.map_channels();
    }

    fn map_channels(&self) {
        let mch = self.mch;
        let [a, b] = Channel::ALL.map(|channel| self.setup.topology.channel_mib(channel));
        let stacked = self.setup.stacked;
        if stacked {
            mch.setbits8(0x111, 1 << 1);
        } else {
            mch.clrbits8(0x111, 1 << 1);
            mch.setbits8(0x111, 1 << 4);
        }
        // Interleave what both channels have. The rest is on one channel.
        let interleaved = if stacked { 0 } else { a.min(b) * 2 };
        let single = a + b - interleaved;
        mch.write16(0x104, interleaved as u16);
        mch.write16(0x102, single as u16);

        let population = match (a, b) {
            (0, _) => 0,
            (_, 0) => 0x20,
            _ => 0x40,
        };
        let none_interleaved = if interleaved == 0 { 0x18 } else { 0 };
        let flex = match (stacked && a != 0 && b != 0, a <= b) {
            (true, _) => 0,
            (false, false) => 0x04,
            (false, true) => 0x05,
        };
        mch.write8(0x110, population | none_interleaved | flex);
        mch.write16(0x10e, 0);

        let end_on_a = match (stacked && b != 0, a > b) {
            (true, _) => 0,
            (false, true) => interleaved / 2 + single,
            (false, false) => interleaved / 2,
        };
        mch.write16(0x108, end_on_a as u16);
        mch.write16(0x10a, (interleaved / 2) as u16);
    }
}

/// Rank boundaries (C0DRB0..3 or C1DRB0..3) in 64 MiB units.
///
/// When `stacked_total_mib` is `Some`, this channel sits above the other and
/// its topmost populated rank and any higher ranks hold the combined total.
fn rank_boundaries(ranks_mib: [u32; 4], stacked_total_mib: Option<u32>) -> [u16; 4] {
    let override_from = stacked_total_mib.zip(ranks_mib.iter().rposition(|&mib| mib != 0));
    let mut boundary = 0u32;
    core::array::from_fn(|rank| {
        boundary += ranks_mib[rank] / 64;
        let end = match override_from {
            Some((total, last)) if rank >= last => total / 64,
            _ => boundary,
        };
        u16::try_from(end).unwrap_or(u16::MAX)
    })
}

/// The address map of the host bridge, in MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MemoryMap {
    pub top: u32,
    /// End of memory below 4 GiB.
    pub low_end: u32,
    /// End of memory above 4 GiB, or of all memory.
    pub high_end: u32,
    /// Where the memory under the MMIO hole is moved: first and last 64 MiB.
    pub remap: Option<(u32, u32)>,
    pub graphics: u32,
    pub gtt: u32,
    pub tseg: u32,
}

/// SMRR covers TSEG only if it is aligned to its size, which 2 MiB always is.
const TSEG_MIB: u32 = 2;
/// Address space below 4 GiB kept free of memory.
const MMIO_MIB: u32 = 2048;

impl MemoryMap {
    pub(super) fn new(total: u32, graphics: u32, gtt: u32) -> Result<Self, ServiceError> {
        const GIB4: u32 = 4096;
        let reserved = graphics + gtt + TSEG_MIB;
        let low_end = total.min(GIB4 - MMIO_MIB + reserved);
        if low_end <= reserved {
            return Err(ServiceError::HardwareError);
        }
        let (top, low_end, remap) = if total - low_end > 64 {
            let (top, low_end) = (total & !63, low_end & !63);
            let base = top.max(GIB4);
            let size = top.min(GIB4) - low_end;
            (top, low_end, Some((base, base + size - 64)))
        } else {
            (total, low_end, None)
        };
        Ok(Self {
            top,
            low_end,
            high_end: remap.map_or(top, |(_, last)| last + 64),
            remap,
            graphics: low_end - graphics,
            gtt: low_end - graphics - gtt,
            tseg: low_end - reserved,
        })
    }

    pub(super) fn program(&self, hb: &HostBridge) {
        hb.tolud.set((self.low_end << 4) as u16);
        hb.tom.set((self.top >> 6) as u16);
        if let Some((base, last)) = self.remap {
            hb.remap_base.set((base >> 6) as u16);
            hb.remap_limit.set((last >> 6) as u16);
        }
        hb.touud.set(self.high_end as u16);
        hb.gbsm.set(self.graphics << 20);
        hb.bgsm.set(self.gtt << 20);
        hb.esmramc
            .modify(Esmramc::T_EN::SET + Esmramc::TSEG_SZ::Size2M);
        hb.tsegmb.set(self.tseg << 20);
    }
}

/// Memory taken for the framebuffer and the GTT, in MiB.
pub(crate) fn graphics_memory(hb: &HostBridge) -> Result<(u32, u32), ServiceError> {
    let ggc = hb.ggc.extract();
    let framebuffer = uma::MIB
        .get(usize::from(ggc.read(Ggc::GMS)))
        .ok_or(ServiceError::HardwareError)?;
    let gtt = uma::gtt_mib(ggc.read(Ggc::GGMS)).ok_or(ServiceError::HardwareError)?;
    Ok((u32::from(*framebuffer), gtt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_under_the_mmio_hole_moves_above_4_gib() {
        let map = MemoryMap::new(8192, 64, 4).unwrap();
        assert_eq!((map.low_end, map.remap), (2112, Some((8192, 10112))));
        assert_eq!(map.high_end, 10176);
        assert_eq!((map.graphics, map.gtt, map.tseg), (2048, 2044, 2042));
    }

    #[test]
    fn small_memory_is_not_moved() {
        let map = MemoryMap::new(1024, 0, 0).unwrap();
        assert_eq!((map.low_end, map.high_end, map.remap), (1024, 1024, None));
        assert_eq!(map.tseg, 1022);
        assert!(MemoryMap::new(64, 64, 4).is_err());
    }

    #[test]
    fn stacked_channel_b_top_boundary_includes_channel_a() {
        // 6 GiB on channel A + 2 GiB (2 x 1 GiB ranks) on channel B = 8 GiB (128 * 64 MiB).
        assert_eq!(
            rank_boundaries([1024, 1024, 0, 0], Some(8192)),
            [16, 128, 128, 128]
        );
        // Single rank in DIMM1 (rank 2) on channel B.
        assert_eq!(
            rank_boundaries([0, 0, 2048, 0], Some(8192)),
            [0, 0, 128, 128]
        );
        // Non-stacked mode keeps channel-local boundaries.
        assert_eq!(rank_boundaries([1024, 1024, 0, 0], None), [16, 32, 32, 32]);
    }
}
