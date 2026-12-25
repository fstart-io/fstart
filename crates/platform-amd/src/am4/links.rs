// SPDX-License-Identifier: MIT OR Apache-2.0
//! The NBIO and the links of the AM4 I/O die: one NBIO and one DXIO unit.
//! The trained links are kept for the steps after enumeration.
use super::Engines;
use super::init::{Context, Die};
use crate::iod::Variant;
use crate::memory::dma_alloc;
use crate::silicon::{
    Step,
    hw::{Pci, Smu, msr},
    trained,
};
use fstart_arch::x86::cpu::msr::MsrAccess;
use fstart_core::{mmio::MmioWindow, services::TimerDelay};
use fstart_driver_amd::{
    ccx::msr::PSP_ADDRESS,
    df,
    dxio::{
        self, DMA_SIZE, DmaBuffer, Dxio, Unit,
        encode::Ancillary,
        ports::am4::{FchPerst, PortPolicy, PortSetup, ResetAction, TrainedPorts},
    },
    fch::FchHw,
    nbio::{Nbio, fuse::Fuses, iohc::DramTops, iohc::PSP_BAR_SIZE, iommu, ssp},
    smu::v11,
};
use fstart_pci::{PciAddress, PciEcam};
use tock_registers::interfaces::{Readable, Writeable};

const SMU_BAR: u64 = 1 << 20;
/// UMC channels of the die.
const CHANNELS: u8 = 2;
const IOAPIC_BAR: u64 = 0x1000;
/// The state machine trains the links; the vendor waits without a bound.
const DXIO_TIMEOUT_US: u32 = 30_000_000;

/// A board's links beyond its engines.
#[derive(Clone, Copy)]
pub struct Links {
    /// What the board does with its GPIOs at a DXIO reset request.
    pub resets: &'static [ResetAction],
    /// `device << 16 | vendor` of the die's functions, and of its HD audio.
    pub subsystem: (u32, u32),
    /// Cold-boot verbs keyed by the onboard codec vendor/device ID.
    pub hda_verbs: &'static [ssp::am4::VerbStream],
    /// Each bridge's port.
    pub port: fn(PciAddress) -> PortPolicy,
}

/// The fabric's own init, with the memory channels the APOB lists.
pub(super) fn fabric(ctx: &Context) {
    df::ssp::init(
        &ctx.df,
        &ctx.topology,
        ctx.identity.revision,
        &Default::default(),
        &[crate::iod::cores::socket_memory(ctx, 0, CHANNELS)],
    );
}

/// The NBIO's base init and its BARs, the PSP's among them; the NBIO and
/// where its IOAPIC is.
pub(super) fn nbio(
    ctx: &mut Context,
    hda_verbs: &[ssp::am4::VerbStream],
) -> Result<(Nbio<Pci>, u32), &'static str> {
    let policy = ctx.policy.nbio;
    let root = ctx.topology.root_bridges.first().step("root bridge")?;
    // SAFETY: the discovered root bridge, whose SMN pair is the BSP's.
    let nbio = unsafe { Nbio::new(ctx.pci, ctx.generation, root, Fuses::NONE) };
    let pool = ctx.non_pci.first_mut().step("NBIO MMIO")?;
    // A BAR that is on already stays where it is.
    let inherited = [(nbio.smu_bar(), SMU_BAR), (nbio.psp_bar(), PSP_BAR_SIZE)];
    for (base, size) in inherited {
        if let Some(base) = base {
            pool.keep_clear(base, size);
        }
    }
    let [smu, psp] = inherited.map(|(base, size)| base.or_else(|| pool.alloc(size)));
    let (smu, psp) = (smu.step("SMU BAR")?, psp.step("PSP BAR")?);
    let ioapic = pool.alloc(IOAPIC_BAR).step("IOAPIC BAR")?;
    ssp::sb_location(&nbio);
    ssp::am4::socket_table(&nbio, &policy);
    ssp::am4::base_init(&nbio, &policy, ioapic);
    nbio.set_smu_bar(smu);
    // The bridge is restored inside initialize_hda, so its scratch range
    // is not kept allocated in the non-PCI pool.
    let mut scratch = *pool;
    if policy.hd_audio
        && let Some(base) = scratch.alloc(ssp::am4::HDA_APERTURE.into())
    {
        // SAFETY: this is an unused, identity-mapped, UC window in this
        // NBIO's pool. Bus 10 is temporary and no PCI enumeration ran yet.
        unsafe {
            let window = MmioWindow::new(base as usize, ssp::am4::HDA_APERTURE);
            let _ =
                ssp::am4::initialize_hda(&nbio, window, 10, hda_verbs, &mut TimerDelay(&ctx.timer));
        }
    }
    nbio.set_psp_bar(psp);
    ctx.psp_bar = nbio.psp_bar().step("PSP BAR")?;
    let cpu = msr();
    let address = cpu.reg(PSP_ADDRESS);
    // A second write to a set one raises #GP.
    if address.get() == 0 {
        address.set(ctx.psp_bar);
    }
    nbio.set_tom(DramTops {
        tom: ctx.tops.tom,
        tom2: ctx.tops.tom2,
    });
    let ioapic = (nbio.ioapic_bar())
        .and_then(|bar| u32::try_from(bar).ok())
        .step("IOAPIC BAR")?;
    Ok((nbio, ioapic))
}

