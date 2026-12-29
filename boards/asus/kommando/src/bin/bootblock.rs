//! Kommando bootblock, executing SPI flash in place from the reset vector.
//! The SoC's flow is the whole `main`; the board picks the flash clock, the
//! MAC delays, the DRAM part and whether to test it.

#![no_std]
#![no_main]

use fstart_board_asus_kommando as board;
use fstart_driver_uart::ns16550::Ns16550;
use fstart_log::StaticConsole;
use fstart_platform_aspeed::ast2600::{Delay, DramConfig, Mac, MacConfig};

static CONSOLE: StaticConsole<Ns16550> = StaticConsole::new();

/// SPI clock limit for the boot flash; the bootblock calibrates the read
/// delay and takes the fastest HCLK divisor at or below this that reads
/// correctly: HCLK/4, 50 MHz, at 200 MHz HCLK.
const FLASH_MAX_HZ: u32 = 50_000_000;

/// 1 GiB of DDR4 on one x16 part.
const DRAM: DramConfig = DramConfig {
    twin_die: false,
    extended_temperature: false,
};

/// The card's network port hangs on MAC3, RGMII with its PHY on MDIO
/// controller 3. The clock delays are the same at every speed.
const MACS: MacConfig = MacConfig {
    macs: [None, None, Some(MAC3), None],
};
const MAC3: Mac = Mac {
    gigabit: MAC3_DELAY,
    slow: MAC3_DELAY,
    mdio: true,
};
const MAC3_DELAY: Delay = Delay { tx: 8, rx: 4 };

/// Test all usable DRAM after every training (cold boots only). Turn it on
/// for DRAM work.
const MEMTEST: bool = false;

fstart_platform_aspeed::spi_head!();
fstart_platform_aspeed::entry!(main);

fn main() -> ! {
    fstart_platform_aspeed::ast2600::bootblock(
        &CONSOLE,
        board::console(),
        FLASH_MAX_HZ,
        &MACS,
        &DRAM,
        MEMTEST,
        board::TIMESTAMPS,
    )
}
