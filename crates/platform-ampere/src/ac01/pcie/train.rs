// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! Bring the root complexes up and give their devices resources.

use super::{
    LinkSpeed, ROOT_COUNT, RootComplex, RootKind,
    lanes::{Group, Lanes, LinkWidth, PORTS},
    phy,
    port::{self, Port, ampere_id},
};
use crate::ac01::{
    Ac01Board,
    hob::Handoff,
    mm::{self, Mm},
    nvparam::{self, BoardSetting, LaneGroup},
    smpro,
};
use fstart_core::mmio::MmioWindow;
use fstart_core::services::Timer;
use fstart_pci::{
    DwordReads, EcamDevice, PCI_CMD_BUS_MASTER, PCI_COMMAND, PCI_HEADER_TYPE_BRIDGE, PciAddress,
    PciEcam, PciEcamError,
};
use heapless::Vec;
use tock_registers::register_bitfields;

const HOST_BRIDGE: u64 = 0x0100_0000;
/// The registers of the host bridge.
const RCA_DEVICE_MAP: u64 = 0x00;
const RCB_DEVICE_MAP: u64 = 0x04;
const HOST_BRIDGE_ID: u64 = 0x10;
const CONTROLLERS: u32 = 0x0101_0000;
const SERDES: u32 = 0x0120_0000;
const MAX_PORTS: usize = 2 * PORTS;
/// How long the links get to train.
const TRAINING_MS: u64 = 1000;

