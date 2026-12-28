//! GM45 DDR3 discovery and early controller programming.
//!
//! JEDEC, ZQ, receive-enable and high-rate read/write calibration, final
//! physical mapping and post-map register setup are implemented. The caller
//! checks sparse DRAM readback before exposing usable memory.
//! Register sequences follow coreboot gm45/raminit.c
//! and raminit_rcomp_calibration.c (DDR3, non-SFF, cold boot only).

use super::regs::{
    Channel, ClkCfg, CpuCores, Dcc, DramCtrl, Drc0, Drc1, Drc2, Drt0, Drt1, Drt2, Drt3, Drt4, Drt5,
    Drt6, EpBar, FsbClock, GmchVariant, JedecControl, MchBar, OdtHigh, OdtLow, RcompCtrl,
    RcompIndex, RcompOdt, RcompStatus, ReadLane, RecGroup, ReceiveEnable, Stepping, WritePointer,
    vco_table_index,
};
use crate::generic::spd::ddr3::read_spd;
use crate::gmch::poll::wait_clear;
use fstart_core::ConstVec;
use fstart_core::mmio::{BarReg, MmioReadWrite};
use fstart_core::services::{ServiceError, SmBus};
use fstart_driver_spd::ddr3::{self, DDR3, SPD_MEMORY_TYPE};
use fstart_pci::ecam::EcamDevice;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

mod map;
mod post_map;
mod spd;
mod training;

pub(crate) use training::TrainingRecord;

/// Coreboot GM45 indexes memory clocks by their physical MHz, not transfer rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemClock {
    Mhz333,
    Mhz400,
    Mhz533,
}

impl MemClock {
    pub(super) const fn mhz(self) -> u32 {
        match self {
            Self::Mhz333 => 333,
            Self::Mhz400 => 400,
            Self::Mhz533 => 533,
        }
    }

    const fn clkcfg_code(self) -> u32 {
        match self {
            Self::Mhz333 => 4,
            Self::Mhz400 => 5,
            Self::Mhz533 => 6,
        }
    }

    const fn drt4_index(self) -> usize {
        match self {
            Self::Mhz333 => 0,
            Self::Mhz400 => 1,
            Self::Mhz533 => 2,
        }
    }
}

/// The five legal `(FsbClock, MemClock)` pairings on GM45 DDR3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockPair {
    Fsb1067Ddr1067,
    Fsb1067Ddr800,
    Fsb800Ddr800,
    Fsb800Ddr667,
    Fsb667Ddr667,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CrossingValues {
    cross1: u32,
    cross0: u32,
    cross2: Option<u32>,
    channel_default: u32,
}

impl ClockPair {
    const fn new(fsb: FsbClock, mem: MemClock) -> Result<Self, ServiceError> {
        match (fsb, mem) {
            (FsbClock::Mhz1067, MemClock::Mhz533) => Ok(Self::Fsb1067Ddr1067),
            (FsbClock::Mhz1067, MemClock::Mhz400) => Ok(Self::Fsb1067Ddr800),
            (FsbClock::Mhz800, MemClock::Mhz400) => Ok(Self::Fsb800Ddr800),
            (FsbClock::Mhz800, MemClock::Mhz333) => Ok(Self::Fsb800Ddr667),
            (FsbClock::Mhz667, MemClock::Mhz333) => Ok(Self::Fsb667Ddr667),
            _ => Err(ServiceError::HardwareError),
        }
    }

    const fn crossing_values(self) -> CrossingValues {
        // raminit.c clock_crossing_setup(): [0x20c, 0x208, 0x210, Cx1258].
        match self {
            Self::Fsb1067Ddr1067 => CrossingValues {
                cross1: 0x0018_0006,
                cross0: 0x0081_0060,
                cross2: None,
                channel_default: 0x4010_0401,
            },
            Self::Fsb1067Ddr800 => CrossingValues {
                cross1: 0x0000_001c,
                cross0: 0x0003_00e0,
                cross2: None,
                channel_default: 0x1004_0220,
            },
            Self::Fsb800Ddr800 | Self::Fsb667Ddr667 => CrossingValues {
                cross1: 0x0030_000c,
                cross0: 0x0003_00c0,
                cross2: None,
                channel_default: 0x4010_0401,
            },
            Self::Fsb800Ddr667 => CrossingValues {
                cross1: 0x0060_001c,
                cross0: 0x0003_0c00,
                cross2: Some(0x380),
                channel_default: 0x0008_0201,
            },
        }
    }
}

/// DDR3 selection inputs; both channels must agree on the same clock and CAS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ddr3Timing {
    pub clock: MemClock,
    pub cas: u8,
    pub tck_256ns: u32,
    pub tras: u32,
    pub trp: u32,
    pub trcd: u32,
    pub twr: u32,
    pub trfc: u32,
    pub trd: u32,
    pub trrd: u32,
    pub tfaw: u32,
    pub twl: u32,
}

/// One DIMM per channel: coreboot's GM45 channel programming cannot represent
/// an additional module in slot 1 without a separate topology implementation.
#[derive(Debug, Clone, Copy)]
pub struct Ddr3Channels {
    pub dimms: [Option<ddr3::Ddr3DimmInfo>; 2],
    /// SPD bytes 0..128 (CRC-covered data and serial), zero when absent;
    /// an S3 training record only replays onto the same modules.
    pub spd: [[u8; 128]; 2],
}

/// Cold boot or validated S3 resume record.
pub(super) enum BootMode<'a> {
    Cold,
    Resume(&'a TrainingRecord),
}

/// All validated inputs for one GM45 DDR3 raminit run.
pub(super) struct RaminitInputs<'a> {
    pub mch: MchBar,
    pub ep: EpBar,
    pub stepping: Stepping,
    pub fsb: FsbClock,
    pub cores: CpuCores,
    pub capid_high: u32,
    pub graphics: super::Gm45GraphicsPolicy,
    pub uma_mb: u16,
    pub dimms: &'a Ddr3Channels,
    pub timing: &'a Ddr3Timing,
    pub boot: BootMode<'a>,
}

/// Sequential 128 MiB/rank temporary layout shared by pre-JEDEC mapping,
/// JEDEC MRS reads, receive-enable calibration, and DDR3-1067 training.
pub(super) struct RankLayout {
    bounds: [[u32; 2]; 2],
    pages: [u32; 2],
    total_mb: u32,
    ranks: [ConstVec<usize, 4>; 2],
}

impl RankLayout {
    pub(super) fn build(dimms: &Ddr3Channels) -> Result<Self, ServiceError> {
        let mut bounds = [[0u32; 2]; 2];
        let mut pages = [0u32; 2];
        let mut ranks = [ConstVec::<usize, 4>::new(0); 2];
        let mut base_mb = 0u32;
        for ch in Channel::ALL {
            let idx = ch.index();
            let count = match dimms.dimms[idx] {
                Some(d) => {
                    spd::validate(&d).map_err(|_| ServiceError::HardwareError)?;
                    usize::from(d.ranks)
                }
                None => 0,
            };
            if count > 2 {
                return Err(ServiceError::HardwareError);
            }
            for rank in 0..4 {
                if rank < count {
                    ranks[idx] = ranks[idx].push((base_mb as usize) << 20);
                    base_mb += 128;
                    pages[idx] |= 2 << (rank * 4); // 4 KiB page: log2(4096) - 10
                }
                bounds[idx][rank / 2] |= (base_mb >> 5) << ((rank % 2) * 16);
            }
        }
        if base_mb == 0 {
            return Err(ServiceError::HardwareError);
        }
        Ok(Self {
            bounds,
            pages,
            total_mb: base_mb,
            ranks,
        })
    }

    pub(super) fn channel_ranks(&self, ch: Channel) -> &[usize] {
        self.ranks[ch.index()].as_slice()
    }

    pub(super) fn all_ranks(&self) -> impl Iterator<Item = usize> + '_ {
        self.ranks[0]
            .as_slice()
            .iter()
            .chain(self.ranks[1].as_slice().iter())
            .copied()
    }
}

/// The SMBIOS inventory of the wired slots (coreboot
/// `setup_sdram_meminfo()`): one DIMM per channel in slot 0.
pub fn memory_info(
    channels: &Ddr3Channels,
    spd_addresses: &[u8; 4],
    clock: MemClock,
) -> fstart_core::memory_info::MemoryInfo {
    use fstart_core::memory_info::{MemoryDevice, MemoryInfo};
    let mts = match clock {
        MemClock::Mhz333 => 667,
        MemClock::Mhz400 => 800,
        MemClock::Mhz533 => 1067,
    };
    // coreboot setup_sdram_meminfo(): 4 GiB per channel.
    let mut info = MemoryInfo::new(8192);
    for (slot, &address) in spd_addresses.iter().enumerate() {
        if address == 0 {
            continue;
        }
        let (channel, index) = ((slot / 2) as u8, (slot % 2) as u8);
        let device = match (index, &channels.dimms[slot / 2]) {
            (0, Some(dimm)) => {
                ddr3::memory_device(dimm, &channels.spd[slot / 2], channel, index, mts)
            }
            _ => MemoryDevice::empty(channel, index),
        };
        info.push(device);
    }
    info
}

/// Read full SPD only for installed slots; reject unknown types and extra
/// slots rather than accepting the wrong topology and silently omitting RAM.
pub fn probe_ddr3<B: SmBus + ?Sized>(
    bus: &mut B,
    addresses: &[u8; 4],
) -> Result<Ddr3Channels, ServiceError> {
    let mut dimms = [None; 2];
    let mut raw = [[0; 128]; 2];
    for (slot, &addr) in addresses.iter().enumerate() {
        if addr == 0 {
            continue;
        }
        let mem_type = match bus.read_byte(addr, SPD_MEMORY_TYPE) {
            Ok(mem_type) => mem_type,
            // An unpopulated slot does not acknowledge; a timeout or a
            // controller error must not hide an installed DIMM.
            Err(ServiceError::NoDevice) => continue,
            Err(error) => return Err(error),
        };
        // A responding but unknown SPD is not an empty slot.
        if mem_type != DDR3 {
            return Err(ServiceError::HardwareError);
        }
        if slot & 1 != 0 {
            return Err(ServiceError::HardwareError);
        }
        let spd = read_spd(bus, addr)?.ok_or(ServiceError::HardwareError)?;
        raw[slot / 2].copy_from_slice(&spd[..128]);
        dimms[slot / 2] = Some(spd::decode(&spd).map_err(|_| ServiceError::HardwareError)?);
    }
    if dimms.iter().all(Option::is_none) {
        return Err(ServiceError::HardwareError);
    }
    Ok(Ddr3Channels { dimms, spd: raw })
}

