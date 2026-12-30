// SPDX-License-Identifier: MIT OR Apache-2.0
//! DMI-only offsets/fields from sa_pre_mem_native.c:27–222,245–686.
use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields![u64,
    pub SaMsrio [
        DATA OFFSET(0) NUMBITS(32) [],
        ADDRESS OFFSET(32) NUMBITS(32) []
    ]
];
register_bitfields![u16,
    pub LinkControl [
        ASPM OFFSET(0) NUMBITS(2) [],
        EXTENDED_SYNC OFFSET(4) NUMBITS(1) [],
        RETRAIN OFFSET(5) NUMBITS(1) []
    ],
    pub LinkStatus [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(6) [],
        TRAINING OFFSET(11) NUMBITS(1) []
    ],
    pub LinkControl2 [
        SPEED OFFSET(0) NUMBITS(4) [],
        DEEMPHASIS OFFSET(6) NUMBITS(1) []
    ],
    pub VcStatus [ PENDING OFFSET(1) NUMBITS(1) [] ]
];
register_bitfields![u8, pub Opi [ INIT OFFSET(1) NUMBITS(1) [] ]];
register_bitfields![u32,
    pub Deemphasis [ SELECTABLE OFFSET(6) NUMBITS(1) [] ],
    pub Bundle1 [
        OFFCORGAIN OFFSET(10) NUMBITS(2) [],
        PGACQ OFFSET(16) NUMBITS(6) [],
        IGACQ OFFSET(22) NUMBITS(3) [],
        DFEIDACPD OFFSET(25) NUMBITS(4) []
    ],
    pub Bundle2 [
        TXEQCUR OFFSET(1) NUMBITS(7) [],
        TXEQPRECUR OFFSET(8) NUMBITS(7) [],
        TXEQPOSTCUR OFFSET(15) NUMBITS(7) [],
        G3BYPCOEFF OFFSET(23) NUMBITS(1) [],
        RXVCMDSSEL OFFSET(30) NUMBITS(2) []
    ],
    pub Bundle3 [
        PGTRK OFFSET(5) NUMBITS(6) [],
        RXRTBIN OFFSET(21) NUMBITS(4) [],
        TXRTBIN OFFSET(26) NUMBITS(4) []
    ],
    pub Bundle4 [
        G3RXCTLEPEAK OFFSET(6) NUMBITS(4) [],
        G2RXCTLEPEAK OFFSET(10) NUMBITS(4) [],
        SPARE OFFSET(25) NUMBITS(7) []
    ],
    pub BundleSpare [
        GEN2DFESUMADDMFC OFFSET(6) NUMBITS(2) [],
        GEN3DFESUMADDMFC OFFSET(9) NUMBITS(2) [],
        GEN3DFESUM_MFC OFFSET(13) NUMBITS(2) [],
        GEN2DFELSBSEL OFFSET(15) NUMBITS(2) [],
        GEN3DFELSBSEL OFFSET(17) NUMBITS(2) [],
        GEN2DFEIDACPD OFFSET(23) NUMBITS(3) [],
        GEN3DFEIDACPD OFFSET(27) NUMBITS(3) [],
        SPARE30 OFFSET(30) NUMBITS(1) [],
        POWER_DOWN OFFSET(31) NUMBITS(1) []
    ],
    pub Common1 [
        PIBIASICTRLGEN3 OFFSET(14) NUMBITS(3) [],
        IBIAS OFFSET(29) NUMBITS(2) []
    ],
    pub Common2 [
        RXINCMSEL OFFSET(4) NUMBITS(6) [],
        VREFRXDET OFFSET(15) NUMBITS(5) []
    ],
    pub Lane0 [ G23RXVREF OFFSET(0) NUMBITS(5) [] ],
    pub Lane1 [
        G1RXVREFSEL OFFSET(4) NUMBITS(5) [],
        CDRPDDATMODE OFFSET(11) NUMBITS(1) []
    ],
    pub LaneTx [
        SWING OFFSET(8) NUMBITS(8) [],
        PI_RESSEL OFFSET(16) NUMBITS(6) [],
        OVERRIDE OFFSET(22) NUMBITS(1) []
    ],
    pub LaneIo [
        GEN1_GAIN OFFSET(6) NUMBITS(3) [],
        GEN2_GAIN OFFSET(9) NUMBITS(2) [],
        GEN3_GAIN OFFSET(12) NUMBITS(3) []
    ],
    pub Config5 [ UPCFGSLVTMR OFFSET(11) NUMBITS(4) [] ],
    pub EqConfig [
        EXTEIEOS OFFSET(0) NUMBITS(1) [],
        BYPADFSM OFFSET(1) NUMBITS(1) [],
        PHASE2_BYPASS OFFSET(15) NUMBITS(1) []
    ],
    pub EqPhase3 [
        COEFFICIENT OFFSET(0) NUMBITS(18) [],
        LATCH OFFSET(18) NUMBITS(1) [],
        LANE OFFSET(19) NUMBITS(2) []
    ],
    pub EqPreset [
        RP0 OFFSET(0) NUMBITS(4) [],
        EP0 OFFSET(8) NUMBITS(4) [],
        HINT0 OFFSET(12) NUMBITS(3) [],
        RP1 OFFSET(16) NUMBITS(4) [],
        EP1 OFFSET(24) NUMBITS(4) [],
        HINT1 OFFSET(28) NUMBITS(3) []
    ],
    pub Nfts [
        COUNTS OFFSET(0) NUMBITS(16) [],
        L0S_LOCK OFFSET(31) NUMBITS(1) []
    ],
    pub TopologyControl [
        ENABLE OFFSET(0) NUMBITS(1) [],
        CID OFFSET(16) NUMBITS(8) [],
        PORT OFFSET(24) NUMBITS(8) []
    ],
    pub TopologyPortId [ CID OFFSET(16) NUMBITS(8) [] ],
    pub PowerTimer [ VALUE OFFSET(26) NUMBITS(6) [] ],
    pub DeviceCap [ MPS OFFSET(0) NUMBITS(3) [] ],
    pub DeviceControl [ MPS OFFSET(5) NUMBITS(3) [] ],
    pub VcControl [
        TC0 OFFSET(0) NUMBITS(1) [],
        MAP OFFSET(1) NUMBITS(7) [],
        ID OFFSET(24) NUMBITS(3) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    pub CapidA [ GEN2_DISABLED OFFSET(22) NUMBITS(1) [] ],
    pub CapidB [ GEN3_DISABLED OFFSET(15) NUMBITS(1) [] ]
];
register_map! {
    #![bus(MmioBus)]
    pub topology_link {
        0x00 => control: TopologyControl::Register { Read, Write },
        0x04 => _,
        0x08 => address: u32 { Read, Write },
        0x0c => address_high: u32 { Read, Write },
    },
    pub bundle {
        0x00 => cfg1: Bundle1::Register { Read, Write },
        0x04 => cfg2: Bundle2::Register { Read, Write },
        0x08 => cfg3: Bundle3::Register { Read, Write },
        0x0c => cfg4: Bundle4::Register { Read, Write },
        0x10 => _,
        0x18 => spare: BundleSpare::Register { Read, Write },
        0x1c => _: 0x4,
    },
    pub lane {
        0x00 => cfg0: Lane0::Register { Read, Write },
        0x04 => cfg1: Lane1::Register { Read, Write },
        0x08 => _: 0x8,
    },
    pub tx {
        0x00 => control: LaneTx::Register { Read, Write },
        0x04 => _: 0xc,
    },
    pub io {
        0x00 => control: LaneIo::Register { Read, Write },
        0x04 => _: 0xc,
    },
    pub dmi_registers {
        0x00 => _,
        0x04 => capability: u32 { Read, Write },
        0x08 => _,
        0x14 => vc0: VcControl::Register { Read, Write },
        0x18 => _,
        0x1a => vc0_status: VcStatus::Register { Read, Write },
        0x1c => _,
        0x20 => vc1: VcControl::Register { Read, Write },
        0x24 => _,
        0x26 => vc1_status: VcStatus::Register { Read, Write },
        0x28 => _,
        0x38 => vcm: VcControl::Register { Read, Write },
        0x3c => _,
        0x3e => vcm_status: VcStatus::Register { Read, Write },
        0x40 => _,
        0x44 => topology_id: TopologyPortId::Register { Read, Write },
        0x48 => _,
        0x50 => topology_link: [topology_link; 2],
        0x70 => _,
        0x84 => link_cap: u32 { Read, Write },
        0x88 => link_control: LinkControl::Register { Read, Write },
        0x8a => link_status: LinkStatus::Register { Read, Write },
        0x8c => _,
        0x98 => link_control2: LinkControl2::Register { Read, Write },
        0x9a => _,
        0xa4 => device_cap: DeviceCap::Register { Read, Write },
        0xa8 => device_control: DeviceControl::Register { Read, Write },
        0xac => _,
        0x1c4 => uncorrectable_status: u32 { Write },
        0x1c8 => _,
        0x1d0 => correctable_status: u32 { Write },
        0x1d4 => _,
        0x22c => nfts: Nfts::Register { Read, Write },
        0x230 => _,
        0x25c => config5: Config5::Register { Read, Write },
        0x260 => _,
        0x328 => pcie_lock2: u32 { Read, Write },
        0x32c => _,
        0x384 => eq_phase3: EqPhase3::Register { Read, Write },
        0x388 => _,
        0x70c => tx: [tx; 4],
        0x74c => _,
        0x808 => io: [io; 4],
        0x848 => _,
        0x904 => bundle: [bundle; 2],
        0x944 => _,
        0xa00 => lane: [lane; 4],
        0xa40 => _,
        0xa78 => opi: Opi::Register { Read, Write },
        0xa79 => _,
        0xc04 => common1: Common1::Register { Read, Write },
        0xc08 => common2: Common2::Register { Read, Write },
        0xc0c => _,
        0xc28 => power_timer: PowerTimer::Register { Read, Write },
        0xc2c => _,
        0xd2c => peg_clock: u32 { Read, Write },
        0xd30 => _,
        0xd34 => iot: u8 { Read, Write },
        0xd35 => _,
        0xd64 => si_version: [u32; 2] { Read, Write },
        0xd6c => _,
        0xda0 => eq_preset: [EqPreset::Register; 2] { Read, Write },
        0xda8 => _,
        0xdd8 => eq_config: EqConfig::Register { Read, Write },
        0xddc => _: 0x224,
    },
}
