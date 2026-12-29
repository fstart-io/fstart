// SPDX-License-Identifier: MIT OR Apache-2.0
use super::Phoenix;
use crate::soc::Ctx;
use core::num::NonZeroU32;
use fstart_driver_amd::df::BusRange;
use fstart_driver_amd::dxio::mpio::{mailbox::Poll, session};
use fstart_driver_amd::dxio::phx::{self, Binding, Controller, MAX_PORTS, Plan, Port, pcie};
use fstart_driver_amd::fch::{
    gpio::{self, Pad},
    tacoma,
};
use fstart_pci::config::PCI_EXPRESS_LINK_STATUS as LinkStatus;
use fstart_pci::{EcamDevice, PCI_CAP_ID_PCIE, PCI_EXP_LNKSTA, PciEcam, ecam::GlobalEcam};
use heapless::Vec;
use tock_registers::LocalRegisterCopy;

#[derive(Debug, Clone, Copy)]
pub struct SlotPower {
    pub pins: &'static [u8],
    pub before_power_ms: u32,
    pub settle_ms: u32,
    pub after_reset_ms: u32,
}

#[derive(Clone, Copy)]
pub struct SlotReset<'a> {
    pub power: Option<SlotPower>,
    pub pads: &'a [Pad],
    pub perst: &'a [gpio::Perst],
    pub s0i3_resets: phx::S0i3Resets,
}

#[derive(Clone, Copy)]
pub struct Lanes<'a> {
    pub ports: &'a [Port],
    pub reset: SlotReset<'a>,
}

pub struct Trained {
    pub(super) bus: u8,
    pub(super) ports: Vec<Binding, MAX_PORTS>,
    pub(super) post: phx::Post<fstart_driver_amd::smn::Smn<GlobalEcam>>,
}

impl Trained {
    pub(super) fn register_nvme(
        &mut self,
        pci: &PciEcam,
        timer: &impl fstart_core::services::Timer,
    ) {
        use fstart_pci::{PCI_CAP_ID_PM, PCI_CLASS_REVISION, PCI_PM_CTRL};
        let endpoints = self
            .ports
            .iter()
            .filter(|port| port.trained())
            .flat_map(|port| {
                let root = fstart_pci::address(0, self.bus, port.engine.devfn());
                // MPIO identifies an endpoint by its root port and function.
                // A device beyond a switch cannot be encoded in this record.
                pci.bridge_devices(root)
                    .into_iter()
                    .flatten()
                    .filter_map(move |addr| {
                        let dev = pci.device(addr)?;
                        if addr.device() != 0 || dev.read16(PCI_CLASS_REVISION + 2) != 0x0108 {
                            return None;
                        }
                        let offset = dev.find_capability(PCI_CAP_ID_PM)? + PCI_PM_CTRL;
                        Some(phx::NvmeEndpoint {
                            port,
                            function: addr.function(),
                            pmcsr: u8::try_from(offset).ok()?,
                        })
                    })
            });
        if fstart_core::task::block_on(self.post.s0i3(endpoints, timer)).is_err() {
            fstart_log::warn!("phoenix: MPIO S0i3 endpoint setup failed");
        }
    }
}

const POLL: Poll = Poll {
    reads: NonZeroU32::new(1_000_000).unwrap(),
    interval_us: NonZeroU32::new(10).unwrap(),
};
const IDLE_READS: NonZeroU32 = NonZeroU32::new(100_000).unwrap();

