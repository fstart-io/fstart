//! Intel 4 Series host bridge, MCHBAR, EPBAR and DMIBAR registers.
//!
//! Intel documents only part of MCHBAR. The registers without a name here are
//! programmed by offset, next to the step that needs them.

use fstart_core::mmio::{BarReg, MmioReadWrite, MmioWindow};
use fstart_core::services::ServiceError;
use fstart_pci::pci_type0_config;
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::{RegisterLongName, register_bitfields};

/// Front-side bus transfer rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FsbClock {
    Mt800,
    Mt1067,
    Mt1333,
}

impl FsbClock {
    pub(super) fn from_strap(strap: u32) -> Result<Self, ServiceError> {
        match strap {
            2 => Ok(Self::Mt800),
            0 => Ok(Self::Mt1067),
            4 => Ok(Self::Mt1333),
            _ => Err(ServiceError::NotSupported),
        }
    }

    pub(super) const fn mt_per_s(self) -> u32 {
        match self {
            Self::Mt800 => 800,
            Self::Mt1067 => 1067,
            Self::Mt1333 => 1333,
        }
    }

    pub(super) const fn period_ps(self) -> u32 {
        match self {
            Self::Mt800 => 5000,
            Self::Mt1067 => 3750,
            Self::Mt1333 => 3000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Channel {
    A,
    B,
}

impl Channel {
    pub(super) const ALL: [Self; 2] = [Self::A, Self::B];

    pub(super) const fn index(self) -> usize {
        self as usize
    }

    /// The channel's registers: MCHBAR offset 0x200 of channel A is 0x600 of
    /// channel B.
    pub(super) fn window(self, mch: MmioWindow) -> MmioWindow {
        mch.subwindow(self as u32 * 0x400, 0xc00)
    }
}

register_bitfields![u8,
    /// Extended SMRAM Control (PCI 00:00.0 offset 0x9e, 8-bit).
    pub Esmramc [
        T_EN OFFSET(0) NUMBITS(1) [],
        TSEG_SZ OFFSET(1) NUMBITS(2) [
            Size1M = 0,
            Size2M = 1,
            Size8M = 2
        ]
    ],
    /// Receive enable fine delay of a lane (channel offset 0x560 + 4 * lane, 8-bit).
    pub ReceiveFine [
        TAP OFFSET(0) NUMBITS(4) [],
        PI OFFSET(4) NUMBITS(3) []
    ],
    /// Level a lane sampled (channel offset 0x561 + 4 * lane, 8-bit).
    pub LaneSample [
        DQS_HIGH OFFSET(6) NUMBITS(1) [],
        DQ_HIGH OFFSET(7) NUMBITS(1) []
    ]
];

register_bitfields![u16,
    /// GMCH Graphics Control (PCI 00:00.0 offset 0x52, 16-bit).
    pub Ggc [
        IVD OFFSET(1) NUMBITS(1) [],
        GMS OFFSET(4) NUMBITS(4) [],
        GGMS OFFSET(8) NUMBITS(4) []
    ],
    /// Activate and precharge timings (channel offset 0x250, 16-bit).
    pub Drt0 [
        ENABLE OFFSET(0) NUMBITS(1) [],
        READ_TO_PRECHARGE OFFSET(2) NUMBITS(4) [],
        WRITE_TO_PRECHARGE OFFSET(6) NUMBITS(5) [],
        RAS OFFSET(11) NUMBITS(5) []
    ],
    /// Read and write turnaround (channel offset 0x256, 16-bit).
    pub Drt2 [
        WRITE_TO_READ OFFSET(0) NUMBITS(4) [],
        READ_TO_WRITE OFFSET(4) NUMBITS(4) [],
        READ_TO_READ OFFSET(8) NUMBITS(4) [],
        RCD OFFSET(12) NUMBITS(4) []
    ],
    /// Refresh timings (channel offset 0x25b, 16-bit).
    pub Drt4 [
        RFC OFFSET(0) NUMBITS(9) [],
        RP_ALL OFFSET(9) NUMBITS(4) []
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
        PEG2 OFFSET(13) NUMBITS(1) [],
        ME_GLOBAL OFFSET(14) NUMBITS(1) []
    ],
    /// Capability Identifier 0, second dword (PCI 00:00.0 offset 0xe4, 32-bit).
    pub CapidHigh [
        IGD_DISABLED OFFSET(14) NUMBITS(1) []
    ],
    /// Capability Identifier 0, third dword (PCI 00:00.0 offset 0xe8, 32-bit).
    pub CapidTop [
        MAX_DDR3 OFFSET(23) NUMBITS(3) []
    ],
    /// Clock Configuration (MCHBAR offset 0xc00, 32-bit).
    pub ClkCfg [
        FSB OFFSET(0) NUMBITS(3) [],
        MEMORY OFFSET(4) NUMBITS(3) [],
        UPDATE OFFSET(10) NUMBITS(1) []
    ],
    /// Power Management Status (MCHBAR offset 0xf14, 32-bit).
    pub PmStatus [
        SELF_REFRESH OFFSET(0) NUMBITS(2) [],
        WARM_RESET OFFSET(8) NUMBITS(1) []
    ],
    /// Receive enable coarse delay (channel offset 0x248, 32-bit).
    pub ReceiveCoarse [
        COARSE OFFSET(16) NUMBITS(4) []
    ],
    /// Bank timings (channel offset 0x252, 32-bit).
    pub Drt1 [
        RFC OFFSET(0) NUMBITS(9) [],
        RP_ALL OFFSET(9) NUMBITS(4) [],
        RP OFFSET(13) NUMBITS(4) [],
        RRD OFFSET(17) NUMBITS(4) [],
        FAW_DISABLE OFFSET(21) NUMBITS(1) [],
        FAW OFFSET(22) NUMBITS(6) []
    ],
    /// Command turnaround (channel offset 0x258, 32-bit).
    pub Drt3 [
        WRITE_TO_READ OFFSET(0) NUMBITS(4) [],
        READ_TO_READ OFFSET(4) NUMBITS(4) [],
        WRITE_TO_WRITE OFFSET(8) NUMBITS(4) [],
        WTR OFFSET(12) NUMBITS(5) [],
        RCD OFFSET(17) NUMBITS(4) []
    ]
];

pci_type0_config! {
    /// Host bridge PCI configuration space (PCI 00:00.0).
    pub struct HostBridge {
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
        (0x90 => pub pam: [MmioReadWrite<u8>; 7]),
        (0x97 => _reserved_hb3),
        (0x98 => pub remap_base: MmioReadWrite<u16>),
        (0x9a => pub remap_limit: MmioReadWrite<u16>),
        (0x9c => _reserved_hb4),
        (0x9d => pub smram: MmioReadWrite<u8>),
        (0x9e => pub esmramc: MmioReadWrite<u8, Esmramc::Register>),
        (0x9f => _reserved_hb5),
        (0xa0 => pub tom: MmioReadWrite<u16>),
        (0xa2 => pub touud: MmioReadWrite<u16>),
        (0xa4 => pub gbsm: MmioReadWrite<u32>),
        (0xa8 => pub bgsm: MmioReadWrite<u32>),
        (0xac => pub tsegmb: MmioReadWrite<u32>),
        (0xb0 => pub tolud: MmioReadWrite<u16>),
        (0xb2 => _reserved_hb6),
        (0xdc => pub scratchpad: [MmioReadWrite<u8>; 4]),
        (0xe0 => pub capid0: MmioReadWrite<u32>),
        (0xe4 => pub capid_high: MmioReadWrite<u32, CapidHigh::Register>),
        (0xe8 => pub capid_top: MmioReadWrite<u32, CapidTop::Register>),
        (0xec => _reserved_hb7),
        (0xf0 => pub reset_control: MmioReadWrite<u8>),
        (0xf1 => _reserved_hb8),
        (0xf4 => pub init_done: MmioReadWrite<u8>),
        (0xf5 => _reserved_hb9),
        (0x1000 => @END),
    }
}

pub(super) const CLKCFG: BarReg<u32, ClkCfg::Register> = BarReg::new(0xc00);
pub(super) const PM_STATUS: BarReg<u32, PmStatus::Register> = BarReg::new(0xf14);

pub(super) const DRT0: BarReg<u16, Drt0::Register> = BarReg::new(0x250);
pub(super) const DRT1: BarReg<u32, Drt1::Register> = BarReg::new(0x252);
pub(super) const DRT2: BarReg<u16, Drt2::Register> = BarReg::new(0x256);
pub(super) const DRT3: BarReg<u32, Drt3::Register> = BarReg::new(0x258);
pub(super) const DRT4: BarReg<u16, Drt4::Register> = BarReg::new(0x25b);
pub(super) const RECEIVE_COARSE: BarReg<u32, ReceiveCoarse::Register> = BarReg::new(0x248);

/// A typed register at any byte offset.
///
/// The memory controller packs its timing registers without alignment, which
/// [`MmioWindow::reg`] rejects. The width of the access stays that of `T`.
#[derive(Clone, Copy)]
pub(super) struct Packed<T: fstart_core::mmio::MmioPrimitive, R: RegisterLongName> {
    window: MmioWindow,
    at: BarReg<T, R>,
}

pub(super) fn packed<T: fstart_core::mmio::MmioPrimitive, R: RegisterLongName>(
    window: MmioWindow,
    at: BarReg<T, R>,
) -> Packed<T, R> {
    Packed { window, at }
}

macro_rules! packed_access {
    ($ty:ty, $read:ident, $write:ident) => {
        impl<R: RegisterLongName> Readable for Packed<$ty, R> {
            type T = $ty;
            type R = R;
            fn get(&self) -> $ty {
                self.window.$read(self.at.offset())
            }
        }
        impl<R: RegisterLongName> Writeable for Packed<$ty, R> {
            type T = $ty;
            type R = R;
            fn set(&self, value: $ty) {
                self.window.$write(self.at.offset(), value);
            }
        }
    };
}
packed_access!(u16, read16, write16);
packed_access!(u32, read32, write32);
