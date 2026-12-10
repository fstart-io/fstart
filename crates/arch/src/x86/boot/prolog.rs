//! Generic x86_64 split prolog/body boot runtime.
//!
//! Used by stages linked as one ELF with two address ranges:
//! - an RO-only `PROLOG` below 4 GiB (reset vector, 16/32-bit startup,
//!   prolog page-table setup and long-mode switch), and
//! - a 64-bit body entered at `_start_body(handoff_ptr: usize)` in `%rdi`,
//!   linked either at a fixed DRAM address (load-and-jump) or at a 2 MiB-aligned
//!   virtual alias above 4 GiB (XIP-alias).
//!
//! Stages that keep the legacy monolithic reset entry do not reference these
//! sections, so `--gc-sections` drops them with zero size cost.

/// Magic identifying a patched [`PrologConfig`] block in `.prolog.config`.
/// ASCII `"FSTPROLG"`.
pub const PROLOG_CONFIG_MAGIC: u64 = 0x4653_5450_524f_4c47;

/// Assembly-patched prolog configuration block (`_fstart_prolog_config`),
/// placed in the identity-mapped RO prolog below 4 GiB.
///
/// The physical flash address of the body is derived as
/// `region_base + body_offset` rather than stored a second time, so relocating
/// RO's FFS image in flash requires updating only `region_base` (and
/// `region_size` if the window size changes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrologConfig {
    /// Must equal [`PROLOG_CONFIG_MAGIC`].
    pub magic: u64,
    /// Physical flash address of RO's FFS region (4 KiB-aligned, below 4 GiB).
    pub region_base: u64,
    /// Byte length of RO's FFS window in flash (nonzero, 4 KiB-aligned).
    pub region_size: u64,
    /// Byte offset of the body within RO's FFS region (4 KiB-aligned).
    pub body_offset: u64,
    /// Byte length of the body (nonzero).
    pub body_size: u64,
    /// Virtual entry address of the body (DRAM address or XIP alias vaddr).
    pub body_entry: u64,
    /// Reserved 4 KiB-aligned RAM/CAR address for the prolog's initial tables.
    pub tables_base: u64,
}

const _: () = {
    assert!(core::mem::size_of::<PrologConfig>() == 56);
    assert!(core::mem::offset_of!(PrologConfig, magic) == 0x00);
    assert!(core::mem::offset_of!(PrologConfig, region_base) == 0x08);
    assert!(core::mem::offset_of!(PrologConfig, region_size) == 0x10);
    assert!(core::mem::offset_of!(PrologConfig, body_offset) == 0x18);
    assert!(core::mem::offset_of!(PrologConfig, body_size) == 0x20);
    assert!(core::mem::offset_of!(PrologConfig, body_entry) == 0x28);
    assert!(core::mem::offset_of!(PrologConfig, tables_base) == 0x30);
};

#[cfg(target_os = "none")]
unsafe extern "C" {
    static _fstart_prolog_config: [u64; 7];
}

impl PrologConfig {
    /// Check that the block carries [`PROLOG_CONFIG_MAGIC`] and coherent,
    /// non-overflowing bounds.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        let Some(region_end) = self.region_base.checked_add(self.region_size) else {
            return false;
        };
        let Some(body_end) = self.body_offset.checked_add(self.body_size) else {
            return false;
        };
        self.magic == PROLOG_CONFIG_MAGIC
            && self.region_base.is_multiple_of(4096)
            && self.region_size != 0
            && self.region_size.is_multiple_of(4096)
            && region_end <= (1u64 << 32)
            && self.body_offset.is_multiple_of(4096)
            && self.body_size != 0
            && body_end <= self.region_size
            && self.body_entry != 0
            && self.tables_base.is_multiple_of(4096)
            && self.tables_base < (1u64 << 32)
    }

    /// Read and validate the assembly-patched [`PrologConfig`] block from
    /// `_fstart_prolog_config` in the identity-mapped RO prolog.
    #[cfg(target_os = "none")]
    #[must_use]
    pub fn read() -> Option<Self> {
        let base = (&raw const _fstart_prolog_config).cast::<u64>();
        // SAFETY: `_fstart_prolog_config` is a 56-byte, 8-byte-aligned block
        // in the identity-mapped RO prolog below 4 GiB, patched at image
        // assembly. Volatile MMIO reads prevent constant-folding the linked
        // zero placeholder.
        let cfg = unsafe {
            Self {
                magic: fstart_core::mmio::read64(base),
                region_base: fstart_core::mmio::read64(base.add(1)),
                region_size: fstart_core::mmio::read64(base.add(2)),
                body_offset: fstart_core::mmio::read64(base.add(3)),
                body_size: fstart_core::mmio::read64(base.add(4)),
                body_entry: fstart_core::mmio::read64(base.add(5)),
                tables_base: fstart_core::mmio::read64(base.add(6)),
            }
        };
        cfg.is_valid().then_some(cfg)
    }
}

