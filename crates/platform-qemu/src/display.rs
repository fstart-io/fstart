//! QEMU `bochs-display` MMIO init (DISPI at BAR2+0x500, VGA at BAR2+0x400).
//! `-vga std` (class `0x0300`, no MMIO BAR) is not supported.

use fstart_core::mmio::{read16, write8, write16};
use fstart_core::services::device::DeviceError;
use fstart_core::services::framebuffer::{Framebuffer, FramebufferInfo};
use fstart_pci::{EcamDevice, PCI_BAR0, PCI_BAR2, PciAddress, PciEcam};

const VBE_DISPI_INDEX_ID: u16 = 0x0;
const VBE_DISPI_INDEX_XRES: u16 = 0x1;
const VBE_DISPI_INDEX_YRES: u16 = 0x2;
const VBE_DISPI_INDEX_BPP: u16 = 0x3;
const VBE_DISPI_INDEX_ENABLE: u16 = 0x4;
const VBE_DISPI_INDEX_BANK: u16 = 0x5;
const VBE_DISPI_INDEX_VIRT_WIDTH: u16 = 0x6;
const VBE_DISPI_INDEX_VIRT_HEIGHT: u16 = 0x7;
const VBE_DISPI_INDEX_X_OFFSET: u16 = 0x8;
const VBE_DISPI_INDEX_Y_OFFSET: u16 = 0x9;

/// VBE version ID mask: `(id & 0xFFF0) == 0xB0C0`.
const VBE_DISPI_ID_MASK: u16 = 0xFFF0;
const VBE_DISPI_ID_MAGIC: u16 = 0xB0C0;

const VBE_DISPI_ENABLED: u16 = 0x01;
const VBE_DISPI_LFB_ENABLED: u16 = 0x40;

const BOCHS_VID: u16 = 0x1234;
const BOCHS_DID: u16 = 0x1111;

// BAR2 MMIO offsets (bochs-display, non-VGA class 0x0380).
const MMIO_VGA_OFFSET: usize = 0x400;
const MMIO_DISPI_OFFSET: usize = 0x500;

#[derive(Debug, Clone, Copy)]
pub struct BochsDisplayConfig {
    pub width: u16,
    pub height: u16,
}

pub struct BochsDisplay {
    config: BochsDisplayConfig,
    fb_base: u64,
    mmio_base: u64,
}

// SAFETY: MMIO registers are hardware-fixed addresses from PCI BARs.
// The driver is used single-threaded during firmware init.
unsafe impl Send for BochsDisplay {}
unsafe impl Sync for BochsDisplay {}

impl BochsDisplay {
    /// Scan every bus owned by `ecam` for `1234:1111` and construct
    /// the driver from its programmed BARs.
    ///
    /// Returns `None` when no bochs-display device is present.
    /// Returns `Err` when the device is present but unusable
    /// (BARs not allocated).
    pub fn probe(ecam: &PciEcam, config: BochsDisplayConfig) -> Result<Option<Self>, DeviceError> {
        let Some(device) = Self::find_device(ecam)? else {
            return Ok(None);
        };
        let (Some(fb_base), Some(mmio_base)) =
            (device.memory_bar(PCI_BAR0), device.memory_bar(PCI_BAR2))
        else {
            fstart_log::error!("bochs-display: BAR0 or BAR2 not allocated");
            return Err(DeviceError::InitFailed);
        };
        let addr = device.address();
        // Register access casts `mmio_base` to `usize`: reject an
        // unaddressable BAR instead of truncating it silently. Only
        // reachable on 32-bit targets with BAR2 allocated above 4 GiB.
        if mmio_base > usize::MAX as u64 {
            fstart_log::error!("bochs-display: BAR2 above addressable range");
            return Err(DeviceError::InitFailed);
        }
        fstart_log::info!(
            "bochs-display: PCI {:02x}:{:02x}.{}, FB={} MMIO={}",
            addr.bus(),
            addr.device(),
            addr.function(),
            fstart_log::Hex(fb_base),
            fstart_log::Hex(mmio_base),
        );
        Ok(Some(Self {
            config,
            fb_base,
            mmio_base,
        }))
    }

