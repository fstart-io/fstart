// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! Bring the root complexes up and give their devices resources.

use super::{
    ROOT_COUNT, RootComplex,
    lanes::{Group, PORTS},
    phy,
    port::{self, Port},
};
use crate::ac01::{Ac01Board, hob::Handoff, nvparam, smpro};
use fstart_core::mmio::MmioWindow;
use fstart_core::services::Timer;
use fstart_pci::{
    DwordReads, EcamDevice, PCI_CMD_BUS_MASTER, PCI_COMMAND, PCI_HEADER_TYPE_BRIDGE, PciAddress,
    PciEcam, PciEcamError,
};
use heapless::Vec;

const HOST_BRIDGE: u64 = 0x0100_0000;
const CONTROLLERS: u32 = 0x0101_0000;
const SERDES: u32 = 0x0120_0000;
const MAX_PORTS: usize = 2 * PORTS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
enum Error {
    Settings(nvparam::Error),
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
    timer: &dyn Timer,
) -> Result<Option<Pcie>, PciEcamError> {
    // SAFETY: the peripherals are mapped, and nothing else uses the doorbell.
    let mut mailbox = unsafe { smpro::Mailbox::new(timer) };
    let mut started: Vec<(RootComplex, Vec<Port, MAX_PORTS>), ROOT_COUNT> = Vec::new();
    for root in RootComplex::all(B::PCI_SEGMENTS) {
        if handoff.rc_disable_mask & 1 << root.index() != 0 {
            continue;
        }
        match start::<B>(root, handoff, &mut mailbox, timer) {
            Ok(ports) if ports.is_empty() => {}
            Ok(ports) => {
                let _ = started.push((root, ports));
            }
            Err(error) => fstart_log::error!("ac01: PCIe RC{}: {:?}", root.index(), error),
        }
    }
    if started.is_empty() {
        return Ok(None);
    }
    timer.delay_ms(1000);
    // Give what is slow to train another second, a few times.
    for _ in 0..port::RETRAINS {
        let mut again = false;
        for port in started.iter().flat_map(|(_, ports)| ports) {
            if !port.is_stuck() {
                continue;
            }
            match port.start(timer) {
                Ok(()) => again = true,
                Err(error) => {
                    let address = port.config.address();
                    fstart_log::warn!(
                        "ac01: PCIe segment {} port {}: {:?}",
                        address.segment(),
                        address.device() - 1,
                        error
                    );
                }
            }
        }
        if !again {
            break;
        }
        timer.delay_ms(1000);
    }

    let mut roots = Vec::new();
    let mut bridges = Vec::<PciAddress, { ROOT_COUNT * MAX_PORTS }>::new();
    for (root, ports) in &started {
        let known = bridges.len();
        for port in ports {
            let Some(link) = port.finish(timer) else {
                continue;
            };
            let address = port.config.address();
            fstart_log::info!(
                "ac01: PCIe RC{} port {}: x{} Gen{} (of x{} Gen{}), segment {}",
                root.index(),
                address.device() - 1,
                link.width,
                link.generation,
                port.width,
                port.generation,
                address.segment()
            );
            let _ = bridges.push(address);
        }
        if bridges.len() > known {
            let _ = roots.push(*root);
        }
    }
    if roots.is_empty() {
        return Ok(None);
    }
    let mut descriptions = Vec::<_, ROOT_COUNT>::new();
    for root in &roots {
        let _ = descriptions.push(root.root()?);
    }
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
    mailbox: &mut smpro::Mailbox<'_>,
    timer: &dyn Timer,
) -> Result<Vec<Port, MAX_PORTS>, Error> {
    let mut groups = Vec::<Option<Group>, 2>::new();
    for (group, lanes) in root.lanes().iter().enumerate() {
        let setting = nvparam::read(lane_setting(root, group)).map_err(Error::Settings)?;
        let _ = groups.push(Group::decode(*lanes, setting.unwrap_or(0)));
    }
    if groups.iter().all(Option::is_none) {
        return Ok(Vec::new());
    }
    program_host_bridge(root, &groups, mailbox).map_err(Error::HostBridge)?;
    // EDK2 found that the PHY hangs if it follows the split at once.
    timer.delay_ms(100);
    // SAFETY: the root complex's registers are mapped, and only this core
    // uses them.
    let csr = unsafe { MmioWindow::new(root.csr().base as usize, root.csr().size as u32) };
    phy::init(csr.subwindow(SERDES, phy::SIZE), timer).map_err(Error::Phy)?;

    let early_stepping = matches!(handoff.ahbc_id, 0x2_0100 | 0x2_1100);
    let mut ports = Vec::new();
    for (group, (config, lanes)) in groups.iter().zip(root.lanes()).enumerate() {
        let Some(config) = config else { continue };
        for (index, width) in config
            .widths
            .into_iter()
            .enumerate()
            .filter(|(_, w)| *w > 0)
        {
            let limited = early_stepping && config.limited_by_erratum(*lanes, index);
            let generation = if limited { 1 } else { B::PCI_MAX_GENERATION };
            let port = port_at(root, csr, group * PORTS + index, width, generation);
            port.start(timer).map_err(Error::Port)?;
            let _ = ports.push(port);
        }
    }
    Ok(ports)
}

/// `NV_SI_RO_BOARD_S0_RCA0_CFG` and on: an entry per RCA, two per RCB.
fn lane_setting(root: RootComplex, group: usize) -> nvparam::BoardSetting {
    let index = root.index();
    let entry = if index < 4 {
        index
    } else {
        4 + 2 * (index - 4) + group
    };
    nvparam::BoardSetting(17 + entry as u32)
}

/// Tell the host bridge how the lanes split, and give it Ampere's IDs.
fn program_host_bridge(
    root: RootComplex,
    groups: &[Option<Group>],
    mailbox: &mut smpro::Mailbox<'_>,
) -> Result<(), smpro::Error> {
    let bridge = root.csr().base + HOST_BRIDGE;
    let split = |group: usize| groups[group].map_or(0, |group| group.split as u32);
    let (map, mask, value, id) = if groups.len() == 1 {
        (0x0, 0x07, split(0), 0xe100)
    } else {
        (0x4, 0x77, split(0) | split(1) << 4, 0xe110)
    };
    let old = mailbox.read(bridge + map)?;
    mailbox.write(bridge + map, old & !mask | value)?;
    mailbox.write(bridge + 0x10, id << 16 | 0x1def)
}

fn port_at(root: RootComplex, csr: MmioWindow, index: usize, width: u8, generation: u8) -> Port {
    let info = root.info();
    let device = index as u8 + 1;
    let function = |bus, device| {
        let address = PciAddress::new(info.segment, bus, device, 0);
        EcamDevice::from_root(info, info.ecam_size() as usize, address)
            .expect("inside the root's configuration space")
    };
    let (first_id, lanes_per_port) = if root.lanes().len() == 1 {
        (0xe101, 4)
    } else {
        (0xe111, 2)
    };
    Port {
        wrapper: csr.subwindow(
            CONTROLLERS + index as u32 * port::WRAPPER_SIZE,
            port::WRAPPER_SIZE,
        ),
        config: function(0, device),
        endpoint: function(device, 0),
        device_id: first_id + index as u16,
        width,
        generation,
        first_lane: index as u8 * lanes_per_port,
    }
}
