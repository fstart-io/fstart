// SPDX-License-Identifier: MIT OR Apache-2.0
//! Breithorn's ASK-to-bridge mapping and its two IOHC remap banks.
//! V241 AmdNbioPei 75d0ce4e, 75d0e1fb, 75d0e2e3. Match by
//! translated lane, never use the ASK list position as a bridge ID.
use super::{Wrapper, build};
use crate::{
    dxio::mpio::ask::{Ask, Binding, Kind, Lane, Port, Status},
    nbio::iohc::{IohcBridgeCntl, NbProgDeviceRemap},
    smn::{SmnAccess, SmnReg},
};
use heapless::Vec;
use tock_registers::interfaces::{ReadWriteable, Readable};

pub const NATIVE_DEVFNS: [u8; 17] = [
    0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x11, 0x12, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f,
    0x21,
];
pub const TRAINED: u32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Lanes(super::Error),
    Unmatched,
    Slot,
    Conflict,
    Unavailable,
}

pub fn slots(rb: u8) -> Option<usize> {
    match rb {
        0..=3 => Some(17),
        4..=7 => Some(9),
        _ => None,
    }
}

pub const fn harvest(rb: u8) -> SmnReg<Harvest::Register> {
    SmnReg::new(0x13b0_006c + ((rb & 3) as u32) * 0x10_0000)
}

tock_registers::register_bitfields![u32,
    /// IOHC SMN 13b0006ch, 32-bit, banked per large RB. V241
    /// 75d0e0b3 removes wrapper 0 when bit 0 is set.
    pub Harvest [
        WRAPPER0 OFFSET(0) NUMBITS(1) []
    ]
];

pub fn register(rb: u8, slot: usize) -> Option<SmnReg<NbProgDeviceRemap::Register>> {
    (slot < slots(rb)?).then(|| {
        SmnReg::new(
            (if rb < 4 { 0x13b1_00b8 } else { 0x1d41_00b8 })
                + u32::from(rb & 3) * 0x10_0000
                + slot as u32 * 4,
        )
    })
}

/// Brh WritePcieStrapBrh numbers cores by RB, with all bonus lanes
/// sharing instance 8. Only mapped PCIe slots have a strap instance.
pub(crate) fn strap_instance(binding: &Binding) -> Option<usize> {
    let slot = usize::from(binding.slot);
    (slot < slots(binding.ios)?).then_some(if slot < 9 {
        usize::from(binding.ios)
    } else {
        usize::from(BONUS_CORE)
    })
}

/// All Brh bonus lanes share one strap instance regardless of the root bus.
pub const BONUS_CORE: u8 = 8;

/// MpioCfgWrapperBeforeBifurcationBrh, populated wrappers on S4056 V241.
/// These are capability advertisements, not port control register writes.
pub(crate) const WRAPPER_STRAPS: &[(u16, u32)] = &[
    (0xaf, 1), // unconditional wrapper setup
    (0x63, 1), // completer abort
    (0x3b, 3), // multicast
    // ACS capabilities
    (0x7c, 1),
    (0x7d, 1),
    (0x7e, 1),
    (0x7f, 1),
    (0x80, 1),
    (0x81, 1),
    (0x82, 1),
    (0xfd, 1), // ARI forwarding
    (0x16, 1), // lane margining
    (0x18, 1), // native enclosure management
    // Both copies of AER, ECRC generation and ECRC checking must agree.
    (0x07, 1),
    (0xf1, 1),
    (0x4d, 1),
    (0xf3, 1),
    (0x4e, 1),
    (0xf2, 1),
    (0x22, 1), // latency tolerance reporting
    (0x67, 1), // surprise down
];

/// IOHC bridge control, addressed by the logical bridge ID (not slot).
/// `IOHC_BRIDGE_SPACE`, public Brh MpioPortVisibilityBrh.c.
fn bridge_control(rb: u8, logical: u8) -> Option<SmnReg<IohcBridgeCntl::Register>> {
    (usize::from(logical) < slots(rb)?).then(|| bridge_control_raw(rb, logical))
}