// Single 64-bit entry for a body linked at a fixed DRAM address or an XIP
// alias above 4 GiB. Entered from the RO reset prolog with `%rdi = 0`, or
// from an identity-mapped trampoline with `%rdi = handoff_ptr`.
//
// Sets its own stack, zeroes BSS, copies `.data` (no-op when `_data_load ==
// _data_start`), installs the 64-bit IDT, and calls `fstart_main(handoff)`.
// Because BSS and the stack are reinitialized here, nothing the caller passes
// may live in the body's BSS or stack.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .text.entry.body, \"ax\"",
    ".code64",
    ".global _start_body",
    "_start_body:",
    "movq %rdi, %r12",
    "movb $0x38, %al",
    "outb %al, $0x80",
    "movabs $_stack_top, %rsp",
    "andq $0xfffffffffffffff0, %rsp",
    // Zero BSS (byte-granular).
    "cld",
    "movabs $_bss_start, %rdi",
    "movabs $_bss_end, %rcx",
    "subq %rdi, %rcx",
    "xorl %eax, %eax",
    "rep stosb",
    // Copy .data initializers from _data_load to RAM (skip if already in place).
    "movabs $_data_load, %rsi",
    "movabs $_data_start, %rdi",
    "movabs $_data_end, %rcx",
    "subq %rdi, %rcx",
    "cmpq %rsi, %rdi",
    "je 1f",
    "rep movsb",
    "1:",
    "call _setup_idt",
    "movb $0x39, %al",
    "outb %al, $0x80",
    "movq %r12, %rdi",
    "call fstart_main",
    "2:",
    "hlt",
    "jmp 2b",
    options(att_syntax),
);

// Prolog config header (56 bytes, 7 x u64), placed in PROLOG and patched at
// image assembly time.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.config, \"a\"",
    ".align 8",
    ".global _fstart_prolog_config",
    "_fstart_prolog_config:",
    ".quad 0", // +0x00 magic
    ".quad 0", // +0x08 region_base
    ".quad 0", // +0x10 region_size
    ".quad 0", // +0x18 body_offset
    ".quad 0", // +0x20 body_size
    ".quad 0", // +0x28 body_entry
    ".quad 0", // +0x30 tables_base
    options(att_syntax),
);

// Shared 32-to-64-bit long-mode switch in PROLOG.
// In:  %edi = physical address of the PML4 built by the active prolog routine.
// Out: never returns; enters `body_entry` in 64-bit long mode with `%rdi = 0`.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.text.enter64, \"ax\"",
    ".code32",
    ".global _prolog_enter_long_mode",
    "_prolog_enter_long_mode:",
    "movl %edi, %cr3",
    "movl %cr4, %eax",
    "btsl $5, %eax", // CR4.PAE
    "movl %eax, %cr4",
    "movl $0xC0000080, %ecx", // IA32_EFER
    "rdmsr",
    "btsl $8, %eax", // EFER.LME
    "wrmsr",
    "movl %cr0, %eax",
    "btsl $31, %eax", // CR0.PG
    "movl %eax, %cr0",
    // Far jump to 64-bit code segment (0x18 = GDT_CODE_SEG64).
    ".byte 0xea",
    ".long _prolog_start64",
    ".word 0x18",
    ".code64",
    ".global _prolog_start64",
    "_prolog_start64:",
    "movq %cr4, %rax",
    "btsq $9, %rax", // CR4.OSFXSR
    "movq %rax, %cr4",
    "movw $0x10, %ax",
    "movw %ax, %ds",
    "movw %ax, %es",
    "movw %ax, %ss",
    "xorw %ax, %ax",
    "movw %ax, %fs",
    "movw %ax, %gs",
    // Enter the RO body with a null handoff pointer in %rdi.
    "xorl %edi, %edi",
    "movl $_fstart_prolog_config + 0x28, %eax",
    "movq (%rax), %rax",
    "jmp *%rax",
    options(att_syntax),
);