/// Find the common speed and derived cycles from GM45 `raminit.c` lines
/// 541..723. FSB is 667/800/1067 MHz; the host bridge DDR3 limit is 800 or
/// 1067 MT/s. Neither of these inputs may be inferred from SPD alone.
pub(super) fn select_ddr3_timing(
    channels: &Ddr3Channels,
    fsb: FsbClock,
    max_ddr3_mt: u32,
) -> Result<Ddr3Timing, ServiceError> {
    if !matches!(max_ddr3_mt, 800 | 1067) {
        return Err(ServiceError::HardwareError);
    }
    let mut mask = !0u32;
    let mut tck_min = 0;
    let mut taa_min = 0;
    let mut tras = 0;
    let mut trp = 0;
    let mut trcd = 0;
    let mut twr = 0;
    let mut density = 0;
    let mut page_size = 0;
    let mut populated = false;
    for dimm in channels.dimms.iter().flatten() {
        spd::validate(dimm).map_err(|_| ServiceError::HardwareError)?;
        // Reject unsupported page-size combinations before indexing the GM45
        // tFAW table; only 1K/2K chip pages are defined in coreboot.
        if !matches!(dimm.page_size, 1024 | 2048) || dimm.tck_min_256ns == 0 {
            return Err(ServiceError::HardwareError);
        }
        populated = true;
        mask &= dimm.cas_latencies;
        tck_min = tck_min.max(dimm.tck_min_256ns);
        taa_min = taa_min.max(dimm.taa_min_256ns);
        tras = tras.max(dimm.tras_256ns);
        trp = trp.max(dimm.trp_256ns);
        trcd = trcd.max(dimm.trcd_256ns);
        twr = twr.max(dimm.twr_256ns);
        density = density.max(dimm.density_code as usize);
        page_size = page_size.max(dimm.page_size);
    }
    if !populated || tck_min == 0 {
        return Err(ServiceError::HardwareError);
    }
    let max_mhz = (max_ddr3_mt / 2).min(fsb.mhz() / 2);
    let supported = 256_000 / tck_min;
    for clock in [MemClock::Mhz533, MemClock::Mhz400, MemClock::Mhz333] {
        let mhz = clock.mhz();
        if mhz > max_mhz || mhz > supported {
            continue;
        }
        let tck = 256_000 / mhz;
        let first_cas = taa_min.div_ceil(tck).max(4);
        for cas in first_cas..=18 {
            if mask & (1 << cas) == 0 || cas * tck >= 160 * 32 {
                continue;
            }
            let index = match clock {
                MemClock::Mhz533 => 0,
                MemClock::Mhz400 => 1,
                MemClock::Mhz333 => 2,
            };
            // Coreboot GM45 tRFC/tFAW tables indexed by chip density and
            // chip page size respectively; do not substitute SPD tRFC.
            const TRFC: [[u32; 4]; 3] = [[40, 56, 68, 104], [30, 42, 51, 78], [25, 35, 43, 65]];
            const TFAW: [[u32; 3]; 2] = [[20, 15, 13], [27, 20, 17]];
            let trd = cas
                + match fsb {
                    FsbClock::Mhz667 => 1,
                    FsbClock::Mhz800 => 2,
                    FsbClock::Mhz1067 => 3 + u32::from(clock == MemClock::Mhz533),
                };
            let page_kib = page_size / 1024;
            return Ok(Ddr3Timing {
                clock,
                cas: cas as u8,
                tck_256ns: tck,
                tras: tras.div_ceil(tck),
                trp: trp.div_ceil(tck),
                trcd: trcd.div_ceil(tck),
                twr: twr.div_ceil(tck),
                trfc: TRFC[index][density],
                trd,
                trrd: 2 + page_kib * (1 + u32::from(clock == MemClock::Mhz533)),
                tfaw: TFAW[(page_kib - 1) as usize][index],
                twl: if clock == MemClock::Mhz533 { 6 } else { 5 },
            });
        }
    }
    Err(ServiceError::HardwareError)
}

// These eight DDR3 seed pairs share one register shape, but not a uniform
// offset stride: coreboot skips 0x82c/0x830 between the sixth and seventh.
const RCOMP_DDR3_SEEDS: [(u32, u8); 8] = [
    (0x6ac, 0x55),
    (0x6ec, 0x66),
    (0x72c, 0x66),
    (0x76c, 0x66),
    (0x7ac, 0x66),
    (0x7ec, 0x66),
    (0x86c, 0x55),
    (0x8ac, 0x66),
];

/// Coreboot CLKCFG sequence; zero MEMCLK selects the scratchpad fallback.
fn set_memory_clock(mch: MchBar, clock: MemClock) -> Result<(), ServiceError> {
    let wanted = clock.clkcfg_code();
    let clkcfg = mch.reg(MchBar::CLKCFG);
    let mut current = clkcfg.read(ClkCfg::MEMCLK);
    if current == 0 {
        current = u32::from(mch.reg(MchBar::SCRATCHPAD).get() & 7);
    }
    if current > 6 {
        return Err(ServiceError::HardwareError);
    }
    let gate2 = mch.reg(MchBar::CLK_GATE2);
    gate2.set(gate2.get() & !(1 << 15));
    let gate = mch.reg(MchBar::CLK_GATE);
    gate.set(gate.get() & !(1 << 15));
    if current != wanted {
        clkcfg.modify(ClkCfg::MEMCLK.val(wanted) + ClkCfg::MEMCLK_UPDATE::CLEAR);
        clkcfg.modify(ClkCfg::MEMCLK.val(wanted) + ClkCfg::MEMCLK_UPDATE::SET);
        clkcfg.modify(ClkCfg::MEMCLK.val(wanted) + ClkCfg::MEMCLK_UPDATE::CLEAR);
    }
    // The CLKCFG + 0x48 32-bit gate write is part of the frequency sequence;
    // its lower 16 bits include the gate bit cleared above.
    gate.set(gate.get() | (0x3f << 24));
    Ok(())
}

pub(super) fn igd_frequency_codes(
    vco: u8,
    variant: GmchVariant,
) -> Result<(u16, u16, u16), ServiceError> {
    const RENDER: [[u16; 9]; 4] = [
        [13, 13, 14, 13, 11, 13, 11, 10, 13],
        [13, 14, 15, 13, 11, 13, 11, 9, 13],
        [12, 13, 15, 12, 10, 12, 10, 9, 12],
        [11, 12, 14, 11, 9, 11, 9, 8, 11],
    ];
    const SAMPLER: [[u16; 9]; 4] = [
        [12, 12, 13, 12, 9, 12, 9, 8, 12],
        [12, 13, 14, 12, 9, 12, 9, 8, 12],
        [10, 12, 13, 10, 8, 10, 8, 8, 10],
        [10, 10, 12, 10, 7, 10, 7, 6, 10],
    ];
    let vco_index = vco_table_index(vco)?;
    let col = variant.table_index();
    Ok((
        RENDER[vco_index][col],
        SAMPLER[vco_index][col],
        u16::from(variant != GmchVariant::Gs45),
    ))
}

fn set_igd_memory_frequencies(mch: MchBar, variant: GmchVariant) -> Result<(), ServiceError> {
    let igd = EcamDevice::new(0, 2, 0);
    if igd.read16(0) != 0x8086 {
        return Err(ServiceError::HardwareError);
    }
    let (render, sampler, display) = igd_frequency_codes(mch.reg(MchBar::HPLL_VCO).get(), variant)?;
    mch.reg(MchBar::IGD_INDEX).set(0xa800);
    let ctrl = mch.reg(MchBar::IGD_CTRL);
    ctrl.set((ctrl.get() & !(0xff << 8)) | (1 << 8));
    mch.reg(MchBar::IGD_INDEX).set(0xb800);
    let gate = mch.reg(MchBar::IGD_GATE);
    gate.set(gate.get() | (1 << 7));
    let codes = render | (sampler << 8);
    let first = igd.read16(0xf0) & !((0xf << 8) | (1 << 5) | 0xf);
    igd.write16(0xf0, first | codes);
    let next = igd.read16(0xf0) & !((0xf << 8) | 0xf);
    igd.write16(0xf0, next | codes | (1 << 5));
    igd.write16(0xf0, igd.read16(0xf0) & !(1 << 5));
    igd.write16(0xf0, (igd.read16(0xf0) & !(1 << 12)) | (display << 12));
    Ok(())
}

/// Channel rank enable/not-populated bits, 7.8us refresh, DDR3-1067 bit.
fn configure_dram_control(mch: MchBar, dimms: &Ddr3Channels, clock: MemClock) {
    for ch in Channel::ALL {
        let ranks = dimms.dimms[ch.index()].map_or(0, |d| d.ranks);
        let mask = (1u32 << ranks) - 1;
        mch.reg(MchBar::drc0(ch))
            .modify(Drc0::RANKS.val(mask) + Drc0::REFRESH.val(2));
        mch.reg(MchBar::drc1(ch))
            .modify(Drc1::NOT_POPULATED.val(0xf ^ mask) + Drc1::CKE_CTL.val(3));
        mch.reg(MchBar::drc2(ch)).modify(
            Drc2::NOT_POPULATED.val(0xf ^ mask)
                + Drc2::SELF_REF_EN::SET
                + Drc2::DDR3_1067.val(u32::from(clock == MemClock::Mhz533)),
        );
    }
}

