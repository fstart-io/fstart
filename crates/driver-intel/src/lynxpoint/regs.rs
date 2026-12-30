//! Intel 8 Series (Lynx Point-H and Lynx Point-LP) PCH register layouts.

use fstart_core::mmio::MmioBus;
use fstart_pci::type0_header;
use tock_registers::{Read, Write, register_bitfields, register_map};

/// Fixed Lynx Point PCH functions on bus 0 (8-bit `devfn`).
pub mod dev {
    use fstart_pci::devfn;

    /// Audio DSP (Lynx Point-LP only).
    pub const ADSP: u8 = devfn(0x13, 0);
    pub const XHCI: u8 = devfn(0x14, 0);
    /// Serial IO device number (LP: functions 0..6 = DMA, I2C0, I2C1, SPI0, SPI1, UART0, UART1).
    pub const SERIAL_IO: u8 = 0x15;
    pub const MEI1: u8 = devfn(0x16, 0);
    pub const MEI2: u8 = devfn(0x16, 1);
    pub const IDER: u8 = devfn(0x16, 2);
    pub const KT: u8 = devfn(0x16, 3);
    /// SDIO controller (Lynx Point-LP only).
    pub const SDIO: u8 = devfn(0x17, 0);
    pub const GBE: u8 = devfn(0x19, 0);
    /// EHCI #2 (Lynx Point-H only).
    pub const EHCI2: u8 = devfn(0x1a, 0);
    pub const HDA: u8 = devfn(0x1b, 0);
    /// PCIe root ports device number (functions 0..5 on LP, 0..7 on H).
    pub const PCIE: u8 = 0x1c;
    pub const EHCI1: u8 = devfn(0x1d, 0);
    pub const LPC: u8 = devfn(0x1f, 0);
    pub const SATA1: u8 = devfn(0x1f, 2);
    pub const SMBUS: u8 = devfn(0x1f, 3);
    /// Secondary SATA controller (legacy IDE on LPT-H; hidden in AHCI mode).
    pub const SATA2: u8 = devfn(0x1f, 5);
    pub const THERMAL: u8 = devfn(0x1f, 6);
}

/// Lynx Point-LP GPIO I/O port offsets relative to `GPIOBASE`.
pub mod lp_gpio {
    /// Total number of physical GPIO pads on Lynx Point-LP (0..94).
    pub const PAD_COUNT: usize = 95;
    /// GPIO ownership banks (`GPIO_OWN0..2`, 3 × 32-bit).
    pub const OWNER_BASE: u16 = 0x00;
    /// PIRQ-to-IOAPIC routing enable (`GPI_ROUT2` / `PIRQ_TO_IOAPIC`).
    pub const PIRQ_TO_IOAPIC: u16 = 0x10;
    /// GPIO blink enable (`GP_BLINK`).
    pub const BLINK: u16 = 0x18;
    /// GPI SMI routing banks (`GPI_ROUT0..2`, 3 × 32-bit).
    pub const SMI_ROUT_BASE: u16 = 0x30;
    /// Alternate GPI SMI status (`ALT_GPI_SMI_STS`).
    pub const ALT_GPI_SMI_STS: u16 = 0x50;
    /// Alternate GPI SMI enable (`ALT_GPI_SMI_EN`).
    pub const ALT_GPI_SMI_EN: u16 = 0x54;
    /// GPIO reset selection banks (`GP_RST_SEL0..2`, 3 × 32-bit).
    pub const RESET_BASE: u16 = 0x60;
    /// GPI interrupt enable banks (`GPI_IE0..2`, 3 × 32-bit).
    pub const IRQ_EN_BASE: u16 = 0x90;
    /// Per-pad configuration pair base (`GP_n_CONFIG0` at `+8*n`, `CONFIG1` at `+8*n+4`).
    pub const CONF_BASE: u16 = 0x100;
}

