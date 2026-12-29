//! Banana Pi M1 static board configuration.

use fstart_driver_sunxi::a20_dramc::A20DramcConfig;
use fstart_platform_sunxi::a20::{A20, A20Hw};
use fstart_platform_sunxi::{SunxiBoard, SunxiBoardSpec, SunxiConfig};

impl SunxiBoard for crate::Board {
    type Soc = A20;
    const CONFIG: &'static SunxiConfig<A20> = &SunxiConfig::<A20>::new(SunxiBoardSpec {
        dram_size: 0x4000_0000,
        kernel_load_addr: 0x4200_0000,
        dtb: "sun7i-a20-bananapi.dtb",
        dtb_addr: 0x4300_0000,
        bootargs: "earlycon console=ttyS0,115200",
        firmware: None,
        emulator: None,
        hw: A20Hw::new(A20DramcConfig {
            clock: 432,
            mbus_clock: 0,
            zq: 123,
            odt_en: false,
            cas: 6,
            tpr0: 0x3092_6692,
            tpr1: 0x1090,
            tpr2: 0x0001_a0c8,
            tpr3: 0,
            tpr4: 0,
            emr1: 4,
            emr2: 0,
            emr3: 0,
            dqs_gating_delay: 0,
            active_windowing: false,
        }),
    });
}
