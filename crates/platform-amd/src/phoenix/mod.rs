// SPDX-License-Identifier: MIT OR Apache-2.0
pub mod acpi;
mod chip;
mod cpu;
mod fabric;
mod fch;
mod gfx;
mod init;
pub use init::State;
mod late;
pub mod mpio;
pub mod smm;
#[cfg(all(feature = "bundle", target_os = "none"))]
mod tables;

use chip::NBIO;
pub use chip::{
    Audio, AudioPads, Config, ConsoleUart, ECAM, ECAM_BUSES, FchConfig, I2c, Phoenix, PmProfile,
    Sleep,
};
#[cfg(feature = "media")]
use late::Booted;

use crate::layout::{Layout, Region};
#[cfg(any(feature = "media", feature = "host"))]
use fstart_amdfw_format::ImageSlots;
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};

/// Phoenix and Hawk Point boot through image slots, which their PSP ID
/// selects: the EFS of their flash has no BIOS directory.
#[cfg(any(feature = "media", feature = "host"))]
const IMAGE_SLOTS: ImageSlots = fstart_amdfw_format::Soc::PHOENIX_SLOTS;

#[cfg(any(feature = "smm", all(feature = "bundle", target_os = "none")))]
const PSP_FLAGS: fstart_driver_amd::psp::Flags = fstart_driver_amd::psp::Flags::Kept;

#[cfg(feature = "media")]
pub(crate) type Media = crate::media::Booted<ImageSlots>;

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

pub const fn console(uart: ConsoleUart) -> Ns16550Config {
    Ns16550Config {
        regs: AccessMode::Mmio {
            base: uart.uart().base as u64,
            reg_shift: 2,
            reg_width: 4,
        },
        clock_freq: 48_000_000,
        baud_rate: 115200,
    }
}

/// The 16 MiB of flash ROM2 shows below 4 GiB. Which page of a larger
/// part the PSP leaves there isn't fixed (vendor images run from either),
/// so the stage probes the EFS.
pub(super) const ROM2: Region = Region::new(0xff00_0000, 0x100_0000);

#[derive(Debug, Clone, Copy)]
pub struct Flash {
    size: u32,
    ffs: Region,
    nvram: Region,
}

impl Flash {
    #[inline]
    pub const fn new(size: u32, offset: u32, ffs_size: u32, nvram_size: u32) -> Self {
        let ffs = Region::new(offset as u64, ffs_size as u64);
        let nvram = Region::new(ffs.end(), nvram_size as u64);
        assert!(size as u64 == ROM2.size || size as u64 == 2 * ROM2.size);
        assert!(ffs.size >= 64 && nvram.size != 0 && nvram.end() <= ROM2.size);
        assert!(nvram.base.is_multiple_of(0x1000) && nvram.size.is_multiple_of(0x1000));
        Self { size, ffs, nvram }
    }

    pub const fn size(&self) -> u32 {
        self.size
    }

    /// The lower page has room only for the plain FFS and settings. The
    /// upper page has this common gap between PSP firmware and the reset
    /// image. The composer checks the entire reservation against each donor.
    #[cfg(any(feature = "host", all(feature = "bundle", target_os = "none")))]
    const fn firmware(&self) -> Region {
        if self.size as u64 == ROM2.size {
            self.ffs
        } else {
            Region::new(0x15e_2000, 0x19a_0000 - 0x15e_2000)
        }
    }

    pub fn windows(&self, base: u64) -> (Region, Region) {
        let at = |r: Region| Region::new(base + r.base, r.size);
        (at(self.ffs), at(self.nvram))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub layout: Layout,
    pub apob: Region,
}

impl Placement {
    const DATA: u64 = 0x10_0000;
    // Before the first allocation, also holds the decoded reset image and input.
    const HEAP: u64 = 0x88_0000;
    const STACK: u64 = 0xc_0000;
    const DEFERRED: u64 = 0x2_0000;
    const APOB: u64 = 0x4_0000;

    #[inline]
    pub const fn new(image: Region, apob: u64) -> Self {
        let deferred = (image.base & !0xffff) - Self::DEFERRED;
        let stack = Region::new(deferred - Self::STACK, Self::STACK);
        let heap = Region::new(stack.base - Self::HEAP, Self::HEAP);
        let data = Region::new(heap.base - Self::DATA, Self::DATA);
        let early = data.base - 0x1_0000;
        let layout = Layout {
            early: Region::new(early, image.end() - early),
            page_tables: early,
            // Two: ROM3 ([`fstart_driver_amd::fch::rom3::BASE`]) lies above 512 GiB.
            pdpts: 2,
            data,
            heap,
            stack,
            store: None,
            image,
            flash: ROM2,
            ffs: None,
        }
        .check();
        let apob = Region::new(apob, Self::APOB);
        assert!(layout.early.end() <= crate::noncar::LOW_TOP_FLOOR);
        assert!(apob.end() <= crate::noncar::LOW_TOP_FLOOR && !apob.overlaps(&layout.early));
        Self { layout, apob }
    }

