use crate::southbridge::spibar::spi_regs;
use fstart_core::mmio::MmioBus;
use fstart_pci::type0_header;
use tock_registers::{Read, Write, register_bitfields, register_map};

pub mod dev {
    use fstart_pci::devfn;
    pub const XHCI: u8 = devfn(0x14, 0);
    pub const MEI1: u8 = devfn(0x16, 0);
    pub const MEI2: u8 = devfn(0x16, 1);
    pub const IDER: u8 = devfn(0x16, 2);
    pub const KT: u8 = devfn(0x16, 3);
    pub const GBE: u8 = devfn(0x19, 0);
    pub const EHCI2: u8 = devfn(0x1a, 0);
    pub const HDA: u8 = devfn(0x1b, 0);
    pub const PCIE: u8 = 0x1c;
    /// EHCI is function 0 on this PCH (function 7 on ICH7 to ICH9).
    pub const EHCI1: u8 = devfn(0x1d, 0);
    pub const PCI_BRIDGE: u8 = devfn(0x1e, 0);
    pub const LPC: u8 = devfn(0x1f, 0);
    pub const SATA1: u8 = devfn(0x1f, 2);
    pub const SMBUS: u8 = devfn(0x1f, 3);
    pub const SATA2: u8 = devfn(0x1f, 5);
    pub const THERMAL: u8 = devfn(0x1f, 6);
}