register_bitfields![u32,
    /// Device map (host bridge + 0x00 of an RCA, + 0x04 of an RCB, 32 bit):
    /// the [`Split`](super::lanes::Split) of each group of lanes.
    DEVICE_MAP [
        GROUP_0 OFFSET(0) NUMBITS(3) [],
        /// Only in an RCB.
        GROUP_1 OFFSET(4) NUMBITS(3) [],
    ],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
enum Error {
    Settings(mm::Error),
    HostBridge(smpro::Error),
    Phy(phy::Error),
    Port(port::Error),
}

/// The root complexes with a device behind them.
pub struct Pcie {
    pub roots: Vec<RootComplex, ROOT_COUNT>,
    pub ecam: PciEcam<DwordReads>,
}

/// Train every link the board has lanes for, then enumerate what is behind
/// those that came up. `None` without a link. A root complex that fails is
/// left out; the others still boot.
pub fn init<B: Ac01Board>(
    handoff: &Handoff,
    mm: &mut Mm,
    timer: &dyn Timer,
) -> Result<Option<Pcie>, PciEcamError> {
    // SAFETY: the peripherals are mapped, and nothing else uses the doorbell.
    let mut mailbox = unsafe { smpro::Mailbox::new(timer) };
    let started: Vec<(RootComplex, Vec<Port, MAX_PORTS>), ROOT_COUNT> =
        RootComplex::all(B::PCI_SEGMENTS)
            .into_iter()
            .filter(|root| !handoff.is_rc_disabled(*root))
            .filter_map(|root| {
                let ports = start::<B>(root, handoff, mm, &mut mailbox, timer)
                    .inspect_err(|error| {
                        fstart_log::error!("ac01: PCIe RC{}: {:?}", root.index(), *error)
                    })
                    .ok()?;
                Some((root, ports))
            })
            .filter(|(_, ports)| !ports.is_empty())
            .collect();
    if started.is_empty() {
        return Ok(None);
    }
    timer.delay_ms(TRAINING_MS);
    // Give what is slow to train another second, a few times.
    for _ in 0..port::RETRAINS {
        let mut restarted = false;
        for (root, ports) in &started {
            for port in ports.iter().filter(|port| port.is_stuck()) {
                match port.start(timer) {
                    Ok(()) => restarted = true,
                    Err(error) => fstart_log::warn!(
                        "ac01: PCIe RC{} port {}: {:?}",
                        root.index(),
                        port.number(),
                        error
                    ),
                }
            }
        }
        if !restarted {
            break;
        }
        timer.delay_ms(TRAINING_MS);
    }

    let finish = |root: &RootComplex, port: &Port| -> Option<PciAddress> {
        let link = port.finish(timer)?;
        let address = port.config.address();
        fstart_log::info!(
            "ac01: PCIe RC{} port {}: x{} Gen{} (of x{} Gen{}), segment {}",
            root.index(),
            port.number(),
            link.width,
            link.generation,
            port.width.lanes(),
            port.max_speed.number(),
            address.segment()
        );
        Some(address)
    };
    let linked: Vec<(RootComplex, Vec<PciAddress, MAX_PORTS>), ROOT_COUNT> = started
        .iter()
        .map(|(root, ports)| {
            let bridges = ports.iter().filter_map(|port| finish(root, port));
            (*root, bridges.collect())
        })
        .filter(|(_, bridges): &(_, Vec<_, MAX_PORTS>)| !bridges.is_empty())
        .collect();
    if linked.is_empty() {
        return Ok(None);
    }
    let roots: Vec<RootComplex, ROOT_COUNT> = linked.iter().map(|(root, _)| *root).collect();
    let bridges: Vec<PciAddress, { ROOT_COUNT * MAX_PORTS }> = linked
        .iter()
        .flat_map(|(_, bridges)| bridges.iter().copied())
        .collect();
    let descriptions = roots
        .iter()
        .map(|root| root.root())
        .collect::<Result<Vec<_, ROOT_COUNT>, _>>()?;
    let mut ecam = PciEcam::with_reads(DwordReads, descriptions)?;
    // Whoever drives a device turns its DMA on. It does not look at the
    // bridges above the device, so those forward DMA from here on.
    ecam.disable_auto_bus_master()?;
    ecam.enumerate_root_ports_and_allocate(&bridges, Some(timer))?;
    for device in ecam.devices().filter_map(|address| ecam.device(address)) {
        if device.header_type() == PCI_HEADER_TYPE_BRIDGE {
            device.or16(PCI_COMMAND, PCI_CMD_BUS_MASTER);
        }
    }
    for port in started.iter().flat_map(|(_, ports)| ports) {
        port.end_enumeration();
    }
    Ok(Some(Pcie { roots, ecam }))
}

/// Split the lanes of `root` as the board wants them and start training.
fn start<B: Ac01Board>(
    root: RootComplex,
    handoff: &Handoff,
    mm: &mut Mm,
    mailbox: &mut smpro::Mailbox<'_>,
    timer: &dyn Timer,
) -> Result<Vec<Port, MAX_PORTS>, Error> {
    let mut split = |lanes, group| -> Result<Option<Group>, Error> {
        let setting =
            nvparam::read(mm, BoardSetting::lanes(root, group)).map_err(Error::Settings)?;
        Ok(setting.and_then(|setting| Group::decode(lanes, setting)))
    };
    let groups = match root.kind() {
        RootKind::A => [split(Lanes::X16, LaneGroup::First)?, None],
        RootKind::B => [
            split(Lanes::X8, LaneGroup::First)?,
            split(Lanes::X8, LaneGroup::Second)?,
        ],
    };
    if groups == [None, None] {
        return Ok(Vec::new());
    }
    program_host_bridge(root, groups, mailbox).map_err(Error::HostBridge)?;
    // EDK2 found that the PHY hangs if it follows the split at once.
    timer.delay_ms(100);
    // SAFETY: they are mapped, and only this core uses them.
    let csr = unsafe { root.registers() };
    phy::init(csr.subwindow(SERDES, phy::SIZE), timer).map_err(Error::Phy)?;

    let ports: Vec<Port, MAX_PORTS> = (0u8..)
        .step_by(PORTS)
        .zip(groups)
        .filter_map(|(first, group)| Some((first, group?)))
        .flat_map(|(first, group)| {
            group.ports().map(move |(port, width)| {
                let limited =
                    handoff.ahbc_id.has_pcie_gen1_erratum() && group.limited_by_erratum(port);
                let speed = if limited {
                    LinkSpeed::Gen1
                } else {
                    B::PCI_MAX_GENERATION
                };
                port_at(root, csr, first + port, width, speed)
            })
        })
        .collect();
    for port in &ports {
        port.start(timer).map_err(Error::Port)?;
    }
    Ok(ports)
}

/// Tell the host bridge how the lanes split, and give it Ampere's IDs.
fn program_host_bridge(
    root: RootComplex,
    groups: [Option<Group>; 2],
    mailbox: &mut smpro::Mailbox<'_>,
) -> Result<(), smpro::Error> {
    let bridge = root.csr().base + HOST_BRIDGE;
    let [first, second] = groups.map(|group| group.map_or(0, |group| group.split as u32));
    let (map, split, id) = match root.kind() {
        RootKind::A => (RCA_DEVICE_MAP, DEVICE_MAP::GROUP_0.val(first), 0xe100),
        RootKind::B => (
            RCB_DEVICE_MAP,
            DEVICE_MAP::GROUP_0.val(first) + DEVICE_MAP::GROUP_1.val(second),
            0xe110,
        ),
    };
    let old = mailbox.read(bridge + map)?;
    mailbox.write(bridge + map, split.modify(old))?;
    mailbox.write(bridge + HOST_BRIDGE_ID, ampere_id(id))
}

/// Port `number` of `root`.
fn port_at(
    root: RootComplex,
    csr: MmioWindow,
    number: u8,
    width: LinkWidth,
    max_speed: LinkSpeed,
) -> Port {
    let info = root.info();
    let device = number + 1;
    let function = |bus, device| {
        let address = PciAddress::new(info.segment, bus, device, 0);
        EcamDevice::from_root(info, info.ecam_size() as usize, address)
            .expect("inside the root's configuration space")
    };
    let (first_id, lanes_per_port) = match root.kind() {
        RootKind::A => (0xe101, 4),
        RootKind::B => (0xe111, 2),
    };
    Port {
        wrapper: csr.subwindow(
            CONTROLLERS + u32::from(number) * port::WRAPPER_SIZE,
            port::WRAPPER_SIZE,
        ),
        config: function(0, device),
        endpoint: function(device, 0),
        device_id: first_id + u16::from(number),
        width,
        max_speed,
        first_lane: number * lanes_per_port,
    }
}