const fn bridge_control_raw(rb: u8, logical: u8) -> SmnReg<IohcBridgeCntl::Register> {
    let base = if rb < 4 {
        crate::nbio::iohc::iohc_bridge_cntl(logical as usize).address()
    } else {
        0x1d43_1004 + logical as u32 * 0x400
    };
    SmnReg::new(base + (rb & 3) as u32 * 0x10_0000)
}

/// A large IOHC's logical bridges 17-19, the PCIe6 bridges a 1P Brh does not
/// use. openSIL hides them on every large IOHC (`PcieHideBridgePcie6Tbl`
/// in `GnbEarlyInitTableCommon`, `13B35404/5804/5C04`). Left visible they
/// appear as dev 5 fn 1-3 of every large RB, and two of RB 0's alias RB
/// 1's trained ports (S4056: e0:05.2/05.3 are a0:03.2/03.3, so assigning
/// their buses renumbered the NVMe ports).
pub const PCIE6: core::ops::RangeInclusive<u8> = 17..=19;

/// Hide [`PCIE6`] on large IOHC `rb`.
pub fn hide_pcie6(smn: &impl SmnAccess, rb: u8) -> Result<(), Error> {
    if rb >= 4 {
        return Err(Error::Slot);
    }
    let fields = IohcBridgeCntl::BRIDGE_DIS::SET
        + IohcBridgeCntl::CFG_DIS::SET
        + IohcBridgeCntl::CRS_ENABLE::SET;
    for logical in PCIE6 {
        let reg = smn.reg(bridge_control_raw(rb, logical));
        if reg.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        reg.modify(fields);
        if !fields.matches_all(reg.get()) {
            return Err(Error::Unavailable);
        }
    }
    Ok(())
}

/// MPIO private SMN TxRequesterId: V241 window corroborated by public
/// Brh PORT_SPACE. The callers still own the trained link's RB route.
/// # Safety
/// `mailbox` and `smn` refer to the same exclusive Brh controller and RB.
pub async unsafe fn set_requester(
    mailbox: &mut crate::dxio::mpio::mailbox::Mailbox,
    smn: &impl SmnAccess,
    binding: Binding,
    bus: u8,
    timer: &dyn fstart_core::services::Timer,
) -> Result<(), crate::dxio::mpio::mailbox::Error> {
    use crate::dxio::mpio::mailbox::{Error, msg};
    use crate::nbio::rs::TxRequester;
    let slot = binding.slot;
    let bank = match (binding.ios, slot) {
        (rb @ 0..=7, 0..=8) => u32::from(rb) << 20,
        (0..=3, 9..=16) => 1 << 23,
        _ => return Err(Error::InvalidView),
    };
    let local = if slot < 9 { slot } else { slot - 9 };
    let address = 0x1a34_0084 + bank + (u32::from(local) << 12);
    let read = [address, 0, 0, 0, 0, 0];
    let old = unsafe { mailbox.request(smn, msg::PCIE_PROXY, read, timer).await? }[0];
    if old == u32::MAX {
        return Err(Error::Unavailable);
    }
    let fields = TxRequester::DEVICE.val(u32::from(binding.devfn >> 3))
        + TxRequester::FUNCTION.val(u32::from(binding.devfn & 7))
        + TxRequester::BUS.val(bus.into());
    let write = [address, u32::MAX, fields.modify(old), 0, 0, 0];
    unsafe {
        mailbox.request(smn, msg::PCIE_PROXY, write, timer).await?;
    }
    let actual = unsafe { mailbox.request(smn, msg::PCIE_PROXY, read, timer).await? }[0];
    if actual == u32::MAX || !fields.matches_all(actual) {
        return Err(Error::Unavailable);
    }
    Ok(())
}

