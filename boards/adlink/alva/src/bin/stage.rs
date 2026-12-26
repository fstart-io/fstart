//! The BL33 Ampere's TF-A starts. There is no board work: the SoC's flow is
//! the whole `main`.

#![no_std]
#![no_main]

fstart_platform_ampere::entry!(main);

fn main() -> ! {
    fstart_platform_ampere::ac01::run::<fstart_board_adlink_alva::Board>()
}
