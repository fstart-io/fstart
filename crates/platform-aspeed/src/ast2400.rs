//! AST2400 and AST1250 stages: the bootblock, which the ARM926EJ-S
//! executes from SPI flash in place from the reset vector, and the main
//! stage it loads into DRAM.
//!
//! The bootblock initialises and calibrates DDR2/DDR3 DRAM, or takes over
//! DRAM that is already up (SCU40\[6\]), as QEMU and a warm reboot leave
//! it.

use crate::facts::AspeedSoc;
use crate::layout::AST2400 as LAYOUT;
use crate::stage::{self, SCU_UNLOCK_KEY, Soc};
use aspeed_hal::ast2400::fmc;
use aspeed_hal::ast2400::sdmc::{self, Dram, Event, TrainError};
pub use aspeed_hal::ast2400::sdmc::{DEFAULT_IO_DRIVE, DramConfig, Speed};
use aspeed_pac as pac;
use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
use fstart_log::{Hex, StaticConsole};
use fstart_timestamp::id;

const SOC: Soc = Soc {
    name: "ast2400",
    layout: &LAYOUT,
};

/// Stop what fires without us, protect the flash, bring up the console,
/// stop the AST2400's coprocessor, switch CE0 to the fastest calibrated
/// read up to `flash_max_hz`, initialise and calibrate DRAM with the
/// board's `dram` choices (its `graphics` follows `soc`), test it if
/// `memtest` and it was just calibrated, then load the main stage into
/// DRAM and enter it. `soc` is the board's AST2400 or AST1250, which the
/// SoC cannot tell itself. With `timestamps`, the stages time their
/// milestones and report them at the payload jump.
///
/// The strap may arm WDT2 to switch to the alternate boot flash, so it is
/// stopped first. CE0 is made read-only before any access could turn into
/// a flash page program.
pub fn bootblock(
    slot: &'static StaticConsole<Ns16550>,
    console: Ns16550Config,
    soc: AspeedSoc,
    flash_max_hz: u32,
    dram: DramConfig,
    memtest: bool,
    timestamps: bool,
) -> ! {
    fstart_stage::anchor::initial_stage();
    if timestamps {
        stage::start_timestamps(&SOC);
    }
    pac::WDT2.CTRL().modify(|w| w.set_WDT_EN(false));
    pac::FMC
        .CE_TYPE()
        .modify(|w| w.set_CE0_DEFAULT_WRITE(false));
    pac::SCU.PROTECT().write(|w| w.set_KEY(SCU_UNLOCK_KEY));

    stage::start_console(slot, console);
    fstart_timestamp::add(id::CONSOLE_READY);
    fstart_log::info!(
        "ast2400 bootblock: entered from SPI ({})",
        match soc {
            AspeedSoc::Ast2400 => "AST2400",
            AspeedSoc::Ast1250 => "AST1250",
            _ => stage::fail(&SOC, "the board's SoC is not of the AST2400 generation"),
        }
    );
    if soc == AspeedSoc::Ast2400 {
        stop_coprocessor();
    }

    let strap = pac::SCU.HWSTRAP().read();
    fstart_log::info!(
        "SCU7C silicon {}",
        Hex(pac::SCU.SILICON_REV().read().0.into())
    );
    fstart_log::info!(
        "SCU70 strap {} ({})",
        Hex(strap.0.into()),
        if strap.DRAM_CONFIG() & 1 != 0 {
            "DDR2"
        } else {
            "DDR3"
        }
    );
    fstart_log::info!(
        "SCU40 handshake {}",
        Hex(pac::SCU.VGA_HANDSHAKE0().read().0.into())
    );

    fstart_timestamp::add(id::EARLY_INIT);
    let (area, len) = stage::flash_calibration_area();
    stage::log_flash_read(fmc::fast_read(flash_max_hz, area, len));

    fstart_timestamp::add(id::INITRAM_START);
    let dram = DramConfig {
        graphics: soc.has_host_graphics(),
        ..dram
    };
    let dram = sdmc::init(&dram, log_event).unwrap_or_else(|e| {
        match e {
            sdmc::Error::EccRange => {
                fstart_log::error!("dram: the ECC range does not fit or is not whole MiB")
            }
            sdmc::Error::Training(e) => {
                fstart_log::error!("dram: calibration failed, last:");
                log_train_error(e);
            }
        }
        fstart_arch::halt()
    });
    log_dram(&dram);
    fstart_timestamp::add(id::INITRAM_END);
    if memtest && dram.training.is_some() {
        fstart_timestamp::add(id::RAMINIT_MEMORY_TEST);
        stage::memtest(&SOC, dram.usable_bytes);
    }
    stage::enter_main_stage(&SOC, u64::from(dram.usable_bytes))
}

