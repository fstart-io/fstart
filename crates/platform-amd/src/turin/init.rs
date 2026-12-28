// SPDX-License-Identifier: MIT OR Apache-2.0
//! Turin on the shared boot flow (`soc::Init` and `flow::Soc`).
//!
//! | POST | Step |
//! |---|---|
//! | 20 | PSP tOS wait, DF4 topology, MMIO and I/O routes, FCH |
//! | 38 | MPIO link training |
//! | 3a | Retained Kunlun USB, NBIO IOHC/NBIF/IOAPIC/IOMMU/PSP BAR |
//! | 50 | MP init (x2APIC, Zen 5 AP launch) |
//! | 58 | SMM, PSP SmmInfo and optional EINJ |
//! | 60 | PCI enumeration, legacy VGA, INTx routing |
//! | 70 | SMU features, ACPI and SMBIOS |
extern crate alloc;

use alloc::vec::Vec;

use super::{Brh, Config, ECAM_BUSES, MAX_THREADS, TSEG_SIZE, Variant, pcie};
use crate::{
    acpi,
    board::SocId,
    flow::{Ctx, Mapped, Silicon as Up, Tables},
    layout::Region,
    rs,
    soc::{Entered, Fabric, Init},
};
use fstart_arch::x86::{
    self,
    cpu::{
        amd::msr::{MMIO_CFG_BASE, MmioCfgBase},
        msr::{MsrAccess, NativeMsr},
    },
    ioapic::IoApic,
    lapic::Lapic,
    mp::{CpuIdentity, CpuVendor, MpHandle},
};
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::{
    apob::{self, Apob, brh as apob_brh},
    ccx::{self, brh as cpu, microcode, mp::Fam17hCpu, tsc::Tsc},
    df::{self, plan, v4},
    fch::{self, FchHw, Native, acpimmio, lpc, songshan},
    nbio::{brh, iohc, iommu},
    psp::{self, C2pTransport},
    smn::Smn,
    smu::{self, Smu},
    window::Window,
};
use fstart_pci::{EcamDevice, PciAddress, PciEcam, ecam::GlobalEcam};
use tock_registers::interfaces::Readable;

/// How long tOS may take to accept commands after x86 starts (the S4056
/// took 394 ms; V241 AGESA waits without bound).
const TOS_READY_US: u64 = 5_000_000;

fn step<V: Variant>(code: u8, name: &str) {
    fch::post_native(code);
    fstart_log::info!("{}: [{:#x}] {}", V::NAME, code, name);
}

/// The handles of the Turin flow.
pub struct Hw {
    pub fch: Native<Tsc>,
    pub clock: Tsc,
    pub ecam_base: u64,
    pub ecam_segments: u8,
}

/// Per-root-bridge NBIO state gathered during chipset init and consumed by
/// INTx routing and ACPI table generation.
pub(super) struct Root {
    pub socket: u8,
    pub segment: u16,
    pub ioapic: acpi::Ioapic,
    pub features: u32,
    pub iommu: Option<iommu::Iommu>,
    pub routes: Vec<acpi::prt::Bridge>,
    pub rb: u8,
}

/// The plan of the Brh DF4.5 fabric: up to 16 root bridges, 32 MMIO and 16 I/O pairs.
pub(super) type BrhPlan =
    plan::Plan<16, { df::brh::MMIO_PAIRS as usize }, { df::brh::IO_PAIRS as usize }>;

/// What the Turin silicon steps hand from phase to phase.
pub struct State {
    pub(super) sockets: u8,
    roots: heapless::Vec<df::brh::Root, 16>,
    pub(super) plan: BrhPlan,
    pub(super) bars: Vec<Root>,
    pub(super) pm_base: u16,
    primary_roots: [(u16, u8); 2],
    threads: u16,
    pub(super) socket_shift: u8,
    launch: heapless::Vec<(u8, cpu::Launch), { MAX_THREADS - 1 }>,
    expected_apics: heapless::Vec<u32, MAX_THREADS>,
    psp_bar: u32,
    psp: Option<psp::boot::Psp>,
    pub(super) einj: Option<rs::Einj>,
}

/// Wait for the PSP's tOS to set `READY` on Brh's SMN C2P mailbox before
/// DF, MPIO, or MP init begins.
#[inline]
fn wait_for_tos(timer: &Tsc) -> Result<(), &'static str> {
    // SAFETY: single-socket Brh's primary root is on bus zero; BSP owns SMN.
    let transport =
        unsafe { psp::SmnTransport::new_at(Smn::on_bus(GlobalEcam, 0), psp::mailbox::C2P_SMN_BRH) };
    let start = fstart_core::services::Timer::timestamp_us(timer);
    let mailbox = psp::Mailbox::new(transport, psp::Variant::Gn).with_timeout(TOS_READY_US);
    let cmd = mailbox.wait_ready(timer).map_err(|e| match e {
        psp::PspError::Recovery => "Brh PSP recovery firmware",
        psp::PspError::Unavailable => "Brh PSP mailbox unavailable",
        _ => "Brh PSP tOS not ready",
    })?;
    fstart_log::info!(
        "turin: PSP ready after {} ms (C2P {:#x})",
        (fstart_core::services::Timer::timestamp_us(timer) - start) / 1000,
        cmd
    );
    Ok(())
}

