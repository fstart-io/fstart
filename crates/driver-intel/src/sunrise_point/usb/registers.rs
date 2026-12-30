// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::southbridge::xhci::PORTSC;
use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};
register_bitfields![u32,
    pub(super) Global [
        VBUS OFFSET(22) NUMBITS(1) [],
        PORT OFFSET(25) NUMBITS(1) []
    ],
    pub(super) Word [ VALUE OFFSET(0) NUMBITS(32) [] ],
    pub(super) Pll [
        FORCE OFFSET(26) NUMBITS(1) [],
        LOCK OFFSET(27) NUMBITS(1) []
    ],
    pub(super) Comp [
        BIT9 OFFSET(9) NUMBITS(1) [],
        BIT10 OFFSET(10) NUMBITS(1) []
    ],
    pub(super) Afe1 [
        TX OFFSET(8) NUMBITS(3) [],
        PRE OFFSET(11) NUMBITS(3) [],
        HALF OFFSET(14) NUMBITS(1) [],
        HIGH OFFSET(26) NUMBITS(6) []
    ],
    pub(super) Afe2 [ EMP OFFSET(23) NUMBITS(2) [] ],
    pub(super) Utmi [
        BIT7 OFFSET(7) NUMBITS(1) [],
        BIT9 OFFSET(9) NUMBITS(1) [],
        BIT10 OFFSET(10) NUMBITS(1) [],
        BIT11 OFFSET(11) NUMBITS(1) [],
        BIT12 OFFSET(12) NUMBITS(1) [],
        BIT13 OFFSET(13) NUMBITS(1) []
    ],
    pub(super) Mipi [
        BIT3 OFFSET(3) NUMBITS(1) [],
        BIT5 OFFSET(5) NUMBITS(1) []
    ],
    pub(super) Tx [ VALUE OFFSET(16) NUMBITS(6) [] ],
    pub(super) TxCalc [ INIT OFFSET(1) NUMBITS(1) [] ],
    pub(super) Hcs1 [ PORTS OFFSET(24) NUMBITS(8) [] ],
    pub(super) Command [
        RUN OFFSET(0) NUMBITS(1) [],
        RESET OFFSET(1) NUMBITS(1) []
    ],
    pub(super) Status [
        HALTED OFFSET(0) NUMBITS(1) [],
        NOT_READY OFFSET(11) NUMBITS(1) []
    ],
    pub(super) SsPorts [
        OFFSET OFFSET(0) NUMBITS(8) [],
        COUNT OFFSET(8) NUMBITS(8) []
    ],
    pub(super) Hcc [ XECP OFFSET(16) NUMBITS(16) [] ],
    pub(super) Pdo [
        USB2 OFFSET(0) NUMBITS(15) [],
        USB3 OFFSET(0) NUMBITS(10) []
    ],
    pub(super) SsEnable [
        PORTS OFFSET(0) NUMBITS(10) [],
        BIT30 OFFSET(30) NUMBITS(1) []
    ]
];
register_bitfields![u16, pub(super) Power [
    STATE OFFSET(0) NUMBITS(2) [],
    PME_STATUS OFFSET(15) NUMBITS(1) []
],
    pub(super) Pce [
        BIT2 OFFSET(2) NUMBITS(1) [],
        BIT3 OFFSET(3) NUMBITS(1) []
    ] ];