// 32-bit prolog for load-and-jump: copies the RO body from flash
// `[region_base + body_offset .. +body_size)` to DRAM `[body_entry .. +body_size)`,
// builds identity page tables at `tables_base` using `_fstart_identity_tables`,
// and switches to long mode to enter `body_entry(0)`.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.text.load_jump, \"ax\"",
    ".code32",
    ".global _setup_load_and_jump_entry",
    "_setup_load_and_jump_entry:",
    // Copy RO body from flash to DRAM (dwords, then remaining 0..3 bytes).
    "movl _fstart_prolog_config + 0x08, %esi",
    "addl _fstart_prolog_config + 0x18, %esi",
    "movl _fstart_prolog_config + 0x28, %edi",
    "movl _fstart_prolog_config + 0x20, %ecx",
    "movl %ecx, %edx",
    "shrl $2, %ecx",
    "cld",
    "rep movsl",
    "movl %edx, %ecx",
    "andl $3, %ecx",
    "rep movsb",
    // Build identity page tables at tables_base (reuses shared generator).
    "movl _fstart_prolog_config + 0x30, %edi",
    "movl $1, %ecx",
    "movl $1f, %ebp",
    "jmp _fstart_identity_tables",
    "1:",
    "movl _fstart_prolog_config + 0x30, %edi",
    "jmp _prolog_enter_long_mode",
    options(att_syntax),
);

// 32-bit prolog for XIP-alias: builds 8 pages at `tables_base` (PML4, PDPT,
// PD0..PD3 for 0..4 GiB identity, PD_ALIAS + PT_ALIAS mapping the 2 MiB-aligned
// `body_entry` in `[4 GiB, 512 GiB)` read-only to
// `[region_base + body_offset .. +body_size)`), then switches to long mode to
// enter `body_entry(0)`.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.text.xip_alias, \"ax\"",
    ".code32",
    ".global _setup_xip_alias_entry",
    "_setup_xip_alias_entry:",
    "movl _fstart_prolog_config + 0x30, %edi",
    "movl %edi, %edx",
    "movl $(8 * 1024), %ecx",
    "xorl %eax, %eax",
    "cld",
    "rep stosl",
    "movl %edx, %edi",
    // PML4[0] = PDPT | P|RW|US|A (0x027).
    "leal 0x1027(%edi), %eax",
    "movl %eax, (%edi)",
    // PDPT[0..3] = PD0..PD3 | P|RW|US|A.
    "leal 0x2027(%edi), %eax",
    "leal 0x1000(%edi), %ebx",
    "movl $4, %ecx",
    "1:",
    "movl %eax, (%ebx)",
    "addl $8, %ebx",
    "addl $0x1000, %eax",
    "loop 1b",
    // PD0..PD3: 2048 x 2 MiB identity leaves (P|RW|US|PS|A|D = 0x0e7) over 0..4 GiB.
    "leal 0x2000(%edi), %ebx",
    "movl $0x0e7, %eax",
    "movl $2048, %ecx",
    "2:",
    "movl %eax, (%ebx)",
    "addl $8, %ebx",
    "addl $0x200000, %eax",
    "loop 2b",
    // PDPT[pdpt_idx] = PD_ALIAS | P|RW|US|A, where
    // pdpt_idx = ((body_entry >> 30) & 0x1ff) for body_entry in [4 GiB, 512 GiB).
    "movl _fstart_prolog_config + 0x28, %eax",
    "shrl $30, %eax",
    "movl _fstart_prolog_config + 0x2c, %ebx",
    "andl $0x7f, %ebx",
    "shll $2, %ebx",
    "orl %ebx, %eax",
    "leal 0x1000(%edx, %eax, 8), %ebx",
    "leal 0x6027(%edx), %eax",
    "movl %eax, (%ebx)",
    // PD_ALIAS[pd_idx] = PT_ALIAS | P|RW|US|A, where pd_idx = (body_entry >> 21) & 0x1ff.
    "movl _fstart_prolog_config + 0x28, %eax",
    "shrl $21, %eax",
    "andl $0x1ff, %eax",
    "leal 0x6000(%edx, %eax, 8), %ebx",
    "leal 0x7027(%edx), %eax",
    "movl %eax, (%ebx)",
    // PT_ALIAS[0..pages] = (region_base + body_offset + i * 4096) | P|US|A
    // (0x025, read-only), rounding body_size up to full 4 KiB pages.
    "movl _fstart_prolog_config + 0x08, %eax",
    "addl _fstart_prolog_config + 0x18, %eax",
    "orl $0x025, %eax",
    "movl _fstart_prolog_config + 0x20, %ecx",
    "addl $0xfff, %ecx",
    "shrl $12, %ecx",
    "leal 0x7000(%edx), %ebx",
    "3:",
    "movl %eax, (%ebx)",
    "addl $8, %ebx",
    "addl $0x1000, %eax",
    "loop 3b",
    // CR0.WP, so the read-only alias PTEs also hold for ring 0. The reset
    // entry cleared it.
    "movl %cr0, %eax",
    "orl $0x10000, %eax",
    "movl %eax, %cr0",
    // Enter long mode with PML4 at tables_base (%edx).
    "movl %edx, %edi",
    "jmp _prolog_enter_long_mode",
    options(att_syntax),
);
