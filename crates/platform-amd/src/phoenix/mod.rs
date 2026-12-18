// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD Phoenix and Hawk Point on the flow.
//!
//! [`crate::soc::Init::init_fch`] checks the CPU and its SMU, then come
//! the data fabric's routes to the root complex and the NBIO early init
//! ([`Routed`]), MPIO, the GPU's DRAM map, the SMU and every thread, then
//! SMM, PCI, the PSP's late commands and the tables to the payload.
//!
//! The composer keeps the vendor's PSP firmware and fits the stage in a
//! free range. The board locates the FFS and variable store on the lower
//! page, accessible through ROM2 or ROM3. See `docs/amd-phoenix.md`.
pub mod acpi;
mod chip;
pub mod cpu;
mod fabric;
pub mod fch;
pub mod gfx;
mod init;
pub use init::State;
pub mod late;
pub mod mpio;
pub mod smm;
#[cfg(all(feature = "bundle", target_os = "none"))]
pub mod tables;

pub use fabric::Routed;

pub use chip::*;

use crate::layout::{Layout, Region};
use fstart_driver_amd::fch::tacoma::UARTS;
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};

/// Die 0's SMU mailbox handle for Phoenix.
pub(super) fn smu(
    ctx: &crate::soc::Ctx<'_, Phoenix>,
) -> fstart_driver_amd::smu::Smu<fstart_pci::ecam::GlobalEcam, fstart_driver_amd::ccx::tsc::Tsc> {
    use crate::soc::Soc as _;
    fstart_driver_amd::smu::Smu::new(
        ctx.hw.dies[0].smn(),
        Phoenix::SMU,
        ctx.clock,
        fstart_driver_amd::smu::v13_0_4::MESSAGE_COUNT,
    )
}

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
const EARLY: u64 = 0x0940_0000;

/// The flash part: 32 MiB on the Framework Laptop 16 and the K11. ROM2
/// shows one 16 MiB half below 4 GiB: which one the PSP leaves isn't
/// fixed (the Framework 16 with a coreboot layout shows the lower, the
/// vendor K11 image runs from the upper), so the stage probes the EFS.
pub const FLASH_SIZE: u32 = 0x200_0000;
pub(super) const ROM2: Region = Region::new(0xff00_0000, 0x100_0000);

/// Board-selected space in the donor's lower flash page. The composer
/// checks both windows against the donor's retained directories and blobs.
#[derive(Debug, Clone, Copy)]
pub struct Flash {
    ffs: Region,
    nvram: Region,
}

impl Flash {
    /// A page-relative FFS followed by the sector-aligned variable store.
    pub const fn new(offset: u32, ffs_size: u32, nvram_size: u32) -> Self {
        let ffs = Region::new(offset as u64, ffs_size as u64);
        let nvram = Region::new(ffs.end(), nvram_size as u64);
        assert!(ffs.size >= 64 && nvram.size != 0 && nvram.end() <= ROM2.size);
        assert!(nvram.base.is_multiple_of(0x1000) && nvram.size.is_multiple_of(0x1000));
        Self { ffs, nvram }
    }

    /// Resolve both offsets against the same ROM2 or ROM3 mapping.
    pub fn windows(&self, base: u64) -> (Region, Region) {
        let at = |r: Region| Region::new(base + r.base, r.size);
        (at(self.ffs), at(self.nvram))
    }
}

#[cfg(feature = "media")]
pub struct Booted {
    pub media: crate::media::Booted,
    pub ffs: Region,
    pub nvram: Region,
}
/// Reserved DRAM buffer for CrabEFI's deferred runtime variable writes.
pub const DEFERRED_BUFFER: Region = Region::new(0x09a5_0000, 0x2_0000);