// The B-step lookup table in coreboot raminit_rcomp_calibration.c. Rows 0..25
// are identical; the remaining rows preserve its complete 64-row domain.
// Conversion A1 differs only at row 29 column 0 and in column 7 (which then
// equals column 6). Index values 7..55 select a 16-row window.
const RCOMP_B_ROWS: [[u8; 8]; 38] = [
    [9, 9, 3, 3, 3, 3, 6, 7],
    [9, 9, 3, 3, 3, 3, 6, 7],
    [10, 10, 3, 3, 3, 3, 7, 8],
    [11, 10, 3, 3, 3, 3, 7, 8],
    [12, 11, 3, 3, 3, 3, 8, 9],
    [13, 11, 3, 3, 3, 3, 9, 9],
    [14, 12, 3, 3, 3, 3, 9, 10],
    [15, 13, 3, 3, 3, 3, 9, 10],
    [16, 14, 3, 3, 3, 3, 9, 11],
    [18, 16, 3, 3, 3, 3, 10, 12],
    [20, 18, 4, 3, 4, 4, 10, 12],
    [22, 22, 4, 4, 4, 4, 11, 12],
    [24, 24, 4, 4, 4, 4, 11, 12],
    [28, 26, 4, 4, 4, 4, 12, 12],
    [32, 28, 5, 4, 5, 5, 12, 12],
    [36, 32, 5, 5, 5, 5, 13, 13],
    [40, 36, 5, 5, 5, 5, 14, 13],
    [43, 40, 5, 5, 5, 5, 15, 14],
    [43, 43, 5, 5, 6, 5, 15, 14],
    [43, 43, 6, 5, 6, 5, 15, 15],
    [43, 43, 6, 5, 6, 6, 15, 15],
    [43, 43, 6, 6, 6, 6, 15, 15],
    [43, 43, 6, 6, 7, 6, 15, 15],
    [43, 43, 7, 6, 7, 6, 15, 15],
    [43, 43, 7, 7, 7, 7, 15, 15],
    [43, 43, 7, 7, 7, 7, 15, 15],
    [43, 43, 7, 7, 7, 7, 15, 15],
    [43, 43, 8, 7, 8, 7, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
    [43, 43, 8, 8, 8, 8, 15, 15],
];

fn rcomp_lookup(conversion_a1: bool, row: usize, col: usize) -> u8 {
    assert!(row < 64 && col < 8);
    let mut entry = if row < 26 {
        [8, 8, 3, 3, 3, 3, 5, 7]
    } else {
        RCOMP_B_ROWS[row - 26]
    };
    if conversion_a1 {
        if row == 29 {
            entry[0] = 10;
        }
        entry[7] = entry[6];
    }
    entry[col]
}

/// Each 16-entry window consists of four dwords with four 6-bit LUT codes.
fn rcomp_words(conversion_a1: bool, index: u8, col: usize) -> Option<[u32; 4]> {
    if !(7..=55).contains(&index) || col >= 8 {
        return None;
    }
    let words = core::array::from_fn(|word| {
        (0..4).fold(0u32, |acc, byte| {
            acc | (u32::from(rcomp_lookup(
                conversion_a1,
                usize::from(index - 7) + 4 * word + byte,
                col,
            )) << (8 * byte))
        })
    });
    Some(words)
}

fn rcomp_pulse_once(mch: MchBar) {
    let ctrl = mch.reg(MchBar::RCOMP_CTRL);
    ctrl.modify(RcompCtrl::PULSE::SET);
    fstart_arch::x86::udelay(10);
    ctrl.modify(RcompCtrl::PULSE::CLEAR);
}

fn rcomp_pulse(mch: MchBar) -> Result<(), ServiceError> {
    let status = mch.reg(MchBar::RCOMP_STATUS);
    // Coreboot reissues the 10-us pulse until the calibration status is 4.
    // Bound *pulse attempts*, not just status reads, so a stuck controller
    // fails closed without losing the required retry sequence.
    for _ in 0..10_000 {
        rcomp_pulse_once(mch);
        if status.read(RcompStatus::STATE) == 4 {
            return Ok(());
        }
    }
    Err(ServiceError::HardwareError)
}

fn rcomp_run(mch: MchBar) -> Result<(), ServiceError> {
    let ctrl = mch.reg(MchBar::RCOMP_CTRL);
    ctrl.modify(RcompCtrl::START::SET);
    wait_clear(&ctrl, RcompCtrl::START, 100_000)
}

fn initialize_rcomp(mch: MchBar, stepping: Stepping) -> Result<(), ServiceError> {
    for (offset, value) in RCOMP_DDR3_SEEDS {
        let seed_ctl = mch.reg(BarReg::<u8>::new(offset));
        seed_ctl.set(seed_ctl.get() & !0x0f);
        mch.reg(BarReg::<u8>::new(offset + 4)).set(value);
    }
    mch.reg(MchBar::RCOMP_ODT)
        .modify(RcompOdt::HI.val(2) + RcompOdt::LO.val(2));
    let ctrl = mch.reg(MchBar::RCOMP_CTRL);
    let cfg = mch.reg(MchBar::RCOMP_CFG);
    let cfg2 = mch.reg(MchBar::RCOMP_CFG2);
    let cfg3 = mch.reg(MchBar::RCOMP_CFG3);
    ctrl.modify(RcompCtrl::ENABLE::SET);
    cfg2.set(cfg2.get() | (1 << 17));
    cfg.set(cfg.get() & !(1 << 23));
    cfg3.set(cfg3.get() & !((1 << 7) | (1 << 3)));
    ctrl.modify(RcompCtrl::START::SET);

    let mut indices = [[[None; 2]; 6]; 2];
    let captured = (|| {
        for _ in 0..12 {
            rcomp_pulse(mch)?;
            let snapshot = ctrl.extract();
            let group = snapshot.read(RcompCtrl::GROUP) as usize;
            if group > 5 {
                break;
            }
            let channel = snapshot.read(RcompCtrl::CHANNEL) as usize;
            let idx = mch.reg(MchBar::RCOMP_INDEX).extract();
            indices[channel][group] = [
                Some(idx.read(RcompIndex::PULL_UP) as u8),
                Some(idx.read(RcompIndex::PULL_DOWN) as u8),
            ];
        }
        // Cleanup advances the engine once; unlike capture, it has no
        // status-4 completion requirement (coreboot RCOMP calibration).
        rcomp_pulse_once(mch);
        Ok::<_, ServiceError>(())
    })();
    // Coreboot stops calibration before validating and writing lookup tables.
    // Also clear the enable bit when a bounded pulse times out.
    ctrl.modify(RcompCtrl::ENABLE::CLEAR);
    captured?;
    // Validate every index before programming any table: channel B exposes
    // only two table groups, but coreboot still validates all six readings.
    let mut validated = [[[0u8; 2]; 6]; 2];
    for (dst_ch, src_ch) in validated.iter_mut().zip(&indices) {
        for (dst_g, src_g) in dst_ch.iter_mut().zip(src_ch) {
            for (dst, &src) in dst_g.iter_mut().zip(src_g) {
                match src {
                    Some(v @ 7..=55) => *dst = v,
                    _ => return Err(ServiceError::HardwareError),
                }
            }
        }
    }
    const GROUP_COLS: [[usize; 2]; 6] = [[0, 1], [2, 3], [4, 5], [4, 5], [6, 7], [6, 7]];
    for ch in Channel::ALL {
        let group_count = if ch == Channel::A { 6 } else { 2 };
        for (group, cols) in GROUP_COLS.iter().take(group_count).enumerate() {
            for pull in (0..2).rev() {
                let index = validated[ch.index()][group][pull];
                let words = rcomp_words(stepping == Stepping::ConversionA1, index, cols[pull])
                    .ok_or(ServiceError::HardwareError)?;
                for (i, &word) in words.iter().enumerate() {
                    mch.reg(MchBar::rcomp_table_word(ch, group, pull, i))
                        .set(word);
                }
            }
        }
    }
    rcomp_run(mch)?;
    cfg.set(cfg.get() | (1 << 19));
    rcomp_run(mch)?;
    cfg.set((cfg.get() & !(1 << 19)) | (1 << 23));
    cfg2.set(cfg2.get() & !(1 << 17));
    cfg3.set(cfg3.get() | (1 << 7) | (1 << 3));
    ctrl.modify(RcompCtrl::COMPLETE::SET);
    Ok(())
}

/// Reject timings that would silently truncate in GM45's DDR3 fields.
fn validate_register_timings(t: &Ddr3Timing) -> Result<(), ServiceError> {
    let cas = u32::from(t.cas);
    let cas_max = if t.clock == MemClock::Mhz533 { 10 } else { 9 };
    if !(5..=cas_max).contains(&cas)
        || t.tras > 31
        || !(2..=9).contains(&t.trp)
        || !(2..=9).contains(&t.trcd)
        || !(2..=9).contains(&t.trrd)
        || t.trfc > 255
        || t.tfaw > 31
        || !(2..=9).contains(&t.twl)
        || t.twl + 4 + t.twr > 31
        || t.twl + 8 > 31
        || cas + 6 > 15
        || 2 + cas > 15
        || t.trd > 31
    {
        return Err(ServiceError::HardwareError);
    }
    Ok(())
}

fn program_timings(mch: MchBar, t: &Ddr3Timing) {
    let cas = u32::from(t.cas);
    let is_1067 = t.clock == MemClock::Mhz533;
    let clock_index = t.clock.drt4_index();
    // coreboot dram_program_timings(), DDR3 path, CxDRT0..6.
    const DRT4: [[u32; 3]; 4] = [
        [0x07, 0x0a, 0x0d],
        [0x3a, 0x46, 0x5d],
        [0x0c, 0x0e, 0x18],
        [0x21, 0x28, 0x35],
    ];
    for ch in Channel::ALL {
        mch.reg(MchBar::drt0(ch)).modify(
            Drt0::TWL_TWR.val(t.twl + 4 + t.twr)
                + Drt0::TWL_PLUS_8.val(t.twl + 8)
                + Drt0::CAS_HI.val(if is_1067 { 10 - cas } else { 9 - cas })
                + Drt0::CAS_LO.val(cas - if is_1067 { 4 } else { 3 })
                + Drt0::F5.val(3)
                + Drt0::F0.val(1),
        );
        mch.reg(MchBar::drt1(ch)).modify(
            Drt1::MODE.val(1)
                + Drt1::TRAS.val(t.tras)
                + Drt1::TRRD.val(t.trrd - 2)
                + Drt1::TRCD.val(t.trcd - 2)
                + Drt1::TRP.val(t.trp - 2),
        );
        mch.reg(MchBar::drt2(ch)).modify(
            Drt2::TFAW.val(t.tfaw)
                + Drt2::F12.val(if is_1067 { 3 } else { 2 })
                + Drt2::F6.val(if is_1067 { 0xc } else { 9 })
                + Drt2::F0.val(0x13),
        );
        mch.reg(MchBar::drt3(ch)).modify(
            Drt3::F28.val(3)
                + Drt3::F26.val(0)
                + Drt3::CAS_M3.val(cas - 3)
                + Drt3::TRFC.val(t.trfc)
                + Drt3::TWL.val(t.twl - 2),
        );
        mch.reg(MchBar::drt4(ch)).modify(
            Drt4::F27.val(DRT4[0][clock_index])
                + Drt4::F17.val(DRT4[1][clock_index])
                + Drt4::F10.val(DRT4[2][clock_index])
                + Drt4::F0.val(DRT4[3][clock_index]),
        );
        let drt5 = mch.reg(MchBar::drt5(ch));
        let f28 = if is_1067 { 8 } else { drt5.read(Drt5::F28) };
        drt5.modify(
            Drt5::F28.val(f28)
                + Drt5::CAS_P6.val(cas + 6)
                + Drt5::F12.val(0x190)
                + Drt5::CAS_M2.val(cas - 2)
                + Drt5::F0.val(1 << 2),
        );
        mch.reg(MchBar::drt6(ch))
            .modify(Drt6::HI.val(0x066a) + Drt6::EN::SET);
    }
}

fn program_banks(mch: MchBar, dimms: &Ddr3Channels) {
    for ch in Channel::ALL {
        let ranks = dimms.dimms[ch.index()].map_or(0, |d| d.ranks);
        mch.reg(MchBar::drt1(ch))
            .modify(Drt1::BANKS_EN.val(u32::from(ranks > 0)));
        let banks = (0..usize::from(ranks)).fold(0u32, |bits, rank| bits | (1 << (16 + 3 * rank)));
        let dra = mch.reg(MchBar::dra(ch));
        dra.set((dra.get() & !0x07ff_0000) | banks);
    }
}

fn program_odt(mch: MchBar, t: &Ddr3Timing) {
    let cas = u32::from(t.cas);
    let is_1067 = t.clock == MemClock::Mhz533;
    let f0 = match t.clock {
        MemClock::Mhz333 => 0,
        MemClock::Mhz400 => 2,
        MemClock::Mhz533 => 5,
    };
    for ch in Channel::ALL {
        mch.reg(MchBar::odt_high(ch)).modify(
            OdtHigh::F29.val(3)
                + OdtHigh::F20.val(2)
                + OdtHigh::F16.val(cas - 3)
                + OdtHigh::F12.val(7)
                + OdtHigh::F8.val(if is_1067 { 13 - cas } else { 12 - cas })
                + OdtHigh::F4.val(if is_1067 { 1 + cas } else { 2 + cas })
                + OdtHigh::F0.val(7),
        );
        mch.reg(MchBar::odt_low(ch)).modify(
            OdtLow::F28.val(2)
                + OdtLow::F22.val(2)
                + OdtLow::F12.val(2)
                + OdtLow::F4.val(2)
                + OdtLow::F0.val(f0),
        );
    }
}

fn misc_settings(mch: MchBar, timing: &Ddr3Timing) {
    for ch in Channel::ALL {
        let trd = mch.reg(MchBar::trd_misc(ch));
        trd.set((trd.get() & !((1 << 24) | 0x1f)) | timing.trd);
        let twl = mch.reg(MchBar::twl_misc(ch));
        twl.set((twl.get() & !0xf) | (timing.twl as u8));
        let odt = mch.reg(MchBar::odt_misc(ch));
        odt.set((odt.get() & !0xf) | 0xa);
    }
    let misc0 = mch.reg(MchBar::MISC0);
    misc0.set(
        (misc0.get() & !((7 << 29) | (7 << 25) | (3 << 22) | (3 << 10)))
            | (4 << 29)
            | (3 << 25)
            | (1 << 10),
    );
    let misc1 = mch.reg(MchBar::MISC1);
    misc1.set((misc1.get() & !(7 << 16)) | (1 << 21) | (1 << 16));
    let misc2 = mch.reg(MchBar::MISC2);
    misc2.set((misc2.get() & !(7 << 8)) | (3 << 8));
    let misc3 = mch.reg(MchBar::MISC3);
    misc3.set(misc3.get() | (1 << 3));
}

fn clock_crossing_setup(mch: MchBar, pair: ClockPair, dimms: &Ddr3Channels) {
    let values = pair.crossing_values();
    mch.reg(MchBar::CROSSING0).set(values.cross0);
    mch.reg(MchBar::CROSSING1).set(values.cross1);
    if let Some(cross2) = values.cross2 {
        mch.reg(MchBar::CROSSING2).set(cross2);
    }
    for ch in Channel::ALL {
        // Coreboot adds 0xa to SPD raw card 5 to obtain internal card F.
        let card_f = dimms.dimms[ch.index()].is_some_and(|d| d.raw_card == 5);
        let value = if pair == ClockPair::Fsb1067Ddr800 && card_f {
            0x0804_0120
        } else {
            values.channel_default
        };
        mch.reg(MchBar::crossing_lo(ch)).set(value);
        mch.reg(MchBar::crossing_hi(ch)).set(0);
    }
}

fn vc1_program_timings(ep: EpBar, fsb: FsbClock) {
    let (interval, slots) = match fsb {
        FsbClock::Mhz1067 => (0x1a, 0x0138_0138),
        FsbClock::Mhz800 => (0x14, 0x00f0_00f0),
        FsbClock::Mhz667 => (0x10, 0x00c0_00c0),
    };
    ep.reg(EpBar::VC1_INTERVAL).set(interval);
    ep.reg(EpBar::VC1_SLOT0).set(slots);
    ep.reg(EpBar::VC1_SLOT1).set(slots);
}

/// Coreboot `dram_powerup()`: retained DIMMs only get CKE (bit 6), not the
/// DDR3 reset sequence around it.
fn powerup_ddr3(mch: MchBar, resume: bool) {
    fstart_arch::x86::udelay(200);
    mch.reg(MchBar::CLKCFG)
        .modify(ClkCfg::POWER_UP.val(3) + ClkCfg::UPDATE::CLEAR);
    let dram_ctrl = mch.reg(MchBar::DRAM_CTRL);
    if !resume {
        dram_ctrl.modify(DramCtrl::RESET::SET);
        fstart_arch::x86::udelay(1);
    }
    dram_ctrl.modify(DramCtrl::CKE::SET);
    if !resume {
        fstart_arch::x86::udelay(1);
        dram_ctrl.modify(DramCtrl::INIT_DONE::SET + DramCtrl::RESET::CLEAR);
        fstart_arch::x86::udelay(500);
    }
}

fn clock_mux_codes(clock: MemClock, card_f: bool, mixed: bool) -> [u32; 8] {
    let fast = clock == MemClock::Mhz533;
    let codes = [
        if fast && !card_f { 3 } else { 2 },
        if !fast && !card_f { 2 } else { 3 },
        2,
        if card_f { 3 } else { 2 },
        u32::from(fast && !card_f),
        u32::from(fast || card_f),
        0,
        u32::from(card_f),
    ];
    codes.map(|code| code + if mixed { 4 } else { 0 })
}

fn write_io_values(clock: MemClock, stepping: Stepping, ch: Channel, card_f: bool) -> [u32; 4] {
    const SLOW: [[[[u32; 4]; 2]; 2]; 2] = [
        [
            [
                [0xa3255008, 0x26888209, 0x26288208, 0x6188040f],
                [0x7524240b, 0xa5255608, 0x232b8508, 0x5528040f],
            ],
            [
                [0xa6255308, 0x26888209, 0x212b7508, 0x6188040f],
                [0x7524240b, 0xa6255708, 0x132b7508, 0x5528040f],
            ],
        ],
        [
            [
                [0xc5257208, 0x26888209, 0x26288208, 0x6188040f],
                [0x7524240b, 0xc5257608, 0x232b8508, 0x5528040f],
            ],
            [
                [0xb6256308, 0x26888209, 0x212b7508, 0x6188040f],
                [0x7524240b, 0xb6256708, 0x132b7508, 0x5528040f],
            ],
        ],
    ];
    const FAST: [[[u32; 4]; 2]; 2] = [
        [
            [0xb2254708, 0x002b7408, 0x132b8008, 0x7228060f],
            [0xb0255008, 0xa4254108, 0x4528b409, 0x9428230f],
        ],
        [
            [0xa4254208, 0x022b6108, 0x132b8208, 0x9228210f],
            [0x6024140b, 0x92244408, 0x252ba409, 0x9328360c],
        ],
    ];
    let card = usize::from(card_f);
    let conv_a1 = usize::from(stepping == Stepping::ConversionA1);
    match clock {
        MemClock::Mhz333 => SLOW[conv_a1][0][card],
        MemClock::Mhz400 => SLOW[conv_a1][1][card],
        MemClock::Mhz533 => FAST[ch.index()][card],
    }
}

struct IoRateTuning {
    io1_hi: u32,
    io2_hi: u32,
    io2_lo: u32,
    io6_mid: u32,
    io6_lo: u32,
    lane_p: u32,
    lane_t: u32,
}

impl IoRateTuning {
    const fn for_clock(clock: MemClock) -> Self {
        match clock {
            MemClock::Mhz333 => Self {
                io1_hi: 9,
                io2_hi: 2,
                io2_lo: 10,
                io6_mid: 2,
                io6_lo: 12,
                lane_p: 1,
                lane_t: 4,
            },
            MemClock::Mhz400 => Self {
                io1_hi: 7,
                io2_hi: 3,
                io2_lo: 7,
                io6_mid: 3,
                io6_lo: 10,
                lane_p: 2,
                lane_t: 3,
            },
            MemClock::Mhz533 => Self {
                io1_hi: 8,
                io2_hi: 4,
                io2_lo: 4,
                io6_mid: 4,
                io6_lo: 7,
                lane_p: 2,
                lane_t: 1,
            },
        }
    }
}

fn initialize_ddr3_io(mch: MchBar, dimms: &Ddr3Channels, clock: MemClock, stepping: Stepping) {
    let rate = IoRateTuning::for_clock(clock);
    let io0 = mch.reg(MchBar::IO0);
    io0.set((io0.get() & !(3 << 13)) | (1 << 9) | (1 << 13));
    let io1 = mch.reg(MchBar::IO1);
    io1.set(
        (io1.get()
            & !(0xff | (1 << 11) | (1 << 12) | (1 << 16) | (1 << 18) | (1 << 27) | (0xf << 28)))
            | (1 << 7)
            | (1 << 11)
            | (1 << 16)
            | (rate.io1_hi << 28),
    );
    let io7 = mch.reg(MchBar::IO7);
    io7.set(io7.get() & !1);
    let io2 = mch.reg(MchBar::IO2);
    io2.set(
        (io2.get() & !((1 << 20) | (7 << 11) | (0xf << 24) | (0xf << 16)))
            | (3 << 11)
            | (rate.io2_hi << 24)
            | (rate.io2_lo << 16),
    );
    for reg in [MchBar::IO3, MchBar::IO4] {
        let r = mch.reg(reg);
        r.set(r.get() & !((1 << 3) | (1 << 11) | (1 << 19) | (1 << 27)));
    }
    let io5 = mch.reg(MchBar::IO5);
    io5.set(io5.get() | (1 << 14));
    let io6 = mch.reg(MchBar::IO6);
    io6.set(
        (io6.get() & !((0xf << 8) | (7 << 20) | 0xf | (0xf << 24)))
            | (3 << 20)
            | (5 << 24)
            | (rate.io6_mid << 8)
            | rate.io6_lo,
    );
    mch.reg(MchBar::RCOMP_CTRL)
        .modify(RcompCtrl::TOP_BITS.val(0) + RcompCtrl::MODE_HI.val(2) + RcompCtrl::MODE_LO.val(2));
    let rcomp_io = mch.reg(MchBar::RCOMP_IO);
    rcomp_io.set(rcomp_io.get() & !(0xf << 20));
    let rcomp_cfg = mch.reg(MchBar::RCOMP_CFG);
    rcomp_cfg.set(rcomp_cfg.get() & !(1 << 6));
    let rcomp_io2 = mch.reg(MchBar::RCOMP_IO2);
    rcomp_io2.set((rcomp_io2.get() & !(7 << 28)) | (2 << 28));
    let rcomp_cfg3 = mch.reg(MchBar::RCOMP_CFG3);
    rcomp_cfg3.set((rcomp_cfg3.get() & !0x77) | 0x11);

    let card_f = dimms.dimms.map(|d| d.is_some_and(|d| d.raw_card == 5));
    for ch in Channel::ALL {
        if dimms.dimms[ch.index()].is_none() {
            continue;
        }
        let mixed = ch == Channel::B && (dimms.dimms[0].is_none() || card_f[0] != card_f[1]);
        let mux = clock_mux_codes(clock, card_f[ch.index()], mixed);
        for (lane, &code) in mux.iter().enumerate() {
            mch.reg(MchBar::read_lane_raw(ch, lane))
                .modify(ReadLane::MUX.val(code));
        }
    }
    for ch in Channel::ALL {
        if dimms.dimms[ch.index()].is_none() {
            continue;
        }
        // Coreboot skips channel B's write-lane table when both populated
        // channels use the same card type (at every supported clock).
        if ch == Channel::B && dimms.dimms[0].is_some() && card_f[0] == card_f[1] {
            continue;
        }
        let values = write_io_values(clock, stepping, ch, card_f[ch.index()]);
        for (group, &value) in values.iter().enumerate() {
            mch.reg(MchBar::write_group(ch, group)).set(value);
        }
    }
    mch.reg(MchBar::WRITE_IO0).set(0x00e7_0067);
    mch.reg(MchBar::WRITE_IO1).set(0x000d_8000);
    mch.reg(MchBar::WRITE_IO2).set(0x00e7_0067);
    mch.reg(MchBar::WRITE_IO3).set(0x000d_8000);
    for ch in Channel::ALL {
        if dimms.dimms[ch.index()].is_none() {
            continue;
        }
        for lane in (0..8).rev() {
            mch.reg(MchBar::read_lane_raw(ch, lane)).modify(
                ReadLane::TRAINED_EN.val(0)
                    + ReadLane::BIT8::CLEAR
                    + ReadLane::INIT_BIT::SET
                    + ReadLane::P.val(rate.lane_p)
                    + ReadLane::T.val(rate.lane_t),
            );
        }
    }
}

fn prejedec_memory_map(mch: MchBar, hb: &super::Gm45HostBridgePciConfig, layout: &RankLayout) {
    for ch in Channel::ALL {
        let idx = ch.index();
        for (pair, &value) in layout.bounds[idx].iter().enumerate() {
            mch.reg(MchBar::drb(ch, pair)).set(value);
        }
        let dra = mch.reg(MchBar::dra(ch));
        dra.set((dra.get() & !0xffff) | layout.pages[idx]);
    }
    // 2048 MiB PCI MMIO default, no ME allocation and at most four 128 MiB
    // dummy ranks: no low-memory clipping or remap is possible here.
    hb.tom.set((layout.total_mb >> 7) as u16);
    hb.tolud.set((layout.total_mb << 4) as u16);
    hb.touud.set(layout.total_mb as u16);
    hb.remap_base.set(0x3ff);
    hb.remap_limit.set(0);
    mch.reg(MchBar::DCC)
        .modify(Dcc::INTERLEAVED::CLEAR + Dcc::NO_CHANXOR::SET);
}

// gm45/raminit.c jedec_init_ddr3(): command bits in DCC, DRAM address
// bits in the read address (not a write to DRAM). The second MR0 clears DLL
// reset. The pre-JEDEC map places each populated rank at a 128 MiB boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JedecCommand {
    selector: u32,
    address_bits: u32,
}

