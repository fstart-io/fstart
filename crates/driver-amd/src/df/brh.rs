// SPDX-License-Identifier: MIT OR Apache-2.0
//! Breithorn's DF4 discovery: V241 AmdSocSp5BrhPei topology and bus-map
//! readers (0x75d32f1a and 0x75d32d6a). No config-map writes here.
use super::{
    DfReg,
    v4::{self, BusRoute, Df},
};
use fstart_pci::ConfigRegionAccess;

/// Brh DF4.5 has 32 MMIO pairs (`0xD80..0xF7C`) and 16 I/O pairs (`0xD00..0xD7C`).
pub const MMIO_PAIRS: u8 = 32;
pub const IO_PAIRS: u8 = 16;

/// Brh uses the DF4 transport, writing the I/O limit before its base
/// (V241 75d39985h). Destinations are 12-bit DF fabric IDs.
pub fn program<P: ConfigRegionAccess, const RB: usize, const MMIO: usize, const IO: usize>(
    df: &Df<P>,
    plan: &super::plan::Plan<RB, MMIO, IO>,
) -> Result<(), Error> {
    if plan.mmio.iter().any(|route| route.fabric_id > 0xfff)
        || plan.io.iter().any(|route| route.fabric_id > 0xfff)
    {
        return Err(Error::Conflict);
    }
    v4::program_windows(
        df,
        v4::MmioRules {
            pairs: MMIO_PAIRS,
            extension: true,
        },
        &plan.mmio,
        &plan.io,
        true,
        IO_PAIRS,
    );
    Ok(())
}
use heapless::Vec;
use tock_registers::{interfaces::Readable, register_bitfields};

register_bitfields![u32,
    /// F4x1A8 socket count (minus one), 32-bit.
    SocketCount [ MINUS_ONE OFFSET(30) NUMBITS(2) [] ],
    /// F4x184 total dies, 32-bit.
    DieCount [ TOTAL OFFSET(0) NUMBITS(8) [] ],
    /// F0x50 instance fabric ID, 32-bit.
    InstanceFabricId [ ID OFFSET(8) NUMBITS(8) [] ],
    /// F7x208 + 16n, 32-bit Brh DRAM decode control. V241 compares
    /// these fields across the socket and per-CS decoder views.
    DramControl [
        VALID OFFSET(0) NUMBITS(1) [],
        INTERLEAVE_DIE OFFSET(4) NUMBITS(1) [],
        INTERLEAVE_SOCKET OFFSET(5) NUMBITS(2) [],
        DESTINATION OFFSET(16) NUMBITS(12) []
    ],
    /// D18F6x410, 32-bit. V241 75d0477a tests the low byte for zero to
    /// select the small/large PCIe wrapper templates.
    Package [
        SELECTOR OFFSET(0) NUMBITS(8) []
    ]
];

const SOCKET_COUNT: DfReg<SocketCount::Register> = DfReg::new(4, 0x1a8);
const DIE_COUNT: DfReg<DieCount::Register> = DfReg::new(4, 0x184);
/// F0x44, 32-bit. V241 tests the entire register for zero.
const INSTANCE_STATE: DfReg = DfReg::new(0, 0x44);
const INSTANCE_FABRIC_ID: DfReg<InstanceFabricId::Register> = DfReg::new(0, 0x50);
const FIRST_IOS: u8 = 0x28;

const PACKAGE: DfReg<Package::Register> = DfReg::new(6, 0x410);

/// Read the DF package selector (`D18F6x410[7:0]`): `true` for the large
/// wrapper template, `None` if config space reads all-ones.
pub fn is_large_package<P: ConfigRegionAccess>(df: &Df<P>) -> Option<bool> {
    let raw = df.reg(PACKAGE).get();
    (raw != u32::MAX).then(|| Package::SELECTOR.read(raw) != 0)
}
const PRIMARY_IOS: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Root {
    pub socket: u8,
    /// Physical IOS ordinal, not bus number or fabric ID.
    pub ordinal: u8,
    pub route: BusRoute,
}