register_bitfields![u8,
    /// LPC ACPI Control (`ACPI_CNTL`, PCI `0x44`).
    pub ACPI_CNTL [
        ACPI_EN OFFSET(7) NUMBITS(1) []
    ],
    /// LPC GPIO Control (`GPIO_CNTL`, PCI `0x4c`).
    pub GPIO_CNTL [
        GPIO_EN OFFSET(4) NUMBITS(1) []
    ],
    /// LPC Serial IRQ Control (`SERIRQ_CNTL`, PCI `0x64`).
    pub SERIRQ_CNTL [
        START_FRAME_WIDTH OFFSET(0) NUMBITS(2) [],
        FRAME_SIZE OFFSET(2) NUMBITS(4) [],
        CONTINUOUS OFFSET(6) NUMBITS(1) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// General PM Configuration 2 (`GEN_PMCON_2`, PCI `0xa2`).
    pub GEN_PMCON_2 [
        /// DRAM was placed in self-refresh on the last S3 entry.
        MEM_SR OFFSET(5) NUMBITS(1) [],
        /// DRAM initialization in progress (sticky firmware scratch bit).
        DRAM_INIT OFFSET(7) NUMBITS(1) []
    ],
    /// General PM Configuration Lock (`GEN_PMCON_LOCK`, PCI `0xa6`).
    pub GEN_PMCON_LOCK [
        ACPI_BASE_LOCK OFFSET(1) NUMBITS(1) [],
        SLP_STR_POL_LOCK OFFSET(2) NUMBITS(1) []
    ],
    /// Function Disable SUS well (`FDSW`, RCBA `0x3420`).
    pub FDSW [
        LOCK OFFSET(7) NUMBITS(1) []
    ]
];

register_bitfields![u16,
    /// LPC Fixed I/O Decode Enables (`LPC_EN`, PCI `0x82`).
    pub LPC_EN [
        COMA OFFSET(0) NUMBITS(1) [],
        COMB OFFSET(1) NUMBITS(1) [],
        LPT OFFSET(2) NUMBITS(1) [],
        FDD OFFSET(3) NUMBITS(1) [],
        GAMEL OFFSET(8) NUMBITS(1) [],
        GAMEH OFFSET(9) NUMBITS(1) [],
        KBC OFFSET(10) NUMBITS(1) [],
        MC OFFSET(11) NUMBITS(1) [],
        CNF1 OFFSET(12) NUMBITS(1) [],
        CNF2 OFFSET(13) NUMBITS(1) []
    ],
    /// General PM Configuration 1 (`GEN_PMCON_1`, PCI `0xa0`).
    pub GEN_PMCON_1 [
        SMI_RATE OFFSET(0) NUMBITS(2) [],
        CLKRUN_EN OFFSET(2) NUMBITS(1) [],
        SMI_LOCK OFFSET(4) NUMBITS(1) [],
        BIOS_PCI_EXP_EN OFFSET(10) NUMBITS(1) []
    ],
    /// General PM Configuration 3 (`GEN_PMCON_3`, PCI `0xa4`).
    pub GEN_PMCON_3 [
        AFTER_G3 OFFSET(0) NUMBITS(1) [],
        PWR_FLR OFFSET(1) NUMBITS(1) [],
        RTC_BATTERY_DEAD OFFSET(2) NUMBITS(1) [],
        SLP_S4_STRETCH_EN OFFSET(3) NUMBITS(1) [],
        SLP_S4_MIN OFFSET(4) NUMBITS(2) [],
        SLP_S3_MIN OFFSET(10) NUMBITS(2) [],
        SLP_STRETCH_SUS_DIS OFFSET(12) NUMBITS(1) []
    ],
    /// Device Interrupt Route (`DxxIR`, RCBA `0x3140..=0x3168`): 3-bit PIRQ index per INTx pin.
    pub DIR [
        IAR OFFSET(0) NUMBITS(3) [],
        IBR OFFSET(4) NUMBITS(3) [],
        ICR OFFSET(8) NUMBITS(3) [],
        IDR OFFSET(12) NUMBITS(3) []
    ],
    /// Other Interrupt Control (`OIC`, RCBA `0x31fe`).
    pub OIC [
        APIC_RANGE OFFSET(0) NUMBITS(8) [],
        AEN OFFSET(8) NUMBITS(1) [],
        COPROCESSOR_ERROR OFFSET(9) NUMBITS(1) []
    ],
    /// IOBP Status (`IOBPS`, RCBA `0x2338`).
    pub IOBP_STATUS [
        BUSY OFFSET(0) NUMBITS(1) [],
        RESPONSE OFFSET(1) NUMBITS(2) [],
        OPCODE OFFSET(8) NUMBITS(8) [
            PciCfgRead = 4,
            PciCfgWrite = 5,
            Read = 6,
            Write = 7
        ]
    ],
    /// Hardware Sequencing Flash Status (`HSFS`, RCBA `0x3804`).
    pub HSFS [
        FLOCKDN OFFSET(15) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// Root Complex Base Address (`RCBA`, LPC PCI `0xf0`).
    pub RCBA [
        ENABLE OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(14) NUMBITS(18) []
    ],
    /// Extended Test Mode Register 3 / PMIR (`ETR3`, LPC PCI `0xac`).
    pub ETR3 [
        /// xHCI Smart Auto scratch bit (coreboot `PCH_LPC_PMIR` bit 16).
        SMART_AUTO OFFSET(16) NUMBITS(1) [],
        /// CF9h Without Resume Well Reset Enable.
        CWORWRE OFFSET(18) NUMBITS(1) [],
        /// CF9h Global Reset.
        CF9GR OFFSET(20) NUMBITS(1) [],
        /// Power-management bit set on LP.
        LP_PM_BIT21 OFFSET(21) NUMBITS(1) [],
        /// Lock CF9h Global Reset.
        CF9LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// Traffic Class Lockdown (`TCLOCKDN`, RCBA `0x0050`).
    pub TCLOCKDN [
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// Device Interrupt Pin (`DxxIP`, RCBA `0x3100..=0x3128`): 4 bits per function.
    pub DIP [
        F0 OFFSET(0) NUMBITS(4) [],
        F1 OFFSET(4) NUMBITS(4) [],
        F2 OFFSET(8) NUMBITS(4) [],
        F3 OFFSET(12) NUMBITS(4) [],
        F4 OFFSET(16) NUMBITS(4) [],
        F5 OFFSET(20) NUMBITS(4) [],
        F6 OFFSET(24) NUMBITS(4) [],
        F7 OFFSET(28) NUMBITS(4) []
    ],
    /// Primary Reset Status (`PRSTS`, RCBA `0x3310`).
    pub PRSTS [
        ME_WAKE OFFSET(0) NUMBITS(1) [],
        ME_HOST_POWERDOWN OFFSET(4) NUMBITS(1) [],
        ME_HRST_COLD OFFSET(5) NUMBITS(1) []
    ],
    /// PMSYNC Configuration (`PMSYNC_CONFIG`, RCBA `0x33c4`).
    pub PMSYNC_CONFIG [
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// RTC Configuration (`RC`, RCBA `0x3400`).
    pub RC [
        UPPER_128_ENABLE OFFSET(2) NUMBITS(1) []
    ],
    /// HPET Configuration (`HPTC`, RCBA `0x3404`).
    pub HPTC [
        ADDRESS_SELECT OFFSET(0) NUMBITS(2) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// General Control and Status (`GCS`, RCBA `0x3410`).
    pub GCS [
        /// BIOS Interface Lockdown.
        BILD OFFSET(0) NUMBITS(1) [],
        /// Route port 80h cycles to PCI (clear: LPC).
        RPR OFFSET(2) NUMBITS(1) [],
        NO_REBOOT OFFSET(5) NUMBITS(1) []
    ],
    /// Backed Up Control (`BUC`, RCBA `0x3414`).
    pub BUC [
        GBE_DISABLE OFFSET(5) NUMBITS(1) []
    ],
    /// Function Disable 1 (`FD`, RCBA `0x3418`).
    pub FD [
        BIOS_MUST_WRITE OFFSET(0) NUMBITS(1) [],
        ADSP OFFSET(1) NUMBITS(1) [],
        SATA1 OFFSET(2) NUMBITS(1) [],
        SMBUS OFFSET(3) NUMBITS(1) [],
        HDA OFFSET(4) NUMBITS(1) [],
        EHCI2 OFFSET(13) NUMBITS(1) [],
        LPC OFFSET(14) NUMBITS(1) [],
        EHCI1 OFFSET(15) NUMBITS(1) [],
        PCIE OFFSET(16) NUMBITS(8) [],
        THERMAL OFFSET(24) NUMBITS(1) [],
        SATA2 OFFSET(25) NUMBITS(1) [],
        XHCI OFFSET(27) NUMBITS(1) []
    ],
    /// Function Disable 2 (`FD2`, RCBA `0x3428`).
    pub FD2 [
        DBDF OFFSET(0) NUMBITS(1) [],
        MEI1 OFFSET(1) NUMBITS(1) [],
        MEI2 OFFSET(2) NUMBITS(1) [],
        IDER OFFSET(3) NUMBITS(1) [],
        KT OFFSET(4) NUMBITS(1) []
    ],
    /// LPC Final Configuration Lock (RCBA `0x3a6c`).
    pub LPC_FINAL_LOCK [
        LOCK OFFSET(0) NUMBITS(1) []
    ],
    /// HPET General Configuration (`GEN_CONF`, HPET `+0x10`).
    pub HPET_GC [
        ENABLE OFFSET(0) NUMBITS(1) []
    ],
    /// Lynx Point-LP GPIO `GP_n_CONFIG0` (`GPIOBASE + 0x100 + 8*n`).
    pub LP_GPIO_CONF0 [
        GPIO OFFSET(0) NUMBITS(1) [],
        INPUT OFFSET(2) NUMBITS(1) [],
        INVERT OFFSET(3) NUMBITS(1) [],
        LEVEL_IRQ OFFSET(4) NUMBITS(1) [],
        RX OFFSET(30) NUMBITS(1) [],
        TX OFFSET(31) NUMBITS(1) []
    ],
    /// Lynx Point-LP GPIO `GP_n_CONFIG1` (`GPIOBASE + 0x104 + 8*n`).
    pub LP_GPIO_CONF1 [
        PULL OFFSET(0) NUMBITS(2) [],
        SENSE_DISABLE OFFSET(2) NUMBITS(1) []
    ],
    /// Serial IO `PPR_RESETS` (`BAR0 + 0x804`).
    pub SERIAL_IO_RESET [
        FUNC_RESET OFFSET(0) NUMBITS(2) []
    ],
    /// Serial IO `PPR_GEN` (`BAR0 + 0x808`).
    pub SERIAL_IO_GENERAL [
        LTR_MODE OFFSET(2) NUMBITS(1) [],
        VOLT_1V8 OFFSET(3) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// Lynx Point LPC bridge (00:1f.0).
    pub lynx_point_lpc_config {
        0x00 => header: type0_header,
        0x40 => pmbase: u32 { Read, Write },
        0x44 => acpi_cntl: ACPI_CNTL::Register { Read, Write },
        0x45 => _,
        0x48 => gpiobase: u32 { Read, Write },
        0x4c => gpio_cntl: GPIO_CNTL::Register { Read, Write },
        0x4d => _,
        0x60 => pirq_a_d: [u8; 4] { Read, Write },
        0x64 => serirq_cntl: SERIRQ_CNTL::Register { Read, Write },
        0x65 => _,
        0x68 => pirq_e_h: [u8; 4] { Read, Write },
        /// IOAPIC Bus/Device/Function (`IBDF`).
        0x6c => ibdf: u16 { Read, Write },
        0x6e => _,
        /// HPET 0..7 Bus/Device/Function (`HnBDF`).
        0x70 => hbdf: [u16; 8] { Read, Write },
        0x80 => lpc_io_dec: u16 { Read, Write },
        0x82 => lpc_en: LPC_EN::Register { Read, Write },
        0x84 => gen_dec: [u32; 4] { Read, Write },
        0x94 => _,
        0xa0 => gen_pmcon_1: GEN_PMCON_1::Register { Read, Write },
        0xa2 => gen_pmcon_2: GEN_PMCON_2::Register { Read, Write },
        0xa3 => _,
        0xa4 => gen_pmcon_3: GEN_PMCON_3::Register { Read, Write },
        0xa6 => gen_pmcon_lock: GEN_PMCON_LOCK::Register { Read, Write },
        0xa7 => _,
        0xa9 => cir4: u8 { Read, Write },
        0xaa => _,
        0xac => etr3: ETR3::Register { Read, Write },
        0xb0 => _,
        0xb8 => gpio_rout: u32 { Read, Write },
        0xbc => _,
        0xdc => bios_cntl: u8 { Read, Write },
        0xdd => _,
        0xf0 => rcba: RCBA::Register { Read, Write },
    },
    /// Named Lynx Point Root Complex registers (`RCBA`, 16 KiB).
    pub rcba_regs {
        0x0000 => _,
        0x0050 => tclockdn: TCLOCKDN::Register { Read, Write },
        0x0054 => _,
        0x0404 => rpfn: u32 { Read, Write },
        0x0408 => _,
        /// Root Port Clock Request Grant (`RPC`).
        0x103c => rpc: u16 { Read, Write },
        0x103e => _,
        /// Private virtual channel resource control (`VCpCTL`), checked by HDA init.
        0x2030 => vcpctl: u32 { Read, Write },
        0x2034 => _,
        0x2088 => dmi_2088: u32 { Read, Write },
        0x208c => _,
        0x20ac => dmi_20ac: u32 { Read, Write },
        0x20b0 => _,
        /// DMI link configuration (`LCFG`, R/WO).
        0x21a4 => dmi_lcfg: u32 { Read, Write },
        /// DMI link control (`LCTL`).
        0x21a8 => dmi_lctl: u16 { Read, Write },
        0x21aa => _,
        0x2324 => dmi_2324: u32 { Read, Write },
        0x2328 => _,
        /// IOBP register address (`IOBPIRI`).
        0x2330 => iobp_addr: u32 { Read, Write },
        /// IOBP data (`IOBPD`).
        0x2334 => iobp_data: u32 { Read, Write },
        /// IOBP control and status (`IOBPS`).
        0x2338 => iobp_stat: IOBP_STATUS::Register { Read, Write },
        /// IOBP byte enables (`IOBPBE`).
        0x233a => iobp_be: u16 { Read, Write },
        0x233c => _,
        0x2340 => dmi_2340: u32 { Read, Write },
        0x2344 => _,
        0x3100 => d31ip: DIP::Register { Read, Write },
        0x3104 => d30ip: DIP::Register { Read, Write },
        0x3108 => d29ip: DIP::Register { Read, Write },
        0x310c => d28ip: DIP::Register { Read, Write },
        0x3110 => d27ip: DIP::Register { Read, Write },
        0x3114 => d26ip: DIP::Register { Read, Write },
        0x3118 => d25ip: DIP::Register { Read, Write },
        0x311c => _,
        0x3124 => d22ip: DIP::Register { Read, Write },
        0x3128 => d20ip: DIP::Register { Read, Write },
        0x312c => _,
        0x3140 => d31ir: DIR::Register { Read, Write },
        0x3142 => d30ir: DIR::Register { Read, Write },
        0x3144 => d29ir: DIR::Register { Read, Write },
        0x3146 => d28ir: DIR::Register { Read, Write },
        0x3148 => d27ir: DIR::Register { Read, Write },
        0x314a => _,
        0x314c => d26ir: DIR::Register { Read, Write },
        0x314e => _,
        0x3150 => d25ir: DIR::Register { Read, Write },
        0x3152 => _,
        0x3158 => d23ir: DIR::Register { Read, Write },
        0x315a => _,
        0x315c => d22ir: DIR::Register { Read, Write },
        0x315e => _,
        0x3160 => d20ir: DIR::Register { Read, Write },
        0x3162 => _,
        0x3164 => d21ir: DIR::Register { Read, Write },
        0x3166 => _,
        0x3168 => d19ir: DIR::Register { Read, Write },
        0x316a => _,
        /// Serial IO interrupt control (`RCBA+0x31e0`).
        0x31e0 => sio_irq_ctrl: u32 { Read, Write },
        0x31e4 => _,
        0x31fe => oic: OIC::Register { Read, Write },
        0x3200 => _,
        0x3310 => prsts: PRSTS::Register { Read, Write },
        0x3314 => _,
        0x333c => pm_333c: u32 { Read, Write },
        0x3340 => _,
        0x33c4 => pmsync_config: PMSYNC_CONFIG::Register { Read, Write },
        0x33c8 => _,
        0x3400 => rc: RC::Register { Read, Write },
        0x3404 => hptc: HPTC::Register { Read, Write },
        0x3408 => _,
        0x3410 => gcs: GCS::Register { Read, Write },
        0x3414 => buc: BUC::Register { Read, Write },
        0x3418 => fd: FD::Register { Read, Write },
        0x341c => cg: u32 { Read, Write },
        0x3420 => fdsw: FDSW::Register { Read, Write },
        0x3421 => _,
        0x3424 => dispbdf: u16 { Read, Write },
        0x3426 => _,
        0x3428 => fd2: FD2::Register { Read, Write },
        0x342c => _,
        0x35b0 => rmhwkctl: u32 { Read, Write },
        0x35b4 => _,
        0x3804 => hsfs: HSFS::Register { Read, Write },
        0x3806 => _,
        /// SPIBAR+0x93 (Flash softstrap / VSCC option byte).
        0x3893 => spi_opt: u8 { Read, Write },
        0x3894 => _,
        /// Flash Descriptor Observability Control (`FDOC`, SPIBAR+0xb0).
        0x38b0 => fdoc: u32 { Read, Write },
        /// Flash Descriptor Observability Data (`FDOD`, SPIBAR+0xb4).
        0x38b4 => fdod: u32 { Read },
        0x38b8 => _,
        /// Soft Reset Control (`SPIBAR+0xf4`).
        0x38f4 => soft_reset_ctrl: u32 { Read, Write },
        /// Soft Reset Data (`SPIBAR+0xf8`).
        0x38f8 => soft_reset_data: u32 { Read, Write },
        0x38fc => _,
        0x3a6c => lpc_final_lock: LPC_FINAL_LOCK::Register { Read, Write },
        0x3a70 => _: 0x590,
    },
    /// Thermal subsystem temporary BAR (`TBARB`, 256 bytes).
    pub thermal_mmio {
        0x00 => _,
        /// Thermal Sensor Status (`TSS`).
        0x06 => tss: u8 { Read, Write },
        0x07 => _,
        /// Thermal Sensor Reporting Enable Lock (`TSREL`).
        0x0a => tsrel: u8 { Read, Write },
        0x0b => _,
        /// Catastrophic Trip Point (`CTT`).
        0x10 => ctt: u16 { Read, Write },
        0x12 => _,
        /// Thermal Alert Status (`TAS`).
        0x80 => tas: u8 { Read, Write },
        0x81 => _,
        /// Thermal Sensor PCI Interrupt Enable (`TSPIEN`).
        0x82 => tspien: u8 { Read, Write },
        0x83 => _,
        /// Thermal Sensor GP Event Enable (`TSGPEN`).
        0x84 => tsgpen: u8 { Read, Write },
        0x85 => _: 0x7b,
    },
    /// HPET MMIO register block (`0xfed0_0000`).
    pub hpet_mmio {
        0x00 => gcid: u32 { Read },
        0x04 => _,
        0x10 => gcfg: HPET_GC::Register { Read, Write },
        0x14 => _: 0xc,
    },
    /// Serial IO I2C/SPI/UART controller BAR0 registers.
    pub serial_io_mmio {
        0x000 => _,
        0x800 => clocks: u32 { Read, Write },
        0x804 => resets: SERIAL_IO_RESET::Register { Read, Write },
        0x808 => general: SERIAL_IO_GENERAL::Register { Read, Write },
        0x80c => _,
        0x814 => ltr_ctrl: u32 { Read, Write },
        0x818 => _: 0x8,
    },
    /// Serial IO SDIO controller BAR0 registers.
    pub sdio_mmio {
        0x0000 => _,
        0x003c => host_ctrl2: u32 { Read, Write },
        0x0040 => _,
        0x1008 => cap_bypass_ctrl: u32 { Read, Write },
        0x100c => _,
        0x1010 => cap_bypass_reg1: u32 { Read, Write },
        0x1014 => _: 0xc,
    },
}
