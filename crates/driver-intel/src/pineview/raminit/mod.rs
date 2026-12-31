//! Pineview DDR2 raminit — ported from coreboot `raminit.c`.

// The DRAM training loops index several per-channel and per-rank arrays in
// lockstep, as coreboot's raminit does; the shared index keeps them comparable.
#![expect(
    clippy::needless_range_loop,
    reason = "index loops walk the per-channel and per-lane arrays in step"
)]

mod jedec;
mod mmap;
mod phy;
mod rcomplut;
mod spd;
mod timing;

use crate::generic::spd::{DimmInfo, MemClock};
use crate::pineview::regs::{MchBar, mchbar};
use crate::restart::Stop;
use fstart_core::services::ServiceError;
use fstart_pci::ecam;

pub const TOTAL_CHANNELS: usize = 1;
pub const TOTAL_DIMMS: usize = 2;
pub const RANKS_PER_CHANNEL: usize = 4;

/// Pineview platform variant (desktop D4xx/D5xx vs mobile N4xx/N5xx).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PlatformType {
    Desktop = 0,
    Mobile = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DimmType {
    Ubdimm,
    Sodimm,
}

/// Pineview FSB clocks; discriminants retain the hardware-table encoding.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FsbClock {
    #[default]
    Fsb667 = 0,
    Fsb800 = 1,
}

/// Selected memory timings (in clock cycles).
#[derive(Debug, Default, Clone, Copy)]
pub struct Timings {
    pub cas: u8,
    pub fsb_clock: FsbClock,
    pub mem_clock: MemClock,
    pub tras: u8,
    pub trp: u8,
    pub trcd: u8,
    pub twr: u8,
    pub trfc: u8,
    pub twtr: u8,
    pub trrd: u8,
    pub trtp: u8,
}

/// PLL parameters for DQS/DQ calibration.
#[derive(Debug, Clone)]
pub struct PllParam {
    pub kcoarse: [[u8; 72]; 2],
    pub pi: [[u8; 72]; 2],
    pub dben: [[u8; 72]; 2],
    pub dbsel: [[u8; 72]; 2],
    pub clkdelay: [[u8; 72]; 2],
}

impl Default for PllParam {
    fn default() -> Self {
        Self {
            kcoarse: [[0; 72]; 2],
            pi: [[0; 72]; 2],
            dben: [[0; 72]; 2],
            dbsel: [[0; 72]; 2],
            clkdelay: [[0; 72]; 2],
        }
    }
}

#[derive(Debug)]
pub struct SysInfo {
    pub boot_path: crate::BootPath,
    pub platform_type: PlatformType,
    pub dimm_type: Option<DimmType>,
    pub spd_map: [u8; 4],
    pub dimms: [Option<DimmInfo>; TOTAL_DIMMS * TOTAL_CHANNELS],
    pub dimm_config: [u8; TOTAL_CHANNELS],
    pub spd_type: u8,
    pub selected_timings: Timings,
    pub channel_capacity: [u32; TOTAL_CHANNELS],

    pub maxpi: u8,
    pub pioffset: u8,
    pub pi: [u8; 8],
    pub coarsectrl: u16,
    pub coarsedelay: u16,
    pub mediumphase: u16,
    pub readptrdelay: u16,
    pub nodll: bool,
    pub r#async: bool,
    pub dt0mode: bool,
    pub ggc: u16,
    pub vref_value: u8,
}

#[derive(zerocopy::FromBytes, zerocopy::IntoBytes, zerocopy::Immutable, zerocopy::KnownLayout)]
#[repr(C)]
struct TrainingWire {
    magic: [u8; 8],
    spd: [[u8; 128]; 2],
    timings: [u8; 11],
    platform_type: u8,
    spd_map: [u8; 4],
    pi: [u8; 8],
    coarsectrl: zerocopy::byteorder::U16<zerocopy::byteorder::LittleEndian>,
    coarsedelay: zerocopy::byteorder::U16<zerocopy::byteorder::LittleEndian>,
    mediumphase: zerocopy::byteorder::U16<zerocopy::byteorder::LittleEndian>,
    readptrdelay: zerocopy::byteorder::U16<zerocopy::byteorder::LittleEndian>,
    vref: u8,
    reserved: u8,
}
fn timing_bytes(t: Timings) -> [u8; 11] {
    [
        t.cas,
        t.fsb_clock as u8,
        t.mem_clock as u8,
        t.tras,
        t.trp,
        t.trcd,
        t.twr,
        t.trfc,
        t.twtr,
        t.trrd,
        t.trtp,
    ]
}

