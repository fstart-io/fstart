//! ICH7 RCBA and LPC PCI configuration register definitions.

use fstart_core::mmio::MmioBus;
use fstart_pci::type0_header;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields! [u32,
    /// General Control and Status.
    pub GCS_REG [
        FERR_MUX_ENABLE OFFSET(6) NUMBITS(1) [],
        NO_REBOOT OFFSET(5) NUMBITS(1) [],
        BILD OFFSET(0) NUMBITS(1) []
    ],
    /// HPET Configuration.
    pub HPTC_REG [
        ADDRESS_SELECT OFFSET(0) NUMBITS(2) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// Function Disable register.
    pub FD_REG [
        PERFORMANCE_COUNTER_DISABLE OFFSET(0) NUMBITS(1) [],
        RAW OFFSET(0) NUMBITS(32) []
    ],
    /// Clock-gating control.
    pub CG_REG [
        PCIE_ROOT_PORT_STATIC OFFSET(0) NUMBITS(1) [],
        RAW OFFSET(0) NUMBITS(32) []
    ],
    /// SATA prefetch/caching control.
    pub SATA_PREFETCH_REG [
        ENABLE OFFSET(0) NUMBITS(1) []
    ],
    pub CIR8_REG [
        FIELD_1_0 OFFSET(0) NUMBITS(2) []
    ],
    pub CIR_2034_REG [
        FIELD_19_16 OFFSET(16) NUMBITS(4) []
    ],
];

register_bitfields! [u16,
    /// LPC GEN_PMCON_1 register.
    pub GEN_PMCON_1_REG [
        SMI_RATE OFFSET(0) NUMBITS(2) [],
        CLKRUN_EN OFFSET(2) NUMBITS(1) [],
        SPEEDSTEP_EN OFFSET(3) NUMBITS(1) [],
        SMI_LOCK OFFSET(4) NUMBITS(1) [],
        CPUSLP_EN OFFSET(5) NUMBITS(1) [],
        C4ONC3_EN OFFSET(7) NUMBITS(1) [],
        BIOS_PCI_EXP_EN OFFSET(10) NUMBITS(1) []
    ],
    /// SPI status (SPIS).
    pub SPI_REG [
        CYCLE_IN_PROGRESS OFFSET(0) NUMBITS(1) [],
        CYCLE_DONE OFFSET(2) NUMBITS(1) [],
        CYCLE_ERROR OFFSET(3) NUMBITS(1) [],
        LOCK OFFSET(15) NUMBITS(1) []
    ],
    /// SPI control (SPIC).
    pub SPI_CTRL_REG [
        ACCESS_REQUEST OFFSET(0) NUMBITS(1) [],
        CYCLE_GO OFFSET(1) NUMBITS(1) [],
        OPCODE_INDEX OFFSET(4) NUMBITS(3) [],
        DATA_BYTES OFFSET(8) NUMBITS(6) [],
        DATA_CYCLE OFFSET(14) NUMBITS(1) []
    ],
    pub PCIE_TUNING16 [
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
];

register_bitfields! [u8,
    /// SATA PCS port-enable bits (the low nibble).
    pub SATA_PORT_ENABLE [PORTS OFFSET(0) NUMBITS(4) []],
    /// LPC SIRQ_CNTL. The frame-size field is read-only (21 frames).
    pub SERIRQ_REG [
        ENABLE OFFSET(7) NUMBITS(1) [],
        MODE OFFSET(6) NUMBITS(1) [
            Quiet = 0,
            Continuous = 1
        ],
        FRAME_SIZE OFFSET(2) NUMBITS(4) [],
        START_PULSE OFFSET(0) NUMBITS(2) [
            Clocks4 = 0,
            Clocks6 = 1,
            Clocks8 = 2
        ],
    ],
    /// LPC ACPI control register.
    pub ACPI_CNTL_REG [
        ACPI_EN OFFSET(7) NUMBITS(1) []
    ],
    /// LPC GEN_PMCON_3 register.
    pub GEN_PMCON_3_REG [
        STATE_AFTER_G3 OFFSET(0) NUMBITS(1) [],
        RTC_BATTERY_DEAD OFFSET(2) NUMBITS(1) [],
        MIN_SLP_S4_ASSERT OFFSET(3) NUMBITS(1) [],
        SLP_S3_STRETCH OFFSET(4) NUMBITS(2) []
    ],
    /// Other Interrupt Control.
    pub OIC_REG [
        AEN OFFSET(0) NUMBITS(1) [],
        OAEN OFFSET(1) NUMBITS(1) []
    ],
    pub PCIE_TUNING8 [
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
];

register_map! {
    #![bus(MmioBus)]
    /// ICH7 Root Complex Base Address MMIO register block.
    pub(crate) rcba_regs {
        0x0000 => _,
        0x0014 => v0ctl: u32 { Read, Write },
        0x0018 => _,
        0x001c => v1cap: u32 { Read, Write },
        0x0020 => v1ctl: u32 { Read, Write },
        0x0024 => _,
        0x0088 => cir1: u32 { Read, Write },
        0x008c => _,
        0x0104 => esd: u32 { Read, Write },
        0x0108 => _,
        0x0110 => uld: u32 { Read, Write },
        0x0114 => _,
        0x0118 => ulba_lo: u32 { Read, Write },
        0x011c => _,
        0x0120 => rp1d: u32 { Read, Write },
        0x0124 => _,
        0x0130 => rp2d: u32 { Read, Write },
        0x0134 => _,
        0x0140 => rp3d: u32 { Read, Write },
        0x0144 => _,
        0x0150 => rp4d: u32 { Read, Write },
        0x0154 => _,
        0x0160 => hdd: u32 { Read, Write },
        0x0164 => _,
        0x0170 => rp5d: u32 { Read, Write },
        0x0174 => _,
        0x0180 => rp6d: u32 { Read, Write },
        0x0184 => _,
        0x01a4 => lcap: u32 { Read, Write },
        0x01a8 => lctl: u16 { Read, Write },
        0x01aa => _,
        0x01f4 => cir2: u32 { Read, Write },
        0x01f8 => _,
        0x01fc => cir3: u16 { Read, Write },
        0x01fe => _,
        0x0200 => cir4: u16 { Read, Write },
        0x0202 => _,
        0x0214 => cir5: u32 { Read, Write },
        0x0218 => cir6: u32 { Read, Write },
        0x021c => _,
        0x0220 => bcr: u8 { Read, Write },
        0x0221 => _,
        0x1d40 => sata_prefetch: SATA_PREFETCH_REG::Register { Read, Write },
        0x1d44 => _,
        0x2010 => misc_2010: u32 { Read, Write },
        0x2014 => _,
        0x2027 => cir_2027: u8 { Read, Write },
        0x2028 => _,
        0x2034 => cir_2034: CIR_2034_REG::Register { Read, Write },
        0x2038 => _,
        0x3020 => spi: SPI_REG::Register { Read, Write },
        0x3022 => spi_ctrl: SPI_CTRL_REG::Register { Read, Write },
        0x3024 => spi_addr: u32 { Read, Write },
        0x3028 => spi_data: [u8; 64] { Read, Write },
        0x3068 => _,
        0x3074 => spi_preop: [u8; 2] { Read, Write },
        0x3076 => spi_optype: u16 { Read, Write },
        0x3078 => spi_opmenu: [u8; 8] { Read, Write },
        0x3080 => _,
        0x3100 => d31ip: u32 { Read, Write },
        0x3104 => d30ip: u32 { Read, Write },
        0x3108 => d29ip: u32 { Read, Write },
        0x310c => d28ip: u32 { Read, Write },
        0x3110 => d27ip: u32 { Read, Write },
        0x3114 => _,
        0x3140 => d31ir: u16 { Read, Write },
        0x3142 => d30ir: u16 { Read, Write },
        0x3144 => d29ir: u16 { Read, Write },
        0x3146 => d28ir: u16 { Read, Write },
        0x3148 => d27ir: u16 { Read, Write },
        0x314a => _,
        0x31ff => oic: OIC_REG::Register { Read, Write },
        0x3200 => _,
        0x3400 => bios_cntl: u32 { Read, Write },
        0x3404 => hptc: HPTC_REG::Register { Read, Write },
        0x3408 => _,
        0x3410 => gcs: GCS_REG::Register { Read, Write },
        0x3414 => _,
        0x3418 => fd: FD_REG::Register { Read, Write },
        0x341c => cg: CG_REG::Register { Read, Write },
        0x3420 => _,
        0x3430 => cir8: CIR8_REG::Register { Read, Write },
        0x3434 => _,
        0x3e08 => port_3e08: PCIE_TUNING16::Register { Read, Write },
        0x3e0a => _,
        0x3e0e => port_3e0e: PCIE_TUNING8::Register { Read, Write },
        0x3e0f => _,
        0x3e48 => port_3e48: PCIE_TUNING16::Register { Read, Write },
        0x3e4a => _,
        0x3e4e => port_3e4e: PCIE_TUNING8::Register { Read, Write },
    },
    /// ICH7 LPC bridge PCI configuration space.
    pub ich7_lpc_pci_config {
        0x00 => header: type0_header,
        0x40 => pmbase: u32 { Read, Write },
        0x44 => acpi_cntl: ACPI_CNTL_REG::Register { Read, Write },
        0x45 => _,
        0x48 => gpio_base: u32 { Read, Write },
        0x4c => gpio_cntl: u8 { Read, Write },
        0x4d => _,
        0x60 => pirqa_rout: u32 { Read, Write },
        0x64 => serirq_cntl: SERIRQ_REG::Register { Read, Write },
        0x65 => _,
        0x68 => pirqe_rout: u32 { Read, Write },
        0x6c => _,
        0x80 => lpc_io_dec: u16 { Read, Write },
        0x82 => lpc_en: u16 { Read, Write },
        0x84 => gen_dec: [u32; 4] { Read, Write },
        0x94 => _,
        0xa0 => gen_pmcon_1: GEN_PMCON_1_REG::Register { Read, Write },
        0xa2 => _,
        0xa4 => gen_pmcon_3: GEN_PMCON_3_REG::Register { Read, Write },
        0xa5 => _: 0xf5b,
    },
}
