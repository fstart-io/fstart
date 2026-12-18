// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's PCIe core straps: the indices openSIL `MpioPcieStrapsPhx.h`
//! names (names redacted there; the descriptions are its comments) and
//! request 0Ch's argument, whose instance is the wrapper (openSIL
//! `WritePcieStrapPhx`: `RBIndex + Wrapper`, RB 0 on the one die), not
//! RS's IOS plus four times the wrapper ([`super::super::mpio::strap`]).

/// AER capability.
pub const AER_EN: u16 = 0x06;
/// TPH supported override.
pub const TPH: u16 = 0x0e;
/// DPC capability.
pub const DPC_EN: u16 = 0x12;
/// Data Link Feature Extended Capability.
pub const DLF_EN: u16 = 0x13;
/// LTR supported override.
pub const LTR: u16 = 0x21;
/// Link up-configure support.
pub const UPCONFIGURE: u16 = 0x3e;
/// ECRC generation and check overrides.
pub const ECRC_GEN: u16 = 0x4a;
pub const ECRC_CHECK: u16 = 0x4b;
/// Completer-abort error reporting.
pub const CPL_ABORT_ERR: u16 = 0x5d;
/// Margining ignores C SKP.
pub const MARGIN_IGNORE_C_SKP: u16 = 0x5f;
/// Slave SDP optional pool credit.
pub const SDP_POOL_CR: u16 = 0x60;
/// ACS: enable, source validation, translation blocking, direct
/// translated P2P, P2P completion redirect, P2P request redirect,
/// upstream forwarding.
pub const ACS: [u16; 7] = [0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x7b];
/// SDP unit ID of the core.
pub const SDP_UNIT_ID: u16 = 0x7c;
/// AtomicOp routing and completer overrides.
pub const ATOMIC_ROUTING: u16 = 0x88;
pub const ATOMIC_COMPLETER: u16 = 0x89;
/// Kill 32 GT/s and PCIe 5.0.
pub const KILL_GEN5: u16 = 0x94;
/// Subsystem vendor and device ID.
pub const SUBSYS_VENDOR: u16 = 0xb3;
pub const SUBSYS_DEVICE: u16 = 0xb4;
/// Unnamed controller straps openSIL sets to 3, 3, 4, 4.
pub const B5: u16 = 0xb5;
pub const B6: u16 = 0xb6;
pub const B7: u16 = 0xb7;
pub const B8: u16 = 0xb8;
/// Switch upstream port OBFF.
pub const SWUS_OBFF: u16 = 0xe9;
/// Port A's straps; port n's are [`PORT_STRIDE`] * n further on.
pub const PM_SUPPORT: u16 = 0x10a;
pub const L1_EXIT_LATENCY: u16 = 0x10b;
pub const L0S_EXIT_LATENCY: u16 = 0x10c;
pub const TEN_BIT_TAG_COMPLETER: u16 = 0x145;
pub const TEN_BIT_TAG_REQUESTER: u16 = 0x146;
/// L1 PM Substates per-port straps (openSIL `MpioCfgPointsPhx.c`).
pub const ASPM_L1_2: u16 = 0x158;
pub const ASPM_L1_1: u16 = 0x159;
pub const PM_L1_2: u16 = 0x15a;
pub const PM_L1_1: u16 = 0x15b;
pub const L1SS_SUPPORT: u16 = 0x15c;
pub const L1SS_CM_RESTORE_TIME: u16 = 0x15e;
pub const L1SS_T_PWR_ON_SCALE: u16 = 0x15f;
pub const L1SS_T_PWR_ON_VALUE: u16 = 0x161;
/// Data Link Feature capabilities: local data, exchange enable.
pub const DLF_LOCAL: u16 = 0x163;
pub const DLF_EXCHANGE: u16 = 0x164;
/// `HOLD_TRAINING_B - HOLD_TRAINING_A` (0x168 - 0xed): the distance of
/// one port's straps from the previous port's.
pub const PORT_STRIDE: u16 = 0x168 - 0xed;

/// Port `port`'s copy of the port-A strap `index`.
pub const fn port(index: u16, port: u8) -> u16 {
    index + port as u16 * PORT_STRIDE
}

/// Request 0Ch's first argument for strap `index` of `wrapper`.
pub const fn argument(wrapper: u8, index: u16) -> u32 {
    (wrapper as u32) << 16 | index as u32
}
