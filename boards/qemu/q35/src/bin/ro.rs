//! QEMU Q35 RO/A/B RO bootblock selector stage (`--option ab=true`).

#![no_std]
#![no_main]

fstart_platform_qemu::entry!(main);

fn main() -> ! {
    fstart_platform_qemu::q35_ab::run_q35_ab_ro(
        &fstart_board_qemu_q35::ab_ro_policy(),
        fstart_board_qemu_q35::console(),
    )
}