fn ddr3_jedec_commands(t: &Ddr3Timing) -> Result<[JedecCommand; 5], ServiceError> {
    const WR_LUT: [u32; 8] = [1, 2, 3, 4, 5, 5, 6, 6];
    let wr = *WR_LUT
        .get(
            usize::try_from(t.twr)
                .map_err(|_| ServiceError::HardwareError)?
                .checked_sub(5)
                .ok_or(ServiceError::HardwareError)?,
        )
        .ok_or(ServiceError::HardwareError)?;
    if !(4..=11).contains(&t.cas) || !(5..=12).contains(&t.twl) {
        return Err(ServiceError::HardwareError);
    }
    let mr0 = (wr << 12) | ((u32::from(t.cas) - 4) << 7) | (1 << 6);
    Ok([
        JedecCommand {
            selector: (Dcc::COMMAND::Emrs + Dcc::EREG.val(1)).value,
            address_bits: (t.twl - 5) << 6,
        },
        JedecCommand {
            selector: (Dcc::COMMAND::Emrs + Dcc::EREG.val(2)).value,
            address_bits: 0,
        },
        JedecCommand {
            selector: Dcc::COMMAND::Emrs.value,
            address_bits: (1 << 9) | (1 << 4),
        },
        JedecCommand {
            selector: Dcc::COMMAND::Mrs.value,
            address_bits: mr0 | (1 << 11),
        },
        JedecCommand {
            selector: Dcc::COMMAND::Mrs.value,
            address_bits: mr0,
        },
    ])
}

