// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Phoenix CPU steps of [`crate::soc::Init`]: the SMU's power
//! management init after the PCIe training ([`init_smu`], part of
//! `init_chipset`), the CPU driver every thread runs ([`cpu_driver`]: its
//! microcode, then [`fstart_driver_amd::ccx::phx::thread_init`]), the AP
//! release ([`release_aps`]) and the PMFW features once every thread is up
//! ([`cpus_up`]): the SMU's table after the PCIe training, then the
//! threads, then the SMU's features.
//!
//! The microcode is the raw patch, loaded through MSR C001_0020 on every
//! thread ([`fstart_driver_amd::ccx::mp::Fam17hCpu`]), from the FFS's
//! microcode file: the patch inside the signed BIOS directory 0x66 entry.
//! The vendor BIOS first has the PSP check the entry's signature (C2P
//! 0x38) and resets if it fails; the core checks the patch's own
//! signature on the load either way. fstart doesn't ask the PSP.
extern crate alloc;

use super::{ECAM, ECAM_BUSES, Phoenix};
use crate::soc::Ctx;
use alloc::boxed::Box;
use fstart_arch::x86::cpu::msr::{MsrAccess, NativeMsr, PATCH_LEVEL};
use fstart_driver_amd::{
    apob,
    ccx::{
        brand,
        mp::Fam17hCpu,
        phx::{self, Launch, Package, Policy, Svm, Threads},
    },
    smu::v13_0_4,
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

/// Upload the board's power policy in the running PMFW's table version.
#[inline]
pub fn init_smu(ctx: &Ctx<'_, Phoenix>) -> Result<Cpus, &'static str> {
    let smu = super::smu(ctx);
    let power = &ctx.config.power;
    let table_version = v13_0_4::bios_if_version(&smu).unwrap_or(power.fallback_version);
    let package = Package::current().ok_or("CPU package")?;
    // PMFW writes these back on S0i3 exit: hand it what the I2C setup and
    // the board's pads left (zero would select SMBUS1 over I2C3).
    let gpio = ctx.hw.gpio();
    let fch_iomux_19_20 = [19, 20].map(|pin| gpio.function(pin).unwrap_or(0));
    let plan = v13_0_4::plan(
        &smu,
        &ctx.hw.dies[0].smn(),
        ctx.identity.silicon,
        package,
        table_version,
        power,
        fch_iomux_19_20,
    )
    .map_err(|error| match error {
        v13_0_4::PlanError::Smu(_) => "SMU TDP/TjMax",
        v13_0_4::PlanError::Unsupported => "SMU features of this part",
    })?;
    // The PMFW copies the table out before TransferTableDram2Smu answers.
    let table = Box::new(plan.table);
    let address = u32::try_from(&raw const *table as usize).map_err(|_| "SMU table")?;
    v13_0_4::upload(&smu, v13_0_4::Table::BiosInterface, address)
        .map_err(|_| "SMU table upload")?;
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
#[inline]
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
    let smu = super::smu(ctx);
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
        name,
        ecam: (ECAM, ECAM_BUSES),
        // CC6 on, no CPU watchdog, AVIC and x2AVIC off, both
        // write-combining speculation bits set, SVM on and locked.
        policy: Policy {
            cc6: true,
            cstate_io_base: ctx.config.fch.acpi.cpu_control + 3,
            wdt: None,
            wc_spec: Some(true),
            avic: Some(false),
            svm: Svm {
                enable: true,
                lock: true,
            },
        },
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

#[repr(C, align(4096))]
struct ToolsDram(core::cell::UnsafeCell<[u8; 4 * 4096]>);

// SAFETY: firmware never dereferences this buffer; only SMU DMA and the OS
// (its PMC driver) access it after `SET_TOOLS_DRAM_ADDR` (message 0x0E).
unsafe impl Sync for ToolsDram {}

/// Four contiguous, page-aligned, zeroed DRAM pages in firmware BSS
/// (the layout's early region, below 4 GiB, reserved in E820 for OS lifetime).
static SMU_TOOLS_DRAM: ToolsDram = ToolsDram(core::cell::UnsafeCell::new([0; 4 * 4096]));

/// Every thread ran its init: the PMFW features and calibrations.
#[inline]
pub fn cpus_up(ctx: &Ctx<'_, Phoenix>, cpus: &Cpus, apic_ids: &[u32]) -> Result<(), &'static str> {
    if apic_ids.len() != usize::from(threads(cpus)) {
        return Err("threads up");
    }
    fstart_log::info!(
        "phoenix: {} threads up, microcode {}",
        apic_ids.len(),
        Hex(ctx.msr.reg(PATCH_LEVEL).get())
    );
    let smu = super::smu(ctx);
    let power = &ctx.config.power;
    if let Some(table) = power.gpio.table() {
        let gpio_buf = Box::new(table);
        let gpio_addr =
            u32::try_from(&raw const *gpio_buf as usize).map_err(|_| "SMU GPIO table")?;
        if v13_0_4::upload(&smu, v13_0_4::Table::Gpio, gpio_addr).is_err() {
            fstart_log::warn!("phoenix: SMU GPIO table upload failed");
        }
    }
    v13_0_4::after_ccx(&smu, cpus.features).map_err(|_| "SMU features")?;
    let tools_addr = SMU_TOOLS_DRAM.0.get() as usize as u64;
    match v13_0_4::set_tools_dram_addr(&smu, tools_addr) {
        Ok(()) => fstart_log::info!("phoenix: SMU tools DRAM {}", Hex(tools_addr)),
        Err(_) => fstart_log::warn!("phoenix: SMU SetToolsDramAddr (0x0E) failed"),
    }
    if let Some(stb_base) = super::stb_s2d_base(ctx.memory.tseg) {
        // SAFETY: `stb_base..stb_base + STB_S2D_SIZE` is reserved in E820 and
        // identity-mapped in low WB RAM; only SMU DMA and the OS's PMC driver touch it
        // after `SET_S2D_ADDR` (message 0x53).
        unsafe {
            core::ptr::write_bytes(stb_base as *mut u8, 0, super::STB_S2D_SIZE as usize);
        }
        match v13_0_4::set_s2d_addr(&smu, stb_base, super::STB_S2D_SIZE as u32) {
            Ok(()) => fstart_log::info!(
                "phoenix: SMU STB S2D DRAM {} ({} MiB)",
                Hex(stb_base),
                super::STB_S2D_SIZE >> 20
            ),
            Err(_) => fstart_log::warn!("phoenix: SMU SetS2dAddr (0x53) failed"),
        }
    }
    if let Some(limits) = power.limits
        && limits.program(&smu).is_err()
    {
        fstart_log::warn!("phoenix: SMU power limits failed");
    }
    fstart_log::info!(
        "phoenix: SMU features {} {}",
        Hex(cpus.features.standard.into()),
        Hex(cpus.features.extended.into())
    );
    Ok(())
}
