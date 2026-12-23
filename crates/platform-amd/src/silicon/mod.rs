// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the silicon steps of the SoCs on the DF planner work on, whatever
//! their socket: the board's policy for the blocks every one of them has,
//! the handles, the fabric's topology and plan, the BARs ([`Ctx`]). SP3
//! ([`crate::sp3::silicon`]) and AM4 ([`crate::am4`]) add what their socket
//! has beyond that ([`Ctx::socket`]).
//!
//! A boot flow runs the steps in the order they are declared in, on the
//! BSP. A step that fails returns its name.
extern crate alloc;

pub mod cpu;
pub mod hw;

use alloc::vec::Vec;

use fstart_core::description::PciRootInfo;
use fstart_driver_amd::apob::Apob;
use fstart_driver_amd::ccx;
use fstart_driver_amd::cpu::{Identity, Silicon};
use fstart_driver_amd::df::plan::{self, Plan, RootBridgePlan, Window};
use fstart_driver_amd::df::topology::{self, MAX_ROOT_BRIDGES, Topology};
use fstart_driver_amd::df::{Fabric, Version, program};
use fstart_driver_amd::dxio::DxioPolicy;
use fstart_driver_amd::dxio::wire::MAX_ENGINES;
use fstart_driver_amd::nbio::NbioPolicy;
use fstart_driver_amd::nbio::iohc::DramTops;

use hw::{Pci, PrimaryFch, Tsc};

/// Board policy for the blocks every SoC of [`Ctx`] has.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// DF resource planner: the generation's split plus bus/IO requests.
    pub df: plan::Policy,
    pub nbio: NbioPolicy,
    pub ccx: ccx::init::Policy,
    pub dxio: DxioPolicy,
}

/// The PCC channel of a socket's SMU (`smu::v11::cppc`).
#[derive(Debug, Clone)]
pub struct Cppc {
    /// PCC region.
    pub base: u64,
    pub smu_bar: u64,
    pub info: fstart_driver_amd::smu::v11::CppcInfo,
    pub lowest_mhz: u32,
    pub nominal_mhz: u32,
    /// APIC ID of each local PCC slot (this socket's PPTable CPPC map).
    pub slots: Vec<u32>,
}

/// Bump allocator over a root bridge's non-PCI MMIO pool (below 4 GiB).
/// Allocations are naturally aligned (every NBIO BAR is aligned to its
/// size) and taken from the top down, keeping the pool base free for the
/// larger ones that follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NonPci {
    base: u64,
    top: u64,
}

impl NonPci {
    pub const fn new(pool: Window) -> Self {
        Self {
            base: pool.base,
            top: pool.base + pool.size,
        }
    }

    /// The non-PCI pool below 4 GiB of `rb`.
    pub const fn of(rb: &RootBridgePlan) -> Self {
        Self::new(rb.below_pools.non_pci)
    }

    /// Allocate nothing in the window of `size` bytes at `base`: the larger
    /// part of the pool beside it remains.
    pub fn keep_clear(&mut self, base: u64, size: u64) {
        let end = base.saturating_add(size);
        if end <= self.base || base >= self.top {
            return;
        }
        if base.saturating_sub(self.base) >= self.top.saturating_sub(end) {
            self.top = base.max(self.base);
        } else {
            self.base = end.min(self.top);
        }
    }

    /// `size` bytes aligned to `size` (rounded up to a power of two).
    pub fn alloc(&mut self, size: u64) -> Option<u64> {
        let align = size.checked_next_power_of_two()?;
        let base = self.top.checked_sub(size)? & !(align - 1);
        (base >= self.base && size != 0).then(|| {
            self.top = base;
            base
        })
    }
}

/// What the steps work on and hand on. `S` is what the SoC's socket adds:
/// its part of the board's policy and of the boot's state.
pub struct Ctx<S> {
    pub generation: Silicon,
    pub identity: Identity,
    pub timer: Tsc,
    pub pci: Pci,
    /// The PCI segment, as the allocator, ACPI and the payload see it.
    pub pci_root: PciRootInfo,
    pub fch: PrimaryFch,
    pub policy: Policy,
    pub socket: S,
    pub apob: Apob<'static>,
    pub tops: DramTops,
    pub df: Fabric<Pci>,
    pub topology: Topology,
    pub plan: Plan,
    /// Non-PCI MMIO of each root bridge, physical order.
    pub non_pci: heapless::Vec<NonPci, MAX_ROOT_BRIDGES>,
    pub phys_addr_bits: u8,
    /// The PSP BAR of the first die.
    pub psp_bar: u64,
    /// APIC IDs of every enabled thread, BSP first (MADT order).
    pub apic_ids: Vec<u32>,
    /// CPPC through the SMU, when the SMU reports it enabled.
    pub cppc: Vec<Cppc>,
    /// What the board attaches to its engines, with the bridge DXIO mapped
    /// each PCIe link to ([`fstart_driver_amd::dxio::ports::attached`]).
    pub ports: heapless::Vec<fstart_driver_amd::dxio::ports::AttachedPort, MAX_ENGINES>,
}

