//! Sandy Bridge / Ivy Bridge system-agent register maps: host-bridge PCI

use fstart_core::mmio::{MmioBus, RegisterArrayExt as _};
use fstart_pci::type0_header;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_map! {
    #![bus(MmioBus)]
    /// Host bridge, PCI 00:00.0.
    pub host_bridge_config {
        0x00 => header: type0_header,
        0x40 => epbar: u32 { Read, Write },
        0x44 => epbar_hi: u32 { Read, Write },
        0x48 => mchbar: u32 { Read, Write },
        0x4c => mchbar_hi: u32 { Read, Write },
        0x50 => ggc: GGC::Register { Read, Write },
        0x52 => _,
        0x54 => deven: DEVEN::Register { Read, Write },
        0x58 => pavpc: PAVPC::Register { Read, Write },
        0x5c => dpr: DPR::Register { Read, Write },
        0x60 => pciexbar: PCIEXBAR::Register { Read, Write },
        0x64 => pciexbar_hi: u32 { Read, Write },
        0x68 => dmibar: u32 { Read, Write },
        0x6c => dmibar_hi: u32 { Read, Write },
        0x70 => meseg_base: u32 { Read, Write },
        0x74 => meseg_base_hi: u32 { Read, Write },
        0x78 => meseg_mask: MESEG_MASK::Register { Read, Write },
        0x7c => meseg_mask_hi: u32 { Read, Write },
        0x80 => pam: [u8; 7] { Read, Write },
        0x87 => lac: u8 { Read, Write },
        0x88 => smram: u8 { Read, Write },
        0x89 => _,
        0x90 => remapbase: u32 { Read, Write },
        0x94 => remapbase_hi: u32 { Read, Write },
        0x98 => remaplimit: u32 { Read, Write },
        0x9c => remaplimit_hi: u32 { Read, Write },
        0xa0 => tom: u32 { Read, Write },
        0xa4 => tom_hi: u32 { Read, Write },
        0xa8 => touud: u32 { Read, Write },
        0xac => touud_hi: u32 { Read, Write },
        0xb0 => bdsm: u32 { Read, Write },
        0xb4 => bgsm: u32 { Read, Write },
        0xb8 => tsegmb: u32 { Read, Write },
        0xbc => tolud: u32 { Read, Write },
        0xc0 => _,
        0xdc => skpad: u32 { Read, Write },
        0xe0 => _,
        0xe4 => capid0_a: CAPID0_A::Register { Read },
        0xe8 => capid0_b: CAPID0_B::Register { Read },
        0xec => _,
        0xf3 => didor: DIDOR::Register { Read, Write },
        0xf4 => _: 0xc,
    }
}
use host_bridge_config::Interface as _;

/// Host bridge `DEVEN` PCI config offset (0x54, 32-bit), for `try_read32`.
pub const DEVEN_OFFSET: u16 = 0x54;
/// Host bridge `PAVPC` PCI config offset (0x58, 16-bit lock write).
pub const PAVPC_OFFSET: u16 = 0x58;
/// Host bridge `PCIEXBAR` PCI config offset (0x60, 64-bit), for early CF8.
pub const PCIEXBAR_LO_OFFSET: u8 = 0x60;
pub const PCIEXBAR_HI_OFFSET: u8 = 0x64;

const ADDR_MASK_1M: u32 = 0xfff0_0000;

fn read_addr64(lo: impl Read<DataType = u32>, hi: impl Read<DataType = u32>) -> u64 {
    (u64::from(hi.get()) << 32) | u64::from(lo.get() & ADDR_MASK_1M)
}

pub fn tom_addr(hb: host_bridge_config::Real) -> u64 {
    read_addr64(hb.tom(), hb.tom_hi())
}

pub fn touud_addr(hb: host_bridge_config::Real) -> u64 {
    read_addr64(hb.touud(), hb.touud_hi())
}

pub fn meseg_base_addr(hb: host_bridge_config::Real) -> u64 {
    read_addr64(hb.meseg_base(), hb.meseg_base_hi())
}

pub fn tolud_addr(hb: host_bridge_config::Real) -> u32 {
    hb.tolud().get() & ADDR_MASK_1M
}

pub fn tseg_base(hb: host_bridge_config::Real) -> u32 {
    hb.tsegmb().get() & ADDR_MASK_1M
}

pub fn bgsm_addr(hb: host_bridge_config::Real) -> u32 {
    hb.bgsm().get() & ADDR_MASK_1M
}

pub fn bdsm_addr(hb: host_bridge_config::Real) -> u32 {
    hb.bdsm().get() & ADDR_MASK_1M
}

/// Program a 64-bit host-bridge BAR: write high dword first so a stale
/// upper half cannot transiently decode before the enable bit is set.
pub fn enable_bar64(lo: impl Write<DataType = u32>, hi: impl Write<DataType = u32>, base: u64) {
    hi.set((base >> 32) as u32);
    lo.set((base as u32) | 1);
}

register_bitfields![u8,
    /// DIDOR (Host bridge 0xf3, 8-bit): Device ID override.
    pub DIDOR [
        OVERRIDE OFFSET(0) NUMBITS(3) []
    ]
];