register_bitfields![u8,
    pub(super) Config1 [ BIT0 OFFSET(0) NUMBITS(1) [] ],
    pub(super) Config2 [
        BIT2 OFFSET(2) NUMBITS(1) [],
        BIT4 OFFSET(4) NUMBITS(1) [],
        BIT5 OFFSET(5) NUMBITS(1) [],
        STATUS OFFSET(7) NUMBITS(1) []
    ],
    pub(super) PowerByte [ STATE OFFSET(0) NUMBITS(2) [] ]
];
register_map! {
    #![bus(MmioBus)]
    pub(super) port_registers {
        0x00 => status: PORTSC::Register { Read, Write },
        0x04 => _: 0x0c,
    },
    pub(super) xhci_registers {
        0x00 => caplength: u8 { Read },
        0x01 => _,
        0x04 => hcs1: Hcs1::Register { Read, Write },
        0x08 => _,
        0x0c => hcs3: u32 { Read, Write },
        0x10 => hcc: Hcc::Register { Read },
        0x14 => _,
        0x80 => command: Command::Register { Read, Write },
        0x84 => status: Status::Register { Read },
        0x88 => _,
        0x480 => ports: [port_registers; 26],
        0x620 => _,
        0x8008 => usb2_protocol: u32 { Read, Write },
        0x800c => _,
        0x8028 => usb3_protocol: SsPorts::Register { Read },
        0x802c => _,
        0x8094 => scheduler: u32 { Read, Write },
        0x8098 => _,
        0x809c => idma: u32 { Read, Write },
        0x80a0 => _,
        0x80a4 => pmctrl: u32 { Read, Write },
        0x80a8 => pgcbctrl: u32 { Read, Write },
        0x80ac => _,
        0x80b0 => misc: u32 { Read, Write },
        0x80b4 => misc2: u32 { Read, Write },
        0x80b8 => ss_enable: SsEnable::Register { Read, Write },
        0x80bc => _,
        0x80c0 => aux_ctrl: u32 { Read, Write },
        0x80c4 => _,
        0x80c8 => bw_hs: u32 { Read, Write },
        0x80cc => _,
        0x80e0 => aux1: u32 { Read, Write },
        0x80e4 => _,
        0x80ec => port_link: u32 { Read, Write },
        0x80f0 => link1: u32 { Read, Write },
        0x80f4 => _,
        0x80fc => link4: u32 { Read, Write },
        0x8100 => _,
        0x8110 => trm2: u32 { Read, Write },
        0x8114 => _,
        0x8128 => bw_max: u32 { Read, Write },
        0x812c => _,
        0x8140 => if_power0: u32 { Read, Write },
        0x8144 => if_power1: u32 { Read, Write },
        0x8148 => _,
        0x8154 => aux2: u32 { Read, Write },
        0x8158 => _,
        0x8164 => usb2_phy: u32 { Read, Write },
        0x8168 => _,
        0x816c => aux_clock: u32 { Read, Write },
        0x8170 => _,
        0x8174 => latency_control: u32 { Read, Write },
        0x8178 => _,
        0x817c => latency_high: u32 { Read, Write },
        0x8180 => latency_medium: u32 { Read, Write },
        0x8184 => latency_low: u32 { Read, Write },
        0x8188 => _,
        0x818c => command1: u32 { Read, Write },
        0x8190 => _,
        0x8194 => command3: u32 { Read, Write },
        0x8198 => _,
        0x819c => throttle: u32 { Read, Write },
        0x81a0 => _,
        0x81b4 => throttle2: u32 { Read, Write },
        0x81b8 => _,
        0x81bc => d0i2: u32 { Read, Write },
        0x81c0 => _,
        0x81c4 => usb2pm: u32 { Read, Write },
        0x81c8 => _,
        0x8420 => strap2: u32 { Read },
        0x8424 => _,
        0x84f8 => usb2_pdo: Pdo::Register { Read, Write },
        0x84fc => usb3_pdo: Pdo::Register { Read, Write },
        0x8500 => _,
        0x8760 => debug: u32 { Read, Write },
        0x8764 => _,
        0x880c => ssic_p1_cfg2: u32 { Read, Write },
        0x8810 => _,
        0x883c => ssic_p2_cfg2: u32 { Read, Write },
    }
}
pub(super) fn ss_port_index(kind: crate::sunrise_point::dmi::Kind, port: usize) -> usize {
    let base = if kind == crate::sunrise_point::dmi::Kind::H {
        16
    } else {
        12
    };
    base + port
}