impl<S> Ctx<S> {
    /// Before the first step: the identified CPU, the handles, the board's
    /// policy and DRAM as the PSP left it. The fabric is not discovered
    /// yet.
    pub fn new(
        identity: Identity,
        timer: Tsc,
        pci_root: PciRootInfo,
        policy: Policy,
        socket: S,
        apob: Apob<'static>,
        tops: DramTops,
    ) -> Self {
        let generation = identity.silicon();
        Self {
            generation,
            identity,
            timer,
            pci: Pci::default(),
            pci_root,
            fch: hw::primary_fch(timer),
            policy,
            socket,
            apob,
            tops,
            df: Fabric::new(Pci::default()),
            topology: Topology {
                generation,
                sockets: 0,
                nodes: heapless::Vec::new(),
                root_bridges: heapless::Vec::new(),
            },
            plan: Plan {
                mmio: heapless::Vec::new(),
                io: heapless::Vec::new(),
                root_bridges: heapless::Vec::new(),
                above_ecam_too_small: false,
                below_ecam_too_small: false,
                above_ecam: 0,
            },
            non_pci: heapless::Vec::new(),
            phys_addr_bits: 0,
            psp_bar: 0,
            apic_ids: Vec::new(),
            cppc: Vec::new(),
            ports: heapless::Vec::new(),
        }
    }
}

