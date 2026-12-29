//! Orange Pi PC2 static board configuration.

use fstart_core::FirmwareKind;
use fstart_driver_sunxi::h3_dramc::{H3DramcConfig, SunxiDramcVariant};
use fstart_platform_sunxi::h3::{H3Hw, H5};
use fstart_platform_sunxi::{SunxiBoard, SunxiBoardSpec, SunxiConfig, SunxiFirmware};

impl SunxiBoard for crate::Board {
    type Soc = H5;
    /// Standard U-Boot 672 MHz DDR3-1333 H5 policy (matches MR2=0x18 CWL=8).
    const CONFIG: &'static SunxiConfig<H5> = &SunxiConfig::<H5>::new(SunxiBoardSpec {
        dram_size: 0x4000_0000,
        kernel_load_addr: 0x4a00_0000,
        dtb: "sun50i-h5-orangepi-pc2.dtb",
        dtb_addr: 0x4b00_0000,
        bootargs: "earlycon=uart8250,mmio32,0x01c28000 console=ttyS0,115200",
        firmware: Some(SunxiFirmware {
            kind: FirmwareKind::ArmTrustedFirmware,
            file: "bl31-sun50i-a64.bin",
            load_addr: 0x0004_4000,
        }),
        emulator: None,
        hw: H3Hw::new(H3DramcConfig::new(672, 3_881_977, true).variant(SunxiDramcVariant::H5)),
    });
}
