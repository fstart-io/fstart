use crate::southbridge::spibar::spi_regs;
use fstart_core::mmio::MmioBus;
use fstart_pci::type0_header;
use tock_registers::{Read, Write, register_bitfields, register_map};

pub mod dev {
    use fstart_pci::devfn;
    /// Panther Point only.
    pub const XHCI: u8 = devfn(0x14, 0);
    pub const MEI1: u8 = devfn(0x16, 0);
    pub const MEI2: u8 = devfn(0x16, 1);
    pub const IDER: u8 = devfn(0x16, 2);
    pub const KT: u8 = devfn(0x16, 3);
    pub const GBE: u8 = devfn(0x19, 0);
    pub const EHCI2: u8 = devfn(0x1a, 0);
    pub const HDA: u8 = devfn(0x1b, 0);
    pub const PCIE: u8 = 0x1c;
    pub const EHCI1: u8 = devfn(0x1d, 0);
    pub const PCI_BRIDGE: u8 = devfn(0x1e, 0);
    pub const LPC: u8 = devfn(0x1f, 0);
    pub const SATA1: u8 = devfn(0x1f, 2);
    pub const SMBUS: u8 = devfn(0x1f, 3);
    pub const SATA2: u8 = devfn(0x1f, 5);
    pub const THERMAL: u8 = devfn(0x1f, 6);
}

register_bitfields![u16,
    /// GEN_PMCON_1 (LPC 0xa0, 16-bit): General PM Configuration 1.
    pub GEN_PMCON_1 [
        SMI_RATE OFFSET(0) NUMBITS(2) [],
        CLKRUN_EN OFFSET(2) NUMBITS(1) [],
        PSEUDO_CLKRUN_EN OFFSET(3) NUMBITS(1) [],
        SMI_LOCK OFFSET(4) NUMBITS(1) [],
        BIOS_PCI_EXP_EN OFFSET(10) NUMBITS(1) [],
        BIT11 OFFSET(11) NUMBITS(1) []
    ],
    /// GEN_PMCON_3 (LPC 0xa4, 16-bit): General PM Configuration 3.
    pub GEN_PMCON_3 [
        AFTER_G3 OFFSET(0) NUMBITS(1) [],
        RTC_POWER_FAILED OFFSET(1) NUMBITS(1) [],
        RTC_BATTERY_DEAD OFFSET(2) NUMBITS(1) [],
        SLP_S4_STRETCH_EN OFFSET(3) NUMBITS(1) [],
        SLP_S4_MIN OFFSET(4) NUMBITS(2) [],
        SLP_S3_MIN OFFSET(10) NUMBITS(2) [],
        DISABLE_SLP_STRETCH_SUS OFFSET(12) NUMBITS(1) []
    ],
    /// DMI LCTL (RCBA 0x21a8, 16-bit): DMI Link Control.
    pub DMI_LCTL [
        ASPM OFFSET(0) NUMBITS(2) [
            L0sAndL1 = 3
        ]
    ],
    /// OIC (RCBA 0x31fe, 16-bit): Other Interrupt Control.
    pub OIC [
        AEN OFFSET(8) NUMBITS(1) []
    ]
];

