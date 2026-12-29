// SPDX-License-Identifier: MIT OR Apache-2.0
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

const BRIDGES: usize = 20;
const PCI_TO_PCI_BRIDGE: u16 = 0x0604;

#[cfg(feature = "media")]
pub struct Booted {
    pub media: super::Media,
    pub ffs: crate::layout::Region,
    pub nvram: crate::layout::Region,
}

pub struct Late {
    pub nbio_ioapic: u32,
    psp: Option<Psp>,
    pub(super) mpio: Trained,
    pub routes: heapless::Vec<prt::Bridge, BRIDGES>,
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

#[cfg(all(feature = "bundle", target_os = "none"))]
#[inline]
pub fn install_smm(
    ctx: &Ctx<'_, Phoenix>,
    late: &mut Late,
    mp: &fstart_arch::x86::mp::MpHandle,
    booted: &Booted,
) -> Result<(), &'static str> {
    use crate::soc::Init as _;
    use fstart_driver_amd::fch::{FchHw, SPI_BASE, lpc, smi, spi::flash};
    use fstart_driver_amd::window::Window;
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
    let psp = crate::smm::PspLink::new(bar.into())?;
    fstart_driver_amd::fch::acpimmio::acpi_ports(ctx.hw.fch.acpi(), ctx.config.fch.acpi.ports);
    let smi = crate::smm::Smi {
        fch: &ctx.hw.fch,
        config: crate::smm::SmmConfig {
            fch: super::smm::fch_smi(ctx.config),
            ecam_base: Phoenix::pci_segment(ctx.hw).ecam_base,
            bmc: ctx.board.bmc_sx_notify,
            soc: super::smm::PhoenixSmm {
                psp,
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
    crate::tseg::lock_bases(mp);
    let registered = psp.register(Phoenix::NAME, &ctx.clock, || {
        ctx.hw.fch.io().write8(
            ctx.config.fch.acpi.smi_command.into(),
            crate::smm::sw::PSP_SMM_INFO,
        );
    });
    if let Err(err) = registered {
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
                    offset: range.start as u32,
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
        // `media` is the lower 16 MiB.
        || Some(0),
    );
}

#[cfg(not(all(feature = "bundle", target_os = "none")))]
pub fn keep_memory_context(_ctx: &Ctx<'_, Phoenix>, _late: &Late) {}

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

/// Runs MPIO/USB4 post-enumeration locks and PSP `LockDFReg` (`0x1B`).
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
        fstart_driver_amd::fch::tacoma::late::enable_clkreq_fch_copy(ctx.hw.fch.acpi());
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

/// On Phoenix `BridgeRouting::MAP` is a group of 4 IOAPIC pins (unlike server
/// NBIOs where it is the pin itself), so `map = 4 * MAP + intx()`.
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

pub fn boot_done(ctx: &Ctx<'_, Phoenix>, late: &mut Late) {
    // SAFETY: SMM is locked and all APs are parked.
    unsafe { psp::boot::boot_done(late.psp.as_mut(), &ctx.clock) };
}