#[inline]
fn init_roots(sockets: u8, plan: &BrhPlan) -> Result<(Vec<Root>, u32), &'static str> {
    let mut out = Vec::new();
    let mut psp = None;
    let mut seen = [0u8; 2];
    for root in &plan.root_bridges {
        let socket = usize::from(root.socket);
        if socket >= 2 {
            return Err("Brh socket index");
        }
        let segment = root.segment;
        let bus = root.bus.base;
        let index = brh::root_bridge_index_at(segment, bus).ok_or("Brh host RB index")?;
        if seen[socket] & (1 << index) != 0 {
            return Err("Brh host RB index");
        }
        seen[socket] |= 1 << index;
        let pool = root.below_pools.non_pci;
        let base = u32::try_from(pool.base).map_err(|_| "Brh 32-bit NBIO BAR pool")?;
        if pool.size < 2 << 20 || base & 0xf_ffff != 0 {
            return Err("Brh NBIO BAR pool");
        }
        let iommu_base = iommu::Base::new(pool.base).ok_or("Brh NBIO BAR pool")?;
        // SAFETY: BSP owns SMN; PCI/DF discovery established this root bus.
        let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
        if !brh::init_iohc(&smn, index, bus, root.primary) {
            return Err("Brh IOHC init");
        }
        brh::init_nbif(&smn, index, bus);
        let id = if sockets > 1 {
            0xe0 + root.socket * 8 + index
        } else {
            0xf1 + index
        };
        let ioapic = base + (iommu::MMIO_SIZE as u32);
        if !brh::map_ioapic(&smn, index, ioapic, id, root.primary) {
            return Err("Brh IOAPIC BAR");
        }
        // SAFETY: the checked IOAPIC BAR is inside its routed UC pool.
        let apic = unsafe { IoApic::new(ioapic as usize) };
        if apic.id() != id || apic.redirection_entries() != 32 {
            return Err("Brh IOAPIC readback");
        }
        apic.mask_all();
        // Match V241 ordering: enable the IOMMU BAR first, program L1/L2 and
        // EFR shadow registers, then capture the post-init MMIO state for IVRS.
        let iommu = if brh::enable_iommu_bar_at(segment, bus, iommu_base)? {
            brh::init_iommu(&smn, index);
            // SAFETY: this RB's reserved, uncached BAR pool.
            Some(unsafe { brh::capture_iommu_at(segment, bus, iommu_base) }?)
        } else {
            None
        };
        if iommu.is_none() {
            if index < 4 {
                return Err("Brh IOMMU capability");
            }
            // V241 NbioCreateIvhd: the IOMMU of RB index - 4 covers it.
            fstart_log::info!(
                "turin: S{} RB {} seg {} bus {:#x} is covered by RB {}'s IOMMU",
                root.socket,
                index,
                segment,
                bus,
                index - 4
            );
        }
        if index == 0 {
            let bar = base + (1 << 20);
            if let Some(existing) = iohc::PSP_BAR.base(&smn)
                && existing != u64::from(bar)
            {
                return Err("Brh inherited PSP BAR disagrees with the DF plan");
            }
            iohc::map_psp(&smn, bar).map_err(|_| "Brh PSP BAR lock")?;
            if iohc::PSP_BAR.base(&smn) != Some(bar.into()) {
                return Err("Brh PSP BAR readback");
            }
            if root.socket == 0 {
                // SAFETY: BAR read back, below 4 GiB, exclusively owned.
                let c2p = unsafe {
                    psp::MmioTransport::new_at(bar.into(), psp::mailbox::C2P_MMIO_OFFSET_BRH)
                }
                .read(psp::mailbox::C2pReg::Cmd);
                if c2p == u32::MAX {
                    return Err("Brh PSP mailbox unavailable");
                }
                fstart_log::info!("turin: PSP BAR {:#x} C2P={:#x}", bar, c2p);
                psp = Some(bar);
            }
        }
        out.push(Root {
            socket: root.socket,
            segment,
            ioapic: acpi::Ioapic {
                id,
                base: ioapic.into(),
            },
            features: brh::ioapic_features(index).address(),
            iommu,
            routes: Vec::new(),
            rb: index,
        });
    }
    if out.iter().any(|root| {
        root.iommu.is_none()
            && !root.rb.checked_sub(4).is_some_and(|host| {
                out.iter().any(|other| {
                    other.socket == root.socket && other.rb == host && other.iommu.is_some()
                })
            })
    }) {
        return Err("Brh orphan small IOHC");
    }
    Ok((out, psp.ok_or("Brh PSP root")?))
}

#[inline]
fn smu_on(segment: u16, bus: u8, timer: Tsc) -> Smu<GlobalEcam, Tsc> {
    // SAFETY: BSP exclusively owns the socket's primary root SMN pair.
    let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
    Smu::new(smn, smu::brh::MAILBOX, timer, smu::brh::ID_LIMIT).with_timeout_us(2_000_000)
}

