// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD Phoenix and Hawk Point on the flow.
//!
//! [`crate::soc::Init::init_fch`] checks the CPU and its SMU, then come
//! the data fabric's routes to the root complex and the NBIO early init
//! (`fabric`), MPIO, the GPU's DRAM map, the SMU and every thread, then
//! SMM, PCI, the PSP's late commands and the tables to the payload.
//!
//! The composer keeps the vendor's PSP firmware and fits the stage in a
//! free range. Where the PSP puts the stage and the APOB in DRAM, the
//! flash part and the space for the FFS and the variable store on its
//! lower page are the board's ([`Placement`], [`Flash`]): its vendor's
//! image decides them. See `docs/amd-phoenix.md`.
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
const IMAGE_SLOTS: ImageSlots = ImageSlots {
    psp_id: 0xbc0d_0400,
};

/// A command to Phoenix's PSP leaves the flags of its command register as
/// they read.
#[cfg(any(feature = "smm", all(feature = "bundle", target_os = "none")))]
const PSP_FLAGS: fstart_driver_amd::psp::Flags = fstart_driver_amd::psp::Flags::Kept;

/// The flash Phoenix booted from.
#[cfg(feature = "media")]
pub(crate) type Media = crate::media::Booted<ImageSlots>;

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

/// The console on FCH UART `uart`.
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

/// The board's flash part and the space the board selects in its lower
/// page. The composer checks both windows against the donor's retained
/// directories and blobs.
#[derive(Debug, Clone, Copy)]
pub struct Flash {
    size: u32,
    ffs: Region,
    nvram: Region,
}

impl Flash {
    /// A part of `size` bytes, one or two of ROM2's pages, with a
    /// page-relative FFS followed by the sector-aligned variable store.
    #[inline]
    pub const fn new(size: u32, offset: u32, ffs_size: u32, nvram_size: u32) -> Self {
        let ffs = Region::new(offset as u64, ffs_size as u64);
        let nvram = Region::new(ffs.end(), nvram_size as u64);
        assert!(size as u64 == ROM2.size || size as u64 == 2 * ROM2.size);
        assert!(ffs.size >= 64 && nvram.size != 0 && nvram.end() <= ROM2.size);
        assert!(nvram.base.is_multiple_of(0x1000) && nvram.size.is_multiple_of(0x1000));
        Self { size, ffs, nvram }
    }

    /// The size of the part.
    pub const fn size(&self) -> u32 {
        self.size
    }

    /// Resolve both offsets against the same ROM2 or ROM3 mapping.
    pub fn windows(&self, base: u64) -> (Region, Region) {
        let at = |r: Region| Region::new(base + r.base, r.size);
        (at(self.ffs), at(self.nvram))
    }
}

/// Where the board's vendor firmware has the PSP put the stage and the
/// APOB in DRAM: its BIOS directory (entries 62h and 61h) and its ABL
/// decide them, so they are the board's, not the SoC's.
#[derive(Debug, Clone, Copy)]
pub struct Placement {
    /// The stage's layout: the reset image, the firmware's own DRAM below
    /// it and the ROM2 window.
    pub layout: Layout,
    /// Where the PSP writes the APOB.
    pub apob: Region,
}

impl Placement {
    /// The stage's BSS and AP stacks, its heap, its stack and the buffer
    /// for deferred EFI variable writes, in this order below the image.
    const DATA: u64 = 0x10_0000;
    const HEAP: u64 = 0x48_0000;
    const STACK: u64 = 0xc_0000;
    const DEFERRED: u64 = 0x2_0000;
    /// The PSP may make the APOB up to 256 KiB.
    const APOB: u64 = 0x4_0000;

    /// The reset image where the PSP copies it (`image`, which ends on a
    /// 64 KiB boundary) and the APOB at `apob`. The firmware's own DRAM
    /// goes below the image, with 64 KiB for the page tables first.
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

    /// Reserved DRAM buffer for CrabEFI's deferred runtime variable
    /// writes: between the stack and the image.
    pub const fn deferred_buffer(&self) -> Region {
        Region::new(self.layout.stack.end(), Self::DEFERRED)
    }
}

/// Base address of the lower 16 MiB flash page: ROM2 if it holds the EFS at
/// `+0x20000`, otherwise the matching half of ROM3 above 4 GiB.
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

/// The flash copy of the reset image (BIOS directory entry 0x62) for
/// measured boot. The reset image can lie in the upper 16 MiB, outside
/// `media.rom`'s lower-page window, so
/// read it from the linear ROM3 mapping of the whole part (`flash_size`
/// bytes) when ROM3 starts at flash offset 0.
#[cfg(all(feature = "bundle", target_os = "none"))]
pub(super) fn reset_image(media: Media, flash_size: u32) -> Option<&'static [u8]> {
    use fstart_driver_amd::fch::rom3;
    // SAFETY: ROM3 is mapped by the layout's two PDPTs; probe the EFS magic at +0x20000.
    if unsafe { fstart_core::mmio::read32((rom3::BASE + 0x2_0000) as *const u32) }
        == fstart_amdfw_format::efs::SIGNATURE
    {
        // SAFETY: ROM3 decodes the full flash linearly from offset 0.
        let full =
            unsafe { core::slice::from_raw_parts(rom3::BASE as *const u8, flash_size as usize) };
        if let Some(img) = (Media { rom: full, ..media }).reset_image() {
            return Some(img);
        }
    }
    media.reset_image()
}

