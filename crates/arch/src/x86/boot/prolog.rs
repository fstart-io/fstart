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

pub use fstart_core::prolog::{
    HANDOFF_OFFSET, HANDOFF_SIZE, PROLOG_CONFIG_SIZE, PROLOG_CONFIG_VERSION, PROLOG_RAM_MIN_SIZE,
    PROLOG_TABLES_SIZE, PrologConfig, ROM_TABLES_TOP_OFFSET, SLOT_ALIAS_TABLES_OFFSET,
    SLOT_ALIAS_TABLES_SIZE,
};

#[cfg(target_os = "none")]
unsafe extern "C" {
    static _fstart_prolog_config: [u8; PROLOG_CONFIG_SIZE];
}

/// Read and validate the assembly-patched [`PrologConfig`] block from
/// `_fstart_prolog_config` in the identity-mapped RO prolog.
#[cfg(target_os = "none")]
#[must_use]
pub fn read() -> Option<PrologConfig> {
    // SAFETY: `_fstart_prolog_config` is a `PROLOG_CONFIG_SIZE`-byte,
    // 8-byte-aligned block in the identity-mapped RO prolog below 4 GiB,
    // patched at image assembly. Volatile reads prevent constant-folding
    // the linked zero placeholder.
    unsafe { PrologConfig::read_volatile(&_fstart_prolog_config) }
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

// Prolog config header (`PrologConfig`), placed in PROLOG and patched at image
// assembly time.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.config, \"a\"",
    ".align 8",
    ".global _fstart_prolog_config",
    "_fstart_prolog_config:",
    ".zero {size}",
    size = const PROLOG_CONFIG_SIZE,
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
    "movl $_fstart_prolog_config + {body_entry}, %eax",
    "movq (%rax), %rax",
    "jmp *%rax",
    body_entry = const core::mem::offset_of!(PrologConfig, body_entry),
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
    "movl _fstart_prolog_config + {region_base}, %esi",
    "addl _fstart_prolog_config + {body_offset}, %esi",
    "movl _fstart_prolog_config + {body_entry}, %edi",
    "movl _fstart_prolog_config + {body_size}, %ecx",
    "movl %ecx, %edx",
    "shrl $2, %ecx",
    "cld",
    "rep movsl",
    "movl %edx, %ecx",
    "andl $3, %ecx",
    "rep movsb",
    // Build identity page tables at tables_base (reuses shared generator).
    "movl _fstart_prolog_config + {tables_base}, %edi",
    "movl $1, %ecx",
    "movl $1f, %ebp",
    "jmp _fstart_identity_tables",
    "1:",
    "movl _fstart_prolog_config + {tables_base}, %edi",
    "jmp _prolog_enter_long_mode",
    region_base = const core::mem::offset_of!(PrologConfig, region_base),
    body_offset = const core::mem::offset_of!(PrologConfig, body_offset),
    body_size = const core::mem::offset_of!(PrologConfig, body_size),
    body_entry = const core::mem::offset_of!(PrologConfig, body_entry),
    tables_base = const core::mem::offset_of!(PrologConfig, tables_base),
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
    "movl _fstart_prolog_config + {tables_base}, %edi",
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
    "movl _fstart_prolog_config + {body_entry}, %eax",
    "shrl $30, %eax",
    "movl _fstart_prolog_config + {body_entry_hi}, %ebx",
    "andl $0x7f, %ebx",
    "shll $2, %ebx",
    "orl %ebx, %eax",
    "leal 0x1000(%edx, %eax, 8), %ebx",
    "leal 0x6027(%edx), %eax",
    "movl %eax, (%ebx)",
    // PD_ALIAS[pd_idx] = PT_ALIAS | P|RW|US|A, where pd_idx = (body_entry >> 21) & 0x1ff.
    "movl _fstart_prolog_config + {body_entry}, %eax",
    "shrl $21, %eax",
    "andl $0x1ff, %eax",
    "leal 0x6000(%edx, %eax, 8), %ebx",
    "leal 0x7027(%edx), %eax",
    "movl %eax, (%ebx)",
    // PT_ALIAS[0..pages] = (region_base + body_offset + i * 4096) | P|US|A
    // (0x025, read-only), rounding body_size up to full 4 KiB pages.
    "movl _fstart_prolog_config + {region_base}, %eax",
    "addl _fstart_prolog_config + {body_offset}, %eax",
    "orl $0x025, %eax",
    "movl _fstart_prolog_config + {body_size}, %ecx",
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
    region_base = const core::mem::offset_of!(PrologConfig, region_base),
    body_offset = const core::mem::offset_of!(PrologConfig, body_offset),
    body_size = const core::mem::offset_of!(PrologConfig, body_size),
    body_entry = const core::mem::offset_of!(PrologConfig, body_entry),
    body_entry_hi = const core::mem::offset_of!(PrologConfig, body_entry) + 4,
    tables_base = const core::mem::offset_of!(PrologConfig, tables_base),
    options(att_syntax),
);