fn enable_smu_and_mpio_pm<V: Variant>(state: &State, timer: Tsc, sync_flood_to_apml: bool) {
    use fstart_driver_amd::dxio::mpio::mailbox::Mailbox;
    for socket in 0..state.sockets {
        let (segment, bus) = state.primary_roots[usize::from(socket)];
        let smu = smu_on(segment, bus, timer);
        // SAFETY: BSP exclusively owns the socket's primary root SMN pair
        // and idle MPIO mailbox before payload handoff.
        let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
        let clock_gating = Some(crate::rs::power::ClockGating {
            mailbox: unsafe { Mailbox::new_brh(crate::rs::mpio::UBM_POLL) },
            smn: &smn,
            args: [
                u32::from(smu::brh::DEFAULT_FEATURES & smu::brh::FEATURE_CLOCK_GATING != 0),
                u32::from(smu::brh::DEFAULT_FEATURES & smu::brh::FEATURE_LCLK_DEEP_SLEEP != 0),
                0,
            ],
        });
        crate::rs::power::late_smu(
            V::NAME,
            socket,
            &smu,
            crate::rs::power::LateSmu {
                features: smu::brh::DEFAULT_FEATURES,
                features_ext: smu::brh::DEFAULT_FEATURES_EXT,
                sync_flood_to_apml,
            },
            &timer,
            clock_gating,
        );
    }
}

impl<V: Variant> Init for Brh<V> {
    const NAME: &'static str = V::NAME;

    type Config = Config;
    type Identity = u32;
    type Hw = Hw;
    type Lanes<'a> = rs::Lanes<'a>;
    type Runtime = ();
    type FchUp = State;
    type Trained = State;
    type Chipset = State;
    type Cpu = Fam17hCpu<Self, cpu::Threads>;
    type State = State;

    /// Retain the ABL's live aligned ECAM (below or above 4 GiB) and eSPI setup.
    fn enter(_: &Config, msr: &NativeMsr) -> Entered<Self> {
        let ecam = msr.reg(MMIO_CFG_BASE);
        let base = ecam.read(MmioCfgBase::ADDRESS) << MmioCfgBase::ADDRESS.shift;
        let live_buses = 1u16.checked_shl(ecam.read(MmioCfgBase::BUS_RANGE) as u32);
        let window_size = live_buses.map(|buses| u64::from(buses) << 20);
        // The identity map reaches an ECAM above 4 GiB with 1 GiB pages up to
        // the Turin reset layout's mapped ceiling (128 PDPTs = 64 TiB) and the
        // CPU's physical address width.
        let one_gib_pages = x86::cpuid(0x8000_0001).3 & (1 << 26) != 0;
        let mapped_limit = (super::SINGLE_HALF.layout.pdpts * 512) << 30;
        let phys_bits = x86::physical_address_bits().min(63);
        let phys_limit = 1u64 << phys_bits;
        let ecam_limit = mapped_limit.min(phys_limit);
        let ecam_ok = ecam.is_set(MmioCfgBase::ENABLE)
            && live_buses.is_some_and(|buses| {
                (ECAM_BUSES..=ECAM_BUSES * crate::soc::MAX_PCI_SEGMENTS as u16).contains(&buses)
            })
            && window_size.is_some_and(|size| {
                base != 0
                    && base.is_multiple_of(size)
                    && base.checked_add(size).is_some_and(|end| {
                        end <= ecam_limit && (base >= (1u64 << 32) || end < (1u64 << 32))
                    })
            })
            && (base < (1u64 << 32) || one_gib_pages);
        if !ecam_ok {
            // Nothing is reachable without it, not even the board's console
            // decode: halt with the POST code of an unusable ECAM.
            fstart_driver_amd::fch::post_native(0x16);
            fstart_arch::x86::boot::halt();
        }
        let ecam_segments = (live_buses.unwrap_or(ECAM_BUSES) / ECAM_BUSES) as u8;
        fstart_pci::ecam::init_segments(base as usize, ecam_segments.into());
        // SAFETY: BSP owns ACPI MMIO/ECAM programming before console.
        unsafe { acpimmio::enable_acpimmio() };
        let clock = Tsc::native(msr);
        // SAFETY: BSP owns the primary FCH through boot.
        let fch = unsafe { Native::new(clock) };
        let pre_init = if !fch.lpc().at(lpc::ID).matches_all(lpc::Id::VENDOR::Amd) {
            Err("Brh FCH LPC")
        } else {
            Ok(())
        };
        Entered {
            hw: Hw {
                fch,
                clock,
                ecam_base: base,
                ecam_segments,
            },
            clock: Some(clock),
            pre_init,
        }
    }