fn jedec_ddr3(
    mch: MchBar,
    hb: &super::Gm45HostBridgePciConfig,
    layout: &RankLayout,
    commands: &[JedecCommand; 5],
) {
    let gate = mch.reg(MchBar::JEDEC_GATE);
    gate.set(gate.get() | (1 << 1));
    let setup = mch.reg(MchBar::JEDEC_SETUP);
    setup.set(setup.get() | (3 << 1));
    let jch0 = mch.reg(MchBar::JEDEC_CH0);
    jch0.set(jch0.get() | (3 << 24));
    let jch1 = mch.reg(MchBar::JEDEC_CH1);
    jch1.set(jch1.get() | (3 << 24));
    for ch in Channel::ALL {
        mch.reg(MchBar::write_pointer(ch))
            .modify(WritePointer::RESET::SET);
    }
    let dcc = mch.reg(MchBar::DCC);
    dcc.modify(Dcc::COMMAND::Nop); // NOP, preserve EREG select.
    hb.jedec_control.modify(JedecControl::DDR_RESET::CLEAR);
    hb.jedec_control.modify(JedecControl::DDR_RESET::SET);
    fstart_arch::x86::udelay(2);
    let sel_mask = (Dcc::COMMAND.mask << Dcc::COMMAND.shift) | (Dcc::EREG.mask << Dcc::EREG.shift);
    for base in layout.all_ranks() {
        for command in commands {
            dcc.set((dcc.get() & !sel_mask) | command.selector);
            // SAFETY: the pre-JEDEC map decodes each dummy 128 MiB rank.
            // Rank 0 is physical address zero: Rust volatile reads require
            // a non-null pointer, so issue the command read in assembly.
            unsafe {
                core::arch::asm!(
                    "mov {value:e}, dword ptr [{address}]",
                    address = in(reg) (base | command.address_bits as usize),
                    value = out(reg) _,
                    options(nostack, preserves_flags),
                );
            }
        }
    }
}

fn post_jedec_ddr3(mch: MchBar, hb: &super::Gm45HostBridgePciConfig, quadcore: bool) {
    let gate = mch.reg(MchBar::JEDEC_GATE);
    gate.set(gate.get() & !(1 << 1));
    let setup = mch.reg(MchBar::JEDEC_SETUP);
    setup.set(setup.get() & !(3 << 1));
    setup.set(setup.get() | (1 << 15));
    setup.set(setup.get() & !(1 << 19));
    for ch in Channel::ALL {
        mch.reg(MchBar::post_jedec_ctrl0(ch)).set(0x6c4);
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::post_jedec_ctrl1(ch)).set(0x871a_066d);
    }
    let jch0 = mch.reg(MchBar::JEDEC_CH0);
    jch0.set(jch0.get() | (1 << 26));
    jch0.set(jch0.get() & !(3 << 24));
    jch0.set(jch0.get() | (1 << 23));
    for shift in [20, 17, 14, 11, 8] {
        let value = if shift == 20 { 3 } else { 6 };
        jch0.set((jch0.get() & !(7 << shift)) | (value << shift));
    }
    let jch1 = mch.reg(MchBar::JEDEC_CH1);
    jch1.set(jch1.get() & !(3 << 24));
    jch1.set(jch1.get() & !(1 << 23));
    for shift in [20, 17, 14, 11, 8] {
        let value = if shift == 20 { 3 } else { 6 };
        jch1.set((jch1.get() & !(7 << shift)) | (value << shift));
    }
    if quadcore {
        let qc = mch.reg(MchBar::QUADCORE_CTRL);
        qc.set(qc.get() | (0xbfbf << 16));
    }
    let dcc = mch.reg(MchBar::DCC);
    dcc.modify(Dcc::COMMAND::Normal + Dcc::INITIALIZED::SET);
    hb.jedec_control.modify(JedecControl::DDR_RESET::SET);
    hb.jedec_control.modify(JedecControl::DDR_RESET::CLEAR);
    // DDR3 ZQ: wait 2 us, select mode 5, pulse timing6 bit 3 for 1 us,
    // then return to normal command mode 7 (coreboot raminit.c).
    fstart_arch::x86::udelay(2);
    dcc.modify(Dcc::COMMAND::Zq);
    for ch in Channel::ALL {
        mch.reg(MchBar::drt6(ch)).modify(Drt6::ZQ_PULSE::SET);
    }
    fstart_arch::x86::udelay(1);
    for ch in Channel::ALL {
        mch.reg(MchBar::drt6(ch)).modify(Drt6::ZQ_PULSE::CLEAR);
    }
    dcc.modify(Dcc::COMMAND::Normal);
}

