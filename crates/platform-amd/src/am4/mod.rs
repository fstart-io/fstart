// SPDX-License-Identifier: MIT OR Apache-2.0
pub mod acpi;
mod chip;
mod chipset;
mod fch;
mod init;
pub mod layout;
mod links;
mod power;
mod psp;
#[cfg(feature = "smm")]
pub mod smm;

pub use chip::*;
pub use chipset::{Chipset, Straps};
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

    fn tables_installed(ctx: &crate::noncar::Ctx<'_, Self>, up: &mut Up, rsdp: u64) {
        psp::send_ivrs(&mut up.die.psp, &ctx.clock, rsdp);
    }

    unsafe fn iommu(
        up: &Up,
        _: &fstart_driver_amd::df::Die<Self, fstart_pci::ecam::GlobalEcam>,
    ) -> Option<fstart_driver_amd::nbio::iommu::Iommu> {
        // SAFETY: the caller's contract.
        unsafe { up.die.nbio.capture_iommu() }
    }
}

#[cfg(feature = "host")]
pub fn host(max_cpus: u16) -> crate::host::Host {
    use crate::host::{Host, Image, vendor};
    use layout::{APOB, LAYOUT, NVRAM, RESET_FLASH_OFFSET};
    Host {
        name: "am4",
        max_cpus,
        tseg_size: crate::noncar::TSEG_SIZE.into(),
        release_only: true,
        i2c_input: false,
        image: Image::Vendor(Box::new(vendor::Image {
            layout: LAYOUT,
            soc: "am4",
            bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::Family17hModel30.into(),
            apob_destination: APOB.base,
            flash: LAYOUT.flash,
            firmware: LAYOUT.ffs.unwrap(),
            reset_offset: RESET_FLASH_OFFSET,
        })),
        option_store: Some(fstart_image_build::options::OptionStore::Varstore {
            offset: (NVRAM.base - LAYOUT.flash.base) as u32,
            size: NVRAM.size as u32,
        }),
    }
}
