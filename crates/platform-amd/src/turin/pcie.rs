// SPDX-License-Identifier: MIT OR Apache-2.0
//! Per-socket Brh cold PCIe: discover the actual NBIO/wrappers through
//! DF's routed PCI buses, then drive the retained MPIO controller. Board
//! wiring and FCH PERST policy are supplied by the caller.
use core::num::NonZeroU32;
use fstart_arch::x86::writeback_cache_range;
use fstart_core::services::Timer;
use fstart_driver_amd::{
    df::brh::Root,
    dxio::{
        brh::{self, Wrapper, ports},
        mpio::{
            Port,
            ask::Status,
            mailbox::Mailbox,
            session::{self, Prepared, Session},
        },
    },
    smn::Smn,
};
use fstart_pci::{EcamDevice, PCI_CAP_ID_PCIE, PCI_EXP_LNKSTA, PciAddress, ecam::GlobalEcam};
use heapless::Vec;
use tock_registers::interfaces::Readable;

const PORTS: usize = session::MAX_PORTS;
const IDLE_READS: NonZeroU32 = NonZeroU32::new(1024).unwrap();

#[derive(Clone, Copy, Debug)]
struct Nbio {
    rb: u8,
    bus: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub start: u8,
    pub end: u8,
    pub bridge: PciAddress,
    pub trained: bool,
    pub status: u32,
}

#[inline]
fn discover(socket: u8, roots: &[Root]) -> Result<(Vec<Nbio, 8>, Vec<Wrapper, 24>), &'static str> {
    // SAFETY: BSP owns DF node `socket` during cold PCIe discovery.
    let df = unsafe { fstart_driver_amd::df::v4::Df::new(GlobalEcam, socket) };
    let large =
        fstart_driver_amd::df::brh::is_large_package(&df).ok_or("Brh PCIe package selector")?;
    let mut nbios: Vec<Nbio, 8> = Vec::new();
    let mut wrappers = Vec::new();
    for root in roots {
        if root.route.segment != 0 {
            return Err("Brh PCIe needs segment zero");
        }
        let bus = root.route.buses.base;
        let rb =
            fstart_driver_amd::nbio::brh::root_bridge_index(bus).ok_or("Brh PCIe root index")?;
        if nbios.iter().any(|n| n.rb == rb || n.bus == bus) {
            return Err("Brh PCIe root index");
        }
        let harvested = if rb < 4 {
            // SAFETY: the BSP owns SMN, and this is a discovered NBIO bus.
            let smn = unsafe { Smn::on_bus(GlobalEcam, bus) };
            let reg = smn.reg(ports::harvest(rb));
            let status = reg.extract();
            if status.get() == u32::MAX {
                return Err("Brh wrapper harvest");
            }
            status.is_set(ports::Harvest::WRAPPER0)
        } else {
            false
        };
        let observed = brh::wrappers(rb, large, harvested).ok_or("Brh wrapper template")?;
        wrappers
            .extend_from_slice(&observed)
            .map_err(|_| "Brh wrapper count")?;
        nbios.push(Nbio { rb, bus }).map_err(|_| "Brh NBIO count")?;
        fstart_log::info!(
            "turin: S{} DF IOS {} → MPIO RB {} bus {:#x}, {} wrappers",
            socket,
            root.ordinal,
            rb,
            bus,
            observed.len()
        );
    }
    Ok((nbios, wrappers))
}

/// One cold-boot attempt on socket 0.
#[inline]
pub async fn train(
    roots: &[Root],
    lanes: crate::rs::Lanes<'_>,
    early_cores: &[u8],
    timer: &dyn Timer,
    release_perst: impl FnOnce() -> bool,
) -> Result<Vec<Link, PORTS>, &'static str> {
    train_socket(0, roots, lanes, early_cores, timer, release_perst).await
}

