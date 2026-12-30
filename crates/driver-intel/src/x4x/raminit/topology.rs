//! What the SPDs say: the modules, and the speed and timings they share.

use super::super::regs::{Channel, FsbClock};
use super::speed::{CommandRate, Dram, OperatingPoint, Speed};
use crate::generic::spd::ddr2;
use fstart_core::memory_info::{MemoryDevice, MemoryInfo};
use fstart_core::services::{ServiceError, SmBus};
use fstart_driver_spd::ChipWidth;
use fstart_driver_spd::ddr3::{self, Ddr3ModuleType};
use sha2::{Digest, Sha256};

/// SPD time unit: 1/256 ns.
const NS: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Dimm {
    pub ranks: u8,
    pub width: ChipWidth,
    pub banks: u8,
    pub rows: u8,
    pub cols: u8,
    pub page_bytes: u32,
    pub rank_mib: u32,
    /// DDR3 rank 1 has its address pins mirrored.
    pub mirrored: bool,
}

impl Dimm {
    /// Rank attribute (DRA) of the module. `None` if the controller cannot
    /// address its chips.
    pub(super) const fn rank_attribute(&self) -> Option<u8> {
        const EIGHT_BANKS: u8 = 0x80;
        Some(match (self.banks, self.width, self.cols, self.rows) {
            (4, ChipWidth::X8, 10, 13) => 0,
            (4, ChipWidth::X16, 9, 13) => 1,
            (4, ChipWidth::X8, 10, 14) => 2,
            (4, ChipWidth::X16, 10, 13) => 3,
            (8, ChipWidth::X8, 10, 13) => EIGHT_BANKS | 4,
            (8, ChipWidth::X16, 10, 12) => EIGHT_BANKS | 5,
            (8, ChipWidth::X8, 10, 14) => EIGHT_BANKS | 6,
            (8, ChipWidth::X16, 10, 13) => EIGHT_BANKS | 7,
            (8, ChipWidth::X8, 10, 15) => EIGHT_BANKS | 8,
            (8, ChipWidth::X16, 10, 14) => EIGHT_BANKS | 9,
            _ => return None,
        })
    }

    /// Index of the module in the termination tables.
    const fn load(&self) -> Option<usize> {
        match (self.ranks, self.width) {
            (1, ChipWidth::X8) => Some(1),
            (2, ChipWidth::X8) => Some(2),
            (1, ChipWidth::X16) => Some(3),
            _ => None,
        }
    }

    const fn is_supported(&self) -> bool {
        self.rank_attribute().is_some() && self.load().is_some()
    }
}

/// The modules by channel and slot.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Topology([[Option<Dimm>; 2]; 2]);

impl Topology {
    pub(super) fn slots(&self, channel: Channel) -> &[Option<Dimm>; 2] {
        &self.0[channel.index()]
    }

    pub(super) fn dimms(&self) -> impl Iterator<Item = &Dimm> {
        self.0.iter().flatten().flatten()
    }

    pub(super) fn is_populated(&self, channel: Channel) -> bool {
        self.slots(channel).iter().any(Option::is_some)
    }

    pub(super) fn both_slots(&self, channel: Channel) -> bool {
        self.slots(channel).iter().all(Option::is_some)
    }

    pub(super) fn channels(&self) -> impl Iterator<Item = Channel> + '_ {
        Channel::ALL
            .into_iter()
            .filter(|channel| self.is_populated(*channel))
    }

    /// The module that `rank` (0-3) of a channel is on.
    pub(super) fn rank(&self, channel: Channel, rank: u8) -> Option<&Dimm> {
        self.slots(channel)[usize::from(rank / 2)]
            .as_ref()
            .filter(|dimm| rank % 2 < dimm.ranks)
    }

    pub(super) fn ranks(&self, channel: Channel) -> impl Iterator<Item = u8> + '_ {
        (0..4).filter(move |rank| self.rank(channel, *rank).is_some())
    }

    /// Index of the channel's modules in the termination tables.
    pub(super) fn load(&self, channel: Channel) -> usize {
        let [a, b] = self
            .slots(channel)
            .map(|dimm| dimm.and_then(|dimm| dimm.load()).unwrap_or(0));
        a | b << 2
    }

    pub(super) fn channel_mib(&self, channel: Channel) -> u32 {
        self.slots(channel)
            .iter()
            .flatten()
            .map(|dimm| u32::from(dimm.ranks) * dimm.rank_mib)
            .sum()
    }
}

