//! Cache-as-RAM teardown and the postcar MTRR stash for x86 platforms.
//!
//! Cut-B stage model (see coreboot `postcar` + change 95145):
//!
//! 1. The bootblock (CAR) raw-copies the tiny postcar binary into DRAM with
//!    uncached stores and writes the [`PostcarMtrrStash`] to fixed UC-DRAM
//!    scratch. Both are `INVD`-proof by construction.
//! 2. The postcar entry (fresh binary, still on the inherited CAR stack)
//!    calls [`car_teardown`], programs variable MTRRs from the stash,
//!    clears `CR0.CD`, executes `INVD`, switches to a fresh DRAM stack, and
//!    jumps to its Rust main — which loads/decompresses the ramstage cached.
//! 3. The ramstage entry never touches CAR teardown; it assumes caching is
//!    already on.
//!
//! Post-`INVD` execution happens only in fresh programs (postcar, ramstage).
//! No pre-transition program executes after the transition, so there is no
//! stale stack/BSS/heap to audit — only the UC stash and ROM constants cross
//! it.

use core::arch::global_asm;

use crate::x86::mtrr;

#[cfg(target_arch = "x86_64")]
global_asm!(
    ".text",
    ".code64",
    ".global _car_teardown",
    // ------------------------------------------------------------------
    // _car_teardown — Intel CAR teardown.
    //
    // Core2/X61 uses MTRR-backed CAR and must not touch the no-evict MSR.
    // Atom and integrated-memory-controller cores use no-evict mode and
    // clear MSR 0x2e0 below after CPUID model gating.
    //
    // Callable from the postcar entry while still on the inherited CAR
    // stack: capture the return address before disabling CAR, then touch
    // only registers, MSRs, and CR0. Never read the old stack afterward.
    // ------------------------------------------------------------------
    "_car_teardown:",
    // Like coreboot non-evict/exit_car.S: consume the return address while
    // CAR is live. R11 is caller-saved and untouched by CPUID/RDMSR/WRMSR.
    "popq %r11",
    // Preserve RBX for the x86_64 C ABI. CPUID below clobbers EBX, and this
    // routine returns to code that may keep live state in RBX.
    "movq %rbx, %r8",
    // Disable cache: CR0.CD=1. Leave NW unchanged here, like coreboot.
    "movq %cr0, %rax",
    "orq $0x40000000, %rax",
    "movq %rax, %cr0",
    // Disable MTRRs.
    "movl $0x2ff, %ecx",
    "rdmsr",
    "andl $0xfffff7ff, %eax",
    "wrmsr",
    // Discard dirty CAR lines while CR0.CD=1 and MTRRs are off, before
    // clearing No-Evict Mode (matches Bay Trail / Silvermont exit_car).
    "invd",
    // Guard Intel-specific NEM/eNEM MSRs against non-Intel or non-family-6 parts.
    "xorl %eax, %eax",
    "cpuid",
    "cmpl $0x756e6547, %ebx", // "Genu"
    "jne 2f",
    "cmpl $0x49656e69, %edx", // "ineI"
    "jne 2f",
    "cmpl $0x6c65746e, %ecx", // "ntel"
    "jne 2f",
    "movl $1, %eax",
    "cpuid",
    "movl %eax, %edx",
    "shrl $8, %edx",
    "andl $0x0f, %edx",
    "cmpl $6, %edx",
    "jne 2f",
    crate::__x86_display_model!("%eax", "%edx", "%ebx"),
    // Enhanced NEM feature flags in %r9d (0 = SKL/KBL, 0xf = ADL/RPL/BTL:
    // bit 2 = L3 protected ways 0xc85, bit 3 = COS selector in EDX).
    "xorl %r9d, %r9d",
    crate::__x86_skl_enem_model_branch!("%edx", "3f"),
    "movl $0x0f, %r9d",
    crate::__x86_adl_enem_model_branch!("%edx", "3f"),
    crate::__x86_atom_nem_model_branch!("%edx", "1f"),
    // Integrated-memory-controller cores, as car.rs's _car_nem_imc.
    crate::__x86_imc_nem_model_branch!("%edx", "1f"),
    "jmp 2f",
    "1:",
    "movl $0x2e0, %ecx",
    "rdmsr",
    "andl $0xfffffffd, %eax",
    "wrmsr",
    "andl $0xfffffffe, %eax",
    "wrmsr",
    "jmp 2f",
    // Enhanced NEM: `invd` already ran above; clear RUN then SETUP, drop the
    // cache-way classes (low CLOS on SKL/KBL, high CLOS on ADL/RPL/BTL),
    // clear L3 protected ways (MSR 0xc85) when flagged, and clear var MTRRs.
    "3:",
    "movl $0x2e0, %ecx",
    "rdmsr",
    "andl $0xfffffffd, %eax",
    "wrmsr",
    "andl $0xfffffffe, %eax",
    "wrmsr",
    "movl $0xc8f, %ecx",
    "rdmsr",
    "testl $0x8, %r9d",
    "jz 5f",
    "andl $0xfffffffc, %edx",
    "jmp 6f",
    "5:",
    "andl $0xfffffffc, %eax",
    "6:",
    "wrmsr",
    "testl $0x4, %r9d",
    "jz 7f",
    "movl $0xc85, %ecx",
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "wrmsr",
    "7:",
    "movl $0xfe, %ecx",
    "rdmsr",
    "movzbl %al, %esi",
    "movl $0x200, %ecx",
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "4:",
    "testl %esi, %esi",
    "jz 2f",
    "wrmsr",
    "incl %ecx",
    "wrmsr",
    "incl %ecx",
    "decl %esi",
    "jmp 4b",
    "2:",
    "movq %r8, %rbx",
    "jmp *%r11",
    options(att_syntax),
);