/// A step's result with the step's name as its error.
pub(crate) trait Step<T> {
    fn step(self, name: &'static str) -> Result<T, &'static str>;
}
impl<T, E> Step<T> for Result<T, E> {
    fn step(self, name: &'static str) -> Result<T, &'static str> {
        self.map_err(|_| name)
    }
}
impl<T> Step<T> for Option<T> {
    fn step(self, name: &'static str) -> Result<T, &'static str> {
        self.ok_or(name)
    }
}

/// The outcome of the DXIO training, an error's details logged.
pub(crate) fn trained<T>(
    result: Result<T, fstart_driver_amd::dxio::DxioError>,
) -> Result<T, &'static str> {
    result.map_err(|e| {
        let (what, a, b) = e.parts();
        fstart_log::error!("dxio: {} ({:#x}, {:#x})", what, a, b);
        "DXIO training"
    })
}

/// The microcode patches of `blob`, the verified FFS's copy (the patch
/// loader reads them at their address).
pub(crate) fn microcode_candidates(blob: Option<&'static [u8]>) -> Vec<&'static [u8]> {
    blob.map(|blob| {
        fstart_amdfw_format::microcode::patches(blob)
            .map_while(Result::ok)
            .collect()
    })
    .unwrap_or_default()
}

/// DF topology, board bus counts, the MMIO/IO planner and its maps
/// (SOC_DF §3.3–3.4). Runs before NBIO: every NBIO access goes through a
/// root bus the DF routes.
pub fn data_fabric<V: Version, S>(ctx: &mut Ctx<S>) -> Result<(), &'static str> {
    let mut topology = topology::discover(&ctx.df, ctx.generation).step("DF topology")?;
    let single_socket_bus_policy = topology.sockets > 1
        && ctx.policy.df.bus_counts.is_some_and(|c| {
            c[4..].iter().all(|&n| n == 0) && c[..4].iter().copied().sum::<u16>() >= 256
        });
    if !single_socket_bus_policy
        && let Some(ranges) =
            plan::plan_buses(&topology.root_bridges, &ctx.policy.df).step("DF bus plan")?
    {
        program::bus_maps::<V, _>(&ctx.df, &mut topology, &ranges);
    }
    ctx.phys_addr_bits = phys_addr_bits(ctx.generation, ctx.policy.ccx.smee);
    let plan = plan::plan(
        &plan::Input {
            tom: ctx.tops.tom,
            tom2: ctx.tops.tom2.unwrap_or(0),
            ecam_base: ctx.pci_root.ecam_base,
            ecam_size: ctx.pci_root.ecam_size(),
            phys_addr_bits: ctx.phys_addr_bits,
            root_bridges: &topology.root_bridges,
            mmio_pairs: V::MMIO_PAIRS,
        },
        &ctx.policy.df,
    )
    .step("DF plan")?;
    // SAFETY: the BSP owns every node's DF during the silicon init.
    let nodes = unsafe { ctx.df.each(&topology.nodes) };
    program::mmio::<V, _>(&nodes, &plan.mmio);
    program::io::<V, _>(&nodes, &plan.io);
    for rb in &plan.root_bridges {
        let io = rb.io_pool.unwrap_or(Window::new(0, 0));
        fstart_log::info!(
            "df: rb {}.{} buses {:#x}-{:#x} mmio {:#x}+{:#x} io {:#x}+{:#x}",
            rb.socket,
            rb.index,
            rb.bus.base,
            rb.bus.limit,
            rb.below.base,
            rb.below.size,
            io.base,
            io.size
        );
    }
    ctx.non_pci = plan.root_bridges.iter().map(NonPci::of).collect();
    ctx.topology = topology;
    ctx.plan = plan;
    Ok(())
}

/// CPUID 8000_0008 EAX\[7:0\], minus the memory-encryption reduction
/// (8000_001F EBX\[11:6\]) where it applies: Rome always, Milan with SMEE
/// (SOC_DF §3.4).
fn phys_addr_bits(generation: Silicon, smee: bool) -> u8 {
    let bits = fstart_arch::x86::cpuid(0x8000_0008).0 & 0xff;
    let reduced = (fstart_arch::x86::cpuid(0x8000_001f).1 >> 6) & 0x3f;
    let reduce = match generation {
        Silicon::Zp => false,
        Silicon::Ssp | Silicon::Mts => true,
        Silicon::Gn | Silicon::Vmr => smee,
    };
    (bits - if reduce { reduced } else { 0 }) as u8
}

/// Socket 0's C2P mailbox through its PSP BAR, its one normal-mode owner.
/// Once per boot: the session's commands use its retained storage.
pub fn psp<S>(ctx: &Ctx<S>) -> Result<fstart_driver_amd::psp::boot::Psp, &'static str> {
    use fstart_driver_amd::psp::{Mailbox, MmioTransport, Session, Storage};
    static mut STORAGE: Storage = Storage::new();
    if ctx.psp_bar == 0 {
        return Err("PSP BAR");
    }
    // SAFETY: the BAR NBIO programmed; the flow owns the mailbox.
    let mailbox = Mailbox::new(
        unsafe { MmioTransport::new(ctx.psp_bar) },
        ctx.generation.into(),
    );
    // SAFETY: firmware BSS, identity mapped and reserved until reset; the
    // flow's ReadyToBoot is its one user.
    Session::new(mailbox, unsafe { &mut *core::ptr::addr_of_mut!(STORAGE) }).step("PSP BAR")
}

#[cfg(test)]
mod tests {
    use fstart_driver_amd::df::plan::Window;

    #[test]
    fn a_window_kept_clear_is_never_allocated() {
        let pool = super::NonPci::new(Window::new(0xfd00_0000, 0x0100_0000));
        for kept in [0xfd00_0000, 0xfd40_0000, 0xfdf0_0000] {
            let mut pool = pool;
            pool.keep_clear(kept, 0x10_0000);
            let windows: std::vec::Vec<_> = core::iter::from_fn(|| pool.alloc(0x10_0000)).collect();
            assert!(windows.len() >= 8);
            assert!(!windows.contains(&kept));
        }
        let mut other = pool;
        other.keep_clear(0xe000_0000, 0x10_0000);
        assert_eq!(other, pool);
    }

    #[test]
    fn non_pci_bars_are_aligned_and_fit() {
        let mut pool = super::NonPci::new(Window::new(0xaf00_0000, 0x0100_0000));
        let smu = pool.alloc(1 << 20).unwrap();
        let psp = pool.alloc(1 << 20).unwrap();
        let ioapic = pool.alloc(0x1000).unwrap();
        let iommu = pool.alloc(512 << 10).unwrap();
        assert_eq!(smu, 0xaff0_0000);
        assert_eq!(psp, 0xafe0_0000);
        assert_eq!(ioapic, 0xafdf_f000);
        assert_eq!(iommu, 0xafd0_0000, "aligned below the IOAPIC page");
        assert_eq!(
            super::NonPci::new(Window::new(0x1000, 0x1000)).alloc(0x2000),
            None
        );
        assert_eq!(pool.alloc(0), None);
    }
}
