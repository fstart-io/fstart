//! Orange Pi R1 static board configuration.

use fstart_driver_sunxi::h3_dramc::H3DramcConfig;
use fstart_platform_sunxi::h3::{H3, H3Hw};
use fstart_platform_sunxi::{SunxiBoard, SunxiBoardSpec, SunxiConfig, SunxiEmulator};

impl SunxiBoard for crate::Board {
    type Soc = H3;
    const CONFIG: &'static SunxiConfig<H3> = &SunxiConfig::<H3>::new(SunxiBoardSpec {
        dram_size: 0x1000_0000,
        kernel_load_addr: 0x4200_0000,
        dtb: "sun8i-h2-plus-orangepi-r1.dtb",
        dtb_addr: 0x4300_0000,
        bootargs: "earlycon=uart8250,mmio32,0x01c28000 console=ttyS0,115200",
        firmware: None,
        emulator: Some(SunxiEmulator::OrangePiPc),
        hw: H3Hw::new(H3DramcConfig::new(408, 3_881_979, false)),
    });
}