tock_registers::register_bitfields![u32,
    /// Brh PCIe core `PCIE_SDP_CTRL` (`0x1a38_018c` + bank, 32-bit, openSIL
    /// `MpioCfgPointsBrh.c`). Sets the core's SDP unit ID so DMA completions
    /// route back to the originating PCIe wrapper.
    pub PcieSdpCtrl [
        /// SDP unit ID (`2` for wrapper 0, `0xf` for bonus wrapper 1).
        UNIT_ID OFFSET(0) NUMBITS(4) []
    ]
];

/// Program `PCIE_SDP_CTRL.UNIT_ID` on a populated Brh PCIe wrapper so upstream
/// DMA read completions route back to the wrapper (`openSIL`
/// `MpioCfgPointsBrh.c`: `2` for wrapper 0, `0xf` for bonus wrapper 1).
/// # Safety
/// `mailbox` and `smn` refer to the same exclusive Brh controller and RB.
pub async unsafe fn set_sdp_unit_id(
    mailbox: &mut crate::dxio::mpio::mailbox::Mailbox,
    smn: &impl SmnAccess,
    ios: u8,
    wrapper: u8,
    timer: &dyn fstart_core::services::Timer,
) -> Result<(), crate::dxio::mpio::mailbox::Error> {
    use crate::dxio::mpio::mailbox::{Error, msg};
    let (bank, unit_id) = match (ios, wrapper) {
        (rb @ 0..=7, 0) => (u32::from(rb) << 20, 2u32),
        (0..=3, 1) => (1 << 23, 0xfu32),
        _ => return Err(Error::InvalidView),
    };
    let address = 0x1a38_018c + bank;
    let read = [address, 0, 0, 0, 0, 0];
    let old = unsafe { mailbox.request(smn, msg::PCIE_PROXY, read, timer).await? }[0];
    if old == u32::MAX {
        return Err(Error::Unavailable);
    }
    let fields = PcieSdpCtrl::UNIT_ID.val(unit_id);
    if !fields.matches_all(old) {
        let write = [address, u32::MAX, fields.modify(old), 0, 0, 0];
        unsafe {
            mailbox.request(smn, msg::PCIE_PROXY, write, timer).await?;
        }
    }
    let actual = unsafe { mailbox.request(smn, msg::PCIE_PROXY, read, timer).await? }[0];
    if actual == u32::MAX || !fields.matches_all(actual) {
        return Err(Error::Unavailable);
    }
    Ok(())
}

pub fn set_visible(smn: &impl SmnAccess, rb: u8, logical: u8, visible: bool) -> Result<(), Error> {
    let reg = smn.reg(bridge_control(rb, logical).ok_or(Error::Slot)?);
    let old = reg.get();
    if old == u32::MAX {
        return Err(Error::Unavailable);
    }
    let fields = IohcBridgeCntl::BRIDGE_DIS.val(u32::from(!visible))
        + IohcBridgeCntl::CFG_DIS.val(u32::from(!visible))
        + IohcBridgeCntl::CRS_ENABLE::SET;
    if !fields.matches_all(old) {
        reg.modify(fields);
    }
    let actual = reg.get();
    if actual == u32::MAX || !fields.matches_all(actual) {
        return Err(Error::Unavailable);
    }
    Ok(())
}

/// Snapshot the inherited remap so that an unsubmitted ABL port is not
/// moved by the native PCIe training pass.
pub fn read_map(smn: &impl SmnAccess, rb: u8) -> Result<[u8; 17], Error> {
    let mut map = [0; 17];
    for (slot, byte) in map
        .iter_mut()
        .enumerate()
        .take(slots(rb).ok_or(Error::Slot)?)
    {
        let value = smn.reg(register(rb, slot).ok_or(Error::Slot)?).get();
        if value == u32::MAX {
            return Err(Error::Unavailable);
        }
        *byte = NbProgDeviceRemap::DEVFN.read(value) as u8;
    }
    Ok(map)
}

