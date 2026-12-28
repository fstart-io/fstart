//! GM965 host bridge, MCHBAR, EPBAR, and DMIBAR register bitfield definitions.

use tock_registers::register_bitfields;

register_bitfields![u8,
    /// DMI link control (DMIBAR DMILCTL, 0x088, 8-bit): ASPM enable.
    pub DMILCTL_REG [
        ASPM_CTRL OFFSET(0) NUMBITS(2) []
    ],
    /// Port VC capability 1 (EPBAR/DMIBAR 0x004, 8-bit).
    pub PVCCAP1_REG [
        EXTENDED_VC_COUNT OFFSET(0) NUMBITS(3) []
    ],
    /// VC0/VC1 TC-to-VC map low byte (EPBAR/DMIBAR 0x014/0x020, 8-bit).
    pub VC_MAP_LO [
        TC_VC_MAP OFFSET(1) NUMBITS(7) []
    ],
    /// Egress/DMI VC1 resource status (EPBAR/DMIBAR 0x026, 8-bit).
    pub VC1RSTS_REG [
        ARB_STATUS OFFSET(0) NUMBITS(1) [],
        NEGOTIATION_PENDING OFFSET(1) NUMBITS(1) []
    ]
];

register_bitfields![u16,
    /// GMCH Graphics Control (PCI 00:00.0 offset 0x52, 16-bit).
    pub GGC_REG [
        IVD OFFSET(1) NUMBITS(1) [],
        GMS OFFSET(4) NUMBITS(3) []
    ],
    /// Low half of CLKCFG (MCHBAR 0x0c00, 16-bit) used by PM SLFM setup.
    pub CLKCFG_LOW_REG [
        NO_SLFM OFFSET(7) NUMBITS(1) [],
        SLFM OFFSET(14) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// Device Enable (PCI 00:00.0 offset 0x54, 32-bit).
    pub DEVEN_REG [
        D0F0 OFFSET(0) NUMBITS(1) [],
        D1F0 OFFSET(1) NUMBITS(1) [],
        D2F0 OFFSET(3) NUMBITS(1) [],
        D2F1 OFFSET(4) NUMBITS(1) []
    ],
    /// Active FSB strap and memory clock in MCHBAR CLKCFG (0x0c00, 32-bit).
    pub CLKCFG_REG [
        FSB OFFSET(0) NUMBITS(3) [
            Fsb533 = 1,
            Fsb800 = 2,
            Fsb667 = 3
        ],
        UPDATE_RESET OFFSET(3) NUMBITS(1) [],
        MEMCLK OFFSET(4) NUMBITS(3) [],
        MEMCLK_UPDATE OFFSET(12) NUMBITS(1) [],
        POWER_UP OFFSET(21) NUMBITS(2) []
    ],
    /// DRAM Controller Control (MCHBAR 0x0200, 32-bit).
    pub DCC_REG [
        INTERLEAVED OFFSET(1) NUMBITS(1) [],
        CHANXOR_EN OFFSET(9) NUMBITS(1) [],
        NO_CHANXOR OFFSET(10) NUMBITS(1) [],
        CMD_GATE OFFSET(15) NUMBITS(1) [],
        COMMAND OFFSET(16) NUMBITS(3) [
            Nop = 1,
            AllBankPrecharge = 2,
            Mrs = 3,
            Emrs = 4,
            Cbr = 6,
            Normal = 7
        ],
        INIT_COMPLETE OFFSET(19) NUMBITS(1) [],
        EREG OFFSET(21) NUMBITS(2) [
            Emrs1 = 0,
            Emrs2 = 1,
            Emrs3 = 2
        ]
    ],
    /// Power Management Status / SLFRCS (MCHBAR 0x0f14, 32-bit, W1C).
    ///
    /// Both status bits are write-1-to-clear; `SELF_REFRESH` is cleared by
    /// PWROK or by writing 1, and indicates DRAM entered self-refresh before
    /// reset.
    pub PMSTS_REG [
        SELF_REFRESH OFFSET(0) NUMBITS(1) [],
        WARM_RESET OFFSET(1) NUMBITS(1) []
    ],
    /// RCOMP control register (MCHBAR 0x0400, 32-bit).
    pub RCOMP_CTRL_REG [
        START OFFSET(0) NUMBITS(1) []
    ],
    /// Channel DRAM Control 0 (MCHBAR Cx1230, 32-bit).
    pub DRC0_REG [
        BURST_LEN OFFSET(3) NUMBITS(1) [],
        REFRESH OFFSET(8) NUMBITS(3) [],
        RANKEN OFFSET(24) NUMBITS(4) []
    ],
    /// Channel DRAM Control 1 (MCHBAR Cx1234, 32-bit).
    pub DRC1_REG [
        NOT_POPULATED OFFSET(16) NUMBITS(4) [],
        SSDS OFFSET(24) NUMBITS(8) []
    ],
    /// Channel DRAM Control 2 (MCHBAR Cx1238, 32-bit).
    pub DRC2_REG [
        NOT_POPULATED OFFSET(24) NUMBITS(4) []
    ],
    /// FSBPMC5 (MCHBAR 0x0094, 32-bit).
    pub FSBPMC5_REG [
        NON_ISOCH_DECODE OFFSET(19) NUMBITS(2) []
    ],
    /// DMILCTL2 (DMIBAR 0x0204, 32-bit).
    pub DMILCTL2_REG [
        DEEMPH_EQ OFFSET(10) NUMBITS(2) []
    ],
    /// Egress VC1 resource capability (EPBAR EPVC1RCAP, 0x01c, 32-bit).
    pub EPVC1RCAP_REG [
        VC1_MTS OFFSET(16) NUMBITS(7) []
    ],
    /// Egress/DMI VC1 control (EPVC1RCTL / DMIVC1RCTL, 0x020, 32-bit).
    pub VC1RCTL_REG [
        VC_EN OFFSET(31) NUMBITS(1) [],
        VC_ID OFFSET(24) NUMBITS(3) [],
        ARB_LOAD OFFSET(16) NUMBITS(1) []
    ],
    /// DMI VC misc (DMIBAR 0x200, 32-bit): root-port topology.
    pub DMI200_REG [
        TOPO OFFSET(26) NUMBITS(2) []
    ],
    /// DMI link capabilities (DMIBAR DMILCAP, 0x084, 32-bit).
    pub DMILCAP_REG [
        L1_EXIT_LAT OFFSET(15) NUMBITS(3) [],
        L0S_EXIT_LAT OFFSET(12) NUMBITS(3) []
    ],
    /// Element Self Description (EPBAR/DMIBAR 0x044, 32-bit).
    pub ESD_REG [
        COMPONENT_ID OFFSET(16) NUMBITS(8) []
    ]
];

register_bitfields![u64,
    /// Intel Core/Core2 extended configuration MSR (IA32_EXT_CONFIG, 0xee).
    pub IA32_EXT_CONFIG [
        SLFM_SUPPORTED OFFSET(27) NUMBITS(1) []
    ]
];