// 32-bit protected-mode variant. Only the postcar entry calls it, as the
// noreturn transition: it may clobber every register except %esp.
#[cfg(target_arch = "x86")]
global_asm!(
    ".text",
    ".code32",
    ".global _car_teardown",
    "_car_teardown:",
    // Consume the return address while CAR is still live.
    "popl %ebp",
    "movl %cr0, %eax",
    "orl $0x40000000, %eax",
    "movl %eax, %cr0",
    "movl $0x2ff, %ecx",
    "rdmsr",
    "andl $0xfffff7ff, %eax",
    "wrmsr",
    "invd",
    // Guard Intel-specific NEM/eNEM MSRs against non-Intel or non-family-6 parts.
    "xorl %eax, %eax",
    "cpuid",
    "cmpl $0x756e6547, %ebx", // "Genu"
    "jne 2f",
    "cmpl $0x49656e69, %edx", // "ineI"
    "jne 2f",
    "cmpl $0x6c65746e, %ecx", // "ntel"
    "jne 2f",
    "movl $1, %eax",
    "cpuid",
    "movl %eax, %edx",
    "shrl $8, %edx",
    "andl $0x0f, %edx",
    "cmpl $6, %edx",
    "jne 2f",
    crate::__x86_display_model!("%eax", "%edx", "%ebx"),
    "xorl %edi, %edi",
    crate::__x86_skl_enem_model_branch!("%edx", "3f"),
    "movl $0x0f, %edi",
    crate::__x86_adl_enem_model_branch!("%edx", "3f"),
    crate::__x86_atom_nem_model_branch!("%edx", "1f"),
    // Integrated-memory-controller cores, as car.rs's _car_nem_imc.
    crate::__x86_imc_nem_model_branch!("%edx", "1f"),
    "jmp 2f",
    "1:",
    "movl $0x2e0, %ecx",
    "rdmsr",
    "andl $0xfffffffd, %eax",
    "wrmsr",
    "andl $0xfffffffe, %eax",
    "wrmsr",
    "jmp 2f",
    "3:",
    "movl $0x2e0, %ecx",
    "rdmsr",
    "andl $0xfffffffd, %eax",
    "wrmsr",
    "andl $0xfffffffe, %eax",
    "wrmsr",
    "movl $0xc8f, %ecx",
    "rdmsr",
    "testl $0x8, %edi",
    "jz 5f",
    "andl $0xfffffffc, %edx",
    "jmp 6f",
    "5:",
    "andl $0xfffffffc, %eax",
    "6:",
    "wrmsr",
    "testl $0x4, %edi",
    "jz 7f",
    "movl $0xc85, %ecx",
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "wrmsr",
    "7:",
    "movl $0xfe, %ecx",
    "rdmsr",
    "movzbl %al, %esi",
    "movl $0x200, %ecx",
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "4:",
    "testl %esi, %esi",
    "jz 2f",
    "wrmsr",
    "incl %ecx",
    "wrmsr",
    "incl %ecx",
    "decl %esi",
    "jmp 4b",
    "2:",
    "jmp *%ebp",
    options(att_syntax),
);

