use fstart_core::FirmwareKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SunxiSoc {
    A20,
    H3,
    H5,
    D1,
}

#[derive(Debug, Clone, Copy)]
pub struct SunxiFirmware {
    pub kind: FirmwareKind,
    pub file: &'static str,
    pub load_addr: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct BoardFacts {
    pub soc: SunxiSoc,
    /// SRAM base the BROM loads the eGON image to (0x0 on A20/H3).
    pub sram_base: u64,
    pub sram_size: u64,
    /// Populated DRAM size from `0x4000_0000`; the controller detects it live.
    pub dram_size: u64,
    pub kernel_load_addr: u64,
    pub dtb: &'static str,
    pub dtb_addr: u64,
    pub bootargs: &'static str,
    pub firmware: Option<SunxiFirmware>,
    pub emulator: Option<SunxiEmulator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SunxiEmulator {
    /// `orangepi-pc`: an H3 whose BROM reads the eGON image from SD
    /// byte 0x2000.
    OrangePiPc,
}

pub trait SunxiBoardFacts {
    const FACTS: BoardFacts;
}
