//! DDR2 and DDR3 initialization and training.
//!
//! The controller comes out of a power cycle blank. A reset that keeps the
//! memory powered also keeps some of its state, on which calibration fails, so
//! [`run`] is only for a cold boot.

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
use controller::Controller;
use fstart_core::mmio::MmioWindow;
use fstart_core::services::{ServiceError, SmBus};
use map::MemoryMap;
use speed::Dram;
use tock_registers::interfaces::{ReadWriteable, Readable};
use topology::{Limits, Setup};

/// Bring up the memory. It is ready for use when this returns.
pub(super) fn run(
    mch: MmioWindow,
    hb: &HostBridge,
    smbus: &mut dyn SmBus,
    spd_addresses: &[u8; 4],
) -> Result<(), ServiceError> {
    let limits = Limits {
        fsb: FsbClock::from_strap(mch.reg(CLKCFG).read(ClkCfg::FSB))?,
        capid_ddr3: hb.capid_top.read(CapidTop::MAX_DDR3),
        igd: hb.deven.is_set(Deven::IGD),
    };
    let setup = Setup::probe(smbus, spd_addresses, &limits)?;
    let controller = Controller {
        mch,
        setup: &setup,
        revision: hb.revision_id.get(),
    };
    let speed = setup.point.speed();
    fstart_log::info!(
        "x4x: {}-{} CL{}, FSB {}, {} MiB",
        match speed.dram() {
            Dram::Ddr2 => "DDR2",
            Dram::Ddr3 => "DDR3",
        },
        speed.mt_per_s(),
        setup.point.cas(),
        limits.fsb.mt_per_s(),
        controller.total_mib()
    );

    // Both channels are out of self-refresh.
    mch.reg(PM_STATUS).modify(PmStatus::SELF_REFRESH.val(3));
    controller.select_clock()?;
    controller.program_crossing()?;
    controller.program_io_clock();
    controller.program_launch();
    controller.program_timings();
    controller.program_dll();
    controller.synchronize()?;
    let mut delays = controller.default_delays();
    controller.program_delays(&delays);
    controller.program_compensation();
    controller.program_termination();
    controller.wait_compensation()?;

    controller.map_for_training(hb);
    controller.enable_outputs();
    if speed.dram() == Dram::Ddr3 {
        controller.reset_ddr3();
    }
    controller.prepare_commands();
    fstart_arch::udelay(200);
    controller.initialize_memory();
    if speed.dram() == Dram::Ddr3 {
        controller.level_writes(&mut delays)?;
        controller.reset_ddr3_again();
    }
    controller.finish_commands()?;

    controller.calibrate_receive_enable()?;
    controller.train_writes(&mut delays)?;
    controller.train_reads(&mut delays)?;

    controller.map_ranks();
    let (graphics, gtt) = map::graphics_memory(hb)?;
    MemoryMap::new(controller.total_mib(), graphics, gtt)?.program(hb);
    controller.enable_enhancements(hb);
    controller.save_power();
    Ok(())
}

pub(super) use map::graphics_memory;
