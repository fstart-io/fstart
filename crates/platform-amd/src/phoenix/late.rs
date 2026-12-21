// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix from SMM installation to the payload: what the steps of
//! [`crate::soc::Init`] after MP do, for the SoC's `Init` to call with
//! the [`Late`] it keeps in its state.
//!
//! The PSP's late commands, in the vendor firmware's order: SmmInfo (0x02)
//! once SMM is installed and locked
//! ([`smm_installed`]), LockDFReg (0x1B) once PCI is enumerated
//! ([`after_resources`], the vendor's PciEnumerationComplete), SmmLock
//! (0x6C) with the locks ([`finalize`]) and BootDone (0x06) right before
//! the payload ([`boot_done`]). Never ROM Armor (0x50): x86 flash writes
//! would stop working. The mailbox is MMIO at the PSP BAR the IOHC has at
//! `+0x2E0` (registers at `+0x10570`).
//!
//! The vendor ignores a refused command; here each is fail-closed like the
//! other SoCs': LockDFReg needs the SMM info (the DF lock breaks device DMA
//! without it) and a refusal halts before the OS runs unlocked.
use super::{Phoenix, mpio::Trained};
use crate::acpi::prt;
use crate::soc::Ctx;
#[cfg(all(feature = "bundle", target_os = "none"))]
use fstart_driver_amd::{fch::spi::Extent, nbio::iohc::PSP_BAR};
use fstart_driver_amd::{
    nbio::ioapic::{BridgeRouting, Route, br_interrupt_routing},
    psp::{self, boot::Psp, command::SmmLock},
};
use fstart_pci::{PciEcam, ecam::GlobalEcam};
use tock_registers::interfaces::{ReadWriteable, Readable};

/// The bridges an IOHC routes: NB_PROG_DEVICE_REMAP and
/// IOAPIC_BR_INTERRUPT_ROUTING each have one register per bridge.
const BRIDGES: usize = 20;

/// The class and subclass of a PCI-to-PCI bridge.
const PCI_TO_PCI_BRIDGE: u16 = 0x0604;

/// The flash Phoenix booted from, as `crate::flow::Soc::map` found it: the
/// lower 16 MiB page, and in it the FFS and the variable store.
#[cfg(feature = "media")]
pub struct Booted {
    pub media: super::Media,
    pub ffs: crate::layout::Region,
    pub nvram: crate::layout::Region,
}

/// What the steps after MP keep.
pub struct Late {
    /// The NBIO IOAPIC, where the NBIO early init mapped it
    /// ([`super::fabric::Routed`]'s BARs).
    pub nbio_ioapic: u32,
    /// Die 0's PSP mailbox once it took the SMM info.
    psp: Option<Psp>,
    pub(super) mpio: Trained,
    /// The INTx routes of the bridges [`ready_to_boot`] found, for `_PRT`.
    pub routes: heapless::Vec<prt::Bridge, BRIDGES>,
    /// Booted lower 16 MiB flash window (ROM2 or ROM3).
    #[cfg(all(feature = "bundle", target_os = "none"))]
    media: Option<super::Media>,
}

impl Late {
    pub const fn new(nbio_ioapic: u32, mpio: Trained) -> Self {
        Self {
            nbio_ioapic,
            psp: None,
            mpio,
            routes: heapless::Vec::new(),
            #[cfg(all(feature = "bundle", target_os = "none"))]
            media: None,
        }
    }

    #[inline]
    fn psp(&mut self) -> Result<&mut Psp, &'static str> {
        self.psp
            .as_mut()
            .ok_or("PSP SMM info (needed for the PSP's locks)")
    }
}