register_bitfields![u16,
    /// GGC (Host bridge 0x50, 16-bit): Graphics Control.
    pub GGC [
        LOCK OFFSET(0) NUMBITS(1) [],
        /// IGD VGA disable.
        IVD OFFSET(1) NUMBITS(1) [],
        /// Graphics mode select: stolen memory in 32 MiB units minus one.
        GMS OFFSET(3) NUMBITS(5) [],
        /// GTT stolen memory size in MiB.
        GGMS OFFSET(8) NUMBITS(2) [
            None = 0,
            Mb1 = 1,
            Mb2 = 2
        ]
    ]
];

register_bitfields![u32,
    /// DEVEN (Host bridge 0x54, 32-bit): Device Enable.
    pub DEVEN [
        HOST OFFSET(0) NUMBITS(1) [],
        PEG12 OFFSET(1) NUMBITS(1) [],
        PEG11 OFFSET(2) NUMBITS(1) [],
        PEG10 OFFSET(3) NUMBITS(1) [],
        IGD OFFSET(4) NUMBITS(1) [],
        D4 OFFSET(7) NUMBITS(1) [],
        PEG60 OFFSET(13) NUMBITS(1) [],
        D7 OFFSET(14) NUMBITS(1) []
    ],
    /// PAVPC (Host bridge 0x58, 32-bit): Protected Audio Video Path Control.
    pub PAVPC [
        LOCK OFFSET(2) NUMBITS(1) []
    ],
    /// DPR (Host bridge 0x5c, 32-bit): DMA Protected Range.
    pub DPR [
        LOCK OFFSET(0) NUMBITS(1) [],
        EPM OFFSET(2) NUMBITS(1) [],
        /// Protected range size in MiB.
        SIZE OFFSET(4) NUMBITS(8) []
    ],
    /// PCIEXBAR (Host bridge 0x60, 32-bit low half of 64-bit): ECAM window.
    pub PCIEXBAR [
        ENABLE OFFSET(0) NUMBITS(1) [],
        LENGTH OFFSET(1) NUMBITS(2) [
            B256 = 0,
            B128 = 1,
            B64 = 2
        ],
        /// Base address bits 31:26.
        ADDRESS OFFSET(26) NUMBITS(6) []
    ],
    /// MESEG_MASK (Host bridge 0x78, 32-bit low half of 64-bit).
    pub MESEG_MASK [
        LOCK OFFSET(10) NUMBITS(1) [],
        STOLEN_EN OFFSET(11) NUMBITS(1) [],
        MASK OFFSET(20) NUMBITS(12) []
    ],
    /// CAPID0_A (Host bridge 0xe4, 32-bit): Capabilities A.
    pub CAPID0_A [
        /// SNB DDR3 maximum frequency cap (DMFC).
        DMFC OFFSET(0) NUMBITS(3) [],
        WRTVREF OFFSET(1) NUMBITS(1) [],
        DIDOE OFFSET(10) NUMBITS(1) [],
        PDCD OFFSET(12) NUMBITS(1) [],
        DDPCD OFFSET(14) NUMBITS(1) [],
        DDRSZ OFFSET(19) NUMBITS(2) [
            Gb16 = 0,
            Gb8 = 1,
            Gb2 = 2,
            Mb512 = 3
        ],
        VTDD OFFSET(23) NUMBITS(1) [],
        ECC_FORCED OFFSET(24) NUMBITS(1) [],
        ECCDIS OFFSET(25) NUMBITS(1) []
    ],
    /// CAPID0_B (Host bridge 0xe8, 32-bit): Capabilities B.
    pub CAPID0_B [
        /// IVB DDR3 maximum frequency cap.
        DMFC OFFSET(4) NUMBITS(3) [],
        PLL_REF100 OFFSET(21) NUMBITS(3) []
    ]
];