// coreboot raminit_receive_enable_calibration.c: C is channel-wide after the
// search, while PH/T/P and the group offset PRE live in CxRECy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RecTiming {
    c: i32,
    pre: i32,
    ph: i32,
    t: i32,
    p: i32,
    t_bound: i32,
    p_bound: i32,
}

impl RecTiming {
    fn new(timing: &Ddr3Timing) -> Self {
        Self {
            c: i32::from(timing.cas) + 1,
            pre: 0,
            ph: 0,
            t: 0,
            p: 0,
            t_bound: if timing.clock == MemClock::Mhz533 {
                9
            } else {
                12
            },
            p_bound: if timing.clock == MemClock::Mhz533 {
                8
            } else {
                1
            },
        }
    }

    fn normalize(&mut self) -> Result<(), ServiceError> {
        // A search may traverse a negative quarter step or a complete clock.
        // Keep the values signed until every carry has been resolved.
        self.t += self.p.div_euclid(self.p_bound);
        self.p = self.p.rem_euclid(self.p_bound);
        let halves = self.t.div_euclid(self.t_bound);
        self.t = self.t.rem_euclid(self.t_bound);
        self.ph += 2 * halves;
        self.c += self.ph.div_euclid(4);
        self.ph = self.ph.rem_euclid(4);
        if !(0..16).contains(&self.c) || !(0..=3).contains(&self.pre) || self.t > 15 || self.p > 7 {
            return Err(ServiceError::HardwareError);
        }
        Ok(())
    }

    fn quarter_step(&mut self) {
        self.t += self.t_bound / 2;
        self.p += (self.t_bound & 1) * (self.p_bound / 2);
    }

    fn quarter_backstep(&mut self) {
        self.t -= self.t_bound / 2;
        self.p -= (self.t_bound & 1) * (self.p_bound / 2);
    }

    fn field_value(&self) -> tock_registers::fields::FieldValue<u32, RecGroup::Register> {
        RecGroup::T.val(self.t as u32)
            + RecGroup::P.val(self.p as u32)
            + RecGroup::PH.val(self.ph as u32)
            + RecGroup::PRE.val(self.pre as u32)
    }
}

const REC_LANES: [[[usize; 2]; 4]; 2] = [
    [[0, 1], [2, 3], [4, 5], [6, 7]],
    [[0, 2], [1, 3], [4, 6], [5, 7]],
];
const REC_PROBE_LANES: [[[usize; 2]; 4]; 2] = [
    [[0, 1], [2, 3], [4, 5], [6, 7]],
    [[0, 0], [3, 3], [6, 6], [5, 5]],
];

#[derive(Clone, Copy)]
struct RecGroupTarget {
    mch: MchBar,
    ch: Channel,
    group: usize,
}

impl RecGroupTarget {
    fn program(self, timing: &mut RecTiming) -> Result<(), ServiceError> {
        timing.normalize()?;
        self.mch
            .reg(MchBar::drt3(self.ch))
            .modify(Drt3::REC_COARSE.val(timing.c as u32));
        self.mch
            .reg(MchBar::rec_group(self.ch, self.group))
            .modify(timing.field_value());
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct RecGroupProbe {
    target: RecGroupTarget,
    rank0: usize,
    lanes: [usize; 2],
}

impl RecGroupProbe {
    fn program(self, timing: &mut RecTiming) -> Result<(), ServiceError> {
        self.target.program(timing)
    }

    fn read_dqs_level(self, lane: usize) -> bool {
        let pointer = self.target.mch.reg(MchBar::write_pointer(self.target.ch));
        pointer.modify(WritePointer::RESET::CLEAR);
        pointer.modify(WritePointer::RESET::SET);
        // The temporary rank map places the first populated rank at address 0.
        // Use a hardware read in assembly; Rust's volatile read requires non-null.
        unsafe {
            core::arch::asm!(
                "mov {value:e}, dword ptr [{address}]",
                address = in(reg) self.rank0,
                value = out(reg) _,
                options(nostack, preserves_flags),
            );
        }
        self.target
            .mch
            .reg(MchBar::read_lane(self.target.ch, lane))
            .is_set(ReadLane::DQS_LEVEL)
    }

    fn seek(
        self,
        timing: &mut RecTiming,
        probe: RecProbe,
        step: impl Fn(&mut RecTiming),
    ) -> Result<(), ServiceError> {
        // Also bounded by the representable C range, but a stuck DQS signal
        // must never turn calibration into an unbounded polling loop.
        for _ in 0..256 {
            // Preserve coreboot's short-circuit reads. Each lane read resets
            // the pointer and triggers exactly one rank-zero sampling read.
            let first = self.read_dqs_level(self.lanes[0]);
            let searching = match probe {
                RecProbe::AnyHigh => first || self.read_dqs_level(self.lanes[1]),
                RecProbe::BothLow => !first && !self.read_dqs_level(self.lanes[1]),
                RecProbe::AnyLow => !first || !self.read_dqs_level(self.lanes[1]),
            };
            if !searching {
                return Ok(());
            }
            step(timing);
            self.program(timing)?;
        }
        Err(ServiceError::HardwareError)
    }

    fn find_edge(self, timing: &mut RecTiming) -> Result<(), ServiceError> {
        timing.t += 2;
        self.program(timing)?;
        self.seek(timing, RecProbe::BothLow, |t| t.quarter_step())?;
        timing.quarter_backstep();
        self.program(timing)?;
        self.seek(timing, RecProbe::AnyLow, |t| t.p += 1)
    }
}

#[derive(Clone, Copy)]
enum RecProbe {
    AnyHigh,
    BothLow,
    AnyLow,
}

pub(super) fn reset_readwrite_pointers(mch: MchBar) {
    for ch in Channel::ALL {
        let drc1 = mch.reg(MchBar::drc1(ch));
        drc1.modify(Drc1::PTR_RESET::SET);
        drc1.modify(Drc1::PTR_RESET::CLEAR);
    }
    for ch in Channel::ALL {
        let ptr = mch.reg(MchBar::write_pointer(ch));
        ptr.modify(WritePointer::RESET::CLEAR);
        ptr.modify(WritePointer::RESET::SET);
        ptr.modify(WritePointer::ENABLE::SET);
    }
}

fn receive_enable_calibration(
    mch: MchBar,
    dimms: &Ddr3Channels,
    timing: &Ddr3Timing,
    layout: &RankLayout,
) -> Result<(), ServiceError> {
    for ch in Channel::ALL {
        if let Some(dimm) = dimms.dimms[ch.index()] {
            let map = &REC_LANES[usize::from(dimm.raw_card == 5)];
            for (group, lanes) in map.iter().enumerate() {
                let lo = (lanes[0] as i32 - group as i32) as u32 & 3;
                let hi = (lanes[1] as i32 - group as i32 - 1) as u32 & 3;
                mch.reg(MchBar::rec_group(ch, group)).modify(
                    RecGroup::HI_LANE.val(hi) + RecGroup::BIT8::CLEAR + RecGroup::LO_LANE.val(lo),
                );
            }
        }
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::receive_enable(ch))
            .modify(ReceiveEnable::ENABLE::SET);
    }
    for ch in Channel::ALL {
        mch.reg(MchBar::write_pointer(ch))
            .modify(WritePointer::ENABLE::CLEAR + WritePointer::RESET::SET);
    }
    let result: Result<(), ServiceError> = (|| {
        for ch in Channel::ALL {
            let Some(dimm) = dimms.dimms[ch.index()] else {
                continue;
            };
            let rank0 = *layout
                .channel_ranks(ch)
                .first()
                .ok_or(ServiceError::HardwareError)?;
            let card_f = dimm.raw_card == 5;
            let mut groups = [RecTiming::new(timing); 4];
            for (group, t) in groups.iter_mut().enumerate() {
                let target = RecGroupTarget { mch, ch, group };
                let probe = RecGroupProbe {
                    target,
                    rank0,
                    lanes: REC_PROBE_LANES[usize::from(card_f)][group],
                };
                probe.program(t)?;
                probe.seek(t, RecProbe::AnyHigh, |t| t.quarter_step())?;
                probe.find_edge(t)?;
                t.quarter_step();
                probe.program(t)?;
                probe.seek(t, RecProbe::AnyHigh, |t| t.c -= 1)?;
                probe.find_edge(t)?;
                t.ph -= 2;
                t.normalize()?;
                if card_f {
                    t.t += 1;
                    target.program(t)?;
                }
            }
            let c_min = groups
                .iter()
                .map(|t| t.c)
                .min()
                .ok_or(ServiceError::HardwareError)?;
            for (group, t) in groups.iter_mut().enumerate() {
                t.pre = t.c - c_min;
                t.c = c_min;
                RecGroupTarget { mch, ch, group }.program(t)?;
            }
        }
        Ok(())
    })();
    for ch in Channel::ALL {
        mch.reg(MchBar::receive_enable(ch))
            .modify(ReceiveEnable::ENABLE::CLEAR);
    }
    reset_readwrite_pointers(mch);
    result?;
    // Coreboot lends CxDRT3[10:7] - 1 into CxDRT5[7:4]. Empty channels
    // have no trained C and must not silently wrap zero to 15.
    for ch in Channel::ALL {
        if dimms.dimms[ch.index()].is_none() {
            continue;
        }
        let coarse = mch.reg(MchBar::drt3(ch)).read(Drt3::REC_COARSE);
        let lent = coarse.checked_sub(1).ok_or(ServiceError::HardwareError)?;
        mch.reg(MchBar::drt5(ch)).modify(Drt5::CAS_M2.val(lent));
    }
    Ok(())
}

/// Advance through DDR3 initialization, mapping and post-map register setup;
/// fail closed. `BootMode::Resume` replays a validated S3 record: like
/// coreboot's `raminit(s3resume)`, self-refreshing DIMMs skip the power-up
/// reset and JEDEC commands and get their read/write training restored, never
/// retested.
pub(super) fn prepare_ddr3(inputs: &RaminitInputs<'_>) -> Result<TrainingRecord, ServiceError> {
    let pair = ClockPair::new(inputs.fsb, inputs.timing.clock)?;
    validate_register_timings(inputs.timing)?;
    let commands = ddr3_jedec_commands(inputs.timing)?;
    let layout = RankLayout::build(inputs.dimms)?;
    let igd_enabled = inputs.graphics != super::Gm45GraphicsPolicy::Discrete;
    let graphics_plan = post_map::preflight(
        inputs.mch,
        inputs.dimms,
        inputs.timing,
        inputs.graphics,
        inputs.capid_high,
    )?;
    // Reject unsupported geometry before training, not after JEDEC/calibration.
    // ME presence is independent of the requested DEVEN policy.
    let me_active = super::IntelGm45::me_active();
    let final_map = map::compute(
        inputs.dimms,
        igd_enabled,
        inputs.uma_mb,
        inputs.capid_high,
        me_active,
    )?;

    inputs
        .mch
        .reg(MchBar::DRAM_CTRL)
        .modify(DramCtrl::DDR3_MODE.val(3));
    set_memory_clock(inputs.mch, inputs.timing.clock)?;
    if let post_map::GraphicsPlan::Enabled { variant, .. } = graphics_plan {
        set_igd_memory_frequencies(inputs.mch, variant)?;
    }
    configure_dram_control(inputs.mch, inputs.dimms, inputs.timing.clock);
    initialize_rcomp(inputs.mch, inputs.stepping)?;
    powerup_ddr3(inputs.mch, matches!(inputs.boot, BootMode::Resume(_)));
    program_timings(inputs.mch, inputs.timing);
    program_banks(inputs.mch, inputs.dimms);
    for ch in Channel::ALL {
        if inputs.dimms.dimms[ch.index()].is_some() {
            let dclk = inputs.mch.reg(MchBar::dclkdis(ch));
            dclk.set(dclk.get() | 3);
        }
    }
    program_odt(inputs.mch, inputs.timing);
    misc_settings(inputs.mch, inputs.timing);
    clock_crossing_setup(inputs.mch, pair, inputs.dimms);
    vc1_program_timings(inputs.ep, inputs.fsb);
    initialize_ddr3_io(
        inputs.mch,
        inputs.dimms,
        inputs.timing.clock,
        inputs.stepping,
    );
    // SAFETY: ECAM was enabled by early host-bridge setup.
    let hb = unsafe { EcamDevice::new(0, 0, 0).regs::<super::Gm45HostBridgePciConfig>() };
    prejedec_memory_map(inputs.mch, hb, &layout);
    if matches!(inputs.boot, BootMode::Cold) {
        jedec_ddr3(inputs.mch, hb, &layout, &commands);
    }
    post_jedec_ddr3(inputs.mch, hb, inputs.cores == CpuCores::Quad);
    receive_enable_calibration(inputs.mch, inputs.dimms, inputs.timing, &layout)?;
    let record = match inputs.boot {
        BootMode::Resume(rec) => {
            if inputs.timing.clock == MemClock::Mhz533 {
                rec.restore(inputs.mch);
            }
            *rec
        }
        BootMode::Cold => {
            let mut rec = TrainingRecord::new(inputs.dimms, inputs.timing);
            if inputs.timing.clock == MemClock::Mhz533 {
                training::train_and_capture(inputs.mch, inputs.dimms, &layout, &mut rec)?;
            }
            rec
        }
    };
    map::program(inputs.mch, hb, &final_map);
    post_map::program(inputs, hb, final_map.interleaved, graphics_plan)?;
    // Check the programmed decode against the computed geometry *after* the
    // post-map IGD policy (which may turn off graphics stolen memory). Only
    // then may the caller test the mapped DRAM and publish it as usable.
    let expected_ggc = if inputs.graphics == super::Gm45GraphicsPolicy::Discrete {
        2
    } else {
        final_map.ggc
    };
    if hb.tom.get() & 0x1ff != final_map.tom
        || hb.tolud.get() & 0xfff0 != final_map.tolud
        || hb.touud.get() != final_map.touud
        || hb.remap_base.get() & 0x3ff != final_map.remap_base
        || hb.remap_limit.get() & 0x3ff != final_map.remap_limit
        || hb.esmramc.get() & 7 != 3
        || hb.ggc.get() & 0x0ff2 != expected_ggc & 0x0ff2
    {
        return Err(ServiceError::HardwareError);
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gm45_receive_timing_carries_and_rejects_invalid_fields() {
        let slow = Ddr3Timing {
            clock: MemClock::Mhz400,
            cas: 6,
            tck_256ns: 0,
            tras: 0,
            trp: 0,
            trcd: 0,
            twr: 0,
            trfc: 0,
            trd: 0,
            trrd: 0,
            tfaw: 0,
            twl: 0,
        };
        let mut t = RecTiming::new(&slow);
        assert_eq!((t.c, t.t_bound, t.p_bound), (7, 12, 1));
        t.quarter_step();
        t.normalize().unwrap();
        assert_eq!((t.c, t.ph, t.t, t.p), (7, 0, 6, 0));
        t.quarter_step();
        t.normalize().unwrap();
        assert_eq!((t.c, t.ph, t.t, t.p), (7, 2, 0, 0));
        t.ph -= 2;
        t.quarter_backstep();
        t.normalize().unwrap();
        assert_eq!((t.c, t.ph, t.t, t.p), (6, 2, 6, 0));
        let mut fast = RecTiming::new(&Ddr3Timing {
            clock: MemClock::Mhz533,
            ..slow
        });
        fast.quarter_step();
        fast.normalize().unwrap();
        assert_eq!((fast.t, fast.p), (4, 4));
        fast.p += 5;
        fast.normalize().unwrap();
        assert_eq!((fast.t, fast.p), (5, 1));
        fast.pre = 4;
        assert!(fast.normalize().is_err());
        fast.pre = 0;
        fast.c = -1;
        assert!(fast.normalize().is_err());
        fast.c = 16;
        assert!(fast.normalize().is_err());
    }

    #[test]
    fn gm45_ddr3_jedec_modes_follow_the_timing_and_ranks_are_placed() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: false,
        };
        let dimms = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        let timing = select_ddr3_timing(&dimms, FsbClock::Mhz800, 800).unwrap();
        let mut fast = timing;
        fast.twl = 6;
        fast.cas = 7;
        fast.twr = 12;
        let seq = ddr3_jedec_commands(&fast).unwrap();
        assert_eq!(seq[0].address_bits, 1 << 6);
        assert_eq!(seq[4].address_bits, (6 << 12) | (3 << 7) | (1 << 6));
        for twr in [4, 13] {
            fast.twr = twr;
            assert!(ddr3_jedec_commands(&fast).is_err());
        }
        let layout = RankLayout::build(&dimms).unwrap();
        assert_eq!(layout.channel_ranks(Channel::A), &[0]);
        assert_eq!(layout.channel_ranks(Channel::B), &[]);
        let mut both = dimms;
        both.dimms[0].as_mut().unwrap().ranks = 2;
        both.dimms[1] = both.dimms[0];
        let layout = RankLayout::build(&both).unwrap();
        assert_eq!(layout.channel_ranks(Channel::A), &[0, 128 << 20]);
        assert_eq!(layout.channel_ranks(Channel::B), &[256 << 20, 384 << 20]);
        both.dimms[1].as_mut().unwrap().ranks = 3;
        assert!(RankLayout::build(&both).is_err());
    }

