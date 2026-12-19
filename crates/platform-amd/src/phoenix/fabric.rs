// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix data fabric and NBIO before PCI enumeration: the one root
//! bridge (IOMS0) with the buses the PSP mapped, its MMIO and I/O routes
//! planned and written from x86 ([`POLICY`]; the PSP leaves no MMIO
//! route), then the NBIO early init with its BARs in the root
//! bridge's non-PCI MMIO ([`nbio::phx`]). The checkpoint log shows the
//! routes written and where the NBIO blocks decode.
use super::{ECAM, ECAM_BUSES, NBIO, Phoenix};
use crate::soc::{Ctx, Fabric, Init};
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::{
    df::{RootBridge, plan, plan::RootBridgePlan, v4},
    nbio::phx::{self as nbio, Bars},
};
use fstart_log::Hex;

/// The split of the address space: Rome's and Milan's, but the FCH
/// watchdog at 0xFEB0_0000 stays compatibility space, so the root bridge's
/// window ends there, and the window above 4 GiB ends below the
/// HyperTransport hole at 0xFD_0000_0000.
const POLICY: plan::Policy = plan::Policy {
    above_cap: Some(0xFC_FFFF_FFFF),
    compat_bottom: 0xFEB0_0000,
    ..plan::Policy::df3()
};

/// The node's MMIO rules: eight, of 48-bit addresses.
const MMIO_RULES: v4::MmioRules = v4::MmioRules {
    pairs: 8,
    extension: false,
};

/// The root bridge as routed and the NBIO's blocks: what enumeration and
/// the tables take ([`Routed::fabric`]).
#[derive(Debug, Clone, Copy)]
pub struct Routed {
    /// The root complex's buses.
    pub buses: fstart_driver_amd::df::BusRange,
    pub bridge: RootBridgePlan,
    pub bars: Bars,
}

impl Routed {
    /// The fabric in the PCI segment `segment`
    /// ([`crate::soc::Init::pci_segment`]): the one root bridge.
    pub fn fabric(&self, segment: PciRootInfo) -> Fabric<'_> {
        Fabric {
            segment,
            segments: 1,
            bridges: core::slice::from_ref(&self.bridge),
        }
    }
}

/// Route the root bridge, then the NBIO early init.
#[inline]
pub(super) fn init(ctx: &Ctx<'_, Phoenix>) -> Result<Routed, &'static str> {
    let die = &ctx.hw.dies[0];
    // SAFETY: node 0's DF, BSP only.
    let df = unsafe { v4::Df::new(die.pci(), 0) };
    let ioms = u16::from(die.ioms_fabric_id());
    let buses = v4::bus_routes(&df)
        .ok()
        .and_then(|routes| routes.into_iter().find(|r| r.destination == ioms))
        .ok_or("data fabric bus map")?
        .buses;
    fstart_log::info!("phoenix: root complex buses {}-{}", buses.base, buses.limit);
    let memory = ctx.memory;
    let rules = MMIO_RULES;
    let plan = plan::plan(
        &plan::Input {
            tom: memory.top_mem,
            tom2: memory.top_mem2.unwrap_or(0),
            ecam_base: ECAM,
            ecam_size: u64::from(ECAM_BUSES) << 20,
            phys_addr_bits: fstart_arch::x86::physical_address_bits() as u8,
            root_bridges: &[RootBridge {
                socket: 0,
                index: 0,
                segment: 0,
                fabric_id: ioms,
                bus_base: buses.base,
                bus_limit: buses.limit,
                primary: true,
            }],
            mmio_pairs: rules.pairs,
        },
        &POLICY,
    )
    .map_err(|_| "DF plan")?;
    v4::program_rules(&df, rules, &plan.mmio, &plan.io);
    for route in &plan.mmio {
        fstart_log::info!(
            "phoenix: MMIO {} {}..{} to {}",
            route.pair,
            Hex(route.window.base),
            Hex(route.window.end()),
            Hex(route.fabric_id.into())
        );
    }
    for route in &plan.io {
        fstart_log::info!(
            "phoenix: I/O {} {}..{} to {}",
            route.pair,
            Hex(route.window.base),
            Hex(route.window.end()),
            Hex(route.fabric_id.into())
        );
    }
    let bridge = *plan.root_bridges.first().ok_or("DF plan")?;
    let pool = bridge.below_pools.non_pci;
    let bars = Bars::in_pool(pool.base, pool.size).ok_or("NBIO MMIO")?;
    let bars = nbio::early(
        &die.smn(),
        &die.pci(),
        &NBIO,
        bars,
        nbio::DramTops {
            tom: memory.top_mem,
            tom2: memory.top_mem2,
        },
    )
    .map_err(|error| match error {
        nbio::Error::PspLocked(_) => "PSP BAR",
        nbio::Error::NoIommu => "IOMMU capability",
    })?;
    fstart_log::info!(
        "phoenix: NBIO SMU {} PSP {} CCP {} IOMMU {} IOAPIC {}",
        Hex(bars.smu.into()),
        Hex(bars.psp.into()),
        Hex(bars.ccp.into()),
        Hex(bars.iommu.into()),
        Hex(bars.ioapic.into())
    );
    let routed = Routed {
        buses,
        bridge,
        bars,
    };
    // What the allocator will take: the root bridge's PCI windows.
    let roots = routed
        .fabric(Phoenix::pci_segment(ctx.hw))
        .roots()
        .ok_or("PCI root")?;
    for window in roots.iter().flat_map(|root| root.allocatable()) {
        fstart_log::info!(
            "phoenix: PCI window {}..{}",
            Hex(window.base),
            Hex(window.end())
        );
    }
    Ok(routed)
}
