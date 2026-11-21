//! Blocks every sunxi SoC's two stages share: the SRAM bootblock loads the
//! DRAM stage from the BROM's boot medium, the DRAM stage boots the payload
//! from the same medium.

use fstart_core::description::Range;
use fstart_core::handoff::StageHandoff;
use fstart_core::services::{BlockDevice, ServiceError};
use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
use fstart_log::StaticConsole;

/// Bring the UART up and make it the log console.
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

/// Load the DRAM stage from `media` into trained `dram` and leave the
/// handoff at `handoff_addr`. Returns the DRAM stage's entry point.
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

/// Load the DRAM stage from `media` into trained `dram`, leave the handoff
/// at `handoff_addr` and jump to it. The AArch64 bootblock turns its MMU off
/// between [`load_dram_stage`] and [`jump_to_dram_stage`] instead.
#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub(crate) fn enter_dram_stage(
    media: &impl BlockDevice,
    media_base: u64,
    dram: Range,
    load_addr: u64,
    handoff_addr: u64,
) -> Result<core::convert::Infallible, ServiceError> {
    let entry = load_dram_stage(media, media_base, dram, load_addr, handoff_addr)?;
    jump_to_dram_stage(entry, handoff_addr)
}

/// Jump to the DRAM stage [`load_dram_stage`] loaded, passing the handoff.
#[inline(always)]
pub(crate) fn jump_to_dram_stage(entry: u64, handoff_addr: u64) -> ! {
    #[cfg(target_arch = "arm")]
    fstart_arch::armv7::jump_to_with_handoff(entry, handoff_addr as usize);
    #[cfg(target_arch = "aarch64")]
    fstart_arch::aarch64::jump_to_with_handoff(entry, handoff_addr as usize);
    #[cfg(target_arch = "riscv64")]
    fstart_arch::riscv64::jump_to_with_handoff(entry, handoff_addr as usize)
}

/// The bootblock's handoff at `addr`, which must be where the board put it.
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

/// The boot medium the BROM booted from.
#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
pub enum BootMedia<M, S> {
    Mmc(M),
    Spi(S),
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
impl<M, S> BootMedia<M, S> {
    /// Returns `true` when the BROM booted from SD/MMC rather than SPI NOR.
    #[allow(dead_code)]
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

/// The DRAM stage's devices, handed to the payload launcher: the FFS is
/// read from the boot medium, not from a mapped window.
#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
pub struct DramStage<M, S = M> {
    console: &'static Ns16550,
    #[cfg_attr(
        not(any(feature = "payload-linux", feature = "payload-uefi")),
        allow(dead_code)
    )]
    media: M,
    /// Image offset on the boot medium (8 KiB / 128 KiB eGON MMC, 0 SPI).
    #[cfg_attr(
        not(any(feature = "payload-linux", feature = "payload-uefi")),
        allow(dead_code)
    )]
    media_base: u64,
    /// Optional SD/MMC device to expose to UEFI when the BROM booted from SPI NOR
    /// (or when `media` itself is MMC, set `media_is_uefi_disk = true`).
    #[cfg_attr(not(feature = "payload-uefi"), allow(dead_code))]
    extra_sd: Option<S>,
    #[cfg_attr(not(feature = "payload-uefi"), allow(dead_code))]
    media_is_uefi_disk: bool,
    /// Optional SRAM window (e.g. SRAM A2 for BL31) permitted by the loader's
    /// memory policy alongside DRAM.
    #[cfg_attr(
        not(any(feature = "payload-linux", feature = "payload-uefi")),
        allow(dead_code)
    )]
    firmware_window: Option<fstart_stage::boot::MemoryWindow>,
    dram: Range,
    /// The EL3 identity map; the payload turns it off before BL31.
    #[cfg(target_arch = "aarch64")]
    #[cfg_attr(
        not(any(feature = "payload-linux", feature = "payload-uefi")),
        allow(dead_code)
    )]
    mmu: Option<crate::mmu::El3Mmu>,
}

#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
impl<M: BlockDevice, S: BlockDevice> DramStage<M, S> {
    /// Re-open the boot medium and mount the image the bootblock booted.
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

