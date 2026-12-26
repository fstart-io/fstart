// SPDX-License-Identifier: MIT OR Apache-2.0
//! The cores of a SoC with an I/O die, whatever its socket: the CCDs the
//! APOB lists, the CCX sequence of the BSP and what every thread runs, and
//! the SMU's release of each thread.
use crate::silicon::cpu::{release_all, this_thread};
use crate::silicon::hw::{Pci, Smu, msr};
use crate::silicon::{Ctx, Step, microcode_candidates};
use fstart_arch::x86::mp::MpHandle;
use fstart_driver_amd::apob::ccx::CoreMap;
use fstart_driver_amd::ccx::init::{Ccx, ThreadSettings, Threads};
use fstart_driver_amd::ccx::release::{self, Launch};
use fstart_driver_amd::ccx::topology::{ApicLayout, Location};
use fstart_driver_amd::ccx::x2apic::{self, ApicMode};
use fstart_driver_amd::ccx::{brand, mca, microcode, pm as power, security};
use fstart_driver_amd::cpu::{self, Silicon};
use fstart_driver_amd::df::{regs, v3::SocketMemory};
use fstart_driver_amd::smn::Smn;
use fstart_driver_amd::smu::Error as SmuError;
use tock_registers::interfaces::Readable;

/// The most sockets a SoC has.
pub const MAX_SOCKETS: usize = 2;

/// The package's cores.
pub struct Cores {
    /// APOB 3/3 core map per socket.
    pub maps: heapless::Vec<CoreMap, MAX_SOCKETS>,
    /// How the threads are released, once their driver is made.
    release: Option<Release>,
}

struct Release {
    order: heapless::Vec<Launch, { release::MAX_THREADS }>,
    smns: heapless::Vec<Smn<Pci>, MAX_SOCKETS>,
    cac: power::CacWeights,
    settings: ThreadSettings,
}

/// Every socket's first root bus ([`socket_bus`]), indexed by socket.
pub(crate) fn socket_buses<S>(ctx: &Ctx<S>) -> Result<[u8; 2], &'static str> {
    let mut buses = [0; 2];
    for socket in 0..ctx.topology.sockets.min(2) {
        buses[usize::from(socket)] = socket_bus(ctx, socket)?;
    }
    Ok(buses)
}

/// Socket `socket`'s first root bus: its IOD's SMN and SMU.
pub(crate) fn socket_bus<S>(ctx: &Ctx<S>, socket: u8) -> Result<u8, &'static str> {
    ctx.topology
        .root_bridges
        .iter()
        .filter(|rb| rb.socket == socket)
        .map(|rb| rb.bus_base)
        .min()
        .step("socket root bus")
}

/// The APIC IDs of a socket's threads from its core map (logical CCD /
/// complex / core positions, CCX §3.7), for the PPTable CPPC map.
pub(crate) fn apic_ids(
    generation: cpu::Silicon,
    socket: u8,
    map: &CoreMap,
) -> impl Iterator<Item = u16> + '_ {
    let smt = map.cores().next().is_some_and(|(_, _, c)| c.threads[1]);
    let layout = ApicLayout::new(generation, smt);
    map.ccds.iter().enumerate().flat_map(move |(d, ccd)| {
        ccd.ccxs.iter().enumerate().flat_map(move |(x, ccx)| {
            ccx.cores.iter().enumerate().flat_map(move |(c, core)| {
                (0..2u8)
                    .filter(move |&t| core.threads[usize::from(t)])
                    .map(move |t| {
                        layout.encode(Location {
                            socket,
                            die: d as u8,
                            ccx: x as u8,
                            core: c as u8,
                            thread: t,
                        }) as u16
                    })
            })
        })
    })
}

/// The UMC channels with DIMMs, from the APOB SPD copy (the AGESA memory
/// info PPI the scrubber setup reads, SOC_DF §3.6).
pub(crate) fn socket_memory<S>(ctx: &Ctx<S>, socket: u8, channels: u8) -> SocketMemory {
    let present = fstart_driver_amd::apob::mem::spd(&ctx.apob, socket, 0)
        .map(|t| {
            t.dimms()
                .filter(|(_, _, r)| r.present())
                .fold(0u16, |m, (c, _, _)| m | 1 << c)
        })
        .unwrap_or(0);
    SocketMemory { channels, present }
}

impl Cores {
    pub fn new(maps: heapless::Vec<CoreMap, MAX_SOCKETS>) -> Self {
        Self {
            maps,
            release: None,
        }
    }

    /// The threads MP brings up, the BSP included.
    pub fn threads(&self) -> u16 {
        self.maps.iter().map(CoreMap::threads).sum::<usize>() as u16
    }

