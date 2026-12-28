//! Intel GM45 (Cantiga) domain types, host-bridge PCI layout, and typed BAR
//! register descriptors (`MchBar`, `DmiBar`, `EpBar`).

use fstart_core::mmio::{BarReg, MmioReadWrite, MmioRegister, MmioWindow};
use fstart_core::services::ServiceError;
use fstart_pci::pci_type0_config;
use tock_registers::register_bitfields;

// ---------------------------------------------------------------------------
// Chipset domain types
// ---------------------------------------------------------------------------

/// Supported GM45 silicon steppings (host bridge PCI revision ID, offset 0x08).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Stepping {
    B1 = 5,
    B2 = 6,
    B3 = 7,
    ConversionA1 = 9,
}

impl TryFrom<u8> for Stepping {
    type Error = ServiceError;

    fn try_from(rev: u8) -> Result<Self, Self::Error> {
        match rev {
            5 => Ok(Self::B1),
            6 => Ok(Self::B2),
            7 => Ok(Self::B3),
            9 => Ok(Self::ConversionA1),
            _ => Err(ServiceError::HardwareError),
        }
    }
}

impl Stepping {
    pub(crate) const fn is_b2_or_later(self) -> bool {
        !matches!(self, Self::B1)
    }

    pub(crate) const fn is_b3_or_conv_a1(self) -> bool {
        matches!(self, Self::B3 | Self::ConversionA1)
    }
}

/// Supported GM45 FSB clock speeds (MHz).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FsbClock {
    Mhz667,
    Mhz800,
    Mhz1067,
}

impl FsbClock {
    pub(crate) const fn from_clkcfg_strap(strap: u32) -> Option<Self> {
        match strap & 7 {
            3 => Some(Self::Mhz667),
            2 => Some(Self::Mhz800),
            6 => Some(Self::Mhz1067),
            _ => None,
        }
    }

    pub(crate) const fn from_capid_max(bits: u32) -> Option<Self> {
        match bits & 3 {
            3 => Some(Self::Mhz667),
            2 => Some(Self::Mhz800),
            1 => Some(Self::Mhz1067),
            _ => None,
        }
    }

    pub(crate) const fn mhz(self) -> u32 {
        match self {
            Self::Mhz667 => 667,
            Self::Mhz800 => 800,
            Self::Mhz1067 => 1067,
        }
    }
}

/// Supported Penryn/Core2 package core counts on GM45.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CpuCores {
    Single,
    Dual,
    Quad,
}

impl CpuCores {
    /// Cores per package from CPUID leaf 4 EAX[31:26] + 1.
    /// `None` when the leaf is missing or the count is not one GM45 supports.
    pub(crate) fn detect() -> Option<Self> {
        if fstart_arch::x86::cpuid(0).0 < 4 {
            return None;
        }
        match ((fstart_arch::x86::cpuid_count(4, 0).0 >> 26) & 0x3f) + 1 {
            1 => Some(Self::Single),
            2 => Some(Self::Dual),
            4 => Some(Self::Quad),
            _ => None,
        }
    }
}

/// Memory controller channel selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Channel {
    A = 0,
    B = 1,
}

impl Channel {
    pub(crate) const ALL: [Self; 2] = [Self::A, Self::B];

    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    pub(crate) const fn stride(self) -> u32 {
        (self as u32) * 0x100
    }
}

/// GM45 family chipset variant decoded from CAPID0+4 (`capid_high`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum GmchVariant {
    Gm45 = 0,
    Gm47 = 1,
    Gm49 = 2,
    Ge45 = 3,
    Gl40 = 4,
    Gs40 = 5,
    Gl43 = 6,
    Gs45 = 7,
    Pm45 = 8,
}

impl GmchVariant {
    /// Decode CAPID0+4 subtype and render fuse.
    /// GS45's low-power/performance distinction is board policy, not a fuse
    /// decoded here, so GS45 is rejected.
    pub(crate) fn from_capid_high(capid_high: u32) -> Result<Self, ServiceError> {
        use GmchVariant::*;
        const TYPES: [[Option<GmchVariant>; 5]; 8] = [
            [None; 5],
            [Some(Gm47), Some(Gm45), None, None, Some(Gm49)],
            [Some(Ge45); 5],
            [None, Some(Gs40), Some(Gl40), None, None],
            [None, Some(Gs45), Some(Gl43), None, None],
            [None; 5],
            [None; 5],
            [Some(Pm45); 5],
        ];
        let variant = ((capid_high >> 10) & 7) as usize;
        let render = (((capid_high >> 18) & 1) << 2 | ((capid_high >> 3) & 3)) as usize;
        let subtype = TYPES[variant]
            .get(render)
            .copied()
            .flatten()
            .ok_or(ServiceError::HardwareError)?;
        if subtype == Self::Gs45 {
            return Err(ServiceError::HardwareError);
        }
        Ok(subtype)
    }

    pub(crate) const fn table_index(self) -> usize {
        self as usize
    }

    pub(crate) const fn has_peg(self) -> bool {
        !matches!(self, Self::Gl40 | Self::Gs40 | Self::Gl43)
    }
}

/// Map MCHBAR `HPLL_VCO` strap (0x0c0f bits [2:0]) to the 0..4 table row.
pub(crate) fn vco_table_index(hpll_vco: u8) -> Result<usize, ServiceError> {
    match hpll_vco & 7 {
        4 => Ok(0),
        0 => Ok(1),
        1 => Ok(2),
        2 => Ok(3),
        _ => Err(ServiceError::HardwareError),
    }
}

// ---------------------------------------------------------------------------
// Host bridge PCI config (00:00.0)
// ---------------------------------------------------------------------------

register_bitfields![u8,
    /// TPM locality-0 access register (0xfed4_0000, 8-bit).
    pub TpmAccess [
        VALID OFFSET(7) NUMBITS(1) []
    ],
    /// Extended SMRAM Control (PCI 00:00.0 offset 0x9e, 8-bit).
    pub Esmramc [
        T_EN OFFSET(0) NUMBITS(1) [],
        TSEG_SZ OFFSET(1) NUMBITS(2) [
            Size1M = 0,
            Size2M = 1,
            Size8M = 2
        ]
    ],
    /// JEDEC / DDR reset control (PCI 00:00.0 offset 0xf0, 8-bit).
    pub JedecControl [
        DDR_RESET OFFSET(2) NUMBITS(1) []
    ]
];

register_bitfields![u16,
    /// GMCH Graphics Control (PCI 00:00.0 offset 0x52, 16-bit).
    pub Ggc [
        IVD OFFSET(1) NUMBITS(1) [],
        GMS OFFSET(4) NUMBITS(4) [],
        GGMS OFFSET(8) NUMBITS(4) []
    ]
];

register_bitfields![u32,
    /// Device Enable (PCI 00:00.0 offset 0x54, 32-bit).
    pub Deven [
        HOST OFFSET(0) NUMBITS(1) [],
        PEG OFFSET(1) NUMBITS(1) [],
        IGD OFFSET(3) NUMBITS(1) [],
        IGD_SECONDARY OFFSET(4) NUMBITS(1) [],
        ME OFFSET(6) NUMBITS(4) [],
        D4F0 OFFSET(14) NUMBITS(1) []
    ],
    /// Capability Identifier 0 low dword (PCI 00:00.0 offset 0xe0, 32-bit).
    pub Capid0 [
        MAX_FSB OFFSET(28) NUMBITS(2) [],
        MAX_DDR3 OFFSET(30) NUMBITS(2) []
    ],
    /// Capability Identifier 0 high dword (PCI 00:00.0 offset 0xe4, 32-bit).
    pub CapidHigh [
        IGD_DISABLED OFFSET(1) NUMBITS(1) [],
        TXT_DISABLED OFFSET(5) NUMBITS(1) [],
        RECLAIM_DISABLED OFFSET(15) NUMBITS(1) [],
        VTD_DISABLED OFFSET(16) NUMBITS(1) []
    ]
];

