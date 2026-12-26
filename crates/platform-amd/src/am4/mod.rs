// SPDX-License-Identifier: MIT OR Apache-2.0
//! The AM4 SoCs with an I/O die, Matisse and Vermeer: one or two CCDs on
//! the client I/O die (DF3 with one IOMS, NBIO quadrant 3, SMU V11, DXIO,
//! the Huashan FCH), and the Promontory chipset behind one of its links.
//!
//! The silicon steps are those of the SoCs of an I/O die
//! ([`crate::iod::silicon`]); the flow's services those of the SoCs whose
//! dies each have a data fabric node ([`crate::noncar`]), of which these
//! have one. The image keeps the PSP firmware of the board's vendor image
//! ([`layout`]).
pub mod acpi;
mod chip;
mod chipset;
mod fch;
mod flash;
mod init;
pub mod layout;
mod links;
mod power;
mod psp;
#[cfg(feature = "smm")]
pub mod smm;

pub use chip::*;
pub use chipset::{Chipset, Straps};
pub use flash::{OPTIONS, Options};
pub use init::{Config, Engines, Up};
pub use links::Links;
pub use power::Power;

use crate::iod::Variant;
use crate::noncar::DieSoc;

impl<V: Variant> DieSoc for Am4<V> {
    const LAYOUT: crate::layout::Layout = layout::LAYOUT;
    const APOB: crate::layout::Region = layout::APOB;
    const NVRAM: Option<crate::layout::Region> = Some(layout::NVRAM);
    const DEFERRED_BUFFER: Option<crate::layout::Region> = Some(layout::DEFERRED_BUFFER);
    const BIOS_DIRECTORY: fstart_amdfw_format::efs::BiosDirectorySlot =
        fstart_amdfw_format::efs::BiosDirectorySlot::Family17hModel30;
    const SERVER: bool = false;
    /// Socket AM4; two channels of UDIMMs up to 32 GiB.
    const SMBIOS: crate::smbios::SocSmbios = crate::smbios::SocSmbios {
        socket_upgrade: 0x31,
        max_dimm_mib: 32 * 1024,
        channels_per_die: 2,
    };
    const ACPI: &'static crate::acpi::SocAcpi = &acpi::ACPI;
    const NBIO_OFFSET: u32 = NBIO_OFFSET;

    fn ioapic(up: &Up, _: u8) -> u32 {
        up.die.ioapic
    }

    fn cppc(up: &Up) -> &[crate::silicon::Cppc] {
        &up.die.ctx.cppc
    }

    /// The PSP gets the IVRS, as from the vendor firmware.
    fn tables_installed(ctx: &crate::noncar::Ctx<'_, Self>, up: &mut Up, rsdp: u64) {
        psp::send_ivrs(&mut up.die.psp, &ctx.clock, rsdp);
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    const FLASH_SHARING: fstart_driver_amd::fch::spi::Sharing = flash::SHARING;

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn lock_flash(
        ctx: &crate::noncar::Ctx<'_, Self>,
        open: Option<crate::layout::Region>,
    ) -> Result<Option<fn()>, &'static str> {
        if ctx.config.options.lock_flash {
            flash::lock(&ctx.hw.fch, open)
        } else {
            fstart_log::warn!("{}: the OS can write the boot flash", V::NAME);
            Ok(None)
        }
    }

    unsafe fn iommu(
        up: &Up,
        _: &fstart_driver_amd::df::Die<Self, fstart_pci::ecam::GlobalEcam>,
    ) -> Option<fstart_driver_amd::nbio::iommu::Iommu> {
        use fstart_driver_amd::nbio::iommu::{Bar, Capability};
        let Bar::Enabled(base) = Capability::in_smn(&up.die.nbio).bar() else {
            return None;
        };
        if !layout::MAPPED.contains(&base.get()) {
            return None;
        }
        // SAFETY: the caller's contract, and the window is mapped.
        unsafe { up.die.nbio.capture_iommu() }
    }
}

/// The host data of a board with AM4 SoCs and up to `max_cpus` CPUs. One
/// image serves every CPU: the vendor's PSP firmware has a directory for
/// each family, and the stage picks the SoC.
#[cfg(feature = "host")]
pub fn host(max_cpus: u16) -> crate::host::Host {
    use crate::host::{Host, Image, vendor};
    use layout::{APOB, LAYOUT, NVRAM, RESET_FLASH_OFFSET};
    Host {
        name: "am4",
        layout: LAYOUT,
        max_cpus,
        tseg_size: crate::noncar::TSEG_SIZE.into(),
        release_only: true,
        i2c_input: false,
        image: Image::Vendor(vendor::Image {
            soc: "am4",
            bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::Family17hModel30.into(),
            apob_destination: APOB.base,
            flash_size: LAYOUT.flash.size as u32,
            reset_offset: RESET_FLASH_OFFSET,
        }),
        option_store: Some(fstart_image_build::options::OptionStore::Varstore {
            offset: (NVRAM.base - LAYOUT.flash.base) as u32,
            size: NVRAM.size as u32,
        }),
    }
}