/// Socket count reported by DF node 0 (`F4x1A8[31:30] + 1`), verified against
/// `F4x184[7:0]` (one IOD per socket on Brh).
pub fn socket_count<P: ConfigRegionAccess>(df: &Df<P>) -> Option<u8> {
    let raw_s = df.reg(SOCKET_COUNT).get();
    let raw_d = df.reg(DIE_COUNT).get();
    if raw_s == u32::MAX || raw_d == u32::MAX {
        return None;
    }
    let sockets = SocketCount::MINUS_ONE.read(raw_s) as u8 + 1;
    let dies = DieCount::TOTAL.read(raw_d) as u8;
    (matches!(sockets, 1 | 2) && dies == sockets).then_some(sockets)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Topology,
    Route(v4::Error),
    Order,
    Unrouted,
    Conflict,
    Primary,
}

/// Brh DRAM decoders as V241 AmdFabricBrhDxe reads them at 555ch–5e46h.
/// Returns `(base, exclusive end, normalized CS mask)`; never equate
/// the destination fabric ID with a channel index.
pub fn dram_domains<P: ConfigRegionAccess>(df: &Df<P>) -> Option<Vec<(u64, u64, u16), 20>> {
    use tock_registers::LocalRegisterCopy;
    const BASE: DfReg = DfReg::new(7, 0x200);
    const LIMIT: DfReg = DfReg::new(7, 0x204);
    const CONTROL: DfReg<DramControl::Register> = DfReg::new(7, 0x208);
    let mut local = [[None; 4]; 12];
    let decode = |word: u32| {
        let r = LocalRegisterCopy::<u32, DramControl::Register>::new(word);
        r.is_set(DramControl::VALID).then(|| {
            (
                r.read(DramControl::DESTINATION),
                r.read(DramControl::INTERLEAVE_DIE),
                r.read(DramControl::INTERLEAVE_SOCKET),
            )
        })
    };
    for (cs, bank) in local.iter_mut().enumerate() {
        for (slot, decoded) in bank.iter_mut().enumerate() {
            let word = df.instance(CONTROL.at(slot as u8, 16), cs as u8).get();
            if word != u32::MAX {
                *decoded = decode(word);
            }
        }
    }
    let mut ranges = Vec::new();
    for rule in 0..20 {
        let word = df.instance(CONTROL.at(rule, 16), 0x22).get();
        if word == u32::MAX {
            return None;
        }
        let Some(key) = decode(word) else {
            continue;
        };
        let base = df.instance(BASE.at(rule, 16), 0x22).get();
        let limit = df.instance(LIMIT.at(rule, 16), 0x22).get();
        if base > limit || limit == u32::MAX {
            return None;
        }
        let channels = local
            .iter()
            .enumerate()
            .filter(|(_, bank)| bank.contains(&Some(key)))
            .fold(0u16, |mask, (i, _)| mask | (1 << i));
        ranges
            .push((
                u64::from(base) << 28,
                (u64::from(limit) + 1) << 28,
                channels,
            ))
            .ok()?;
    }
    Some(ranges)
}

/// Multi-socket Brh DRAM decoders across `0..sockets`: returns
/// `(base, exclusive end, socket, normalized CS mask)` where `socket == u8::MAX`
/// indicates a socket-interleaved (NPS0) rule.
pub fn dram_domains_multi<P: ConfigRegionAccess>(
    sockets: u8,
    df_of: impl Fn(u8) -> Df<P>,
) -> Option<Vec<(u64, u64, u8, u16), 20>> {
    use tock_registers::LocalRegisterCopy;
    const BASE: DfReg = DfReg::new(7, 0x200);
    const LIMIT: DfReg = DfReg::new(7, 0x204);
    const CONTROL: DfReg<DramControl::Register> = DfReg::new(7, 0x208);
    if !matches!(sockets, 1 | 2) {
        return None;
    }
    let decode = |word: u32| {
        let r = LocalRegisterCopy::<u32, DramControl::Register>::new(word);
        r.is_set(DramControl::VALID).then(|| {
            (
                r.read(DramControl::DESTINATION),
                r.read(DramControl::INTERLEAVE_DIE),
                r.read(DramControl::INTERLEAVE_SOCKET),
            )
        })
    };
    let mut local = [[[None; 4]; 12]; 2];
    for (s, sock_local) in local.iter_mut().take(usize::from(sockets)).enumerate() {
        let df = df_of(s as u8);
        for (cs, bank) in sock_local.iter_mut().enumerate() {
            for (slot, decoded) in bank.iter_mut().enumerate() {
                let word = df.instance(CONTROL.at(slot as u8, 16), cs as u8).get();
                if word != u32::MAX {
                    *decoded = decode(word);
                }
            }
        }
    }
    let df0 = df_of(0);
    let mut ranges = Vec::new();
    for rule in 0..20 {
        let word = df0.instance(CONTROL.at(rule, 16), 0x22).get();
        if word == u32::MAX {
            return None;
        }
        let Some(key) = decode(word) else {
            continue;
        };
        let base = df0.instance(BASE.at(rule, 16), 0x22).get();
        let limit = df0.instance(LIMIT.at(rule, 16), 0x22).get();
        if base > limit || limit == u32::MAX {
            return None;
        }
        let mut matched_socket = None;
        let mut matched_mask = 0u16;
        for (s, sock_bank) in local.iter().take(usize::from(sockets)).enumerate() {
            let mask = sock_bank
                .iter()
                .enumerate()
                .filter(|(_, bank)| bank.contains(&Some(key)))
                .fold(0u16, |acc, (i, _)| acc | (1 << i));
            if mask != 0 {
                if matched_socket.is_some() {
                    matched_socket = Some(u8::MAX);
                    matched_mask |= mask;
                } else {
                    matched_socket = Some(s as u8);
                    matched_mask = mask;
                }
            }
        }
        let socket = if key.2 != 0 {
            u8::MAX
        } else {
            matched_socket.unwrap_or(0)
        };
        ranges
            .push((
                u64::from(base) << 28,
                (u64::from(limit) + 1) << 28,
                socket,
                matched_mask,
            ))
            .ok()?;
    }
    Some(ranges)
}

