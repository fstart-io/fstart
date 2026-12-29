use core::sync::atomic::AtomicU64;

pub const HANDLER_CONFIG_CAPACITY: usize = 256;
pub const HANDLER_CONFIG_ALIGNMENT: usize = 16;

#[repr(C)]
#[derive(Debug)]
pub struct SmmRuntime {
    pub smram_base: u64,
    pub smram_size: u64,
    pub num_cpus: u16,
    pub reserved: u16,
    pub stack_size: u32,
    /// Offset from the start of this block.
    pub handler_config_offset: u32,
    pub handler_config_size: u32,
    /// Bits 63:32 = generation, bits 31:0 = owner CPU index + 1 (0 = free).
    pub rendezvous: AtomicU64,
    /// Bits 63:32 = generation, bits 31:0 = parked CPU count (owner included).
    pub parked: AtomicU64,
}

impl SmmRuntime {
    pub const fn new(
        smram_base: u64,
        smram_size: u64,
        num_cpus: u16,
        stack_size: u32,
        handler_config_offset: u32,
        handler_config_size: u32,
    ) -> Self {
        Self {
            smram_base,
            smram_size,
            num_cpus,
            reserved: 0,
            stack_size,
            handler_config_offset,
            handler_config_size,
            rendezvous: AtomicU64::new(0),
            parked: AtomicU64::new(0),
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmmEntryParams {
    pub cpu: u32,
    pub stack_size: u32,
    pub stack_top: u64,
    pub common_entry: u64,
    /// Absolute address of [`SmmRuntime`], or callback arg for the relocation stub.
    pub runtime: u64,
    pub coreboot_module_args: u64,
    pub cr3: u64,
    /// Absolute address where this stub was copied. SMM CS has the full
    /// SMBASE in its hidden base but only a truncated selector, so the 16-bit
    /// entry code cannot derive its own address from `cs << 4`.
    pub entry_base: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CorebootModuleArgs {
    pub cpu: u64,
    pub canary: u64,
}
