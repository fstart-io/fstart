#![no_std]
#![no_main]

fstart_platform_qemu::entry!(main);

fn main() -> ! {
    fstart_platform_qemu::sbsa::run(&fstart_board_qemu_sbsa::QEMU_SBSA)
}