    fn identify(_: &Hw, _: &Config, _: Option<Tsc>) -> Result<u32, &'static str> {
        let cpu = CpuIdentity::current();
        let package = (x86::cpuid(0x8000_0001).1 >> 28) as u8;
        if cpu.vendor != CpuVendor::Amd || !super::is_turin(cpu.signature, package) {
            return Err("not a Turin SP5 CPU");
        }
        Ok(cpu.signature)
    }

    fn psp(_: &Hw) -> psp::Variant {
        psp::Variant::Gn
    }

    fn pci_segment(hw: &Hw) -> PciRootInfo {
        PciRootInfo {
            segment: 0,
            ecam_base: hw.ecam_base,
            bus_start: 0,
            bus_end: (ECAM_BUSES - 1) as u8,
        }
    }

    fn pci_segments(hw: &Hw) -> crate::soc::Segments {
        crate::soc::segments(Self::pci_segment(hw), hw.ecam_segments.into())
    }

    fn init_fch(ctx: &Ctx<'_, Self>) -> Result<State, &'static str> {
        step::<V>(0x20, "DF4, FCH");
        let apob = ctx.memory.apob.ok_or("Brh APOB")?;
        if EcamDevice::new(0, 0x18, 0).vendor_id() != 0x1022 {
            return Err("Brh DF PCI function");
        }
        // SAFETY: DF node 0 is present, BSP owns DF selector before APs start.
        let df0 = unsafe { v4::Df::new(GlobalEcam, 0) };
        let sockets = df::brh::socket_count(&df0).ok_or("Brh DF socket count")?;
        // The APOB's IOS order joined to the live DF instances and bus
        // routes; model 00h has a different IOS numbering.
        let order0 = apob_brh::ios_order_socket(apob, 0).map_err(|_| "Brh APOB IOS order")?;
        let order1 = if sockets > 1 {
            apob_brh::ios_order_socket(apob, 1).map_err(|_| "Brh S1 APOB IOS order")?
        } else {
            order0
        };
        let orders: [&[u8]; 2] = [order0, order1];
        let model_zero = ctx.identity & 0x0fff_0ff0 == 0x00b0_0f00;
        let roots = df::brh::roots_multi(
            sockets,
            |s| {
                // SAFETY: DF node `s` is present and BSP owns its indirect pair.
                unsafe { v4::Df::new(GlobalEcam, s) }
            },
            model_zero,
            &orders[..usize::from(sockets)],
        )
        .map_err(|_| "Brh DF roots")?;
        for root in &roots {
            fstart_log::info!(
                "DF: S{} IOS {} → fabric {:#x}, segment {}, buses {:#x}-{:#x}",
                root.socket,
                root.ordinal,
                root.route.destination,
                root.route.segment,
                root.route.buses.base,
                root.route.buses.limit
            );
        }
        if roots.iter().any(|root| {
            root.route.segment >= ctx.hw.ecam_segments
                || u16::from(root.route.buses.limit) >= ECAM_BUSES
        }) {
            return Err("Brh PCI segment layout");
        }
        let bridges: heapless::Vec<_, 16> = roots
            .iter()
            .map(|root| df::RootBridge {
                socket: root.socket,
                segment: u16::from(root.route.segment),
                index: root.ordinal,
                fabric_id: root.route.destination,
                bus_base: root.route.buses.base,
                bus_limit: root.route.buses.limit,
                primary: root.socket == 0 && root.ordinal == 4,
            })
            .collect();
        let mut primary_roots = [(0u16, 0u8); 2];
        for (s, slot) in primary_roots
            .iter_mut()
            .enumerate()
            .take(usize::from(sockets))
        {
            let root = bridges
                .iter()
                .find(|r| r.socket == s as u8 && r.index == 4)
                .or_else(|| bridges.iter().find(|r| r.socket == s as u8))
                .ok_or("Brh primary root")?;
            *slot = (root.segment, root.bus_base);
        }
        let resolved_io: Option<heapless::Vec<u32, 16>> =
            (!ctx.config.io_sizes.is_empty()).then(|| {
                // Match DF planner's logical order (segment, bus_base) so 1P and
                // 2P topologies both resolve cleanly without a fixed array length.
                let mut order: heapless::Vec<usize, 16> = (0..bridges.len()).collect();
                order.sort_unstable_by_key(|&i| (bridges[i].segment, bridges[i].bus_base));
                order
                    .into_iter()
                    .map(|i| {
                        let rb = &bridges[i];
                        ctx.config
                            .io_sizes
                            .iter()
                            .find(|&&(s, idx, _)| s == rb.socket && idx == rb.index)
                            .map_or(0, |&(_, _, size)| size)
                    })
                    .collect()
            });
        let plan: BrhPlan = plan::plan_for_io(
            &plan::Input {
                tom: ctx.memory.top_mem,
                tom2: ctx.memory.top_mem2.unwrap_or(0),
                ecam_base: ctx.hw.ecam_base,
                ecam_size: (u64::from(ECAM_BUSES) * u64::from(ctx.hw.ecam_segments)) << 20,
                phys_addr_bits: x86::physical_address_bits() as u8,
                root_bridges: &bridges,
                mmio_pairs: df::brh::MMIO_PAIRS,
            },
            &plan::Policy::df3(),
            resolved_io.as_deref(),
        )
        .map_err(|_| "Brh resource plan")?;
        fstart_log::info!(
            "turin: planned windows for {} DF roots ({} socket(s))",
            plan.root_bridges.len(),
            sockets
        );
        for socket in 0..sockets {
            // SAFETY: DF node `socket` is present and BSP owns its indirect pair.
            let df = unsafe { v4::Df::new(GlobalEcam, socket) };
            df::brh::program(&df, &plan).map_err(|_| "Brh DF routing")?;
        }

        let fch = &ctx.hw.fch;
        let raw_pm_base = fch.acpi().at(acpimmio::PM_ACPI_PM1_EVT).get();
        let pm_base = match raw_pm_base {
            0x400 | 0x800 => raw_pm_base,
            u16::MAX => {
                fstart_log::error!("turin: PM_ACPI_PM1_EVT unreadable ({:#x})", raw_pm_base);
                return Err("Brh ACPI PM base");
            }
            other => {
                fstart_log::info!("turin: PM_ACPI_PM1_EVT was {:#x}; programming 0x400", other);
                0x400
            }
        };
        let ports = rs::acpi::soc(pm_base, true).ports;
        acpimmio::acpi_ports(fch.acpi(), ports);
        acpimmio::enable_hpet_ioapic(fch.acpi());
        fch::irq::legacy_defaults(fch.io());
        // SAFETY: the fixed FCH IOAPIC was just enabled and the BSP owns it.
        let ioapic = unsafe { IoApic::new(fch::IOAPIC as usize) };
        ioapic.set_id(0);
        if ioapic.id() != 0 || ioapic.redirection_entries() != 24 {
            return Err("Brh FCH IOAPIC");
        }
        ioapic.mask_all();
        Ok(State {
            sockets,
            roots,
            plan,
            bars: Vec::new(),
            pm_base,
            primary_roots,
            threads: 0,
            socket_shift: 0,
            launch: heapless::Vec::new(),
            expected_apics: heapless::Vec::new(),
            psp_bar: 0,
            psp: None,
            einj: None,
        })
    }

    async fn train_dxio<'a, 'b>(
        ctx: &'a Ctx<'a, Self>,
        state: State,
        lanes: Self::Lanes<'b>,
    ) -> Result<State, &'static str> {
        step::<V>(0x38, "MPIO");
        let s0_roots: heapless::Vec<_, 8> = state
            .roots
            .iter()
            .copied()
            .filter(|root| root.socket == 0)
            .collect();
        let links = pcie::train(
            0,
            &s0_roots,
            lanes,
            ctx.config.early_cores,
            &ctx.clock,
            || fch::gpio::release_perst(&ctx.hw.fch, ctx.config.perst),
        )
        .await?;
        for link in &links {
            fstart_log::info!(
                "turin: PCIe lanes {}-{} at {:02x}:{:02x}.{} {} (status {:#x})",
                link.start,
                link.end,
                link.bridge.bus(),
                link.bridge.device(),
                link.bridge.function(),
                if link.trained { "up" } else { "down" },
                link.status
            );
        }
        let s1_roots: heapless::Vec<_, 8> = state
            .roots
            .iter()
            .copied()
            .filter(|root| root.socket != 0)
            .collect();
        if !s1_roots.is_empty() {
            if !ctx.config.peer_ports.is_empty() {
                let (seg1, bus1) = state.primary_roots[1];
                // SAFETY: validated primary root for socket 1; BSP owns its
                // SMN pair and peer ACPI-MMIO bank.
                let smn1 = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(seg1, bus1, 0, 0)) };
                let acpi1 = unsafe {
                    fstart_driver_amd::window::SmnWindow::new(smn1, fch::acpimmio::SMN_BASE)
                };
                let s1_links = pcie::train(
                    1,
                    &s1_roots,
                    rs::Lanes {
                        fixed: ctx.config.peer_ports,
                        ubm: &[],
                    },
                    &[],
                    &ctx.clock,
                    || fch::gpio::release_perst_in(&acpi1, ctx.config.perst),
                )
                .await?;
                for link in &s1_links {
                    fstart_log::info!(
                        "turin: S1 PCIe lanes {}-{} at {:02x}:{:02x}.{} {} (status {:#x})",
                        link.start,
                        link.end,
                        link.bridge.bus(),
                        link.bridge.device(),
                        link.bridge.function(),
                        if link.trained { "up" } else { "down" },
                        link.status
                    );
                }
            } else {
                pcie::hide_inactive(&s1_roots)?;
            }
        }
        Ok(state)
    }

    fn init_chipset(ctx: &Ctx<'_, Self>, mut state: State, (): ()) -> Result<State, &'static str> {
        step::<V>(0x3a, "USB, NBIO");
        for socket in 0..state.sockets {
            let (segment, bus) = state.primary_roots[usize::from(socket)];
            // SAFETY: primary root was validated and BSP owns SMN during init.
            let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
            let smu = Smu::new(smn, smu::brh::MAILBOX, ctx.clock, smu::brh::ID_LIMIT)
                .with_timeout_us(2_000_000);
            songshan::usb::ColdBoot::retained(ctx.config.usb, &smn, &smu)
                .map_err(|_| "Kunlun retained USB")?;
        }
        if ctx.config.reset_on_sync_flood {
            for socket in 0..state.sockets {
                let (segment, bus) = state.primary_roots[usize::from(socket)];
                let smu = smu_on(segment, bus, ctx.clock);
                if songshan::SyncFlood::Turin.enable(&smu).is_err() {
                    fstart_log::warn!("turin: S{} SMU reset on sync flood failed", socket);
                }
            }
        }
        let (bars, psp_bar) = init_roots(state.sockets, &state.plan)?;
        state.bars = bars;
        state.psp_bar = psp_bar;
        // Establish the normal-mode PSP mailbox owner before SMM is installed.
        state.psp = Some(rs::psp_session_at(
            psp_bar,
            psp::mailbox::C2P_MMIO_OFFSET_BRH,
        )?);
        Ok(state)
    }

    fn cpu_driver(
        ctx: &Ctx<'_, Self>,
        state: &mut State,
        microcode: Option<&'static [u8]>,
    ) -> Result<Self::Cpu, &'static str> {
        step::<V>(0x50, "MP");
        let apob = ctx.memory.apob.ok_or("Brh APOB")?;
        let blob = microcode.ok_or("Brh microcode missing")?;
        let patch = microcode::Bundle::<Self>::parse(blob)
            .and_then(|patches| patches.select(ctx.identity))
            .map_err(|_| "Brh microcode for CPU revision")?;
        if x86::cpuid(0).0 < 0xb || x86::cpuid(0x8000_0000).0 < 0x8000_0026 {
            return Err("Brh CPU topology leaves");
        }
        let levels = core::array::from_fn(|index| {
            let (eax, _, ecx, _) = x86::cpuid_count(0x8000_0026, index as u32);
            (eax, ecx)
        });
        let (smt, _, _, bsp_apic) = x86::cpuid_count(0xb, 0);
        let layout =
            cpu::ApicLayout::decode(levels, (smt & 31) as u8).ok_or("Brh CPUID topology layout")?;
        state.socket_shift = layout.socket_shift();
        state.launch.clear();
        state.expected_apics.clear();
        let mut total_threads = 0usize;
        for socket in 0..state.sockets {
            let core_map = apob_brh::core_map(apob, socket).map_err(|_| "Brh core map")?;
            total_threads += core_map.threads();
            let aps = cpu::launch_order_socket::<MAX_THREADS>(&core_map, socket == 0)
                .map_err(|_| "Brh launch order")?;
            for ap in aps {
                state
                    .launch
                    .push((socket, ap))
                    .map_err(|_| "Brh launch order")?;
            }
            let apics = layout
                .expected_for_socket::<MAX_THREADS>(socket, &core_map)
                .ok_or("Brh APOB/CPUID topology disagreement")?;
            for id in apics {
                state
                    .expected_apics
                    .push(id)
                    .map_err(|_| "Brh APOB/CPUID topology disagreement")?;
            }
        }
        if state.expected_apics.first().copied() != Some(bsp_apic) {
            return Err("Brh BSP APIC ID");
        }
        let threads = u16::try_from(total_threads).map_err(|_| "Brh CPU count")?;
        if usize::from(threads) != state.launch.len() + 1 || threads > ctx.board.max_cpus {
            return Err("Brh launch count");
        }
        state.threads = threads;
        if !Lapic::enable_x2apic() {
            return Err("Brh x2APIC");
        }
        let logical_id = cpu::logical_id(ctx.identity).ok_or("Brh logical CPU ID")?;
        use fstart_driver_amd::ccx::brand;
        let threads_cfg = cpu::Threads {
            name: brand::read(&smu_on(0, 0, ctx.clock), brand::GET_NAME_STRING),
            logical_id,
            layout,
            patch,
            cstate_io_base: state.pm_base + 0x13,
            cc6: true,
        };
        Ok(Fam17hCpu::ccx_sequence(V::NAME, threads_cfg, cpu::thread_init).serialized())
    }

    fn threads(_: &Ctx<'_, Self>, state: &State) -> Result<u16, &'static str> {
        Ok(state.threads)
    }

    fn release_aps(_: &Ctx<'_, Self>, state: &State, aps: u16) -> Result<(), u32> {
        crate::mp::release_serial(&state.launch, aps, |(socket, ap)| {
            let (segment, bus) = state.primary_roots[usize::from(socket)];
            // SAFETY: primary root was validated and BSP owns SMN during launch.
            let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
            cpu::release(&smn, ap)
        })
    }

    fn cpu_errors(cpu: &Self::Cpu) -> u32 {
        cpu.errors()
    }

    fn cpus_up(
        _: &Ctx<'_, Self>,
        state: State,
        _: &MpHandle,
        apic_ids: &[u32],
    ) -> Result<State, &'static str> {
        if apic_ids != state.expected_apics.as_slice()
            || !x86::mp::online_apic_ids().eq(state.expected_apics.iter().copied())
        {
            return Err("Brh observed APIC IDs differ from the APOB/CPUID topology");
        }
        Ok(state)
    }

    fn fabric<'a>(ctx: &Ctx<'_, Self>, state: &'a State) -> Fabric<'a> {
        Fabric {
            segment: Self::pci_segment(ctx.hw),
            segments: ctx.hw.ecam_segments.into(),
            bridges: &state.plan.root_bridges,
        }
    }

    fn route_legacy_vga(_: &Ctx<'_, Self>, state: &State, root: &df::plan::RootBridgePlan) {
        for socket in 0..state.sockets {
            // SAFETY: host node was checked and BSP owns DF until the PSP lock.
            let df = unsafe { v4::Df::new(GlobalEcam, socket) };
            v4::route_vga(&df, root.fabric_id);
        }
    }

    fn after_resources(
        _: &Ctx<'_, Self>,
        _: &mut State,
        _: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        Ok(())
    }

    fn ready_to_boot(
        _: &Ctx<'_, Self>,
        state: &mut State,
        pci: &PciEcam,
    ) -> Result<(), &'static str> {
        use fstart_driver_amd::dxio::brh::ports;
        for (root, bars) in pci.roots().iter().zip(&mut state.bars) {
            let segment = bars.segment;
            let bus = *root.buses().start();
            // SAFETY: same DF-validated NBIO bus and BSP-exclusive SMN pair.
            let smn = unsafe { Smn::on_root(GlobalEcam, PciAddress::new(segment, bus, 0, 0)) };
            let devfns =
                &ports::NATIVE_DEVFNS[..ports::slots(bars.rb).ok_or("Brh bridge count")?];
            for (logical, &devfn) in devfns.iter().enumerate() {
                let bridge =
                    EcamDevice::new_address(PciAddress::new(segment, bus, devfn >> 3, devfn & 7));
                if pci.device(bridge.address()).is_none() || bridge.read16(0x0a) != 0x0604 {
                    continue;
                }
                let route = brh::route_interrupt(&smn, bars.rb, logical as u8)
                    .ok_or("Brh PCI INTx readback")?;
                bars.routes.push(acpi::prt::Bridge {
                    device: bridge.address().device(),
                    function: bridge.address().function(),
                    route,
                    internal: false,
                });
            }
            // The internal bridges of a large IOHC: 7.1 (xHCI, NTB, PSP) and
            // 7.2 (SATA). Without them every INTx behind them has no GSI.
            for function in 1..=2 {
                let bridge = EcamDevice::new_address(PciAddress::new(segment, bus, 7, function));
                if bars.rb >= 4
                    || pci.device(bridge.address()).is_none()
                    || bridge.read16(0x0a) != 0x0604
                {
                    continue;
                }
                let route = brh::route_interrupt(&smn, bars.rb, brh::nbif_routing(function))
                    .ok_or("Brh NBIF INTx readback")?;
                bars.routes.push(acpi::prt::Bridge {
                    device: 7,
                    function,
                    route,
                    internal: true,
                });
            }
        }
        Ok(())
    }

    fn end_of_post(ctx: &Ctx<'_, Self>, state: &mut State) {
        step::<V>(0x70, "SMU features, ACPI, SMBIOS");
        enable_smu_and_mpio_pm::<V>(state, ctx.clock, ctx.config.sync_flood_to_apml);
    }

    fn finalize(ctx: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        let fch = &ctx.hw.fch;
        let ports = rs::acpi::soc(state.pm_base, true).ports;
        x86::legacy_pc::initialize_pic(0x20, 0x28);
        for mask in [0x21u16, 0xa1] {
            fch.io().write8(mask.into(), 0xff);
        }
        fch::sx::cold_direct_acpi(fch, &ports);
        let psp = state.psp.as_mut().ok_or("Brh PSP")?;
        psp::boot::lock(psp, &ctx.clock).map_err(|(name, _)| name)
    }

    /// The memory training for the ABL of the next boot
    /// ([`crate::restore`]): this boot got here on it. Then the PSP's
    /// ReadyToBoot.
    fn boot_done(ctx: &Ctx<'_, Self>, state: &mut State) -> Result<(), &'static str> {
        let half = ctx
            .board
            .sp5_half(SocId::Turin)
            .unwrap_or(super::SINGLE_HALF);
        if let Some(apob) = ctx.memory.apob {
            crate::restore::keep(V::NAME, &ctx.hw.fch, ctx.clock, apob, &media(&half));
        }
        let psp = state.psp.as_mut().ok_or("Brh PSP")?;
        // SAFETY: all application CPUs are parked and SMRAM/DF are locked.
        unsafe { psp::boot::ready_to_boot(psp, &ctx.clock, crate::tpm::active()) }
            .map_err(|(name, _)| name)
    }
}