/// Fixed physical address of the post-CAR MTRR stash in low DRAM.
///
/// Written by the bootblock with uncached stores (default-UC under the
/// CAR-phase MTRRs, hence `INVD`-proof) before jumping to postcar. Read by
/// the postcar entry while still uncached, before it enables caching.
///
/// `0x2000` dodges the real-mode IVT/BDA (below `0x500`), stays clear of the
/// SIPI trampoline page at `0x8000` and default SMRAM at `0x30000`, and sits
/// far below every stage load address.
pub const POSTCAR_STASH_ADDR: u64 = 0x2000;

/// Magic at the start of [`PostcarMtrrStash`] (`"PCST"`).
pub const POSTCAR_STASH_MAGIC: u32 = 0x5453_4350;

/// Version of the authenticated bootstrap handoff following the MTRR prefix.
pub const POSTCAR_STASH_VERSION: u32 = 5;

/// [`PostcarMtrrStash::boot_flags`] bit: the boot is an S3 resume.
pub const BOOT_FLAG_S3_RESUME: u32 = 1 << 0;

/// Maximum variable-MTRR entries the stash can carry (Core2/Atom have 8;
/// the table needs 1x low-DRAM WB + ROM WP chunks).
pub const POSTCAR_STASH_MAX_ENTRIES: usize = 8;

/// One precomputed variable MTRR as raw MSR values.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct PostcarMtrrEntry {
    /// Value for `IA32_MTRR_PHYSBASEn` (base + type).
    pub base: u64,
    /// Value for `IA32_MTRR_PHYSMASKn` (mask + VALID).
    pub mask: u64,
}

/// Precomputed post-CAR variable-MTRR table in UC-DRAM scratch.
///
/// The only data (besides ROM constants and hardware registers) that the
/// postcar entry may depend on after `INVD`. The fixed MTRR prefix is consumed
/// by assembly. The versioned tail carries authenticated metadata, not a claim
/// that the executable has already been loaded: postcar verifies ramstage
/// before entry. RAM integrity across the transition is a platform assumption.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct PostcarMtrrStash {
    /// Must be [`POSTCAR_STASH_MAGIC`]; the postcar entry halts otherwise.
    pub magic: u32,
    /// Number of valid `entries` (rest are zero).
    pub count: u32,
    /// Raw `(base, mask)` MSR values, programmed in order as MTRR 0..n.
    pub entries: [PostcarMtrrEntry; POSTCAR_STASH_MAX_ENTRIES],
    /// Must match [`POSTCAR_STASH_VERSION`].
    pub version: u32,
    /// Exact size of this ABI structure.
    pub size: u32,
    /// Explicit little-endian bootstrap descriptor; arch does not parse FFS.
    pub descriptor: [u8; 160],
    /// Authenticated directory reference for mainstage.
    pub directory: [u8; 64],
    /// Image family accepted by the initial verifier.
    pub image_family: [u8; 16],
    /// Signed security version, not proof of persistent rollback enforcement.
    pub security_version: u64,
    /// CPU-visible image window inherited from trusted platform configuration.
    pub image_base: u64,
    pub image_size: u64,
    /// End of the initial low-DRAM window, excluding untrained memory.
    pub ram_end: u64,
    /// Initial locator snapshot, including vendor microcode bounds. This is
    /// predecessor-owned transport, NOT newly signed directory content.
    pub locator: [u8; 40],
    /// Boot-path flags from the bootblock (`BOOT_FLAG_*`), e.g. S3 resume.
    pub boot_flags: u32,
    /// Complement of `boot_flags`; a lost resume bit must not become a cold boot.
    pub boot_flags_inverse: u32,
    /// The bootblock's console level, as its `debug_level` option resolved
    /// it (coreboot's values), so postcar need not read the options.
    pub log_level: u32,
}

