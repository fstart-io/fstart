// SPDX-License-Identifier: MIT OR Apache-2.0
pub mod acpi;
mod chip;
mod init;
pub mod layout;
pub mod silicon;

pub use chip::*;
#[cfg(all(test, target_arch = "x86_64", target_os = "linux"))]
mod tests;

use crate::layout::Region;
use crate::noncar::{self, Devices};
use crate::zeppelin as soc;
use fstart_driver_amd::fch::irq;

#[cfg(feature = "host")]
impl noncar::host::HostSoc for Zeppelin {
    const RELEASE_ONLY: bool = false;
    const SOURCE: crate::host::packed::Source = crate::host::packed::Source {
        reset_offset: layout::RESET_FLASH_OFFSET,
        psp: fstart_image_build::amd::assembly::PspOptions {
            compress_reset: true,
        },
    };
}

impl noncar::DieSoc for Zeppelin {
    const LAYOUT: crate::layout::Layout = layout::LAYOUT;
    const APOB: Region = Region::new(soc::APOB_BASE, soc::APOB_SIZE as u64);
    const NVRAM: Option<Region> = Some(layout::NVRAM);
    const DEFERRED_BUFFER: Option<Region> = Some(layout::DEFERRED_BUFFER);
    const BIOS_DIRECTORY: fstart_amdfw_format::efs::BiosDirectorySlot =
        fstart_amdfw_format::efs::BiosDirectorySlot::Family17hModel00;
    const SERVER: bool = true;
    fn acpi_devices(
        config: &Config,
        _: &Up,
    ) -> Result<(Devices, alloc::vec::Vec<u8>), &'static str> {
        let aml = config
            .fch
            .irq_routes
            .iter()
            .find(|route| route.source == irq::GPIO)
            .and_then(|route| fstart_driver_amd::fch::aml::gpio(route.apic, 0x300).ok())
            .unwrap_or_default();
        Ok((Devices::new(), aml))
    }

    const SMBIOS: crate::smbios::SocSmbios = crate::smbios::SocSmbios {
        socket_upgrade: 0x06,
        max_dimm_mib: 64 * 1024,
        channels_per_die: 2,
    };
    const ACPI: &'static crate::acpi::SocAcpi = &acpi::ACPI;

    fn descriptors(config: &Self::Config) -> &[&'static [fstart_driver_amd::dxio::Descriptor]] {
        &config.dxio.descriptors
    }

    fn ioapic(up: &Up, die: u8) -> u32 {
        Zeppelin::ioapic(&up.silicon, die)
    }

    fn die_memory(
        dies: &[fstart_driver_amd::df::Die<Self, fstart_pci::ecam::GlobalEcam>],
    ) -> Option<noncar::DieMemory> {
        if dies.len() < 2 {
            return None;
        }
        let memory = fstart_driver_amd::df::zp::die_memory(&dies[0].df())?;
        Some(
            memory
                .iter()
                .map(|m| fstart_acpi::numa::MemoryAffinity {
                    base: m.base,
                    end: m.end,
                    domain: m.die.into(),
                })
                .collect(),
        )
    }
}
