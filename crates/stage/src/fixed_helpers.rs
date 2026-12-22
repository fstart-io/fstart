//! Reusable pieces for board-owned handwritten stage flows.

#[cfg(all(test, feature = "bootstrap"))]
#[path = "entry_tests.rs"]
mod entry_tests;

use fstart_core::ffs::FileType;
use fstart_core::services::boot::BootLinuxParams;
use fstart_core::services::memory_detect::E820Entry;
use fstart_core::services::{Measurement, ServiceError};

/// Load one file of the mounted image by type into its packaged load address.
fn load_file(file_type: FileType, measurement: &Measurement<'_>) -> Result<u64, ServiceError> {
    #[cfg(feature = "ffs")]
    {
        crate::ffs::mounted()
            .and_then(|ffs| ffs.load_file(file_type, measurement))
            .ok_or(ServiceError::NotInitialized)
    }

    #[cfg(not(feature = "ffs"))]
    {
        let _ = (file_type, measurement);
        Err(ServiceError::NotSupported)
    }
}

/// A payload being loaded from the mounted FFS: the entries of the files
/// loaded and verified so far, zero before that, and the current device tree.
pub struct PayloadBoot {
    firmware_addr: u64,
    kernel_addr: u64,
    fdt_addr: u64,
}

impl PayloadBoot {
    /// Nothing loaded yet, with an initial device tree or 0.
    #[must_use]
    pub const fn new(fdt_addr: u64) -> Self {
        Self {
            firmware_addr: 0,
            kernel_addr: 0,
            fdt_addr,
        }
    }

    /// Current device tree address to pass to the payload.
    #[must_use]
    pub const fn fdt_addr(&self) -> u64 {
        self.fdt_addr
    }

    /// Patch/copy the device tree for the payload when the FDT backend is
    /// enabled.
    pub fn prepare_fdt(
        &mut self,
        dst_fdt_addr: u64,
        bootargs: &str,
        ram_base: u64,
        ram_size: u64,
    ) -> Result<(), ServiceError> {
        #[cfg(feature = "fdt")]
        {
            crate::fdt_prepare_platform(self.fdt_addr, dst_fdt_addr, bootargs, ram_base, ram_size)?;
            self.fdt_addr = dst_fdt_addr;
            Ok(())
        }

        #[cfg(not(feature = "fdt"))]
        {
            let _ = (dst_fdt_addr, bootargs, ram_base, ram_size);
            Err(ServiceError::NotSupported)
        }
    }

    /// Return the actual verified firmware entry only when it matches trusted
    /// platform configuration. Callers must use this value, not a loaded flag.
    pub fn checked_firmware_entry(&self, expected: u64) -> Result<u64, ServiceError> {
        checked_entry(self.firmware_addr, expected)
    }