/// The board's SMM handler in TSEG with the FCH as the SMI owner (the
/// ACPI blocks decoded first), then `SmmInfo` (C2P 0x02) from SMM on
/// [`crate::smm::sw::PSP_SMM_INFO`]: `crate::flow::Soc::install_smm`.
#[cfg(all(feature = "bundle", target_os = "none"))]
#[inline]
pub fn install_smm(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    mp: &fstart_arch::x86::mp::MpHandle,
    booted: &Booted,
) -> Result<(), &'static str> {
    use crate::soc::Init as _;
    use fstart_arch::x86::cpu::amd::msr::{HWCR, Hwcr};
    use fstart_arch::x86::cpu::msr::{MsrAccess, NativeMsr};
    use fstart_driver_amd::fch::{FchHw, SPI_BASE, lpc, smi, spi::flash};
    use fstart_driver_amd::window::Window;
    static mut SMM_INFO_STATUS: u32 = crate::smm::status::NOT_SENT;
    let bar = PSP_BAR
        .base_below_4g(&ctx.hw.dies[0].smn())
        .ok_or("PSP BAR")?;
    let media = booted.media;
    let [mut nvram, mut rpmc_nvram] = flash_nv_extents(&media);
    late.media = Some(media);
    let (spi_mode, rpmc) = if nvram.size != 0 || rpmc_nvram.size != 0 {
        let spi_base = ctx
            .hw
            .fch
            .lpc()
            .at(lpc::SPI_BASE_ADDRESS)
            .read(lpc::SpiBase::BASE);
        if spi_base == SPI_BASE >> 8 {
            let probe_offset = (booted.ffs.base - media.rom.as_ptr() as u64) as u32;
            let probe = &media.rom[probe_offset as usize..probe_offset as usize + 64];
            // SAFETY: BSP only, before SMM install; probes SPI100 addressing
            // against the mapped FFS header and reads the part's SFDP.
            match unsafe {
                flash::Flash::probe_smm(ctx.clock, &[nvram, rpmc_nvram], probe_offset, probe)
            } {
                Ok((mode, rpmc)) => {
                    // A bad directory entry leaves the other region usable.
                    for extent in [&mut nvram, &mut rpmc_nvram] {
                        if extent.size != 0 && !extent.writable_in(mode) {
                            fstart_log::warn!(
                                "phoenix: skipping invalid SPI extent {:#x}+{:#x}",
                                extent.offset,
                                extent.size
                            );
                            *extent = Extent::default();
                        }
                    }
                    fstart_log::info!(
                        "phoenix: SMM P2C SPI NV ready (NVRAM {:#x}+{:#x}, RPMC NVRAM {:#x}+{:#x}, {} counters)",
                        nvram.offset,
                        nvram.size,
                        rpmc_nvram.offset,
                        rpmc_nvram.size,
                        rpmc.map_or(0, |part| part.counters),
                    );
                    (Some(mode), rpmc)
                }
                Err(_) => {
                    fstart_log::warn!("phoenix: SMM P2C SPI NV disabled (SPI100 probe failed)");
                    (None, None)
                }
            }
        } else {
            fstart_log::warn!(
                "phoenix: SMM P2C SPI NV disabled (SPI100 not decoded at fixed base)"
            );
            (None, None)
        }
    } else {
        fstart_log::warn!("phoenix: SMM P2C SPI NV disabled (no PSP NVRAM extents)");
        (None, None)
    };
    let report = &raw mut SMM_INFO_STATUS;
    // SAFETY: BSP only, before the SMM handler can be invoked.
    unsafe { fstart_core::mmio::write32(report, crate::smm::status::NOT_SENT) };
    fstart_driver_amd::fch::acpimmio::acpi_ports(ctx.hw.fch.acpi(), ctx.config.fch.acpi.ports);
    let smi = crate::smm::Smi {
        fch: &ctx.hw.fch,
        config: crate::smm::SmmConfig {
            fch: super::smm::fch_smi(ctx.config),
            ecam_base: Phoenix::pci_segment(ctx.hw).ecam_base,
            bmc: ctx.board.bmc_sx_notify,
            soc: super::smm::PhoenixSmm {
                psp_bar: bar,
                smm_info: report as u64,
                nvram,
                rpmc_nvram,
                rpmc,
                spi_mode,
            },
        },
        sources: |fch, _| smi::route_psp(fch.acpi()),
    };
    crate::tseg::install(
        Phoenix::NAME,
        mp,
        &smi,
        ctx.memory.tseg,
        ctx.memory.tseg_size,
    )?;
    // The cores of this die have HWCR.SmmBaseLock: every CPU's SMM_BASE
    // stays where the installation put it.
    mp.scope(|scope| {
        scope.scatter(&|_| {
            // SAFETY: ring 0 on a CPU of this die; HWCR is one of its MSRs.
            let cpu = unsafe { NativeMsr::new() };
            cpu.reg(HWCR).modify(Hwcr::SMM_BASE_LOCK::SET);
        })
    });
    ctx.hw.fch.io().write8(
        ctx.config.fch.acpi.smi_command.into(),
        crate::smm::sw::PSP_SMM_INFO,
    );
    // SAFETY: reserved firmware DRAM word written only by the SMM handler.
    let status =
        crate::smm::status::wait(&ctx.clock, || unsafe { fstart_core::mmio::read32(report) });
    if let Err(err) = crate::smm::status::smm_info(Phoenix::NAME, status) {
        // SAFETY: the BAR was mapped and locked by early init; BSP only.
        let cmd = psp::C2pTransport::read(
            &unsafe { psp::MmioTransport::new(bar.into()) },
            psp::mailbox::C2pReg::Cmd,
        );
        fstart_log::error!("phoenix: PSP BAR {:#x}, C2P_CMD {:#x}", bar, cmd);
        return Err(err);
    }
    late.psp = Some(psp_session(bar)?);
    Ok(())
}