/// Base address of the lower 16 MiB flash page: ROM2 if it holds the EFS at
/// `+0x20000`, otherwise the matching half of ROM3 above 4 GiB.
#[cfg(any(test, all(feature = "bundle", target_os = "none")))]
fn lower_page(read: impl Fn(u64) -> u32) -> Result<u64, &'static str> {
    use fstart_driver_amd::fch::rom3;
    let has_efs = |base| read(base + 0x2_0000) == 0x55aa_55aa;
    if has_efs(ROM2.base) {
        return Ok(ROM2.base);
    }
    // ROM3 can be linear or XOR the page with ROM2's selector. Unlike
    // SP3, the page visible in ROM2 here has no EFS to compare against.
    let other = rom3::BASE + ROM2.size;
    match (has_efs(rom3::BASE), has_efs(other)) {
        (true, false) => Ok(rom3::BASE),
        (false, true) => Ok(other),
        _ => Err("Phoenix: cannot identify lower flash page"),
    }
}

#[test]
fn locate_ffs_by_unique_lower_page() {
    use fstart_driver_amd::fch::rom3;
    for page in [ROM2.base, rom3::BASE, rom3::BASE + ROM2.size] {
        let found = lower_page(|address| {
            if address == page + 0x2_0000 {
                0x55aa_55aa
            } else {
                0
            }
        })
        .unwrap();
        assert_eq!(found, page);
    }
    assert!(lower_page(|_| u32::MAX).is_err());
    assert!(
        lower_page(|address| if address > u64::from(u32::MAX) {
            0x55aa_55aa
        } else {
            0
        })
        .is_err()
    );
}

/// The flash copy of the reset image (BIOS directory entry 0x62) for
/// measured boot. The reset image can lie in the upper 16 MiB, outside
/// `media.rom`'s lower-page window, so
/// read it from the linear 32 MiB ROM3 mapping when ROM3 starts at flash
/// offset 0.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn reset_image(media: crate::media::Booted) -> Option<&'static [u8]> {
    use fstart_driver_amd::fch::rom3;
    // SAFETY: ROM3 is mapped by `LAYOUT.pdpts = 2`; probe the EFS magic at +0x20000.
    if unsafe { fstart_core::mmio::read32((rom3::BASE + 0x2_0000) as *const u32) } == 0x55aa_55aa {
        // SAFETY: ROM3 decodes the full 32 MiB flash linearly from offset 0.
        let full =
            unsafe { core::slice::from_raw_parts(rom3::BASE as *const u8, FLASH_SIZE as usize) };
        if let Some(img) = crate::media::reset_image_for_profile(full, media.profile) {
            return Some(img);
        }
    }
    media.reset_image()
}

/// The reset image in DRAM.
pub const LAYOUT: Layout = Layout {
    early: Region::new(EARLY, IMAGE.end() - EARLY),
    page_tables: EARLY,
    // Two: ROM3 ([`fstart_driver_amd::fch::rom3::BASE`]) lies above 512 GiB.
    pdpts: 2,
    data: Region::new(0x0941_0000, 0x10_0000),
    heap: Region::new(0x0951_0000, 0x48_0000),
    stack: Region::new(0x0999_0000, 0x09a5_0000 - 0x0999_0000),
    store: None,
    image: IMAGE,
    flash: ROM2,
    ffs: None,
}
.check();

const _: () = {
    assert!(LAYOUT.early.end() <= crate::noncar::LOW_TOP_FLOOR);
    assert!(APOB.end() <= crate::noncar::LOW_TOP_FLOOR);
    assert!(DEFERRED_BUFFER.base >= LAYOUT.stack.end());
    assert!(DEFERRED_BUFFER.end() <= IMAGE.base);
    assert!(DEFERRED_BUFFER.base >= LAYOUT.early.base);
    assert!(DEFERRED_BUFFER.end() <= LAYOUT.early.end());
    assert!(DEFERRED_BUFFER.base.is_multiple_of(0x1000));
    assert!(DEFERRED_BUFFER.size.is_multiple_of(0x1000));
};

/// BIOS directory entry 0x61; the PSP may make it up to 256 KiB.
pub const APOB: Region = Region::new(0x0a20_0000, 0x4_0000);