/// Match the ASK snapshot; only PCIe entries get bridge IDs. The native table
/// has nine ports in wrapper 0 and eight in wrapper 1. Wrapper 2 is not
/// used by S4056's PCIe rows and is outside this remap table.
pub fn bind(
    wrappers: &[Wrapper],
    ports: &[Port],
    asks: &[Ask],
    inherited: &[[u8; 17]; 8],
) -> Result<Vec<Binding, 32>, Error> {
    if asks.len() != ports.len() || ports.len() > 32 {
        return Err(Error::Unmatched);
    }
    let mut bindings: Vec<Binding, 32> = Vec::new();
    let mut seen = 0u32;
    for (ask_index, ask) in asks.iter().enumerate() {
        let mut found = None;
        for (port_index, port) in ports.iter().enumerate() {
            let (lane, _) = build(wrappers, port, 0).map_err(Error::Lanes)?;
            if Some(port.kind) == ask.kind()
                && u32::from(lane.start) == ask.lane().read(Lane::START)
                && found.replace((port_index, port, lane)).is_some()
            {
                return Err(Error::Conflict);
            }
        }
        let (port_index, port, lane) = found.ok_or(Error::Unmatched)?;
        if seen & (1 << port_index) != 0 {
            return Err(Error::Conflict);
        }
        seen |= 1 << port_index;
        if port.kind != Kind::Pcie {
            continue;
        }
        let local = ask.status().read(Status::LOCAL_PORT_ID) as u8;
        let slot = match (lane.wrapper, local) {
            (0, 0..=8) => local,
            (1, 0..=7) if lane.root_index < 4 => 9 + local,
            _ => return Err(Error::Slot),
        };
        let legal = &NATIVE_DEVFNS[..slots(lane.root_index).ok_or(Error::Slot)?];
        let native = legal[usize::from(slot)];
        let old = inherited[usize::from(lane.root_index)][usize::from(slot)];
        let devfn = if port.device != 0 || port.function != 0 {
            fstart_pci::devfn(port.device, port.function)
        } else if legal.contains(&old) {
            old
        } else {
            native
        };
        let logical_bridge = legal.iter().position(|&d| d == devfn).ok_or(Error::Slot)? as u8;
        if bindings
            .iter()
            .any(|b| b.ios == lane.root_index && (b.slot == slot || b.devfn == devfn))
        {
            return Err(Error::Conflict);
        }
        bindings
            .push(Binding {
                ask: ask_index,
                port: port_index,
                ios: lane.root_index,
                slot,
                devfn,
                logical_bridge,
            })
            .map_err(|_| Error::Slot)?;
    }
    Ok(bindings)
}

/// Bind submitted rows first, retain every legal inherited assignment on
/// the other slots, then fill unused devfns. Never duplicate a devfn or
/// displace a live ABL remap to accommodate an explicit request.
pub fn remap(rb: u8, inherited: &[u8; 17], bindings: &[Binding]) -> Result<[u8; 17], Error> {
    let n = slots(rb).ok_or(Error::Slot)?;
    let legal = &NATIVE_DEVFNS[..n];
    let mut result = [0; 17];
    for b in bindings.iter().filter(|b| b.ios == rb) {
        let slot = usize::from(b.slot);
        if slot >= n
            || !legal.contains(&b.devfn)
            || result[..n].contains(&b.devfn)
            || result[slot] != 0
        {
            return Err(Error::Conflict);
        }
        result[slot] = b.devfn;
    }
    for (slot, &devfn) in inherited[..n].iter().enumerate() {
        if result[slot] == 0 && legal.contains(&devfn) {
            if result[..n].contains(&devfn) {
                return Err(Error::Conflict);
            }
            result[slot] = devfn;
        }
    }
    for slot in 0..n {
        if result[slot] == 0 {
            result[slot] = legal
                .iter()
                .copied()
                .find(|d| !result[..n].contains(d))
                .ok_or(Error::Conflict)?;
        }
    }
    Ok(result)
}

