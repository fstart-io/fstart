//! Naples silicon steps: DF2, one NBIO and SMU V9 per ZP die, per-die
//! DXIO, Taishan FCHs on every die and the per-die SMU thread release
//! (INTEGRATION_NOTES §3–§9, the Naples paragraphs).
extern crate alloc;
use crate::memory::dma_alloc;
use crate::silicon::cpu::{release_all, this_thread};
use crate::silicon::hw::SMU_TIMEOUT_US;
use crate::silicon::hw::{Pci, Tsc, msr, secondary_fch};
use crate::silicon::{Step, microcode_candidates, trained};
use crate::sp3::silicon::steps::{Ctx, NumaPlan, set_fch_ioapic_id};
use fstart_arch::x86::cpu::msr::MsrAccess;
use fstart_arch::x86::mp::MpHandle;
use fstart_driver_amd::ccx::init::Ccx;
use fstart_driver_amd::ccx::init::Threads;
use fstart_driver_amd::ccx::microcode;
use fstart_driver_amd::ccx::release::{self, Launch, SmuPwr};
use fstart_driver_amd::ccx::x2apic::{self, ApicMode};
use fstart_driver_amd::ccx::{brand, mca, pm as power, security};
use fstart_driver_amd::df::regs;
use fstart_driver_amd::df::topology::MAX_ROOT_BRIDGES;
use fstart_driver_amd::df::v2::Df2;
use fstart_driver_amd::dxio;
use fstart_driver_amd::dxio::lanes::Engine;
use fstart_driver_amd::dxio::ports::{FchPerst, PortSetup};
use fstart_driver_amd::dxio::wire::MAX_ENGINES;
use fstart_driver_amd::dxio::{DMA_SIZE, DmaBuffer, Dxio, Unit};
use fstart_driver_amd::fch;
use fstart_driver_amd::fch::FchHw;
use fstart_driver_amd::fch::multi::{self, NaplesDie};
use fstart_driver_amd::fch::taishan::{self, usb::DieUsb};
use fstart_driver_amd::nbio::fuse::Fuses;
use fstart_driver_amd::nbio::ioapic::nbio_ioapic_id;
use fstart_driver_amd::nbio::iohc::DramTops;
use fstart_driver_amd::nbio::iohc::PSP_BAR_SIZE as BAR_SIZE;
use fstart_driver_amd::nbio::{Nbio, iommu};
use fstart_driver_amd::smn::Smn;
use fstart_driver_amd::smu::Smu as SmuMailbox;
use fstart_driver_amd::smu::v9;
use fstart_driver_amd::window::{SmnWindow, Window};
use tock_registers::interfaces::Readable;
use tock_registers::interfaces::Writeable;
use zerocopy::IntoBytes;
pub type DfVersion = Df2;
/// SMU V9 mailbox of one die.
pub type Smu = SmuMailbox<Pci, Tsc>;
/// Per-die handles, physical order (= `Topology::root_bridges`: one root
/// bridge per die).
pub struct Silicon {
    pub nbios: heapless::Vec<Nbio<Pci>, MAX_ROOT_BRIDGES>,
    pub smus: heapless::Vec<Smu, MAX_ROOT_BRIDGES>,
    /// The threads MP brings up and the order the SMU releases them in,
    /// once the CPU driver is made.
    threads: u16,
    order: heapless::Vec<Launch, { release::MAX_THREADS }>,
    cac: power::CacWeights,
}
const IOAPIC_BAR: u64 = 0x1000;