/// Reserved DRAM buffer size for SMU Smart Trace Buffer (STB) spill-to-DRAM
/// (16 MiB, matching stock FW16 4.05 `AmdNbioDxe` and Linux `amd_pmc`).
pub const STB_S2D_SIZE: u64 = 16 * 1024 * 1024;

/// Keep the entire optional trace buffer in the hole-free interval that
/// `noncar::dram` found above 1 GiB and below TSEG. Reserving an e820
/// range alone does not guarantee that every byte in it was RAM.
pub(super) const fn stb_s2d_base(tseg_base: u64) -> Option<u64> {
    match tseg_base.checked_sub(STB_S2D_SIZE) {
        Some(base) if base >= crate::noncar::LOW_TOP_FLOOR => Some(base),
        _ => None,
    }
}

impl crate::flow::Soc for Phoenix {
    const TSEG_SIZE: u32 = crate::noncar::TSEG_SIZE;
    const PCIE: Option<fstart_pci::pcie::FabricPolicy> =
        Some(fstart_pci::pcie::FabricPolicy::SERVER);
    fn link_power(
        state: &State,
        port: fstart_pci::PciAddress,
    ) -> Option<fstart_pci::pcie::LinkPower> {
        use fstart_pci::pcie::{Aspm, Latency, LinkPower};
        const MAX: Latency = Latency::ns(1_048_576).unwrap();
        const L1_2: Latency = Latency::ns(1_016_832).unwrap();
        let mpio = &state.late.mpio;
        let binding = mpio
            .ports
            .iter()
            .find(|b| port == fstart_pci::address(0, mpio.bus, b.engine.devfn()));
        // Internal links retain the silicon defaults. A wired port may
        // restrict both ASPM states and substate support at the root.
        Some(LinkPower {
            aspm: binding.map_or(Aspm::L0sL1, |b| b.engine.port.aspm),
            max_latency: Some(MAX),
            l1ss_threshold: binding.is_none_or(|b| b.engine.port.l1ss).then_some(L1_2),
        })
    }

    #[cfg(feature = "media")]
    type Flow = Booted;
    #[cfg(not(feature = "media"))]
    type Flow = ();

