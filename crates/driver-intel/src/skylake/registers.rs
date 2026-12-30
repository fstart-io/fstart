// SPDX-License-Identifier: MIT OR Apache-2.0
//! MCHBAR register layout from native/mc_registers.h, native_init.h,
//! mc_timing.c and address_decode.c; auxiliary decodes from soc/systemagent.h.
//! Offsets are SKL/KBL, not GM45 aliases.

use super::{phy_registers::*, reut_registers::*};
use fstart_core::mmio::MmioBus;
use tock_registers::{
    Read, RegisterLongName, Write,
    fields::{Field, FieldValue},
    register_bitfields, register_map,
};

/// Read a REUT 64-bit register pair low dword first, then high dword.
/// Do not use this for FIFO transactions.
#[inline]
pub(crate) fn read_dword_pair(pair: reut_dword_pair::Real) -> u64 {
    u64::from(pair.low().get()) | (u64::from(pair.high().get()) << 32)
}

/// Write a REUT 64-bit register pair low dword first, then high dword.
/// Do not use this for FIFO transactions.
#[inline]
pub(crate) fn write_dword_pair(pair: reut_dword_pair::Real, value: u64) {
    pair.low().set(value as u32);
    pair.high().set((value >> 32) as u32);
}

#[inline]
pub(crate) fn read_dword_pair_field<R: RegisterLongName>(
    pair: reut_dword_pair::Real,
    field: Field<u64, R>,
) -> u64 {
    field.read(read_dword_pair(pair))
}

#[inline]
pub(crate) fn modify_dword_pair<R: RegisterLongName>(
    pair: reut_dword_pair::Real,
    field: FieldValue<u64, R>,
) {
    write_dword_pair(pair, field.modify(read_dword_pair(pair)));
}

pub const MCHBAR_BASE: usize = 0xfed1_0000;
pub const MCHBAR_SIZE: usize = 0x8000;