/// One cold-boot attempt on `socket`. A failed request is fatal to this boot:
/// DMA memory belongs to firmware until reset and no command is retried.
#[inline]
pub async fn train_socket(
    socket: u8,
    roots: &[Root],
    lanes: crate::rs::Lanes<'_>,
    early_cores: &[u8],
    timer: &dyn Timer,
    release_perst: impl FnOnce() -> bool,
) -> Result<Vec<Link, PORTS>, &'static str> {
    let (nbios, wrappers) = discover(socket, roots)?;
    let command_bus = nbios.first().ok_or("Brh PCIe no roots")?.bus;
    let mut inherited = [[0; 17]; 8];
    for root in &nbios {
        // SAFETY: BSP before release; these are DF-discovered buses.
        let smn = unsafe { Smn::on_bus(GlobalEcam, root.bus) };
        inherited[usize::from(root.rb)] =
            ports::read_map(&smn, root.rb).map_err(|_| "Brh inherited devfn map")?;
    }
    // No request if the board's fixed ports do not fit the live wrappers.
    let fixed = lanes.fixed;
    Prepared::new_brh(0, &wrappers, fixed).map_err(|_| "Brh fixed PCIe layout")?;
    let poll = crate::rs::mpio::UBM_POLL;
    let endpoints = if lanes.ubm.is_empty() {
        Vec::new()
    } else {
        if !nbios.iter().any(|n| n.bus == 0) {
            return Err("Brh UBM no bus zero");
        }
        // SAFETY: the BSP owns the bus-zero MPIO controller; no request is
        // in flight.
        let mut mailbox = unsafe { Mailbox::new_brh(poll) };
        // SAFETY: as above; the vendor discovers through selector zero.
        unsafe {
            crate::rs::mpio::discover_ubm(&mut mailbox, lanes, timer, |first, last| {
                brh::build(&wrappers, &Port::pcie(first, last), 0).is_ok()
            })
            .await
        }?
    };
    fstart_log::info!(
        "turin: {} fixed PCIe ports, {} UBM endpoints",
        fixed.len(),
        endpoints.len()
    );
    let prepared = Prepared::new_brh_with_ubm(&wrappers, fixed, &endpoints)
        .map_err(|_| "Brh ASK preflight")?;
    let board: Vec<Port, PORTS> = fixed
        .iter()
        .map(|p| p.port)
        .chain(endpoints.iter().map(|p| p.port))
        .collect();
    // SAFETY: BSP owns this controller and all aliases for the duration.
    // Any failure propagates to a halt and both allocations stay pinned.
    let smn = unsafe { Smn::on_bus(GlobalEcam, command_bus) };
    let session = unsafe {
        Session::new(
            smn,
            crate::rs::mpio::dma()?,
            prepared,
            writeback_cache_range,
            poll,
            IDLE_READS,
        )
    }
    .map_err(|_| "Brh MPIO session")?;
    let session = session.submit(timer).await.map_err(|_| "Brh ASK upload")?;
    let session = session.map(timer).await.map_err(|_| "Brh MPIO MAP")?;
    let bind = |asks: &[fstart_driver_amd::dxio::mpio::ask::Ask]| {
        ports::bind(&wrappers, &board, asks, &inherited).map_err(|_| "Brh ASK/bridge binding")
    };
    let mapped = bind(session.asks())?;
    // Preflight all plans before the first hardware change. Keep roots
    // with no submitted ports (e.g. a PSP-only bridge) untouched.
    let mut programmed = Vec::<_, 8>::new();
    for n in &nbios {
        if mapped.iter().any(|b| b.ios == n.rb) {
            let table = ports::remap(n.rb, &inherited[usize::from(n.rb)], &mapped)
                .map_err(|_| "Brh devfn conflicts")?;
            programmed
                .push((*n, table))
                .map_err(|_| "Brh remap count")?;
        }
    }
    for (n, table) in &programmed {
        // SAFETY: discovered live PCI root, BSP-exclusive SMN.
        let smn = unsafe { Smn::on_bus(GlobalEcam, n.bus) };
        ports::program(&smn, n.rb, table).map_err(|_| "Brh devfn remap write/readback")?;
    }
    let session = session
        .configure_brh_cores(&mapped, early_cores, timer)
        .await
        .map_err(|_| "Brh MPIO wrapper straps")?;
    let session = session
        .configure(timer)
        .await
        .map_err(|_| "Brh MPIO CONFIGURE")?;
    let mut session = session
        .perst(timer)
        .await
        .map_err(|_| "Brh MPIO PERST callout")?;
    if !release_perst() {
        return Err("Brh board PERST#");
    }
    fstart_core::task::delay_ms(timer, 200).await;
    // V241 AmdCpmPcieInitPeim's pre/post callback (75d6c7ee) returns
    // true unconditionally. Don't invent a host authentication protocol;
    // keep retained PSP vetting enabled and release backplane PERST only
    // for cold-discovered PCIe DFCs that advertise it.
    for binding in &mapped {
        if binding
            .port
            .checked_sub(fixed.len())
            .is_some_and(|i| endpoints[i].perst)
        {
            let (wrapper, local) = (
                u8::from(binding.slot >= 9),
                if binding.slot < 9 {
                    binding.slot
                } else {
                    binding.slot - 9
                },
            );
            session = session
                .release_ubm_perst(binding.ios, wrapper, local, timer)
                .await
                .map_err(|_| "Brh UBM PERST#")?;
        }
    }
    let session = session.train(timer).await.map_err(|_| "Brh MPIO TRAIN")?;
    let asks = session.asks();
    let trained = bind(asks)?;
    let mut ids = [None; PORTS];
    let mut links = Vec::<Link, PORTS>::new();
    for b in &trained {
        if !mapped
            .iter()
            .any(|m| (m.port, m.ios, m.slot, m.devfn) == (b.port, b.ios, b.slot, b.devfn))
        {
            return Err("Brh MPIO changed port mapping");
        }
        ids[b.ask] = Some(b.logical_bridge);
        let node = nbios
            .iter()
            .find(|node| node.rb == b.ios)
            .ok_or("Brh port root disappeared")?;
        let port = board[b.port];
        links
            .push(Link {
                start: port.start,
                end: port.end,
                bridge: EcamDevice::from_devfn(node.bus, b.devfn).address(),
                trained: asks[b.ask].status().read(Status::STATE) == ports::TRAINED,
                status: asks[b.ask].status().get(),
            })
            .map_err(|_| "Brh PCIe link count")?;
    }
    let ask_count = asks.len();
    session
        .update(&ids[..ask_count], timer)
        .await
        .map_err(|_| "Brh MPIO UPDATE")?;
    // Hide every unsubmitted bridge that is not already an active ABL link
    // (such as the early ABL BMC link). Leaving untrained root ports visible
    // lets PCI enumeration issue Type-0 config reads down dead links, which
    // triggers a PCIe completion-timeout sync flood on Brh.
    for n in &nbios {
        hide_inactive_on(0, n.bus, n.rb, |logical| {
            trained
                .iter()
                .any(|b| b.ios == n.rb && b.logical_bridge == logical)
        })?;
    }
    // Apply visibility, requester IDs, and core SDP unit IDs to submitted links.
    let mut sdp_done = [0u8; 8];
    for (binding, link) in trained.iter().zip(&links) {
        // SAFETY: bus from a validated root, BSP still owns its SMN pair.
        let smn = unsafe { Smn::on_bus(GlobalEcam, link.bridge.bus()) };
        ports::set_visible(&smn, binding.ios, binding.logical_bridge, link.trained)
            .map_err(|_| "Brh bridge visibility")?;
        if !link.trained {
            continue;
        }
        // SAFETY: UPDATE completed with the shared group's controller
        // idle. Reacquire the same controller on this RB's proxy view.
        let mut proxy = unsafe { Mailbox::new_brh(poll) };
        proxy
            .wait_idle(&smn, timer, IDLE_READS)
            .await
            .map_err(|_| "Brh PCIe requester mailbox")?;
        unsafe { ports::set_requester(&mut proxy, &smn, *binding, link.bridge.bus(), timer).await }
            .map_err(|_| "Brh PCIe requester ID")?;
        let wrapper = u8::from(binding.slot >= 9);
        let bit = 1u8 << wrapper;
        if sdp_done[usize::from(binding.ios)] & bit == 0 {
            // SAFETY: same exclusive controller/RB proxy view.
            unsafe { ports::set_sdp_unit_id(&mut proxy, &smn, binding.ios, wrapper, timer).await }
                .map_err(|_| "Brh PCIe SDP unit ID")?;
            sdp_done[usize::from(binding.ios)] |= bit;
        }
        let pci = EcamDevice::new_address(link.bridge);
        if pci.vendor_id() != 0x1022
            || pci.read16(0x0a) != 0x0604
            || pci.find_capability(PCI_CAP_ID_PCIE).is_none()
        {
            return Err("Brh trained PCIe bridge did not decode");
        }
    }
    Ok(links)
}