/// Locate the `PSP_NVRAM` (0x04) and `PSP_RPMC_NVRAM` (0x54) extents in the
/// booted lower 16 MiB flash page so SMM can service P2C SPI NV requests.
#[cfg(all(feature = "bundle", target_os = "none"))]
#[inline]
fn flash_nv_extents(media: &super::Media) -> [Extent; 2] {
    use fstart_amdfw_format::{Flash, ROM2_BASE, directory::psp};
    let flash = Flash::region(media.rom, 0, ROM2_BASE, media.profile);
    match flash.image_slot_psp_directories(media.bios) {
        Ok(dirs) => [psp::NVRAM, psp::RPMC_NVRAM].map(|kind| {
            dirs.find(kind, None, None)
                .and_then(|(dir, entry)| dir.range(entry).ok())
                .map(|range| Extent {
                    offset: media.offset + range.start as u32,
                    size: range.len() as u32,
                })
                .unwrap_or_default()
        }),
        Err(_) => {
            fstart_log::warn!("phoenix: PSP directories not found for SMM P2C SPI NV");
            Default::default()
        }
    }
}

/// Persist the DRAM APOB into the BIOS directory's `APOB_NV` (0x63) flash slot
/// via [`crate::restore::keep_context`] and sign off in CMOS bank 1 `0x0D`
/// (`fch::rtc::MEMORY_CONTEXT`) for ABL fast boot (memory context restore).
#[cfg(all(feature = "bundle", target_os = "none"))]
pub fn keep_memory_context(ctx: &Ctx<'_, Phoenix>, late: &Late) {
    use crate::soc::Init as _;
    let (Some(apob), Some(media)) = (ctx.memory.apob.as_ref(), late.media.as_ref()) else {
        return;
    };
    crate::restore::keep_context(
        Phoenix::NAME,
        &ctx.hw.fch,
        ctx.clock,
        fstart_driver_amd::fch::spi::Sharing::Claimed,
        apob,
        media,
    );
}

#[cfg(not(all(feature = "bundle", target_os = "none")))]
pub fn keep_memory_context(_ctx: &Ctx<'_, Phoenix>, _late: &Late) {}

/// Open die 0's normal-mode PSP mailbox session at `bar` after SMM has
/// registered `SmmInfo`.
#[cfg(all(feature = "bundle", target_os = "none"))]
#[inline]
fn psp_session(bar: u32) -> Result<Psp, &'static str> {
    static mut STORAGE: psp::Storage = psp::Storage::new();
    // SAFETY: the BAR was mapped and locked by early init; BSP only.
    let mailbox = psp::Mailbox::new(
        unsafe { psp::MmioTransport::new(bar.into()) },
        psp::Variant::Gn,
    )
    .with_flags(super::PSP_FLAGS);
    // SAFETY: firmware BSS in the early region, identity mapped and reserved
    // until reset; this is its only reference.
    psp::Session::new(mailbox, unsafe { &mut *core::ptr::addr_of_mut!(STORAGE) }).map_err(|error| {
        let (why, value) = error.parts();
        fstart_log::error!("phoenix: PSP mailbox: {} {:#x}", why, value);
        "PSP mailbox"
    })
}

