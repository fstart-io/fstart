//! QEMU Q35 RO/A/B RW ramstage (`--option ab=true`).

#![no_std]
#![no_main]

fstart_platform_qemu::ab_ram_entry!(main);

fn main() -> ! {
    fstart_platform_qemu::run_q35_ab_ramstage(
        &fstart_board_qemu_q35::QEMU_Q35_AB_PLATFORM,
        fstart_platform_qemu::q35_ab::q35_ab_policy(),
        fstart_board_qemu_q35::console(),
    )
}