impl SysInfo {
    fn raw_spd(&self) -> [[u8; 128]; 2] {
        core::array::from_fn(|slot| {
            let mut bytes = [0; 128];
            if let Some(dimm) = &self.dimms[slot] {
                bytes.copy_from_slice(&dimm.spd_data[..128]);
            }
            bytes
        })
    }
    /// The SPD a training record was captured with, to skip rereading it.
    fn cached_spd(bytes: &[u8]) -> Option<[[u8; 128]; 2]> {
        use zerocopy::FromBytes;
        TrainingWire::ref_from_bytes(bytes)
            .ok()
            .filter(|wire| wire.magic == *b"PVIEW001")
            .map(|wire| wire.spd)
    }
    fn restore_training(&mut self, bytes: &[u8]) -> bool {
        use zerocopy::FromBytes;
        let Ok(wire) = TrainingWire::ref_from_bytes(bytes) else {
            return false;
        };
        if wire.magic != *b"PVIEW001"
            || wire.reserved != 0
            || wire.spd != self.raw_spd()
            || wire.timings != timing_bytes(self.selected_timings)
            || wire.platform_type != self.platform_type as u8
            || wire.spd_map != self.spd_map
            || wire.coarsectrl.get() > 15
            || wire.vref > 0x3f
            || wire
                .pi
                .iter()
                .any(|&pi| pi > self.maxpi || (u16::from(pi) << self.pioffset) > 0x3f)
        {
            return false;
        }
        self.pi = wire.pi;
        self.coarsectrl = wire.coarsectrl.get();
        self.coarsedelay = wire.coarsedelay.get();
        self.mediumphase = wire.mediumphase.get();
        self.readptrdelay = wire.readptrdelay.get();
        self.vref_value = wire.vref;
        true
    }
    fn capture_training(&self, output: &mut [u8]) -> Result<usize, ServiceError> {
        use zerocopy::IntoBytes;
        let wire = TrainingWire {
            magic: *b"PVIEW001",
            spd: self.raw_spd(),
            timings: timing_bytes(self.selected_timings),
            platform_type: self.platform_type as u8,
            spd_map: self.spd_map,
            pi: self.pi,
            coarsectrl: self.coarsectrl.into(),
            coarsedelay: self.coarsedelay.into(),
            mediumphase: self.mediumphase.into(),
            readptrdelay: self.readptrdelay.into(),
            vref: self.vref_value,
            reserved: 0,
        };
        let bytes = wire.as_bytes();
        output
            .get_mut(..bytes.len())
            .ok_or(ServiceError::InvalidParam)?
            .copy_from_slice(bytes);
        Ok(bytes.len())
    }
    pub fn new(boot_path: crate::BootPath, platform_type: PlatformType, spd_map: [u8; 4]) -> Self {
        Self {
            boot_path,
            platform_type,
            dimm_type: None,
            spd_map,
            dimms: [None, None],
            dimm_config: [0],
            spd_type: 0,
            selected_timings: Timings::default(),
            channel_capacity: [0],
            maxpi: 0,
            pioffset: 0,
            pi: [0; 8],
            coarsectrl: 0,
            coarsedelay: 0,
            mediumphase: 0,
            readptrdelay: 0,
            nodll: false,
            r#async: false,
            dt0mode: false,
            ggc: 0,
            vref_value: 0,
        }
    }

    pub fn dimm_populated(&self, idx: usize) -> bool {
        self.dimms[idx].as_ref().is_some_and(|d| d.card_type != 0)
    }

    pub fn is_sodimm(&self) -> bool {
        self.dimm_type == Some(DimmType::Sodimm)
    }

    /// SMBIOS inventory of every wired slot; Pineview addresses up to 4 GiB.
    fn memory_info(&self) -> fstart_core::memory_info::MemoryInfo {
        use fstart_core::memory_info::{MemoryDevice, MemoryInfo};
        let mts = match self.selected_timings.mem_clock {
            MemClock::Ddr667 => 667,
            MemClock::Ddr800 => 800,
        };
        let mut info = MemoryInfo::new(4096);
        for (slot, dimm) in self.dimms.iter().enumerate() {
            if self.spd_map[slot] == 0 {
                continue;
            }
            let slot = slot as u8;
            info.push(dimm.as_ref().map_or(MemoryDevice::empty(0, slot), |dimm| {
                crate::generic::spd::ddr2::memory_device(dimm, 0, slot, mts)
            }));
        }
        info
    }
}

pub struct Initialized {
    pub total_bytes: u64,
    /// Length of the training record written to `capture`, if any.
    pub captured: Option<usize>,
    pub memory_info: fstart_core::memory_info::MemoryInfo,
}

