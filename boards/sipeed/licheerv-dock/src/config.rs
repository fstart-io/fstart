//! Lichee RV Dock static board configuration.

use fstart_core::FirmwareKind;
use fstart_driver_sunxi::d1_dramc::D1DramcConfig;
use fstart_platform_sunxi::d1::{D1, D1Hw};
use fstart_platform_sunxi::layout::OPENSBI_ADDR;
use fstart_platform_sunxi::{SunxiBoard, SunxiBoardSpec, SunxiConfig, SunxiFirmware};

impl SunxiBoard for crate::Board {
    type Soc = D1;
    const CONFIG: &'static SunxiConfig<D1> = &SunxiConfig::<D1>::new(SunxiBoardSpec {
        dram_size: 0x2000_0000,
        kernel_load_addr: 0x4200_0000,
        dtb: "sun20i-d1-lichee-rv-dock.dtb",
        dtb_addr: 0x47f0_0000,
        bootargs: "console=ttyS0,115200 earlycon=sbi loglevel=8 rootwait",
        firmware: Some(SunxiFirmware {
            kind: FirmwareKind::RiscvDynamicFirmware,
            file: "fw_dynamic.bin",
            load_addr: OPENSBI_ADDR,
        }),
        emulator: None,
        hw: D1Hw::new(D1DramcConfig {
            dram_clk: 792,
            dram_type: 3,
            dram_zq: 0x007b_7bfb,
            dram_odt_en: 0,
            dram_mr1: 0x42,
            dram_tpr11: 0x0034_0000,
            dram_tpr12: 0x46,
            dram_tpr13: 0x3400_0100,
        }),
    });
}