// Prolog of a cache-as-RAM stage: page tables linked into the prolog, so that
// RO needs no RAM for them. Image assembly fills `_prolog_alias_pt` in with
// the flash address of RO's body, which the FFS builder decides. Accessed and
// Dirty are preset: the CPU's locked write of them never completes in flash.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.text.rom_alias, \"ax\"",
    ".code32",
    ".global _setup_rom_alias_entry",
    "_setup_rom_alias_entry:",
    // CR0.WP, so the read-only alias PTEs also hold for ring 0.
    "movl %cr0, %eax",
    "orl $0x10000, %eax",
    "movl %eax, %cr0",
    "movl $_prolog_tables, %edi",
    "jmp _prolog_enter_long_mode",
    ".section .prolog.tables, \"a\"",
    ".balign 4096",
    ".global _prolog_tables",
    "_prolog_tables:",
    ".quad .Lprolog_pdpt + 0x027",
    ".zero 4096 - 8",
    ".Lprolog_pdpt:",
    ".quad .Lprolog_pd + 0x027",
    ".quad .Lprolog_pd + 0x1000 + 0x027",
    ".quad .Lprolog_pd + 0x2000 + 0x027",
    ".quad .Lprolog_pd + 0x3000 + 0x027",
    ".quad 0",
    ".quad .Lprolog_alias_pd + 0x027",
    ".zero 4096 - 48",
    ".Lprolog_pd:",
    ".set .Lprolog_addr, 0",
    ".rept 2048",
    ".quad .Lprolog_addr + 0x0e7",
    ".set .Lprolog_addr, .Lprolog_addr + 0x200000",
    ".endr",
    ".Lprolog_alias_pd:",
    ".quad _prolog_alias_pt + 0x027",
    ".zero 4096 - 8",
    ".global _prolog_alias_pt",
    "_prolog_alias_pt:",
    ".zero 4096",
    options(att_syntax),
);
// The PDPT entry above: 5 GiB.
const _: () = assert!(fstart_core::prolog::CAR_ALIAS == 5 << 30);

// Leave a body at an alias for code in DRAM: runs from a copy in DRAM, since
// the prolog in flash may be another release's.
// ABI: extern "C" fn(entry: u64, new_cr3: u64) -> !
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .text._leave_alias, \"ax\"",
    ".code64",
    ".global _leave_alias",
    "_leave_alias:",
    "movq %rsi, %cr3",
    "jmp *%rdi",
    ".global _leave_alias_end",
    "_leave_alias_end:",
    options(att_syntax),
);

// Identity-mapped 64-bit trampoline in PROLOG (outside the DRAM body):
// copies `len` bytes from `src_phys` to `dst_entry`, then jumps to
// `dst_entry` with `handoff_ptr` in `%rdi`.
// ABI: extern "C" fn(dst_entry: u64, src_phys: u64, len: u64, handoff_ptr: u64) -> !
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.text.load_jump_trampoline, \"ax\"",
    ".code64",
    ".global _load_and_jump_trampoline",
    ".type _load_and_jump_trampoline, @function",
    "_load_and_jump_trampoline:",
    "movq %rdi, %r8",
    "movq %rcx, %r9",
    "movq %rdx, %rcx",
    "cld",
    "rep movsb",
    "movq %r9, %rdi",
    "jmp *%r8",
    ".global _load_and_jump_trampoline_end",
    "_load_and_jump_trampoline_end:",
    ".size _load_and_jump_trampoline, . - _load_and_jump_trampoline",
    ".section .stack_sizes, \"o\", @progbits, .prolog.text.load_jump_trampoline",
    ".quad _load_and_jump_trampoline",
    ".uleb128 0",
    options(att_syntax),
);