/// Minimum timings of the slowest module, in memory clocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Timings {
    pub ras: u32,
    pub rp: u32,
    pub rcd: u32,
    pub wr: u32,
    pub rfc: u32,
    pub wtr: u32,
    pub rrd: u32,
    pub rtp: u32,
    /// DDR3 only.
    pub rc: u32,
    /// DDR3 only.
    pub faw: u32,
}

impl Timings {
    fn zip(self, other: Self, f: impl Fn(u32, u32) -> u32) -> Self {
        Self {
            ras: f(self.ras, other.ras),
            rp: f(self.rp, other.rp),
            rcd: f(self.rcd, other.rcd),
            wr: f(self.wr, other.wr),
            rfc: f(self.rfc, other.rfc),
            wtr: f(self.wtr, other.wtr),
            rrd: f(self.rrd, other.rrd),
            rtp: f(self.rtp, other.rtp),
            rc: f(self.rc, other.rc),
            faw: f(self.faw, other.faw),
        }
    }
}

/// The timings as the SPDs give them, in 1/256 ns.
#[derive(Debug, Clone, Copy, Default)]
struct SpdTimings(Timings);

impl SpdTimings {
    fn max(self, other: Timings) -> Self {
        Self(self.0.zip(other, u32::max))
    }

    fn in_clocks(self, speed: Speed) -> Timings {
        let clock = speed.period_256ns();
        self.0.zip(self.0, |time, _| time.div_ceil(clock))
    }
}

/// Everything training needs to know about the memory.
#[derive(Debug, Clone, Copy)]
pub(super) struct Setup {
    pub topology: Topology,
    pub fsb: FsbClock,
    pub point: OperatingPoint,
    /// In memory clocks.
    pub timings: Timings,
    /// Map channel B above channel A instead of interleaving them.
    pub stacked: bool,
}

/// The SPDs of the installed modules, by slot.
pub(in crate::x4x) struct Modules([Option<[u8; 256]>; 4]);

impl Modules {
    /// `addresses` are 0 for slots that are not there.
    pub(in crate::x4x) fn read(
        smbus: &mut dyn SmBus,
        addresses: &[u8; 4],
    ) -> Result<Self, ServiceError> {
        let mut spds = [None; 4];
        for (spd, address) in spds.iter_mut().zip(addresses).filter(|(_, a)| **a != 0) {
            *spd = read_spd(smbus, *address)?;
        }
        Ok(Self(spds))
    }

    /// Tells these modules in these slots from any others.
    pub(super) fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        for spd in &self.0 {
            hash.update(spd.unwrap_or([0; 256]));
        }
        hash.finalize().into()
    }

    pub(super) fn memory_info(&self, addresses: &[u8; 4], speed: Speed) -> MemoryInfo {
        const SLOT_MIB: u32 = 4096;
        let wired = || (0..).zip(addresses).filter(|(_, address)| **address != 0);
        let mut info = MemoryInfo::new(wired().count() as u32 * SLOT_MIB);
        for (index, _) in wired() {
            let (channel, slot) = (index as u8 / 2, index as u8 % 2);
            let rate = speed.mt_per_s() as u16;
            let device = self.0[index].and_then(|spd| match speed.dram() {
                Dram::Ddr2 => ddr2::decode_dimm(&spd)
                    .map(|dimm| ddr2::memory_device(&dimm, channel, slot, rate)),
                Dram::Ddr3 => ddr3::decode_dimm(&spd)
                    .ok()
                    .map(|dimm| ddr3::memory_device(&dimm, &spd, channel, slot, rate)),
            });
            info.push(device.unwrap_or_else(|| MemoryDevice::empty(channel, slot)));
        }
        info
    }
}

/// What limits the memory speed besides the modules.
pub(super) struct Limits {
    pub fsb: FsbClock,
    /// CAPID0 field of the fastest DDR3 the chip is sold for.
    pub capid_ddr3: u32,
    /// Integrated graphics is in use.
    pub igd: bool,
}

impl Setup {
    /// Pick the fastest speed all modules support.
    pub(super) fn select(Modules(spds): &Modules, limits: &Limits) -> Result<Self, ServiceError> {
        let mut types = spds.iter().flatten().map(|spd| spd[2]);
        let first = types.next().ok_or_else(|| {
            fstart_log::error!("x4x: no memory installed");
            ServiceError::NoDevice
        })?;
        if types.any(|kind| kind != first) {
            fstart_log::error!("x4x: DDR2 and DDR3 modules are mixed");
            return Err(ServiceError::NotSupported);
        }
        let setup = match first {
            ddr2::DDR2 => select_ddr2(spds, limits),
            ddr3::DDR3 => select_ddr3(spds, limits),
            _ => Err(ServiceError::NotSupported),
        }?;
        setup.timings.check(setup.write_latency())?;
        Ok(setup)
    }