/// Hide inactive native and PCIe6 root ports on untrained peer-socket roots so
/// dead bridges do not exhaust each root's bus range or trigger completion
/// timeouts during PCI enumeration. Any active ABL-trained bridge stays visible.
#[inline]
pub fn hide_inactive(roots: &[Root]) -> Result<(), &'static str> {
    for root in roots {
        let segment = u16::from(root.route.segment);
        let bus = root.route.buses.base;
        let rb = fstart_driver_amd::nbio::brh::root_bridge_index_at(segment, bus)
            .ok_or("Brh PCIe root index")?;
        hide_inactive_on(segment, bus, rb, |_| false)?;
    }
    Ok(())
}

#[inline]
fn hide_inactive_on(
    segment: u16,
    bus: u8,
    rb: u8,
    skip: impl Fn(u8) -> bool,
) -> Result<(), &'static str> {
    // SAFETY: bus from a validated DF root, BSP exclusively owns its SMN pair.
    let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
    let count = ports::slots(rb).ok_or("Brh bridge count")?;
    for (logical, &devfn) in ports::NATIVE_DEVFNS[..count].iter().enumerate() {
        let logical = logical as u8;
        if skip(logical) {
            continue;
        }
        let pci = EcamDevice::new_address(PciAddress::new(segment, bus, devfn >> 3, devfn & 7));
        let active = pci.vendor_id() == 0x1022
            && pci.read16(0x0a) == 0x0604
            && pci.find_capability(PCI_CAP_ID_PCIE).is_some_and(|cap| {
                use fstart_pci::config::PCI_EXPRESS_LINK_STATUS as LinkStatus;
                tock_registers::LocalRegisterCopy::<u16, LinkStatus::Register>::new(
                    pci.read16(cap + PCI_EXP_LNKSTA),
                )
                .is_set(LinkStatus::DLL_ACTIVE)
            });
        if active {
            fstart_log::info!(
                "turin: keeping active ABL bridge {:02x}:{:02x}.{} (RB {} logical {})",
                bus,
                devfn >> 3,
                devfn & 7,
                rb,
                logical
            );
        }
        ports::set_visible(&smn, rb, logical, active).map_err(|_| "Brh bridge visibility")?;
    }
    if rb < 4 {
        ports::hide_pcie6(&smn, rb).map_err(|_| "Brh PCIe6 bridges")?;
    }
    Ok(())
}