pub fn program(smn: &impl SmnAccess, rb: u8, map: &[u8; 17]) -> Result<(), Error> {
    let n = slots(rb).ok_or(Error::Slot)?;
    for (slot, &devfn) in map[..n].iter().enumerate() {
        if !NATIVE_DEVFNS[..n].contains(&devfn) || map[..slot].contains(&devfn) {
            return Err(Error::Conflict);
        }
    }
    for (slot, &devfn) in map[..n].iter().enumerate() {
        let reg = smn.reg(register(rb, slot).ok_or(Error::Slot)?);
        if reg.get() == u32::MAX {
            return Err(Error::Unavailable);
        }
        reg.modify(NbProgDeviceRemap::DEVFN.val(devfn.into()));
        if reg.read(NbProgDeviceRemap::DEVFN) != u32::from(devfn) {
            return Err(Error::Unavailable);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smn::testing::SmnSpace;
    use zerocopy::FromBytes;

    #[test]
    fn sparse_v241_map_resolves_slot_and_preserves_unsubmitted_port() {
        let wrappers = [
            Wrapper {
                rb: 1,
                id: 0,
                reversed: false,
            },
            Wrapper {
                rb: 1,
                id: 1,
                reversed: false,
            },
        ];
        let board = [Port::pcie(128, 129), Port::pcie(96, 96)];
        let asks = [(1, 2u8), (0, 4)].map(|(i, local)| {
            let (_, a) = build(&wrappers, &board[i], 0).unwrap();
            let mut bytes = [0; 52];
            bytes.copy_from_slice(a.bytes());
            bytes[0x22] = local;
            Ask::read_from_bytes(&bytes).unwrap()
        });
        let mut inherited = [[0; 17]; 8];
        inherited[1][16] = 0x21;
        let bindings = bind(&wrappers, &board, &asks, &inherited).unwrap();
        assert_eq!((bindings[0].slot, bindings[0].devfn), (2, 0x0b));
        assert_eq!((bindings[1].slot, bindings[1].devfn), (13, 0x1d));
        assert_eq!(remap(1, &inherited[1], &bindings).unwrap(), NATIVE_DEVFNS);
        assert_eq!(
            bind(&wrappers, &board, &[asks[0], asks[0]], &inherited),
            Err(Error::Conflict)
        );
    }
    #[test]
    fn mixed_sata_snapshot_matches_rows_without_assigning_a_pcie_slot() {
        let wrappers = [Wrapper {
            rb: 1,
            id: 0,
            reversed: false,
        }];
        let board = [
            Port::pcie(96, 99),
            Port {
                kind: Kind::Sata,
                ..Port::pcie(100, 100)
            },
        ];
        let asks = [1, 0].map(|i| build(&wrappers, &board[i], 0).unwrap().1);
        let bindings = bind(&wrappers, &board, &asks, &[[0; 17]; 8]).unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!((bindings[0].ask, bindings[0].port), (1, 0));
    }

    #[test]
    fn two_banks_limit_entries_and_keep_high_bits() {
        let hw = SmnSpace::default();
        for rb in [1, 5] {
            let table = remap(rb, &[0; 17], &[]).unwrap();
            for slot in 0..slots(rb).unwrap() {
                hw.set(register(rb, slot).unwrap(), 0x44332200);
            }
            program(&hw.smn(), rb, &table).unwrap();
            assert_eq!(hw.get(register(rb, 2).unwrap()), 0x4433220b);
        }
        assert_eq!(register(1, 0).unwrap().address(), 0x13c1_00b8);
        assert_eq!(register(5, 0).unwrap().address(), 0x1d51_00b8);
        assert!(register(5, 9).is_none());
        let control = bridge_control(5, 2).unwrap();
        assert_eq!(control.address(), 0x1d53_1804);
        hw.set(control, 0x40);
        set_visible(&hw.smn(), 5, 2, false).unwrap();
        assert_eq!(hw.get(control), 0x4_0045);
        set_visible(&hw.smn(), 5, 2, true).unwrap();
        assert_eq!(hw.get(control), 0x4_0040);
    }
}
