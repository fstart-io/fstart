//! The S8047 stage: from the PSP's release of the BSP to the payload, on
//! Siena.

#![no_std]
#![no_main]

use fstart_board_tyan_s8047::{self as s8047, Board, bmc};
use fstart_core::task;
use fstart_driver_amd::fch::{FchHw, gpio, lpc};
use fstart_driver_aspeed::gfx;
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_amd::flow::Cpu;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_amd::entry!(main);

fn main() -> ! {
    let id = match fstart_platform_amd::flow::start::<Board>() {
        Cpu::Siena(id) => id,
        cpu => cpu.unsupported(),
    };
    let stage = id.enter(s8047::config());
    bmc::early_init(&stage.hw().fch);
    // Before `console`, which starts measured boot.
    gpio::configure(stage.hw().fch.acpi(), &s8047::gpio::TPM);
    lpc::enable_spi_tpm(&stage.hw().fch);
    let mut stage = stage.console(&CONSOLE, bmc::CONSOLE);
    let pcie = stage.resolve_set(&s8047::options::PCIE, s8047::check_options);
    let power = stage.resolve_set(&s8047::options::POWER, |_| Ok(()));
    s8047::configure_pcie(stage.config_mut(), &pcie);
    fstart_driver_amd::fch::tasks::env::restore_ac_power(&stage.hw().fch, power);
    let ports = s8047::mpio_ports(&pcie);
    let stage = stage.init_fch();
    gpio::configure(stage.hw().fch.acpi(), &s8047::gpio::AFTER_TABLE);
    // Overlap the BMC FRU scan on KCS2 with MPIO link
    // training; both finish before `start_cpus()` installs SMM so SMM RAS
    // SEL reports cannot interleave with boot-time FRU queries on KCS2.
    let clock = stage.clock();
    let (stage, fru) = task::block_on(task::join(
        stage.train_dxio_async(fstart_platform_amd::rs::Lanes::fixed(&ports)),
        bmc::read_fru(clock),
    ));
    let stage = stage.init_chipset(());
    match &fru {
        Some(fru) => fstart_log::info!(
            "s8047: BMC FRU board {} product {}, UUID {}",
            fru.board_serial.as_str(),
            fru.product_serial.as_str(),
            if fru.system_uuid.is_some() {
                "yes"
            } else {
                "no"
            }
        ),
        None => fstart_log::warn!("s8047: BMC FRU unavailable; using static SMBIOS identity"),
    }
    let mut stage = stage.start_cpus().scan_bus();
    if pcie.vga {
        if let Some(address) = stage.configured_display() {
            // SAFETY: BSP only, after allocation of the onboard display's
            // 32-bit BARs in the identity map. The BMC retains its DRAM.
            match unsafe { gfx::initialize(stage.pci(), address, &stage.clock()) } {
                Ok(framebuffer) => stage.set_framebuffer(framebuffer),
                Err(error) => {
                    fstart_log::warn!(
                        "s8047: native VGA unavailable ({}); keeping serial",
                        error.name()
                    );
                }
            }
        } else {
            fstart_log::warn!("s8047: onboard VGA was not enumerated; keeping serial");
        }
    }
    let stage = stage
        .ready_to_boot()
        .emit_tables(&s8047::smbios_identity(fru.as_ref()));
    gpio::configure(stage.hw().fch.acpi(), &s8047::gpio::POST_COMPLETE);
    stage.boot()
}