    /// CCX on the BSP and the driver every thread runs, with the patches
    /// of `microcode`; the order the threads are released in.
    /// `psp_addr` are the PSP BARs by socket.
    pub fn driver<V: super::Variant, S>(
        &mut self,
        ctx: &Ctx<S>,
        smus: &[Smu],
        psp_addr: [Option<u64>; 2],
        microcode: Option<&'static [u8]>,
    ) -> Result<Threads, &'static str> {
        let generation = V::SILICON;
        let policy = ctx.policy.ccx;
        let threads = usize::from(self.threads());
        let decision = x2apic::decide(generation, policy.apic, threads);
        if decision.downcore_to_7 {
            fstart_log::error!("{}: {} threads require downcoring", V::NAME, threads as u32);
            return Err("APIC mode");
        }
        if decision.mode == ApicMode::X2Apic && !fstart_arch::x86::lapic::Lapic::enable_x2apic() {
            return Err("x2APIC");
        }
        let ccx = Ccx::new(ctx.identity, decision.mode, policy.table).step("CCX")?;
        let cpu = msr();
        let bsp = this_thread(generation);
        ccx.run_tables(&cpu, &bsp);
        brand::write(&cpu, &brand::read(&smus[0], brand::message(generation)));
        let candidates = microcode_candidates(microcode);
        let patch = microcode::select(ctx.identity.signature, candidates.iter().copied());
        match &patch {
            Some(p) => {
                // SAFETY: ring 0 with caching enabled; the FFS copy of the
                // patch is identity mapped and stays reserved.
                unsafe { ccx.load_microcode(&cpu, &bsp, p) }.step("microcode")?;
                fstart_log::info!("{}: microcode patch {:#x}", V::NAME, p.revision());
            }
            None => fstart_log::warn!("{}: no microcode patch for this CPU", V::NAME),
        }
        ccx.early(&cpu, &bsp);
        // SAFETY: DfGlobalCtrl of node 0, read only.
        let df_global = unsafe { ctx.df.node(0, regs::GLOBAL_CTRL) }.get();
        let wdt = policy
            .wdt
            .and_then(|w| power::wdt_setting(generation, w, df_global));
        let cac = match power::read_cac_weights(generation, &smus[0]) {
            // Vermeer locks the monitor without weights then (AmdCcxZen3Dxe
            // 0x24a4). Matisse doesn't look (AmdCcxVhDxe 0x84e) and writes its
            // table, zeros from the start, on every core (0x1cc4).
            Err(SmuError::Rejected(status))
                if matches!(generation, Silicon::Mts | Silicon::Vmr) =>
            {
                fstart_log::warn!("{}: no CAC weights ({:#x})", V::NAME, status);
                let zeros = match generation {
                    Silicon::Mts => power::cac_weight_count(generation),
                    _ => 0,
                };
                core::iter::repeat_n(0, zeros).collect()
            }
            weights => weights.step("CAC weights")?,
        };
        let order = V::release_order(&self.maps).step("thread release order")?;

        if generation == Silicon::Mts {
            // The BSP's own; Matisse's APs take it as they start.
            power::init_wdt(&cpu, wdt, policy.wdt_severity);
        }
        let settings = ThreadSettings { ccx, policy, wdt };
        let driver = Threads {
            settings,
            microcode: patch,
            cac: cac.clone(),
            psp_addr,
        };
        let buses = socket_buses(ctx)?;
        let smns: heapless::Vec<Smn<Pci>, 2> = (0..ctx.topology.sockets)
            // SAFETY: the BSP owns this bus's SMN index/data pair during init.
            .map(|s| unsafe { Smn::on_bus(ctx.pci, buses[usize::from(s)]) })
            .collect();
        // SMEE on the BSP before the APs copy its SYSCFG (the donor's order):
        // set afterwards, the APs disagree and the OS clears SME/SEV per CPU.
        security::set_smee(&cpu, policy.smee);
        self.release = Some(Release {
            order,
            smns,
            cac,
            settings,
        });
        Ok(driver)
    }

    /// The SMUs release `aps` APs into the reset vector.
    pub fn release<V: super::Variant>(&self, smus: &[Smu], aps: u16) -> Result<(), u32> {
        let release = self.release.as_ref().ok_or(0u32)?;
        if usize::from(aps) != release.order.len() {
            return Err(0);
        }
        let launch = |l: &Launch| {
            let s = usize::from(l.socket);
            release::launch(&release.smns[s], &smus[s], l, V::SILICON)
        };
        if V::SERIAL_RELEASE {
            crate::mp::release_serial(&release.order, aps, |l| launch(&l).is_ok())
        } else {
            release_all(&release.order, launch)
        }
    }

    /// The [`ThreadSettings`] on the APs, then the BSP, for a SoC whose
    /// threads start without them.
    pub fn apply_settings(&self, mp: &MpHandle) {
        if let Some(Release { settings, .. }) = &self.release {
            mp.scope(|scope| scope.broadcast(&|| settings.apply(&msr())));
            settings.apply(&msr());
        }
    }

    /// The BSP's last CCX steps, once every thread ran its own.
    pub fn finish_bsp<V: super::Variant>(&self) {
        let cpu = msr();
        mca::init(&cpu, &this_thread(V::SILICON));
        if let Some(release) = &self.release {
            power::write_cac_weights(&cpu, &release.cac);
        }
    }
}