#[inline]
pub async fn train(
    ctx: &Ctx<'_, Phoenix>,
    buses: BusRange,
    lanes: Lanes<'_>,
) -> Result<Trained, &'static str> {
    use fstart_core::task::delay_ms;
    let timer = &ctx.clock;
    let die = &ctx.hw.dies[0];
    let smn = die.smn();
    let usb4_pcie =
        (ctx.config.fch.usb.usb4).map(|usb4| usb4.is_some_and(|usb4| usb4.router().is_some()));
    let plan = Plan::new(lanes.ports, usb4_pcie).map_err(|_| "MPIO ports")?;
    for e in plan.engines() {
        fstart_log::info!(
            "phoenix: MPIO lanes {}-{} PHY {}-{} wrapper {} -> {:02x}.{} slot {}",
            e.port.start,
            e.port.end,
            e.phy.0,
            e.phy.1,
            e.wrapper,
            e.port.device,
            e.port.function,
            e.slot
        );
    }
    let bytes = crate::memory::dma_alloc(session::DMA_SIZE, 64)?;
    // SAFETY: pinned firmware allocation, identity mapped below 4 GiB.
    let dma = unsafe { session::Dma::new(bytes.as_mut_ptr(), bytes.len(), bytes.as_ptr() as u64) }
        .map_err(|_| "MPIO DMA")?;
    // SAFETY: the BSP owns the die's MPIO controller; the window is never
    // freed and the cache is written back around every request.
    let controller = unsafe {
        Controller::new(
            ctx.identity.silicon,
            smn,
            dma,
            plan,
            fstart_arch::x86::writeback_cache_range,
            POLL,
            IDLE_READS,
        )
    }
    .map_err(|error| match error {
        phx::Error::Die => "MPIO: no lane map for this die",
        _ => "MPIO",
    })?;
    let controller = controller.map(timer).await.map_err(|_| "MPIO map")?;
    for b in controller.ports() {
        fstart_log::info!(
            "phoenix: MPIO {:02x}.{} wrapper {} port {} bridge {} logical {}",
            b.engine.port.device,
            b.engine.port.function,
            b.engine.wrapper,
            b.local,
            b.bridge,
            b.logical
        );
    }
    let (controller, dpc) = controller
        .configure(timer)
        .await
        .map_err(|_| "MPIO configure")?;
    for (core, port) in dpc {
        fstart_log::warn!("phoenix: DPC had triggered on core {} port {}", core, port);
    }
    let gpio = ctx.hw.gpio();
    let SlotReset {
        power,
        pads,
        perst,
        s0i3_resets,
    } = lanes.reset;
    if let Some(power) = power {
        delay_ms(timer, power.before_power_ms.into()).await;
        for &pin in power.pins {
            gpio.set(pin, true).map_err(|_| "PCIe slot power")?;
        }
        delay_ms(timer, power.settle_ms.into()).await;
    }
    gpio.configure(pads, &[])
        .map_err(|_| "PCIe board reset pads")?;
    if !gpio::release_perst(&ctx.hw.fch, perst) {
        return Err("PCIe slot reset");
    }
    if let Some(power) = power {
        delay_ms(timer, power.after_reset_ms.into()).await;
    }
    let (mut post, mut trained) = controller
        .train(s0i3_resets, timer)
        .await
        .map_err(|_| "MPIO train")?;
    let os_links = trained.iter().filter(|b| b.engine.port.skip_s0i3_retrain);
    post.s0i3_skip_retrain(os_links.map(|b| b.engine.first()), timer)
        .await;
    pcie::after_training(&smn, &trained, (buses.base, buses.limit));
    for b in &trained {
        let state = pcie::lc_state(&smn, b);
        fstart_log::debug!(
            "phoenix: {:02x}.{} LC_STATE {:08x} {:08x} {:08x} {:08x} {:08x} {:08x}",
            b.engine.port.device,
            b.engine.port.function,
            state[0],
            state[1],
            state[2],
            state[3],
            state[4],
            state[5]
        );
        let bridge = EcamDevice::from_devfn(buses.base, b.engine.devfn());
        let up = b.trained().then(|| link(&bridge)).flatten();
        match up {
            Some((speed, width)) => fstart_log::info!(
                "phoenix: PCIe {:02x}:{:02x}.{} lanes {}-{} x{} Gen{}",
                buses.base,
                b.engine.port.device,
                b.engine.port.function,
                b.engine.port.start,
                b.engine.port.end,
                width,
                speed
            ),
            None => fstart_log::info!(
                "phoenix: PCIe {:02x}:{:02x}.{} lanes {}-{} down (state {})",
                buses.base,
                b.engine.port.device,
                b.engine.port.function,
                b.engine.port.start,
                b.engine.port.end,
                b.state
            ),
        }
    }
    trained.sort_unstable_by_key(|binding| binding.bridge);
    Ok(Trained {
        bus: buses.base,
        ports: trained,
        post,
    })
}

fn link(bridge: &EcamDevice) -> Option<(u8, u8)> {
    if bridge.vendor_id() != 0x1022 {
        return None;
    }
    let cap = bridge.find_capability(PCI_CAP_ID_PCIE)?;
    let status =
        LocalRegisterCopy::<u16, LinkStatus::Register>::new(bridge.read16(cap + PCI_EXP_LNKSTA));
    status.is_set(LinkStatus::DLL_ACTIVE).then(|| {
        (
            status.read(LinkStatus::SPEED) as u8,
            status.read(LinkStatus::WIDTH) as u8,
        )
    })
}

pub fn usb4_hotplug(usb: &tacoma::usb::Policy) {
    for (devfn, usb4) in pcie::USB4_BRIDGES.into_iter().zip(&usb.usb4) {
        if !usb4.is_some_and(|usb4| usb4.router().is_some()) {
            continue;
        }
        let bridge = EcamDevice::from_devfn(0, devfn);
        if !bridge.is_present() {
            continue;
        }
        pcie::usb4_hotplug(&GlobalEcam, bridge.address());
    }
}