/// Train the board's `engines`.
pub(super) async fn train<V: Variant>(
    die: &mut Die,
    engines: &Engines,
    links: &Links,
) -> Result<TrainedPorts, &'static str> {
    let Die {
        ctx, nbio, cores, ..
    } = die;
    let policy = ctx.policy.dxio;
    // MSI 0x09e45334 skips the SP3 speed fuse on AM4. The AM4
    // encoder selects the Gen3 EQ preset without capping board speed.

    let smu = Smu::new(
        nbio.smn(),
        v11::MAILBOX,
        ctx.timer,
        v11::id_limit(V::SILICON),
    )
    .with_timeout_us(DXIO_TIMEOUT_US);
    let dxio = Dxio::new(&smu, v11::msg::DXIO);
    let buffer = dma_alloc(DMA_SIZE, 0x1000)?;
    // SAFETY: a firmware-owned, identity-mapped buffer for this unit only.
    let dma = unsafe { DmaBuffer::new(buffer.as_mut_ptr(), DMA_SIZE, buffer.as_ptr() as u64) }
        .step("DXIO DMA buffer")?;
    let ancillary = Ancillary::default();
    let mut unit = Unit::new(V::SILICON, (0, 0), dxio, dma, engines, &policy, &ancillary)
        .map_err(|error| {
            let (what, a, b) = error.parts();
            fstart_log::error!("dxio: engines: {} ({:#x}, {:#x})", what, a, b);
            "DXIO engines"
        })?
        .step("no DXIO engines")?;
    // SAFETY: the FCH is live; DXIO owns its PERST pin and the board's.
    let reset = unsafe { FchPerst::new(ctx.fch.acpi(), links.resets) };
    let ports = trained(
        PortSetup::new(nbio, engines, reset)
            .train(&mut unit, &ctx.timer, &policy, &ctx.policy.nbio)
            .await,
    )?;
    nbio.set_bus_routes(&ctx.topology.root_bridges);
    ports.set_subsystem_ids(nbio, links.subsystem.0, links.subsystem.1);
    // SAFETY: node 0's D18F1x330 is a read-only DF register.
    let f1x330 = unsafe {
        ctx.df.reg(
            0,
            fstart_driver_amd::df::Target::Node,
            fstart_driver_amd::df::DfReg::<()>::new(1, 0x330),
        )
    }
    .get();
    let dxio = Dxio::new(&smu, v11::msg::DXIO);
    dxio::ports::xgmi_init(V::SILICON, &dxio, f1x330, cores.maps[0].ccd_mask(), false)
        .await
        .step("DXIO CCD links")?;
    for port in ports.ports() {
        fstart_log::info!(
            "dxio: port {:#x} bridge {} trained {}",
            port.devfn,
            port.bridge,
            port.trained as u8
        );
    }
    ctx.ports = dxio::ports::attached(&ctx.topology, 0, engines, ports.ports());
    iommu(ctx, nbio)?;
    Ok(ports)
}

/// The IOMMU's BAR and settings; [`pci_done`] enables it.
fn iommu(ctx: &mut Context, nbio: &Nbio<Pci>) -> Result<(), &'static str> {
    let base = ctx
        .non_pci
        .first_mut()
        .and_then(|pool| pool.alloc(iommu::MMIO_SIZE))
        .and_then(iommu::Base::new)
        .step("IOMMU BAR")?;
    capability(ctx).place(base);
    ssp::am4::iommu_init(nbio, &ctx.policy.nbio);
    Ok(())
}

fn capability(ctx: &Context) -> iommu::Capability<fstart_driver_amd::window::ConfigWindow<Pci>> {
    // SAFETY: bus 0 is the die's root bus, and D0F2 the BSP's.
    unsafe { iommu::Capability::on_bus(ctx.pci, 0, 0) }
}

/// PCI is enumerated: the ports' power, clocks and errors, then the locks.
pub(super) fn pci_done(die: &Die, ports: &TrainedPorts, links: &Links, pci: &PciEcam) {
    let Die { ctx, nbio, .. } = die;
    let (clocks, pcie) = ports.pcie_init(nbio, links.port);
    clocks.enable_on_fch(ctx.fch.acpi());
    pcie.l1_exit_latency(nbio, pci);
    pcie.chipset_ltr(pci);
    nbio.nbif_hw_init_lock();
    let wrapper = |core| ports.ports().iter().any(|port| port.core == core);
    if let Err(what) = ssp::ras::init(nbio, &ctx.policy.nbio, &ctx.timer, wrapper) {
        fstart_log::error!("{}: the NBIO's errors may go unreported", what);
    }
    pcie.lock(nbio);
    capability(ctx).enable();
}