// Identity-mapped 64-bit trampoline in PROLOG: latches CR0.WP, loads
// `new_cr3`, and jumps to `entry` with `handoff_ptr` in `%rdi`.
// ABI: extern "C" fn(entry: u64, handoff_ptr: u64, new_cr3: u64) -> !
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .prolog.text.xip_alias_trampoline, \"ax\"",
    ".code64",
    ".global _xip_alias_switch_and_jump",
    // The stack audit needs a function symbol and its frame.
    ".type _xip_alias_switch_and_jump, @function",
    "_xip_alias_switch_and_jump:",
    "movq %rdi, %rcx",
    "movq %rsi, %rdi",
    "movq %cr0, %rax",
    "orq $0x10000, %rax", // CR0.WP
    "movq %rax, %cr0",
    "movq %rdx, %cr3",
    "jmp *%rcx",
    ".size _xip_alias_switch_and_jump, . - _xip_alias_switch_and_jump",
    ".section .stack_sizes, \"o\", @progbits, .prolog.text.xip_alias_trampoline",
    ".quad _xip_alias_switch_and_jump",
    ".uleb128 0",
    options(att_syntax),
);

#[cfg(target_os = "none")]
unsafe extern "C" {
    fn _load_and_jump_trampoline(dst_entry: u64, src_phys: u64, len: u64, handoff_ptr: u64) -> !;
    fn _xip_alias_switch_and_jump(entry: u64, handoff_ptr: u64, new_cr3: u64) -> !;
    static _load_and_jump_trampoline_end: u8;
}

/// Copy `len` bytes from `src_phys` to `dst_entry` via the identity-mapped
/// prolog trampoline and jump to `dst_entry` with `handoff_ptr` in `%rdi`.
///
/// # Safety
/// The trampoline must be linked in identity-mapped memory outside
/// `[dst_entry..dst_entry + len)`. `src_phys` must point to a valid 64-bit
/// body image of `len` bytes that does not overlap the destination (the copy
/// runs forward), and `handoff_ptr` must be 0 or point to memory outside the
/// target body's image, BSS, and stack.
#[cfg(target_os = "none")]
pub unsafe fn load_and_jump(dst_entry: u64, src_phys: u64, len: u64, handoff_ptr: u64) -> ! {
    // SAFETY: caller upholds trampoline and target body invariants.
    unsafe { _load_and_jump_trampoline(dst_entry, src_phys, len, handoff_ptr) }
}

/// [`load_and_jump`] for an image without a prolog, whose own code is in the
/// destination: the trampoline, position independent, runs from `page`.
///
/// # Safety
/// As [`load_and_jump`], and `page` must be 4 KiB of identity-mapped,
/// writable and executable RAM outside the source, the destination, the
/// target's writable RAM and the handoff.
#[cfg(target_os = "none")]
pub unsafe fn load_and_jump_from(
    page: u64,
    dst_entry: u64,
    src_phys: u64,
    len: u64,
    handoff_ptr: u64,
) -> ! {
    let code = _load_and_jump_trampoline as *const () as *const u8;
    let size = (&raw const _load_and_jump_trampoline_end) as usize - code as usize;
    assert!(size <= 4096);
    // SAFETY: the caller's page; the trampoline is `size` bytes of code with
    // no relative reference out of it.
    unsafe {
        core::ptr::copy_nonoverlapping(code, page as *mut u8, size);
        let run: unsafe extern "C" fn(u64, u64, u64, u64) -> ! =
            core::mem::transmute(page as *const ());
        run(dst_entry, src_phys, len, handoff_ptr)
    }
}