    /// Hand the stage's EL3 identity map to the payload.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn with_mmu(mut self, mmu: crate::mmu::El3Mmu) -> Self {
        self.mmu = Some(mmu);
        self
    }

    /// Expose `media` itself as a UEFI block device (when booted from SD/MMC).
    #[allow(dead_code)]
    pub(crate) fn media_is_uefi_disk(mut self, enabled: bool) -> Self {
        self.media_is_uefi_disk = enabled;
        self
    }

    /// Attach an additional SD/MMC block device for UEFI (e.g. when booted from SPI NOR).
    #[allow(dead_code)]
    pub(crate) fn with_extra_sd(mut self, sd: Option<S>) -> Self {
        self.extra_sd = sd;
        self
    }

    /// Permit loading runtime firmware (e.g. TF-A BL31) into an SRAM window.
    #[allow(dead_code)]
    pub(crate) fn with_firmware_window(mut self, base: u64, size: u64) -> Self {
        self.firmware_window = Some(fstart_stage::boot::MemoryWindow { start: base, size });
        self
    }

    /// Boot the build's payload: Linux/UEFI gets `bootargs` in a device tree
    /// prepared at `fdt_addr`.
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
        #[cfg(not(any(feature = "payload-linux", feature = "payload-uefi")))]
        let _ = (handoff_addr, bootargs, fdt_addr);
        let memory = [fstart_core::services::memory_detect::E820Entry::new(
            self.dram.base,
            self.dram.size,
            fstart_core::services::memory_detect::E820Kind::Ram,
        )];
        let mut description = fstart_payload::Description::new(&memory, Default::default());
        description.console = Some(self.console);
        #[allow(unused_mut)]
        let mut placement = fstart_payload::Placement::default();
        #[cfg(any(feature = "payload-linux", feature = "payload-uefi"))]
        {
            placement.device_tree = fdt_addr;
            placement.bootargs = bootargs;
            if let Some(fw) = self.firmware_window {
                placement.firmware = Range::new(fw.start, fw.size);
            }
        }
        <Selected as fstart_payload::MainstagePayload<Self>>::boot(
            fstart_payload::Handoff::new(description, placement),
            self,
        )
    }
}

#[cfg(all(
    feature = "payload-linux",
    any(target_arch = "arm", target_arch = "aarch64")
))]
type Selected = LinuxPayload;
#[cfg(all(
    feature = "payload-uefi",
    not(feature = "payload-linux"),
    target_arch = "aarch64"
))]
type Selected = UefiPayload;
#[cfg(all(
    not(feature = "payload-linux"),
    not(all(feature = "payload-uefi", target_arch = "aarch64")),
    any(target_arch = "arm", target_arch = "aarch64")
))]
type Selected = fstart_payload::HaltPayload;

/// Linux from the boot medium: verify the FFS, load the kernel (and BL31 on
/// AArch64) and the device tree, then jump.
#[cfg(all(
    feature = "payload-linux",
    any(target_arch = "arm", target_arch = "aarch64")
))]
pub struct LinuxPayload;

#[cfg(all(
    feature = "payload-linux",
    any(target_arch = "arm", target_arch = "aarch64")
))]
impl<M: BlockDevice, S: BlockDevice> fstart_payload::MainstagePayload<DramStage<M, S>>
    for LinuxPayload
{
    fn boot(handoff: fstart_payload::Handoff<'_>, stage: DramStage<M, S>) -> ! {
        use fstart_stage::step;
        let placement = handoff.placement;
        let media = &stage.media;
        let mut boot = fstart_stage::fixed_helpers::BlockDeviceLinuxBoot::new(stage.media_base, 0);
        step(crate::messages::LINUX_FIRST_STEP, || {
            boot.mount(
                media,
                fstart_stage::anchor::image_size(),
                fstart_stage::locator_bytes(),
            )
        });
        step("FFS verify", || boot.verify(media));
        #[cfg(target_arch = "aarch64")]
        step("BL31 load", || boot.load_firmware(media));
        step("kernel load", || boot.load_kernel(media));
        step("FDT load", || boot.load_fdt(media));
        if placement.device_tree != 0 {
            step("FDT prepare", || {
                boot.prepare_fdt(
                    placement.device_tree,
                    placement.bootargs,
                    stage.dram.base,
                    stage.dram.size,
                )
            });
        }
        let params = boot.boot_params(placement.bootargs);
        #[cfg(target_arch = "arm")]
        fstart_arch::armv7::boot_linux(&params);
        #[cfg(target_arch = "aarch64")]
        {
            if let Some(mmu) = stage.mmu {
                // SAFETY: only the jump to BL31 follows.
                let _ = unsafe { mmu.disable() };
            }
            fstart_arch::aarch64::boot_linux(&params);
        }
    }
}

/// AArch64 UEFI (CrabEFI) from the boot medium: load BL31 and the Linux FDT
/// from FFS, initialize EL3 via BL31, and enter CrabEFI with the FDT installed
/// in UEFI configuration tables and the SD card exposed as an EFI block device.
#[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
pub struct UefiPayload;