    pub fn init(&mut self) -> Result<(), DeviceError> {
        // SAFETY: BAR2 was allocated from the Q35 MMIO32 window, which the
        // stage identity-maps; valid after PCI init.
        let id = unsafe { self.dispi_read(VBE_DISPI_INDEX_ID) };
        if (id & VBE_DISPI_ID_MASK) != VBE_DISPI_ID_MAGIC {
            fstart_log::error!("bochs-display: VBE DISPI ID mismatch: {:#06x}", id);
            return Err(DeviceError::InitFailed);
        }
        fstart_log::info!("bochs-display: VBE DISPI version {:#06x}", id);

        let w = self.config.width;
        let h = self.config.height;
        // SAFETY: BAR2 was allocated from the Q35 MMIO32 window, which the
        // stage identity-maps; valid after PCI init.
        unsafe {
            self.dispi_write(VBE_DISPI_INDEX_ENABLE, 0);
            self.dispi_write(VBE_DISPI_INDEX_BANK, 0);
            self.dispi_write(VBE_DISPI_INDEX_BPP, 32);
            self.dispi_write(VBE_DISPI_INDEX_XRES, w);
            self.dispi_write(VBE_DISPI_INDEX_YRES, h);
            self.dispi_write(VBE_DISPI_INDEX_VIRT_WIDTH, w);
            self.dispi_write(VBE_DISPI_INDEX_VIRT_HEIGHT, h);
            self.dispi_write(VBE_DISPI_INDEX_X_OFFSET, 0);
            self.dispi_write(VBE_DISPI_INDEX_Y_OFFSET, 0);
            self.dispi_write(
                VBE_DISPI_INDEX_ENABLE,
                VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED,
            );
            // Disable VGA blanking via MMIO VGA attribute register.
            self.vga_write(0, 0x20);
        }

        fstart_log::info!(
            "bochs-display: {}x{} @ 32bpp, stride={} bytes",
            w,
            h,
            (w as u32) * 4,
        );
        Ok(())
    }

    pub fn probe_and_init(
        ecam: &PciEcam,
        config: BochsDisplayConfig,
    ) -> Result<Option<FramebufferInfo>, DeviceError> {
        let Some(mut display) = Self::probe(ecam, config)? else {
            return Ok(None);
        };
        display.init()?;
        Ok(Some(display.info()))
    }

    fn find_device(ecam: &PciEcam) -> Result<Option<EcamDevice>, DeviceError> {
        for bus in ecam.bus_start()..=ecam.bus_end() {
            for dev in 0..32u8 {
                // Invalid mappings are errors, not absent hardware.
                let f0 = ecam
                    .device(PciAddress::new(0, bus, dev, 0))
                    .ok_or(DeviceError::InitFailed)?;
                if !f0.is_present() {
                    continue;
                }
                for func in 0..8u8 {
                    let device = ecam
                        .device(PciAddress::new(0, bus, dev, func))
                        .ok_or(DeviceError::InitFailed)?;
                    if device.vendor_id() == BOCHS_VID && device.device_id() == BOCHS_DID {
                        return Ok(Some(device));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Write a 16-bit VBE DISPI register via MMIO.
    ///
    /// # Safety
    /// `mmio_base` must be a mapped MMIO region: the Q35 stage identity-maps
    /// the enumerated MMIO32 window it was allocated from (`probe` rejects
    /// an unaddressable BAR outright).
    unsafe fn dispi_write(&self, index: u16, val: u16) {
        let addr = self.mmio_base as usize + MMIO_DISPI_OFFSET + (index as usize) * 2;
        unsafe { write16(addr as *mut u16, val) };
    }

    /// Read a 16-bit VBE DISPI register via MMIO.
    ///
    /// # Safety
    /// `mmio_base` must be a mapped MMIO region: the Q35 stage identity-maps
    /// the enumerated MMIO32 window it was allocated from (`probe` rejects
    /// an unaddressable BAR outright).
    unsafe fn dispi_read(&self, index: u16) -> u16 {
        let addr = self.mmio_base as usize + MMIO_DISPI_OFFSET + (index as usize) * 2;
        unsafe { read16(addr as *const u16) }
    }

    /// Write an 8-bit VGA register via MMIO.
    ///
    /// # Safety
    /// `mmio_base` must be a mapped MMIO region: the Q35 stage identity-maps
    /// the enumerated MMIO32 window it was allocated from (`probe` rejects
    /// an unaddressable BAR outright).
    unsafe fn vga_write(&self, index: usize, val: u8) {
        let addr = self.mmio_base as usize + MMIO_VGA_OFFSET + index;
        unsafe { write8(addr as *mut u8, val) };
    }
}

impl Framebuffer for BochsDisplay {
    fn info(&self) -> FramebufferInfo {
        FramebufferInfo {
            base_addr: self.fb_base,
            width: self.config.width as u32,
            height: self.config.height as u32,
            stride: self.config.width as u32, // pixels per scanline
            bits_per_pixel: 32,
            // XRGB8888 (bochs VBE native format):
            // byte order [B, G, R, X] in memory = blue at bit 0.
            red_pos: 16,
            red_size: 8,
            green_pos: 8,
            green_size: 8,
            blue_pos: 0,
            blue_size: 8,
        }
    }
}