/// PCI is enumerated and the fabric routed: MPIO AIM-T NBIF trap (0x21),
/// S0i3 NVMe endpoint registration (0x25), PCIe/USB4 late PM and `HwInit`
/// locks, and LockDFReg (0x1B), where the vendor sends them at
/// PciEnumerationComplete. No DF write follows but [`ready_to_boot`]'s,
/// which the vendor makes after the lock too.
#[inline]
pub fn after_resources(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    pci: &PciEcam,
) -> Result<(), &'static str> {
    use fstart_driver_amd::fch::FchHw;
    let smn = ctx.hw.dies[0].smn();
    if fstart_driver_amd::dxio::phx::pcie::after_resources(
        &smn,
        pci,
        late.mpio.bus,
        &late.mpio.ports,
    ) {
        use fstart_driver_amd::fch::acpimmio::{MISC_CLK_CNTL1, MiscClkCntl1};
        use fstart_driver_amd::window::Window;
        ctx.hw
            .fch
            .acpi()
            .at(MISC_CLK_CNTL1)
            .modify(MiscClkCntl1::IGNORE_FCH_COPY::CLEAR);
    }
    fstart_driver_amd::nbio::phx::usb4_pcie_late(&smn);
    late.mpio.register_nvme(pci, &ctx.clock);
    psp::boot::lock_df(late.psp()?, &ctx.clock).map_err(|(name, error)| {
        let (why, value) = error.parts();
        fstart_log::error!("phoenix: PSP {} failed: {} {:#x}", name, why, value);
        "PSP LockDFReg"
    })?;
    fstart_log::info!("phoenix: PSP DF registers locked");
    Ok(())
}

