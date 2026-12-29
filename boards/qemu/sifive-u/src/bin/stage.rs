#![no_std]
#![no_main]

use fstart_board_qemu_sifive_u::{QEMU_SIFIVE_U, QEMU_SIFIVE_U_UART};
use fstart_driver_uart::sifive::SifiveUart;
use fstart_log::StaticConsole;
use fstart_platform_qemu::Virt;

static CONSOLE: StaticConsole<SifiveUart> = StaticConsole::new();

fstart_platform_qemu::entry!(main, sbi_resume: resume);

fn main() -> ! {
    Virt::enter(&QEMU_SIFIVE_U, &CONSOLE, &QEMU_SIFIVE_U_UART)
        .boot_media()
        .boot()
}

/// OpenSBI returns here before CrabEFI.
fn resume(hart_id: u64, dtb_addr: u64) -> ! {
    Virt::resume_sbi(
        &QEMU_SIFIVE_U,
        &CONSOLE,
        &QEMU_SIFIVE_U_UART,
        hart_id,
        dtb_addr,
    )
}
