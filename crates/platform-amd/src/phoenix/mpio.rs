// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix link training on the flow ([`crate::soc::Init::train_dxio`]):
//! the board's ports through the die's MPIO controller in the order
//! openSIL's `MpioEarlyInitV1` and `MpioCfgAfterDxioInitPhx` take on
//! Phoenix ([`fstart_driver_amd::dxio::phx`]), then each port's link as
//! its root port reports it.
use super::Phoenix;
use crate::soc::Ctx;
use core::num::NonZeroU32;
use fstart_driver_amd::df::BusRange;
use fstart_driver_amd::dxio::mpio::{mailbox::Poll, session};
use fstart_driver_amd::dxio::phx::{
    self, Binding, Controller, LaneMap, MAX_PORTS, Plan, Policy, Port, pcie,
};
use fstart_driver_amd::fch::{songshan, tacoma};
use fstart_pci::config::PCI_EXPRESS_LINK_STATUS as LinkStatus;
use fstart_pci::{EcamDevice, PCI_CAP_ID_PCIE, PCI_EXP_LNKSTA, PciAddress};
use heapless::Vec;
use tock_registers::LocalRegisterCopy;

/// The board's ports, in its order: coreboot numbers their slots from 1
/// in this order.
pub type Lanes<'a> = &'a [Port];

/// A board port after training.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub port: Port,
    pub bridge: PciAddress,
    /// MPIO's ASK state (6: trained, 8: training failed or empty slot).
    pub state: u32,
    /// The root port's link status: speed (1 = 2.5 GT/s ... 4 = 16 GT/s)
    /// and width, if the link is up.
    pub up: Option<(u8, u8)>,
}

/// What training leaves: every board port's link.
pub struct Trained {
    pub links: Vec<Link, MAX_PORTS>,
}

/// openSIL's request polling is unbounded; these bounds are well above
/// what the unit's log shows a phase taking.
const POLL: Poll = Poll {
    reads: NonZeroU32::new(300_000).unwrap(),
    interval_us: NonZeroU32::new(10).unwrap(),
};
const IDLE_READS: NonZeroU32 = NonZeroU32::new(100_000).unwrap();

/// Train `ports`. Any failed request stops the boot: MPIO may still own
/// its DMA window.
pub async fn train(
    ctx: &Ctx<'_, Phoenix>,
    buses: BusRange,
    ports: Lanes<'_>,
) -> Result<Trained, &'static str> {
    use fstart_core::task::delay_ms;
    let timer = &ctx.clock;
    let die = &ctx.hw.dies[0];
    let smn = die.smn();
    let policy = Policy::OPENSIL;
    let plan =
        Plan::new(LaneMap::of(ctx.identity.silicon), ports, &policy).map_err(|_| "MPIO ports")?;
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
            smn,
            dma,
            plan,
            fstart_arch::x86::writeback_cache_range,
            POLL,
            IDLE_READS,
        )
    }
    .map_err(|_| "MPIO")?;
    let controller = controller.submit(timer).await.map_err(|_| "MPIO submit")?;
    let (mut controller, mapped) = controller.map(timer).await.map_err(|_| "MPIO map")?;
    for b in &mapped {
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
    let table = phx::remap(&mapped);
    pcie::remap(&smn, &table);
    // openSIL's engine order: GPP0 then GPP1, highest port first.
    let mut order: Vec<&Binding, MAX_PORTS> = mapped.iter().collect();
    order.sort_unstable_by_key(|b| (b.engine.wrapper, core::cmp::Reverse(b.local)));
    for b in &order {
        pcie::before_configure(&smn, b);
        for (wrapper, index, value) in pcie::dlf_straps(b) {
            controller
                .write_strap(wrapper, index, value, timer)
                .await
                .map_err(|_| "MPIO straps")?;
        }
    }
    let controller = controller
        .configure(timer)
        .await
        .map_err(|_| "MPIO configure")?;
    for port in pcie::after_configure(&smn, &mapped) {
        fstart_log::warn!(
            "phoenix: DPC had triggered on core {} port {}",
            port >> 4,
            port & 15
        );
    }
    let controller = controller.perst(timer).await.map_err(|_| "MPIO PERST")?;
    let power = ctx.config.fch.slot_power;
    if let Some(power) = power {
        delay_ms(timer, power.before_power_ms.into()).await;
        let gpio = ctx.hw.gpio();
        for &pin in power.pins {
            gpio.set(pin, true).map_err(|_| "PCIe slot power")?;
        }
        delay_ms(timer, power.settle_ms.into()).await;
    }
    if !songshan::release_perst(&ctx.hw.fch, &tacoma::PCIE_RESETS) {
        return Err("PCIe slot reset");
    }
    if let Some(power) = power {
        delay_ms(timer, power.after_reset_ms.into()).await;
    }
    let (controller, trained) = controller.train(timer).await.map_err(|_| "MPIO train")?;
    controller
        .finish(timer)
        .await
        .map_err(|_| "MPIO ASK return")?;
    pcie::after_training(&smn, &trained, &policy, (buses.base, buses.limit));
    usb4_hotplug();
    let mut links = Vec::new();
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
        let _ = links.push(Link {
            port: b.engine.port,
            bridge: bridge.address(),
            state: b.state,
            up,
        });
    }
    Ok(Trained { links })
}

/// The root port's negotiated speed and width, if its data link is up.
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

/// The USB4 tunnel bridges as hotplug slots, as openSIL leaves them after
/// training.
fn usb4_hotplug() {
    for devfn in pcie::USB4_BRIDGES {
        let bridge = EcamDevice::from_devfn(0, devfn);
        if !bridge.is_present() {
            continue;
        }
        for (offset, bits) in pcie::USB4_HOTPLUG {
            bridge.or32(offset, bits);
        }
    }
}