impl Silicon {
    /// DF PEI init and, as this flow has no PEI/DXE split, the DXE-entry PIE
    /// power management right after (SOC_DF §3, DF_ZP §3.9).
    pub fn df_init(ctx: &mut Ctx) -> Result<(), &'static str> {
        use fstart_driver_amd::{cpu::Package, df::zp};
        let policy = zp::FabricPolicy::default();
        let rev = ctx.identity.revision;
        let dies = ctx.topology.nodes.len() as u8;
        let sockets = ctx.topology.sockets;
        let apob_flag = zp::pie_power_flag(&ctx.apob);
        // SAFETY: the BSP owns every node's DF during the silicon init.
        let nodes = unsafe { ctx.df.each(&ctx.topology.nodes) };
        for (df, n) in nodes.iter().zip(&ctx.topology.nodes) {
            zp::early_init(df, dies, rev, &policy);
            let present = zp::populated_channels(&ctx.apob, n.socket, n.die);
            zp::scrub_init(df, (n.socket, n.die), present, &policy);
        }
        for df in &nodes {
            zp::late_init(df, (dies, sockets), (rev, Package::Sp3), apob_flag, &policy);
        }
        Ok(())
    }

    /// NBIO base init per die, TOM, PSP BAR on every die (PSP_APOB §3.2:
    /// AGESA only die 0; a superset).
    pub fn nbio_early(ctx: &mut Ctx) -> Result<Silicon, &'static str> {
        let policy = ctx.policy.nbio;
        let rev = ctx.identity.revision;
        let nbios: heapless::Vec<Nbio<Pci>, MAX_ROOT_BRIDGES> = ctx
            .topology
            .root_bridges
            .iter()
            // SAFETY: discovered root bridges with routed buses.
            .map(|rb| unsafe { Nbio::new(ctx.pci, ctx.generation, rb, Fuses::NONE) })
            .collect();
        let tops = DramTops {
            tom: ctx.tops.tom,
            tom2: ctx.tops.tom2,
        };
        for (i, n) in nbios.iter().enumerate() {
            fstart_driver_amd::nbio::zp::base_init(
                &n.smn(),
                n.fch && n.socket == 0,
                n.bus(),
                rev,
                &policy.zp(),
            );
            n.set_tom(tops);
            n.set_psp_bar(ctx.non_pci[i].alloc(BAR_SIZE).step("PSP BAR space")?);
        }
        ctx.psp_bar = nbios[0].psp_bar().step("PSP BAR")?;
        msr()
            .reg(fstart_driver_amd::ccx::msr::PSP_ADDRESS)
            .set(ctx.psp_bar);
        Ok(Silicon {
            nbios,
            smus: heapless::Vec::new(),
            threads: 0,
            order: heapless::Vec::new(),
            cac: power::CacWeights::new(),
        })
    }

    /// SMU V9 DXE entry per die: policy table, AGM log, perfmon pages.
    pub fn smu_init(ctx: &mut Ctx, si: &mut Silicon) -> Result<(), &'static str> {
        for n in &si.nbios {
            let smu = Smu::new(n.smn(), v9::MAILBOX, ctx.timer, v9::ID_LIMIT)
                .with_timeout_us(SMU_TIMEOUT_US);
            let table = v9::PolicyTable::new(&v9::Policy::default());
            let dma = dma_alloc(0x1000, 0x1000)?;
            dma[..table.as_bytes().len()].copy_from_slice(table.as_bytes());
            let agm = dma_alloc(0x1000, 0x1000)?;
            let perfmon = dma_alloc(0x1000, 0x1000)?;
            let buffers = v9::DxeBuffers {
                policy_table: dma.as_ptr() as u64,
                agm_log: agm.as_ptr() as u64,
                perfmon: perfmon.as_ptr() as u64,
            };
            v9::dxe_init(&smu, n.bus(), &buffers).step("SMU DXE init")?;
            let _ = si.smus.push(smu);
        }
        Ok(())
    }

    /// USB of die 0 and the secondary FCHs of dies 1..7 (FCH_SP3 §4.1).
    pub fn fch_secondaries(ctx: &mut Ctx, si: &Silicon) -> Result<(), &'static str> {
        let delay = &mut fstart_core::services::TimerDelay(&ctx.timer);
        let package = fstart_driver_amd::cpu::Package::Sp3;
        taishan::usb::reset(&ctx.fch.smn(), 0, DieUsb::default_for(0), package, delay);
        for (node, n) in si.nbios.iter().enumerate().skip(1) {
            let hw = secondary_fch(n.bus(), ctx.timer);
            multi::naples_die(&hw, &NaplesDie::default_for(node as u8), ctx.socket.resume);
        }
        Ok(())
    }

    /// DXIO per die, each run to completion (PCD 0x1E = 0, PCIE_DXIO §3.3).
    pub async fn dxio(
        ctx: &mut Ctx,
        si: &Silicon,
        engines: &heapless::Vec<Engine<'static>, MAX_ENGINES>,
    ) -> Result<(), &'static str> {
        let generation = ctx.generation;
        let policy = ctx.policy.dxio;
        let mut units: heapless::Vec<Unit<'_, Smu>, MAX_ROOT_BRIDGES> = heapless::Vec::new();
        for (rb, smu) in ctx.topology.root_bridges.iter().zip(&si.smus) {
            let buffer = dma_alloc(DMA_SIZE, 0x1000)?;
            // SAFETY: a firmware-owned, identity-mapped buffer for this unit.
            let dma =
                unsafe { DmaBuffer::new(buffer.as_mut_ptr(), DMA_SIZE, buffer.as_ptr() as u64) }
                    .step("DXIO DMA buffer")?;
            let dxio = Dxio::new(smu, v9::msg::DXIO);
            let unit = (rb.socket, rb.index);
            let ancillary = Default::default();
            if let Some(unit) = Unit::new(generation, unit, dxio, dma, engines, &policy, &ancillary)
                .step("DXIO engines")?
            {
                let _ = units.push(unit);
            }
        }
        // SAFETY: the BSP owns these buses' SMN index/data pairs during init.
        let window = |smn| unsafe { SmnWindow::new(smn, fch::acpimmio::SMN_BASE) };
        let windows: heapless::Vec<_, 8> = ctx
            .topology
            .root_bridges
            .iter()
            .map(|rb| {
                (
                    (rb.socket, rb.index),
                    window(unsafe { Smn::on_bus(ctx.pci, rb.bus_base) }),
                )
            })
            .collect();
        let fchs = windows
            .iter()
            .map(|(k, w)| (*k, w as &dyn Window))
            .collect();
        // The donor also drives PERST on bus 0x40 (die 1 of the equal split).
        let also = si.nbios.get(1).map(|n| window(n.smn()));
        // SAFETY: live FCHs; DXIO owns their PERST GPIOs.
        let perst =
            unsafe { FchPerst::new(generation, fchs, also.as_ref().map(|w| w as &dyn Window)) };
        let mut setup = PortSetup::new(generation, &si.nbios, engines, perst);
        trained(dxio::train(generation, &mut units, &mut setup, &ctx.timer, &policy).await)?;
        setup.finish();
        setup.clear_early_buses();
        ctx.ports =
            dxio::ports::attached(&ctx.topology, ctx.pci_root.segment, engines, setup.ports());
        Ok(())
    }

    /// SATA env (die 0) and the xGbE ports off (FCH_SP3 §3.2 af49).
    pub fn fch_env(ctx: &Ctx, si: &Silicon) -> Result<(), &'static str> {
        taishan::multi::xgbe_disable(&ctx.fch.smn(), 0xf);
        for (node, n) in si.nbios.iter().enumerate().skip(1) {
            let hw = secondary_fch(n.bus(), ctx.timer);
            multi::naples_die_env(&hw, NaplesDie::default_for(node as u8).sata);
        }
        Ok(())
    }

    /// CCX on the BSP, SMU release per die, CCX on every thread, CCX-done per
    /// die (CCX_SP3 §2, NBIO_SMU §3.8 V9).
    /// CCX on the BSP and the driver every thread runs, with the patches
    /// of `microcode`; the order the threads are released in.
    pub fn cpu_driver(
        ctx: &mut Ctx,
        si: &mut Silicon,
        microcode: Option<&'static [u8]>,
    ) -> Result<Threads, &'static str> {
        let generation = ctx.generation;
        let policy = ctx.policy.ccx;
        let mut dies = [[None; 4]; 2];
        for (rb, n) in ctx.topology.root_bridges.iter().zip(&si.nbios) {
            // SMU::PWR::THREAD_CONFIGURATION of the die.
            let cfg = n.smn().read32(SmuPwr::NAPLES.thread_cfg);
            dies[usize::from(rb.socket & 1)][usize::from(rb.index & 3)] = Some(cfg);
        }
        let order = release::naples_order(&dies[..usize::from(ctx.topology.sockets)])
            .step("thread release order")?;
        let threads = order.len() + 1;
        let decision = x2apic::decide(generation, policy.apic, threads);
        if decision.mode == ApicMode::X2Apic && !fstart_arch::x86::lapic::Lapic::enable_x2apic() {
            return Err("x2APIC");
        }
        let ccx = Ccx::new(ctx.identity, decision.mode, policy.table).step("CCX")?;
        let cpu = msr();
        let bsp = this_thread(generation);
        ccx.run_tables(&cpu, &bsp);
        brand::write(&cpu, &brand::read(&si.smus[0], brand::message(generation)));
        let candidates = microcode_candidates(microcode);
        let patch = microcode::select(ctx.identity.signature, candidates.iter().copied());
        if let Some(p) = &patch {
            // SAFETY: ring 0 with caching enabled; the FFS copy of the patch is
            // identity mapped and stays reserved.
            unsafe { ccx.load_microcode(&cpu, &bsp, p) }.step("microcode")?;
        }
        ccx.early(&cpu, &bsp);
        // SAFETY: DfGlobalCtrl of node 0, read only.
        let df_global = unsafe { ctx.df.node(0, regs::GLOBAL_CTRL) }.get();
        let wdt = policy
            .wdt
            .and_then(|w| power::wdt_setting(generation, w, df_global));
        let cac = power::read_cac_weights(generation, &si.smus[0]).step("CAC weights")?;
        let driver = Threads {
            ccx,
            policy,
            microcode: patch,
            wdt,
            wdt_severity: policy.wdt_severity,
            cac: cac.clone(),
            psp_addr: [
                Some(ctx.psp_bar),
                si.nbios
                    .iter()
                    .find(|n| n.socket == 1)
                    .and_then(|n| n.psp_bar()),
            ],
        };
        si.threads = threads as u16;
        si.order = order;
        si.cac = cac;
        Ok(driver)
    }

    pub fn threads(si: &Silicon) -> u16 {
        si.threads
    }

    pub fn release_aps(ctx: &Ctx, si: &Silicon, aps: u16) -> Result<(), u32> {
        let generation = ctx.generation;
        if usize::from(aps) != si.order.len() {
            return Err(0);
        }
        let node = |l: &Launch| {
            ctx.topology
                .root_bridges
                .iter()
                .position(|rb| rb.socket == l.socket && rb.index == l.die)
        };
        release_all(&si.order, |l| {
            let n = node(l).ok_or(release::ReleaseError::BadTopology {
                socket: l.socket,
                die: l.die,
            })?;
            release::launch(&si.nbios[n].smn(), &si.smus[n], l, generation)
        })
    }

    /// Every thread ran its CCX steps: the BSP's last ones, then the SMU's
    /// CCX-done.
    pub fn cpus_up(
        ctx: &mut Ctx,
        si: &mut Silicon,
        _: &MpHandle,
        apic_ids: &[u32],
    ) -> Result<(), &'static str> {
        let generation = ctx.generation;
        let policy = ctx.policy.ccx;
        let cpu = msr();
        let bsp = this_thread(generation);
        let cac = si.cac.clone();
        security::set_smee(&cpu, policy.smee);
        mca::init(&cpu, &bsp);
        power::write_cac_weights(&cpu, &cac);
        ctx.apic_ids = apic_ids.to_vec();
        // TODO(naples): the QOS bit (PCD 0x17) and the per-revision removals
        // are not decoded (NBIO_SMU open item); the SP3 base mask is sent.
        let features = v9::feature_mask(false, 0);
        for (i, smu) in si.smus.iter().enumerate() {
            v9::ccx_done(smu, features).step("SMU CCX done")?;
            v9::after_ap_launch(smu, i == 0).step("SMU after AP launch")?;
        }
        Ok(())
    }

    pub fn pci_pre(ctx: &mut Ctx, si: &mut Silicon) -> Result<(), &'static str> {
        let generation = ctx.generation;
        set_fch_ioapic_id(generation);
        for (i, n) in si.nbios.iter().enumerate() {
            n.set_ioapic_bar(ctx.non_pci[i].alloc(IOAPIC_BAR).step("IOAPIC BAR space")?);
            n.set_ioapic_id(nbio_ioapic_id(generation, i as u8));
            iommu::Capability::in_smn(n).place(
                ctx.non_pci[i]
                    .alloc(iommu::MMIO_SIZE)
                    .and_then(iommu::Base::new)
                    .step("IOMMU BAR space")?,
            );
        }
        Ok(())
    }

    pub fn pci_post(_ctx: &Ctx, si: &Silicon) -> Result<(), &'static str> {
        for n in &si.nbios {
            n.nbif_hw_init_lock();
            iommu::Capability::in_smn(n).enable();
        }
        Ok(())
    }

    /// Taishan has no late task beyond the shared `common::late` one.
    pub fn fch_late(_ctx: &Ctx, _si: &Silicon) -> Result<(), &'static str> {
        Ok(())
    }

    /// Every die's root bus: each die has its USB controllers.
    pub fn usb_buses(ctx: &Ctx, si: &Silicon) -> Result<[u8; 8], &'static str> {
        let mut buses = [0; 8];
        si.nbios
            .iter()
            .zip(buses.iter_mut())
            .for_each(|(n, b)| *b = n.bus());
        let _ = ctx;
        Ok(buses)
    }

    pub fn usb_bus_count(ctx: &Ctx) -> u8 {
        ctx.topology.root_bridges.len() as u8
    }

    /// Naples NUMA: one proximity domain per die when multi-die / 2P.
    pub fn numa(ctx: &Ctx, _si: &Silicon) -> Option<NumaPlan> {
        use fstart_driver_amd::ccx::topology::ApicLayout;
        use fstart_driver_amd::df::v2::Df2;
        use fstart_driver_amd::df::{Target, dram};

        let dies = ctx.topology.nodes.len();
        if dies <= 1 {
            return None;
        }
        // DF2 DRAM destination fabric ID encodes socket in bit 7 and die in bits [6:5].
        // Read per-die IOMS (instance 5) and fail closed on any interleaved rule or
        // unmapped destination rather than attributing memory to the wrong domain.
        let mut memory: alloc::vec::Vec<(u64, u64, u32)> = alloc::vec::Vec::new();
        for node in 0..dies as u8 {
            let map = dram::read::<Df2, _>(
                &ctx.df,
                node,
                Target::Instance(fstart_driver_amd::df::v2::IOMS_INSTANCE),
            );
            if map
                .rules
                .iter()
                .any(|r| r.socket_interleave || r.die_interleave != 0)
            {
                return None;
            }
            for (base, end, dst) in map.ranges() {
                let socket = ((dst >> 7) & 1) as u8;
                let die = ((dst >> 5) & 3) as u8;
                let domain = ctx
                    .topology
                    .nodes
                    .iter()
                    .position(|n| n.socket == socket && n.die == die)?;
                memory.push((base, end, domain as u32));
            }
        }
        memory.sort_unstable();
        memory.dedup();
        if memory.is_empty() {
            return None;
        }
        let smt = this_thread(ctx.generation).smt();
        let layout = ApicLayout::new(ctx.generation, smt);
        let cpus: alloc::vec::Vec<u32> = ctx
            .apic_ids
            .iter()
            .map(|&id| {
                let at = layout.decode(id);
                ctx.topology
                    .nodes
                    .iter()
                    .position(|n| n.socket == at.socket && n.die == at.die)
                    .map(|idx| idx as u32)
            })
            .collect::<Option<_>>()?;
        let root_bridges = ctx
            .topology
            .root_bridges
            .iter()
            .map(|rb| u32::from(ctx.topology.node_of(rb)))
            .collect();
        Some(NumaPlan {
            domains: ctx.topology.nodes.iter().map(|n| n.socket).collect(),
            memory,
            cpus,
            root_bridges,
        })
    }

    pub fn nbios(&self) -> &[Nbio<Pci>] {
        &self.nbios
    }
}
