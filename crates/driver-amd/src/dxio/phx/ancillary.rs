// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's EXT_ATTRIBUTES stream: per wrapper an ANC_LIST record, the
//! all-port, controller and per-port strap lists MPIO applies itself. RS
//! sends PHY and speed records instead
//! ([`super::super::mpio::ancillary`]); Phoenix boards have none, so this
//! stream has the strap lists only.
//!
//! Record indices are dwords from the stream's start, its one-dword header
//! included. The first port of a wrapper points at the wrapper's ANC_LIST,
//! which points at the all-port, controller and first per-port lists; every
//! other port points at its own per-port list.
use super::{Engine, strap};
use crate::dxio::mpio::ancillary::{MAX_DWORDS, Offsets, header};
use heapless::Vec;
use tock_registers::register_bitfields;

register_bitfields![u32,
    /// A strap of a list, 32 bits. A long strap's data is the next dword.
    Strap [
        KIND OFFSET(0) NUMBITS(3) [
            Short = 0,
            Long = 1
        ],
        INDEX OFFSET(3) NUMBITS(10) [],
        /// Of a short strap.
        DATA OFFSET(13) NUMBITS(19) []
    ]
];

/// Record types.
const ANCILLARY: u8 = 1;
const ANC_LIST: u8 = 2;
const PERPORT: u8 = 4;
const ALLPORT: u8 = 5;
const CONTROLLER: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Capacity;

/// A short strap: its index and its data in one dword.
fn short(index: u16, data: u32) -> u32 {
    (Strap::KIND::Short + Strap::INDEX.val(index.into()) + Strap::DATA.val(data)).value
}

struct Stream(Vec<u32, MAX_DWORDS>);
impl Stream {
    fn at(&self) -> u16 {
        self.0.len() as u16
    }
    fn push(&mut self, word: u32) -> Result<(), Capacity> {
        self.0.push(word).map_err(|_| Capacity)
    }
    fn list(&mut self, kind: u8, straps: &[(u16, u32)]) -> Result<u16, Capacity> {
        let at = self.at();
        self.push(header(kind, 0, straps.len() as u8 + 1, 0))?;
        for &(index, data) in straps {
            self.push(short(index, data))?;
        }
        Ok(at)
    }
}

/// The straps of every port of a wrapper: the L0s exit latency, no
/// 32 GT/s, the Data Link Feature's local data and its exchange, 10-bit
/// tags as completer and as requester, and the L1 exit latency. A board
/// port's own strap turns the exchange off again before configure
/// ([`super::pcie::dlf_straps`]); the ports without one keep it.
const ALL_PORTS: [(u16, u32); 7] = [
    (strap::L0S_EXIT_LATENCY, 7),
    (strap::KILL_GEN5, 1),
    (strap::DLF_LOCAL, 1),
    (strap::DLF_EXCHANGE, 1),
    (strap::TEN_BIT_TAG_COMPLETER, 1),
    (strap::TEN_BIT_TAG_REQUESTER, 1),
    // Equalization to the highest rate is not advertised: the
    // default 6 is cleared.
    (strap::L1_EXIT_LATENCY, 0),
];

/// The controller straps of wrapper `wrapper`, short ones first: the
/// capabilities every root port of the die has. AER with completer-abort
/// reporting and ECRC generation and check, TPH, ACS, LTR, the Data Link
/// Feature, link up-configure, the atomic operations; no DPC and no OBFF.
const fn controller(wrapper: u8) -> [(u16, u32); 26] {
    [
        (strap::SDP_POOL_CR, 0),
        (strap::B5, 3),
        (strap::B6, 3),
        (strap::B7, 4),
        (strap::B8, 4),
        (strap::SDP_UNIT_ID, if wrapper == 0 { 0x10 } else { 0x19 }),
        (strap::CPL_ABORT_ERR, 1),
        (strap::TPH, 1),
        (strap::ACS[0], 1),
        (strap::ACS[1], 1),
        (strap::ACS[2], 1),
        (strap::ACS[3], 1),
        (strap::ACS[4], 1),
        (strap::ACS[5], 1),
        (strap::ACS[6], 1),
        (strap::LTR, 1),
        // FP7/FP8 (AM5 has OBFF here); OBFF stays off.
        (strap::SWUS_OBFF, 0),
        (strap::DLF_EN, 1),
        (strap::DPC_EN, 0),
        (strap::UPCONFIGURE, 1),
        (strap::ATOMIC_ROUTING, 1),
        (strap::ATOMIC_COMPLETER, 1),
        (strap::MARGIN_IGNORE_C_SKP, 1),
        (strap::AER_EN, 1),
        (strap::ECRC_GEN, 1),
        (strap::ECRC_CHECK, 1),
    ]
}