    #[test]
    fn gm45_igd_fuses_and_vco_tables_match_coreboot() {
        // Variant 1, render fuse 1 => GM45. Variant 7 => PM45.
        assert_eq!(
            GmchVariant::from_capid_high((1 << 10) | (1 << 3)),
            Ok(GmchVariant::Gm45)
        );
        assert_eq!(GmchVariant::from_capid_high(7 << 10), Ok(GmchVariant::Pm45));
        assert!(GmchVariant::from_capid_high((4 << 10) | (1 << 3)).is_err()); // GS45
        assert!(GmchVariant::from_capid_high(5 << 10).is_err());
        assert_eq!(igd_frequency_codes(4, GmchVariant::Gm45), Ok((13, 12, 1)));
        assert_eq!(igd_frequency_codes(2, GmchVariant::Pm45), Ok((11, 10, 1)));
        assert!(igd_frequency_codes(3, GmchVariant::Gm45).is_err());
    }

    #[test]
    fn gm45_crossing_pairs_reject_unsupported_clocks() {
        assert_eq!(
            ClockPair::new(FsbClock::Mhz1067, MemClock::Mhz533)
                .unwrap()
                .crossing_values(),
            CrossingValues {
                cross1: 0x0018_0006,
                cross0: 0x0081_0060,
                cross2: None,
                channel_default: 0x4010_0401,
            }
        );
        assert_eq!(
            ClockPair::new(FsbClock::Mhz800, MemClock::Mhz333)
                .unwrap()
                .crossing_values(),
            CrossingValues {
                cross1: 0x0060_001c,
                cross0: 0x0003_0c00,
                cross2: Some(0x380),
                channel_default: 0x0008_0201,
            }
        );
        assert!(ClockPair::new(FsbClock::Mhz1067, MemClock::Mhz333).is_err());
        assert!(ClockPair::new(FsbClock::Mhz667, MemClock::Mhz400).is_err());
    }

