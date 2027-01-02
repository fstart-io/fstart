//! DDR2 and DDR3 initialization and training.
//!
//! The controller comes out of a power cycle blank. A reset that keeps the
//! memory powered also keeps some of its state, on which calibration fails, so
//! only a cold boot can train. All others replay what a cold boot found.

mod controller;
mod dll;
mod jedec;
mod leveling;
mod map;
mod power;
mod receive;
mod speed;
mod topology;
mod training;

use super::regs::{CLKCFG, CapidTop, ClkCfg, Deven, FsbClock, HostBridge, PM_STATUS, PmStatus};
use crate::BootPath;
use controller::Controller;
use dll::ChannelDelays;
use fstart_core::memory_info::MemoryInfo;
use fstart_core::mmio::MmioWindow;
use fstart_core::services::ServiceError;
use map::MemoryMap;
use speed::Dram;
use tock_registers::interfaces::{ReadWriteable, Readable};
use topology::{Limits, Setup};
use zerocopy::{Immutable, IntoBytes, TryFromBytes};

pub(super) use topology::Modules;

/// What training found, for later boots with the same modules.
#[derive(TryFromBytes, IntoBytes, Immutable)]
#[repr(C)]
pub(super) struct Training {
    modules: [u8; 32],
    delays: [ChannelDelays; 2],
}

impl Training {
    /// The training in `bytes`, if it is of these modules and within register bounds.
    pub(super) fn of(modules: &Modules, bytes: &[u8]) -> Option<Self> {
        Self::try_read_from_bytes(bytes).ok().filter(|training| {
            training.modules == modules.digest()
                && training.delays.iter().all(ChannelDelays::is_valid)
        })
    }
}

/// How to bring up the memory.
pub(super) enum Start<'a> {
    /// Train, after a power cycle.
    Train,
    /// Program what an earlier boot found.
    Replay(&'a Training, BootPath),
}

impl Start<'_> {
    /// Clocks and driver strengths are still set up.
    const fn keeps_clocks(&self) -> bool {
        matches!(self, Self::Replay(_, BootPath::WarmReset))
    }

    /// The modules are initialized, and their content matters.
    const fn keeps_memory(&self) -> bool {
        matches!(self, Self::Replay(_, BootPath::S3Resume))
    }

    const fn is_cold(&self) -> bool {
        matches!(self, Self::Train | Self::Replay(_, BootPath::Normal))
    }
}

/// Bring up the memory. It is ready for use when this returns.
pub(super) fn run(
    mch: MmioWindow,
    hb: &HostBridge,
    modules: &Modules,
    spd_addresses: &[u8; 4],
    start: Start<'_>,
) -> Result<(Training, MemoryInfo), ServiceError> {
    let limits = Limits {
        fsb: FsbClock::from_strap(mch.reg(CLKCFG).read(ClkCfg::FSB))?,
        capid_ddr3: hb.capid_top.read(CapidTop::MAX_DDR3),
        igd: hb.deven.is_set(Deven::IGD),
    };
    let setup = Setup::select(modules, &limits)?;
    let controller = Controller {
        mch,
        setup: &setup,
        revision: hb.revision_id.get(),
    };
    let speed = setup.point.speed();
    let ddr3 = speed.dram() == Dram::Ddr3;
    fstart_log::info!(
        "x4x: {}-{} CL{}, FSB {}, {} MiB, {}",
        if ddr3 { "DDR3" } else { "DDR2" },
        speed.mt_per_s(),
        setup.point.cas(),
        limits.fsb.mt_per_s(),
        controller.total_mib(),
        match start {
            Start::Train => "training",
            Start::Replay(..) => "trained before",
        }
    );

    if !start.keeps_clocks() {
        // Both channels are out of self-refresh.
        mch.reg(PM_STATUS).modify(PmStatus::SELF_REFRESH.val(3));
        controller.select_clock()?;
    }
    controller.program_crossing()?;
    if !start.keeps_clocks() {
        controller.program_io_clock();
    }
    controller.program_launch();
    controller.program_timings();
    controller.program_dll();
    controller.synchronize()?;
    let mut delays = match &start {
        Start::Train => controller.default_delays(),
        Start::Replay(training, _) => training.delays,
    };
    controller.program_delays(&delays);
    if !start.keeps_clocks() {
        controller.program_compensation();
    }
    controller.program_termination();
    if !start.keeps_clocks() {
        controller.wait_compensation()?;
    }

    controller.map_for_training(hb);
    controller.enable_outputs();
    if ddr3 && !start.keeps_memory() {
        controller.reset_ddr3();
    }
    controller.prepare_commands();
    fstart_arch::udelay(200);
    if !start.keeps_memory() {
        controller.initialize_memory();
    }
    if ddr3 {
        if matches!(start, Start::Train) {
            controller.level_writes(&mut delays)?;
        }
        if start.is_cold() {
            controller.reset_ddr3_again();
        }
    }
    controller.finish_commands()?;
    if start.is_cold() {
        controller.open_banks();
    }

    if matches!(start, Start::Train) {
        controller.calibrate_receive_enable(&mut delays)?;
    }
    controller.program_receive_enable(&delays);
    if matches!(start, Start::Train) {
        controller.train_writes(&mut delays)?;
        controller.train_reads(&mut delays)?;
    }

    controller.map_ranks();
    let (graphics, gtt) = map::graphics_memory(hb)?;
    MemoryMap::new(controller.total_mib(), graphics, gtt)?.program(hb);
    controller.enable_enhancements(hb);
    controller.save_power();
    let training = Training {
        modules: modules.digest(),
        delays,
    };
    Ok((training, modules.memory_info(spd_addresses, speed)))
}

pub(super) use map::graphics_memory;