pci_type0_config! {
    /// GM45 host bridge register layout (PCI 00:00.0).
    pub struct Gm45HostBridgePciConfig {
        (0x40 => pub epbar_lo: MmioReadWrite<u32>),
        (0x44 => pub epbar_hi: MmioReadWrite<u32>),
        (0x48 => pub mchbar_lo: MmioReadWrite<u32>),
        (0x4c => pub mchbar_hi: MmioReadWrite<u32>),
        (0x50 => _reserved_hb0),
        (0x52 => pub ggc: MmioReadWrite<u16, Ggc::Register>),
        (0x54 => pub deven: MmioReadWrite<u32, Deven::Register>),
        (0x58 => _reserved_hb1),
        (0x68 => pub dmibar_lo: MmioReadWrite<u32>),
        (0x6c => pub dmibar_hi: MmioReadWrite<u32>),
        (0x70 => _reserved_hb2),
        (0x78 => pub pmbase: MmioReadWrite<u16>),
        (0x7a => _reserved_hb3),
        (0x90 => pub pam: [MmioReadWrite<u8>; 7]),
        (0x97 => _reserved_hb4),
        (0x98 => pub remap_base: MmioReadWrite<u16>),
        (0x9a => pub remap_limit: MmioReadWrite<u16>),
        (0x9c => _reserved_hb4a),
        (0x9d => pub smram: MmioReadWrite<u8>),
        (0x9e => pub esmramc: MmioReadWrite<u8, Esmramc::Register>),
        (0x9f => _reserved_hb5),
        (0xa0 => pub tom: MmioReadWrite<u16>),
        (0xa2 => pub touud: MmioReadWrite<u16>),
        (0xa4 => _reserved_hb6),
        (0xb0 => pub tolud: MmioReadWrite<u16>),
        (0xb2 => _reserved_hb7),
        (0xe0 => pub capid0: MmioReadWrite<u32, Capid0::Register>),
        (0xe4 => pub capid_high: MmioReadWrite<u32, CapidHigh::Register>),
        (0xe8 => _reserved_hb8: [u8; 8]),
        (0xf0 => pub jedec_control: MmioReadWrite<u8, JedecControl::Register>),
        (0xf1 => @END),
    }
}

// ---------------------------------------------------------------------------
// MCHBAR bitfields and typed window (16 KiB)
// ---------------------------------------------------------------------------