/// Initialize DDR2 SDRAM, coreboot's `sdram_initialize()`: read the SPDs,
/// then train, or replay `cached` training the SPDs still match, and capture
/// the training into `capture` (unless it is empty).
///
pub(super) fn sdram_initialize<B: fstart_core::services::SmBus + ?Sized>(
    mch: &MchBar,
    smbus: &mut B,
    boot_path: crate::BootPath,
    platform_type: PlatformType,
    spd_addresses: &[u8; 4],
    cached: Option<&[u8]>,
    capture: &mut [u8],
) -> Result<Initialized, Stop> {
    fstart_log::info!("raminit: starting DDR2 initialization");

    let mut si = SysInfo::new(boot_path, platform_type, *spd_addresses);

    fstart_timestamp::add(fstart_timestamp::id::RAMINIT_SPD);
    let cached_spd = cached.and_then(SysInfo::cached_spd);
    spd::read_spds(&mut si, smbus, cached_spd.as_ref())?;

    timing::detect_ram_speed(&mut si, mch)?;

    timing::detect_smallest_params(&mut si)?;
    let replay = cached.is_some_and(|bytes| si.restore_training(bytes));
    if boot_path == crate::BootPath::S3Resume && !replay {
        fstart_log::error!("pineview: S3 requires matching SPD/timings and training cache");
        return Err(ServiceError::HardwareError.into());
    }
    fstart_log::info!(
        "pineview: training cache {}",
        if replay { "hit" } else { "miss" }
    );

    fstart_timestamp::add(fstart_timestamp::id::RAMINIT_PHY);

    mch.setbits32(mchbar::CPCTL, 1 << 15);
    timing::clk_crossing(&si, mch);

    timing::check_reset(&si)?;

    timing::clkmode(&si, mch);

    timing::sdram_timings(&si, mch);

    if si.boot_path != crate::BootPath::WarmReset {
        phy::dll_timing(&mut si, mch);
    }

    if si.boot_path != crate::BootPath::WarmReset {
        phy::rcomp(&si, mch)?;
    }

    phy::odt(&si, mch);

    if si.boot_path != crate::BootPath::WarmReset {
        let mut timeout = 1_000_000u32;
        while (mch.read8(mchbar::COMPCTRL1) & 1) != 0 {
            timeout -= 1;
            if timeout == 0 {
                fstart_log::error!("raminit: RCOMP timeout");
                return Err(ServiceError::Timeout.into());
            }
            core::hint::spin_loop();
        }
    }

    mmap::sdram_mmap(&si, mch);

    let iobuf = mch.read8(mchbar::C0IOBUFACTCTL);
    mch.write8(mchbar::C0IOBUFACTCTL, (iobuf & !0x3F) | 0x08);
    mch.setbits32(mchbar::C0RSTCTL, 1 << 0);

    // 15. RCOMP update (skip on reset path, matching coreboot: the update
    // refines the measurement step 10 skipped there).
    if si.boot_path != crate::BootPath::WarmReset {
        phy::rcomp_update(&si, mch);
    }

    mch.setbits32(mchbar::HIT4, 1 << 1);

    fstart_timestamp::add(fstart_timestamp::id::RAMINIT_JEDEC);
    if si.boot_path != crate::BootPath::S3Resume {
        mch.setbits32(mchbar::C0CKECTRL, 1 << 27);
        jedec::jedec_init(&si, mch);
    }

    jedec::sdram_misc(&si, mch);

    jedec::sdram_zqcl(&si, mch);

    if si.boot_path != crate::BootPath::S3Resume {
        mch.setbits32(mchbar::C0REFRCTRL2, 3 << 30);
    }

    mmap::sdram_dradrb(&mut si, mch);

    fstart_timestamp::add(fstart_timestamp::id::RAMINIT_TRAINING);
    phy::sdram_rcven(&mut si, mch, replay)?;

    // Desktop UDIMMs use the vendor-derived Vref margining path. Pineview
    // coreboot has no equivalent pass; keep this separate from its SO-DIMM
    // fixed-Vref flow until the vendor provenance is documented.
    if !si.is_sodimm() {
        if !replay {
            phy::sdram_vref_margining(&mut si, mch)?;
        }
        phy::update_vref_value(si.vref_value, mch);
    }

    fstart_timestamp::add(fstart_timestamp::id::RAMINIT_FINALIZE);
    phy::sdram_new_trd(&si, mch);

    mmap::sdram_mmap_regs(&si, mch);

    phy::sdram_enhanced_mode(&si, mch);

    phy::sdram_power_settings(&si, mch);

    phy::sdram_program_ddr(mch);

    phy::sdram_program_dqdqs(&si, mch);

    phy::sdram_periodic_rcomp(&si, mch);

    mch.setbits32(mchbar::C0REFRCTRL2, 1 << 30);

    ecam::EcamDevice::new(0, 0x1f, 0).and8(0xA2, !(1 << 7));
    ecam::EcamDevice::new(0, 0, 0).or8(0xF4, 1);

    let total_mb = si.channel_capacity.iter().sum::<u32>();
    let total_bytes = (total_mb as u64) * 1024 * 1024;

    fstart_log::info!(
        "raminit: DDR2 initialization complete, {} MiB detected",
        total_mb
    );
    let captured = if boot_path != crate::BootPath::S3Resume && !capture.is_empty() {
        Some(si.capture_training(capture)?)
    } else {
        None
    };
    Ok(Initialized {
        total_bytes,
        captured,
        memory_info: si.memory_info(),
    })
}