    pub const fn deferred_buffer(&self) -> Region {
        Region::new(self.layout.stack.end(), Self::DEFERRED)
    }
}

#[cfg(any(test, all(feature = "bundle", target_os = "none")))]
fn lower_page(read: impl Fn(u64) -> u32) -> Result<u64, &'static str> {
    use fstart_driver_amd::fch::rom3;
    let has_efs = |base| read(base + 0x2_0000) == fstart_amdfw_format::efs::SIGNATURE;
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
                fstart_amdfw_format::efs::SIGNATURE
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
            fstart_amdfw_format::efs::SIGNATURE
        } else {
            0
        })
        .is_err()
    );
}

/// If ROM2 lacks the EFS it shows the upper page, independent of ROM3's
/// XOR setting. Otherwise the selector is zero and ROM3 linear.
#[cfg(all(feature = "bundle", target_os = "none"))]
fn mapped(lower: u64, extent: Region) -> Option<Region> {
    let page = if extent.base < ROM2.size {
        lower
    } else if lower == ROM2.base {
        fstart_driver_amd::fch::rom3::BASE + ROM2.size
    } else {
        ROM2.base
    };
    let at = extent.base % ROM2.size;
    (extent.size <= ROM2.size - at).then_some(Region::new(page + at, extent.size))
}

/// The composer records the uncompressed reset image as a flash-relative
/// entry. Its BIOS directory is on the lower page even when the image is not.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn reset_image(media: Media, flash_size: u32) -> Option<&'static [u8]> {
    use fstart_amdfw_format::directory::{Address, bios};
    use tock_registers::LocalRegisterCopy;
    let (directory, reset) = media.find(bios::RESET_IMAGE)?;
    if let Ok(bytes) = directory.data(reset) {
        return Some(bytes);
    }
    let source = LocalRegisterCopy::new(reset.source.get());
    let extent = Region::new(reset.location(), reset.size.get().into());
    if !source.matches_all(Address::MODE::Flash)
        || reset.compressed()
        || extent.end() > u64::from(flash_size)
    {
        return None;
    }
    let image = mapped(media.rom.as_ptr() as u64, extent)?;
    // SAFETY: this is a bounded subrange of one permanently mapped page.
    Some(unsafe { image.as_slice() })
}

/// Reserved DRAM buffer sizes below TSEG for SMU DMA: 256 KiB tools /
/// `amd_pmc` S0i3 telemetry (`SMC_MSG_SET_TOOLS_DRAM_ADDR`, message `0x0e`),
/// followed immediately by 16 MiB Smart Trace Buffer spill-to-DRAM
/// (`SMC_MSG_SetS2dAddr`, message `0x53`).
const SMU_TOOLS_SIZE: u64 = 256 * 1024;
const STB_S2D_SIZE: u64 = 16 * 1024 * 1024;
const SMU_DRAM_SIZE: u64 = SMU_TOOLS_SIZE + STB_S2D_SIZE;

/// Base of the contiguous SMU DMA reservation (`tools` at `base`, `stb` at
/// `base + SMU_TOOLS_SIZE`) in the hole-free RAM interval above 1 GiB and
/// below `tseg_base`. `place_tseg` aligns TSEG to its 8 MiB size, so `base`
/// is 256 KiB-aligned.
pub(super) const fn smu_dram_base(tseg_base: u64) -> Option<u64> {
    match tseg_base.checked_sub(SMU_DRAM_SIZE) {
        Some(base) if base >= crate::noncar::LOW_TOP_FLOOR => Some(base),
        _ => None,
    }
}

impl crate::flow::Soc for Phoenix {
    const TSEG_SIZE: u32 = crate::noncar::TSEG_SIZE;
    const PCIE: Option<fstart_pci::pcie::FabricPolicy> =
        Some(fstart_pci::pcie::FabricPolicy::SERVER);
    fn link_power(state: &State, port: fstart_pci::PciAddress) -> fstart_pci::pcie::LinkPower {
        use fstart_pci::pcie::{Aspm, Latency, LinkPower};
        const MAX: Latency = Latency::ns(1_048_576).unwrap();
        let mpio = &state.late.mpio;
        let binding = mpio
            .ports
            .iter()
            .find(|b| port == fstart_pci::address(0, mpio.bus, b.engine.devfn()));
        // Every link may enter L0s and L1. A board's port has L1 substates
        // where the board states its clock request line; the die's own
        // links have them.
        LinkPower {
            aspm: Aspm::L0sL1,
            max_latency: Some(MAX),
            l1_substates: binding.is_none_or(|b| b.engine.port.clock.l1_substates()),
        }
    }

