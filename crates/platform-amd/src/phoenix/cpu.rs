// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix CPU steps of [`crate::soc::Init`]: the SMU's power
//! management init after the PCIe training ([`init_smu`], part of
//! `init_chipset`), the CPU driver every thread runs ([`cpu_driver`]: its
//! microcode, then [`fstart_driver_amd::ccx::phx::thread_init`]), the AP
//! release ([`release_aps`]) and the PMFW features once every thread is up
//! ([`cpus_up`]). The order is openSIL's (3mdeb `68ea1160` on the
//! Framework 16 lab unit): `SmuInitAfterPcieTrainingDonePhx`, then
//! `InitializeCcxAndLaunchAps`, which ends in `SmuInitAfterCcxDonePhx`.
//!
//! The microcode is the raw patch, loaded through MSR C001_0020 on every
//! thread ([`fstart_driver_amd::ccx::mp::Fam17hCpu`]), from the FFS's
//! microcode file: the patch inside the signed BIOS directory 0x66 entry.
//! The vendor BIOS first has the PSP check the entry's signature (C2P
//! 0x38) and resets if it fails; the core checks the patch's own
//! signature on the load either way, and openSIL and Linux load raw
//! patches. fstart doesn't ask the PSP.
extern crate alloc;

use super::{ECAM, ECAM_BUSES, Phoenix};
use crate::soc::{Ctx, Soc as _};
use alloc::boxed::Box;
use fstart_arch::x86::cpu::msr::{MsrAccess, NativeMsr, PATCH_LEVEL};
use fstart_driver_amd::{
    apob,
    ccx::{
        brand,
        mp::Fam17hCpu,
        phx::{self, Launch, Package, Threads},
    },
    smu::{Smu, v13_0_4},
};
use fstart_log::Hex;
use tock_registers::interfaces::Readable;

/// The CPU driver of every Phoenix thread.
pub type Cpu = Fam17hCpu<Phoenix, Threads>;

/// One complex of eight cores with SMT: 15 APs at most.
const MAX_APS: usize = 15;

/// What the CPU steps carry from `init_chipset` to `cpus_up`.
pub struct Cpus {
    features: v13_0_4::Features,
    launch: heapless::Vec<Launch, MAX_APS>,
}

fn smu(ctx: &Ctx<'_, Phoenix>) -> impl fstart_driver_amd::smu::SmuMessages {
    Smu::new(
        ctx.hw.dies[0].smn(),
        Phoenix::SMU,
        ctx.clock,
        v13_0_4::MESSAGE_COUNT,
    )
}

/// After the PCIe training: the BIOS interface table of `table_version`
/// (the image's PMFW's: 18 on the Framework 16 4.05 image, 15 on the
/// K11's) to the PMFW, and the features [`cpus_up`] enables.
pub fn init_smu(ctx: &Ctx<'_, Phoenix>, table_version: u32) -> Result<Cpus, &'static str> {
    let smu = smu(ctx);
    let package = Package::current().ok_or("CPU package")?;
    let plan = v13_0_4::plan(
        &smu,
        &ctx.hw.dies[0].smn(),
        ctx.identity.silicon,
        package,
        table_version,
    )
    .map_err(|_| "SMU TDP/TjMax")?
    .map_err(|_| "SMU features of this part")?;
    // The PMFW copies the table out before TransferTableDram2Smu answers.
    let table = Box::new(plan.table);
    let address = u32::try_from(&raw const *table as usize).map_err(|_| "SMU table")?;
    v13_0_4::upload(&smu, address).map_err(|_| "SMU table upload")?;
    fstart_log::info!(
        "phoenix: SMU table v{} at {}, TDP/TjMax {}",
        table_version,
        Hex(address.into()),
        Hex(plan.tdp_tjmax.into())
    );
    Ok(Cpus {
        features: plan.features,
        launch: heapless::Vec::new(),
    })
}

/// On the BSP before the AP release: the threads from the APOB's core map,
/// the name string and CAC weights from the SMU, the driver with the
/// patch for this CPU from `microcode`.
pub fn cpu_driver(
    ctx: &Ctx<'_, Phoenix>,
    cpus: &mut Cpus,
    microcode: Option<&'static [u8]>,
) -> Result<Cpu, &'static str> {
    let apob = ctx.memory.apob.ok_or("APOB")?;
    let map = apob::phx::core_map(apob).map_err(|_| "APOB core map")?;
    cpus.launch = phx::launch_order(&map).map_err(|_| "AP launch order")?;
    if map.threads() != cpus.launch.len() + 1 || map.threads() > usize::from(ctx.board.max_cpus) {
        return Err("thread count");
    }
    let smu = smu(ctx);
    let name = brand::read(&smu, v13_0_4::GET_NAME);
    let cac_weights = v13_0_4::read_cac_weights(&smu)
        .inspect_err(|_| fstart_log::warn!("no CAC weights"))
        .ok();
    let psp_addr = fstart_driver_amd::nbio::phx::CCP_BAR
        .base_below_4g(&ctx.hw.dies[0].smn())
        .map(u64::from);
    let threads = Threads {
        logical_id: ctx.identity.logical_id(),
        cac_weights,
        name: Some(name),
        ecam: (ECAM, ECAM_BUSES),
        cc6: true,
        cstate_io_base: ctx.config.fch.acpi.cpu_control + 3,
        psp_addr,
    };
    Ok(Fam17hCpu::new("phoenix", microcode, threads, phx::thread_init::<NativeMsr>).with_routing())
}

/// The threads [`cpu_driver`] found, the BSP included.
pub fn threads(cpus: &Cpus) -> u16 {
    cpus.launch.len() as u16 + 1
}

/// Release `aps` APs one at a time, each after the previous checked in.
pub fn release_aps(ctx: &Ctx<'_, Phoenix>, cpus: &Cpus, aps: u16) -> Result<(), u32> {
    let smn = ctx.hw.dies[0].smn();
    crate::mp::release_serial(&cpus.launch, aps, |ap| phx::release(&smn, ap))
}

/// Every thread ran its init: the PMFW features and calibrations.
pub fn cpus_up(ctx: &Ctx<'_, Phoenix>, cpus: &Cpus, apic_ids: &[u32]) -> Result<(), &'static str> {
    if apic_ids.len() != usize::from(threads(cpus)) {
        return Err("threads up");
    }
    fstart_log::info!(
        "phoenix: {} threads up, microcode {}",
        apic_ids.len(),
        Hex(ctx.msr.reg(PATCH_LEVEL).get())
    );
    v13_0_4::after_ccx(&smu(ctx), cpus.features).map_err(|_| "SMU features")?;
    fstart_log::info!(
        "phoenix: SMU features {} {}",
        Hex(cpus.features.standard.into()),
        Hex(cpus.features.extended.into())
    );
    Ok(())
}
