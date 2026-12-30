// SPDX-License-Identifier: MIT OR Apache-2.0
use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};
register_bitfields![u32,
    pub(super) Pcd [
        FUNCTIONS OFFSET(0) NUMBITS(16) [],
        DISABLE OFFSET(16) NUMBITS(4) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    pub(super) Function [
        FUNCTION OFFSET(1) NUMBITS(3) [],
        DEVICE OFFSET(4) NUMBITS(5) []
    ],
    pub(super) Strap [ RPC OFFSET(14) NUMBITS(2) [] ],
    pub(super) Debug [
        SPCE OFFSET(5) NUMBITS(1) [],
        SQOL0 OFFSET(7) NUMBITS(1) [],
        CTONFAE OFFSET(14) NUMBITS(1) [],
        REVERSE OFFSET(4) NUMBITS(1) [],
        EXIT OFFSET(24) NUMBITS(2) []
    ],
    pub(super) Lcap [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(6) [],
        ASPM OFFSET(10) NUMBITS(2) [],
        L0S OFFSET(10) NUMBITS(1) [],
        EL1 OFFSET(15) NUMBITS(3) [],
        PORT OFFSET(24) NUMBITS(8) []
    ],
    pub(super) SlotCap [
        HPS OFFSET(5) NUMBITS(1) [],
        HPC OFFSET(6) NUMBITS(1) [],
        POWER OFFSET(7) NUMBITS(8) [],
        SCALE OFFSET(15) NUMBITS(2) [],
        SLOT OFFSET(19) NUMBITS(13) []
    ],
    pub(super) LtrCap [
        ENABLE OFFSET(11) NUMBITS(1) [],
        OBFF OFFSET(18) NUMBITS(2) []
    ],
    pub(super) Mpc [
        CCEL OFFSET(15) NUMBITS(3) [],
        UCEL OFFSET(18) NUMBITS(3) [],
        LOCK OFFSET(23) NUMBITS(1) []
    ],
    pub(super) L1Cap [
        PCIPM12 OFFSET(0) NUMBITS(1) [],
        PCIPM11 OFFSET(1) NUMBITS(1) [],
        ASPM12 OFFSET(2) NUMBITS(1) [],
        ASPM11 OFFSET(3) NUMBITS(1) [],
        SUPPORTED OFFSET(4) NUMBITS(1) [],
        SCALE OFFSET(16) NUMBITS(2) [],
        VALUE OFFSET(19) NUMBITS(5) []
    ],
    pub(super) L1Ctl [
        PCI12 OFFSET(0) NUMBITS(1) [],
        ASPM12 OFFSET(2) NUMBITS(1) []
    ],
    pub(super) L1Ctl2 [
        SCALE OFFSET(0) NUMBITS(2) [],
        VALUE OFFSET(3) NUMBITS(5) []
    ],
    pub(super) Ccfg [
        UNRS OFFSET(4) NUMBITS(3) [],
        UNRD OFFSET(12) NUMBITS(2) [],
        UNSD OFFSET(23) NUMBITS(1) []
    ],
    pub(super) Mpc2 [
        EOI_DISABLE OFFSET(1) NUMBITS(1) [],
        LSTP OFFSET(6) NUMBITS(1) [],
        PTNFAE OFFSET(12) NUMBITS(1) []
    ],
    pub(super) E0 [
        DBC OFFSET(8) NUMBITS(1) [],
        DLC OFFSET(9) NUMBITS(1) [],
        SRDBC OFFSET(10) NUMBITS(1) [],
        BBCLKREQ OFFSET(12) NUMBITS(1) [],
        LCLKREQ OFFSET(13) NUMBITS(1) [],
        TRUNK OFFSET(14) NUMBITS(1) [],
        STATIC OFFSET(15) NUMBITS(1) [],
        SEOSC OFFSET(20) NUMBITS(1) []
    ],
    pub(super) Pwr [
        L1SQ OFFSET(1) NUMBITS(1) [],
        DBUPI OFFSET(15) NUMBITS(1) [],
        WPD OFFSET(17) NUMBITS(1) [],
        RETRAIN OFFSET(20) NUMBITS(1) []
    ],
    pub(super) F4 [
        PLL2 OFFSET(8) NUMBITS(1) [],
        PLL3 OFFSET(9) NUMBITS(1) [],
        SIID OFFSET(26) NUMBITS(2) [],
        SCPT OFFSET(30) NUMBITS(1) []
    ],
    pub(super) Pme [
        L1FSOE OFFSET(0) NUMBITS(1) [],
        L1LE OFFSET(17) NUMBITS(1) [],
        DLSULSD OFFSET(29) NUMBITS(1) [],
        DLSUPG OFFSET(30) NUMBITS(1) [],
        FDPPG OFFSET(31) NUMBITS(1) []
    ],
    pub(super) Pme2 [
        L1SC OFFSET(4) NUMBITS(1) [],
        DISSC OFFSET(5) NUMBITS(1) [],
        L23SC OFFSET(6) NUMBITS(1) [],
        DETSC OFFSET(7) NUMBITS(1) [],
        FDCP OFFSET(8) NUMBITS(1) [],
        PHY OFFSET(11) NUMBITS(1) []
    ],
    pub(super) Pce [
        PMC OFFSET(0) NUMBITS(1) [],
        HAE OFFSET(5) NUMBITS(1) []
    ],
    pub(super) Alc [
        BLOCK OFFSET(26) NUMBITS(1) [],
        ILLR OFFSET(28) NUMBITS(1) [],
        ITLR OFFSET(29) NUMBITS(1) []
    ],
    pub(super) Phy4 [ SQDIS OFFSET(27) NUMBITS(1) [] ],
    pub(super) LinkWord [
        DISABLE OFFSET(4) NUMBITS(1) [],
        ACTIVE OFFSET(29) NUMBITS(1) []
    ],
    pub(super) LinkState [ LTSSM OFFSET(24) NUMBITS(8) [] ],
    pub(super) Eq1 [
        TUPP OFFSET(1) NUMBITS(1) [],
        TS2 OFFSET(7) NUMBITS(1) [],
        COEFF_OVERRIDE OFFSET(15) NUMBITS(1) [],
        REMOTE_BYPASS OFFSET(16) NUMBITS(1) [],
        PHASE3_BYPASS OFFSET(17) NUMBITS(1) [],
        PHASE23_BYPASS OFFSET(18) NUMBITS(1) [],
        RESET_COUNTER OFFSET(23) NUMBITS(1) [],
        RECOVERY OFFSET(24) NUMBITS(8) []
    ],
    pub(super) Eq2 [
        ERRORS OFFSET(0) NUMBITS(8) [],
        SEARCH OFFSET(12) NUMBITS(4) [],
        EVAL OFFSET(16) NUMBITS(4) []
    ],
    pub(super) Haeq [
        MAC OFFSET(19) NUMBITS(1) [],
        COUNT OFFSET(28) NUMBITS(4) []
    ],
    pub(super) Coeff [ PCM OFFSET(31) NUMBITS(1) [] ],
    pub(super) Counter [
        LANE OFFSET(0) NUMBITS(2) [],
        ERRORS OFFSET(8) NUMBITS(24) []
    ],
    pub(super) Dfe [ TAP3 OFFSET(10) NUMBITS(1) [] ],
    pub(super) DfeOverride [
        T0 OFFSET(24) NUMBITS(1) [],
        T1 OFFSET(26) NUMBITS(1) [],
        T2 OFFSET(28) NUMBITS(1) [],
        T3 OFFSET(30) NUMBITS(1) []
    ],
    pub(super) Vga [ OVERRIDE OFFSET(4) NUMBITS(1) [] ],
    pub(super) Tap [ UPDATE OFFSET(3) NUMBITS(1) [] ],
    pub(super) Pidac [ VALID OFFSET(16) NUMBITS(1) [] ],
    pub(super) Jim [
        MARGIN OFFSET(0) NUMBITS(1) [],
        TIMER_HIGH OFFSET(20) NUMBITS(2) [],
        MODE OFFSET(28) NUMBITS(1) [],
        ENABLE OFFSET(29) NUMBITS(1) [],
        COARSE OFFSET(30) NUMBITS(1) []
    ],
    pub(super) Fia [
        CLOCK OFFSET(15) NUMBITS(3) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    pub(super) Shadow [ DISABLE OFFSET(8) NUMBITS(1) [] ],
    pub(super) Grants [ COUNT OFFSET(0) NUMBITS(5) [] ],
    pub(super) Flow [
        INGRESS OFFSET(1) NUMBITS(1) [],
        EGRESS OFFSET(2) NUMBITS(1) []
    ],
    pub(super) DmiFlow [
        BIT7 OFFSET(7) NUMBITS(1) [],
        BIT31 OFFSET(31) NUMBITS(1) []
    ]
];
register_bitfields![u16,
    pub(super) Flags [ SLOT OFFSET(8) NUMBITS(1) [] ],
    pub(super) Dcap [ PAYLOAD OFFSET(0) NUMBITS(3) [] ],
    pub(super) Dctl [ PAYLOAD OFFSET(5) NUMBITS(3) [] ],
    pub(super) Dsta [ CORRECTABLE OFFSET(0) NUMBITS(1) [] ],
    pub(super) LinkCtl [
        DISABLE OFFSET(4) NUMBITS(1) [],
        RETRAIN OFFSET(5) NUMBITS(1) [],
        COMMON OFFSET(6) NUMBITS(1) []
    ],
    pub(super) LinkSta [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(6) [],
        TRAINING OFFSET(11) NUMBITS(1) [],
        SLOT_CLOCK OFFSET(12) NUMBITS(1) [],
        ACTIVE OFFSET(13) NUMBITS(1) []
    ],
    pub(super) SlotCtl [
        PDE OFFSET(3) NUMBITS(1) [],
        HPE OFFSET(5) NUMBITS(1) []
    ],
    pub(super) SlotSta [
        CHANGE OFFSET(3) NUMBITS(1) [],
        PRESENT OFFSET(6) NUMBITS(1) []
    ],
    pub(super) Dev2 [
        LTR OFFSET(10) NUMBITS(1) [],
        OBFF OFFSET(13) NUMBITS(2) []
    ],
    pub(super) Link2 [ SPEED OFFSET(0) NUMBITS(4) [] ],
    pub(super) LinkSta2 [ EQ_COMPLETE OFFSET(1) NUMBITS(1) [] ]
];
register_bitfields![u8,
    pub(super) MpcLow [
        HPME OFFSET(1) NUMBITS(1) [],
        MCTP OFFSET(3) NUMBITS(1) []
    ],
    pub(super) MpcMid [ SPEED OFFSET(5) NUMBITS(2) [] ],
    pub(super) MpcHigh [
        IRRCE OFFSET(1) NUMBITS(1) [],
        MMBNCE OFFSET(3) NUMBITS(1) [],
        HOTPLUG OFFSET(6) NUMBITS(1) []
    ],
    pub(super) Phy2 [ WAIT OFFSET(4) NUMBITS(4) [] ],
    pub(super) Rppgen [ PTOTOP OFFSET(6) NUMBITS(1) [] ]
];
register_map! {
    #![bus(MmioBus)]
    pub(super) pcie_registers {
        0x00 => _,
        0x42 => flags: Flags::Register { Read, Write },
        0x44 => dcap: Dcap::Register { Read, Write },
        0x46 => _,
        0x48 => dctl: Dctl::Register { Read, Write },
        0x4a => dsta: Dsta::Register { Read, Write },
        0x4c => lcap: Lcap::Register { Read, Write },
        0x50 => lctl: LinkCtl::Register { Read, Write },
        0x52 => lsta: LinkSta::Register { Read },
        0x54 => slotcap: SlotCap::Register { Read, Write },
        0x58 => slotctl: SlotCtl::Register { Read, Write },
        0x5a => slotsta: SlotSta::Register { Read, Write },
        0x5c => _,
        0x64 => ltrcap: LtrCap::Register { Read, Write },
        0x68 => dev2: Dev2::Register { Read, Write },
        0x6a => _,
        0x70 => link2: Link2::Register { Read, Write },
        0x72 => linksta2: LinkSta2::Register { Read },
        0x74 => _,
        0xd0 => ccfg: Ccfg::Register { Read, Write },
        0xd4 => mpc2: Mpc2::Register { Read, Write },
        0xd8 => mpc_low: MpcLow::Register { Read, Write },
        0xd9 => mpc_mid: MpcMid::Register { Read, Write },
        0xda => _,
        0xdb => mpc_high: MpcHigh::Register { Read, Write },
        0xdc => _,
        0xe2 => rppgen: Rppgen::Register { Read, Write },
        0xe3 => _,
        0xe8 => pwr: Pwr::Register { Read, Write },
        0xec => _,
        0xf5 => phy2: Phy2::Register { Read, Write },
        0xf6 => _,
        0x100 => aer: u32 { Read, Write },
        0x104 => _,
        0x108 => uem: u32 { Read, Write },
        0x10c => _,
        0x110 => correctable: u32 { Read, Write },
        0x114 => _,
        0x140 => acs: u32 { Read, Write },
        0x144 => acscap: u32 { Read, Write },
        0x148 => _,
        0x200 => l1: u32 { Read, Write },
        0x204 => l1cap: L1Cap::Register { Read, Write },
        0x208 => l1ctl: L1Ctl::Register { Read, Write },
        0x20c => l1ctl2: L1Ctl2::Register { Read, Write },
        0x210 => _,
        0x220 => secondary: u32 { Read, Write },
        0x224 => lctl3: u32 { Read, Write },
        0x228 => lane_error: u32 { Read, Write },
        0x22c => presets: [u16; 4] { Read, Write },
        0x234 => _,
        0x300 => rtp1: u32 { Read, Write },
        0x304 => rtp2: u32 { Read, Write },
        0x308 => _,
        0x314 => nfts: u32 { Read, Write },
        0x318 => l0sc: u32 { Read, Write },
        0x31c => _,
        0x320 => cfg2: u32 { Read, Write },
        0x324 => debug: Debug::Register { Read, Write },
        0x328 => state: LinkState::Register { Read },
        0x32c => clear_recovery: u32 { Read, Write },
        0x330 => _,
        0x338 => alc: Alc::Register { Read, Write },
        0x33c => _,
        0x424 => pme2: Pme2::Register { Read, Write },
        0x428 => _,
        0x450 => eq1: Eq1::Register { Read, Write },
        0x454 => coeff: [Coeff::Register; 2] { Read, Write },
        0x45c => _,
        0x468 => haeq: Haeq::Register { Read, Write },
        0x46c => _,
        0x478 => g3l0: u32 { Read, Write },
        0x47c => eq2: Eq2::Register { Read, Write },
        0x480 => counter: Counter::Register { Read, Write },
    }
}