/// The flash Turin booted from: its half of the board's paired SP5 flash
/// through the ROM window, with Turin's EFS.
fn media(half: &crate::sp5::Half) -> crate::media::Booted {
    let profile = fstart_amdfw_format::Profile::TURIN;
    // SAFETY: the boot flash below 4 GiB, read only.
    unsafe {
        crate::media::Booted::through(
            half.layout.flash,
            half.offset,
            profile,
            fstart_amdfw_format::efs::BiosDirectorySlot::Family19h,
        )
    }
}

impl<V: Variant> crate::flow::Soc for Brh<V> {
    const TSEG_SIZE: u32 = TSEG_SIZE;
    type Flow = ();

    fn map(
        hw: &mut Hw,
        _: &mut Config,
        board: &crate::board::Facts,
        msr: &NativeMsr,
        timer: Tsc,
    ) -> Result<Mapped<Self>, &'static str> {
        use crate::memory::{self, Reservation, TopOfMemory};
        // Turin's reset image and APOB come from a paired SP5 flash when the
        // board has one, otherwise from the standalone lower-16 MiB layout.
        let half = board.sp5_half(SocId::Turin).unwrap_or(super::SINGLE_HALF);
        let (layout, apob_region) = (half.layout, half.apob);
        let (tom, tom2) = ccx::msr::memory_limits(msr).map_err(|_| "Brh TOP_MEM")?;
        // SAFETY: the PSP wrote the APOB here before releasing the BSP and
        // the memory map keeps it reserved.
        let apob = unsafe {
            Apob::from_address_bounded(
                apob_region.base,
                apob_region.size as usize,
                psp::Variant::Gn,
            )
        }
        .map_err(|_| "Brh APOB")?;
        let map = apob_brh::system_memory_map(&apob).map_err(|_| "Brh APOB memory map")?;
        let regions = apob_brh::memory_regions(&map).map_err(|_| "Brh DRAM intervals")?;
        // Reject a relocated ECAM aperture that overlaps any APOB DRAM span
        // before caching RAM or publishing conflicting E820/MMCONFIG maps.
        let ecam_size = (u64::from(ECAM_BUSES) * u64::from(hw.ecam_segments)) << 20;
        let ecam = Region::new(hw.ecam_base, ecam_size);
        if regions.iter().any(|r| {
            r.kind == fstart_driver_amd::apob::sysmap::RegionKind::Ram
                && Region::new(r.base, r.size).overlaps(&ecam)
        }) {
            return Err("Brh ECAM overlaps RAM");
        }
        let tseg = memory::place_tseg(
            &regions,
            tom,
            u64::from(TSEG_SIZE),
            &[layout.early, apob_region],
        )
        .ok_or("Brh TSEG placement")?;
        let reservations = [
            Region::new(0, 0x1000),
            Region::new(x86::mp::AP_BOOTSTRAP_ADDRESS, 0x1000),
            Region::new(0x9_f000, 0x6_1000),
            apob_region,
            layout.early,
            tseg,
        ]
        .map(Reservation::reserved);
        let e820 = memory::build(V::NAME, &regions, TopOfMemory { tom, tom2 }, &reservations)
            .map_err(|_| "Brh e820")?;
        crate::sp3::flow::cache_ram(&regions);
        // The PSP reads the flash until its OS is up, and choosing a slot may
        // write it: without the wait the S4056's PSP went into recovery.
        wait_for_tos(&timer)?;
        let source = crate::slots::Source {
            soc: V::NAME,
            layout: &layout,
            reset_image: (board.discrete_tpm)
                .then(|| media(&half).reset_image())
                .flatten(),
            server: true,
            // Both halves of the flash have the same slot RAM.
            codec: const { fstart_stage::boot::codec(crate::sp5::SLOT_RAM.compression) },
        };
        let ffs = crate::slots::mount(&source, board, &e820, timer)?;
        if apob::mem::apcb_boot_info(&apob)
            .and_then(|i| i.recovery())
            .unwrap_or(false)
        {
            fstart_log::warn!("apob: APCB recovery boot");
        }
        Ok(Mapped {
            top_mem: tom,
            top_mem2: tom2,
            apob: Some(apob),
            tseg: tseg.base,
            e820,
            ffs: ffs.base..ffs.end(),
            nvram: None,
            options: fstart_options::Report::new(),
            flow: (),
        })
    }

    fn install_smm(
        ctx: &Ctx<'_, Self>,
        state: &mut State,
        mp: &MpHandle,
        (): &(),
    ) -> Result<(), &'static str> {
        step::<V>(0x58, "SMM");
        let ports = rs::acpi::soc(state.pm_base, true).ports;
        let einj_ok = rs::install_psp_smm(
            V::NAME,
            "turin",
            mp,
            &ctx.hw.fch,
            ports,
            state.psp_bar,
            psp::mailbox::C2P_MMIO_OFFSET_BRH as u32,
            0,
            ctx.memory.tseg,
            TSEG_SIZE,
            ctx.board.bmc_sx_notify,
            ctx.config.einj,
        )?;
        if einj_ok {
            let apob = ctx.memory.apob.ok_or("Brh APOB")?;
            state.einj = apob_brh::system_memory_map(apob)
                .map_err(|_| "Brh APOB map")
                .and_then(|map| {
                    rs::psp_einj(
                        &map,
                        state.psp_bar.into(),
                        psp::einj::MAILBOX_OFFSET_BRH,
                        &ctx.clock,
                    )
                })
                .inspect(|e| fstart_log::info!("turin: PSP EINJ buffer {:#x}", e.buffer))
                .inspect_err(|what| fstart_log::error!("turin: no EINJ: {}", what))
                .ok();
        }
        Ok(())
    }

    fn map_payload_ram(
        e820: &fstart_core::services::memory_detect::E820State,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), fstart_core::services::ServiceError> {
        crate::noncar::boot::map_ram(e820, pci)
    }

    fn tables(
        ctx: &Ctx<'_, Self>,
        silicon: &mut Up<Self>,
        pci: &PciEcam,
        (): &(),
        identity: &acpi::SmbiosIdentity<'_>,
        board: acpi::Board,
    ) -> Tables {
        super::tables::build(ctx, silicon, pci, identity, board)
    }
}