    pub(super) const fn write_latency(&self) -> u32 {
        self.point.write_latency()
    }

    pub(super) fn has_eight_banks(&self) -> bool {
        self.topology.dimms().any(|dimm| dimm.banks == 8)
    }
}

impl Timings {
    /// Whether the timings fit the controller's register fields.
    fn check(&self, write_latency: u32) -> Result<(), ServiceError> {
        let fits = self.ras < 32
            && self.rp + 1 < 16
            && self.rcd < 16
            && self.rfc < 512
            && self.rrd < 16
            && self.rtp + 2 < 16
            && self.faw < 64
            && write_latency + 4 + self.wr < 32
            && write_latency + 4 + self.wtr < 32
            && [self.ras, self.rp, self.rcd, self.wr, self.rfc]
                .iter()
                .all(|clocks| *clocks != 0);
        if fits {
            Ok(())
        } else {
            fstart_log::error!("x4x: the modules' timings do not fit the controller");
            Err(ServiceError::NotSupported)
        }
    }
}

fn read_spd(smbus: &mut dyn SmBus, address: u8) -> Result<Option<[u8; 256]>, ServiceError> {
    let kind = match smbus.read_byte(address, ddr3::SPD_MEMORY_TYPE) {
        Err(ServiceError::NoDevice) => return Ok(None),
        kind => kind?,
    };
    match kind {
        ddr2::DDR2 => ddr2::read_spd(smbus, address),
        ddr3::DDR3 => crate::generic::spd::ddr3::read_spd(smbus, address),
        kind => {
            fstart_log::warn!("x4x: ignoring memory type {:#x} at {:#x}", kind, address);
            Ok(None)
        }
    }
}

/// Decode every slot with `decode`, and keep the modules by channel.
fn decode_slots<T>(
    spds: &[Option<[u8; 256]>; 4],
    mut decode: impl FnMut(&[u8; 256]) -> Option<(Dimm, T)>,
    mut merge: impl FnMut(T),
) -> Result<Topology, ServiceError> {
    let mut topology = Topology::default();
    for (slot, spd) in spds.iter().enumerate() {
        let Some(spd) = spd else { continue };
        let Some((dimm, timing)) = decode(spd).filter(|(dimm, _)| dimm.is_supported()) else {
            fstart_log::error!("x4x: unsupported module in slot {}", slot as u32);
            return Err(ServiceError::NotSupported);
        };
        topology.0[slot / 2][slot % 2] = Some(dimm);
        merge(timing);
    }
    Ok(topology)
}

fn select_ddr2(spds: &[Option<[u8; 256]>; 4], limits: &Limits) -> Result<Setup, ServiceError> {
    // CAS latencies 5 and 6 are the ones the controller has settings for.
    let mut cas_mask = 0x60u8;
    let mut cycle_times = [0u32; 8];
    let mut timings = SpdTimings::default();
    let topology = decode_slots(
        spds,
        |spd| {
            let info = ddr2::decode_dimm(spd)?;
            let plain = !info.is_ecc && !info.is_registered && !info.is_stacked;
            plain.then_some((
                Dimm {
                    ranks: info.ranks,
                    width: info.width,
                    banks: info.banks,
                    rows: info.rows,
                    cols: info.cols,
                    page_bytes: info.page_size,
                    rank_mib: info.rank_capacity_mb,
                    mirrored: false,
                },
                info,
            ))
        },
        |info| {
            cas_mask &= info.cas_latencies;
            for (slowest, cycle) in cycle_times.iter_mut().zip(info.cycle_time_256ns) {
                *slowest = (*slowest).max(cycle);
            }
            timings = timings.max(Timings {
                ras: info.tras_256ns,
                rp: info.trp_256ns,
                rcd: info.trcd_256ns,
                wr: info.twr_256ns,
                rfc: info.trfc_256ns,
                wtr: info.twtr_256ns,
                rrd: info.trrd_256ns,
                rtp: info.trtp_256ns,
                rc: 0,
                faw: 0,
            });
        },
    )?;
    // The fastest speed first, then the lowest latency the modules reach it at.
    let point = [Speed::Ddr2_800, Speed::Ddr2_667]
        .into_iter()
        .flat_map(|speed| [5, 6].map(|cas| (speed, cas)))
        .filter(|(speed, cas)| {
            let cycle = cycle_times[usize::from(*cas)];
            cas_mask & 1 << cas != 0 && cycle != 0 && cycle <= speed.period_256ns()
        })
        .find_map(|(speed, cas)| OperatingPoint::new(speed, CommandRate::Two, cas))
        .ok_or(ServiceError::NotSupported)?;
    Ok(Setup {
        topology,
        fsb: limits.fsb,
        point,
        timings: timings.in_clocks(point.speed()),
        stacked: false,
    })
}

