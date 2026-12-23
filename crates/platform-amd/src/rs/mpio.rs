// SPDX-License-Identifier: MIT OR Apache-2.0
//! MPIO on the flow: the board's ports trained through the I/O die's one
//! MPIO controller, whose mailbox every IOS's root bus reaches. Its DMA
//! window is never freed: a failed or timed-out request does not prove the
//! firmware done with it.
extern crate alloc;

use super::init::State;
use super::{Rs, Variant, links};
use crate::flow::Ctx;
use core::num::NonZeroU32;
use fstart_driver_amd::dxio::mpio::ask::{Binding, Kind, Status};
use fstart_driver_amd::dxio::mpio::mailbox::Poll;
use fstart_driver_amd::dxio::mpio::session;
use fstart_driver_amd::dxio::rs::{ports, strap, translate};
use fstart_driver_amd::nbio::rs::{enable_aer, pcie_bridges, set_bridge_visible};
use fstart_pci::{EcamDevice, PCI_CAP_ID_PCIE, PCI_EXP_LNKSTA, PciAddress};
use heapless::Vec;

/// PCIe link state of a trained port in its ASK.
const TRAINED: u32 = 6;

/// The board's ports in PCI after training.
pub struct Trained {
    /// MPIO's ports.
    pub ports: Vec<Binding, 32>,
    /// The root port of every board port by its first lane, MPIO's and the
    /// PSP's, and whether its link is up.
    pub lanes: Vec<(u8, PciAddress, bool), 32>,
}

/// The MPIO firmware's request timing for UBM discovery (RS and Brh).
pub(crate) const UBM_POLL: Poll = Poll {
    reads: NonZeroU32::new(30_000).unwrap(),
    interval_us: NonZeroU32::new(100).unwrap(),
};

/// A DMA window for the MPIO firmware (RS and Brh), never freed.
#[inline]
pub(crate) fn dma() -> Result<session::Dma, &'static str> {
    let bytes = crate::memory::dma_alloc(session::DMA_SIZE, 64)?;
    // SAFETY: pinned firmware allocation, identity mapped below 4 GiB.
    unsafe { session::Dma::new(bytes.as_mut_ptr(), bytes.len(), bytes.as_ptr() as u64) }
        .map_err(|_| "MPIO DMA")
}

/// The endpoints cold UBM discovery finds behind the board's connectors
/// (`lanes.ubm`), through the MPIO firmware of the socket's bus-zero
/// controller, as the vendors discover them. A connector outside the lanes
/// the die has (`window(first, last)`) or on a fixed port's lanes fails
/// before the first request.
///
/// # Safety
/// `mailbox` is the retained MPIO interface of the socket's bus-zero
/// controller, which the BSP owns; no request is in flight.
#[inline]
pub(crate) async unsafe fn discover_ubm(
    mailbox: &mut fstart_driver_amd::dxio::mpio::mailbox::Mailbox,
    lanes: super::Lanes<'_>,
    timer: &dyn fstart_core::services::Timer,
    window: impl Fn(u8, u8) -> bool,
) -> Result<Vec<fstart_driver_amd::dxio::ubm::Endpoint, 32>, &'static str> {
    use fstart_driver_amd::smn::Smn;
    use fstart_pci::ecam::GlobalEcam;
    for hfc in lanes.ubm {
        let last = hfc
            .first
            .checked_add(hfc.width.saturating_sub(1))
            .ok_or("UBM connector lanes")?;
        if hfc.encode().is_none() || !window(hfc.first, last) {
            return Err("UBM connector lanes");
        }
        if lanes.fixed.iter().any(|c| {
            c.port.start.min(c.port.end) <= last && c.port.start.max(c.port.end) >= hfc.first
        }) {
            return Err("UBM/fixed lane conflict");
        }
    }
    // SAFETY: bus zero is the socket's primary root; the BSP owns SMN.
    let smn = unsafe { Smn::on_bus(GlobalEcam, 0) };
    // SAFETY: per the caller; the DMA window is fresh and never reused.
    let endpoints = unsafe {
        fstart_driver_amd::dxio::ubm::discover::<32>(
            mailbox,
            &smn,
            &dma()?,
            lanes.ubm,
            fstart_arch::x86::writeback_cache_range,
            timer,
            NonZeroU32::new(1024).unwrap(),
        )
        .await
    }
    .map_err(|_| "UBM discovery")?;
    let sata = endpoints
        .iter()
        .filter(|e| e.port.kind == Kind::Sata)
        .count();
    fstart_log::info!(
        "mpio: {} cold UBM endpoints ({} SATA)",
        endpoints.len(),
        sata
    );
    Ok(endpoints)
}

