// SPDX-License-Identifier: MIT OR Apache-2.0
//! MJ11 stage: the PSP trained DRAM, copied this image and released the
//! BSP here; it runs to the payload.

#![no_std]
#![no_main]

use fstart_board_gigabyte_mj11::{self as mj11, Board, bmc};
use fstart_core::task;
use fstart_driver_aspeed::gfx;
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_amd::flow::Cpu;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

fstart_platform_amd::entry!(main);

fn main() -> ! {
    let stage = match fstart_platform_amd::flow::start::<Board>() {
        Cpu::Zeppelin(id) => id.enter(mj11::CONFIG),
        cpu => cpu.unsupported(),
    };
    bmc::early_init(&stage.hw().fch);
    let stage = stage.console(&CONSOLE, bmc::CONSOLE).init_fch();
    fstart_timestamp::add(fstart_timestamp::id::BOARD_EARLY_BUS);
    let riser = mj11::program_i2c_devices(&stage.hw().gpio(), stage.clock());
    mj11::clear_pm1(&stage.hw().fch);
    // A BMC that is up takes its end-of-POST commands (290-380 ms of KCS)
    // while the SMU trains the links (about 1 s). One that still boots (AC
    // power-on) takes them where it always did, after `bmc::wait_ready`.
    let clock = stage.clock();
    let dxio = mj11::dxio(riser);
    let (stage, post_done) = if bmc::is_ready(&stage.hw().gpio()) {
        let (stage, post_done) = task::block_on(task::join(
            stage.train_dxio_async(&dxio),
            // SAFETY: the KCS ports `bmc::early_init` decodes; only used here.
            unsafe { bmc::post_done(clock) },
        ));
        (stage, Some(post_done))
    } else {
        (stage.train_dxio(&dxio), None)
    };
    fstart_timestamp::add(fstart_timestamp::id::BOARD_POST_DXIO);
    bmc::wait_ready(&stage.hw().gpio(), stage.clock());
    let stage = stage.init_chipset(());
    // Apply board PCIe TX presets and USB2 PHY tuning after init_chipset so
    // taishan::usb::init does not overwrite the board's USB2 PHY registers.
    mj11::apply_phy_tuning(&stage.hw().dies[0]);
    let mut stage = stage.start_cpus().scan_bus();
    fstart_timestamp::add(fstart_timestamp::id::BOARD_POST_SCAN);
    mj11::program_vendor_gpios(&stage.hw().gpio());
    bmc::set_vga_ssid(&stage.hw().dies[0]);
    // The board waited for its BMC above; use its initialized shared DRAM.
    // Native modesetting must not execute a VGA ROM or reset the BMC.
    fstart_timestamp::add(fstart_timestamp::id::DISPLAY_INIT);
    let address = stage
        .configured_display()
        .unwrap_or_else(|| stage.fail("ASPEED VGA device"));
    // SAFETY: BSP exclusively owns the enumerated GPU and its allocated,
    // identity-mapped BARs; no payload display driver is running yet.
    let framebuffer = unsafe { gfx::initialize(stage.pci(), address, &stage.clock()) }
        .unwrap_or_else(|error| {
            fstart_log::error!("mj11: ASPEED display error ({})", error.name());
            stage.fail("ASPEED display")
        });
    stage.set_framebuffer(framebuffer);
    fstart_timestamp::add(fstart_timestamp::id::BOARD_BMC_POST_DONE);
    post_done
        // SAFETY: as above.
        .unwrap_or_else(|| task::block_on(unsafe { bmc::post_done(clock) }))
        .apply(&stage.hw().fch);
    let stage = stage.ready_to_boot();
    bmc::hand_dimm_smbus_to_bmc(&stage.hw().gpio(), &stage.hw().fch);
    stage.emit_tables(&mj11::SMBIOS).boot()
}