register_bitfields![u8,
    /// SERIRQ_CNTL (LPC 0x64, 8-bit): Serial IRQ Control.
    pub SERIRQ_CNTL [
        FRAME_PULSE OFFSET(0) NUMBITS(2) [],
        NUM_FRAMES OFFSET(2) NUMBITS(4) [],
        CONTINUOUS OFFSET(6) NUMBITS(1) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// GEN_PMCON_2 (LPC 0xa2, 8-bit): General PM Configuration 2.
    pub GEN_PMCON_2 [
        DRAM_INIT_BIT OFFSET(7) NUMBITS(1) []
    ],
    /// GEN_PMCON_LOCK (LPC 0xa6, 8-bit): General PM Configuration Lock.
    pub GEN_PMCON_LOCK [
        ACPI_BASE_LOCK OFFSET(1) NUMBITS(1) [],
        SLP_STR_POL_LOCK OFFSET(2) NUMBITS(1) []
    ],
    /// BUC (RCBA 0x3414, 8-bit): Backed Up Control.
    pub BUC [
        LAN_DISABLE OFFSET(5) NUMBITS(1) []
    ],
    /// FDSW (RCBA 0x3420, 8-bit): Function Disable SUS Well.
    pub FDSW [
        LOCK OFFSET(7) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// ETR3 (LPC 0xac, 32-bit): Extended Test Mode Register 3.
    pub ETR3 [
        CWORWRE OFFSET(18) NUMBITS(1) [],
        CF9GR OFFSET(20) NUMBITS(1) [],
        CF9LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// HPTC (RCBA 0x3404, 32-bit): High Precision Timer Configuration.
    pub HPTC [
        ADDRESS_SELECT OFFSET(0) NUMBITS(2) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// GCS (RCBA 0x3410, 32-bit): General Control and Status.
    pub GCS [
        BILD OFFSET(0) NUMBITS(1) [],
        /// POST cycles to PCI(e) instead of LPC.
        PCI_POST OFFSET(2) NUMBITS(1) [],
        NO_REBOOT OFFSET(5) NUMBITS(1) []
    ],
    /// RC (RCBA 0x3400, 32-bit): RTC Configuration.
    pub RC [
        UPPER_RAM_ENABLE OFFSET(2) NUMBITS(1) []
    ],
    /// FD (RCBA 0x3418, 32-bit): Function Disable.
    pub FD [
        ALWAYS0 OFFSET(0) NUMBITS(1) [],
        P2P OFFSET(1) NUMBITS(1) [],
        SATA1 OFFSET(2) NUMBITS(1) [],
        SMBUS OFFSET(3) NUMBITS(1) [],
        HDA OFFSET(4) NUMBITS(1) [],
        EHCI2 OFFSET(13) NUMBITS(1) [],
        LPC OFFSET(14) NUMBITS(1) [],
        EHCI1 OFFSET(15) NUMBITS(1) [],
        PCIE OFFSET(16) NUMBITS(8) [],
        THERMAL OFFSET(24) NUMBITS(1) [],
        SATA2 OFFSET(25) NUMBITS(1) [],
        ALWAYS26 OFFSET(26) NUMBITS(1) [],
        XHCI OFFSET(27) NUMBITS(1) []
    ],
    /// FD2 (RCBA 0x3428, 32-bit): Function Disable 2.
    pub FD2 [
        DBDF OFFSET(0) NUMBITS(1) [],
        MEI1 OFFSET(1) NUMBITS(1) [],
        MEI2 OFFSET(2) NUMBITS(1) [],
        IDER OFFSET(3) NUMBITS(1) [],
        KT OFFSET(4) NUMBITS(1) []
    ],
    /// V0CTL/V1CTL/CIR31/CIR32 (RCBA 0x2014/0x2020/0x2030/0x2040, 32-bit): DMI VC Control.
    pub VCTL [
        TC_MAP OFFSET(0) NUMBITS(8) [],
        VC_ID OFFSET(24) NUMBITS(3) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// CIR0 (RCBA 0x0050, 32-bit): Chipset Initialization Register 0.
    pub CIR0 [
        TC_LOCKDOWN OFFSET(31) NUMBITS(1) []
    ],
    /// DMI LCAP (RCBA 0x21a4, 32-bit): DMI Link Capabilities.
    pub DMI_LCAP [
        ASPM OFFSET(10) NUMBITS(2) [
            L0sAndL1 = 3
        ],
        L0S_LAT OFFSET(12) NUMBITS(3) [
            Ns128To256 = 2
        ],
        L1_LAT OFFSET(15) NUMBITS(3) [
            Us2To4 = 2
        ]
    ],
    /// DLCTL2 (RCBA 0x21b0, 32-bit): DMI Link Control 2.
    pub DLCTL2 [
        TARGET_SPEED OFFSET(0) NUMBITS(4) [
            Gen2 = 2
        ]
    ],
    /// DMIC (RCBA 0x2234, 32-bit): DMI Control.
    pub DMIC [
        CLOCK_GATE OFFSET(0) NUMBITS(4) []
    ],
    /// DMC (RCBA 0x2304, 32-bit): DMI Misc Control.
    pub DMC [
        ASPM_DISABLE OFFSET(10) NUMBITS(1) []
    ],
    /// EHCI HCSPARAMS (EHCI BAR0 + 0x04, 32-bit).
    pub EHCI_HCSPARAMS [
        N_PORTS OFFSET(0) NUMBITS(4) [],
        N_CC OFFSET(12) NUMBITS(4) []
    ],
    /// SATA SIR 0x54 (PCI 00:1f.2 indexed 0xa0/0xa4, 32-bit).
    pub SIR_54 [
        LOW OFFSET(0) NUMBITS(24) []
    ],
    /// SATA SIR 0x68 (PCI 00:1f.2 indexed 0xa0/0xa4, 32-bit).
    pub SIR_68 [
        LOW OFFSET(0) NUMBITS(16) []
    ],
    /// SATA SIR 0x78 (PCI 00:1f.2 indexed 0xa0/0xa4, 32-bit).
    pub SIR_78 [
        HIGH OFFSET(16) NUMBITS(16) []
    ]
];

/// USB per-port registers write control, PMBASE + 0x3c.
pub const UPRWC_OFFSET: u16 = 0x3c;

register_bitfields![u16,
    /// UPRWC (PMBASE + 0x3c, 16-bit): USB Per-Port Registers Write Control.
    pub UPRWC [
        WR_EN OFFSET(1) NUMBITS(1) []
    ],
    /// V*STS (RCBA 0x201a/0x2026/0x2036/0x2046, 16-bit): DMI VC Status.
    pub VC_STS [
        NEGOTIATION_PENDING OFFSET(1) NUMBITS(1) []
    ],
    /// IOBPS (RCBA 0x2338, 16-bit): IOBP Control and Status.
    pub IOBPS [
        BUSY OFFSET(0) NUMBITS(1) [],
        STATUS OFFSET(1) NUMBITS(2) [],
        OPCODE OFFSET(8) NUMBITS(8) [
            ReadWrite = 0x6,
            ReadA0 = 0x7
        ]
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// LPC bridge, PCI 00:1f.0.
    pub lpc_config {
        0x00 => header: type0_header,
        0x40 => pmbase: u32 { Read, Write },
        0x44 => acpi_cntl: u8 { Read, Write },
        0x45 => _,
        0x48 => gpiobase: u32 { Read, Write },
        0x4c => gpio_cntl: u8 { Read, Write },
        0x4d => _,
        0x60 => pirq_abcd: [u8; 4] { Read, Write },
        0x64 => serirq_cntl: SERIRQ_CNTL::Register { Read, Write },
        0x65 => _,
        0x68 => pirq_efgh: [u8; 4] { Read, Write },
        0x6c => ibdf: u16 { Read, Write },
        0x6e => _,
        0x70 => hpet_bdf: [u16; 8] { Read, Write },
        0x80 => lpc_io_dec: u16 { Read, Write },
        0x82 => lpc_en: u16 { Read, Write },
        0x84 => gen_dec: [u32; 4] { Read, Write },
        0x94 => _,
        0x98 => lgmr: u32 { Read, Write },
        0x9c => _,
        0xa0 => gen_pmcon_1: GEN_PMCON_1::Register { Read, Write },
        0xa2 => gen_pmcon_2: GEN_PMCON_2::Register { Read, Write },
        0xa3 => _,
        0xa4 => gen_pmcon_3: GEN_PMCON_3::Register { Read, Write },
        0xa6 => gen_pmcon_lock: GEN_PMCON_LOCK::Register { Read, Write },
        0xa7 => _,
        0xa9 => cxstate_cnf: u8 { Read, Write },
        0xaa => _,
        0xac => etr3: ETR3::Register { Read, Write },
        0xb0 => _,
        0xb8 => gpio_rout: u32 { Read, Write },
        0xbc => _,
        0xd8 => bios_dec_en1: u32 { Read, Write },
        0xdc => bios_cntl: u8 { Read, Write },
        0xdd => _,
        0xf0 => rcba: u32 { Read, Write },
        0xf4 => _: 0xc,
    },
    /// Root complex register block (RCBA, 16 KiB).
    pub rcba {
        0x0000 => _,
        0x0050 => cir0: CIR0::Register { Read, Write },
        0x0054 => _,
        0x0400 => rpc: u32 { Read, Write },
        0x0404 => rpfn: u32 { Read, Write },
        0x0408 => _,
        0x080c => cir_80c: u32 { Read, Write },
        0x0810 => _,
        0x0900 => cir2: u16 { Read, Write },
        0x0902 => _,
        0x100c => cir_100c: u32 { Read, Write },
        0x1010 => _,
        0x1100 => cir3: u16 { Read, Write },
        0x1102 => _,
        0x1114 => updcr: u8 { Read, Write },
        0x1115 => _,
        0x1e00 => trsr: u32 { Read, Write },
        0x1e04 => _,
        0x1e10 => trcr: u32 { Read, Write },
        0x1e14 => _,
        0x1e18 => twdr: u32 { Read, Write },
        0x1e1c => _,
        0x1e80 => iotr: [u32; 8] { Read, Write },
        0x1ea0 => _,
        0x2014 => v0ctl: VCTL::Register { Read, Write },
        0x2018 => _,
        0x201a => v0sts: VC_STS::Register { Read, Write },
        0x201c => _,
        0x2020 => v1ctl: VCTL::Register { Read, Write },
        0x2024 => _,
        0x2026 => v1sts: VC_STS::Register { Read, Write },
        0x2028 => _,
        0x2030 => cir31: VCTL::Register { Read, Write },
        0x2034 => _,
        0x2036 => vcpsts: VC_STS::Register { Read, Write },
        0x2038 => _,
        0x2040 => cir32: VCTL::Register { Read, Write },
        0x2044 => _,
        0x2046 => vcmsts: VC_STS::Register { Read, Write },
        0x2048 => _,
        0x2088 => cir1: u32 { Read, Write },
        0x208c => _,
        0x20ac => rec: u32 { Read, Write },
        0x20b0 => _,
        0x21a4 => lcap: DMI_LCAP::Register { Read, Write },
        0x21a8 => lctl: DMI_LCTL::Register { Read, Write },
        0x21aa => lsts: u16 { Read, Write },
        0x21ac => _,
        0x21b0 => dlctl2: DLCTL2::Register { Read, Write },
        0x21b4 => _,
        0x2234 => dmic: DMIC::Register { Read, Write },
        0x2238 => cir30: u32 { Read, Write },
        0x223c => _,
        0x228c => cir5: u32 { Read, Write },
        0x2290 => _,
        0x2304 => dmc: DMC::Register { Read, Write },
        0x2308 => _,
        0x2310 => cir_2310: u32 { Read, Write },
        0x2314 => cir6: u32 { Read, Write },
        0x2318 => _,
        0x2320 => cir9: u32 { Read, Write },
        0x2324 => dmc2: u32 { Read, Write },
        0x2328 => _,
        0x2330 => iobpiri: u32 { Read, Write },
        0x2334 => iobpd: u32 { Read, Write },
        0x2338 => iobps: IOBPS::Register { Read, Write },
        0x233a => _,
        0x2340 => cir_2340: u32 { Read, Write },
        0x2344 => cir_2344: u32 { Read, Write },
        0x2348 => _,
        0x3100 => d31ip: u32 { Read, Write },
        0x3104 => d30ip: u32 { Read, Write },
        0x3108 => d29ip: u32 { Read, Write },
        0x310c => d28ip: u32 { Read, Write },
        0x3110 => d27ip: u32 { Read, Write },
        0x3114 => d26ip: u32 { Read, Write },
        0x3118 => d25ip: u32 { Read, Write },
        0x311c => _,
        0x3124 => d22ip: u32 { Read, Write },
        0x3128 => d20ip: u32 { Read, Write },
        0x312c => _,
        0x3140 => d31ir: u16 { Read, Write },
        0x3142 => d30ir: u16 { Read, Write },
        0x3144 => d29ir: u16 { Read, Write },
        0x3146 => d28ir: u16 { Read, Write },
        0x3148 => d27ir: u16 { Read, Write },
        0x314a => _,
        0x314c => d26ir: u16 { Read, Write },
        0x314e => _,
        0x3150 => d25ir: u16 { Read, Write },
        0x3152 => _,
        0x315c => d22ir: u16 { Read, Write },
        0x315e => _,
        0x3160 => d20ir: u16 { Read, Write },
        0x3162 => _,
        0x31fe => oic: OIC::Register { Read, Write },
        0x3200 => _,
        0x3310 => prsts: u32 { Read, Write },
        0x3314 => cir7: u32 { Read, Write },
        0x3318 => pm_cfg: u32 { Read, Write },
        0x331c => _,
        0x3324 => cir8: u32 { Read, Write },
        0x3328 => _,
        0x3340 => cir10: u32 { Read, Write },
        0x3344 => cir11: u32 { Read, Write },
        0x3348 => _,
        0x3360 => cir12: u32 { Read, Write },
        0x3364 => _,
        0x3368 => cir14: u32 { Read, Write },
        0x336c => _,
        0x3378 => cir15: u32 { Read, Write },
        0x337c => cir13: u32 { Read, Write },
        0x3380 => _,
        0x3388 => cir16: u32 { Read, Write },
        0x338c => _,
        0x3390 => cir18: u32 { Read, Write },
        0x3394 => _,
        0x33a0 => cir17: u32 { Read, Write },
        0x33a4 => cir_33a4: u32 { Read, Write },
        0x33a8 => _,
        0x33b0 => cir23: u32 { Read, Write },
        0x33b4 => _,
        0x33c0 => cir19: u32 { Read, Write },
        0x33c4 => _,
        0x33c8 => pmsync_cfg: u32 { Read, Write },
        0x33cc => cir20: u32 { Read, Write },
        0x33d0 => cir21: u32 { Read, Write },
        0x33d4 => cir22: u32 { Read, Write },
        0x33d8 => _,
        0x3400 => rc: RC::Register { Read, Write },
        0x3404 => hptc: HPTC::Register { Read, Write },
        0x3408 => _,
        0x3410 => gcs: GCS::Register { Read, Write },
        0x3414 => buc: BUC::Register { Read, Write },
        0x3415 => _,
        0x3418 => fd: FD::Register { Read, Write },
        0x341c => cg: u32 { Read, Write },
        0x3420 => fdsw: FDSW::Register { Read, Write },
        0x3421 => _,
        0x3424 => dispbdf: u16 { Read, Write },
        0x3426 => _,
        0x3428 => fd2: FD2::Register { Read, Write },
        0x342c => _,
        0x3500 => usbir: [u32; 14] { Read, Write },
        0x3538 => _,
        0x3560 => usb_3560: u32 { Read, Write },
        0x3564 => usb_3564: u32 { Read, Write },
        0x3568 => _,
        0x3570 => usb_3570: u32 { Read, Write },
        0x3574 => _,
        0x357c => usb_357c: u32 { Read, Write },
        0x3580 => usb_3580: u32 { Read, Write },
        0x3584 => _,
        0x3590 => miscctl: u32 { Read, Write },
        0x3594 => _,
        0x3598 => usb_3598: u32 { Read, Write },
        0x359c => usbpdo: u32 { Read, Write },
        0x35a0 => usbocm1: u32 { Read, Write },
        0x35a4 => usbocm2: u32 { Read, Write },
        0x35a8 => _,
        0x35b0 => rmhwkctl: u32 { Read, Write },
        0x35b4 => _,
        0x36d4 => cir_36d4: u32 { Read, Write },
        0x36d8 => _,
        0x3800 => spi: spi_regs,
        0x3a00 => _,
        0x3a28 => cir24: u32 { Read, Write },
        0x3a2c => cir25: u32 { Read, Write },
        0x3a30 => _,
        0x3a6c => cir26: u32 { Read, Write },
        0x3a70 => _,
        0x3a80 => cir27: u32 { Read, Write },
        0x3a84 => cir28: u32 { Read, Write },
        0x3a88 => cir29: u32 { Read, Write },
        0x3a8c => _,
        /// coreboot clears bits 3:0 with a 32-bit access at this unaligned
        /// offset; the bits live in the low byte.
        0x3f02 => cir_3f02: u16 { Read, Write },
        0x3f04 => _: 0xfc,
    }
}