    /// The APOB where the PSP's directory puts it, the e820 with the
    /// firmware's DRAM and TSEG reserved, WB DRAM and WP flash, then the
    /// FFS of the layout.
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map(
        hw: &mut crate::soc::Hw<Self>,
        config: &mut Config,
        board: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        _: fstart_driver_amd::ccx::tsc::Tsc,
    ) -> Result<crate::flow::Mapped<Self>, &'static str> {
        if board.discrete_tpm {
            // SAFETY: BSP only; FCH decodes FED4_0xxx to a discrete TPM if present.
            if let Err(what) = crate::tpm::start(None, false) {
                fstart_log::warn!("phoenix: discrete TPM: {}", what);
            }
        }
        let crate::noncar::Dram {
            top_mem,
            top_mem2,
            apob,
            tseg,
            mut e820,
        } = crate::noncar::dram::<Self>(hw, msr, APOB, LAYOUT.early)?;
        fstart_arch::x86::boot::enable_boot_media_rom_cache();
        // SAFETY: the probe only reads aligned EFS words in ROM2 and ROM3.
        let lower =
            lower_page(|address| unsafe { fstart_core::mmio::read32(address as *const u32) })?;
        // SAFETY: `lower` is the mapped lower 16 MiB flash window (ROM2 or ROM3).
        let media = unsafe {
            crate::media::Booted::through(
                Region::new(lower, ROM2.size),
                0,
                fstart_amdfw_format::Profile::for_slot(
                    fstart_amdfw_format::efs::BiosDirectorySlot::PspLevel2,
                ),
            )
        };
        let flash = config.flash;
        let (ffs, store) = flash.windows(lower);
        let nvram = &media.rom[flash.nvram.base as usize..flash.nvram.end() as usize];
        crate::media::mount(e820.entries(), &LAYOUT, ffs).map_err(|error| error.step())?;
        if let Some(stb_base) = stb_s2d_base(tseg.base) {
            crate::media::reserve(&mut e820, stb_base, STB_S2D_SIZE)?;
        }
        let mut options = fstart_options::Report::new();
        let mut level = fstart_log::max_level();
        crate::options::resolve(
            Some(nvram),
            &fstart_log::option::KNOBS,
            &mut level,
            &mut options,
            |_| Ok(()),
        );
        // SAFETY: BSP only, before MP.
        unsafe { fstart_log::set_max_level(level) };
        Ok(crate::flow::Mapped {
            top_mem,
            top_mem2,
            apob,
            tseg: tseg.base,
            e820,
            ffs: ffs.base..ffs.end(),
            nvram: Some(nvram),
            options,
            flow: Booted {
                media,
                ffs,
                nvram: store,
            },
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
        ctx: &crate::flow::Ctx<'_, Self>,
        state: &mut State,
        mp: &fstart_arch::x86::mp::MpHandle,
        booted: &Booted,
    ) -> Result<(), &'static str> {
        late::install_smm(ctx, &mut state.late, mp, booted)
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn tables(
        ctx: &crate::flow::Ctx<'_, Self>,
        silicon: &mut crate::flow::Silicon<Self>,
        pci: &fstart_pci::PciEcam,
        _: &Booted,
        smbios: &crate::acpi::SmbiosIdentity<'_>,
        board: crate::acpi::Board,
    ) -> crate::flow::Tables {
        tables::install(ctx, silicon, &silicon.state.late, pci, smbios, board)
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    #[cfg_attr(
        not(feature = "payload-uefi"),
        expect(unused_mut, reason = "only the UEFI launcher writes to the handoff")
    )]
    fn launch(
        mut handoff: fstart_payload::Handoff<'_>,
        _ctx: &crate::flow::Ctx<'_, Self>,
        _state: &State,
        _booted: &Booted,
        _options: &fstart_options::Report,
    ) -> ! {
        #[cfg(feature = "payload-uefi")]
        {
            let flash_base = _booted.media.rom.as_ptr() as u64;
            let (ffs, nvram) = (_booted.ffs, _booted.nvram);
            // SAFETY: BSP only, running from DRAM; `nvram` and `ffs` lie
            // within the mapped lower-16 MiB flash window at `flash_base`.
            // `Flash` claims `SPI_MISC_CNTRL.HBIOS_OWNS` around each SPI
            // transaction so SMM P2C arbitrates cleanly with CrabEFI.
            let storage = unsafe {
                crate::options::spi_store(&_ctx.hw.fch, _ctx.clock, nvram, ffs, flash_base)
            };
            crate::options::hand_off(&mut handoff, storage, Some(DEFERRED_BUFFER), _options);
        }
        fstart_payload::boot(handoff, ())
    }
}

/// The host data of a board with Phoenix and up to `max_cpus` CPUs: the
/// stage and the FFS, in the flash of the vendor image `--donor` names
/// (Phoenix's blob table), its PSP firmware kept as it is.
#[cfg(feature = "host")]
pub fn host(max_cpus: u16, flash: &Flash) -> crate::host::Host {
    use crate::host::{Host, Image, vendor};
    use crate::soc::Init as _;
    Host {
        name: Phoenix::NAME,
        layout: Layout {
            ffs: Some(flash.windows(ROM2.base).0),
            ..LAYOUT
        }
        .check(),
        max_cpus,
        tseg_size: crate::noncar::TSEG_SIZE.into(),
        release_only: true,
        i2c_input: false,
        image: Image::Vendor(vendor::Image {
            soc: Phoenix::NAME,
            bios_directory: fstart_amdfw_format::efs::BiosDirectorySlot::PspLevel2,
            apob_destination: APOB.base,
            flash_size: FLASH_SIZE,
            // Prefer the top of the part. The composer checks the retained ranges.
            reset_offset: FLASH_SIZE - IMAGE.size as u32,
        }),
        option_store: Some(fstart_image_build::options::OptionStore::Varstore {
            offset: flash.nvram.base as u32,
            size: flash.nvram.size as u32,
        }),
    }
}