register_bitfields![u8,
    pub ACPI_CNTL [ ACPI_EN OFFSET(7) NUMBITS(1) [] ],
    pub GPIO_CNTL [ GPIO_EN OFFSET(4) NUMBITS(1) [] ],
    /// SERIRQ_CNTL.
    pub SERIRQ_CNTL [
        START_FRAME_WIDTH OFFSET(0) NUMBITS(2) [],
        FRAME_SIZE OFFSET(2) NUMBITS(4) [],
        CONTINUOUS OFFSET(6) NUMBITS(1) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// GEN_PMCON_2.
    pub GEN_PMCON_2 [
        /// Memory placed in self-refresh by the last S3 entry.
        MEM_SR OFFSET(5) NUMBITS(1) [],
        /// DRAM initialization in progress (firmware scratch, sticky).
        DRAM_INIT OFFSET(7) NUMBITS(1) []
    ],
    /// Function Disable SUS well.
    pub FDSW [ LOCK OFFSET(7) NUMBITS(1) [] ],
    /// GEN_PMCON_LOCK.
    pub GEN_PMCON_LOCK [
        ACPI_BASE_LOCK OFFSET(1) NUMBITS(1) [],
        SLP_STR_POL_LOCK OFFSET(2) NUMBITS(1) []
    ]
];

register_bitfields![u16,
    /// LPC_EN fixed decode enables.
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
    /// GEN_PMCON_1.
    pub GEN_PMCON_1 [
        SMI_RATE OFFSET(0) NUMBITS(2) [],
        CLKRUN_EN OFFSET(2) NUMBITS(1) [],
        /// Desktop only (EDS 13.8.1.1).
        PSEUDO_CLKRUN OFFSET(3) NUMBITS(1) [],
        SMI_LOCK OFFSET(4) NUMBITS(1) [],
        BIOS_PCI_EXP_EN OFFSET(10) NUMBITS(1) [],
        PWRBTN_LVL OFFSET(11) NUMBITS(1) []
    ],
    /// GEN_PMCON_3.
    pub GEN_PMCON_3 [
        AFTER_G3 OFFSET(0) NUMBITS(1) [],
        PWR_FLR OFFSET(1) NUMBITS(1) [],
        RTC_BATTERY_DEAD OFFSET(2) NUMBITS(1) [],
        SLP_S4_STRETCH_EN OFFSET(3) NUMBITS(1) [],
        SLP_S4_MIN OFFSET(4) NUMBITS(2) [],
        SLP_S3_MIN OFFSET(10) NUMBITS(2) [],
        SLP_STRETCH_SUS_DIS OFFSET(12) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// RCBA register in LPC config space.
    pub RCBA [
        ENABLE OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(14) NUMBITS(18) []
    ],
    /// ETR3 (shares the PMIR offset with earlier ICHs).
    pub ETR3 [
        CWORWRE OFFSET(18) NUMBITS(1) [],
        CF9GR OFFSET(20) NUMBITS(1) [],
        CF9LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// General Control and Status.
    pub GCS [
        /// BIOS Interface Lockdown.
        BILD OFFSET(0) NUMBITS(1) [],
        /// Route port 80h cycles to PCI (clear: LPC).
        RPR OFFSET(2) NUMBITS(1) [],
        NO_REBOOT OFFSET(5) NUMBITS(1) [],
        FERR_MUX OFFSET(6) NUMBITS(1) []
    ],
    /// RTC Configuration.
    pub RC [ UPPER_128_ENABLE OFFSET(2) NUMBITS(1) [] ],
    /// HPET Configuration.
    pub HPTC [
        ADDRESS_SELECT OFFSET(0) NUMBITS(2) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    /// Backed Up Control.
    pub BUC [ GBE_DISABLE OFFSET(5) NUMBITS(1) [] ],
    /// Function Disable 1.
    pub FD [
        BIOS_MUST_WRITE OFFSET(0) NUMBITS(1) [],
        P2P OFFSET(1) NUMBITS(1) [],
        SATA1 OFFSET(2) NUMBITS(1) [],
        SMBUS OFFSET(3) NUMBITS(1) [],
        HDA OFFSET(4) NUMBITS(1) [],
        /// UHCI functions, hidden behind the rate-matching hubs.
        UHCI OFFSET(5) NUMBITS(8) [],
        EHCI2 OFFSET(13) NUMBITS(1) [],
        LPC OFFSET(14) NUMBITS(1) [],
        EHCI1 OFFSET(15) NUMBITS(1) [],
        PCIE OFFSET(16) NUMBITS(8) [],
        THERMAL OFFSET(24) NUMBITS(1) [],
        SATA2 OFFSET(25) NUMBITS(1) [],
        ALWAYS OFFSET(26) NUMBITS(1) [],
        XHCI OFFSET(27) NUMBITS(1) [],
        /// Performance counter function (coreboot pch_default_disable).
        PERF OFFSET(28) NUMBITS(1) []
    ],
    /// Function Disable 2.
    pub FD2 [
        /// Display BDF enable.
        DBDF OFFSET(0) NUMBITS(1) [],
        MEI1 OFFSET(1) NUMBITS(1) [],
        MEI2 OFFSET(2) NUMBITS(1) [],
        IDER OFFSET(3) NUMBITS(1) [],
        KT OFFSET(4) NUMBITS(1) []
    ],
    /// TC Lockdown at RCBA+0x50.
    pub TCLOCKDN [ LOCK OFFSET(31) NUMBITS(1) [] ],
    /// Virtual channel resource control.
    pub VCTL [
        TC_MAP OFFSET(0) NUMBITS(8) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// Per-port USB initialization (USBIR0..13): over-current/current table.
    pub USBIR [ CURRENT OFFSET(0) NUMBITS(12) [] ],
    /// Interrupt pin assignment for one device (DxxIP): 4 bits per function.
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
    /// Primary-reset status.
    pub PRSTS [
        ME_WAKE OFFSET(0) NUMBITS(1) [],
        ME_HOST_POWERDOWN OFFSET(4) NUMBITS(1) [],
        ME_HRST_COLD OFFSET(5) NUMBITS(1) []
    ],
    /// I/O trap low dword.
    pub IOTR_LO [
        TRSE OFFSET(0) NUMBITS(1) [],
        ADDRESS OFFSET(2) NUMBITS(14) [],
        ADDRESS_MASK OFFSET(18) NUMBITS(6) []
    ]
];

register_bitfields![u16,
    /// Interrupt route for one device (DxxIR): PIRQ per INTx pin.
    pub DIR [
        IAR OFFSET(0) NUMBITS(3) [],
        IBR OFFSET(4) NUMBITS(3) [],
        ICR OFFSET(8) NUMBITS(3) [],
        IDR OFFSET(12) NUMBITS(3) []
    ],
    /// Other Interrupt Control.
    pub OIC [
        APIC_RANGE OFFSET(0) NUMBITS(8) [],
        AEN OFFSET(8) NUMBITS(1) [],
        COPROCESSOR_ERROR OFFSET(9) NUMBITS(1) []
    ],
    /// Virtual channel status.
    pub VSTS [ NEGOTIATION_PENDING OFFSET(1) NUMBITS(1) [] ]
];

register_map! {
    #![bus(MmioBus)]
    /// Ibex Peak LPC bridge (00:1f.0).
    pub ibex_peak_lpc_config {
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
        0x6c => _,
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
        /// CIR4 (undocumented chipset initialization).
        0xa9 => cir4: u8 { Read, Write },
        0xaa => _,
        0xac => etr3: ETR3::Register { Read, Write },
        0xb0 => _,
        0xb8 => gpio_rout: u32 { Read, Write },
        0xbc => _,
        0xf0 => rcba: RCBA::Register { Read, Write },
    },
    /// The named Ibex Peak Root Complex registers (RCBA, 16 KiB).
    pub rcba_regs {
        0x0000 => _,
        0x0014 => v0ctl: VCTL::Register { Read, Write },
        0x0018 => _,
        0x001a => v0sts: VSTS::Register { Read },
        0x001c => _,
        0x0020 => v1ctl: VCTL::Register { Read, Write },
        0x0024 => _,
        0x0026 => v1sts: VSTS::Register { Read },
        0x0028 => _,
        /// Private virtual channel (VCp) resource control.
        0x0030 => vcpctl: VCTL::Register { Read, Write },
        0x0034 => _,
        /// ME virtual channel (VCm) resource control and status.
        0x0040 => vcmctl: VCTL::Register { Read, Write },
        0x0044 => _,
        0x0046 => vcmsts: VSTS::Register { Read },
        0x0048 => _,
        0x0050 => tclockdn: TCLOCKDN::Register { Read, Write },
        0x0054 => _,
        0x1e00 => trsr: u8 { Read, Write },
        0x1e01 => _,
        0x1e10 => trcr: u32 { Read },
        0x1e14 => _,
        0x1e18 => twdr: u32 { Read },
        0x1e1c => _,
        0x1e80 => iotr: [u32; 8] { Read, Write },
        0x1ea0 => _,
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
        0x315c => d22ir: DIR::Register { Read, Write },
        0x315e => _,
        0x3160 => d20ir: DIR::Register { Read, Write },
        0x3162 => _,
        0x31fe => oic: OIC::Register { Read, Write },
        0x3200 => _,
        0x3310 => prsts: PRSTS::Register { Read, Write },
        0x3314 => _,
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
        0x3500 => usbir: [USBIR::Register; 14] { Read, Write },
        0x3538 => _,
        0x3564 => usbirc: u32 { Read, Write },
        0x3568 => _,
        0x3570 => usbira: u32 { Read, Write },
        0x3574 => _,
        0x357c => usbirb: u32 { Read, Write },
        0x3580 => _,
        /// Rate-matching hub mode: zero exposes the EHCI functions at .0.
        0x3598 => rmh_mode: u32 { Read, Write },
        0x359c => usbpdo: u32 { Read, Write },
        0x35a0 => usbocm1: u32 { Read, Write },
        0x35a4 => usbocm2: u32 { Read, Write },
        0x35a8 => _,
        0x35b0 => rmhwkctl: u32 { Read, Write },
        0x35b4 => _,
        0x3800 => spi: spi_regs,
        0x3a00 => _: 0x600,
    },
}

/// CIR (chipset initialization register) offsets coreboot writes from
/// `early_cir.c`; their fields are not documented.
pub mod cir {
    pub const CIR6: u32 = 0x2024;
    pub const CIR7: u32 = 0x3314;
    pub const CIR8: u32 = 0x3324;
    pub const CIR9: u32 = 0x3330;
    pub const CIR10: u32 = 0x3340;
    pub const CIR13: u32 = 0x3350;
    pub const CIR14: u32 = 0x3368;
    pub const CIR15: u32 = 0x3378;
    pub const CIR16: u32 = 0x3388;
    pub const CIR17: u32 = 0x33a0;
    pub const CIR18: u32 = 0x33a8;
    pub const CIR19: u32 = 0x33c0;
    pub const CIR20: u32 = 0x33cc;
    pub const CIR21: u32 = 0x33d0;
    pub const CIR22: u32 = 0x33d4;
}

pub mod pm {
    /// GPE0_STS (64-bit at PMBASE+0x20).
    pub const GPE0_STS: u16 = 0x20;
    /// GPE0_EN (64-bit at PMBASE+0x28).
    pub const GPE0_EN: u16 = 0x28;
    /// USB per-port registers write enable.
    pub const UPRWC: u16 = 0x3c;
    pub const UPRWC_WR_EN: u16 = 1 << 1;
    /// GPE0 TCO SCI status/enable.
    pub const TCOSCI: u32 = 1 << 6;
}