#[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
impl<M: BlockDevice, S: BlockDevice> fstart_payload::MainstagePayload<DramStage<M, S>>
    for UefiPayload
{
    fn boot(handoff: fstart_payload::Handoff<'_>, stage: DramStage<M, S>) -> ! {
        use fstart_payload::crabefi::{
            BlockDevice as EfiBlockDevice, BlockDeviceAdapter, FramebufferConfig, MemoryRegion,
            MemoryType, UefiLaunchConfig, launch_flat_uefi,
        };
        use fstart_stage::fixed_helpers::BlockDeviceUefiBoot;
        use fstart_stage::step;

        let (description, placement) = (handoff.description, handoff.placement);
        let media = &stage.media;
        let mut boot = BlockDeviceUefiBoot::new(stage.media_base, 0);
        step(crate::messages::LINUX_FIRST_STEP, || {
            boot.mount(
                media,
                fstart_stage::anchor::image_size(),
                fstart_stage::locator_bytes(),
            )
        });
        step("FFS verify", || boot.verify(media));
        step("BL31 load", || boot.load_firmware(media));
        step("FDT load", || boot.load_fdt(media));
        if placement.device_tree != 0 {
            step("FDT prepare", || {
                boot.prepare_fdt(
                    placement.device_tree,
                    placement.bootargs,
                    stage.dram.base,
                    stage.dram.size,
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
        let fb_base =
            (stage.dram.base + stage.dram.size).saturating_sub(FB_WINDOW_SIZE) & !0x1f_ffff;

        let Some(mmu) = stage.mmu else {
            fstart_log::error!("sunxi uefi: no EL3 identity map to hand over");
            fstart_arch::aarch64::halt();
        };
        // SAFETY: until the EL2 map is on, only aligned, non-exclusive
        // accesses run: BL31's parameters and the resume context.
        let tables = unsafe { mmu.disable() };
        fstart_arch::aarch64::boot_bl31_and_resume(entry, boot.fdt_addr());
        // Stays alive through `launch_flat_uefi`, which never returns.
        let Ok(_mmu) =
            crate::mmu::enable_el2(tables, stage.dram, Range::new(fb_base, FB_WINDOW_SIZE))
        else {
            // No Normal memory for the log's atomics: halt silently.
            fstart_arch::aarch64::halt();
        };
        fstart_log::info!("sunxi uefi: BL31 returned at EL2, initializing USB + HDMI");

        fstart_driver_sunxi::usb_phy::init_h3_host_ports();
        let mut peripherals = handoff.peripherals;
        for &base in &fstart_driver_sunxi::usb_phy::H3_EHCI_BASES {
            peripherals.push(fstart_payload::crabefi::peripheral::Peripheral::Mmio(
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
        let framebuffer = fb_info.map(|info| FramebufferConfig {
            physical_address: info.base_addr,
            width: info.width,
            height: info.height,
            stride: info.stride,
            bits_per_pixel: info.bits_per_pixel,
            red_mask_pos: info.red_pos,
            red_mask_size: info.red_size,
            green_mask_pos: info.green_pos,
            green_mask_size: info.green_size,
            blue_mask_pos: info.blue_pos,
            blue_mask_size: info.blue_size,
        });
        let fb_reservation = [MemoryRegion {
            base: fb_base,
            size: FB_WINDOW_SIZE,
            region_type: MemoryType::Reserved,
        }];
        let static_entries: &[MemoryRegion] = if framebuffer.is_some() {
            &fb_reservation
        } else {
            &[]
        };

        fstart_log::info!("sunxi uefi: launching CrabEFI");

        let sd_ref: Option<&dyn BlockDevice> = if let Some(ref sd) = stage.extra_sd {
            Some(sd)
        } else if stage.media_is_uefi_disk {
            Some(&stage.media)
        } else {
            None
        };
        let mut sd_adapter =
            sd_ref.map(|dev| BlockDeviceAdapter::new(dev, "Allwinner MMC0 (SD)", true, true));
        let mut block_devices: [&mut dyn EfiBlockDevice; 1];
        let block_slice: &mut [&mut dyn EfiBlockDevice] = if let Some(ref mut adapter) = sd_adapter
        {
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
                peripherals,
                framebuffer,
                acpi_rsdp: None,
                acpi_log: None,
                smbios: None,
                fdt,
                ecam_regions: &[],
                variable_storage: handoff
                    .variable_storage
                    .map(|s| s as &mut dyn fstart_payload::crabefi::StorageBackend),
                deferred_buffer: handoff.deferred_buffer,
                runtime_reset: handoff.runtime_reset,
                settings: handoff.settings,
                boot_policy: handoff.boot_policy,
                capsule_backend: handoff.capsule_backend,
            },
            static_entries,
            stage.dram.base,
            stage.dram.size,
            fdt_reservation,
        )
    }
}
