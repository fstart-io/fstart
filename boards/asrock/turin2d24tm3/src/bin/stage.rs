// SPDX-License-Identifier: MIT OR Apache-2.0
//! ASRock Rack TURIN2D24TM3-2L+ stage: from PSP release of the BSP to the
//! payload, on Turin (Breithorn).

#![no_std]
#![no_main]

use fstart_board_asrock_turin2d24tm3::{self as board_crate, Board, management, wiring};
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
        // The ABL trains the early BMC link on bonus lane 134 before x86 runs.
        early_cores: &[fstart_driver_amd::dxio::brh::ports::BONUS_CORE],
        peer_ports: &wiring::S1_PORTS,
        io_sizes: &wiring::IO_SIZES,
        usb: wiring::USB,
        reset_on_sync_flood: true,
        sync_flood_to_apml: true,
        max_dimm_mib: 256 * 1024,
        einj: true,
    });
    if wiring::console_decode(&stage.hw().fch).is_err() {
        fstart_driver_amd::fch::post_native(0x17);
        fstart_arch::x86::boot::halt();
    }
    let stage = stage.console(&CONSOLE, board_crate::CONSOLE).init_fch();
    management::early(&stage.hw().fch);
    let fru = wiring::read_fru(stage.clock());
    let mut stage = stage
        .train_dxio(fstart_platform_amd::rs::Lanes {
            fixed: &wiring::PORTS,
            ubm: &[],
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