/// Reserved DRAM buffer size for SMU Smart Trace Buffer (STB) spill-to-DRAM
/// (16 MiB, the size the vendor firmware reserves and the OS's PMC driver
/// expects).
/// Reserved DRAM buffer size and alignment for SMU Smart Trace Buffer (STB)
/// spill-to-DRAM (`SMC_MSG_SetS2dAddr`, message `0x53`).
const STB_S2D_SIZE: u64 = 16 * 1024 * 1024;
const STB_S2D_ALIGN: u64 = 4096;

/// Reserved DRAM buffer size and alignment for SMU tools / `amd_pmc` S0i3
/// telemetry (`SMC_MSG_SET_TOOLS_DRAM_ADDR`, message `0x0e`).
const SMU_TOOLS_SIZE: u64 = 256 * 1024;
const SMU_TOOLS_ALIGN: u64 = 256 * 1024;

/// Reserved DRAM buffers placed below TSEG for SMU DMA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SmuDram {
    pub stb: Option<u64>,
    pub tools: Option<u64>,
}

/// Keep a reserved firmware DMA buffer in the hole-free interval that
/// `noncar::dram` found above 1 GiB and below `top`. Reserving an e820
/// range alone does not guarantee that every byte in it was RAM.
const fn aligned_below(top: u64, size: u64, align: u64) -> Option<u64> {
    match top.checked_sub(size) {
        Some(base) => {
            let aligned = base & !(align - 1);
            if aligned >= crate::noncar::LOW_TOP_FLOOR {
                Some(aligned)
            } else {
                None
            }
        }
        None => None,
    }
}

pub(super) const fn smu_dram(tseg_base: u64) -> SmuDram {
    let stb = aligned_below(tseg_base, STB_S2D_SIZE, STB_S2D_ALIGN);
    let top = match stb {
        Some(base) => base,
        None => tseg_base,
    };
    let tools = aligned_below(top, SMU_TOOLS_SIZE, SMU_TOOLS_ALIGN);
    SmuDram { stb, tools }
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

    /// The APOB where the PSP's directory puts it, the e820 with the
    /// firmware's DRAM and TSEG reserved, WB DRAM and WP flash, then the
    /// FFS of the layout.
    #[cfg(all(feature = "bundle", target_os = "none"))]
    fn map(
        hw: &mut crate::soc::Hw<Self>,
        config: &mut Config,
        _: &crate::board::Facts,
        msr: &fstart_arch::x86::cpu::msr::NativeMsr,
        _: fstart_driver_amd::ccx::tsc::Tsc,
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
        // SAFETY: the probe only reads aligned EFS words in ROM2 and ROM3.
        let lower =
            lower_page(|address| unsafe { fstart_core::mmio::read32(address as *const u32) })?;
        // SAFETY: `lower` is the mapped lower 16 MiB flash window (ROM2 or ROM3).
        let media = unsafe {
            crate::media::Booted::through(
                Region::new(lower, ROM2.size),
                0,
                fstart_amdfw_format::Profile::for_source(
                    fstart_amdfw_format::BiosSource::ImageSlots(IMAGE_SLOTS),
                ),
                IMAGE_SLOTS,
            )
        };
        let flash = config.flash;
        let (ffs, store) = flash.windows(lower);
        let nvram = &media.rom[flash.nvram.base as usize..flash.nvram.end() as usize];
        crate::media::mount(e820.entries(), &config.placement.layout, ffs)
            .map_err(|error| error.step())?;
        let smu_dram = smu_dram(tseg.base);
        if let Some(stb_base) = smu_dram.stb {
            crate::media::reserve(&mut e820, stb_base, STB_S2D_SIZE)?;
        }
        if let Some(tools_base) = smu_dram.tools {
            crate::media::reserve(&mut e820, tools_base, SMU_TOOLS_SIZE)?;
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
    #[inline]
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
                crate::options::spi_store(
                    &_ctx.hw.fch,
                    _ctx.clock,
                    fstart_driver_amd::fch::spi::Sharing::Claimed,
                    nvram,
                    ffs,
                    flash_base,
                )
            };
            let deferred = _ctx.config.placement.deferred_buffer();
            crate::options::hand_off(&mut handoff, storage, Some(deferred), _options);
        }
        fstart_payload::boot(handoff)
    }
}

/// The host data of a board with Phoenix and up to `max_cpus` CPUs: the
/// stage and the FFS where the board's configuration places them, in the
/// flash of the vendor image `--donor` names (Phoenix's blob table), its
/// PSP firmware kept as it is.
#[cfg(feature = "host")]
pub fn host(max_cpus: u16, config: &Config) -> crate::host::Host {
    use crate::host::{Host, Image, vendor};
    use crate::soc::Init as _;
    let (flash, placement) = (&config.flash, &config.placement);
    Host {
        name: Phoenix::NAME,
        layout: Layout {
            ffs: Some(flash.windows(ROM2.base).0),
            ..placement.layout
        }
        .check(),
        max_cpus,
        tseg_size: crate::noncar::TSEG_SIZE.into(),
        release_only: true,
        i2c_input: false,
        image: Image::Vendor(vendor::Image {
            soc: Phoenix::NAME,
            bios_directory: IMAGE_SLOTS.into(),
            apob_destination: placement.apob.base,
            flash_size: flash.size(),
            // Prefer the top of the part. The composer checks the retained ranges.
            reset_offset: flash.size() - placement.layout.image.size as u32,
        }),
        option_store: Some(fstart_image_build::options::OptionStore::Varstore {
            offset: flash.nvram.base as u32,
            size: flash.nvram.size as u32,
        }),
    }
}