register_bitfields![u16,
    /// SDVO control (MCHBAR 0x0040, 16-bit).
    pub SdvoCtl [
        ENABLED OFFSET(8) NUMBITS(1) []
    ],
    /// Low half of CLKCFG (MCHBAR 0x0c00, 16-bit) used by post-DRAM PM.
    pub ClkCfgLow [
        NO_SLFM OFFSET(7) NUMBITS(1) [],
        SLFM OFFSET(14) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// DRAM Controller Control (MCHBAR 0x0200, 32-bit).
    pub Dcc [
        INTERLEAVED OFFSET(1) NUMBITS(1) [],
        CHANXOR_EN OFFSET(9) NUMBITS(1) [],
        NO_CHANXOR OFFSET(10) NUMBITS(1) [],
        COMMAND OFFSET(16) NUMBITS(3) [
            Nop = 1,
            Mrs = 3,
            Emrs = 4,
            Zq = 5,
            Normal = 7
        ],
        INITIALIZED OFFSET(19) NUMBITS(1) [],
        EREG OFFSET(21) NUMBITS(2) []
    ],
    /// Clock Configuration (MCHBAR 0x0c00, 32-bit).
    pub ClkCfg [
        FSB OFFSET(0) NUMBITS(3) [],
        UPDATE OFFSET(3) NUMBITS(1) [],
        MEMCLK OFFSET(4) NUMBITS(3) [],
        MEMCLK_UPDATE OFFSET(12) NUMBITS(1) [],
        UPPER_GATE OFFSET(17) NUMBITS(1) [],
        POWER_UP OFFSET(21) NUMBITS(2) []
    ],
    /// Power Management Status (MCHBAR 0x0f14, 32-bit, W1C).
    pub PmStatus [
        SELF_REFRESH OFFSET(0) NUMBITS(1) [],
        WARM_RESET OFFSET(1) NUMBITS(1) []
    ],
    /// RCOMP Control (MCHBAR 0x0400, 32-bit).
    pub RcompCtrl [
        START OFFSET(0) NUMBITS(1) [],
        COMPLETE OFFSET(1) NUMBITS(1) [],
        ENABLE OFFSET(2) NUMBITS(1) [],
        PULSE OFFSET(3) NUMBITS(1) [],
        MODE_LO OFFSET(4) NUMBITS(2) [],
        CHANNEL OFFSET(12) NUMBITS(1) [],
        GROUP OFFSET(13) NUMBITS(3) [],
        MODE_HI OFFSET(16) NUMBITS(2) [],
        TOP_BITS OFFSET(30) NUMBITS(2) []
    ],
    /// RCOMP Status (MCHBAR 0x0530, 32-bit).
    pub RcompStatus [
        STATE OFFSET(0) NUMBITS(3) []
    ],
    /// RCOMP Index (MCHBAR 0x0518, 32-bit).
    pub RcompIndex [
        PULL_DOWN OFFSET(16) NUMBITS(7) [],
        PULL_UP OFFSET(24) NUMBITS(7) []
    ],
    /// RCOMP ODT (MCHBAR 0x04d0, 32-bit).
    pub RcompOdt [
        LO OFFSET(0) NUMBITS(3) [],
        HI OFFSET(3) NUMBITS(3) []
    ],
    /// DRAM Control (MCHBAR 0x1434, 32-bit).
    pub DramCtrl [
        DDR3_MODE OFFSET(0) NUMBITS(2) [],
        CKE OFFSET(6) NUMBITS(1) [],
        INIT_DONE OFFSET(9) NUMBITS(1) [],
        RESET OFFSET(10) NUMBITS(1) []
    ],
    /// Channel DRAM Control 0 (MCHBAR Cx1230, 32-bit).
    pub Drc0 [
        REFRESH OFFSET(8) NUMBITS(3) [],
        RANKS OFFSET(24) NUMBITS(4) []
    ],
    /// Channel DRAM Control 1 (MCHBAR Cx1234, 32-bit).
    pub Drc1 [
        PTR_RESET OFFSET(6) NUMBITS(1) [],
        CKE_CTL OFFSET(11) NUMBITS(2) [],
        NOT_POPULATED OFFSET(16) NUMBITS(4) [],
        POST_MAP_MODE OFFSET(24) NUMBITS(8) []
    ],
    /// Channel DRAM Control 2 (MCHBAR Cx1238, 32-bit).
    pub Drc2 [
        DDR3_1067 OFFSET(0) NUMBITS(1) [],
        SELF_REF_EN OFFSET(12) NUMBITS(1) [],
        NOT_POPULATED OFFSET(24) NUMBITS(4) []
    ],
    /// Channel DRAM Timing 0 (MCHBAR Cx1210, 32-bit).
    pub Drt0 [
        F0 OFFSET(0) NUMBITS(3) [],
        F5 OFFSET(5) NUMBITS(3) [],
        CAS_LO OFFSET(10) NUMBITS(4) [],
        CAS_HI OFFSET(15) NUMBITS(3) [],
        TWL_PLUS_8 OFFSET(20) NUMBITS(5) [],
        TWL_TWR OFFSET(26) NUMBITS(5) []
    ],
    /// Channel DRAM Timing 1 (MCHBAR Cx1214, 32-bit).
    pub Drt1 [
        TRP OFFSET(0) NUMBITS(3) [],
        TRCD OFFSET(5) NUMBITS(3) [],
        TRRD OFFSET(10) NUMBITS(3) [],
        BANKS_EN OFFSET(15) NUMBITS(1) [],
        TRAS OFFSET(21) NUMBITS(5) [],
        MODE OFFSET(28) NUMBITS(2) []
    ],
    /// Channel DRAM Timing 2 (MCHBAR Cx1218, 32-bit).
    pub Drt2 [
        F0 OFFSET(0) NUMBITS(5) [],
        F6 OFFSET(6) NUMBITS(4) [],
        F12 OFFSET(12) NUMBITS(3) [],
        TFAW OFFSET(17) NUMBITS(5) []
    ],
    /// Channel DRAM Timing 3 (MCHBAR Cx121c, 32-bit).
    pub Drt3 [
        TWL OFFSET(0) NUMBITS(3) [],
        REC_COARSE OFFSET(7) NUMBITS(4) [],
        TRFC OFFSET(13) NUMBITS(8) [],
        CAS_M3 OFFSET(23) NUMBITS(3) [],
        F26 OFFSET(26) NUMBITS(2) [],
        F28 OFFSET(28) NUMBITS(2) []
    ],
    /// Channel DRAM Timing 4 (MCHBAR Cx1220, 32-bit).
    pub Drt4 [
        F0 OFFSET(0) NUMBITS(9) [],
        F10 OFFSET(10) NUMBITS(6) [],
        F17 OFFSET(17) NUMBITS(10) [],
        F27 OFFSET(27) NUMBITS(5) []
    ],
    /// Channel DRAM Timing 5 (MCHBAR Cx1224, 32-bit).
    pub Drt5 [
        F0 OFFSET(0) NUMBITS(4) [],
        CAS_M2 OFFSET(4) NUMBITS(4) [],
        F12 OFFSET(12) NUMBITS(9) [],
        CAS_P6 OFFSET(22) NUMBITS(4) [],
        F28 OFFSET(28) NUMBITS(4) []
    ],
    /// Channel DRAM Timing 6 (MCHBAR Cx1228, 32-bit).
    pub Drt6 [
        EN OFFSET(2) NUMBITS(1) [],
        ZQ_PULSE OFFSET(3) NUMBITS(1) [],
        HI OFFSET(16) NUMBITS(16) []
    ],
    /// Channel ODT Low (MCHBAR Cx1248, 32-bit).
    pub OdtLow [
        F0 OFFSET(0) NUMBITS(3) [],
        F4 OFFSET(4) NUMBITS(3) [],
        F12 OFFSET(12) NUMBITS(3) [],
        F22 OFFSET(22) NUMBITS(2) [],
        F28 OFFSET(28) NUMBITS(3) []
    ],
    /// Channel ODT High (MCHBAR Cx124c, 32-bit).
    pub OdtHigh [
        F0 OFFSET(0) NUMBITS(4) [],
        F4 OFFSET(4) NUMBITS(4) [],
        F8 OFFSET(8) NUMBITS(4) [],
        F12 OFFSET(12) NUMBITS(4) [],
        F16 OFFSET(16) NUMBITS(3) [],
        F20 OFFSET(20) NUMBITS(2) [],
        F29 OFFSET(29) NUMBITS(2) []
    ],
    /// Channel Read Lane (MCHBAR Cx14b0..0x14cc, 32-bit).
    pub ReadLane [
        BIT8 OFFSET(8) NUMBITS(1) [],
        MUX OFFSET(11) NUMBITS(3) [],
        P OFFSET(16) NUMBITS(3) [],
        T OFFSET(20) NUMBITS(4) [],
        TRAINED_EN OFFSET(25) NUMBITS(2) [],
        INIT_BIT OFFSET(27) NUMBITS(1) [],
        DQS_LEVEL OFFSET(30) NUMBITS(1) []
    ],
    /// Channel Write Group (MCHBAR Cx1470..0x147c, 32-bit).
    pub WriteGroup [
        SEED_F OFFSET(2) NUMBITS(2) [],
        SEED_P OFFSET(8) NUMBITS(3) [],
        SEED_T OFFSET(12) NUMBITS(4) [],
        D OFFSET(16) NUMBITS(2) [],
        F OFFSET(18) NUMBITS(2) [],
        P OFFSET(24) NUMBITS(3) [],
        T OFFSET(28) NUMBITS(4) []
    ],
    /// Channel Receive-Enable Group (MCHBAR Cx14a0..0x14ac, 32-bit).
    pub RecGroup [
        LO_LANE OFFSET(0) NUMBITS(2) [],
        BIT8 OFFSET(8) NUMBITS(1) [],
        HI_LANE OFFSET(16) NUMBITS(2) [],
        PRE OFFSET(20) NUMBITS(2) [],
        PH OFFSET(22) NUMBITS(2) [],
        P OFFSET(24) NUMBITS(3) [],
        T OFFSET(28) NUMBITS(4) []
    ],
    /// Write pointer control (MCHBAR 0x14f0 / 0x15f0, 32-bit).
    pub WritePointer [
        RESET OFFSET(9) NUMBITS(1) [],
        ENABLE OFFSET(10) NUMBITS(1) []
    ],
    /// Receive-enable calibration gate (MCHBAR 0x12a4 / 0x13a4, 32-bit).
    pub ReceiveEnable [
        ENABLE OFFSET(31) NUMBITS(1) []
    ]
];

// Registers the reference code only writes, without naming them or their bits:
// `BITn` is the single bit n and `Fn` the field that starts at bit n.
register_bitfields![u8,
    /// MCHBAR 0x0f10, 8-bit.
    pub IgdGate [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT1 OFFSET(1) NUMBITS(1) [],
        BIT5 OFFSET(5) NUMBITS(1) [],
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
    /// Low byte of `PmC14` (MCHBAR 0x0c14, 8-bit).
    pub PegGate [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT5 OFFSET(5) NUMBITS(1) []
    ],
    /// MCHBAR 0x0075, 8-bit.
    pub PmFsb1 [
        F0 OFFSET(0) NUMBITS(1) [],
        BIT1 OFFSET(1) NUMBITS(1) [],
        F2 OFFSET(2) NUMBITS(4) [],
        BIT6 OFFSET(6) NUMBITS(1) [],
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
    /// MCHBAR 0x0077, 8-bit.
    pub PmFsb2 [
        F0 OFFSET(0) NUMBITS(2) [],
        BIT2 OFFSET(2) NUMBITS(1) [],
        BIT4 OFFSET(4) NUMBITS(1) []
    ],
    /// MCHBAR 0x00d0, 8-bit.
    pub PmMisc2 [
        BIT1 OFFSET(1) NUMBITS(1) []
    ],
    /// MCHBAR 0x0b00, 8-bit.
    pub PmB00 [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
    /// MCHBAR 0x0bd8, 8-bit.
    pub PmBd8 [
        F2 OFFSET(2) NUMBITS(2) []
    ],
    /// Read FIFO control of write training (MCHBAR 0x0078, 8-bit).
    pub TrainingReadCtrl [
        BIT0 OFFSET(0) NUMBITS(1) []
    ],
    /// MCHBAR 0x0234, 8-bit.
    pub Misc3 [
        BIT3 OFFSET(3) NUMBITS(1) []
    ],
    /// RCOMP seed control, 4 bytes below its seed (8-bit).
    pub RcompSeedCtl [
        F0 OFFSET(0) NUMBITS(4) []
    ],
    /// Channel write latency (MCHBAR Cx1268, 8-bit).
    pub TwlMisc [
        TWL OFFSET(0) NUMBITS(4) []
    ],
    /// MCHBAR Cx12a0, 8-bit.
    pub OdtMisc [
        F0 OFFSET(0) NUMBITS(4) []
    ]
];

register_bitfields![u16,
    /// MCHBAR 0x0048, 16-bit.
    pub PmArb2 [
        F2 OFFSET(2) NUMBITS(8) []
    ],
    /// MCHBAR 0x0c14, 16-bit.
    pub PmC14 [
        BIT1 OFFSET(1) NUMBITS(1) []
    ],
    /// MCHBAR 0x0c16, 16-bit.
    pub PmC16 [
        F0 OFFSET(0) NUMBITS(7) [],
        F12 OFFSET(12) NUMBITS(2) []
    ],
    /// MCHBAR 0x0ffc, 16-bit.
    pub PmFfc [
        F0 OFFSET(0) NUMBITS(4) [],
        B3_IOMMU_WORKAROUND OFFSET(4) NUMBITS(1) [],
        F5 OFFSET(5) NUMBITS(6) []
    ],
    /// MCHBAR 0x0c60, 16-bit.
    pub ClkGate2 [
        BIT15 OFFSET(15) NUMBITS(1) []
    ],
    /// MCHBAR 0x1190, 16-bit.
    pub Gm49Ctrl [
        BIT14 OFFSET(14) NUMBITS(1) [],
        BIT15 OFFSET(15) NUMBITS(1) []
    ],
    /// MCHBAR 0x119e, 16-bit.
    pub IgdIndex [
        BIT12 OFFSET(12) NUMBITS(1) [],
        F13 OFFSET(13) NUMBITS(3) []
    ],
    /// MCHBAR 0x11c0, 16-bit.
    pub IgdCtrl [
        F8 OFFSET(8) NUMBITS(8) []
    ]
];

register_bitfields![u32,
    /// DMA remapping unit base (MCHBAR 0x0010..0x0028, 32-bit).
    pub RemapBar [
        ENABLE OFFSET(0) NUMBITS(1) [],
        BASE OFFSET(12) NUMBITS(20) []
    ],
    /// MCHBAR 0x0040, 32-bit.
    pub PmArb0 [
        JEDEC_GATE OFFSET(1) NUMBITS(1) [],
        BIT9 OFFSET(9) NUMBITS(1) [],
        BIT12 OFFSET(12) NUMBITS(1) [],
        BIT13 OFFSET(13) NUMBITS(1) [],
        BIT19 OFFSET(19) NUMBITS(1) [],
        BIT21 OFFSET(21) NUMBITS(1) [],
        F24 OFFSET(24) NUMBITS(6) []
    ],
    /// MCHBAR 0x0044, 32-bit.
    pub PmArb1 [
        F4 OFFSET(4) NUMBITS(2) [],
        BIT21 OFFSET(21) NUMBITS(1) [],
        F24 OFFSET(24) NUMBITS(2) [],
        BIT26 OFFSET(26) NUMBITS(1) [],
        BIT30 OFFSET(30) NUMBITS(1) [],
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// MCHBAR 0x0070, 32-bit.
    pub PmFsb0 [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT3 OFFSET(3) NUMBITS(1) [],
        BIT16 OFFSET(16) NUMBITS(1) [],
        F21 OFFSET(21) NUMBITS(2) [],
        BIT25 OFFSET(25) NUMBITS(1) [],
        BIT28 OFFSET(28) NUMBITS(1) [],
        BIT29 OFFSET(29) NUMBITS(1) [],
        BIT30 OFFSET(30) NUMBITS(1) []
    ],
    /// MCHBAR 0x0090, 32-bit.
    pub PmMisc0 [
        F0 OFFSET(0) NUMBITS(3) [],
        F4 OFFSET(4) NUMBITS(3) [],
        BIT8 OFFSET(8) NUMBITS(1) []
    ],
    /// MCHBAR 0x0094, 32-bit.
    pub PmMisc1 [
        IOMMU_FINAL OFFSET(3) NUMBITS(1) [],
        BIT11 OFFSET(11) NUMBITS(1) [],
        BIT21 OFFSET(21) NUMBITS(1) [],
        F22 OFFSET(22) NUMBITS(2) [],
        BIT29 OFFSET(29) NUMBITS(1) []
    ],
    /// MCHBAR 0x0f80, 32-bit.
    pub PmF80 [
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// MCHBAR 0x0fc0, 32-bit.
    pub PmFc0 [
        BIT11 OFFSET(11) NUMBITS(1) [],
        F25 OFFSET(25) NUMBITS(2) []
    ],
    /// MCHBAR 0x0218, 32-bit.
    pub Misc0 [
        WRITE_TRAINING OFFSET(4) NUMBITS(1) [],
        F10 OFFSET(10) NUMBITS(2) [],
        F22 OFFSET(22) NUMBITS(2) [],
        F25 OFFSET(25) NUMBITS(3) [],
        F29 OFFSET(29) NUMBITS(3) []
    ],
    /// MCHBAR 0x0220, 32-bit.
    pub Misc1 [
        F16 OFFSET(16) NUMBITS(3) [],
        BIT21 OFFSET(21) NUMBITS(1) [],
        WRITE_TRAINING OFFSET(28) NUMBITS(4) []
    ],
    /// MCHBAR 0x0224, 32-bit.
    pub Misc2 [
        F8 OFFSET(8) NUMBITS(3) []
    ],
    /// MCHBAR 0x0230, 32-bit.
    pub JedecSetup [
        F1 OFFSET(1) NUMBITS(2) [],
        BIT15 OFFSET(15) NUMBITS(1) [],
        BIT19 OFFSET(19) NUMBITS(1) []
    ],
    /// Channel JEDEC setup (MCHBAR 0x0238 / 0x023c, 32-bit).
    pub JedecCh [
        F8 OFFSET(8) NUMBITS(3) [],
        F11 OFFSET(11) NUMBITS(3) [],
        F14 OFFSET(14) NUMBITS(3) [],
        F17 OFFSET(17) NUMBITS(3) [],
        F20 OFFSET(20) NUMBITS(3) [],
        BIT23 OFFSET(23) NUMBITS(1) [],
        F24 OFFSET(24) NUMBITS(2) [],
        BIT26 OFFSET(26) NUMBITS(1) []
    ],
    /// MCHBAR 0x0404, 32-bit.
    pub RcompIo [
        F20 OFFSET(20) NUMBITS(4) []
    ],
    /// MCHBAR 0x040c, 32-bit.
    pub RcompCfg [
        BIT6 OFFSET(6) NUMBITS(1) [],
        BIT19 OFFSET(19) NUMBITS(1) [],
        BIT23 OFFSET(23) NUMBITS(1) []
    ],
    /// MCHBAR 0x0410, 32-bit.
    pub RcompIo2 [
        F28 OFFSET(28) NUMBITS(3) []
    ],
    /// MCHBAR 0x0418, 32-bit.
    pub RcompCfg2 [
        BIT17 OFFSET(17) NUMBITS(1) []
    ],
    /// MCHBAR 0x041c, 32-bit.
    pub RcompCfg3 [
        F0 OFFSET(0) NUMBITS(3) [],
        BIT3 OFFSET(3) NUMBITS(1) [],
        F4 OFFSET(4) NUMBITS(3) [],
        BIT7 OFFSET(7) NUMBITS(1) []
    ],
    /// MCHBAR 0x0b14, 32-bit.
    pub QuadcoreCtrl [
        F16 OFFSET(16) NUMBITS(6) [],
        F23 OFFSET(23) NUMBITS(7) [],
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// MCHBAR 0x0c48, 32-bit.
    pub ClkGate [
        BIT15 OFFSET(15) NUMBITS(1) [],
        F24 OFFSET(24) NUMBITS(6) []
    ],
    /// MCHBAR 0x11d4, 32-bit.
    pub FsbThermalCtrl [
        F0 OFFSET(0) NUMBITS(5) []
    ],
    /// Thermal sensor control 0 (MCHBAR 0x1010 / 0x1050, 32-bit).
    pub ThermCtrl0 [
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// Channel DRAM rank attributes (MCHBAR Cx1208, 32-bit).
    pub Dra [
        PAGES OFFSET(0) NUMBITS(16) [],
        BANKS OFFSET(16) NUMBITS(11) []
    ],
    /// Channel DRAM clock disable (MCHBAR Cx120c, 32-bit).
    pub DclkDis [
        F0 OFFSET(0) NUMBITS(2) []
    ],
    /// Channel read delay (MCHBAR Cx1260, 32-bit).
    pub TrdMisc [
        TRD OFFSET(0) NUMBITS(5) [],
        BIT24 OFFSET(24) NUMBITS(1) []
    ],
    /// Channel thermal control (MCHBAR Cx1274, 32-bit).
    pub ThermalCtrl [
        BIT31 OFFSET(31) NUMBITS(1) []
    ],
    /// Channel thermal configuration (MCHBAR Cx1290 / Cx12b4, 32-bit).
    pub ThermalCfg [
        F0 OFFSET(0) NUMBITS(3) [],
        F16 OFFSET(16) NUMBITS(16) []
    ],
    /// MCHBAR 0x1400, 32-bit.
    pub Io0 [
        BIT9 OFFSET(9) NUMBITS(1) [],
        F13 OFFSET(13) NUMBITS(2) []
    ],
    /// MCHBAR 0x140c, 32-bit.
    pub Io1 [
        F0 OFFSET(0) NUMBITS(8) [],
        BIT11 OFFSET(11) NUMBITS(1) [],
        BIT12 OFFSET(12) NUMBITS(1) [],
        BIT16 OFFSET(16) NUMBITS(1) [],
        BIT18 OFFSET(18) NUMBITS(1) [],
        BIT27 OFFSET(27) NUMBITS(1) [],
        F28 OFFSET(28) NUMBITS(4) []
    ],
    /// MCHBAR 0x1414, 32-bit.
    pub Io2 [
        F11 OFFSET(11) NUMBITS(3) [],
        F16 OFFSET(16) NUMBITS(4) [],
        BIT20 OFFSET(20) NUMBITS(1) [],
        F24 OFFSET(24) NUMBITS(4) []
    ],
    /// MCHBAR 0x1418 / 0x141c, 32-bit.
    pub Io3 [
        BIT3 OFFSET(3) NUMBITS(1) [],
        BIT11 OFFSET(11) NUMBITS(1) [],
        BIT19 OFFSET(19) NUMBITS(1) [],
        BIT27 OFFSET(27) NUMBITS(1) []
    ],
    /// MCHBAR 0x1428, 32-bit.
    pub Io5 [
        BIT14 OFFSET(14) NUMBITS(1) []
    ],
    /// MCHBAR 0x142c, 32-bit.
    pub Io6 [
        F0 OFFSET(0) NUMBITS(4) [],
        F8 OFFSET(8) NUMBITS(4) [],
        F20 OFFSET(20) NUMBITS(3) [],
        F24 OFFSET(24) NUMBITS(4) []
    ],
    /// MCHBAR 0x1440, 32-bit.
    pub Io7 [
        BIT0 OFFSET(0) NUMBITS(1) []
    ]
];

/// Where the DMA remapping units are mapped: `post_dram_iommu` programs these
/// bases and the DMAR table reports them.
pub(crate) mod remap {
    /// HD Audio (00:1b.0).
    pub(crate) const VC1: u32 = 0xfed9_0000;
    /// Graphics (00:02.0-1).
    pub(crate) const GFX: u32 = 0xfed9_1000;
    /// Management Engine (00:03.0-3).
    pub(crate) const ME: u32 = 0xfed9_2000;
    /// Every other DMA source.
    pub(crate) const VC0: u32 = 0xfed9_3000;
}

/// Bounded 16 KiB GM45 MCHBAR accessor with typed register descriptors.
#[derive(Clone, Copy)]
pub(crate) struct MchBar(MmioWindow);

impl MchBar {
    /// # Safety
    /// `base` must point to the mapped 16 KiB GM45 MCHBAR MMIO aperture.
    pub(crate) const unsafe fn new(base: u64) -> Self {
        // SAFETY: forwarded from caller.
        Self(unsafe { MmioWindow::new(base as usize, 0x4000) })
    }

    #[inline]
    pub(crate) fn reg<T: fstart_core::mmio::MmioPrimitive, R: tock_registers::RegisterLongName>(
        self,
        reg: BarReg<T, R>,
    ) -> MmioRegister<T, R> {
        self.0.reg(reg)
    }

    // Singleton MCHBAR registers.
    pub(crate) const IOMMU_ME: BarReg<u32, RemapBar::Register> = BarReg::new(0x0010);
    pub(crate) const IOMMU_GFX: BarReg<u32, RemapBar::Register> = BarReg::new(0x0018);
    pub(crate) const IOMMU_VC0: BarReg<u32, RemapBar::Register> = BarReg::new(0x0020);
    pub(crate) const IOMMU_VC1: BarReg<u32, RemapBar::Register> = BarReg::new(0x0028);
    pub(crate) const SDVO_CTL: BarReg<u16, SdvoCtl::Register> = BarReg::new(0x0040);
    pub(crate) const PM_ARB0: BarReg<u32, PmArb0::Register> = BarReg::new(0x0040);
    pub(crate) const PM_ARB1: BarReg<u32, PmArb1::Register> = BarReg::new(0x0044);
    pub(crate) const PM_ARB2: BarReg<u16, PmArb2::Register> = BarReg::new(0x0048);
    pub(crate) const PM_FSB0: BarReg<u32, PmFsb0::Register> = BarReg::new(0x0070);
    pub(crate) const PM_FSB1: BarReg<u8, PmFsb1::Register> = BarReg::new(0x0075);
    pub(crate) const PM_FSB2: BarReg<u8, PmFsb2::Register> = BarReg::new(0x0077);
    pub(crate) const TRAINING_READ_CTRL: BarReg<u8, TrainingReadCtrl::Register> =
        BarReg::new(0x0078);
    pub(crate) const PM_MISC0: BarReg<u32, PmMisc0::Register> = BarReg::new(0x0090);
    pub(crate) const PM_MISC1: BarReg<u32, PmMisc1::Register> = BarReg::new(0x0094);
    pub(crate) const PM_MISC2: BarReg<u8, PmMisc2::Register> = BarReg::new(0x00d0);
    pub(crate) const DCC: BarReg<u32, Dcc::Register> = BarReg::new(0x0200);
    pub(crate) const CROSSING0: BarReg<u32> = BarReg::new(0x0208);
    pub(crate) const CROSSING1: BarReg<u32> = BarReg::new(0x020c);
    pub(crate) const CROSSING2: BarReg<u32> = BarReg::new(0x0210);
    pub(crate) const MISC0: BarReg<u32, Misc0::Register> = BarReg::new(0x0218);
    pub(crate) const MISC1: BarReg<u32, Misc1::Register> = BarReg::new(0x0220);
    pub(crate) const MISC2: BarReg<u32, Misc2::Register> = BarReg::new(0x0224);
    pub(crate) const JEDEC_SETUP: BarReg<u32, JedecSetup::Register> = BarReg::new(0x0230);
    pub(crate) const MISC3: BarReg<u8, Misc3::Register> = BarReg::new(0x0234);
    pub(crate) const JEDEC_CH0: BarReg<u32, JedecCh::Register> = BarReg::new(0x0238);
    pub(crate) const JEDEC_CH1: BarReg<u32, JedecCh::Register> = BarReg::new(0x023c);
    pub(crate) const RCOMP_CTRL: BarReg<u32, RcompCtrl::Register> = BarReg::new(0x0400);
    pub(crate) const RCOMP_IO: BarReg<u32, RcompIo::Register> = BarReg::new(0x0404);
    pub(crate) const RCOMP_CFG: BarReg<u32, RcompCfg::Register> = BarReg::new(0x040c);
    pub(crate) const RCOMP_IO2: BarReg<u32, RcompIo2::Register> = BarReg::new(0x0410);
    pub(crate) const RCOMP_CFG2: BarReg<u32, RcompCfg2::Register> = BarReg::new(0x0418);
    pub(crate) const RCOMP_CFG3: BarReg<u32, RcompCfg3::Register> = BarReg::new(0x041c);
    pub(crate) const RCOMP_ODT: BarReg<u32, RcompOdt::Register> = BarReg::new(0x04d0);
    pub(crate) const RCOMP_INDEX: BarReg<u32, RcompIndex::Register> = BarReg::new(0x0518);
    pub(crate) const RCOMP_STATUS: BarReg<u32, RcompStatus::Register> = BarReg::new(0x0530);
    pub(crate) const PM_B00: BarReg<u8, PmB00::Register> = BarReg::new(0x0b00);
    pub(crate) const QUADCORE_CTRL: BarReg<u32, QuadcoreCtrl::Register> = BarReg::new(0x0b14);
    pub(crate) const HSYNC: BarReg<u8> = BarReg::new(0x0bd3);
    pub(crate) const VSYNC: BarReg<u8> = BarReg::new(0x0bd4);
    pub(crate) const PM_BD8: BarReg<u8, PmBd8::Register> = BarReg::new(0x0bd8);
    pub(crate) const CLKCFG: BarReg<u32, ClkCfg::Register> = BarReg::new(0x0c00);
    pub(crate) const CLKCFG_LOW: BarReg<u16, ClkCfgLow::Register> = BarReg::new(0x0c00);
    pub(crate) const HPLL_VCO: BarReg<u8> = BarReg::new(0x0c0f);
    pub(crate) const PEG_GATE: BarReg<u8, PegGate::Register> = BarReg::new(0x0c14);
    pub(crate) const PM_C14: BarReg<u16, PmC14::Register> = BarReg::new(0x0c14);
    pub(crate) const PM_C16: BarReg<u16, PmC16::Register> = BarReg::new(0x0c16);
    pub(crate) const SCRATCHPAD: BarReg<u16> = BarReg::new(0x0c1c);
    pub(crate) const PM_C20: BarReg<u16> = BarReg::new(0x0c20);
    pub(crate) const PM_C38: BarReg<u16> = BarReg::new(0x0c38);
    pub(crate) const PM_C3A: BarReg<u16> = BarReg::new(0x0c3a);
    pub(crate) const CLK_GATE: BarReg<u32, ClkGate::Register> = BarReg::new(0x0c48);
    pub(crate) const CLK_GATE2: BarReg<u16, ClkGate2::Register> = BarReg::new(0x0c60);
    pub(crate) const PM_F00: BarReg<u32> = BarReg::new(0x0f00);
    pub(crate) const PM_F04: BarReg<u32> = BarReg::new(0x0f04);
    pub(crate) const PM_F08: BarReg<u16> = BarReg::new(0x0f08);
    pub(crate) const PM_F0C: BarReg<u16> = BarReg::new(0x0f0c);
    pub(crate) const IGD_GATE: BarReg<u8, IgdGate::Register> = BarReg::new(0x0f10);
    pub(crate) const PM_STATUS: BarReg<u32, PmStatus::Register> = BarReg::new(0x0f14);
    pub(crate) const PM_F60: BarReg<u32> = BarReg::new(0x0f60);
    pub(crate) const PM_F80: BarReg<u32, PmF80::Register> = BarReg::new(0x0f80);
    pub(crate) const PM_FB0: BarReg<u8> = BarReg::new(0x0fb0);
    pub(crate) const PM_FB8: BarReg<u8> = BarReg::new(0x0fb8);
    pub(crate) const PM_FC0: BarReg<u32, PmFc0::Register> = BarReg::new(0x0fc0);
    pub(crate) const PM_FFC: BarReg<u16, PmFfc::Register> = BarReg::new(0x0ffc);
    pub(crate) const THERM_1070: BarReg<u8> = BarReg::new(0x1070);
    pub(crate) const THERM_1080: BarReg<u8> = BarReg::new(0x1080);

    /// Indexed thermal sensor block (0 => 0x1000, 1 => 0x1040).
    pub(crate) const fn therm_base(sensor: usize) -> u32 {
        assert!(sensor < 2);
        0x1000 + (sensor as u32) * 0x40
    }
    pub(crate) const fn therm_cfg1(sensor: usize) -> BarReg<u8> {
        BarReg::new(Self::therm_base(sensor) + 0x01)
    }
    pub(crate) const fn therm_cfg2(sensor: usize) -> BarReg<u8> {
        BarReg::new(Self::therm_base(sensor) + 0x02)
    }
    pub(crate) const fn therm_cfg7(sensor: usize) -> BarReg<u8> {
        BarReg::new(Self::therm_base(sensor) + 0x07)
    }
    pub(crate) const fn therm_ctrl0(sensor: usize) -> BarReg<u32, ThermCtrl0::Register> {
        BarReg::new(Self::therm_base(sensor) + 0x10)
    }
    pub(crate) const fn therm_ctrl1(sensor: usize) -> BarReg<u32> {
        BarReg::new(Self::therm_base(sensor) + 0x14)
    }
    pub(crate) const fn therm_misc(sensor: usize) -> BarReg<u8> {
        BarReg::new(Self::therm_base(sensor) + 0x1c)
    }
    pub(crate) const GM49_CTRL: BarReg<u16, Gm49Ctrl::Register> = BarReg::new(0x1190);
    pub(crate) const IGD_INDEX: BarReg<u16, IgdIndex::Register> = BarReg::new(0x119e);
    pub(crate) const THERMAL_CTRL: BarReg<u32> = BarReg::new(0x11b0);
    pub(crate) const IGD_CTRL: BarReg<u16, IgdCtrl::Register> = BarReg::new(0x11c0);
    pub(crate) const FSB_THERMAL: BarReg<u32> = BarReg::new(0x11d0);
    pub(crate) const FSB_THERMAL_CTRL: BarReg<u32, FsbThermalCtrl::Register> = BarReg::new(0x11d4);
    pub(crate) const IO0: BarReg<u32, Io0::Register> = BarReg::new(0x1400);
    pub(crate) const IO1: BarReg<u32, Io1::Register> = BarReg::new(0x140c);
    pub(crate) const IO2: BarReg<u32, Io2::Register> = BarReg::new(0x1414);
    pub(crate) const IO3: BarReg<u32, Io3::Register> = BarReg::new(0x1418);
    pub(crate) const IO4: BarReg<u32, Io3::Register> = BarReg::new(0x141c);
    pub(crate) const IO5: BarReg<u32, Io5::Register> = BarReg::new(0x1428);
    pub(crate) const IO6: BarReg<u32, Io6::Register> = BarReg::new(0x142c);
    pub(crate) const DRAM_CTRL: BarReg<u32, DramCtrl::Register> = BarReg::new(0x1434);
    pub(crate) const IO7: BarReg<u32, Io7::Register> = BarReg::new(0x1440);
    pub(crate) const WRITE_IO0: BarReg<u32> = BarReg::new(0x1490);
    pub(crate) const WRITE_IO1: BarReg<u32> = BarReg::new(0x1494);
    pub(crate) const WRITE_IO2: BarReg<u32> = BarReg::new(0x1590);
    pub(crate) const WRITE_IO3: BarReg<u32> = BarReg::new(0x1594);

    // Indexed per-channel register descriptors.
    pub(crate) const fn drb(ch: Channel, pair: usize) -> BarReg<u32> {
        assert!(pair < 2);
        BarReg::new(0x1200 + ch.stride() + (pair as u32) * 4)
    }
    pub(crate) const fn dra(ch: Channel) -> BarReg<u32, Dra::Register> {
        BarReg::new(0x1208 + ch.stride())
    }
    pub(crate) const fn dclkdis(ch: Channel) -> BarReg<u32, DclkDis::Register> {
        BarReg::new(0x120c + ch.stride())
    }
    pub(crate) const fn drt0(ch: Channel) -> BarReg<u32, Drt0::Register> {
        BarReg::new(0x1210 + ch.stride())
    }
    pub(crate) const fn drt1(ch: Channel) -> BarReg<u32, Drt1::Register> {
        BarReg::new(0x1214 + ch.stride())
    }
    pub(crate) const fn drt2(ch: Channel) -> BarReg<u32, Drt2::Register> {
        BarReg::new(0x1218 + ch.stride())
    }
    pub(crate) const fn drt3(ch: Channel) -> BarReg<u32, Drt3::Register> {
        BarReg::new(0x121c + ch.stride())
    }
    pub(crate) const fn drt4(ch: Channel) -> BarReg<u32, Drt4::Register> {
        BarReg::new(0x1220 + ch.stride())
    }
    pub(crate) const fn drt5(ch: Channel) -> BarReg<u32, Drt5::Register> {
        BarReg::new(0x1224 + ch.stride())
    }
    pub(crate) const fn drt6(ch: Channel) -> BarReg<u32, Drt6::Register> {
        BarReg::new(0x1228 + ch.stride())
    }
    pub(crate) const fn drc0(ch: Channel) -> BarReg<u32, Drc0::Register> {
        BarReg::new(0x1230 + ch.stride())
    }
    pub(crate) const fn drc1(ch: Channel) -> BarReg<u32, Drc1::Register> {
        BarReg::new(0x1234 + ch.stride())
    }
    pub(crate) const fn drc2(ch: Channel) -> BarReg<u32, Drc2::Register> {
        BarReg::new(0x1238 + ch.stride())
    }
    pub(crate) const fn odt_low(ch: Channel) -> BarReg<u32, OdtLow::Register> {
        BarReg::new(0x1248 + ch.stride())
    }
    pub(crate) const fn odt_high(ch: Channel) -> BarReg<u32, OdtHigh::Register> {
        BarReg::new(0x124c + ch.stride())
    }
    pub(crate) const fn post_jedec_ctrl0(ch: Channel) -> BarReg<u32> {
        BarReg::new(0x1250 + ch.stride())
    }
    pub(crate) const fn post_jedec_ctrl1(ch: Channel) -> BarReg<u32> {
        BarReg::new(0x1254 + ch.stride())
    }
    pub(crate) const fn crossing_lo(ch: Channel) -> BarReg<u32> {
        BarReg::new(0x1258 + ch.stride())
    }
    pub(crate) const fn crossing_hi(ch: Channel) -> BarReg<u32> {
        BarReg::new(0x125c + ch.stride())
    }
    pub(crate) const fn trd_misc(ch: Channel) -> BarReg<u32, TrdMisc::Register> {
        BarReg::new(0x1260 + ch.stride())
    }
    pub(crate) const fn twl_misc(ch: Channel) -> BarReg<u8, TwlMisc::Register> {
        BarReg::new(0x1268 + ch.stride())
    }
    pub(crate) const fn gate_weight(ch: Channel) -> BarReg<u32> {
        BarReg::new(0x1270 + ch.stride())
    }
    pub(crate) const fn thermal_ctrl(ch: Channel) -> BarReg<u32, ThermalCtrl::Register> {
        BarReg::new(0x1274 + ch.stride())
    }
    pub(crate) const fn thermal_word(ch: Channel, index: usize) -> BarReg<u32> {
        assert!(index < 4);
        BarReg::new(0x1278 + ch.stride() + (index as u32) * 4)
    }
    pub(crate) const fn thermal_aux(ch: Channel) -> BarReg<u32> {
        BarReg::new(0x1288 + ch.stride())
    }
    pub(crate) const fn thermal_cfg0(ch: Channel) -> BarReg<u32, ThermalCfg::Register> {
        BarReg::new(0x1290 + ch.stride())
    }
    pub(crate) const fn odt_misc(ch: Channel) -> BarReg<u8, OdtMisc::Register> {
        BarReg::new(0x12a0 + ch.stride())
    }
    pub(crate) const fn receive_enable(ch: Channel) -> BarReg<u32, ReceiveEnable::Register> {
        BarReg::new(0x12a4 + ch.stride())
    }
    pub(crate) const fn thermal_cfg1(ch: Channel) -> BarReg<u32, ThermalCfg::Register> {
        BarReg::new(0x12b4 + ch.stride())
    }
    pub(crate) const fn write_group(
        ch: Channel,
        group: usize,
    ) -> BarReg<u32, WriteGroup::Register> {
        assert!(group < 4);
        BarReg::new(0x1470 + ch.stride() + ((3 - group) as u32) * 4)
    }
    pub(crate) const fn rec_group(ch: Channel, group: usize) -> BarReg<u32, RecGroup::Register> {
        assert!(group < 4);
        BarReg::new(0x14a0 + ch.stride() + ((3 - group) as u32) * 4)
    }
    pub(crate) const fn read_lane(ch: Channel, lane: usize) -> BarReg<u32, ReadLane::Register> {
        assert!(lane < 8);
        BarReg::new(0x14b0 + ch.stride() + ((7 - lane) as u32) * 4)
    }
    pub(crate) const fn read_lane_raw(
        ch: Channel,
        index: usize,
    ) -> BarReg<u32, ReadLane::Register> {
        assert!(index < 8);
        BarReg::new(0x14b0 + ch.stride() + (index as u32) * 4)
    }
    pub(crate) const fn write_pointer(ch: Channel) -> BarReg<u32, WritePointer::Register> {
        BarReg::new(0x14f0 + ch.stride())
    }
    pub(crate) const fn rcomp_table_word(
        ch: Channel,
        group: usize,
        pull: usize,
        word: usize,
    ) -> BarReg<u32> {
        assert!(group < 6 && pull < 2 && word < 4);
        let base = 0x680
            + (ch.index() as u32) * 0x1c0
            + (group as u32) * 0x40
            + ((1 - pull) as u32) * 0x18;
        BarReg::new(base + (word as u32) * 4)
    }
}

// ---------------------------------------------------------------------------
// DMIBAR / EPBAR bitfields and typed windows (4 KiB each)
// ---------------------------------------------------------------------------

register_bitfields![u16,
    /// DMIBAR link control 2 (DMIBAR 0x0204, 16-bit).
    pub DmiLinkCtl2 [
        DEEMPH_EQ OFFSET(10) NUMBITS(2) []
    ],
    /// VC1 resource status (DMIBAR/EPBAR 0x0026, 16-bit).
    pub Vc1Status [
        ARB_STATUS OFFSET(0) NUMBITS(1) [],
        NEGOTIATION_PENDING OFFSET(1) NUMBITS(1) []
    ],
    /// DMI link control (DMIBAR 0x0088, 16-bit).
    pub DmiLinkCtl [
        ASPM_L0S OFFSET(0) NUMBITS(1) [],
        ASPM_L1 OFFSET(1) NUMBITS(1) []
    ],
    /// DMIBAR 0x0e1c, 16-bit.
    pub DmiE1c [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT8 OFFSET(8) NUMBITS(1) []
    ],
    /// DMIBAR 0x0f00, 16-bit.
    pub DmiF00 [
        F3 OFFSET(3) NUMBITS(3) [],
        F8 OFFSET(8) NUMBITS(2) []
    ]
];

register_bitfields![u32,
    /// Port VC Capability 1 (DMIBAR/EPBAR 0x0004, 32-bit).
    pub PortVcCap1 [
        EXTENDED_VC_COUNT OFFSET(0) NUMBITS(3) []
    ],
    /// VC0 Resource Control (DMIBAR/EPBAR 0x0014, 32-bit).
    pub Vc0Rctl [
        TC_VC_MAP OFFSET(1) NUMBITS(7) []
    ],
    /// VC1 Resource Capability (EPBAR 0x001c, 32-bit).
    pub Vc1Rcap [
        MAX_TIME_SLOTS OFFSET(16) NUMBITS(7) []
    ],
    /// VC1 Resource Control (DMIBAR/EPBAR 0x0020, 32-bit).
    pub Vc1Rctl [
        TC_VC_MAP OFFSET(1) NUMBITS(7) [],
        ARB_LOAD OFFSET(16) NUMBITS(1) [],
        VC_ID OFFSET(24) NUMBITS(3) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// Element Self Description (DMIBAR/EPBAR 0x0044, 32-bit).
    pub Esd [
        COMPONENT_ID OFFSET(16) NUMBITS(8) []
    ],
    /// Link Declaration (DMIBAR/EPBAR 0x0050 / 0x0060, 32-bit).
    pub LinkDecl [
        VALID OFFSET(0) NUMBITS(1) [],
        /// The link type and the reserved bits above it.
        F1 OFFSET(1) NUMBITS(15) [],
        TARGET_COMPONENT OFFSET(16) NUMBITS(8) []
    ],
    /// DMI Link Capabilities (DMIBAR 0x0084, 32-bit).
    pub DmiLinkCap [
        L0S_EXIT_LAT OFFSET(12) NUMBITS(3) [],
        L1_EXIT_LAT OFFSET(15) NUMBITS(3) []
    ],
    /// DMIBAR 0x00f0, 32-bit.
    pub DmiF0 [
        F24 OFFSET(24) NUMBITS(2) []
    ],
    /// DMIBAR 0x00f4, 32-bit.
    pub DmiF4 [
        BIT4 OFFSET(4) NUMBITS(1) []
    ],
    /// DMIBAR 0x00fc, 32-bit.
    pub DmiFc [
        BIT0 OFFSET(0) NUMBITS(1) [],
        BIT1 OFFSET(1) NUMBITS(1) [],
        BIT4 OFFSET(4) NUMBITS(1) [],
        BIT11 OFFSET(11) NUMBITS(1) []
    ],
    /// DMIBAR 0x0200, 32-bit.
    pub DmiCtl [
        F13 OFFSET(13) NUMBITS(2) [],
        BIT21 OFFSET(21) NUMBITS(1) [],
        F26 OFFSET(26) NUMBITS(2) []
    ],
    /// DMIBAR 0x0208, 32-bit.
    pub DmiCap2 [
        F20 OFFSET(20) NUMBITS(2) [],
        F24 OFFSET(24) NUMBITS(8) []
    ],
    /// DMIBAR 0x0e2c, 32-bit.
    pub DmiE2c [
        F20 OFFSET(20) NUMBITS(4) []
    ],
    /// DMIBAR 0x0f14, 32-bit.
    pub DmiF14 [
        BIT17 OFFSET(17) NUMBITS(1) []
    ]
];

/// Bounded 4 KiB GM45 DMIBAR accessor.
#[derive(Clone, Copy)]
pub(crate) struct DmiBar(MmioWindow);

impl DmiBar {
    /// # Safety
    /// `base` must point to the mapped 4 KiB GM45 DMIBAR MMIO aperture.
    pub(crate) const unsafe fn new(base: u64) -> Self {
        Self(unsafe { MmioWindow::new(base as usize, 0x1000) })
    }

    #[inline]
    pub(crate) fn reg<T: fstart_core::mmio::MmioPrimitive, R: tock_registers::RegisterLongName>(
        self,
        reg: BarReg<T, R>,
    ) -> MmioRegister<T, R> {
        self.0.reg(reg)
    }

    pub(crate) const PORT_CAP: BarReg<u32, PortVcCap1::Register> = BarReg::new(0x0004);
    pub(crate) const VC0: BarReg<u32, Vc0Rctl::Register> = BarReg::new(0x0014);
    pub(crate) const VC1: BarReg<u32, Vc1Rctl::Register> = BarReg::new(0x0020);
    pub(crate) const VC1_STATUS: BarReg<u16, Vc1Status::Register> = BarReg::new(0x0026);
    pub(crate) const CIR: BarReg<u32> = BarReg::new(0x002c);
    pub(crate) const ESD: BarReg<u32, Esd::Register> = BarReg::new(0x0044);
    pub(crate) const LINK1: BarReg<u32, LinkDecl::Register> = BarReg::new(0x0050);
    pub(crate) const LINK1_ADDR: BarReg<u32> = BarReg::new(0x0058);
    pub(crate) const LINK2: BarReg<u32, LinkDecl::Register> = BarReg::new(0x0060);
    pub(crate) const LINK2_ADDR: BarReg<u32> = BarReg::new(0x0068);
    pub(crate) const LINK_CAP: BarReg<u32, DmiLinkCap::Register> = BarReg::new(0x0084);
    pub(crate) const LINK_CTL: BarReg<u16, DmiLinkCtl::Register> = BarReg::new(0x0088);
    pub(crate) const F0: BarReg<u32, DmiF0::Register> = BarReg::new(0x00f0);
    pub(crate) const F4: BarReg<u32, DmiF4::Register> = BarReg::new(0x00f4);
    pub(crate) const FC: BarReg<u32, DmiFc::Register> = BarReg::new(0x00fc);
    pub(crate) const CTL: BarReg<u32, DmiCtl::Register> = BarReg::new(0x0200);
    pub(crate) const LINK_CTL2: BarReg<u16, DmiLinkCtl2::Register> = BarReg::new(0x0204);
    pub(crate) const CAP2: BarReg<u32, DmiCap2::Register> = BarReg::new(0x0208);
    pub(crate) const LOCKS: [BarReg<u32>; 6] = [
        BarReg::new(0x0308),
        BarReg::new(0x0314),
        BarReg::new(0x0324),
        BarReg::new(0x0328),
        BarReg::new(0x0334),
        BarReg::new(0x0338),
    ];
    pub(crate) const E1C: BarReg<u16, DmiE1c::Register> = BarReg::new(0x0e1c);
    pub(crate) const E2C: BarReg<u32, DmiE2c::Register> = BarReg::new(0x0e2c);
    pub(crate) const F00: BarReg<u16, DmiF00::Register> = BarReg::new(0x0f00);
    pub(crate) const TIMEOUTS: [BarReg<u32>; 4] = [
        BarReg::new(0x0f04),
        BarReg::new(0x0f44),
        BarReg::new(0x0f84),
        BarReg::new(0x0fc4),
    ];
    pub(crate) const F14: BarReg<u32, DmiF14::Register> = BarReg::new(0x0f14);
}

/// Bounded 4 KiB GM45 EPBAR accessor.
#[derive(Clone, Copy)]
pub(crate) struct EpBar(MmioWindow);

impl EpBar {
    /// # Safety
    /// `base` must point to the mapped 4 KiB GM45 EPBAR MMIO aperture.
    pub(crate) const unsafe fn new(base: u64) -> Self {
        Self(unsafe { MmioWindow::new(base as usize, 0x1000) })
    }

    #[inline]
    pub(crate) fn reg<T: fstart_core::mmio::MmioPrimitive, R: tock_registers::RegisterLongName>(
        self,
        reg: BarReg<T, R>,
    ) -> MmioRegister<T, R> {
        self.0.reg(reg)
    }

    pub(crate) const PORT_CAP: BarReg<u32, PortVcCap1::Register> = BarReg::new(0x0004);
    pub(crate) const VC0: BarReg<u32, Vc0Rctl::Register> = BarReg::new(0x0014);
    pub(crate) const VC1_CAP: BarReg<u32, Vc1Rcap::Register> = BarReg::new(0x001c);
    pub(crate) const VC1: BarReg<u32, Vc1Rctl::Register> = BarReg::new(0x0020);
    pub(crate) const VC1_STATUS: BarReg<u16, Vc1Status::Register> = BarReg::new(0x0026);
    pub(crate) const MTS: BarReg<u32> = BarReg::new(0x0028);
    pub(crate) const VC1_INTERVAL: BarReg<u8> = BarReg::new(0x002c);
    pub(crate) const VC1_SLOT0: BarReg<u32> = BarReg::new(0x0038);
    pub(crate) const VC1_SLOT1: BarReg<u32> = BarReg::new(0x003c);
    pub(crate) const ESD: BarReg<u32, Esd::Register> = BarReg::new(0x0044);
    pub(crate) const LINK1: BarReg<u32, LinkDecl::Register> = BarReg::new(0x0050);
    pub(crate) const LINK1_ADDR: BarReg<u32> = BarReg::new(0x0058);
    pub(crate) const LINK2: BarReg<u32, LinkDecl::Register> = BarReg::new(0x0060);

    pub(crate) const fn pat(index: usize) -> BarReg<u32> {
        assert!(index < 8);
        BarReg::new(0x0100 + (index as u32) * 4)
    }
}