register_bitfields![u8,
    /// BIOS_RESET_CPL (MCHBAR 0x5da8, 8-bit).
    pub BIOS_RESET_CPL [
        RST_CPL OFFSET(0) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// INTRDIRCTL (MCHBAR 0x5418, 32-bit): Interrupt Redirection Control.
    pub INTRDIRCTL [
        MODE OFFSET(0) NUMBITS(4) [
            FixedPriority = 4
        ],
        IGD_BIT4 OFFSET(4) NUMBITS(1) [],
        IGD_BIT5 OFFSET(5) NUMBITS(1) []
    ],
    /// PKG_POWER_SKU (MCHBAR 0x5930, 32-bit): Mirrored package TDP.
    pub PKG_POWER_SKU [
        PKG_TDP OFFSET(0) NUMBITS(15) []
    ],
    /// PKG_POWER_SKU_UNIT (MCHBAR 0x5938, 32-bit): Mirrored power units.
    pub PKG_POWER_SKU_UNIT [
        PWR_UNIT OFFSET(0) NUMBITS(4) []
    ],
    /// RP_STATE_CAP (MCHBAR 0x5998, 32-bit): GT RP state capabilities.
    pub RP_STATE_CAP [
        RPN OFFSET(16) NUMBITS(7) []
    ],
    /// SSKPD_HI (MCHBAR 0x5d14, 32-bit): Sticky scratchpad high dword.
    pub SSKPD_HI [
        RAMINIT_MARKER OFFSET(0) NUMBITS(16) [],
        RC6_WORKAROUND OFFSET(31) NUMBITS(1) []
    ],
    /// SAPMCTL (MCHBAR 0x5f00, 32-bit): System Agent PM control.
    pub SAPMCTL [
        SA_CLOCK_GATING OFFSET(0) NUMBITS(1) [],
        ERRATA_9 OFFSET(9) NUMBITS(1) [],
        ERRATA_10 OFFSET(10) NUMBITS(1) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// SAPMTIMERS (MCHBAR 0x5f10, 32-bit): System Agent PM timers.
    pub SAPMTIMERS [
        BRIDGE_TYPE OFFSET(0) NUMBITS(8) []
    ],
    /// VLW (MCHBAR 0x6120, 32-bit): Virtual Legacy Wire control.
    pub VLW [
        DISABLE OFFSET(0) NUMBITS(1) []
    ],
    /// PEGCTL (MCHBAR 0x7010, 32-bit): PEG clock gating control.
    pub PEGCTL [
        CLOCK_GATE_ALL OFFSET(0) NUMBITS(1) []
    ],
    /// Generic bit-0 lock register (MCHBAR PAVP_MSG/UMAGFXCTL/VTDTRKLCK/CRDTLK).
    pub LOCK_BIT0 [
        LOCK OFFSET(0) NUMBITS(1) []
    ],
    /// Generic bit-31 lock register (MCHBAR REQLIM/DMIVCLIM).
    pub LOCK_BIT31 [
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// VT-d unit policy register (VTBAR 0xff0, 32-bit).
    pub VTD_POLICY [
        HDA_ISOLATE OFFSET(29) NUMBITS(1) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// TXT public space 0xfed3_0010 (32-bit): coreboot `wait_txt_clear` bit 0.
    pub TXT_PUBLIC_10 [
        BIT0 OFFSET(0) NUMBITS(1) []
    ]
];

register_bitfields![u8,
    /// TPM locality-0 access/status register (0xfed4_0000, 8-bit).
    pub TPM_ACCESS [
        VALID OFFSET(7) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// GDCRRX: per-lane, per-rank receive timings.
    pub GDCR_RX [
        RCVEN_PI_CODE OFFSET(0) NUMBITS(6) [],
        RX_DQS_P_PI_CODE OFFSET(8) NUMBITS(7) [],
        RCVEN_LOGIC_DELAY OFFSET(16) NUMBITS(3) [],
        RX_DQS_N_PI_CODE OFFSET(20) NUMBITS(7) []
    ],
    /// GDCRTX: per-lane, per-rank transmit timings.
    pub GDCR_TX [
        TX_DQ_PI_CODE OFFSET(0) NUMBITS(6) [],
        TX_DQS_PI_CODE OFFSET(8) NUMBITS(6) [],
        TX_DQS_LOGIC_DELAY OFFSET(15) NUMBITS(3) [],
        TX_DQ_LOGIC_DELAY OFFSET(19) NUMBITS(1) []
    ],
    /// GDCRCMDPICODING: command/control phase interpolators.
    pub CMD_PI_CODING [
        CMD_PI_CODE OFFSET(0) NUMBITS(6) [],
        CTL_PI_CODE_D0 OFFSET(6) NUMBITS(6) [],
        CMD_LOGIC_DELAY OFFSET(12) NUMBITS(1) [],
        CMD_PHASE_DELAY OFFSET(13) NUMBITS(1) [],
        CMD_XOVER_ENABLE OFFSET(14) NUMBITS(1) [],
        CTL_LOGIC_DELAY_D0 OFFSET(15) NUMBITS(1) [],
        CTL_PHASE_DELAY_D0 OFFSET(16) NUMBITS(1) [],
        CTL_XOVER_ENABLE_D0 OFFSET(17) NUMBITS(1) [],
        CTL_PI_CODE_D1 OFFSET(18) NUMBITS(6) [],
        CTL_LOGIC_DELAY_D1 OFFSET(24) NUMBITS(1) [],
        CTL_PHASE_DELAY_D1 OFFSET(25) NUMBITS(1) [],
        CTL_XOVER_ENABLE_D1 OFFSET(26) NUMBITS(1) []
    ],
    /// GDCRTRAININGMOD: data training mode control.
    pub TRAINING_MOD [
        RECEIVE_ENABLE_MODE OFFSET(0) NUMBITS(1) [],
        WRITE_LEVELING_MODE OFFSET(1) NUMBITS(1) [],
        TRAINING_RANK_SEL OFFSET(2) NUMBITS(2) [],
        ENABLE_DQS_WL OFFSET(4) NUMBITS(4) [],
        DQS_LOGIC_DELAY_WL OFFSET(8) NUMBITS(1) [],
        DQ_DQS_TRAINING_RES OFFSET(9) NUMBITS(1) [],
        DELAY_DQ OFFSET(14) NUMBITS(1) [],
        ODT_ALWAYS_ON OFFSET(15) NUMBITS(1) [],
        FORCE_DRIVE_ENABLE OFFSET(20) NUMBITS(1) [],
        DFT_TX_PI_CLK_VIEW OFFSET(21) NUMBITS(1) [],
        DFT_TX_PI_CLK_SWAP OFFSET(22) NUMBITS(1) [],
        EARLY_ODT_EN OFFSET(23) NUMBITS(1) [],
        VREF_GEN_CTL OFFSET(24) NUMBITS(6) [],
        EXT_VREF_SEL OFFSET(30) NUMBITS(1) [],
        TX_FIFO_ALWAYS_ON OFFSET(31) NUMBITS(1) []
    ],
    /// CRCOMPOFST1: drive/ODT compensation offsets.
    pub COMP_OFST_1 [
        DQ_ODT_DOWN OFFSET(0) NUMBITS(3) [],
        DQ_ODT_UP OFFSET(3) NUMBITS(3) [],
        CLK_ODT_DOWN OFFSET(6) NUMBITS(3) [],
        CLK_ODT_UP OFFSET(9) NUMBITS(3) [],
        DQ_DRV_DOWN OFFSET(12) NUMBITS(3) [],
        DQ_DRV_UP OFFSET(15) NUMBITS(3) [],
        CLK_DRV_DOWN OFFSET(18) NUMBITS(3) [],
        CLK_DRV_UP OFFSET(21) NUMBITS(3) [],
        CTL_DRV_DOWN OFFSET(24) NUMBITS(3) [],
        CTL_DRV_UP OFFSET(27) NUMBITS(3) []
    ],
    pub TC_DBP [
        T_RCD OFFSET(0) NUMBITS(4) [],
        T_RP OFFSET(4) NUMBITS(4) [],
        T_AA OFFSET(8) NUMBITS(4) [],
        T_CWL OFFSET(12) NUMBITS(4) [],
        T_RAS OFFSET(16) NUMBITS(8) []
    ],
    pub TC_RAP [
        T_RRD OFFSET(0) NUMBITS(4) [],
        T_RTP OFFSET(4) NUMBITS(4) [],
        T_CKE OFFSET(8) NUMBITS(4) [],
        T_WTR OFFSET(12) NUMBITS(4) [],
        T_FAW OFFSET(16) NUMBITS(8) [],
        T_WR OFFSET(24) NUMBITS(5) [],
        /// Always drive the command bus.
        DIS_3ST OFFSET(29) NUMBITS(1) [],
        T_CMD OFFSET(30) NUMBITS(2) []
    ],
    pub TC_RWP [
        T_RRDR OFFSET(0) NUMBITS(3) [],
        T_RRDD OFFSET(4) NUMBITS(3) [],
        T_WWDR OFFSET(8) NUMBITS(3) [],
        T_WWDD OFFSET(12) NUMBITS(3) [],
        T_RWDRDD OFFSET(16) NUMBITS(3) [],
        T_WRDRDD OFFSET(20) NUMBITS(3) [],
        T_RWSR OFFSET(24) NUMBITS(3) [],
        DEC_WRD OFFSET(27) NUMBITS(1) []
    ],
    pub TC_OTHP [
        T_XPDLL OFFSET(0) NUMBITS(5) [],
        T_XP OFFSET(5) NUMBITS(3) [],
        T_AONPD OFFSET(8) NUMBITS(4) [],
        T_CPDED OFFSET(12) NUMBITS(2) [],
        T_PRPDEN OFFSET(14) NUMBITS(2) [],
        ODT_DELAY_D0 OFFSET(16) NUMBITS(2) [],
        ODT_DELAY_D1 OFFSET(18) NUMBITS(2) []
    ],
    /// Ivy Bridge only.
    pub TC_DTP [
        OVERCLOCK_T_XP OFFSET(12) NUMBITS(1) [],
        OVERCLOCK_T_XPDLL OFFSET(13) NUMBITS(1) []
    ],
    pub TC_RFP [
        OREF_RI OFFSET(0) NUMBITS(8) [],
        REFRESH_HIGH_WM OFFSET(8) NUMBITS(4) [],
        REFRESH_PANIC_WM OFFSET(12) NUMBITS(4) [],
        REFRESH_2X_CONTROL OFFSET(16) NUMBITS(2) []
    ],
    pub TC_RFTP [
        T_REFI OFFSET(0) NUMBITS(16) [],
        T_RFC OFFSET(16) NUMBITS(9) [],
        T_REFIX9 OFFSET(25) NUMBITS(7) []
    ],
    pub TC_SRFTP [
        T_XSDLL OFFSET(0) NUMBITS(12) [],
        T_XS_OFFSET OFFSET(12) NUMBITS(4) [],
        T_ZQOPER OFFSET(16) NUMBITS(10) [],
        T_MOD OFFSET(28) NUMBITS(4) []
    ],
    pub SCHED_CBIT [
        /// Disable the refresh machine during training.
        DIS_REFRESH OFFSET(21) NUMBITS(1) [],
        /// Data scrambling disable.
        DIS_SCRAMBLE OFFSET(28) NUMBITS(1) []
    ],
    pub SP_CMD_CTRL [
        COMMAND OFFSET(0) NUMBITS(16) [],
        RANKSEL_AP OFFSET(16) NUMBITS(2) []
    ],
    pub SUBSEQ_CTRL [
        CMD_EXECUTIONS OFFSET(0) NUMBITS(9) [],
        CMD_DELAY_GAP OFFSET(10) NUMBITS(5) [],
        POST_SSQ_WAIT OFFSET(16) NUMBITS(9) [],
        DATA_DIRECTION OFFSET(26) NUMBITS(2) [
            None = 0,
            Read = 1,
            Write = 2,
            ReadWrite = 3
        ]
    ],
    pub SP_CMD_ADDR [
        ADDRESS OFFSET(0) NUMBITS(16) [],
        ROWBITS OFFSET(16) NUMBITS(3) [],
        BANK OFFSET(20) NUMBITS(3) [],
        RANK OFFSET(24) NUMBITS(2) []
    ],
    pub ADDR_UPDATE [
        INC_ADDR_1 OFFSET(0) NUMBITS(1) [],
        INC_ADDR_8 OFFSET(1) NUMBITS(1) [],
        INC_BANK OFFSET(2) NUMBITS(1) [],
        INC_RANK OFFSET(3) NUMBITS(2) [],
        ADDR_WRAP OFFSET(5) NUMBITS(5) [],
        LFSR_UPD OFFSET(10) NUMBITS(2) [],
        UPD_RATE OFFSET(12) NUMBITS(4) [],
        LFSR_XORS OFFSET(16) NUMBITS(2) []
    ],
    pub SEQ_CTL [
        LOOPS OFFSET(0) NUMBITS(8) [],
        LAST_SUBSEQ OFFSET(18) NUMBITS(2) [],
        AS_TIMER OFFSET(22) NUMBITS(1) []
    ],
    pub IOSAV_STATUS [
        IDLE OFFSET(0) NUMBITS(1) [],
        BUSY OFFSET(1) NUMBITS(1) [],
        DONE OFFSET(2) NUMBITS(1) [],
        ERROR OFFSET(3) NUMBITS(1) [],
        PANIC OFFSET(4) NUMBITS(1) [],
        RCOMP OFFSET(5) NUMBITS(1) [],
        DRAINED OFFSET(6) NUMBITS(1) []
    ],
    pub MC_INIT_STATE_G [
        PURE_SRX OFFSET(0) NUMBITS(1) [],
        DDR_RESET OFFSET(1) NUMBITS(1) [],
        DCLK_ENABLE OFFSET(2) NUMBITS(1) [],
        REFRESH_ENABLE OFFSET(3) NUMBITS(1) [],
        IO_RESET OFFSET(5) NUMBITS(1) [],
        SAFE_SR OFFSET(7) NUMBITS(1) []
    ],
    pub RCOMP_TIMER [
        FIRST_RCOMP_DONE OFFSET(16) NUMBITS(1) []
    ],
    pub MC_BIOS_REQ [
        FREQ OFFSET(0) NUMBITS(8) [],
        REF_100MHZ OFFSET(8) NUMBITS(1) [],
        RUN_BUSY OFFSET(31) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// One channel's view of a byte lane's training registers.
    pub lane_regs {
        0x00 => _,
        0x04 => training_result: [u32; 2] { Read, Write },
        0x0c => _,
        0x10 => rx: [GDCR_RX::Register; 4] { Read, Write },
        0x20 => tx: [GDCR_TX::Register; 4] { Read, Write },
        0x30 => _: 0xd0,
    },

    /// Per-channel clock I/O registers (`Gz(0x0c00, ch)`).
    pub clk_regs {
        0x00 => ranks_used: u32 { Read, Write },
        0x04 => comp: u32 { Read, Write },
        0x08 => _,
        0x14 => pi_code: u32 { Read, Write },
        0x18 => logic_delay: u32 { Read, Write },
        0x1c => _,
        0x20 => dll_fuse: u32 { Read, Write },
        0x24 => _,
        0x3c => debug_mux: u32 { Read, Write },
        0x40 => _: 0xc0,
    },

    /// Per-channel command debug mux (`Gz(0x0e3c, ch)`), holds the write Vref.
    pub cmd_mux_regs {
        0x00 => _,
        0x3c => debug_mux: u32 { Read, Write },
        0x40 => _: 0xc0,
    },

    pub comp_regs {
        0x00 => _,
        0x10 => ofst1: COMP_OFST_1::Register { Read, Write },
        0x14 => _: 0xec,
    },

    pub train_regs {
        0x00 => training_mod: TRAINING_MOD::Register { Read, Write },
        0x04 => result: [u32; 2] { Read, Write },
        0x0c => _: 0xf4,
    },

    pub cmd_regs {
        0x00 => ctl_ranks_used: u32 { Read, Write },
        0x04 => cmd_comp: u32 { Read, Write },
        0x08 => cmd_ctl_comp: u32 { Read, Write },
        0x0c => pi_coding: CMD_PI_CODING::Register { Read, Write },
        0x10 => _: 0xf0,
    },

    /// Memory-controller registers of one channel, or of all channels
    /// through the broadcast bank (`Cx(r, 3)`).
    pub mc_channel {
        0x000 => tc_dbp: TC_DBP::Register { Read, Write },
        0x004 => tc_rap: TC_RAP::Register { Read, Write },
        0x008 => tc_rwp: TC_RWP::Register { Read, Write },
        0x00c => tc_othp: TC_OTHP::Register { Read, Write },
        0x010 => _,
        0x014 => tc_dtp: TC_DTP::Register { Read, Write },
        0x018 => _,
        0x01c => sched_second_cbit: u32 { Read, Write },
        0x020 => sched_cbit: SCHED_CBIT::Register { Read, Write },
        0x024 => roundtrip_latency: u32 { Read, Write },
        0x028 => io_latency: u32 { Read, Write },
        0x02c => _,
        0x034 => scrambling_seed_1: u32 { Read, Write },
        0x038 => scrambling_seed_2_lo: u32 { Read, Write },
        0x03c => scrambling_seed_2_hi: u32 { Read, Write },
        0x040 => bw_serror: [u32; 9] { Read, Write },
        0x064 => _,
        0x080 => bw_mask: [u32; 9] { Read, Write },
        0x0a4 => _,
        0x0a8 => pr_cnt_config: u32 { Read, Write },
        0x0ac => pcit: u32 { Read, Write },
        0x0b0 => pm_pdwn_config: u32 { Read, Write },
        0x0b4 => ecc_inject_count: u32 { Read, Write },
        0x0b8 => ecc_dft: u32 { Read, Write },
        0x0bc => _,
        0x0d0 => wr_add_delay: u32 { Read, Write },
        /// Ivy Bridge only, broadcast bank only.
        0x0d4 => wmm_read_config: u32 { Read, Write },
        0x0d8 => _,
        0x140 => bw_serror_c: [u32; 9] { Read, Write },
        0x164 => _,
        0x200 => sp_cmd_addr: [SP_CMD_ADDR::Register; 4] { Read, Write },
        0x210 => addr_update: [ADDR_UPDATE::Register; 4] { Read, Write },
        0x220 => sp_cmd_ctrl: [SP_CMD_CTRL::Register; 4] { Read, Write },
        0x230 => subseq_ctrl: [SUBSEQ_CTRL::Register; 4] { Read, Write },
        0x240 => address_lfsr: [u32; 4] { Read, Write },
        0x250 => _,
        0x280 => pm_thml_stat: u32 { Read, Write },
        0x284 => seq_ctl: SEQ_CTL::Register { Read, Write },
        0x288 => data_ctl: u32 { Read, Write },
        0x28c => status: IOSAV_STATUS::Register { Read, Write },
        0x290 => tc_zqcal: u32 { Read, Write },
        0x294 => tc_rfp: TC_RFP::Register { Read, Write },
        0x298 => tc_rftp: TC_RFTP::Register { Read, Write },
        0x29c => tc_mr2_shadow: u32 { Read, Write },
        0x2a0 => mc_init_state: u32 { Read, Write },
        0x2a4 => tc_srftp: TC_SRFTP::Register { Read, Write },
        /// Ivy Bridge only, broadcast bank only.
        0x2a8 => mcmnts_spare: u32 { Read, Write },
        0x2ac => iosav_error: u32 { Read, Write },
        0x2b0 => iosav_dc_mask: u32 { Read, Write },
        0x2b4 => _,
        0x340 => error_count: [u32; 9] { Read, Write },
        0x364 => g_error_count: u32 { Read, Write },
        /// Ivy Bridge only.
        0x368 => byte_serror: u32 { Read, Write },
        /// Ivy Bridge only.
        0x36c => byte_serror_c: u32 { Read, Write },
        0x370 => _,
        0x380 => pm_trml_m_config: u32 { Read, Write },
        0x384 => pm_cmd_pwr: u32 { Read, Write },
        0x388 => pm_bw_limit_config: u32 { Read, Write },
        0x38c => wdbwm: u32 { Read, Write },
        0x390 => _: 0x70,
    },

    /// MCHBAR, 32 KiB. Byte-lane training blocks are interleaved with the
    /// clock/command blocks at the lane bases coreboot calls `LANEBASE_*`.
    pub mchbar {
        0x0000 => lane_b0: [lane_regs; 2],
        0x0200 => lane_b1: [lane_regs; 2],
        0x0400 => lane_b2: [lane_regs; 2],
        0x0600 => lane_b3: [lane_regs; 2],
        0x0800 => lane_ecc: [lane_regs; 2],
        0x0a00 => _,
        0x0c00 => clk: [clk_regs; 2],
        0x0e00 => cmd_mux: [cmd_mux_regs; 2],
        0x1000 => lane_b4: [lane_regs; 2],
        0x1200 => lane_b5: [lane_regs; 2],
        0x1400 => lane_b6: [lane_regs; 2],
        0x1600 => lane_b7: [lane_regs; 2],
        0x1800 => comp: [comp_regs; 2],
        0x1a00 => _,
        0x3000 => train: [train_regs; 2],
        0x3200 => cmd: [cmd_regs; 2],
        0x3400 => training_mod: TRAINING_MOD::Register { Read, Write },
        0x3404 => _,
        0x340c => data_comp: u32 { Read, Write },
        0x3410 => _,
        0x3714 => comp_ofst2: u32 { Read, Write },
        0x3718 => _,
        /// Channels 0, 1, (absent 2) and the broadcast bank 3.
        0x4000 => mc: [mc_channel; 4],
        0x5000 => mad_chnl: u32 { Read, Write },
        0x5004 => mad_dimm: [u32; 3] { Read, Write },
        0x5010 => _,
        0x5014 => mad_zr: u32 { Read, Write },
        0x5018 => mcdecs_spare: u32 { Read, Write },
        0x501c => mcdecs_cbit: u32 { Read, Write },
        0x5020 => _,
        /// Ivy Bridge only.
        0x5024 => channel_hash: u32 { Read, Write },
        0x5028 => _,
        0x5030 => mc_init_state_g: MC_INIT_STATE_G::Register { Read, Write },
        0x5034 => mrc_revision: u32 { Read, Write },
        0x5038 => _,
        0x5064 => pm_dll_config: u32 { Read, Write },
        0x5068 => _,
        0x5084 => rcomp_timer: RCOMP_TIMER::Register { Read, Write },
        0x5088 => _,
        0x5090 => ecc_inj_addr_compare: u32 { Read, Write },
        0x5094 => ecc_inj_addr_mask: u32 { Read, Write },
        0x5098 => _,
        0x50fc => mc_lock: u8 { Read, Write },
        0x50fd => _,
        0x5400 => gfxvtbar: u32 { Read, Write },
        0x5404 => gfxvtbar_hi: u32 { Read, Write },
        0x5408 => _,
        0x5410 => vtvc0bar: u32 { Read, Write },
        0x5414 => vtvc0bar_hi: u32 { Read, Write },
        0x5418 => intrdirctl: INTRDIRCTL::Register { Read, Write },
        0x541c => _,
        0x5500 => pavp_msg: LOCK_BIT0::Register { Read, Write },
        0x5504 => _,
        0x5880 => mem_trml_estimation_config: u32 { Read, Write },
        0x5884 => _,
        0x5888 => mem_trml_thresholds_config: u32 { Read, Write },
        0x588c => _,
        0x58a8 => mem_trml_interrupt: u32 { Read, Write },
        0x58ac => _,
        /// Package power SKU and units, mirrored from the MSRs.
        0x5930 => pkg_power_sku: PKG_POWER_SKU::Register { Read, Write },
        0x5934 => _,
        0x5938 => pkg_power_sku_unit: PKG_POWER_SKU_UNIT::Register { Read, Write },
        0x593c => _,
        /// GT RP state capabilities: RPn in [22:16].
        0x5998 => rp_state_cap: RP_STATE_CAP::Register { Read, Write },
        0x599c => _,
        0x59a0 => pkg_power_limit_lo: u32 { Read, Write },
        0x59a4 => pkg_power_limit_hi: u32 { Read, Write },
        0x59a8 => _,
        0x5d10 => sskpd: u32 { Read, Write },
        0x5d14 => sskpd_hi: SSKPD_HI::Register { Read, Write },
        0x5d18 => _,
        0x5da8 => bios_reset_cpl: BIOS_RESET_CPL::Register { Read, Write },
        0x5da9 => _,
        0x5e00 => mc_bios_req: MC_BIOS_REQ::Register { Read, Write },
        0x5e04 => mc_bios_data: u32 { Read, Write },
        0x5e08 => _,
        0x5f00 => sapmctl: SAPMCTL::Register { Read, Write },
        0x5f04 => _,
        0x5f08 => m_comp: u32 { Read, Write },
        0x5f0c => _,
        0x5f10 => sapmtimers: SAPMTIMERS::Register { Read, Write },
        0x5f14 => _,
        /// BANDTIMERS on Sandy Bridge, SAPMTIMERS2 on Ivy Bridge.
        0x5f18 => sapmtimers2_bandtimers_snb: u32 { Read, Write },
        0x5f1c => _,
        /// Ivy Bridge only.
        0x5f20 => bandtimers_ivb: u32 { Read, Write },
        0x5f24 => _,
        0x6008 => hdaudrid: u32 { Read, Write },
        0x600c => _,
        0x6020 => umagfxctl: LOCK_BIT0::Register { Read, Write },
        0x6024 => _,
        0x6030 => vdmbdfbarkvm: u32 { Read, Write },
        0x6034 => vdmbdfbarpavp: u32 { Read, Write },
        0x6038 => _,
        /// Virtual legacy wire control.
        0x6120 => vlw: VLW::Register { Read, Write },
        0x6124 => _,
        0x63fc => vtdtrklck: LOCK_BIT0::Register { Read, Write },
        0x6400 => _,
        0x6800 => reqlim: LOCK_BIT31::Register { Read, Write },
        0x6804 => _,
        0x7000 => dmivclim: LOCK_BIT31::Register { Read, Write },
        0x7004 => _,
        0x7010 => pegctl: PEGCTL::Register { Read, Write },
        0x7014 => _,
        0x740c => crdtctl3: u32 { Read, Write },
        0x7410 => crdtctl4: u32 { Read, Write },
        0x7414 => _,
        0x77fc => crdtlck: LOCK_BIT0::Register { Read, Write },
    }
}
use mchbar::Interface as _;

/// Training registers of `lane` (0..8, 8 is ECC) on `channel`.
pub fn lane(mch: mchbar::Real, channel: usize, lane: usize) -> lane_regs::Real {
    match lane {
        0 => mch.lane_b0().at(channel),
        1 => mch.lane_b1().at(channel),
        2 => mch.lane_b2().at(channel),
        3 => mch.lane_b3().at(channel),
        4 => mch.lane_b4().at(channel),
        5 => mch.lane_b5().at(channel),
        6 => mch.lane_b6().at(channel),
        7 => mch.lane_b7().at(channel),
        8 => mch.lane_ecc().at(channel),
        _ => panic!("Sandy Bridge has nine byte lanes"),
    }
}

/// The memory controller broadcast bank.
pub const BROADCAST: usize = 3;

register_bitfields![u16,
    /// DMI_LCTL (DMIBAR 0x88, 16-bit): DMI Link Control.
    pub DMI_LCTL [
        ASPM OFFSET(0) NUMBITS(2) [
            L0sAndL1 = 3
        ],
        RETRAIN OFFSET(5) NUMBITS(1) []
    ],
    /// DMI_LSTS (DMIBAR 0x8a, 16-bit): DMI Link Status.
    pub DMI_LSTS [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(5) [],
        TRAINING OFFSET(11) NUMBITS(1) []
    ],
    /// VC_RSTS (DMIBAR 0x1a/0x26/0x32/0x3e, 16-bit): Virtual Channel Status.
    pub VC_RSTS [
        NEGOTIATION_PENDING OFFSET(1) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// PVCCAP1 (DMIBAR 0x04, 32-bit): Port VC Capability 1.
    pub PVCCAP1 [
        /// Extended VC count bit 0: VC1 active (coreboot `setbits8(..., 1)`).
        VC1_ACTIVE OFFSET(0) NUMBITS(1) []
    ],
    /// VC_RCTL (DMIBAR 0x14/0x20/0x2c/0x38, 32-bit): Virtual Channel Control.
    pub VC_RCTL [
        TC_MAP OFFSET(0) NUMBITS(8) [],
        VC_ID OFFSET(24) NUMBITS(3) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    /// DMI_LCAP (DMIBAR 0x84, 32-bit): DMI Link Capabilities.
    pub DMI_LCAP [
        MAX_SPEED OFFSET(0) NUMBITS(4) [
            Gen2 = 2
        ],
        L0S_LAT OFFSET(12) NUMBITS(3) [
            Ns128To256 = 2
        ],
        L1_LAT OFFSET(15) NUMBITS(3) [
            Us2To4 = 2
        ]
    ],
    /// LLTC (DMIBAR 0x238, 32-bit).
    pub LLTC [
        ENABLE OFFSET(29) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// One DMI Virtual Channel block (12 bytes: cap, ctl, rsts).
    pub vc_regs {
        0x00 => rcap: u32 { Read, Write },
        0x04 => rctl: VC_RCTL::Register { Read, Write },
        0x08 => _,
        0x0a => rsts: VC_RSTS::Register { Read, Write },
    },

    pub dmi_afe_pair {
        0x00 => reg: u32 { Read, Write },
        0x04 => _: 0x1c,
    },

    pub dmi_afe_bundle {
        0x00 => r900: u32 { Read, Write },
        0x04 => r904: u32 { Read, Write },
        0x08 => r908: u32 { Read, Write },
        0x0c => r90c: u32 { Read, Write },
        0x10 => r910: u32 { Read, Write },
        0x14 => r914: u32 { Read, Write },
        0x18 => _: 0x8,
    },

    pub dmi_afe_lane {
        0x00 => ra00: u32 { Read, Write },
        0x04 => ra04: u32 { Read, Write },
        0x08 => _: 0x8,
    },

    /// DMIBAR (4 KiB).
    pub dmibar {
        0x000 => vcech: u32 { Read, Write },
        0x004 => pvccap1: PVCCAP1::Register { Read, Write },
        0x008 => pvccap2: u32 { Read, Write },
        0x00c => pvcctl: u16 { Read, Write },
        0x00e => _,
        /// VC0, VC1, VCp, VCm at 0x10, 0x1c, 0x28, 0x34.
        0x010 => vc: [vc_regs; 4],
        0x040 => _,
        0x084 => lcap: DMI_LCAP::Register { Read, Write },
        0x088 => lctl: DMI_LCTL::Register { Read, Write },
        0x08a => lsts: DMI_LSTS::Register { Read, Write },
        0x08c => _,
        0x1c4 => uests: u32 { Read, Write },
        0x1c8 => _,
        0x1d0 => cests: u32 { Read, Write },
        0x1d4 => _,
        0x1f8 => cir_1f8: u32 { Read, Write },
        0x1fc => cir_1fc: u32 { Read, Write },
        0x200 => _,
        0x224 => cir_224: u32 { Read, Write },
        0x228 => _,
        0x22c => l0slat: u32 { Read, Write },
        0x230 => _,
        0x238 => lltc: LLTC::Register { Read, Write },
        0x23c => _,
        0x250 => cir_250: u32 { Read, Write },
        0x254 => _,
        0x258 => cir_258: u32 { Read, Write },
        0x25c => _,
        /// Ivy Bridge DMI analog recipe: two lanes groups of 0x20.
        0x700 => afe_700: [dmi_afe_pair; 2],
        0x740 => _,
        0x900 => afe_900: [dmi_afe_bundle; 2],
        0x940 => _,
        0xa00 => afe_a00: [dmi_afe_lane; 4],
        0xa40 => _,
        0xbc0 => cir_bc0: u32 { Read, Write },
        0xbc4 => _,
        0xbc8 => cir_bc8: u32 { Read, Write },
        0xbcc => _,
        0xc00 => afe_c00: u32 { Read, Write },
        0xc04 => afe_c04: u32 { Read, Write },
        0xc08 => afe_c08: u32 { Read, Write },
        0xc0c => afe_c0c: u32 { Read, Write },
        0xc10 => _,
        0xc30 => afe_c30: u32 { Read, Write },
        0xc34 => cir_c34: u32 { Read, Write },
        0xc38 => _,
        0xd04 => cir_d04: u32 { Read, Write },
        0xd08 => _: 0x2f8,
    }
}