/// The subsystem vendor and device of every root port, 1022:1453: long
/// straps, after the short ones of the controller list.
const SUBSYSTEM: [(u16, u32); 2] = [
    (strap::SUBSYS_DEVICE, 0x1453),
    (strap::SUBSYS_VENDOR, 0x1022),
];

/// The controller strap list of a USB4 router's PCIe tunnel:
/// `SDP_UNIT_ID` (`0x7c`) is `0x22` for router 0 and `0x26` for router 1.
fn usb4_controller(router: u8) -> [(u16, u32); 26] {
    [
        (strap::SDP_UNIT_ID, if router == 0 { 0x22 } else { 0x26 }),
        (0x006, 1),
        (strap::TPH, 1),
        (0x014, 0),
        (0x015, 0),
        (0x016, 0),
        (0x021, 1),
        (0x04a, 1),
        (0x04b, 1),
        (0x05f, 0),
        (0x060, 0),
        (0x088, 1),
        (0x089, 1),
        (strap::SUBSYS_DEVICE, 0x1453),
        (0x0fd, 0),
        (0x10b, 2),
        (0x10c, 7),
        (0x114, 0),
        (0x13f, 1),
        (0x140, 1),
        (0x145, 1),
        (0x146, 1),
        (0x154, 0xff),
        (0x163, 1),
        (0x164, 1),
        (0x06f, 0),
    ]
}

/// The per-port straps of `engine`: its ASPM L1 support and optional L1.1/L1.2
/// substates.
fn per_port(engine: &Engine) -> Vec<(u16, u32), 11> {
    /// The ASPM states a port's link capabilities name: L1, not L0s.
    const L1: u32 = 0b10;
    let mut straps = Vec::new();
    let _ = straps.push((strap::PM_SUPPORT, L1));
    if engine.port.clock.l1_substates() {
        for pair in [
            (strap::PM_L1_2, 1),
            (strap::ASPM_L1_2, 1),
            (strap::PM_L1_1, 1),
            (strap::ASPM_L1_1, 1),
            (strap::L1SS_SUPPORT, 1),
            (strap::L1SS_CM_RESTORE_TIME, 0x0a),
            (strap::L1SS_T_PWR_ON_SCALE, 1),
            (strap::L1SS_T_PWR_ON_VALUE, 0x0f),
        ] {
            let _ = straps.push(pair);
        }
    }
    straps
}

/// What [`build`] makes: the stream, each engine's record index, and the
/// record index of each router's USB4-over-PCIe controller strap list.
pub(super) type Built = (
    Vec<u32, MAX_DWORDS>,
    Vec<u16, { super::MAX_PORTS }>,
    [Option<u16>; 2],
);

/// The stream for `engines` (board order) and each engine's record index,
/// in the same order. The routers with a PCIe tunnel (`usb4_pcie`) have
/// their controller strap list on wrapper 0.
pub(super) fn build(usb4_pcie: [bool; 2], engines: &[Engine]) -> Result<Built, Capacity> {
    let mut stream = Stream(Vec::new());
    stream.push(0)?;
    let mut indices: Vec<u16, { super::MAX_PORTS }> = engines.iter().map(|_| 0).collect();
    let mut usb4_indices = [None; 2];
    for wrapper in 0..super::WRAPPERS.len() as u8 {
        let list = stream.at();
        stream.push(header(ANC_LIST, 0, 3, 0))?;
        stream.push(0)?;
        stream.push(0)?;
        let all = stream.list(ALLPORT, &ALL_PORTS)?;
        let straps = controller(wrapper);
        let ctrl = stream.at();
        let dwords = straps.len() + 2 * SUBSYSTEM.len() + 1;
        stream.push(header(CONTROLLER, 0, dwords as u8, 0))?;
        for (index, data) in straps {
            stream.push(short(index, data))?;
        }
        // A long strap is type 1, its data in the next dword.
        for (index, data) in SUBSYSTEM {
            stream.push((Strap::KIND::Long + Strap::INDEX.val(index.into())).value)?;
            stream.push(data)?;
        }
        let mut first = 0;
        for (i, engine) in engines.iter().enumerate() {
            if engine.wrapper != wrapper {
                continue;
            }
            let at = stream.list(PERPORT, &per_port(engine))?;
            indices[i] = if first == 0 {
                first = at;
                list
            } else {
                at
            };
        }
        if wrapper == 0 {
            for (i, slot) in usb4_indices.iter_mut().enumerate() {
                if usb4_pcie[i] {
                    *slot = Some(stream.list(CONTROLLER, &usb4_controller(i as u8))?);
                }
            }
        }
        stream.0[usize::from(list) + 1] =
            (Offsets::FIRST.val(ctrl.into()) + Offsets::SECOND.val(all.into())).value;
        stream.0[usize::from(list) + 2] = u32::from(first);
    }
    stream.0[0] = header(ANCILLARY, 0, stream.0.len() as u8, 0);
    Ok((stream.0, indices, usb4_indices))
}