register_bitfields![u32,
    // systemagent_early.c defines only enable bit 0 for these special BARs.
    // Address masks/high-bit and lock semantics are deliberately not inferred.
    pub SaDecode [ ENABLE OFFSET(0) NUMBITS(1) [] ],
    // Native systemagent_early.c publishes these two bits together for memory/PM.
    pub BiosResetComplete [ MEMORY_AND_PM OFFSET(0) NUMBITS(2) [] ],
    pub SaPmControl [ PM_SYNC OFFSET(9) NUMBITS(2) [] ],
    // Each package-limit DWORD; LOCK is meaningful in the HIGH DWORD only.
    pub MchPowerLimit [
        POWER OFFSET(0) NUMBITS(15) [],
        ENABLE OFFSET(15) NUMBITS(1) [],
        CLAMP OFFSET(16) NUMBITS(1) [],
        WINDOW OFFSET(17) NUMBITS(7) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    pub BiosRequest [
        RATIO OFFSET(0) NUMBITS(4) [],
        REFCLK_100 OFFSET(4) NUMBITS(1) [],
        RATIO_MSB OFFSET(5) NUMBITS(1) [],
        ODD_RATIO OFFSET(8) NUMBITS(1) [],
        RUN_BUSY OFFSET(31) NUMBITS(1) []
    ],
    pub BiosData [
        RATIO OFFSET(0) NUMBITS(4) [],
        RATIO_MSB OFFSET(5) NUMBITS(1) [],
        ODD_RATIO OFFSET(8) NUMBITS(1) []
    ],
    pub Compensation [ DONE OFFSET(16) NUMBITS(1) [] ],
    pub MadInter [
        DDR_TYPE OFFSET(0) NUMBITS(2) [
            Ddr4=0,
            Ddr3=1,
            Lpddr3=2
        ],
        CH_L_MAP OFFSET(4) NUMBITS(1) [],
        CH_S_SIZE OFFSET(12) NUMBITS(7) []
    ],
    pub MadDimm [
        L_SIZE OFFSET(0) NUMBITS(6) [],
        L_WIDTH OFFSET(8) NUMBITS(2) [],
        L_RANKS OFFSET(10) NUMBITS(1) [],
        S_SIZE OFFSET(16) NUMBITS(6) [],
        S_WIDTH OFFSET(24) NUMBITS(2) [],
        S_RANKS OFFSET(26) NUMBITS(1) []
    ],
    pub MadIntra [
        DIMM_L_MAP OFFSET(0) NUMBITS(1) [],
        RANK_INTERLEAVE OFFSET(4) NUMBITS(1) [],
        ENHANCED_INTERLEAVE OFFSET(8) NUMBITS(1) [],
        ECC OFFSET(12) NUMBITS(2) []
    ],
    pub ChannelHash [
        MASK OFFSET(6) NUMBITS(14) [],
        LSB OFFSET(24) NUMBITS(3) [],
        ENABLE OFFSET(28) NUMBITS(1) []
    ],
    pub MrParams [
        RANK_WIDTHS OFFSET(0) NUMBITS(8) [],
        MR4_PERIOD OFFSET(8) NUMBITS(16) [],
        DDR4_TS_READOUT OFFSET(24) NUMBITS(1) []
    ],
    pub ReutGlobalError [
        ERRORS OFFSET(0) NUMBITS(2) [],
        DONE OFFSET(16) NUMBITS(2) []
    ],
    pub ReutSequence [
        DUMMY_READS OFFSET(7) NUMBITS(1) [],
        SUBSEQ_START OFFSET(24) NUMBITS(3) [],
        SUBSEQ_END OFFSET(28) NUMBITS(3) [],
        GLOBAL_CONTROL OFFSET(11) NUMBITS(1) [],
        INIT_MODE OFFSET(12) NUMBITS(2) [
            Testing=1,
            Mrs=2,
            Normal=3
        ]
    ],
    pub ReutControl [
        START OFFSET(0) NUMBITS(1) [],
        STOP OFFSET(1) NUMBITS(1) [],
        STOP_ON_ANY_ERROR OFFSET(4) NUMBITS(1) [],
        CLEAR_ERRORS OFFSET(2) NUMBITS(1) []
    ],
    pub CadbMrs [
        GAP OFFSET(0) NUMBITS(3) [],
        GAP_SCALE OFFSET(7) NUMBITS(1) [],
        END OFFSET(16) NUMBITS(3) [],
        WAIT_SCALE OFFSET(28) NUMBITS(1) [],
        WAIT OFFSET(29) NUMBITS(3) []
    ],
    pub CadbWritePointer [ WRITE_ENABLE OFFSET(4) NUMBITS(1) [] ],
    pub OdtControl [
        MPR_TRAIN OFFSET(31) NUMBITS(1) [],
        OVERRIDE OFFSET(0) NUMBITS(4) []
    ],
    pub ControlRanksUsed [ DIS_ODT_STATIC OFFSET(4) NUMBITS(2) [] ],
    pub InitState [
        MRC_DONE OFFSET(0) NUMBITS(1) [],
        REFRESH_ENABLE OFFSET(3) NUMBITS(1) [],
        DONE_ACK OFFSET(5) NUMBITS(1) [],
        MRC_DONE2 OFFSET(7) NUMBITS(1) [],
        SAFE_SR OFFSET(11) NUMBITS(1) [],
        PURE_SR OFFSET(12) NUMBITS(1) [],
        DCLK_ENABLE OFFSET(22) NUMBITS(1) [],
        IO_RESET OFFSET(24) NUMBITS(1) []
    ],
    pub CkeControl [
        OVERRIDE OFFSET(0) NUMBITS(4) [],
        ON OFFSET(16) NUMBITS(4) []
    ],
    pub TcPre [
        TRP OFFSET(0) NUMBITS(6) [],
        TRAS OFFSET(8) NUMBITS(8) [],
        TRTP OFFSET(16) NUMBITS(6) [],
        TWRPRE OFFSET(24) NUMBITS(8) []
    ],
    pub TcAct [
        TFAW OFFSET(0) NUMBITS(6) [],
        TRRD_L OFFSET(8) NUMBITS(4) [],
        TRRD_S OFFSET(12) NUMBITS(4) [],
        DERATING OFFSET(16) NUMBITS(2) []
    ],
    pub TcPowerDown [
        TCKE OFFSET(0) NUMBITS(4) [],
        TXP OFFSET(4) NUMBITS(4) [],
        TXPDLL OFFSET(8) NUMBITS(6) [],
        TPRPDEN OFFSET(14) NUMBITS(2) [],
        TRDPDEN OFFSET(16) NUMBITS(7) [],
        TWRPDEN OFFSET(24) NUMBITS(7) []
    ],
    /// native/odt_power.c profile-1 recipes: eight opaque nibbles, not an impedance encoding.
    pub OdtMatrix [
        ENTRY0 OFFSET(0) NUMBITS(4) [],
        ENTRY1 OFFSET(4) NUMBITS(4) [],
        ENTRY2 OFFSET(8) NUMBITS(4) [],
        ENTRY3 OFFSET(12) NUMBITS(4) [],
        ENTRY4 OFFSET(16) NUMBITS(4) [],
        ENTRY5 OFFSET(20) NUMBITS(4) [],
        ENTRY6 OFFSET(24) NUMBITS(4) [],
        ENTRY7 OFFSET(28) NUMBITS(4) []
    ],
    // TC_RDRD uses a six-bit SG; TC_WRRD alone has a seven-bit SG.
    pub ReadReadTurnaround [
        SG OFFSET(0) NUMBITS(6) [],
        DG OFFSET(8) NUMBITS(6) [],
        DR OFFSET(16) NUMBITS(6) [],
        DD OFFSET(24) NUMBITS(6) []
    ],
    pub Turnaround [
        SG OFFSET(0) NUMBITS(7) [],
        DG OFFSET(8) NUMBITS(6) [],
        DR OFFSET(16) NUMBITS(6) [],
        DD OFFSET(24) NUMBITS(6) []
    ],
    pub TcOdt [
        READ_DURATION OFFSET(0) NUMBITS(3) [],
        READ_DELAY OFFSET(4) NUMBITS(3) [],
        WRITE_DURATION OFFSET(8) NUMBITS(1) [],
        TCL OFFSET(16) NUMBITS(5) [],
        TCWL OFFSET(21) NUMBITS(5) [],
        TAONPD OFFSET(26) NUMBITS(5) []
    ],
    pub Scheduler [
        TECHNOLOGY OFFSET(0) NUMBITS(2) [],
        COMMAND_STRETCH OFFSET(2) NUMBITS(2) [],
        N_TO_ONE OFFSET(4) NUMBITS(3) [],
        ADDRESS_MIRROR OFFSET(8) NUMBITS(2) [],
        X8_DEVICE OFFSET(10) NUMBITS(2) [],
        CPDED OFFSET(12) NUMBITS(3) [],
        COMMAND_THREE_STATE OFFSET(23) NUMBITS(1) [],
        CLOCK_TO_CKE OFFSET(24) NUMBITS(3) [],
        ENABLE_ODT_MATRIX OFFSET(27) NUMBITS(1) []
    ],
    pub RefreshPolicy [
        LOW_WATERMARK OFFSET(0) NUMBITS(8) [],
        HIGH_WATERMARK OFFSET(8) NUMBITS(4) [],
        PANIC_WATERMARK OFFSET(12) NUMBITS(4) [],
        TREFI_X9 OFFSET(25) NUMBITS(7) []
    ],
    pub RefreshTiming [
        TREFI OFFSET(0) NUMBITS(16) [],
        TRFC OFFSET(16) NUMBITS(10) []
    ],
    pub SelfRefreshTiming [
        TXSDLL OFFSET(0) NUMBITS(12) [],
        TXS_OFFSET OFFSET(12) NUMBITS(4) [],
        TZQOPER OFFSET(16) NUMBITS(10) [],
        TMOD OFFSET(26) NUMBITS(5) []
    ],
    pub ZqCalibration [
        PERIOD OFFSET(0) NUMBITS(10) [],
        TZQCS OFFSET(10) NUMBITS(10) []
    ],
    pub Mr2Shadow [
        MR2 OFFSET(0) NUMBITS(14) [],
        SRT_AVAILABLE OFFSET(14) NUMBITS(2) []
    ],
    pub WriteDelay [
        RANK0 OFFSET(0) NUMBITS(2) [],
        RANK1 OFFSET(2) NUMBITS(2) [],
        RANK2 OFFSET(4) NUMBITS(2) [],
        RANK3 OFFSET(6) NUMBITS(2) [],
        DEC_WRD OFFSET(31) NUMBITS(1) []
    ],
    pub DecodeCbit [
        DIS_SINGLE_CHANNEL_SR OFFSET(4) NUMBITS(1) [],
        DIS_OTHER_CHANNEL_STOLEN_REFRESH OFFSET(5) NUMBITS(1) []
    ],
    pub DecodeMisc [ SPARE OFFSET(0) NUMBITS(5) [] ],
    pub RefreshStagger [ DISPLAY_ENABLE OFFSET(14) NUMBITS(1) [] ],
    pub RoundtripLatency [
        RANK0 OFFSET(0) NUMBITS(7) [],
        RANK1 OFFSET(8) NUMBITS(7) [],
        RANK2 OFFSET(16) NUMBITS(7) [],
        RANK3 OFFSET(24) NUMBITS(7) []
    ],
    pub IoLatency [
        RANK0 OFFSET(0) NUMBITS(4) [],
        RANK1 OFFSET(4) NUMBITS(4) [],
        RANK2 OFFSET(8) NUMBITS(4) [],
        RANK3 OFFSET(12) NUMBITS(4) [],
        IO_COMP OFFSET(16) NUMBITS(7) [],
        RFR OFFSET(24) NUMBITS(7) []
    ],
    pub SchedulerCbit [
        DIS_PT_IT OFFSET(6) NUMBITS(1) [],
        DIS_ODT OFFSET(12) NUMBITS(1) []
    ],
    pub SchedulerSecondCbit [
        DIS_SRX_MR4 OFFSET(0) NUMBITS(1) [],
        DIS_BURST_REFRESH_LIMIT OFFSET(2) NUMBITS(1) []
    ],
    pub MaintenanceSpare [ FORCE_X2REF OFFSET(8) NUMBITS(1) [] ],
    pub Pcit [
        CPU OFFSET(0) NUMBITS(8) [],
        GT OFFSET(16) NUMBITS(8) []
    ],
    pub MrCommand [
        ADDRESS OFFSET(0) NUMBITS(8) [],
        DATA OFFSET(8) NUMBITS(8) [],
        RANK OFFSET(16) NUMBITS(2) [],
        COMMAND OFFSET(18) NUMBITS(2) [],
        DEVICE_SKIP OFFSET(20) NUMBITS(9) [],
        ASSUME_IDLE OFFSET(29) NUMBITS(1) [],
        BUSY OFFSET(31) NUMBITS(1) []
    ],
    pub DriverGate [
        BIT10 OFFSET(10) NUMBITS(1) [],
        BIT13 OFFSET(13) NUMBITS(1) []
    ],
    /// Channel DDR scrambler control (MCHBAR + 0x2000/0x2004, 32-bit).
    pub Scramble [
        ENABLE OFFSET(0) NUMBITS(1) [],
        KEY OFFSET(1) NUMBITS(16) [],
        CLOCK_GATE OFFSET(17) NUMBITS(2) [],
        ENABLE_32B OFFSET(19) NUMBITS(2) [],
        BIT21 OFFSET(21) NUMBITS(1) []
    ],
    /// Per-channel power-down idle counter (MCHBAR + 0x4040/0x4440, 32-bit).
    pub ChannelPowerDown [
        IDLE_COUNTER OFFSET(16) NUMBITS(9) []
    ],
    /// Per-channel MC init state (MCHBAR + 0x4254/0x4654, 32-bit).
    pub ChannelInitState [
        SRX_RESET OFFSET(4) NUMBITS(1) []
    ],
    /// Shared power-down configuration (MCHBAR + 0x4c40, 32-bit).
    pub PowerDownConfig [
        IDLE_TIMER OFFSET(0) NUMBITS(12) [],
        APD OFFSET(12) NUMBITS(1) [],
        PPD OFFSET(13) NUMBITS(1) [],
        PPD_DLL_OFF OFFSET(14) NUMBITS(1) []
    ],
    /// Self-refresh configuration (MCHBAR + 0x5060, 32-bit).
    pub SelfRefreshConfig [
        IDLE_TIMER OFFSET(0) NUMBITS(16) [],
        ENABLE OFFSET(16) NUMBITS(1) []
    ],
    /// Stall/drain status (MCHBAR + 0x5074, 32-bit).
    pub StallDrain [
        SELF_REFRESH OFFSET(8) NUMBITS(1) []
    ],
    /// PCU DDR PTM control (MCHBAR + 0x5880, 32-bit).
    pub DdrPtm [
        OLTM_ENABLE OFFSET(0) NUMBITS(1) [],
        CLTM_ENABLE OFFSET(1) NUMBITS(1) [],
        REFRESH_2X OFFSET(2) NUMBITS(2) [],
        EXT_TEMP_ENABLE OFFSET(4) NUMBITS(1) [],
        LOCK OFFSET(5) NUMBITS(1) [],
        PDWN_CONFIG_CTL OFFSET(6) NUMBITS(1) [],
        DISABLE_DRAM_TS OFFSET(7) NUMBITS(1) [],
        DISABLE_TCR OFFSET(8) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    pub HdaAudioRouting [
        DEVICE_NUMBER OFFSET(3) NUMBITS(5) [],
        ENABLE OFFSET(31) NUMBITS(1) []
    ],
    // The native source names this opaque control only by its offset and bit.
    pub SaPreMemControl [ BIT22 OFFSET(22) NUMBITS(1) [] ]
];
register_bitfields![u8,
    pub PowerAwareInterrupts [ PRIORITY OFFSET(0) NUMBITS(3) [Fixed = 4] ]
];
register_bitfields![u64,
    pub CadbProgram [
        ADDRESS OFFSET(0) NUMBITS(17) [],
        BANK OFFSET(24) NUMBITS(4) [],
        CHIP_SELECT OFFSET(32) NUMBITS(4) [],
        COMMAND OFFSET(40) NUMBITS(4) [],
        ODT OFFSET(48) NUMBITS(4) [],
        CKE OFFSET(56) NUMBITS(4) []
    ],
    pub WdbWatermarks [
        LOW OFFSET(0) NUMBITS(8) [],
        HIGH OFFSET(8) NUMBITS(8) [],
        PENDING OFFSET(16) NUMBITS(8) [],
        WRITE_CAS OFFSET(24) NUMBITS(8) [],
        READ_CAS OFFSET(32) NUMBITS(8) [],
        READ_VC1 OFFSET(40) NUMBITS(8) [],
        WRITE_STARVATION OFFSET(48) NUMBITS(8) []
    ],
    pub Qos [
        ISO_WINDOW OFFSET(0) NUMBITS(17) [],
        WRITE_STARVATION_WINDOW OFFSET(17) NUMBITS(11) [],
        READ_STARVATION_WINDOW OFFSET(28) NUMBITS(11) [],
        VC0_READ_COUNT OFFSET(39) NUMBITS(9) [],
        VC1_READ_STARVATION OFFSET(48) NUMBITS(1) [],
        WRITE_STARVATION_ISO OFFSET(49) NUMBITS(1) [],
        READ_STARVATION_ISO OFFSET(50) NUMBITS(1) [],
        DIS_VC0_COUNTER OFFSET(51) NUMBITS(1) []
    ]
];

register_map! {
    #![bus(MmioBus)]
    /// Ordinary REUT register pair: the native controller setup accesses the low
    /// dword first, then the high dword. Do not use this for FIFO transactions.
    pub reut_dword_pair {
        0x00 => low: u32 { Read, Write },
        0x04 => high: u32 { Read, Write },
    },
    /// The eight subsequences of one REUT channel.
    pub reut_subsequences {
        0x00 => entry: [Subsequence::Register; 8] { Read, Write },
        0x20 => _: 8,
    },
    pub control_channel_registers {
        0x00 => _,
        0x18 => rank_pi: RankPi::Register { Read, Write },
        0x1c => control: FubControl::Register { Read, Write },
        0x20 => ranks_used: ControlRanksUsed::Register { Read, Write },
        0x24 => _: 0xdc,
    },
    pub channel_registers {
        0x000 => tc_pre: TcPre::Register { Read, Write },
        0x004 => tc_act: TcAct::Register { Read, Write },
        0x008 => tc_power_down: TcPowerDown::Register { Read, Write },
        0x00c => tc_rdrd: Turnaround::Register { Read, Write },
        0x010 => tc_rdwr: Turnaround::Register { Read, Write },
        0x014 => tc_wrrd: Turnaround::Register { Read, Write },
        0x018 => tc_wrwr: Turnaround::Register { Read, Write },
        0x01c => scheduler: Scheduler::Register { Read, Write },
        0x020 => roundtrip_latency: RoundtripLatency::Register { Read, Write },
        0x024 => io_latency: IoLatency::Register { Read, Write },
        0x028 => sched_cbit: SchedulerCbit::Register { Read, Write },
        0x02c => sched_second_cbit: SchedulerSecondCbit::Register { Read, Write },
        0x030 => _,
        0x03c => pcit: Pcit::Register { Read, Write },
        0x040 => channel_power_down: ChannelPowerDown::Register { Read, Write },
        0x044 => _,
        0x070 => tc_odt: TcOdt::Register { Read, Write },
        0x074 => _,
        0x080 => odt_matrix: OdtMatrix::Register { Read, Write },
        0x084 => _,
        0x100 => wdb_mux: WdbMux::Register { Read, Write },
        0x104 => _,
        0x108 => wdb_write_seed: [u32; 3] { Read, Write },
        0x114 => wdb_read_seed: [u32; 3] { Read, Write },
        0x120 => _,
        0x138 => wdb_lmn: Lmn::Register { Read, Write },
        0x13c => _,
        0x144 => wdb_invert: u32 { Read, Write },
        0x148 => _,
        0x190 => cke: CkeControl::Register { Read, Write },
        0x194 => odt: OdtControl::Register { Read, Write },
        0x198 => cadb_control: CadbControl::Register { Read, Write },
        0x19c => cadb_mrs: CadbMrs::Register { Read, Write },
        0x1a0 => cadb_mux: CadbMux::Register { Read, Write },
        0x1a4 => cadb_seed: [u32; 3] { Read, Write },
        0x1b0 => _,
        0x1bc => cadb_lmn: Lmn::Register { Read, Write },
        0x1c0 => cadb_write_pointer: CadbWritePointer::Register { Read, Write },
        0x1c4 => _,
        0x1c8 => cadb_program: CadbProgram::Register { Read, Write },
        0x1d0 => cadb_loop_count: u32 { Read, Write },
        0x1d4 => _,
        0x200 => wdb_control: WdbControl::Register { Read, Write },
        0x204 => _,
        0x210 => mr_params: MrParams::Register { Read, Write },
        0x214 => mr_command: MrCommand::Register { Read, Write },
        0x218 => _,
        0x228 => ddr4_mpr_temp: u32 { Read, Write },
        0x22c => _,
        0x238 => refresh_policy: RefreshPolicy::Register { Read, Write },
        0x23c => refresh_timing: RefreshTiming::Register { Read, Write },
        0x240 => self_refresh_timing: SelfRefreshTiming::Register { Read, Write },
        0x244 => refresh_stagger: RefreshStagger::Register { Read, Write },
        0x248 => zq_calibration: ZqCalibration::Register { Read, Write },
        0x24c => mr2_shadow: Mr2Shadow::Register { Read, Write },
        0x250 => _,
        0x254 => init_state: ChannelInitState::Register { Read, Write },
        0x258 => _,
        0x260 => energy: [u32; 5] { Read, Write },
        0x274 => _,
        0x278 => write_delay: WriteDelay::Register { Read, Write },
        0x27c => _,
        0x290 => ldat_pdat: LdatPdat::Register { Read, Write },
        0x294 => ldat_sdat: LdatSdat::Register { Read, Write },
        0x298 => _,
        0x29c => ldat_data: [u32; 2] { Read, Write },
        0x2a4 => _,
        0x300 => error_count: [ErrorCounterStatus::Register; 9] { Read },
        0x324 => _,
        0x330 => error_control: ErrorControl::Register { Read, Write },
        0x334 => error_ecc_mask: u32 { Read, Write },
        0x338 => error_data_mask: reut_dword_pair,
        0x340 => error_data: u64 { Read },
        0x348 => error_detail: ErrorDetail::Register { Read },
        0x350 => _,
        0x360 => error_counter_control: [ErrorCounterControl::Register; 9] { Read, Write },
        0x384 => _,
        0x3a0 => mr_content: [u32; 4] { Read, Write },
        0x3b0 => _,
        0x3b8 => mr6_vref: [[u32; 2]; 4] { Read, Write },
        0x3d8 => _,
        0x3fc => maintenance_spare: MaintenanceSpare::Register { Read, Write },
    },
    pub mch_registers {
        0x0000 => data_lane: [[data_lane_registers; 2]; 9],
        0x1200 => cke_channel: [cke_channel_registers; 2],
        0x1400 => command_north: [command_channel_registers; 2],
        0x1600 => _,
        0x1800 => clock_channel: [clock_channel_registers; 2],
        0x1a00 => command_south: [command_channel_registers; 2],
        0x1c00 => control_channel: [control_channel_registers; 2],
        0x1e00 => _,
        0x2000 => scramble: [Scramble::Register; 2] { Read, Write },
        0x2008 => ddr_misc: DdrMisc::Register { Read, Write },
        0x200c => _,
        0x3000 => data_channel: [data_lane_registers; 2],
        0x3200 => command_channel: [command_channel_registers; 2],
        0x3400 => cke_control_channel: [cke_control_channel_registers; 2],
        0x3600 => data_multicast: data_lane_registers,
        0x3700 => _,
        0x3724 => command_dll_pi: FubDllPi::Register { Read, Write },
        0x3728 => _,
        0x3824 => cke_control_dll_pi: FubDllPi::Register { Read, Write },
        0x3828 => _,
        0x3914 => clock_dll_pi: FubDllPi::Register { Read, Write },
        0x3918 => _,
        0x3920 => clock_vsshi: ClockVsshi::Register { Read, Write },
        0x3924 => _,
        0x3a00 => data_comp0: DataComp0::Register { Read },
        0x3a04 => data_comp1: DataComp1::Register { Read },
        0x3a08 => command_comp: CommandComp::Register { Read },
        0x3a0c => control_comp: CommandComp::Register { Read },
        0x3a10 => clock_comp: ClockComp::Register { Read },
        0x3a14 => comp_control0: CompControl0::Register { Read, Write },
        0x3a18 => comp_control1: CompControl1::Register { Read, Write },
        0x3a1c => comp_vsshi: VsshiComp::Register { Read, Write },
        0x3a20 => comp_override: CompOverride::Register { Read, Write },
        0x3a24 => comp_vsshi_control: VsshiControl::Register { Read, Write },
        0x3a28 => comp_control2: CompControl2::Register { Read, Write },
        0x3a2c => _,
        0x4000 => channel: [channel_registers; 2],
        0x4800 => reut_global_control: ReutControl::Register { Read, Write },
        0x4804 => reut_global_error: ReutGlobalError::Register { Read },
        0x4808 => reut_subsequences: [reut_subsequences; 2],
        0x4858 => _,
        0x48a8 => reut_sequence: [[ReutSequence::Register; 2]; 2] { Read, Write },
        0x48b8 => reut_control: [ReutControl::Register; 2] { Read, Write },
        0x48c0 => _,
        0x48d8 => reut_address_start: [reut_dword_pair; 2],
        0x48e8 => reut_address_wrap: [reut_dword_pair; 2],
        0x48f8 => reut_address_current: [TestAddress::Register; 2] { Read },
        0x4908 => reut_address_order: [AddressOrder::Register; 2] { Read, Write },
        0x4910 => reut_address_increment: [reut_dword_pair; 2],
        0x4920 => _,
        0x4930 => reut_rank_map: [u32; 2] { Read, Write },
        0x4938 => _,
        0x4958 => reut_dummy_mask: [u32; 2] { Read, Write },
        0x4960 => reut_dummy_control: [Lmn::Register; 2] { Read, Write },
        0x4968 => _,
        0x4980 => reut_bank_map: [[u32; 2]; 2] { Read, Write },
        0x4990 => _,
        0x49a0 => reut_loop_count: [u32; 2] { Read, Write },
        0x49a8 => _,
        0x4c28 => sched_cbit: SchedulerCbit::Register { Read, Write },
        0x4c2c => sched_second_cbit: SchedulerSecondCbit::Register { Read, Write },
        0x4c30 => _,
        0x4c3c => sched_pcit: Pcit::Register { Read, Write },
        0x4c40 => power_down_config: PowerDownConfig::Register { Read, Write },
        0x4c44 => _,
        0x4c68 => sched_wdbwm: [u32; 2] { Read, Write },
        0x4c70 => _,
        0x4d90 => cke_multicast: CkeControl::Register { Read, Write },
        0x4d94 => odt_multicast: OdtControl::Register { Read, Write },
        0x4d98 => _,
        0x5000 => mad_inter: MadInter::Register { Read, Write },
        0x5004 => mad_intra: [MadIntra::Register; 2] { Read, Write },
        0x500c => mad_dimm: [MadDimm::Register; 2] { Read, Write },
        0x5014 => _,
        0x5018 => decode_misc: DecodeMisc::Register { Read, Write },
        0x501c => decode_cbit: DecodeCbit::Register { Read, Write },
        0x5020 => _,
        0x5024 => channel_hash: ChannelHash::Register { Read, Write },
        0x5028 => _,
        0x5030 => init_state: InitState::Register { Read, Write },
        0x5034 => mrc_revision: u32 { Read, Write },
        0x5038 => _,
        0x5060 => self_refresh_config: SelfRefreshConfig::Register { Read, Write },
        0x5064 => _,
        0x5074 => stall_drain: StallDrain::Register { Read, Write },
        0x5078 => _,
        0x5084 => rcomp_timer: Compensation::Register { Read },
        0x5088 => _,
        0x50fc => mc_lock: u32 { Read, Write },
        0x5100 => _,
        0x5130 => sched_qos: [u32; 2] { Read, Write },
        0x5138 => driver_gate: DriverGate::Register { Read, Write },
        0x513c => _,
        0x5400 => gfx_vtd_bar: SaDecode::Register { Read, Write },
        0x5404 => gfx_vtd_bar_high: u32 { Read, Write },
        0x5408 => edram_bar: SaDecode::Register { Read, Write },
        0x540c => edram_bar_high: u32 { Read, Write },
        0x5410 => vtvc0_bar: SaDecode::Register { Read, Write },
        0x5414 => vtvc0_bar_high: u32 { Read, Write },
        0x5418 => power_aware_interrupts: PowerAwareInterrupts::Register { Read, Write },
        0x5419 => _,
        0x5420 => gdxc_bar: SaDecode::Register { Read, Write },
        0x5424 => gdxc_bar_high: u32 { Read, Write },
        0x5428 => _,
        0x5500 => pavp_message: u32 { Read, Write },
        0x5504 => _,
        0x5880 => ddr_ptm: DdrPtm::Register { Read, Write },
        0x5884 => energy_scale: u32 { Read, Write },
        0x5888 => channel_power_floor: u32 { Read, Write },
        0x588c => _,
        0x5890 => thermal_threshold: [u32; 4] { Read, Write },
        0x58a0 => _,
        0x58a4 => ddr_voltage: u32 { Read, Write },
        0x58a8 => _,
        0x58d0 => thermal_budget: [u32; 4] { Read, Write },
        0x58e0 => rapl_limit: [u32; 2] { Read, Write },
        0x58e8 => _,
        0x59a0 => package_power_limit: [MchPowerLimit::Register; 2] { Read, Write },
        0x59a8 => _,
        0x59b8 => odt_power_saving: OdtPowerSavingControl::Register { Read, Write },
        0x59bc => _,
        0x5d10 => scratchpad: u64 { Read, Write },
        0x5d18 => _,
        0x5da0 => mailbox_data: DllBandwidth::Register { Read, Write },
        0x5da4 => mailbox_interface: MailboxInterface::Register { Read, Write },
        0x5da8 => bios_reset_complete: BiosResetComplete::Register { Read, Write },
        0x5dac => _,
        0x5e00 => bios_request: BiosRequest::Register { Read, Write },
        0x5e04 => bios_data: BiosData::Register { Read },
        0x5e08 => _,
        0x5f00 => sa_pm_control: SaPmControl::Register { Read, Write },
        0x5f04 => _,
        0x5f08 => comp_pcu: CompPcu::Register { Read, Write },
        0x5f0c => _,
        0x6008 => hdaudio_routing: HdaAudioRouting::Register { Read, Write },
        0x600c => _,
        0x6020 => remap_base_lock: u32 { Read, Write },
        0x6024 => _,
        0x6030 => remap_base_readback: u32 { Read, Write },
        0x6034 => remap_limit_readback: u32 { Read, Write },
        0x6038 => _,
        0x63fc => vtd_track_lock: u32 { Read, Write },
        0x6400 => _,
        0x6800 => edram_lock: u32 { Read, Write },
        0x6804 => _,
        0x7000 => bios_reset_lock: u32 { Read, Write },
        0x7004 => _,
        0x701c => sa_pre_mem_control: SaPreMemControl::Register { Read, Write },
        0x7020 => _,
        0x7060 => edram_pm0: u32 { Read, Write },
        0x7064 => _,
        0x7070 => edram_pm1: u32 { Read, Write },
        0x7074 => _,
        0x7080 => edram_pm2: u32 { Read, Write },
        0x7084 => _,
        0x7400 => peg_credit0: [u32; 8] { Read, Write },
        0x7420 => _,
        0x7454 => peg_credit1: [u32; 4] { Read, Write },
        0x7464 => _,
        0x746c => peg_credit2: u32 { Read, Write },
        0x7470 => _,
        0x77fc => ipu_vtd_lock: u32 { Read, Write },
        0x7800 => _,
        0x7bfc => itt_vtd_lock: u32 { Read, Write },
        0x7c00 => _: 0x400,
    },
}
use reut_dword_pair::Interface as _;

/// # Safety
/// The whole 32 KiB MCHBAR must be mapped at `base`, owned exclusively by
/// the caller for the duration of use, and programmed/enabled in host-bridge
/// config space. Individual routines document any PLL/RCOMP sequencing prerequisites.
pub unsafe fn mch_at(base: usize) -> mch_registers::Real {
    assert_eq!(base & (MCHBAR_SIZE - 1), 0);
    unsafe { mch_registers::Real::new(MmioBus::from_addr(base)) }
}

#[cfg(test)]
pub(crate) mod testing {
    extern crate std;
    use super::*;
    use std::boxed::Box;
    #[repr(C, align(32768))]
    pub struct Image(pub [core::cell::UnsafeCell<u32>; MCHBAR_SIZE / 4]);
    pub fn image() -> Box<Image> {
        Box::new(Image(
            [const { core::cell::UnsafeCell::new(0) }; MCHBAR_SIZE / 4],
        ))
    }
    impl Image {
        pub fn set(&self, offset: usize, value: u32) {
            assert_eq!(offset % 4, 0);
            // SAFETY: the simulated registers use interior-mutable storage.
            unsafe {
                self.0[offset / 4].get().write(value);
            }
        }
        pub fn registers(&self) -> mch_registers::Real {
            // SAFETY: aligned in-memory register image, kept alive by caller.
            unsafe { mch_at(self.0.as_ptr() as usize) }
        }
    }
}

register_bitfields![u32,
    /// memory_map_native.c:55–57: unused OCLA high word lock only.
    pub GdxcOclaHigh [ LOCK OFFSET(2) NUMBITS(1) [] ]
];
register_map! {
    #![bus(MmioBus)]
    pub gdxc_registers {
        0x00 => _,
        0x24 => ocla_address_high: GdxcOclaHigh::Register { Read, Write },
    },
}

/// # Safety
/// Own the whole mapped 4 KiB GDXC window exclusively for the duration of use.
/// Its operational MCH decode must correspond to this mapping (virtual
/// aliases are permitted). Only the unused native OCLA lock is supported.
pub unsafe fn gdxc_at(base: usize) -> gdxc_registers::Real {
    assert_eq!(base & 0xfff, 0);
    unsafe { gdxc_registers::Real::new(MmioBus::from_addr(base)) }
}
