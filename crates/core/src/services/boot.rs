//! Shared Linux boot protocol parameters.

use super::memory_detect::E820Entry;

#[derive(Debug)]
pub struct BootLinuxParams<'a> {
    pub kernel_addr: u64,
    pub dtb_addr: u64,
    /// SBI on RISC-V, BL31 on AArch64; ignored elsewhere.
    pub fw_addr: u64,
    /// x86_64 only.
    pub rsdp_addr: u64,
    pub bootargs: &'a str,
    /// x86_64 only.
    pub e820_entries: &'a [E820Entry],
    /// x86_64 only.
    pub zero_page_addr: u64,
    /// RISC-V only.
    pub hart_id: u64,
    /// x86_64 only.
    pub print_x86_mtrrs: bool,
}

impl<'a> BootLinuxParams<'a> {
    pub const fn new(kernel_addr: u64, dtb_addr: u64) -> Self {
        Self {
            kernel_addr,
            dtb_addr,
            fw_addr: 0,
            rsdp_addr: 0,
            bootargs: "",
            e820_entries: &[],
            zero_page_addr: 0,
            hart_id: 0,
            print_x86_mtrrs: false,
        }
    }
}
