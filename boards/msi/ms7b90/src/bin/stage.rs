// SPDX-License-Identifier: MIT OR Apache-2.0
//! The MS-7B90 stage: the PSP trained DRAM, copied this image and released
//! the BSP here; it runs to the payload. Matisse and Vermeer share the flow.

#![no_std]
#![no_main]

use fstart_board_msi_ms7b90::{self as ms7b90, Board, gpio, links, options, superio, voltage};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_amd::flow::{Cpu, Early};
use fstart_platform_amd::{am4::Am4, iod::Variant};

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_amd::entry!(main);

fn main() -> ! {
    match fstart_platform_amd::flow::start::<Board>() {
        Cpu::Matisse(id) => flow(id.enter(ms7b90::matisse())),
        Cpu::Vermeer(id) => flow(id.enter(ms7b90::vermeer())),
        cpu => cpu.unsupported(),
    }
}

fn flow<V: Variant>(stage: Early<Am4<V>>) -> ! {
    if superio::early(&stage.hw().fch).is_err() {
        stage.fail("Super I/O");
    }
    let mut stage = stage.console(&CONSOLE, ms7b90::CONSOLE);
    let options = stage.resolve_set(&options::OPTIONS, |_| Ok(()));
    // Without the sensors the fans stay at a fixed duty: a curve on a wrong
    // temperature could run them too slowly.
    let sensors = superio::monitor(&stage.clock(), options.power_on_after_fail)
        .inspect_err(|_| fstart_log::error!("ms7b90: hardware monitor"))
        .ok();
    gpio::early(&stage.hw().fch);
    let stage = stage.init_fch();
    voltage::set_defaults(&stage.hw().fch);
    let stage = stage
        .train_dxio(&links::engines(options.slot))
        .init_chipset(());
    gpio::chipset(&stage.hw().fch);
    let stage = stage.start_cpus().scan_bus().ready_to_boot();
    gpio::report_over_current(&stage.hw().fch);
    if superio::late().is_err() {
        fstart_log::error!("ms7b90: late Super I/O pins");
    }
    if let Some(sensors) = sensors
        && superio::fans(sensors).is_err()
    {
        fstart_log::error!("ms7b90: fan curves");
    }
    gpio::late(&stage.hw().fch);
    stage.emit_tables(&ms7b90::SMBIOS).boot()
}