/// Train the board's `configs` and return the ports placed in PCI.
pub async fn train<V: Variant>(
    ctx: &Ctx<'_, Rs<V>>,
    state: &State,
    lanes: super::Lanes<'_>,
) -> Result<Trained, &'static str> {
    let mpio = &ctx.config.mpio;
    let ios: Vec<u8, 4> = state
        .roots()
        .iter()
        .filter(|rb| rb.socket == 0)
        .map(|rb| rb.index)
        .collect();
    use fstart_driver_amd::dxio::mpio::mailbox;
    let primary = state.primary();
    let endpoints = if lanes.ubm.is_empty() {
        Vec::new()
    } else {
        if mpio.encoding != mailbox::Encoding::Retained {
            return Err("UBM needs the retained MPIO interface");
        }
        // SAFETY: the BSP owns the RS MPIO controller before training.
        let mut mailbox = unsafe { mailbox::Mailbox::new(UBM_POLL) };
        // SAFETY: the RS MPIO mailbox, BSP-exclusive.
        let mut endpoints = unsafe {
            discover_ubm(&mut mailbox, lanes, &ctx.clock, |first, last| {
                translate(&ios, first, last).is_ok()
            })
            .await
        }?;
        // The RS flow has no verified sequence for a backplane's own PCIe
        // reset (Brh's MPIO releases it between PERST and training): such a
        // drive is left out rather than trained in reset.
        endpoints.retain(|endpoint| {
            if endpoint.perst {
                fstart_log::warn!(
                    "rs: UBM lanes {}-{} need their PERST#; not trained",
                    endpoint.port.start,
                    endpoint.port.end
                );
            }
            !endpoint.perst
        });
        endpoints
    };
    let prepared = session::Prepared::new_with_ubm(&ios, lanes.fixed, &endpoints)
        .map_err(|_| "MPIO ports")?
        .with_psp_vetting(mpio.psp_vetting)
        .with_encoding(mpio.encoding);
    // The session has already checked the combined port count.
    let board: Vec<_, 32> = lanes
        .fixed
        .iter()
        .map(|c| c.port)
        .chain(endpoints.iter().map(|endpoint| endpoint.port))
        .collect();
    let dma = dma()?;
    // SAFETY: the BSP owns the controller; its DMA stays reserved.
    let controller = unsafe {
        session::Session::new(
            *primary.smn(),
            dma,
            prepared,
            fstart_arch::x86::writeback_cache_range,
            Poll {
                reads: NonZeroU32::new(300_000).unwrap(),
                interval_us: NonZeroU32::new(100).unwrap(),
            },
            NonZeroU32::new(100_000).unwrap(),
        )
    }
    .map_err(|_| "MPIO")?;
    let timer = &ctx.clock;
    let controller = controller.submit(timer).await.map_err(|_| "MPIO submit")?;
    let mut controller = controller.map(timer).await.map_err(|_| "MPIO map")?;
    let mapped = ports::bind(&ios, &board, controller.asks()).map_err(|_| "MPIO map results")?;
    for n in state.ios_of(0) {
        ports::program(&n, n.index, &mapped);
    }
    // The AER capability on the root ports of every wrapper a port went
    // to, before configure latches the straps. The OS owns AER (`_OSC`).
    let mut wrappers: Vec<(u8, u8), 12> = Vec::new();
    for b in &mapped {
        let core = (b.ios, ports::wrapper_port(b.slot).0);
        if !wrappers.contains(&core) {
            wrappers.push(core).map_err(|_| "MPIO wrappers")?;
        }
    }
    for &(ios, wrapper) in &wrappers {
        for (index, value) in strap::AER {
            controller = controller
                .write_strap(strap::instance(ios, wrapper), index, value, timer)
                .await
                .map_err(|_| "MPIO straps")?;
        }
    }
    let controller = controller
        .configure(timer)
        .await
        .map_err(|_| "MPIO configure")?;
    let controller = controller.perst(timer).await.map_err(|_| "MPIO PERST")?;
    if !fstart_driver_amd::fch::gpio::release_perst(&ctx.hw.fch, mpio.perst) {
        return Err("PERST");
    }
    fstart_core::task::delay_ms(&ctx.clock, 200).await;
    let controller = controller.train(timer).await.map_err(|_| "MPIO train")?;
    let asks = controller.asks();
    let trained = ports::bind(&ios, &board, asks).map_err(|_| "MPIO train results")?;
    let mut logical: Vec<Option<u8>, 32> = asks.iter().map(|_| None).collect();
    let mut lanes: Vec<(u8, PciAddress, bool), 32> = Vec::new();
    for b in &trained {
        logical[b.ask] = Some(b.logical_bridge);
        let up = asks[b.ask].status().read(Status::STATE) == TRAINED;
        let rb = state
            .roots()
            .iter()
            .find(|rb| rb.socket == 0 && rb.index == b.ios)
            .ok_or("IOS")?;
        let (device, function) = fstart_pci::devfn_parts(b.devfn);
        let port = PciAddress::new(0, rb.bus_base, device, function);
        fstart_log::info!(
            "rs: MPIO lanes {}-{} IOS {} devfn {:#x} {}",
            board[b.port].start,
            board[b.port].end,
            b.ios,
            b.devfn,
            if up { "trained" } else { "down" }
        );
        lanes
            .push((board[b.port].start, port, up))
            .map_err(|_| "MPIO ports")?;
    }
    let asks: alloc::vec::Vec<_> = asks
        .iter()
        .map(|ask| (ask.status().read(Status::STATE), ask.kind()))
        .collect();
    controller
        .update(&logical, timer)
        .await
        .map_err(|_| "MPIO update")?;
    // Only the bridges of ports with a link stay visible: a configuration
    // request to a port whose link and core are down never completes. A
    // port with an active link MPIO did not train (a PSP-trained BMC link)
    // stays too, and is the board's PSP-trained link on its wrapper.
    let mut psp: Vec<(u8, PciAddress), 4> = Vec::new();
    for n in state.ios_of(0) {
        let rb = state
            .roots()
            .iter()
            .find(|rb| rb.socket == 0 && rb.index == n.index)
            .ok_or("IOS")?;
        for lbid in 0..pcie_bridges(n.index) {
            let ours = trained
                .iter()
                .find(|b| b.ios == n.index && b.logical_bridge == lbid);
            let visible = match ours {
                Some(b) => asks[b.ask] == (TRAINED, Some(Kind::Pcie)),
                None => {
                    let devfn = ports::NATIVE_DEVFNS[usize::from(lbid)];
                    let port = EcamDevice::new(rb.bus_base, devfn >> 3, devfn & 7);
                    let up = link_active(&port);
                    // MPIO's straps missed its core.
                    if up {
                        enable_aer(&n, ports::wrapper_port(lbid).0);
                        let wrapper = links::wrapper(lbid);
                        if let Some(lane) =
                            links::psp_trained(&ios, mpio.psp_trained, n.index, wrapper)
                        {
                            psp.push((lane, port.address())).map_err(|_| "MPIO ports")?;
                        }
                    }
                    up
                }
            };
            set_bridge_visible(&n, lbid, visible);
        }
    }
    // Two live ports on one PSP-trained link's wrapper: neither is known
    // to be its.
    for &(lane, port) in &psp {
        if psp.iter().filter(|&&(other, _)| other == lane).count() == 1 {
            fstart_log::info!(
                "rs: PSP-trained lane {} at {}:{}.{}",
                lane,
                port.bus(),
                port.device(),
                port.function()
            );
            lanes.push((lane, port, true)).map_err(|_| "MPIO ports")?;
        }
    }
    let missing = links::missing(&mpio.required, &lanes)
        .inspect(|soldered| fstart_log::error!("rs: no link on lane {}", soldered.lane))
        .count();
    if missing != 0 {
        return Err("MPIO endpoints");
    }
    Ok(Trained {
        ports: trained,
        lanes,
    })
}

/// The PCIe link of `port` is up (Data Link Layer Link Active).
#[inline]
fn link_active(port: &EcamDevice) -> bool {
    use fstart_pci::config::PCI_EXPRESS_LINK_STATUS as LinkStatus;
    port.is_present()
        && port.find_capability(PCI_CAP_ID_PCIE).is_some_and(|cap| {
            tock_registers::LocalRegisterCopy::<u16, LinkStatus::Register>::new(
                port.read16(cap + PCI_EXP_LNKSTA),
            )
            .is_set(LinkStatus::DLL_ACTIVE)
        })
}
