// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix data fabric and NBIO before PCI enumeration: the one root
//! bridge (IOMS0) with the buses the PSP mapped, its MMIO and I/O routes
//! planned and written from x86 ([`plan::Policy::phoenix`]; the PSP leaves
//! no MMIO route), then the NBIO early init with its BARs in the root
//! bridge's non-PCI MMIO ([`nbio::phx`]). The checkpoint log shows the
//! routes as the DF has them afterwards and where the NBIO blocks decode.
use super::{ECAM, ECAM_BUSES, NBIO, Phoenix};
use crate::soc::{Ctx, Fabric, Hw, Init};
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::{
    df::{RootBridge, plan, plan::RootBridgePlan, v4},
    nbio::phx::{self as nbio, Bars},
};
use fstart_log::Hex;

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

    /// The legacy VGA ranges to the root bridge.
    pub fn route_vga(&self, hw: &Hw<Phoenix>) {
        // SAFETY: node 0's DF, BSP only.
        let df = unsafe { v4::Df::new(hw.dies[0].pci(), 0) };
        v4::route_vga(&df, self.bridge.fabric_id);
    }
}

/// Route the root bridge, then the NBIO early init.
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
    let rules = v4::PHOENIX_MMIO;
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
        &plan::Policy::phoenix(),
    )
    .map_err(|_| "DF plan")?;
    v4::program_rules(&df, rules, &plan.mmio, &plan.io);
    for pair in 0..rules.pairs {
        let route = v4::mmio_route(&df, rules, pair);
        if route.enabled() {
            fstart_log::info!(
                "phoenix: MMIO {} {}..{} to {}",
                pair,
                Hex(route.base),
                Hex(route.end),
                Hex(route.destination.into())
            );
        }
    }
    for pair in 0..v4::IO_PAIRS {
        let route = v4::io_route(&df, pair);
        if route.enabled() {
            fstart_log::info!(
                "phoenix: I/O {} {}..{} to {}",
                pair,
                Hex(route.base),
                Hex(route.end),
                Hex(route.destination.into())
            );
        }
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