fn select_ddr3(spds: &[Option<[u8; 256]>; 4], limits: &Limits) -> Result<Setup, ServiceError> {
    let mut cas_mask = u32::MAX;
    let mut slowest_clock = 0;
    let mut slowest_access = 0;
    let mut timings = SpdTimings::default();
    let topology = decode_slots(
        spds,
        |spd| {
            let info = ddr3::decode_dimm(spd).ok()?;
            // The controller leaves the ECC chips of a module alone.
            let plain = matches!(
                info.module_type,
                Ddr3ModuleType::Udimm | Ddr3ModuleType::Sodimm
            ) && info.primary_bus_width_bits == 64;
            plain.then_some((
                Dimm {
                    ranks: info.ranks,
                    width: info.width,
                    banks: info.banks,
                    rows: info.rows,
                    cols: info.cols,
                    page_bytes: info.page_size,
                    rank_mib: info.rank_capacity_mb,
                    mirrored: info.mirrored,
                },
                info,
            ))
        },
        |info| {
            cas_mask &= info.cas_latencies;
            slowest_clock = info.tck_min_256ns.max(slowest_clock);
            slowest_access = info.taa_min_256ns.max(slowest_access);
            timings = timings.max(Timings {
                ras: info.tras_256ns,
                rp: info.trp_256ns,
                rcd: info.trcd_256ns,
                wr: info.twr_256ns,
                rfc: info.trfc_256ns,
                wtr: info.twtr_256ns,
                rrd: info.trrd_256ns,
                rtp: info.trtp_256ns,
                rc: info.trc_256ns,
                faw: info.tfaw_256ns,
            });
        },
    )?;
    let two_slots = Channel::ALL.iter().any(|ch| topology.both_slots(*ch));
    // Memory cannot run faster than the bus.
    let fastest = match limits.fsb {
        FsbClock::Mt800 => Speed::Ddr3_800,
        FsbClock::Mt1067 => Speed::Ddr3_1067,
        FsbClock::Mt1333 => Speed::Ddr3_1333,
    }
    .min(match limits.capid_ddr3 {
        0 | 3 => Speed::Ddr3_1333,
        2 => Speed::Ddr3_1067,
        _ => Speed::Ddr3_800,
    });
    let point = [Speed::Ddr3_1333, Speed::Ddr3_1067, Speed::Ddr3_800]
        .into_iter()
        .filter(|speed| *speed <= fastest && speed.period_256ns() >= slowest_clock)
        .flat_map(|speed| (5..=10).map(move |cas| (speed, cas)))
        .filter(|(speed, cas)| {
            let access = u32::from(*cas) * speed.period_256ns();
            cas_mask & 1 << cas != 0 && (slowest_access..20 * NS).contains(&access)
        })
        .find_map(|(speed, cas)| {
            let rate = match speed {
                Speed::Ddr3_1333 => CommandRate::Two,
                Speed::Ddr3_1067 if two_slots => CommandRate::Two,
                _ => CommandRate::One,
            };
            OperatingPoint::new(speed, rate, cas)
        })
        .ok_or(ServiceError::NotSupported)?;
    debug_assert_eq!(point.speed().dram(), Dram::Ddr3);
    let clocks = timings.in_clocks(point.speed());
    Ok(Setup {
        topology,
        fsb: limits.fsb,
        point,
        timings: Timings {
            // Mode register 0 encodes no other write recovery times.
            wr: [5, 6, 7, 8, 10, 12, 14, 16]
                .into_iter()
                .find(|wr| *wr >= clocks.wr)
                .ok_or(ServiceError::NotSupported)?,
            wtr: clocks.wtr.max(4),
            rrd: clocks.rrd.max(4),
            rtp: clocks.rtp.max(4),
            ras: clocks.ras.max(clocks.rc.saturating_sub(clocks.rp)),
            ..clocks
        },
        // Graphics misbehaves with interleaved channels at this speed.
        stacked: limits.igd
            && point.speed() == Speed::Ddr3_1067
            && Channel::ALL.iter().all(|ch| topology.is_populated(*ch)),
    })
}
