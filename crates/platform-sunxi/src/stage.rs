use crate::facts::{SunxiBoard, SunxiBoardSpec, SunxiSocMarker};
use fstart_core::description::Range;
use fstart_core::handoff::StageHandoff;
#[cfg(any(feature = "payload-linux", feature = "payload-uefi"))]
use fstart_core::services::BlockDeviceMedia;
use fstart_core::services::{BlockDevice, ServiceError};
use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
use fstart_log::StaticConsole;

/// Per-SoC hardware hooks driving the shared sunxi bootblock and mainstage.
///
/// Static dispatch with `#[inline(always)]` preserves constant folding of the
/// board's [`SunxiBoard::CONFIG`] inside the 32 KiB SRAM SPL budget.
pub trait SunxiSocOps: SunxiSocMarker {
    const NAME: &'static str;
    type Media: BlockDevice + 'static;

    fn init_clocks(hw: &'static Self::Hw) -> Result<(), ServiceError>;
    fn init_dram(hw: &'static Self::Hw) -> Result<Range, ServiceError>;
    fn open_boot_media(hw: &'static Self::Hw) -> Result<(Self::Media, u64), ServiceError>;

    /// Finish the DRAM stage after handoff validation and console bring-up.
    fn launch_main_stage(
        spec: &'static SunxiBoardSpec<Self::Hw>,
        console: &'static Ns16550,
        handoff: StageHandoff,
        #[cfg(target_arch = "aarch64")] mmu: crate::mmu::El3Mmu,
    ) -> !;
}

/// Shared sunxi SRAM bootblock: clocks, console, DRAM, boot medium, then
/// jump to the DRAM mainstage. Boards have no work here; their bootblock
/// `main` calls `fstart_platform_sunxi::bootblock::<Board>(&CONSOLE, console())`.
#[inline(always)]
pub fn bootblock<B: SunxiBoard>(slot: &'static StaticConsole<Ns16550>, console: Ns16550Config) -> !
where
    B::Soc: SunxiSocOps,
{
    let Err(error) = run_bootblock::<B::Soc>(&B::CONFIG.spec, slot, console);
    fstart_log::error!("{} bootblock failed: {}", B::Soc::NAME, error as u8);
    fstart_arch::halt()
}

#[inline(always)]
fn run_bootblock<S: SunxiSocOps>(
    spec: &'static SunxiBoardSpec<S::Hw>,
    slot: &'static StaticConsole<Ns16550>,
    console: Ns16550Config,
) -> Result<core::convert::Infallible, ServiceError> {
    let layout = S::SOC.layout();
    #[cfg(target_arch = "aarch64")]
    let Ok(mmu) = crate::mmu::enable_bootblock() else {
        fstart_arch::halt()
    };
    fstart_stage::anchor::initial_stage();
    S::init_clocks(&spec.hw)?;
    crate::stage::console(slot, console)?;
    fstart_log::info!("{} bootblock: entered", S::NAME);
    let dram = S::init_dram(&spec.hw)?;
    #[cfg(target_arch = "aarch64")]
    let Ok(mmu) = crate::mmu::bootblock_dram_trained(mmu, dram) else {
        fstart_arch::halt()
    };
    // Narrow to u32 (sunxi DRAM is at most 2 GiB = 2048 MiB) so ufmt does not
    // pull 64-bit division into the 32 KiB ARMv7 SPL.
    fstart_log::info!(
        "{} bootblock: {} MiB DRAM",
        S::NAME,
        (dram.size >> 20) as u32
    );
    let (media, media_base) = S::open_boot_media(&spec.hw)?;
    let entry = load_dram_stage(
        &media,
        media_base,
        dram,
        layout.mainstage_load_addr,
        layout.handoff_addr,
    )?;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: only the jump to the DRAM stage follows.
    let _ = unsafe { mmu.disable() };
    jump_to_dram_stage(entry, layout.handoff_addr)
}

/// Shared sunxi DRAM stage: validate handoff, bring up console, then hand off
/// to the SoC's payload launcher.
pub fn main_stage<B: SunxiBoard>(
    slot: &'static StaticConsole<Ns16550>,
    console: Ns16550Config,
    handoff_addr: usize,
) -> !
where
    B::Soc: SunxiSocOps,
{
    let layout = B::Soc::SOC.layout();
    #[cfg(target_arch = "aarch64")]
    let Ok(mmu) = crate::mmu::enable_dram_stage() else {
        fstart_arch::halt()
    };
    let Ok(console) = crate::stage::console(slot, console) else {
        fstart_arch::halt()
    };
    let handoff = handoff(handoff_addr, layout.handoff_addr);
    B::Soc::launch_main_stage(
        &B::CONFIG.spec,
        console,
        handoff,
        #[cfg(target_arch = "aarch64")]
        mmu,
    )
}

/// Shared ARMv7/AArch64 DRAM stage payload launcher.
#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
pub(crate) fn launch_arm_main_stage<S, M, Sp>(
    spec: &'static SunxiBoardSpec<S::Hw>,
    console: &'static Ns16550,
    handoff: StageHandoff,
    open_extra_sd: impl FnOnce() -> Option<M>,
    #[cfg(target_arch = "aarch64")] mut mmu: crate::mmu::El3Mmu,
) -> !
where
    S: SunxiSocOps<Media = BootMedia<M, Sp>>,
    M: BlockDevice + 'static,
    Sp: BlockDevice + 'static,
{
    let layout = S::SOC.layout();
    #[cfg(target_arch = "aarch64")]
    if crate::mmu::dram_stage_sized(
        &mut mmu,
        Range::new(layout.dram_base, handoff.dram_size.get()),
    )
    .is_err()
    {
        fstart_stage::fail("sunxi DRAM map")
    }
    let Ok((media, media_base)) = S::open_boot_media(&spec.hw) else {
        fstart_stage::fail("sunxi boot media")
    };
    let is_mmc = media.is_mmc();
    let extra_sd = if !is_mmc && cfg!(feature = "payload-uefi") {
        open_extra_sd()
    } else {
        None
    };
    let stage = DramStage::<BootMedia<M, Sp>, M>::new(
        S::NAME,
        console,
        media,
        media_base,
        &handoff,
        layout.dram_base,
    )
    .media_is_uefi_disk(is_mmc)
    .with_extra_sd(extra_sd);
    #[cfg(target_arch = "aarch64")]
    let stage = stage
        .with_firmware_window(crate::mmu::BL31_WINDOW.base, crate::mmu::BL31_WINDOW.size)
        .with_mmu(mmu);
    stage.boot(layout.handoff_addr, spec.bootargs, spec.dtb_addr)
}
// Inlined into the board's `main` so its constant console config folds:
// the SRAM budget has no room for a runtime 64-bit baud divisor.
#[inline(always)]
pub(crate) fn console(
    slot: &'static StaticConsole<Ns16550>,
    config: Ns16550Config,
) -> Result<&'static Ns16550, ServiceError> {
    let mut console = Ns16550::new(config).map_err(|_| ServiceError::HardwareError)?;
    console.init().map_err(|_| ServiceError::HardwareError)?;
    Ok(slot.install(console))
}

#[inline(always)]
pub(crate) fn load_dram_stage(
    media: &impl BlockDevice,
    media_base: u64,
    dram: Range,
    load_addr: u64,
    handoff_addr: u64,
) -> Result<u64, ServiceError> {
    let entry = crate::boot::load_mainstage(media, media_base, dram, load_addr, handoff_addr)?;
    // SAFETY: `load_mainstage` checked the handoff buffer lies in the
    // trained DRAM and kept it out of the DRAM stage's load window.
    unsafe { fstart_stage::next_stage::write_handoff(dram.size, handoff_addr) }
        .map_err(|_| ServiceError::HardwareError)?;
    Ok(entry)
}

#[inline(always)]
pub(crate) fn jump_to_dram_stage(entry: u64, handoff_addr: u64) -> ! {
    #[cfg(target_arch = "arm")]
    fstart_arch::armv7::jump_to_with_handoff(entry, handoff_addr as usize);
    #[cfg(target_arch = "aarch64")]
    fstart_arch::aarch64::jump_to_with_handoff(entry, handoff_addr as usize);
    #[cfg(target_arch = "riscv64")]
    fstart_arch::riscv64::jump_to_with_handoff(entry, handoff_addr as usize)
}

pub(crate) fn handoff(addr: usize, expected: u64) -> StageHandoff {
    if addr != expected as usize {
        fstart_arch::halt();
    }
    // SAFETY: the fixed predecessor reserves this configured buffer and
    // validates it against trained DRAM before jumping here.
    match unsafe { fstart_stage::handoff::try_deserialize(addr) } {
        Some(handoff) => handoff,
        None => fstart_arch::halt(),
    }
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
pub enum BootMedia<M, S> {
    Mmc(M),
    Spi(S),
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
impl<M, S> BootMedia<M, S> {
    pub(crate) fn is_mmc(&self) -> bool {
        matches!(self, Self::Mmc(_))
    }
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
impl<M: BlockDevice, S: BlockDevice> BlockDevice for BootMedia<M, S> {
    fn read(&self, offset: u64, buf: &mut [u8]) -> Result<usize, ServiceError> {
        match self {
            Self::Mmc(mmc) => mmc.read(offset, buf),
            Self::Spi(flash) => flash.read(offset, buf),
        }
    }

    fn write(&self, offset: u64, buf: &[u8]) -> Result<usize, ServiceError> {
        match self {
            Self::Mmc(mmc) => mmc.write(offset, buf),
            Self::Spi(flash) => flash.write(offset, buf),
        }
    }

    fn size(&self) -> u64 {
        match self {
            Self::Mmc(mmc) => mmc.size(),
            Self::Spi(flash) => flash.size(),
        }
    }

    fn block_size(&self) -> u32 {
        match self {
            Self::Mmc(mmc) => mmc.block_size(),
            Self::Spi(flash) => flash.block_size(),
        }
    }
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
pub struct DramStage<M, S = M> {
    console: &'static Ns16550,
    #[cfg_attr(
        not(any(feature = "payload-linux", feature = "payload-uefi")),
        expect(
            dead_code,
            reason = "only a stage with a payload mounts the boot medium"
        )
    )]
    media: M,
    /// Image offset on the boot medium (8 KiB / 128 KiB eGON MMC, 0 SPI).
    #[cfg_attr(
        not(any(feature = "payload-linux", feature = "payload-uefi")),
        expect(
            dead_code,
            reason = "only a stage with a payload mounts the boot medium"
        )
    )]
    media_base: u64,
    /// Optional SD/MMC device to expose to UEFI when the BROM booted from SPI NOR
    /// (or when `media` itself is MMC, set `media_is_uefi_disk = true`).
    extra_sd: Option<S>,
    media_is_uefi_disk: bool,
    /// Optional SRAM window (e.g. SRAM A2 for BL31) permitted by the loader's
    /// memory policy alongside DRAM.
    firmware_window: Option<fstart_stage::boot::MemoryWindow>,
    dram: Range,
    /// The EL3 identity map; the payload turns it off before BL31.
    #[cfg(target_arch = "aarch64")]
    mmu: Option<crate::mmu::El3Mmu>,
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
impl<M: BlockDevice + 'static, S: BlockDevice> DramStage<M, S> {
    pub(crate) fn new(
        soc: &str,
        console: &'static Ns16550,
        media: M,
        media_base: u64,
        handoff: &StageHandoff,
        dram_base: u64,
    ) -> Self {
        if crate::boot::install_mainstage_locator(&media, media_base, handoff).is_err() {
            fstart_arch::halt();
        }
        let dram = Range::new(dram_base, handoff.dram_size.get());
        fstart_log::info!(
            "{} mainstage: {} {}",
            soc,
            dram.size >> 20,
            crate::messages::MIB_DRAM
        );
        Self {
            console,
            media,
            media_base,
            extra_sd: None,
            media_is_uefi_disk: false,
            firmware_window: None,
            dram,
            #[cfg(target_arch = "aarch64")]
            mmu: None,
        }
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn with_mmu(mut self, mmu: crate::mmu::El3Mmu) -> Self {
        self.mmu = Some(mmu);
        self
    }

    pub(crate) fn media_is_uefi_disk(mut self, enabled: bool) -> Self {
        self.media_is_uefi_disk = enabled;
        self
    }

    pub(crate) fn with_extra_sd(mut self, sd: Option<S>) -> Self {
        self.extra_sd = sd;
        self
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn with_firmware_window(mut self, base: u64, size: u64) -> Self {
        self.firmware_window = Some(fstart_stage::boot::MemoryWindow { start: base, size });
        self
    }

    pub(crate) fn boot(self, handoff_addr: u64, bootargs: &'static str, fdt_addr: u64) -> ! {
        #[cfg(any(feature = "payload-linux", feature = "payload-uefi"))]
        if crate::boot::install_mainstage_policy(
            self.dram.base,
            self.dram.size,
            handoff_addr,
            fdt_addr,
            self.firmware_window,
        )
        .is_err()
        {
            fstart_log::error!("sunxi: {}", crate::messages::INVALID_MEMORY_POLICY);
            fstart_arch::halt();
        }
        // The mount keeps the medium for the rest of the stage.
        #[cfg(any(feature = "payload-linux", feature = "payload-uefi"))]
        let media: &'static M = alloc::boxed::Box::leak(alloc::boxed::Box::new(self.media));
        #[cfg(any(feature = "payload-linux", feature = "payload-uefi"))]
        fstart_stage::step(crate::messages::LINUX_FIRST_STEP, || {
            let image_size = fstart_stage::anchor::image_size();
            BlockDeviceMedia::new(media, self.media_base, image_size)
                .ok_or(ServiceError::InvalidParam)
                .and_then(fstart_stage::ffs::mount)
        });
        #[cfg(not(any(feature = "payload-linux", feature = "payload-uefi")))]
        let _ = (handoff_addr, bootargs, fdt_addr, self.firmware_window);
        let memory = [fstart_core::services::memory_detect::E820Entry::new(
            self.dram.base,
            self.dram.size,
            fstart_core::services::memory_detect::E820Kind::Ram,
        )];
        let mut description = fstart_payload::Description::new(&memory, Default::default());
        description.console = Some(self.console);
        let placement = cfg_select! {
            any(feature = "payload-linux", feature = "payload-uefi") => {
                fstart_payload::Placement {
                    device_tree: fdt_addr,
                    bootargs,
                    firmware: self
                        .firmware_window
                        .map(|fw| Range::new(fw.start, fw.size))
                        .unwrap_or_default(),
                    ..Default::default()
                }
            }
            _ => fstart_payload::Placement::default(),
        };
        let handoff = fstart_payload::Handoff::new(description, placement);
        cfg_select! {
            all(feature = "payload-linux", target_arch = "aarch64") => {
                boot_linux(handoff, self.dram, self.mmu)
            }
            feature = "payload-linux" => boot_linux(handoff, self.dram),
            all(feature = "payload-uefi", target_arch = "aarch64") => {
                let sd: Option<&dyn BlockDevice> = match &self.extra_sd {
                    Some(sd) => Some(sd),
                    None if self.media_is_uefi_disk => Some(media),
                    None => None,
                };
                boot_uefi(handoff, self.dram, self.mmu, sd)
            }
            _ => fstart_payload::HaltPayload::boot(handoff),
        }
    }
}

#[cfg(all(
    feature = "payload-linux",
    any(target_arch = "arm", target_arch = "aarch64")
))]
fn boot_linux(
    handoff: fstart_payload::Handoff<'_>,
    dram: Range,
    #[cfg(target_arch = "aarch64")] mmu: Option<crate::mmu::El3Mmu>,
) -> ! {
    use fstart_stage::step;
    let placement = handoff.placement;
    let mut boot = fstart_stage::fixed_helpers::PayloadBoot::new(0);
    #[cfg(target_arch = "aarch64")]
    step("BL31 load", || boot.load_firmware());
    step("kernel load", || boot.load_kernel());
    step("FDT load", || boot.load_fdt(placement.device_tree));
    if placement.device_tree != 0 {
        step("FDT prepare", || {
            boot.prepare_fdt(
                placement.device_tree,
                placement.bootargs,
                dram.base,
                dram.size,
            )
        });
    }
    let params = boot.boot_params(placement.bootargs);
    #[cfg(target_arch = "arm")]
    fstart_arch::armv7::boot_linux(&params);
    #[cfg(target_arch = "aarch64")]
    {
        if let Some(mmu) = mmu {
            // SAFETY: only the jump to BL31 follows.
            let _ = unsafe { mmu.disable() };
        }
        fstart_arch::aarch64::boot_linux(&params);
    }
}

#[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
fn boot_uefi(
    handoff: fstart_payload::Handoff<'_>,
    dram: Range,
    mmu: Option<crate::mmu::El3Mmu>,
    sd: Option<&dyn BlockDevice>,
) -> ! {
    use fstart_payload::crabefi::{
        BlockDevice as EfiBlockDevice, BlockDeviceAdapter, MemoryRegion, MemoryType,
        UefiLaunchConfig, launch_flat_uefi,
    };
    use fstart_stage::fixed_helpers::PayloadBoot;
    use fstart_stage::step;

    let (description, placement) = (handoff.description, handoff.placement);
    let mut boot = PayloadBoot::new(0);
    step("BL31 load", || boot.load_firmware());
    step("FDT load", || boot.load_fdt(placement.device_tree));
    if placement.device_tree != 0 {
        step("FDT prepare", || {
            boot.prepare_fdt(
                placement.device_tree,
                placement.bootargs,
                dram.base,
                dram.size,
            )
        });
    }
    let Ok(entry) = boot.checked_firmware_entry(placement.firmware.base) else {
        fstart_log::error!("sunxi uefi: configured BL31 entry was not verified");
        fstart_arch::aarch64::halt();
    };

    // Reserve a 2 MiB-aligned 16 MiB window at the top of DRAM for the
    // HDMI linear framebuffer (mapped Normal Non-Cacheable for DE2 DMA).
    const FB_WINDOW_SIZE: u64 = 16 * 1024 * 1024;
    let fb_base = (dram.base + dram.size).saturating_sub(FB_WINDOW_SIZE) & !0x1f_ffff;

    let Some(mmu) = mmu else {
        fstart_log::error!("sunxi uefi: no EL3 identity map to hand over");
        fstart_arch::aarch64::halt();
    };
    // SAFETY: until the EL2 map is on, only aligned, non-exclusive
    // accesses run: BL31's parameters and the resume context.
    let tables = unsafe { mmu.disable() };
    fstart_arch::aarch64::boot_bl31_and_resume(entry, boot.fdt_addr());
    // Stays alive through `launch_flat_uefi`, which never returns.
    let Ok(_mmu) = crate::mmu::enable_el2(tables, dram, Range::new(fb_base, FB_WINDOW_SIZE)) else {
        // No Normal memory for the log's atomics: halt silently.
        fstart_arch::aarch64::halt();
    };
    fstart_log::info!("sunxi uefi: BL31 returned at EL2, initializing USB + HDMI");

    fstart_driver_sunxi::usb_phy::init_h3_host_ports();
    let mut services = handoff.uefi;
    for &base in &fstart_driver_sunxi::usb_phy::H3_EHCI_BASES {
        services
            .peripherals
            .push(fstart_payload::crabefi::peripheral::Peripheral::Mmio(
                fstart_payload::crabefi::peripheral::MmioPeripheral {
                    ids: alloc::vec![alloc::string::String::from("generic-ehci")],
                    base,
                    size: 0x100,
                },
            ));
    }

    // SAFETY: `fb_base..fb_base + FB_WINDOW_SIZE` is reserved at the top
    // of DRAM and mapped Non-cacheable in the EL2 MMU, and the H3/H5
    // display MMIO blocks are exclusively managed here.
    let fb_info =
        unsafe { fstart_driver_sunxi::hdmi::init_h3_hdmi(fb_base, FB_WINDOW_SIZE as usize) };
    if let Some(info) = fb_info {
        let stride_bytes = info.stride * 4;
        let fb_size = u64::from(stride_bytes) * u64::from(info.height);
        match fstart_stage::fdt_enable_chosen_simple_framebuffer(
            boot.fdt_addr(),
            "framebuffer-hdmi",
            info.base_addr,
            fb_size,
            info.width,
            info.height,
            stride_bytes,
            "x8r8g8b8",
        ) {
            Ok(_) => fstart_log::info!("HDMI: enabled /chosen/framebuffer-hdmi in FDT"),
            Err(_) => fstart_log::warn!("HDMI: could not patch /chosen/framebuffer-hdmi"),
        }
    }
    // SAFETY: FFS loaded and validated the FDT in the dedicated workspace,
    // and any simple-framebuffer patch is now complete before UEFI handoff.
    let fdt = unsafe { boot.fdt_bytes() };
    let fdt_reservation = unsafe { boot.fdt_reservation() };
    let framebuffer = fb_info.map(fstart_payload::machine::framebuffer);
    let fb_reservation = [fstart_payload::machine::region(
        fstart_payload::Range::new(fb_base, FB_WINDOW_SIZE),
        MemoryType::Reserved,
    )];
    let static_entries: &[MemoryRegion] = if framebuffer.is_some() {
        &fb_reservation
    } else {
        &[]
    };

    fstart_log::info!("sunxi uefi: launching CrabEFI");

    let mut sd_adapter =
        sd.map(|dev| BlockDeviceAdapter::new(dev, "Allwinner MMC0 (SD)", true, true));
    let mut block_devices: [&mut dyn EfiBlockDevice; 1];
    let block_slice: &mut [&mut dyn EfiBlockDevice] = if let Some(ref mut adapter) = sd_adapter {
        block_devices = [adapter];
        &mut block_devices[..]
    } else {
        &mut []
    };

    launch_flat_uefi(
        UefiLaunchConfig {
            acpi_s5: description.acpi_s5,
            acpi_devices: &[],
            console: description.console,
            block_devices: block_slice,
            services,
            framebuffer,
            acpi_rsdp: None,
            acpi_log: None,
            smbios: None,
            fdt,
            ecam_regions: &[],
        },
        static_entries,
        dram.base,
        dram.size,
        fdt_reservation,
    )
}