    /// Borrow the device tree as bytes when there is a valid one.
    ///
    /// # Safety
    ///
    /// `self.fdt_addr()` must either be zero or point to a readable flattened
    /// device tree that remains valid for the rest of the boot flow.
    #[must_use]
    pub unsafe fn fdt_bytes(&self) -> Option<&'static [u8]> {
        let size = unsafe { fdt_total_size(self.fdt_addr)? };
        // SAFETY: caller guarantees the address is readable for `size` bytes.
        Some(unsafe { core::slice::from_raw_parts(self.fdt_addr as *const u8, size as usize) })
    }

    /// Return a page-aligned FDT reservation for UEFI memory-map construction.
    ///
    /// # Safety
    ///
    /// `self.fdt_addr()` must either be zero or point to a readable flattened
    /// device tree header.
    #[must_use]
    pub unsafe fn fdt_reservation(&self) -> Option<(u64, u64)> {
        let size = unsafe { fdt_total_size(self.fdt_addr)? };
        let start = self.fdt_addr & !0xfff;
        let end = (self.fdt_addr.checked_add(size)?.checked_add(0xfff)?) & !0xfff;
        Some((start, end - start))
    }

    /// Linux boot params from the loaded entries. Unlike
    /// [`Self::checked_boot_params`], this compares them with no configured
    /// address.
    #[must_use]
    pub const fn boot_params<'a>(&self, bootargs: &'a str) -> BootLinuxParams<'a> {
        BootLinuxParams {
            kernel_addr: self.kernel_addr,
            dtb_addr: self.fdt_addr,
            fw_addr: self.firmware_addr,
            rsdp_addr: 0,
            bootargs,
            e820_entries: &[],
            zero_page_addr: 0,
            hart_id: 0,
            print_x86_mtrrs: false,
        }
    }

    /// Load firmware, such as OpenSBI or BL31, from FFS.
    pub fn load_firmware(&mut self) -> Result<(), ServiceError> {
        self.firmware_addr = load_file(FileType::Firmware, &Measurement::NONE)?;
        Ok(())
    }

    /// Load a Linux kernel payload from FFS.
    pub fn load_kernel(&mut self) -> Result<(), ServiceError> {
        self.load_kernel_measured(&Measurement::NONE)
    }

    /// [`Self::load_kernel`], measuring the kernel as `measurement`.
    pub fn load_kernel_measured(
        &mut self,
        measurement: &Measurement<'_>,
    ) -> Result<(), ServiceError> {
        self.kernel_addr = load_file(FileType::Payload, measurement)?;
        Ok(())
    }

    /// Load an override FDT from FFS and make it the current one. The loader
    /// puts it in the registered FDT workspace, not at its packaged address;
    /// `fdt_addr` is where the caller expects that workspace.
    pub fn load_fdt(&mut self, fdt_addr: u64) -> Result<(), ServiceError> {
        let actual = load_file(FileType::Fdt, &Measurement::NONE)?;
        self.fdt_addr = checked_entry(actual, fdt_addr)?;
        Ok(())
    }

    /// Load firmware, such as OpenSBI or BL31, and then the Linux kernel.
    pub fn load_firmware_and_kernel(&mut self) -> Result<(), ServiceError> {
        self.load_firmware()?;
        self.load_kernel()
    }

    /// Return the address the kernel payload was loaded and verified at.
    #[must_use]
    pub const fn kernel_addr(&self) -> u64 {
        self.kernel_addr
    }

    /// Validate trusted configured destinations against the entries actually
    /// loaded and verified. Returned params contain only those actual entries.
    pub fn checked_boot_params<'a>(
        &self,
        kernel_addr: u64,
        firmware_addr: u64,
        hart_id: u64,
        bootargs: &'a str,
    ) -> Result<BootLinuxParams<'a>, ServiceError> {
        let kernel = checked_entry(self.kernel_addr, kernel_addr)?;
        let firmware = if self.firmware_addr == 0 && firmware_addr == 0 {
            0
        } else {
            checked_entry(self.firmware_addr, firmware_addr)?
        };
        Ok(BootLinuxParams {
            kernel_addr: kernel,
            dtb_addr: self.fdt_addr,
            fw_addr: firmware,
            rsdp_addr: 0,
            bootargs,
            e820_entries: &[],
            zero_page_addr: 0,
            hart_id,
            print_x86_mtrrs: false,
        })
    }

    /// Build x86 Linux bzImage boot params, including the zero-page address.
    ///
    /// The returned kernel entry is the one actually loaded and verified from
    /// the FFS: a mismatch against trusted platform configuration is an error,
    /// never a jump to a recomputed address.
    pub fn x86_boot_params<'a>(
        &self,
        kernel_addr: u64,
        zero_page_addr: u64,
        rsdp_addr: u64,
        e820_entries: &'a [E820Entry],
        bootargs: &'a str,
        print_x86_mtrrs: bool,
    ) -> Result<BootLinuxParams<'a>, ServiceError> {
        Ok(BootLinuxParams {
            kernel_addr: checked_entry(self.kernel_addr, kernel_addr)?,
            dtb_addr: 0,
            fw_addr: 0,
            rsdp_addr,
            bootargs,
            e820_entries,
            zero_page_addr,
            hart_id: 0,
            print_x86_mtrrs,
        })
    }
}

fn checked_entry(actual: u64, expected: u64) -> Result<u64, ServiceError> {
    if actual == 0 || actual != expected {
        return Err(ServiceError::InvalidParam);
    }
    Ok(actual)
}

unsafe fn fdt_total_size(fdt_addr: u64) -> Option<u64> {
    const FDT_MAGIC: u32 = 0xd00d_feed;

    if fdt_addr == 0 {
        return None;
    }

    let ptr = fdt_addr as *const u8;
    // SAFETY: caller guarantees that at least the FDT header is readable.
    let magic = unsafe { u32::from_be(core::ptr::read_unaligned(ptr.cast::<u32>())) };
    if magic != FDT_MAGIC {
        return None;
    }

    // SAFETY: caller guarantees that at least the FDT header is readable.
    let total = unsafe { u32::from_be(core::ptr::read_unaligned(ptr.add(4).cast::<u32>())) };
    Some(u64::from(total))
}