/// Read the DF state left by the PSP on a single-socket Brh system.
pub fn roots_1p<P: ConfigRegionAccess>(
    df: &Df<P>,
    model_zero: bool,
    order: &[u8],
) -> Result<Vec<Root, 8>, Error> {
    if df.reg(SOCKET_COUNT).read(SocketCount::MINUS_ONE) != 0
        || df.reg(DIE_COUNT).read(DieCount::TOTAL) != 1
    {
        return Err(Error::Topology);
    }
    let ids = read_ios_ids(df)?;
    let routes = read_routes(df, model_zero)?;
    bind(&ids, &routes, order)
}

/// Read the DF state left by the PSP on a 1P or 2P Brh system.
pub fn roots_multi<P: ConfigRegionAccess>(
    sockets: u8,
    df_of: impl Fn(u8) -> Df<P>,
    model_zero: bool,
    orders: &[&[u8]],
) -> Result<Vec<Root, 16>, Error> {
    if !matches!(sockets, 1 | 2) || orders.len() != usize::from(sockets) {
        return Err(Error::Topology);
    }
    let df0 = df_of(0);
    if socket_count(&df0) != Some(sockets) {
        return Err(Error::Topology);
    }
    let routes = read_routes(&df0, model_zero)?;
    let mut all = Vec::new();
    for socket in 0..sockets {
        let df = df_of(socket);
        let ids = read_ios_ids(&df)?;
        let order = orders[usize::from(socket)];
        if ids.iter().flatten().count() != order.len() {
            return Err(Error::Order);
        }
        for &ordinal in order {
            let fabric_id = ids
                .get(usize::from(ordinal))
                .copied()
                .flatten()
                .ok_or(Error::Order)?;
            // On 2P Brh (DF4.5), node 1's F0x50 already carries the full
            // fabric ID (0xa0..0xa7, matching F0xC84), not a node-local ID
            // waiting for `socket << 8`.
            let full_id = u16::from(fabric_id);
            if all.iter().any(|root: &Root| {
                (root.socket, root.ordinal) == (socket, ordinal)
                    || root.route.destination == full_id
            }) {
                return Err(Error::Conflict);
            }
            let mut matching = routes.iter().filter(|route| route.destination == full_id);
            let route = matching.next().copied().ok_or(Error::Unrouted)?;
            if matching.next().is_some()
                || routes.iter().any(|other| {
                    other != &route
                        && other.segment == route.segment
                        && other.buses.base <= route.buses.limit
                        && route.buses.base <= other.buses.limit
                })
            {
                return Err(Error::Conflict);
            }
            all.push(Root {
                socket,
                ordinal,
                route,
            })
            .map_err(|_| Error::Order)?;
        }
    }
    if !all.iter().any(|root| {
        root.socket == 0
            && root.ordinal == PRIMARY_IOS
            && root.route.segment == 0
            && root.route.buses.base == 0
    }) {
        return Err(Error::Primary);
    }
    Ok(all)
}