/// Map `len` bytes of flash at `phys` read-only at the alias `config` names, and
/// jump to the body there with `handoff_ptr` in `%rdi`, `CR0.WP` latched and
/// through the identity-mapped prolog trampoline. Returns only the error if it
/// cannot be mapped.
///
/// # Safety
/// RO's own prolog and `config`. The live page tables map the low 4 GiB and
/// this prolog in them, and apart from RO's in flash they are not the slot's
/// tables in the prolog RAM of `config`, which is reserved and identity-mapped.
/// `phys` must point to a valid 64-bit body of `len` bytes linked at the alias.
/// `handoff_ptr` must be 0 or point to memory outside the body's BSS and stack.
#[cfg(all(target_os = "none", feature = "x86-identity-paging"))]
pub unsafe fn map_and_jump(
    config: &PrologConfig,
    phys: u64,
    len: u64,
    handoff_ptr: u64,
) -> Result<core::convert::Infallible, fstart_core::services::ServiceError> {
    if config.rom_tables.get() != 0 {
        // RO may run on the tables this rewrites ([`walk_in_ram`]).
        super::paging::load_cr3(config.rom_tables.get().into());
    }
    // SAFETY: the caller's.
    let cr3 = unsafe { alias_tables(config, phys, len) }?;
    // SAFETY: both maps have the trampoline in the low 4 GiB, and the new one
    // has the caller's body at the alias.
    unsafe { _xip_alias_switch_and_jump(config.body_entry.get(), handoff_ptr, cr3) }
}

/// Build the tables in the prolog RAM of `config` that map the flash at `phys`
/// at its alias. Returns their CR3.
///
/// # Safety
/// As [`map_and_jump`], and they are not live.
#[cfg(all(target_os = "none", feature = "x86-identity-paging"))]
unsafe fn alias_tables(
    config: &PrologConfig,
    phys: u64,
    len: u64,
) -> Result<u64, fstart_core::services::ServiceError> {
    use super::paging::{XipAliasTables, read_cr3};
    // SAFETY: the caller's RAM, which nothing else refers to.
    let tables = unsafe { &mut *(config.slot_alias_tables_addr() as *mut XipAliasTables) };
    // SAFETY: the caller keeps `tables` apart from the live ones and reserved.
    let cr3 = unsafe { tables.build_from_cr3(read_cr3(), config.body_entry.get(), phys, len) }?;
    if config.rom_tables.get() != 0 {
        let top = config.tables_base.get() + ROM_TABLES_TOP_OFFSET;
        // SAFETY: the page after the tables, reserved with them.
        tables.map_top(unsafe { &mut *(top as *mut super::paging::PageTable) })?;
    }
    Ok(cr3)
}

/// Move the page walks of a running RO body out of the flash, before the SPI
/// controller writes it. Nothing to do if the prolog built the tables in RAM.
///
/// # Safety
/// As [`map_and_jump`]; RO's body runs, on its tables in flash.
#[cfg(all(target_os = "none", feature = "x86-identity-paging"))]
pub unsafe fn walk_in_ram(
    config: &PrologConfig,
) -> Result<(), fstart_core::services::ServiceError> {
    if config.rom_tables.get() == 0 {
        return Ok(());
    }
    let body = config.region_base.get() + config.body_offset.get();
    // SAFETY: the caller's. The new tables map this code where it runs.
    let cr3 = unsafe { alias_tables(config, body, config.body_size.get()) }?;
    super::paging::load_cr3(cr3);
    Ok(())
}

/// Jump from a body at an alias to `entry` in DRAM, on RO's page tables in
/// flash: those in cache-as-RAM do not outlive it. `page` gets the code.
///
/// # Safety
/// `config` has tables in flash. `page` is 4 KiB of identity-mapped DRAM that
/// nothing uses, and `entry` is code in identity-mapped DRAM.
#[cfg(all(target_os = "none", feature = "x86-identity-paging"))]
pub unsafe fn leave_alias(config: &PrologConfig, page: u64, entry: u64) -> ! {
    unsafe extern "C" {
        fn _leave_alias();
        static _leave_alias_end: u8;
    }
    let code = _leave_alias as *const () as *const u8;
    let size = (&raw const _leave_alias_end) as usize - code as usize;
    // SAFETY: the caller's page; the code is `size` bytes without a relative
    // reference.
    unsafe {
        core::ptr::copy_nonoverlapping(code, page as *mut u8, size);
        let run: unsafe extern "C" fn(u64, u64) -> ! = core::mem::transmute(page as *const ());
        run(entry, config.rom_tables.get().into())
    }
}
