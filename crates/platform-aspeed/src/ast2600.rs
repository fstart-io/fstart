//! AST2600 stages: the bootblock, which the first Cortex-A7 executes from
//! SPI flash in place from the reset vector, and the main stage it loads into
//! DRAM.

use crate::layout::{AST2600 as LAYOUT, FIRMWARE_WINDOW_SIZE, FLASH_BASE};
use crate::stage::{self, Soc};
use aspeed_hal::ast2600::sdmc::{self, Dram, TrainError};
use aspeed_hal::ast2600::{fmc, mac, reset};
pub use aspeed_hal::ast2600::{
    mac::{Delay, Mac, MacConfig},
    sdmc::DramConfig,
};
use aspeed_pac as pac;
use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
use fstart_log::{Hex, StaticConsole};
use fstart_timestamp::id;

const SOC: Soc = Soc {
    name: "ast2600",
    layout: &LAYOUT,
};

// Both cores start at the reset vector. The second one unlocks the SCU, puts
// `1: wfi; b 1b` into its scratch registers and waits there, not in the flash,
// which the payload may write. All other registers are free at this point.
#[cfg(target_arch = "arm")]
core::arch::global_asm!(
    r#"
    .section .text.pre_stack,"ax",%progbits
    .global fstart_pre_stack_entry
    .type fstart_pre_stack_entry, %function
    .arm
fstart_pre_stack_entry:
    mrc p15, 0, r0, c0, c0, 5
    ands r0, r0, #0x3
    bxeq lr
    cpsid if
    ldr r0, =0x1E6E2000
    ldr r1, =0x1688A8A8
    str r1, [r0]
    ldr r1, 1f
    str r1, [r0, #0x180]!
    ldr r1, 2f
    str r1, [r0, #4]
    dsb
    isb
    bx r0
1:  wfi
2:  b 1b
    .ltorg
    "#
);

/// Stop the boot watchdogs, protect the flash, bring up the console, stop
/// the coprocessor, switch CE0 to the fastest calibrated read up to
/// `flash_max_hz`, set up the MAC clocks and pins for `macs`, train DRAM,
/// test it if `memtest` and it was just trained, then load the main stage
/// into DRAM and enter it. With `timestamps`, the stages time their
/// milestones and report them at the payload jump. Boards pass their flash,
/// MAC and DRAM choices; their bootblock `main` calls this.
pub fn bootblock(
    slot: &'static StaticConsole<Ns16550>,
    console: Ns16550Config,
    flash_max_hz: u32,
    macs: &MacConfig,
    dram: &DramConfig,
    memtest: bool,
    timestamps: bool,
) -> ! {
    // The section that starts with the SRAM, and the code of this stage.
    stage::enable_dcache(&[
        (LAYOUT.sram_base, 1 << 20),
        (FLASH_BASE, FIRMWARE_WINDOW_SIZE),
    ]);
    fstart_stage::anchor::initial_stage();
    if timestamps {
        stage::start_timestamps(&SOC);
    }
    reset::early_init();
    pac::FMC
        .CE_TYPE()
        .modify(|w| w.set_CE0_DEFAULT_WRITE(false));

    stage::start_console(slot, console);
    fstart_timestamp::add(id::CONSOLE_READY);
    fstart_log::info!("ast2600 bootblock: entered from SPI");
    stop_coprocessor();

    let scu = pac::SCU;
    let (strap1, strap2) = (scu.HWSTRAP1().read(), scu.HWSTRAP2().read());
    fstart_log::info!("SCU silicon {}", Hex(scu.SILICON_REV().read().0.into()));
    fstart_log::info!(
        "SCU straps {} {}",
        Hex(strap1.0.into()),
        Hex(strap2.0.into())
    );
    fstart_log::info!(
        "SCU handshake {}",
        Hex(scu.VGA_HANDSHAKE0().read().0.into())
    );

    fstart_timestamp::add(id::EARLY_INIT);
    let (area, len) = stage::flash_calibration_area();
    stage::log_flash_read(fmc::fast_read(flash_max_hz, area, len));
    mac::init(macs);
    let rgmii = [
        strap1.MAC1_RGMII(),
        strap1.MAC2_RGMII(),
        strap2.MAC3_RGMII(),
        strap2.MAC4_RGMII(),
    ];
    for (n, (rgmii, _)) in (1u8..)
        .zip(rgmii.into_iter().zip(&macs.macs))
        .filter(|m| m.1.1.is_some())
    {
        fstart_log::info!("mac: MAC{} {}", n, if rgmii { "RGMII" } else { "RMII" });
    }

    fstart_timestamp::add(id::INITRAM_START);
    let dram = match sdmc::init(dram, log_retry) {
        Ok(dram) => dram,
        Err(sdmc::Error::Pll) => stage::fail(&SOC, "the memory PLL does not lock"),
    };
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

/// Hold the Cortex-M3 in reset. It is off after power-on, but a reset that
/// leaves it out finds it running from DRAM, which DRAM init retrains and the
/// stages overwrite. Loading its firmware is the payload's job.
fn stop_coprocessor() {
    let ctrl = pac::SCU.CM3_CTRL();
    if ctrl.read().EN() {
        fstart_log::info!("coprocessor: running, stopped");
    }
    ctrl.write(|w| w.set_RESET(true));
}

fn log_retry(e: TrainError) {
    match e {
        TrainError::PhyInit => fstart_log::warn!("dram: PHY init failed, retrying"),
        TrainError::Margin { gate, read, write } => fstart_log::warn!(
            "dram: margin gate {} read {} write {}, retrying",
            Hex(gate.into()),
            Hex(read.into()),
            Hex(write.into())
        ),
        TrainError::Test => fstart_log::warn!("dram: engine test failed, retrying"),
    }
}

fn log_dram(dram: &Dram) {
    match &dram.training {
        Some(t) => {
            fstart_log::info!(
                "dram: trained in {} ms after {} retries",
                t.elapsed_us / 1000,
                t.retries
            );
            fstart_log::info!(
                "dram: gate window {} read eye {} write eye {}",
                Hex(t.gate.into()),
                Hex(t.read_eye.into()),
                Hex(t.write_eye.into())
            );
        }
        None => fstart_log::info!("dram: already initialised, training skipped"),
    }
    fstart_log::info!(
        "dram: {} MiB, VGA {} MiB, usable {} MiB at {}",
        dram.capacity.bytes() >> 20,
        dram.vga_bytes >> 20,
        dram.usable_bytes >> 20,
        Hex(LAYOUT.dram_base)
    );
}
