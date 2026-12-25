// SPDX-License-Identifier: MIT OR Apache-2.0
//! The S4056's upper-half stage: from the PSP's release of the BSP to the
//! payload, on Turin.

#![no_std]
#![no_main]

use fstart_board_msi_s4056::{self as s4056, Board, management, wiring};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_amd::{flow::Cpu, turin};

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_amd::entry!(main);

fn main() -> ! {
    let id = match fstart_platform_amd::flow::start::<Board>() {
        Cpu::Turin(id) => id,
        cpu => cpu.unsupported(),
    };
    let stage = id.enter(turin::Config {
        perst: &wiring::PERST,
        // The ABL trains the BMC on bonus lanes 134/135 before x86 runs.
        early_cores: &[fstart_driver_amd::dxio::brh::ports::BONUS_CORE],
        peer_ports: &[],
        io_sizes: &[],
        usb: wiring::USB,
        reset_on_sync_flood: true,
        sync_flood_to_apml: true,
        max_dimm_mib: 256 * 1024,
        // The PSP's EINJ, as on the Onyx and the S8040.
        einj: true,
    });
    wiring::console_decode(&stage.hw().fch);
    let stage = stage.console(&CONSOLE, s4056::CONSOLE).init_fch();
    management::early(&stage.hw().fch, true);
    // Before SMM: its RAS reports share the KCS channel.
    let fru = wiring::read_fru(stage.clock());
    let (ports, connectors) =
        wiring::lane_plan(true, stage.clock(), fru.as_ref()).unwrap_or_else(|why| stage.fail(why));
    let mut stage = stage
        .train_dxio(fstart_platform_amd::rs::Lanes {
            fixed: &ports,
            ubm: &connectors,
        })
        .init_chipset(())
        .start_cpus()
        .scan_bus();
    if let Some(framebuffer) = wiring::framebuffer(stage.pci(), &stage.clock()) {
        stage.set_framebuffer(framebuffer);
    }
    stage
        .ready_to_boot()
        .emit_tables(&wiring::smbios_identity(fru.as_ref()))
        .boot()
}