// Assembly consumes only this fixed prefix. Keep Rust/entry offsets coupled.
const _: () = {
    assert!(core::mem::offset_of!(PostcarMtrrStash, magic) == 0);
    assert!(core::mem::offset_of!(PostcarMtrrStash, count) == 4);
    assert!(core::mem::offset_of!(PostcarMtrrStash, entries) == 8);
    assert!(core::mem::size_of::<PostcarMtrrStash>() <= 0x1000);
};

#[test]
fn a_lost_resume_bit_invalidates_the_handoff() {
    // SAFETY: PostcarMtrrStash contains only integer and byte-array fields.
    let mut stash: PostcarMtrrStash = unsafe { core::mem::zeroed() };
    stash.magic = POSTCAR_STASH_MAGIC;
    stash.version = POSTCAR_STASH_VERSION;
    stash.size = core::mem::size_of_val(&stash) as u32;
    stash.count = 1;
    stash.image_size = 1;
    stash.ram_end = 1;
    stash.boot_flags = BOOT_FLAG_S3_RESUME;
    stash.boot_flags_inverse = !stash.boot_flags;
    assert!(stash.valid_header());
    stash.boot_flags = 0;
    assert!(!stash.valid_header());
}

impl PostcarMtrrStash {
    /// Structural checks only. The trusted predecessor and reserved RAM
    /// lifetime, not this magic value, establish the handoff's provenance.
    pub fn valid_header(&self) -> bool {
        self.magic == POSTCAR_STASH_MAGIC
            && self.version == POSTCAR_STASH_VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.count != 0
            && self.count as usize <= POSTCAR_STASH_MAX_ENTRIES
            && self.image_size != 0
            && self.image_base.checked_add(self.image_size).is_some()
            && self.ram_end != 0
            && self.boot_flags & !BOOT_FLAG_S3_RESUME == 0
            && self.boot_flags == !self.boot_flags_inverse
    }
}

/// Authenticated boot metadata encoded by the image-format layer.
#[derive(Debug, Clone, Copy)]
pub struct PostcarBootContext {
    pub descriptor: [u8; 160],
    pub directory: [u8; 64],
    pub image_family: [u8; 16],
    pub security_version: u64,
    pub locator: [u8; 40],
    /// Boot-path flags (`BOOT_FLAG_*`), carried to the mainstage.
    pub boot_flags: u32,
    /// The console level for postcar ([`PostcarMtrrStash::log_level`]).
    pub log_level: u32,
}

