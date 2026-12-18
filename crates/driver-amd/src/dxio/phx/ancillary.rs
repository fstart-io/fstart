// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's EXT_ATTRIBUTES stream: per wrapper an ANC_LIST record, the
//! all-port, controller and per-port strap lists MPIO applies itself
//! (openSIL `MpioCfgAddStrapListPhx` and its callbacks, `InitGlobal-
//! AncillaryData`). RS sends PHY and speed records instead
//! ([`super::super::mpio::ancillary`]); Phoenix boards have none, so this
//! stream has the strap lists only.
//!
//! Record indices are dwords from the stream's start, its one-dword header
//! included. The first port of a wrapper points at the wrapper's ANC_LIST,
//! which points at the all-port, controller and first per-port lists; every
//! other port points at its own per-port list.
use super::{Engine, Policy, strap};
use heapless::Vec;

/// Record types (openSIL `ANC_TYPE`).
const ANCILLARY: u8 = 1;
const ANC_LIST: u8 = 2;
const PERPORT: u8 = 4;
const ALLPORT: u8 = 5;
const CONTROLLER: u8 = 6;

/// The stream's header is an 8-bit dword count.
pub const MAX_DWORDS: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity;

/// A record header: type, ID, length in dwords (the header included).
const fn header(kind: u8, length: u8) -> u32 {
    kind as u32 | (length as u32) << 16
}
/// A short strap: type 0 in bits 2:0, index in 12:3, data in 31:13.
const fn short(index: u16, data: u32) -> u32 {
    (index as u32) << 3 | data << 13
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
        self.push(header(kind, straps.len() as u8 + 1))?;
        for &(index, data) in straps {
            self.push(short(index, data))?;
        }
        Ok(at)
    }
}

/// The straps that apply to every port of a wrapper.
fn all_ports(policy: &Policy) -> [(u16, u32); 7] {
    let tag = u32::from(policy.ten_bit_tag);
    [
        (strap::L0S_EXIT_LATENCY, 7),
        (strap::KILL_GEN5, 1),
        (strap::DLF_LOCAL, policy.dlf_capability.into()),
        (strap::DLF_EXCHANGE, policy.dlf_exchange.into()),
        (strap::TEN_BIT_TAG_COMPLETER, tag),
        (strap::TEN_BIT_TAG_REQUESTER, tag),
        // `AmdAdvertiseEqToHighRateSupport` is off: openSIL clears the
        // default 6.
        (strap::L1_EXIT_LATENCY, 0),
    ]
}

/// The controller straps of wrapper `wrapper`, short ones first.
fn controller(policy: &Policy, wrapper: u8) -> [(u16, u32); 26] {
    let acs = u32::from(policy.acs);
    let aer = u32::from(policy.aer);
    let atomics = u32::from(policy.atomics);
    let ecrc = u32::from(policy.aer || policy.ecrc);
    [
        (strap::SDP_POOL_CR, 0),
        (strap::B5, 3),
        (strap::B6, 3),
        (strap::B7, 4),
        (strap::B8, 4),
        (strap::SDP_UNIT_ID, if wrapper == 0 { 0x10 } else { 0x19 }),
        (strap::CPL_ABORT_ERR, aer),
        (strap::TPH, 1),
        (strap::ACS[0], acs),
        (strap::ACS[1], acs),
        (strap::ACS[2], acs),
        (strap::ACS[3], acs),
        (strap::ACS[4], acs),
        (strap::ACS[5], acs),
        (strap::ACS[6], acs),
        (strap::LTR, policy.ltr.into()),
        // FP7/FP8 (AM5 has OBFF here); OBFF stays off.
        (strap::SWUS_OBFF, 0),
        (strap::DLF_EN, policy.dlf_capability.into()),
        (strap::DPC_EN, 0),
        (strap::UPCONFIGURE, 1),
        (strap::ATOMIC_ROUTING, atomics),
        (strap::ATOMIC_COMPLETER, atomics),
        (strap::MARGIN_IGNORE_C_SKP, 1),
        (strap::AER_EN, aer),
        (strap::ECRC_GEN, ecrc),
        (strap::ECRC_CHECK, ecrc),
    ]
}

/// The per-port straps of `engine`: its ASPM L1 support, nothing else on
/// a port without L1 substates or EQ preset masks.
fn per_port(engine: &Engine) -> Vec<(u16, u32), 11> {
    let port = &engine.port;
    let mut straps = Vec::new();
    let _ = straps.push((strap::PM_SUPPORT, u32::from(port.aspm.l1()) << 1));
    straps
}

/// The stream for `engines` (board order) and each engine's record index,
/// in the same order.
pub fn build(
    policy: &Policy,
    engines: &[Engine],
) -> Result<(Vec<u32, MAX_DWORDS>, Vec<u16, { super::MAX_PORTS }>), Capacity> {
    let mut stream = Stream(Vec::new());
    stream.push(0)?;
    let mut indices: Vec<u16, { super::MAX_PORTS }> = engines.iter().map(|_| 0).collect();
    for wrapper in 0..super::WRAPPERS.len() as u8 {
        let list = stream.at();
        stream.push(header(ANC_LIST, 3))?;
        stream.push(0)?;
        stream.push(0)?;
        let all = stream.list(ALLPORT, &all_ports(policy))?;
        let straps = controller(policy, wrapper);
        let ctrl = stream.at();
        stream.push(header(CONTROLLER, straps.len() as u8 + 2 * 2 + 1))?;
        for (index, data) in straps {
            stream.push(short(index, data))?;
        }
        // The subsystem IDs are long straps: type 1, data in the next dword.
        for (index, data) in [
            (strap::SUBSYS_DEVICE, policy.subsystem.1),
            (strap::SUBSYS_VENDOR, policy.subsystem.0),
        ] {
            stream.push(1 | u32::from(index) << 3)?;
            stream.push(data.into())?;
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
        stream.0[usize::from(list) + 1] = u32::from(ctrl) | u32::from(all) << 16;
        stream.0[usize::from(list) + 2] = u32::from(first);
    }
    stream.0[0] = header(ANCILLARY, stream.0.len() as u8);
    Ok((stream.0, indices))
}