/// Ready to boot, before the tables: the IOAPIC IDs (FCH 0, NBIO 1), the
/// vendor's DF ReadyToBoot write (no CF8 extended configuration access,
/// D18F0x0C00 bit 0) and the bridges' INTx routes for `_PRT`, read back
/// from the IOHC: which bridge each routing register is for
/// (NB_PROG_DEVICE_REMAP) and its route. `bsp_apic` is the BSP's APIC ID.
///
/// On Phoenix a route's MAP is the bridge's own group of four IOAPIC pins
/// (the vendor's root `_PRT`: device 1 at pins 0-3, 2 at 4-7, 3 at 8-11, 4
/// at 12, 8 at 16-18: MAPs 0 to 4), where the server
/// NBIOs have the pin itself: [`prt::Bridge`] gets the pin of the bridge's
/// INTx in that group.
#[inline]
pub fn ready_to_boot(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    pci: &PciEcam,
    bsp_apic: u8,
) -> Result<(), &'static str> {
    let ioapic = late.nbio_ioapic;
    ctx.hw.init_ioapics(bsp_apic, |_| ioapic);
    // SAFETY: node 0's DF, BSP only; the register is outside the PSP's
    // lock set (the vendor writes it after LockDFReg).
    let df = unsafe { fstart_driver_amd::df::v4::Df::new(GlobalEcam, 0) };
    df.reg(fstart_driver_amd::df::v4::CORE_MASTER_ACCESS)
        .modify(fstart_driver_amd::df::v4::CoreMasterAccess::CF8_EXTENDED::CLEAR);
    let smn = ctx.hw.dies[0].smn();
    late.routes.clear();
    for index in 0..BRIDGES {
        use fstart_driver_amd::{dxio::phx::pcie::remap_register, nbio::iohc::NbProgDeviceRemap};
        let devfn = smn
            .reg(remap_register(index))
            .read(NbProgDeviceRemap::DEVFN) as u8;
        let (device, function) = fstart_pci::devfn_parts(devfn);
        let bridge = fstart_pci::ecam::EcamDevice::from_devfn(0, devfn);
        if pci.device(bridge.address()).is_none()
            || bridge.read16(fstart_pci::PCI_CLASS_REVISION + 2) != PCI_TO_PCI_BRIDGE
        {
            continue;
        }
        let Some(route_reg) = fstart_driver_amd::dxio::phx::pcie::interrupt_route_register(devfn)
        else {
            continue;
        };
        let routing = smn.reg(br_interrupt_routing(route_reg)).extract();
        let mut route = prt::Bridge {
            device,
            function,
            route: Route {
                group: routing.read(BridgeRouting::GROUP) as u8,
                swizzle: routing.read(BridgeRouting::SWIZZLE) as u8,
                map: 0,
            },
            internal: device >= 7,
        };
        route.route.map = 4 * routing.read(BridgeRouting::MAP) as u8 + route.intx();
        late.routes.push(route).map_err(|_| "PCI bridges")?;
    }
    let codecs = ctx.config.audio.codecs;
    if !codecs.is_empty() {
        for addr in pci.devices() {
            let Some(dev) = pci.device(addr) else {
                continue;
            };
            // The die's HD Audio controller.
            use fstart_driver_amd::hda;
            if (dev.vendor_id(), dev.device_id()) != (hda::VENDOR_ID, hda::DEVICE_ID) {
                continue;
            }
            if let Some(bar0) = pci.assigned_memory_bar(addr, 0x10) {
                let mut delay = ctx.clock;
                // SAFETY: the assigned BAR0 of the HD Audio controller, its
                // memory decode enabled by the allocation; nothing else
                // uses the controller.
                let window = unsafe { fstart_driver_hda::bar0_window(bar0.base) };
                let Some(controller) = window.and_then(hda::controller) else {
                    fstart_log::warn!("hda: BAR0 not addressable, codecs not programmed");
                    continue;
                };
                if let Ok(found) = controller.detect_codecs(hda::SDINS, &mut delay) {
                    controller.program_streams(codecs, found, &mut delay);
                }
            }
        }
    }
    #[cfg(all(feature = "bundle", target_os = "none"))]
    if !ctx.board.discrete_tpm
        && let Some(bar) = PSP_BAR.base_below_4g(&smn)
    {
        let flash_size = ctx.config.flash.size();
        let reset_image = late
            .media
            .and_then(|media| super::reset_image(media, flash_size));
        // SAFETY: `bar` is the mapped PSP BAR for die 0; runs after LockDFReg
        // because QueryCaps (0x05) before LockDFReg causes LockDFReg to time out
        // on Phoenix A1.
        unsafe {
            crate::tpm::init_amd_ftpm(bar.into(), late.psp()?, ctx.clock, reset_image, false)?;
        }
    }
    if fstart_core::task::block_on(late.mpio.post.enable_clock_gating(&ctx.clock)).is_err() {
        fstart_log::warn!("phoenix: MPIO ENABLE_CG (0x05) failed");
    }
    Ok(())
}

/// After the last fabric write: SmmLock (0x6C). SMM was locked on every
/// CPU when it was installed.
#[inline]
pub fn finalize(ctx: &Ctx<'_, Phoenix>, late: &mut Late) -> Result<(), &'static str> {
    late.psp()?.send(&ctx.clock, SmmLock).map_err(|error| {
        let (why, value) = error.parts();
        fstart_log::error!("phoenix: PSP SmmLock failed: {} {:#x}", why, value);
        "PSP SmmLock"
    })?;
    fstart_log::info!("phoenix: PSP SMM locked");
    Ok(())
}

/// Right before the payload, with SMM locked and the APs parked: PSP
/// `BootDone` (C2P `0x06`), after which the PSP accepts only SMM buffers.
pub fn boot_done(ctx: &Ctx<'_, Phoenix>, late: &mut Late) {
    // SAFETY: SMM is locked and all APs are parked.
    unsafe { psp::boot::boot_done(late.psp.as_mut(), &ctx.clock) };
}