/// Write the post-CAR MTRR stash to [`POSTCAR_STASH_ADDR`].
///
/// Programs, as raw MSR values: one write-back MTRR covering low DRAM from
/// 0 to the next power of two >= `ram_end`, plus write-protect MTRRs
/// covering the memory-mapped firmware window (`rom_base`, `rom_size`).
/// This mirrors the old `postcar_mtrr_setup` layout. Ramstage restores bootstrap
/// RAM caching, then installs the complete BSP solution after PCI allocation;
/// SIPI replays that final state before enabling AP caches.
///
/// `boot` carries the ramstage descriptor and mainstage directory reference.
/// Postcar hashes the executable before entry without a directory parser or
/// signature implementation. Returns false without publishing valid magic
/// if the MTRR program cannot cover the requested window.
///
/// All stores are volatile so they reach DRAM even under CAR-phase MTRRs
/// (UC), making the stash `INVD`-proof by construction.
///
/// # Safety
///
/// `ram_end` must be the end of trained low DRAM; `rom_base`/`rom_size` the
/// CPU-visible firmware window. Low DRAM below [`POSTCAR_STASH_ADDR`] + table
/// size must be writable (it always is — the stash sits in conventional
/// memory).
#[expect(
    clippy::disallowed_methods,
    reason = "a RAM handoff of structured fields, magic last; not MMIO"
)]
pub unsafe fn write_postcar_stash(
    ram_end: u64,
    rom_base: u64,
    rom_size: u64,
    boot: PostcarBootContext,
) -> bool {
    let stash = POSTCAR_STASH_ADDR as *mut PostcarMtrrStash;
    // Invalidate an earlier boot's handoff before writing any new fields.
    unsafe { core::ptr::addr_of_mut!((*stash).magic).write_volatile(0) };
    let Some(size) = ram_end.checked_next_power_of_two() else {
        return false;
    };
    if ram_end == 0 || rom_size == 0 || rom_base.checked_add(rom_size).is_none() {
        return false;
    }
    let mut count = 0usize;
    // Push one raw `(base, mask)` entry; silently drops overflow past the
    // fixed array (the table needs 1x WB + ROM WP chunks — far below 8).
    let push = |count: &mut usize, base: u64, mask: u64| {
        if *count < POSTCAR_STASH_MAX_ENTRIES {
            // SAFETY: `count` bounds the write into the fixed array.
            unsafe {
                core::ptr::addr_of_mut!((*stash).entries[*count])
                    .write_volatile(PostcarMtrrEntry { base, mask });
            }
            *count += 1;
        }
    };

    // Low DRAM: single WB MTRR, next power of two covering ram_end.
    let size = size.max(0x0010_0000);
    let (base, mask) = mtrr::encode_variable(0, size, mtrr::MTRR_TYPE_WRITE_BACK);
    push(&mut count, base, mask);

    // Firmware window: WB would be wrong for flash; WP chunks it.
    let mut base_addr = rom_base;
    let mut remaining = rom_size;
    while remaining != 0 && count < POSTCAR_STASH_MAX_ENTRIES {
        let size = mtrr_chunk_size(base_addr, remaining);
        let (base, mask) = mtrr::encode_variable(base_addr, size, mtrr::MTRR_TYPE_WRITE_PROTECT);
        push(&mut count, base, mask);
        base_addr += size;
        remaining -= size;
    }

    if remaining != 0 {
        return false;
    }
    // SAFETY: stash points at writable low DRAM per the caller's contract.
    unsafe {
        for index in count..POSTCAR_STASH_MAX_ENTRIES {
            core::ptr::addr_of_mut!((*stash).entries[index])
                .write_volatile(PostcarMtrrEntry::default());
        }
        core::ptr::addr_of_mut!((*stash).count).write_volatile(count as u32);
        core::ptr::addr_of_mut!((*stash).version).write_volatile(POSTCAR_STASH_VERSION);
        core::ptr::addr_of_mut!((*stash).size)
            .write_volatile(core::mem::size_of::<PostcarMtrrStash>() as u32);
        core::ptr::addr_of_mut!((*stash).descriptor).write_volatile(boot.descriptor);
        core::ptr::addr_of_mut!((*stash).directory).write_volatile(boot.directory);
        core::ptr::addr_of_mut!((*stash).image_family).write_volatile(boot.image_family);
        core::ptr::addr_of_mut!((*stash).security_version).write_volatile(boot.security_version);
        core::ptr::addr_of_mut!((*stash).image_base).write_volatile(rom_base);
        core::ptr::addr_of_mut!((*stash).image_size).write_volatile(rom_size);
        core::ptr::addr_of_mut!((*stash).ram_end).write_volatile(ram_end);
        core::ptr::addr_of_mut!((*stash).locator).write_volatile(boot.locator);
        core::ptr::addr_of_mut!((*stash).boot_flags).write_volatile(boot.boot_flags);
        core::ptr::addr_of_mut!((*stash).boot_flags_inverse).write_volatile(!boot.boot_flags);
        core::ptr::addr_of_mut!((*stash).log_level).write_volatile(boot.log_level);
        // Magic last: structural validity is checked before consuming the ABI.
        core::ptr::addr_of_mut!((*stash).magic).write_volatile(POSTCAR_STASH_MAGIC);
    }
    true
}

fn highest_power_of_two_le(value: u64) -> u64 {
    1u64 << (u64::BITS - 1 - value.leading_zeros())
}

fn mtrr_chunk_size(base: u64, remaining: u64) -> u64 {
    let base_alignment = if base == 0 {
        1u64 << 63
    } else {
        1u64 << base.trailing_zeros()
    };
    let mut size = highest_power_of_two_le(remaining);
    while size > base_alignment {
        size >>= 1;
    }
    size
}
