// SPDX-License-Identifier: MIT OR Apache-2.0
//! The desktop SMU's part of the AM4 silicon init: the mailbox before the
//! FCH's USB needs it, the power table once the links are trained, and the
//! end of the core init.
extern crate alloc;
use super::init::Die;
use crate::iod::{
    Variant,
    cores::{self, Cores},
    cppc,
};
use crate::memory::dma_alloc;
use crate::silicon::{
    Ctx, Step,
    hw::{SMU_TIMEOUT_US, Smu, msr},
};
use fstart_arch::x86::mp::MpHandle;
use fstart_driver_amd::{
    apob::ccx::am4_core_map,
    ccx::errata::Am4MsrSync,
    cpu,
    dxio::ports::am4::TrainedPorts,
    smn::Smn,
    smu::v11::{
        self,
        desktop::{self, CcxDonePolicy, Interface, PowerTableDma},
        desktop_pptable::{Common, FanSku, MtsPpTable, VmrPpTable},
    },
};
use zerocopy::IntoBytes;

/// A board's power configuration of one SoC.
#[derive(Debug, Clone, Copy)]
pub struct Power {
    /// The part of the SMU's table both SoCs have.
    pub table: Common,
    /// The fan curves by the package limits the SMU reports.
    pub fans: &'static [FanSku],
    pub ccx_done: fn(cpu::Revision) -> CcxDonePolicy,
    /// What a Vermeer whose fuses ask for a package override gets.
    pub package_override: Option<u8>,
}

/// The pages of the SMU's log.
const TOOLS_PAGES: usize = 4;

const fn interface(silicon: cpu::Silicon) -> Interface {
    match silicon {
        cpu::Silicon::Mts => Interface::Mts,
        _ => Interface::Vmr,
    }
}

/// The SMU's mailbox and the package's cores.
pub(super) fn package<V: Variant>(ctx: &Ctx<()>) -> Result<(Smu, Cores), &'static str> {
    // SAFETY: the BSP owns bus 0's SMN index/data pair during init.
    let smn = unsafe { Smn::on_bus(ctx.pci, 0) };
    let smu = Smu::new(smn, v11::MAILBOX, ctx.timer, v11::id_limit(V::SILICON))
        .with_timeout_us(SMU_TIMEOUT_US);
    let map = am4_core_map(&ctx.apob).step("APOB core map")?;
    fstart_log::info!(
        "{}: {} CCDs, {} threads",
        V::NAME,
        map.ccds.len() as u32,
        map.threads() as u32
    );
    Ok((smu, Cores::new(core::iter::once(map).collect())))
}

/// A copy of `table` the SMU can read.
fn shared(table: &[u8]) -> Result<u64, &'static str> {
    let dma = dma_alloc(table.len(), 0x1000)?;
    dma.copy_from_slice(table);
    Ok(dma.as_ptr() as u64)
}

/// The SMU's power table with the fan curve of the fitted part, and its log.
pub(super) fn publish<V: Variant>(
    die: &Die,
    power: &Power,
    ports: &TrainedPorts,
) -> Result<(), &'static str> {
    let (smu, map) = (&die.smu, &die.cores.maps[0]);
    let limits = desktop::power_and_thermal_limit(smu).step("SMU package limits")?;
    if let (Interface::Vmr, Some(value)) = (interface(V::SILICON), power.package_override) {
        desktop::vmr_package_override(smu, &die.nbio.smn(), value).step("SMU package override")?;
    }
    let mut common = power.table;
    common.select_fan(limits, power.fans);
    let ids: alloc::vec::Vec<u16> = cores::apic_ids(V::SILICON, 0, map).collect();
    let dma = match interface(V::SILICON) {
        Interface::Mts => PowerTableDma::Mts {
            table: shared(MtsPpTable::new(common, &ids).as_bytes())?,
            lane_map: shared(ports.mts_lane_map(&die.nbio).as_bytes())?,
        },
        Interface::Vmr => PowerTableDma::Vmr {
            table: shared(VmrPpTable::new(common, &ids).as_bytes())?,
        },
    };
    let tools = dma_alloc(TOOLS_PAGES * 0x1000, 0x1000)?;
    tools.fill(0);
    desktop::publish_power(smu, dma, tools.as_ptr() as u64).step("SMU power table")?;
    fstart_log::info!(
        "{}: SMU power table sent, package limits {:#x}",
        V::NAME,
        limits
    );
    Ok(())
}

/// Every thread ran its CCX steps: the BSP's last ones, the SMU's
/// features, and the MSRs the vendor mirrors from the BSP.
pub(super) fn cpus_up<V: Variant>(
    die: &mut Die,
    power: &Power,
    mp: &MpHandle,
    apic_ids: &[u32],
) -> Result<(), &'static str> {
    die.cores.finish_bsp::<V>();
    die.ctx.apic_ids = apic_ids.to_vec();
    let policy = (power.ccx_done)(die.ctx.identity.revision);
    desktop::ccx_done(&die.smu, interface(V::SILICON), &policy).step("SMU CCX done")?;
    // C-states and P0 only once the SMU has calibrated the cores.
    die.cores.apply_settings(mp);
    let sync = Am4MsrSync::capture(&msr(), V::SILICON);
    mp.scope(|scope| scope.broadcast(&|| sync.apply(&msr())));
    die.ctx.cppc = cppc::publish::<V, _>(
        &die.ctx,
        core::slice::from_ref(&die.smu),
        core::slice::from_ref(&die.nbio),
        &die.cores.maps,
        mp,
    )?;
    Ok(())
}
