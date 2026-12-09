// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD Phoenix and Hawk Point on the flow, up to a checkpoint.
//!
//! The flow reaches the checkpoint after [`crate::soc::Init::init_fch`]:
//! the CPU and its SMU, the data fabric's routes to the root complex and
//! the NBIO early init ([`Routed`]), MPIO, the GPU's DRAM map, the SMU and
//! every thread. SMM, PCI and ACPI aren't ported yet, so Phoenix's
//! [`crate::soc::Init::State`] is uninhabited. `docs/amd-phoenix.md` has
//! the plan.
//!
//! The flash image keeps a vendor image's PSP firmware
//! ([`crate::host::vendor`]): the 32 MiB part, the stage at its top (the
//! upper half, which x86 doesn't see) and the FFS with the payload in the
//! lower half, which ROM2 shows at 4 GiB - 16 MiB.
pub mod acpi;
mod chip;
pub mod cpu;
mod fabric;
pub mod gfx;
mod init;
pub mod late;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub mod tables;
pub mod mpio;

pub use fabric::Routed;

pub use chip::*;

use crate::layout::{Layout, Region};
use fstart_driver_amd::fch::tacoma::UARTS;
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};

/// The console on FCH UART `uart`. Evaluated in a constant, as the board's
/// console is, an index past the FCH's UARTs fails the build.
pub const fn console(uart: u8) -> Ns16550Config {
    Ns16550Config {
        regs: AccessMode::Mmio {
            base: UARTS[uart as usize].base as u64,
            reg_shift: 2,
            reg_width: 4,
        },
        clock_freq: 48_000_000,
        baud_rate: 115200,
    }
}

/// Where the K11 vendor BIOS directories have the PSP put the reset image
/// (entry 0x62: 0x580020 bytes ending at 160 MiB) and the APOB (entry 0x61):
/// the PSP is known to start these. The firmware's own DRAM sits below the
/// image.
const IMAGE: Region = Region::new(0x09a7_ffe0, 0x58_0020);
const EARLY: u64 = 0x0980_0000;

/// The flash part: 32 MiB on the Framework Laptop 16 and the K11. ROM2
/// shows its lower half below 4 GiB.
pub const FLASH_SIZE: u32 = 0x200_0000;
const ROM2: Region = Region::new(0xff00_0000, 0x100_0000);

/// The FFS: 4 MiB of the lower half that no vendor's PSP firmware has
/// (FW16 coreboot: PSP and BIOS L2 B end at 0xa59000, APOB_NV from
/// 0xe90000; the composer checks it for the image's own).
const FFS: Region = Region::new(ROM2.base + 0xa8_0000, 0x40_0000);

/// The reset image in DRAM.
pub const LAYOUT: Layout = Layout {
    early: Region::new(EARLY, IMAGE.end() - EARLY),
    page_tables: EARLY,
    pdpts: 1,
    data: Region::new(0x0981_0000, 0x10_0000),
    heap: Region::new(0x0991_0000, 0x8_0000),
    stack: Region::new(0x0999_0000, 0x09a7_0000 - 0x0999_0000),
    store: None,
    image: IMAGE,
    flash: ROM2,
    ffs: Some(FFS),
}
.check();

/// BIOS directory entry 0x61; the PSP may make it up to 256 KiB.
pub const APOB: Region = Region::new(0x0a20_0000, 0x4_0000);

impl crate::flow::Soc for Phoenix {
    const TSEG_SIZE: u32 = crate::noncar::TSEG_SIZE;
    type Flow = ();

    /// The APOB where the PSP's directory puts it, the e820 with the
    /// firmware's DRAM and TSEG reserved, WB DRAM and WP flash, then the
    /// FFS of the layout.
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map(
        hw: &mut crate::soc::Hw<Self>,
        _: &mut Config,
        _: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        _: fstart_driver_amd::ccx::tsc::Tsc,
    ) -> Result<crate::flow::Mapped<Self>, &'static str> {
        let crate::noncar::Dram {
            top_mem,
            top_mem2,
            apob,
            tseg,
            e820,
        } = crate::noncar::dram::<Self>(hw, msr, APOB, LAYOUT.early)?;
        fstart_arch::x86::boot::enable_boot_media_rom_cache();
        crate::media::mount(e820.entries(), &LAYOUT, FFS).map_err(|error| error.step())?;
        Ok(crate::flow::Mapped {
            top_mem,
            top_mem2,
            apob,
            tseg: tseg.base,
            e820,
            ffs: FFS.base..FFS.end(),
            nvram: None,
            options: fstart_options::Report::new(),
            flow: (),
        })
    }

    /// The GPU's VFCT, if it is the legacy VGA display.
    fn init_display(
        silicon: &mut crate::flow::Silicon<Self>,
        ctx: &crate::flow::Ctx<'_, Self>,
        pci: &fstart_pci::PciEcam,
    ) -> Result<(), &'static str> {
        let gpu = silicon.legacy_vga.filter(|&display| {
            pci.device_path(display)
                .is_some_and(|path| path.contains(&gfx::bridge()))
        });
        if let Some(vfct) = gpu
            .map(|gpu| gfx::vfct(ctx, pci, gpu))
            .transpose()?
            .flatten()
        {
            silicon.tables.push(vfct);
        }
        Ok(())
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn install_smm(
        _: &crate::flow::Ctx<'_, Self>,
        state: &mut core::convert::Infallible,
        _: &fstart_arch::x86::mp::MpHandle,
        (): &(),
    ) -> Result<(), &'static str> {
        match *state {}
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn tables(
        _: &crate::flow::Ctx<'_, Self>,
        silicon: &mut crate::flow::Silicon<Self>,
        _: &fstart_pci::PciEcam,
        (): &(),
        _: &crate::acpi::SmbiosIdentity<'_>,
        _: crate::acpi::Board,
    ) -> crate::flow::Tables {
        match silicon.state {}
    }
}

/// The host data of a board with Phoenix and up to `max_cpus` CPUs: the
/// stage and the FFS, in the flash of the vendor image `--donor` names
/// (Phoenix's blob table), its PSP firmware kept as it is.
#[cfg(feature = "host")]
pub fn host(max_cpus: u16) -> crate::host::Host {
    use crate::host::{Host, Image, vendor};
    use crate::soc::Init as _;
    Host {
        name: Phoenix::NAME,
        layout: LAYOUT,
        max_cpus,
        tseg_size: crate::noncar::TSEG_SIZE.into(),
        release_only: true,
        i2c_input: false,
        image: Image::Vendor(vendor::Image {
            soc: Phoenix::NAME,
            bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::PspLevel2,
            apob_destination: APOB.base,
            flash_size: FLASH_SIZE,
            // At the top of the part, in the upper half.
            reset_offset: FLASH_SIZE - IMAGE.size as u32,
        }),
        option_store: None,
    }
}