/// The DRAM main stage: take over the bootblock's locator and DRAM size,
/// mount and verify the FFS, then boot the build's payload. The board's
/// main stage `main` calls this with the handoff address and the same
/// `timestamps` choice as its bootblock.
pub fn main_stage(
    slot: &'static StaticConsole<Ns16550>,
    console: Ns16550Config,
    handoff_addr: usize,
    timestamps: bool,
) -> ! {
    stage::main_stage(&SOC, slot, console, handoff_addr, timestamps)
}

/// One calibration step's result, as it finishes.
fn log_event(event: Event) {
    match event {
        Event::Dll1 { window, sadj, duty } => {
            fstart_log::info!(
                "dram: DLL1 window {}..{}, SADJ {} {}",
                window.min,
                window.max,
                sadj.0,
                sadj.1
            );
            if let Some((setting, count)) = duty {
                fstart_log::info!(
                    "dram: CK duty setting {} (count {})",
                    Hex(setting.into()),
                    Hex(count.into())
                );
            }
        }
        Event::InputDelay(Some(d)) => fstart_log::info!(
            "dram: DQ input delay {}, {} edge, DLL2 margin {} side {}",
            d.delay,
            if d.negative { "negative" } else { "positive" },
            d.margin,
            d.side
        ),
        Event::InputDelay(None) => fstart_log::warn!("dram: no DQ input delay passed"),
        Event::FineTune { gold, dql, dqh } => fstart_log::info!(
            "dram: DQ fine tune at DLL2 {}: {} {}",
            gold,
            Hex(dql.into()),
            Hex(dqh.into())
        ),
        Event::Dll2 { dql, dqh } => fstart_log::info!(
            "dram: DLL2 low byte {}..{}, high byte {}..{}",
            dql.min,
            dql.max,
            dqh.min,
            dqh.max
        ),
        Event::Mask {
            normal,
            delayed,
            half_t,
        } => fstart_log::info!(
            "dram: DQS mask {}..{}, delayed {}..{}: {}",
            normal.min,
            normal.max,
            delayed.min,
            delayed.max,
            if half_t { "delayed" } else { "normal" }
        ),
        Event::Retry(e) => {
            fstart_log::warn!("dram: retrying after:");
            log_train_error(e);
        }
    }
}

fn log_train_error(e: TrainError) {
    match e {
        TrainError::Dll1Window => fstart_log::warn!("dram:   no MCLK2X phase window"),
        TrainError::Duty => fstart_log::warn!("dram:   the CK duty counter never counted"),
        TrainError::DqBits { valid } => fstart_log::warn!(
            "dram:   DQ bits without a DLL2 window, passing {}",
            Hex(valid.into())
        ),
        TrainError::Dll2Window { dql, dqh } => fstart_log::warn!(
            "dram:   DLL2 window too narrow: low byte {}..{}, high byte {}..{}",
            dql.min,
            dql.max,
            dqh.min,
            dqh.max
        ),
    }
}

fn log_dram(dram: &Dram) {
    match &dram.training {
        Some(t) => fstart_log::info!(
            "dram: {} calibrated in {} ms after {} retries",
            if dram.ddr2 { "DDR2" } else { "DDR3" },
            t.elapsed_us / 1000,
            t.retries
        ),
        None => fstart_log::info!("dram: already initialised (SCU40), calibration skipped"),
    }
    fstart_log::info!(
        "dram: {} MiB, VGA {} MiB, usable {} MiB at {}",
        dram.capacity_bytes >> 20,
        dram.vga_bytes >> 20,
        dram.usable_bytes >> 20,
        Hex(LAYOUT.dram_base)
    );
}

/// Hold the ColdFire coprocessor in reset. It is off after power-on, but
/// a reset of the ARM alone (a watchdog in ARM-only mode) leaves it
/// running, possibly from DRAM the stages overwrite. Loading its firmware
/// is the payload's job.
fn stop_coprocessor() {
    let ctrl = pac::COPROC.CTRL();
    if ctrl.read().EN() {
        fstart_log::info!("coprocessor: running, stopped");
    }
    ctrl.write(|w| w.set_RESET(true));
}
