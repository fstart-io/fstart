//! Leopard BMC bootblock, executing SPI flash in place from the reset
//! vector. The SoC's flow is the whole `main`; the board picks the flash
//! clock, the DRAM settings and whether to test DRAM.

#![no_std]
#![no_main]

use fstart_board_ocp_leopard_bmc::{self as board, Board};
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_aspeed::ast2400::{DEFAULT_IO_DRIVE, DramConfig, Speed};
use fstart_platform_aspeed::facts::AspeedBoardFacts;

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

/// SPI clock limit for the boot flash; the bootblock calibrates the read
/// delay and takes the fastest HCLK divisor at or below this that reads
/// correctly: HCLK/4, 45 MHz, at the strapped 180 MHz HCLK.
const FLASH_MAX_HZ: u32 = 50_000_000;

/// DDR3 (strapped, CL6/CWL5) at DDR-800 with the default drive, no ECC.
const DRAM: DramConfig = DramConfig {
    speed: Speed::Ddr800,
    io_drive: DEFAULT_IO_DRIVE,
    graphics: false,
    ecc_bytes: None,
};

/// Test all usable DRAM after it is calibrated: on while the DRAM bring-up
/// is checked on the board.
const MEMTEST: bool = true;

fstart_platform_aspeed::spi_head!();
fstart_platform_aspeed::entry!(main);

fn main() -> ! {
    fstart_platform_aspeed::ast2400::bootblock(
        &CONSOLE,
        board::console(),
        Board::FACTS.soc,
        FLASH_MAX_HZ,
        DRAM,
        MEMTEST,
        board::TIMESTAMPS,
    )
}