    #[cfg(feature = "media")]
    type Flow = Booted;
    #[cfg(not(feature = "media"))]
    type Flow = ();

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn flash(config: &Config, _: &crate::board::Facts) -> Result<crate::flow::View, &'static str> {
        // SAFETY: the reset entry maps ROM2 and both ROM3 pages.
        let lower =
            lower_page(|address| unsafe { fstart_core::mmio::read32(address as *const u32) })?;
        let slot = config.flash.firmware();
        Ok(crate::flow::View {
            layout: Layout {
                flash: Region::new(lower, ROM2.size),
                ffs: Some(config.flash.windows(lower).0),
                ..config.placement.layout
            },
            area: mapped(lower, slot).ok_or("Phoenix firmware window")?,
            offset: slot.base as u32,
        })
    }

    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map(
        hw: &mut crate::soc::Hw<Self>,
        config: &mut Config,
        board: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        boot: &crate::flow::Boot,
    ) -> Result<crate::flow::Mapped<Self>, &'static str> {
        let crate::noncar::Dram {
            top_mem,
            top_mem2,
            apob,
            tseg,
            mut e820,
        } = crate::noncar::dram::<Self>(
            hw,
            msr,
            config.placement.apob,
            config.placement.layout.early,
        )?;
        fstart_arch::x86::boot::enable_boot_media_rom_cache();
        // SAFETY: the EFS probe identified the mapped lower 16 MiB page.
        let media = unsafe {
            crate::media::Booted::through(
                boot.flash,
                fstart_amdfw_format::Soc::Phoenix.profile(),
                IMAGE_SLOTS,
            )
        };
        let flash = config.flash;
        let (_, store) = flash.windows(boot.flash.base);
        if board.discrete_tpm {
            crate::tpm::start(reset_image(media, flash.size()), false)?;
            boot.measure_root();
        }
        let nvram = &media.rom[flash.nvram.base as usize..flash.nvram.end() as usize];
        crate::media::mount(e820.entries(), &config.placement.layout, boot.ffs())
            .map_err(|error| error.step())?;
        if let Some(base) = smu_dram_base(tseg.base) {
            crate::media::reserve(&mut e820, base, SMU_DRAM_SIZE)?;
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
            nvram: Some(nvram),
            options,
            flow: Booted {
                media,
                nvram: store,
            },
        })
    }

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
    #[inline]
    fn prepare_payload(
        _handoff: &mut fstart_payload::Handoff<'_>,
        ctx: &crate::flow::Ctx<'_, Self>,
        _state: &State,
        _booted: &Booted,
        _options: &fstart_options::Report,
    ) -> Option<crate::flow::Writer> {
        use fstart_driver_amd::fch::spi::Sharing;
        #[cfg(feature = "payload-uefi")]
        {
            let flash_base = ctx.boot.flash.base;
            let efs = Region::new(flash_base + 0x2_0000, 64);
            // SAFETY: BSP only, running from DRAM; nvram and the EFS lie
            // within the mapped lower-16 MiB flash window at `flash_base`.
            // `Flash` claims `SPI_MISC_CNTRL.HBIOS_OWNS` around each SPI
            // transaction so SMM P2C arbitrates cleanly with CrabEFI.
            let storage = unsafe {
                crate::options::spi_store(
                    &ctx.hw.fch,
                    ctx.clock,
                    Sharing::Claimed,
                    _booted.nvram,
                    efs,
                    flash_base,
                )
            };
            let deferred = ctx.config.placement.deferred_buffer();
            _handoff.attach_uefi_options(storage, Some(deferred.into()), Some((_options, None)));
        }
        // SAFETY: as for settings, SMM and the payload arbitrate SPI100.
        unsafe { ctx.boot.writer(&ctx.hw.fch, ctx.clock, Sharing::Claimed) }
    }
}

#[cfg(feature = "host")]
pub fn host(max_cpus: u16, config: &Config) -> crate::host::Host {
    use crate::host::{Host, Image, vendor};
    use crate::soc::Init as _;
    let (flash, placement) = (&config.flash, &config.placement);
    let base = fstart_driver_amd::fch::rom3::BASE;
    let firmware = flash.firmware();
    Host {
        name: Phoenix::NAME,
        max_cpus,
        tseg_size: crate::noncar::TSEG_SIZE.into(),
        release_only: true,
        i2c_input: false,
        image: Image::Vendor(Box::new(vendor::Image {
            layout: Layout {
                ffs: Some(flash.windows(ROM2.base).0),
                ..placement.layout
            }
            .check(),
            soc: Phoenix::NAME,
            bios_directory: IMAGE_SLOTS.into(),
            apob_destination: placement.apob.base,
            flash: Region::new(base, flash.size().into()),
            firmware: Region::new(base + firmware.base, firmware.size),
            // Prefer the top of the part. The composer checks the retained ranges.
            reset_offset: flash.size() - placement.layout.image.size as u32,
        })),
        option_store: Some(fstart_image_build::options::OptionStore::Varstore {
            offset: flash.nvram.base as u32,
            size: flash.nvram.size as u32,
        }),
    }
}