fn read_ios_ids<P: ConfigRegionAccess>(df: &Df<P>) -> Result<[Option<u8>; 8], Error> {
    let mut ids = [None; 8];
    for (ordinal, id) in ids.iter_mut().enumerate() {
        let instance = FIRST_IOS + ordinal as u8;
        match df.instance(INSTANCE_STATE, instance).get() {
            0 => continue,
            u32::MAX => return Err(Error::Topology),
            _ => {}
        }
        let id_reg = df.instance(INSTANCE_FABRIC_ID, instance).extract();
        if id_reg.get() == u32::MAX {
            return Err(Error::Topology);
        }
        let fabric_id = id_reg.read(InstanceFabricId::ID) as u8;
        if fabric_id != 0x55 {
            *id = Some(fabric_id);
        }
    }
    Ok(ids)
}

fn read_routes<P: ConfigRegionAccess>(
    df: &Df<P>,
    model_zero: bool,
) -> Result<Vec<BusRoute, 16>, Error> {
    let pairs = if model_zero { 8 } else { 16 };
    v4::bus_routes_with(df, pairs, |base, limit| {
        // Bit 15 of the base word is a marker in the Brh bus reader, not
        // part of the segment. Keep the shared all-ones and range checks.
        Ok(BusRoute::decode(base, limit)?.map(|mut route| {
            route.segment &= 0x7f;
            route
        }))
    })
    .map_err(Error::Route)
}

fn bind(ids: &[Option<u8>; 8], routes: &[BusRoute], order: &[u8]) -> Result<Vec<Root, 8>, Error> {
    if ids.iter().flatten().count() != order.len() {
        return Err(Error::Order);
    }
    let mut roots: Vec<Root, 8> = Vec::new();
    for &ordinal in order {
        let id = ids
            .get(usize::from(ordinal))
            .copied()
            .flatten()
            .ok_or(Error::Order)?;
        if roots
            .iter()
            .any(|root| root.ordinal == ordinal || root.route.destination == u16::from(id))
        {
            return Err(Error::Conflict);
        }
        let mut matching = routes
            .iter()
            .filter(|route| route.destination == u16::from(id));
        let route = matching.next().copied().ok_or(Error::Unrouted)?;
        if matching.next().is_some()
            || routes.iter().any(|other| {
                other != &route
                    && other.segment == route.segment
                    && other.buses.base <= route.buses.limit
                    && route.buses.base <= other.buses.limit
            })
        {
            return Err(Error::Conflict);
        }
        roots
            .push(Root {
                socket: 0,
                ordinal,
                route,
            })
            .map_err(|_| Error::Order)?;
    }
    if !roots.iter().any(|root| {
        root.ordinal == PRIMARY_IOS && root.route.segment == 0 && root.route.buses.base == 0
    }) {
        return Err(Error::Primary);
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::df::BusRange;

    fn route(destination: u16, base: u8, limit: u8) -> BusRoute {
        BusRoute {
            segment: 0,
            buses: BusRange { base, limit },
            destination,
        }
    }

    #[test]
    fn sparse_roots_follow_order_and_match_live_fabric_ids() {
        let ids = [
            Some(0x31),
            None,
            None,
            None,
            Some(0x25),
            None,
            None,
            Some(0x40),
        ];
        let routes = [
            route(0x25, 0, 31),
            route(0x40, 64, 255),
            route(0x31, 32, 63),
        ];
        let roots = bind(&ids, &routes, &[4, 7, 0]).unwrap();
        assert_eq!(
            roots.as_slice(),
            &[
                Root {
                    socket: 0,
                    ordinal: 4,
                    route: routes[0]
                },
                Root {
                    socket: 0,
                    ordinal: 7,
                    route: routes[1]
                },
                Root {
                    socket: 0,
                    ordinal: 0,
                    route: routes[2]
                },
            ]
        );
        assert_eq!(bind(&ids, &routes[..2], &[4, 7, 0]), Err(Error::Unrouted));
        assert_eq!(bind(&ids, &routes, &[4, 7, 7]), Err(Error::Conflict));
        assert_eq!(bind(&ids, &routes, &[4, 7, 2]), Err(Error::Order));
        assert_eq!(
            bind(
                &ids,
                &[routes[0], routes[1], route(0x31, 31, 40)],
                &[4, 7, 0]
            ),
            Err(Error::Conflict)
        );
        assert_eq!(
            bind(
                &ids,
                &[route(0x25, 1, 31), routes[1], routes[2]],
                &[4, 7, 0]
            ),
            Err(Error::Primary)
        );
    }
}