    #[test]
    fn gm45_ddr3_register_fields_reject_unrepresentable_cycles() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: false,
        };
        let channels = probe_ddr3(&mut bus, &[0x50, 0, 0, 0]).unwrap();
        let mut timing = select_ddr3_timing(&channels, FsbClock::Mhz800, 800).unwrap();
        assert!(validate_register_timings(&timing).is_ok());
        timing.cas = 10; // DRT0 CAS field underflows on DDR3-800.
        assert!(validate_register_timings(&timing).is_err());
        timing.cas = 6;
        timing.tras = 32; // DRT1 tRAS field has five bits.
        assert!(validate_register_timings(&timing).is_err());
    }

    #[test]
    fn gm45_dummy_map_is_sequential_and_keeps_empty_rank_boundaries() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: true,
        };
        let mut one = probe_ddr3(&mut bus, &[0x50, 0, 0, 0]).unwrap();
        one.dimms[0].as_mut().unwrap().ranks = 2;
        let layout = RankLayout::build(&one).unwrap();
        assert_eq!(
            (layout.bounds, layout.pages, layout.total_mb),
            (
                [[0x0008_0004, 0x0008_0008], [0x0008_0008, 0x0008_0008]],
                [0x22, 0],
                256
            )
        );
        let mut both = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        both.dimms[0].as_mut().unwrap().ranks = 2;
        let layout = RankLayout::build(&both).unwrap();
        assert_eq!(
            (layout.bounds, layout.pages, layout.total_mb),
            (
                [[0x0008_0004, 0x0008_0008], [0x000c_000c, 0x000c_000c]],
                [0x22, 2],
                384
            )
        );
        let second_only = Ddr3Channels {
            dimms: [None, both.dimms[1]],
            spd: both.spd,
        };
        let layout = RankLayout::build(&second_only).unwrap();
        assert_eq!(
            (layout.bounds, layout.pages, layout.total_mb),
            ([[0, 0], [0x0004_0004, 0x0004_0004]], [0, 2], 128)
        );
    }

    #[test]
    fn gm45_final_map_single_and_interleaved_rank_boundaries() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: true,
        };
        let one = probe_ddr3(&mut bus, &[0x50, 0, 0, 0]).unwrap();
        let rank_mb = one.dimms[0].unwrap().rank_capacity_mb;
        let single = map::compute(&one, false, 32, 1 << 15, false).unwrap();
        assert!(!single.interleaved);
        assert_eq!(single.bounds[0][0], ((rank_mb >> 5) & 0x1fc) * 0x1_0001);
        assert_eq!(single.bounds[1][0], single.bounds[0][0]);
        assert_eq!(single.pages, [3, 0]); // SPD 1 KiB/chip becomes 8 KiB/rank.
        assert_eq!(single.tom, (rank_mb >> 7) as u16);
        assert_eq!(single.touud, rank_mb as u16);
        assert_eq!(single.remap_base, 0x3ff);
        assert_eq!(single.ggc, 2);
        assert_eq!(map::compute(&one, true, 32, 1 << 1, false).unwrap().ggc, 2);
        let mut both = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        both.dimms[0].as_mut().unwrap().ranks = 2;
        both.dimms[1].as_mut().unwrap().ranks = 2;
        let dual = map::compute(&both, true, 32, 0, false).unwrap();
        assert!(dual.interleaved);
        assert_eq!(dual.bounds[0], dual.bounds[1]);
        assert_eq!(
            dual.bounds[0][0],
            (((rank_mb * 2) >> 5) << 16) | (rank_mb >> 5)
        );
        assert_eq!(dual.ggc, 0x0b50);
        assert_eq!(dual.tom, ((rank_mb * 4) >> 7) as u16);
        assert_eq!(dual.tolud, 2048 << 4);
        assert_eq!(dual.touud, (rank_mb * 4 + 2048) as u16);
        assert_eq!(dual.remap_base, ((rank_mb * 4) >> 6) as u16);
        assert_eq!(dual.remap_limit, ((rank_mb * 4 + 2048 - 64) >> 6) as u16);
    }

    #[test]
    fn gm45_final_map_me_reclaim_and_e820_boundaries() {
        use fstart_core::services::memory_detect::{E820Entry, E820Kind, build_pc_compatible_e820};
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: true,
        };
        let mut both = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        both.dimms[0].as_mut().unwrap().ranks = 2;
        both.dimms[1].as_mut().unwrap().ranks = 2;
        let map = map::compute(&both, true, 32, 1 << 16, true).unwrap();
        // No VT-d shadow GTT: 32 MiB UMA + 2 MiB GTT + 2 MiB TSEG.
        assert_eq!(map.ggc, 0x0350);
        assert_eq!(map.tolud, 2048 << 4);
        assert_eq!(map.remap_base, 4096 >> 6);
        assert_eq!(map.touud, 6080); // 4096 + (4096 - 2048) - 64 MiB ME
        let usable = (u32::from(map.tolud) >> 4) - 36;
        let mut entries = [E820Entry::zeroed(); 8];
        let n = build_pc_compatible_e820(
            &mut entries,
            usable << 20,
            u64::from(map.touud) << 20,
            u32::from(map.tolud) << 16,
        )
        .unwrap();
        assert!(entries[..n].iter().any(|e| e.kind == E820Kind::Ram as u32
            && e.addr == 0x1_0000_0000
            && e.size == u64::from(map.touud - 4096) << 20));
        assert!(
            entries[..n]
                .iter()
                .any(|e| e.kind == E820Kind::Reserved as u32
                    && e.addr == u64::from(usable) << 20
                    && e.size == 36 << 20)
        );
    }

    #[test]
    fn gm45_final_map_interleaves_unequal_channels_and_rejects_invalid_geometry() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: true,
        };
        let mut both = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        both.dimms[1].as_mut().unwrap().ranks = 2;
        // Coreboot: 1 GiB + 2 GiB stays interleaved, each channel from zero,
        // and an active ME takes 32 MiB rather than 64 when sizes differ.
        let map = map::compute(&both, false, 32, 0, true).unwrap();
        assert!(map.interleaved);
        assert_eq!(map.bounds[0], [(1024 >> 5) | ((1024 >> 5) << 16); 2]);
        assert_eq!(map.bounds[1][0], (1024 >> 5) | ((2048 >> 5) << 16));
        assert_eq!(map.tom, 3072 >> 7);
        assert_eq!(map.tolud, 2048 << 4);
        assert_eq!(map.remap_base, 4096 >> 6);
        // 3072 - 32 MiB ME, aligned down to 3008; 960 MiB reclaimed above 4G.
        assert_eq!(map.touud, 4096 + (3008 - 2048));
        both.dimms[1].as_mut().unwrap().ranks = 1;
        both.dimms[0].as_mut().unwrap().rank_capacity_mb = 33;
        assert!(map::compute(&both, false, 32, 0, false).is_err());
        both.dimms[0].as_mut().unwrap().rank_capacity_mb = 1024;
        both.dimms[0].as_mut().unwrap().page_size = 0;
        assert!(map::compute(&both, false, 32, 0, false).is_err());
    }

    #[test]
    fn gm45_training_addresses_follow_dummy_rank_boundaries() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: true,
        };
        let mut dimms = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        dimms.dimms[0].as_mut().unwrap().ranks = 2;
        let layout = RankLayout::build(&dimms).unwrap();
        assert_eq!(layout.channel_ranks(Channel::A), &[0, 128 << 20]);
        assert_eq!(layout.channel_ranks(Channel::B), &[256 << 20]);
        dimms.dimms[0].as_mut().unwrap().ranks = 3;
        assert!(RankLayout::build(&dimms).is_err());
        let empty = Ddr3Channels {
            dimms: [None, None],
            spd: [[0; 128]; 2],
        };
        assert!(RankLayout::build(&empty).is_err());
    }

    struct FakeBus {
        spd: [u8; 256],
        extra_slot: bool,
    }
    impl SmBus for FakeBus {
        fn read_byte(&mut self, addr: u8, cmd: u8) -> Result<u8, ServiceError> {
            if addr != 0x50 && !(addr == 0x51 && self.extra_slot) {
                // An empty slot NAKs its address, as on the ICH9 SMBus.
                return Err(ServiceError::NoDevice);
            }
            Ok(self.spd[cmd as usize])
        }
        fn write_byte(&mut self, _: u8, _: u8, _: u8) -> Result<(), ServiceError> {
            Ok(())
        }
    }

    /// A bus whose transactions time out: a stuck controller, not an empty slot.
    struct StuckBus;
    impl SmBus for StuckBus {
        fn read_byte(&mut self, _: u8, _: u8) -> Result<u8, ServiceError> {
            Err(ServiceError::Timeout)
        }
        fn write_byte(&mut self, _: u8, _: u8, _: u8) -> Result<(), ServiceError> {
            Ok(())
        }
    }

    #[test]
    fn gm45_spd_probe_reports_bus_errors_instead_of_empty_slots() {
        assert_eq!(
            probe_ddr3(&mut StuckBus, &[0x50, 0, 0x51, 0]).err(),
            Some(ServiceError::Timeout)
        );
    }

    fn spd() -> [u8; 256] {
        let mut spd = [0; 256];
        spd[2] = DDR3;
        spd[3] = 3;
        spd[4] = 2;
        spd[5] = (2 << 3) | 1;
        spd[7] = 1;
        spd[8] = 3;
        spd[10] = 1;
        spd[11] = 8;
        spd[12] = 12; // DDR3-667
        spd[14] = 0b0011_1100; // CL6..9
        spd[16] = 100;
        spd[17] = 120;
        spd[18] = 110;
        spd[20] = 110;
        spd[21] = 1;
        spd[22] = 0x18;
        spd[24] = 0xa0;
        spd[25] = 4;
        spd
    }

    #[test]
    fn gm45_spd_discovery_rejects_extra_slot_and_mixed_type() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: false,
        };
        assert!(probe_ddr3(&mut bus, &[0x50, 0x51, 0, 0]).is_ok());
        bus.extra_slot = true;
        assert!(probe_ddr3(&mut bus, &[0x50, 0x51, 0, 0]).is_err());
        bus.spd[2] = crate::generic::spd::ddr2::DDR2;
        assert!(probe_ddr3(&mut bus, &[0x50, 0, 0, 0]).is_err());
    }

    #[test]
    fn gm45_clock_cas_and_derived_cycles_follow_coreboot_tables() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: false,
        };
        let channels = probe_ddr3(&mut bus, &[0x50, 0, 0, 0]).unwrap();
        let t = select_ddr3_timing(&channels, FsbClock::Mhz800, 800).unwrap();
        assert_eq!(
            (t.clock, t.cas, t.trfc, t.trd, t.trrd, t.tfaw, t.twl),
            (MemClock::Mhz400, 6, 51, 8, 3, 15, 5)
        );
        assert_eq!((t.tras, t.trp, t.trcd, t.twr), (14, 6, 6, 6));
        bus.spd[14] = 0;
        let channels = probe_ddr3(&mut bus, &[0x50, 0, 0, 0]).unwrap();
        assert!(select_ddr3_timing(&channels, FsbClock::Mhz800, 800).is_err());
    }

    #[test]
    fn gm45_dual_channel_uses_slowest_spd_and_rejects_unsupported_straps() {
        let mut bus = FakeBus {
            spd: spd(),
            extra_slot: true,
        };
        let mut channels = probe_ddr3(&mut bus, &[0x50, 0, 0x51, 0]).unwrap();
        channels.dimms[1].as_mut().unwrap().trp_256ns += 640;
        channels.dimms[1].as_mut().unwrap().cas_latencies &= !(1 << 6);
        let t = select_ddr3_timing(&channels, FsbClock::Mhz800, 800).unwrap();
        assert_eq!((t.clock, t.cas, t.trp), (MemClock::Mhz400, 7, 7));
        assert!(select_ddr3_timing(&channels, FsbClock::Mhz800, 0).is_err());
        channels.dimms[0].as_mut().unwrap().page_size = 4096;
        assert!(select_ddr3_timing(&channels, FsbClock::Mhz800, 800).is_err());
    }
}
