// SPDX-License-Identifier: MIT OR Apache-2.0
//! DDRIO register models from native/mc_registers.h and mc_reg.c.
//! Unicast lanes stride by 0x200, channels by 0x100; multicast and
//! channel-broadcast apertures are distinct hardware operations.

use super::reut_registers::TrainingFeedback;
use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_bitfields, register_map};

register_bitfields![u32,
    pub DataOffsetComp [
        DRIVE_UP OFFSET(0) NUMBITS(6) [],
        DRIVE_DOWN OFFSET(6) NUMBITS(6) [],
        ODT_UP OFFSET(12) NUMBITS(5) [],
        ODT_DOWN OFFSET(17) NUMBITS(5) [],
        TCO OFFSET(22) NUMBITS(5) [],
        SLEW OFFSET(27) NUMBITS(5) []
    ],
    pub DataComp0 [
        DRIVE_UP OFFSET(0) NUMBITS(6) [],
        DRIVE_DOWN OFFSET(9) NUMBITS(6) [],
        SLEW OFFSET(20) NUMBITS(5) [],
        TCO OFFSET(26) NUMBITS(6) []
    ],
    pub CommandComp [
        SLEW OFFSET(0) NUMBITS(6) [],
        DRIVE_UP OFFSET(12) NUMBITS(6) [],
        DRIVE_DOWN OFFSET(18) NUMBITS(6) []
    ],
    pub ClockComp [
        DRIVE_UP OFFSET(11) NUMBITS(6) [],
        DRIVE_DOWN OFFSET(17) NUMBITS(6) []
    ],
    pub DataOffsetTrain [
        TX_DQ OFFSET(12) NUMBITS(6) [],
        TX_DQS OFFSET(18) NUMBITS(6) [],
        RX_DQS OFFSET(6) NUMBITS(6) [],
        VREF OFFSET(24) NUMBITS(7) []
    ],
    pub RxTrain [
        RCVEN OFFSET(0) NUMBITS(9) [],
        DQS_P OFFSET(9) NUMBITS(6) [],
        EQ OFFSET(15) NUMBITS(5) [],
        DQS_N OFFSET(20) NUMBITS(6) [],
        VREF OFFSET(26) NUMBITS(6) []
    ],
    pub TxTrain [
        DQ OFFSET(0) NUMBITS(9) [],
        DQS OFFSET(9) NUMBITS(9) [],
        EQ OFFSET(20) NUMBITS(6) []
    ],
    pub DataControl0 [
        WL_TRAIN OFFSET(1) NUMBITS(1) [],
        TX_PI_ON OFFSET(7) NUMBITS(1) [],
        RX_TRAIN OFFSET(0) NUMBITS(1) [],
        RL_TRAIN OFFSET(2) NUMBITS(1) [],
        SENSE_AMP_TRAIN OFFSET(3) NUMBITS(1) [],
        FORCE_ODT OFFSET(24) NUMBITS(1) [],
        READ_PREAMBLE OFFSET(29) NUMBITS(1) [],
        VDDQ_HIGH OFFSET(19) NUMBITS(1) [],
        READ_RF_READ OFFSET(20) NUMBITS(1) [],
        READ_RF_WRITE OFFSET(21) NUMBITS(1) [],
        READ_RF_RANK OFFSET(22) NUMBITS(2) [],
        DISABLE_STATIC_ODT OFFSET(26) NUMBITS(1) [],
        STAGGER_ENABLE OFFSET(30) NUMBITS(1) []
    ],
    pub DataControl1 [
        DLL_MASK OFFSET(4) NUMBITS(2) [],
        /// 3-bit SDLL segment [9:7]; bit 10 belongs to RX_BIAS.
        SDLL_SEGMENT OFFSET(7) NUMBITS(3) [],
        RX_BIAS OFFSET(10) NUMBITS(4) [],
        ODT_DELAY OFFSET(14) NUMBITS(4) [],
        ODT_DURATION OFFSET(18) NUMBITS(3) [],
        SENSE_AMP_DELAY OFFSET(21) NUMBITS(4) [],
        SENSE_AMP_DURATION OFFSET(25) NUMBITS(3) [],
        LONG_STAGGER OFFSET(31) NUMBITS(1) []
    ],
    pub DataControl2 [
        WL_LONG_DELAY OFFSET(18) NUMBITS(1) [],
        FORCE_BIAS OFFSET(5) NUMBITS(1) [],
        FORCE_RX OFFSET(6) NUMBITS(1) [],
        LEAKER_COMP OFFSET(7) NUMBITS(2) [],
        RX_STAGGER OFFSET(0) NUMBITS(5) [],
        RX_DQS_AMP OFFSET(9) NUMBITS(4) [],
        RX_CLOCK_STAGGER OFFSET(13) NUMBITS(5) [],
        DDR4 OFFSET(20) NUMBITS(1) [],
        VDDQ_ODT OFFSET(21) NUMBITS(1) [],
        VTT_ODT OFFSET(22) NUMBITS(1) [],
        CONSTANT_Z_TX OFFSET(23) NUMBITS(1) [],
        RX_VREF_PMFC OFFSET(25) NUMBITS(1) [],
        CBEN OFFSET(26) NUMBITS(3) [],
        TX_DESKEW_DISABLE OFFSET(29) NUMBITS(1) [],
        RX_DESKEW_DISABLE OFFSET(30) NUMBITS(1) [],
        SLEW_BYPASS OFFSET(31) NUMBITS(1) []
    ],
    pub VsshiControl [
        TARGET OFFSET(0) NUMBITS(6) [],
        ENABLE OFFSET(6) NUMBITS(1) [],
        PNC_ENABLE OFFSET(8) NUMBITS(1) [],
        BW_DIVIDER OFFSET(14) NUMBITS(2) [],
        VTT_ODT OFFSET(16) NUMBITS(1) [],
        PANIC OFFSET(18) NUMBITS(4) [],
        GAIN_BOOST OFFSET(22) NUMBITS(1) []
    ],
    pub VsshiComp [
        PANIC_VREF OFFSET(0) NUMBITS(6) [],
        VT_OFFSET OFFSET(6) NUMBITS(5) [],
        VT_SLOPE_A OFFSET(11) NUMBITS(3) [],
        VT_SLOPE_B OFFSET(14) NUMBITS(3) [],
        PANIC_UP OFFSET(17) NUMBITS(7) [],
        PANIC_DOWN OFFSET(24) NUMBITS(7) []
    ],
    pub VrefControl [
        BW_DIVIDER OFFSET(2) NUMBITS(2) [],
        HI_BW OFFSET(4) NUMBITS(1) [],
        SLOW_BW OFFSET(8) NUMBITS(1) [],
        SLOPE_BOOST OFFSET(10) NUMBITS(1) [],
        VT_SLOPE OFFSET(12) NUMBITS(6) [],
        OUTPUT_PANIC OFFSET(18) NUMBITS(5) []
    ],
    pub VrefAdjust [
        CA OFFSET(0) NUMBITS(7) [],
        CH1 OFFSET(7) NUMBITS(7) [],
        CA_SLOW_BW OFFSET(29) NUMBITS(1) [],
        CH1_SLOW_BW OFFSET(31) NUMBITS(1) [],
        ENABLE_CA OFFSET(21) NUMBITS(1) [],
        ENABLE_CH1 OFFSET(22) NUMBITS(1) [],
        ENABLE_CH0 OFFSET(23) NUMBITS(1) [],
        HIZ_TIMER OFFSET(24) NUMBITS(2) [],
        VDDQ_HIGH OFFSET(26) NUMBITS(1) []
    ],
    pub VttGen [
        PANIC OFFSET(4) NUMBITS(4) [],
        VSSHI_COMP OFFSET(16) NUMBITS(1) []
    ],
    pub FubControl [
        REF_PI OFFSET(0) NUMBITS(4) [],
        DLL_MASK OFFSET(4) NUMBITS(2) [],
        CMD_TX_EQ OFFSET(13) NUMBITS(2) [],
        EARLY_WEAK_DRIVE OFFSET(15) NUMBITS(2) [],
        CTL_TX_EQ OFFSET(17) NUMBITS(2) [],
        CTL_SR_DRIVE OFFSET(19) NUMBITS(2) [],
        VDDQ_HIGH OFFSET(27) NUMBITS(1) []
    ],
    pub RankPi [
        RANK0 OFFSET(0) NUMBITS(7) [],
        RANK1 OFFSET(7) NUMBITS(7) [],
        RANK2 OFFSET(14) NUMBITS(7) [],
        RANK3 OFFSET(21) NUMBITS(7) []
    ],
    pub CommandCompOffset [
        SLEW OFFSET(0) NUMBITS(5) [],
        DRIVE_UP OFFSET(9) NUMBITS(4) [],
        DRIVE_DOWN OFFSET(13) NUMBITS(4) []
    ],
    pub OdtPowerSavingControl [
        READ OFFSET(0) NUMBITS(8) [],
        WRITE OFFSET(8) NUMBITS(8) [],
        COMMAND OFFSET(16) NUMBITS(8) []
    ],
    pub ClockCompOffset [
        DRIVE_UP OFFSET(8) NUMBITS(4) [],
        DRIVE_DOWN OFFSET(12) NUMBITS(4) []
    ],
    pub DdrMisc [
        FORCE_COMP_UPDATE OFFSET(5) NUMBITS(1) [],
        WAKE_CYCLES OFFSET(0) NUMBITS(2) [],
        SLEEP_CYCLES OFFSET(2) NUMBITS(3) [],
        WEAK_LOCK_LATENCY OFFSET(6) NUMBITS(4) [],
        NO_CHANNEL_INTERLEAVE OFFSET(10) NUMBITS(1) [],
        DDR4 OFFSET(20) NUMBITS(1) [],
        DATA_CLOCK_GATE_DISABLE OFFSET(23) NUMBITS(1) []
    ],
    pub CompControl0 [
        DISABLE_STATIC_ODT OFFSET(3) NUMBITS(1) [],
        ODT_UP_DOWN OFFSET(4) NUMBITS(6) [],
        FIX_ODT_DOWN OFFSET(10) NUMBITS(1) [],
        DQ_DRIVE_VREF OFFSET(11) NUMBITS(4) [],
        DQ_ODT_VREF OFFSET(15) NUMBITS(5) [],
        CMD_DRIVE_VREF OFFSET(20) NUMBITS(4) [],
        CTL_DRIVE_VREF OFFSET(24) NUMBITS(4) [],
        CLK_DRIVE_VREF OFFSET(28) NUMBITS(4) []
    ],
    pub CompControl1 [
        DQ_CELLS OFFSET(0) NUMBITS(4) [],
        DQ_CYCLE OFFSET(4) NUMBITS(1) [],
        CMD_CELLS OFFSET(5) NUMBITS(4) [],
        CMD_CYCLE OFFSET(9) NUMBITS(1) [],
        CTL_CELLS OFFSET(10) NUMBITS(4) [],
        CTL_CYCLE OFFSET(14) NUMBITS(1) [],
        CLK_CELLS OFFSET(15) NUMBITS(4) [],
        CLK_CYCLE OFFSET(19) NUMBITS(1) [],
        VDDQ_HIGH OFFSET(25) NUMBITS(1) [],
        VDDQ_LOW OFFSET(26) NUMBITS(1) [],
        DQ_STATIC_LEGS OFFSET(27) NUMBITS(2) []
    ],
    pub CompControl2 [
        VDDQ_ODT OFFSET(0) NUMBITS(1) [],
        VTT_ODT OFFSET(1) NUMBITS(1) [],
        CBEN OFFSET(17) NUMBITS(3) [],
        CMD_DRIVE_VREF200 OFFSET(20) NUMBITS(4) []
    ],
    pub DataComp1 [
        ODT_UP OFFSET(0) NUMBITS(6) [],
        ODT_DOWN OFFSET(26) NUMBITS(6) []
    ],
    pub CompOverride [ LS_COMP OFFSET(24) NUMBITS(3) [] ],
    pub CompPcu [
        DISABLE OFFSET(0) NUMBITS(1) [],
        FORCE OFFSET(8) NUMBITS(1) []
    ],
    pub DataDllPi [ PHASE_DRIVER_POWER_SAVE OFFSET(31) NUMBITS(1) [] ],
    pub FubDllPi [ PHASE_DRIVER_POWER_SAVE OFFSET(25) NUMBITS(1) [] ],
    pub ClockVsshi [ VTT_COMP_FOR_VSSHI OFFSET(16) NUMBITS(1) [] ],
    // native_init.h SET_EPG_BIOS_POWER_OVERHEAD_{0,1}_CMD differ at bit 8.
    // No wider mailbox parameter layout is assumed here.
    pub MailboxInterface [
        COMMAND_STATUS OFFSET(0) NUMBITS(8) [],
        EPG_OVERHEAD_INDEX OFFSET(8) NUMBITS(1) [],
        RUN_BUSY OFFSET(31) NUMBITS(1) []
    ],
    pub DllBandwidth [
        MT1067 OFFSET(0) NUMBITS(3) [],
        MT1333 OFFSET(3) NUMBITS(3) [],
        MT1600 OFFSET(6) NUMBITS(3) [],
        MT1867 OFFSET(9) NUMBITS(3) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    pub data_lane_registers {
        0x00 => rx_train: [RxTrain::Register; 4] { Read, Write },
        0x10 => rx_per_bit: [u32; 4] { Read, Write },
        0x20 => tx_train: [TxTrain::Register; 4] { Read, Write },
        0x30 => tx_per_bit: [u32; 4] { Read, Write },
        0x40 => _,
        0x48 => tx_crosstalk: u32 { Read, Write },
        0x4c => _,
        0x50 => rx_offset_vdq: [u32; 4] { Read, Write },
        0x60 => feedback: TrainingFeedback::Register { Read, Write },
        0x64 => dll_pi: DataDllPi::Register { Read, Write },
        0x68 => offset_comp: DataOffsetComp::Register { Read, Write },
        0x6c => control1: DataControl1::Register { Read, Write },
        0x70 => control2: DataControl2::Register { Read, Write },
        0x74 => vref_control: VrefControl::Register { Read, Write },
        0x78 => vsshi_control: VsshiControl::Register { Read, Write },
        0x7c => offset_train: DataOffsetTrain::Register { Read, Write },
        0x80 => control0: DataControl0::Register { Read, Write },
        0x84 => vref_adjust: VrefAdjust::Register { Read, Write },
        0x88 => _,
        0x8c => vtt_gen: VttGen::Register { Read, Write },
        0x90 => _: 0x70,
    },
    pub cke_channel_registers {
        0x00 => _,
        0x08 => cmd_pi: RankPi::Register { Read, Write },
        0x0c => _,
        0x18 => control_pi: RankPi::Register { Read, Write },
        0x1c => control: FubControl::Register { Read, Write },
        0x20 => ranks_used: u32 { Read, Write },
        0x24 => _: 0xdc,
    },
    pub clock_channel_registers {
        0x00 => ranks_used: u32 { Read, Write },
        0x04 => _,
        0x08 => comp_offset: ClockCompOffset::Register { Read, Write },
        0x0c => rank_pi: RankPi::Register { Read, Write },
        0x10 => control: FubControl::Register { Read, Write },
        0x14 => _: 0xec,
    },
    pub command_channel_registers {
        0x00 => _,
        0x04 => comp_offset: CommandCompOffset::Register { Read, Write },
        0x08 => cmd_pi: RankPi::Register { Read, Write },
        0x0c => control: FubControl::Register { Read, Write },
        0x10 => _: 0xf0,
    },
    pub cke_control_channel_registers {
        0x00 => _,
        0x14 => comp_offset: u32 { Read, Write },
        0x18 => rank_pi: RankPi::Register { Read, Write },
        0x1c => _: 0xe4,
    },
}
