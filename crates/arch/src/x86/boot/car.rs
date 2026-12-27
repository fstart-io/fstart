//! Unified Cache-as-RAM (CAR) setup for Intel CPUs.
//!
//! Replaces coreboot's four separate CAR implementations (P3, Core2,
//! Non-Evict, P4 Netburst) with a single assembly sequence that detects
//! the CPU variant via CPUID at runtime and dispatches accordingly.
//!
//! ## IMPORTANT: No stack before CAR is live
//!
//! This code runs BEFORE there is any writable memory.  All subroutine
//! "calls" use `jmp` with a return address in `%esp` — never `call`/`ret`,
//! which require a stack.  This matches coreboot's approach.
//!
//! Pattern:
//! ```asm
//!   movl $1f, %esp      // save return address
//!   jmp  _helper         // jump to subroutine
//! 1:                      // helper returns here via jmp *%esp
//! ```
//!
//! ## Decision tree (all determined by CPUID at runtime)
//!
//! | Feature | P3 (Fam6 <0E) | Core2 (Fam6 0E+) | Atom/NEM | IMC cores/NEM | Enh. NEM (SKL/KBL/ADL/RPL) | Netburst (FamF) |
//! |---|---|---|---|---|---|---|
//! | PHYSMASK high | PAE check | leaf 0x80000008 | leaf 0x80000008 | leaf 0x80000008 | leaf 0x80000008 | PAE fallback |
//! | INIT IPI | no | yes | yes | yes | no | yes + SIPI |
//! | NEM MSR 0x2E0 | no | no | yes | yes | yes (+ CLOS/SF/L3) | no |
//! | L2 MSR 0x11E | no | yes | yes | no | no | CPUID-gated |
//! | Fill method | rep stosl | rep stosl | per-cacheline + NEM | per-cacheline + NEM | CLOS + rep stosl | rep stosl |
//! | check_mtrr | no | no | yes | yes | clean-reset check | no |
//!
//! "IMC cores" are the Nehalem, Westmere, Sandy Bridge and Ivy Bridge
//! models with an integrated memory controller. coreboot runs
//! `car/non-evict` for them (model_2065x, model_206ax) without
//! `CPU_HAS_L2_ENABLE_MSR`: they have no `BBL_CR_CTL3`.
//!
//! ## How this integrates
//!
//! The entry asm (`_start32bit`) invokes CAR setup via:
//! ```asm
//!   lea 1f, %ebp          // continuation address
//!   jmp _car_setup
//! 1:                       // returns here, CAR + stack live
//! ```
//!
//! Postcar never sets up CAR (it only tears it down); only the reset path
//! references this block, so later stages drop it.
core::arch::global_asm!(
    ".section .text.asm._car_setup, \"ax\"",
    ".code32",
    ".global _car_setup",
    // =====================================================================
    // _car_setup — Unified CAR entry point
    //
    // Preconditions:  32-bit protected mode, flat segments, NO STACK.
    // Postconditions: CAR live, %esp = _ecar_stack (stack in CAR).
    //
    // Caller must store continuation address in %ebp before jumping here.
    //
    // Linker symbols: _car_base, _car_size, _ecar_stack,
    //                 _rom_mtrr_base, _rom_mtrr_mask
    // =====================================================================
    "_car_setup:",
    // POST 0x21: CAR setup entry.
    "movb $0x21, %al",
    "outb %al, $0x80",
    // ------------------------------------------------------------------
    // Phase 0: Detect CPU family/model via CPUID for variant dispatch.
    // ------------------------------------------------------------------
    "movl $1, %eax",
    "cpuid",
    // Save CPUID signature in %ebx (preserved across all paths).
    // %ebp is reserved for the outer return address.
    "movl %eax, %ebx",
    // Extract family (bits 11:8).
    "movl %ebx, %eax",
    "shrl $8, %eax",
    "andl $0x0F, %eax",
    // Family 0xF → Netburst path.
    "cmpl $0x0F, %eax",
    "je _car_netburst",
    // Family 6 — check model for Atom vs Core2 vs P3.
    "cmpl $0x06, %eax",
    "jne _car_p3", // Anything else → P3 (safest fallback)
    crate::__x86_display_model!("%ebx", "%eax", "%ecx"),
    // Atom models (NEM): 0x1C, 0x26, 0x27, 0x35, 0x36 and Silvermont 0x37
    // (Bay Trail, coreboot `cpu/intel/car/non-evict` with the L2 MSR).
    crate::__x86_atom_nem_model_branch!("%eax", "_car_nem"),
    // Integrated-memory-controller cores (coreboot car/non-evict without
    // the L2 enable MSR): Nehalem 0x1A/0x1E/0x1F/0x2E, Westmere
    // 0x25/0x2C/0x2F, Sandy Bridge 0x2A/0x2D, Ivy Bridge 0x3A/0x3E.
    crate::__x86_imc_nem_model_branch!("%eax", "_car_nem_imc"),
    // SKL/KBL/ADL/RPL client models require enhanced NEM, not legacy L2 CAR.
    // The enhanced entry additionally validates vendor, family, and (for
    // SKL/KBL) stepping.
    "cmpl $0x4e, %eax",
    "je _car_enhanced_nem",
    "cmpl $0x5e, %eax",
    "je _car_enhanced_nem",
    "cmpl $0x8e, %eax",
    "je _car_enhanced_nem",
    "cmpl $0x9e, %eax",
    "je _car_enhanced_nem",
    crate::__x86_adl_enem_model_branch!("%eax", "_car_enhanced_nem"),
    // Core/Core2 (coreboot's socket_m car/core2): model >= 0x0E
    "cmpl $0x0E, %eax",
    "jge _car_core2",
    // Fall through to P3 for older family 6.
    "jmp _car_p3",
    // ==================================================================
    // Subroutines — all return via jmp *%esp (no stack needed).
    //
    // Caller convention:
    //   movl $1f, %esp
    //   jmp _car_<helper>
    // 1:
    //
    // Clobbers: listed per subroutine.  %ebp and %ebx preserved.
    // ==================================================================

    // --- clear_fixed_mtrrs: zero all fixed MTRRs ---
    // Clobbers: %eax, %ecx, %edx, %esi
    "_car_clear_fixed_mtrrs:",
    // POST 0x50: clearing fixed MTRRs.
    "movb $0x50, %al",
    "outb %al, $0x80",
    "movl $_fixed_mtrr_list, %esi",
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "1:",
    "movzwl (%esi), %ecx",
    "wrmsr",
    "addl $2, %esi",
    "cmpl $_fixed_mtrr_list_end, %esi",
    "jl 1b",
    "jmp *%esp",
    // --- clear_var_mtrrs: zero all variable MTRRs ---
    // Clobbers: %eax, %ecx, %edx, %esi
    "_car_clear_var_mtrrs:",
    // POST 0x51: clearing variable MTRRs.
    "movb $0x51, %al",
    "outb %al, $0x80",
    "movl $0xFE, %ecx", // MTRR_CAP
    "rdmsr",
    "movzbl %al, %esi",  // number of variable MTRRs
    "movl $0x200, %ecx", // MTRR_PHYS_BASE(0)
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "1:",
    "wrmsr",
    "incl %ecx",
    "wrmsr",
    "incl %ecx",
    "decl %esi",
    "jnz 1b",
    "jmp *%esp",
    // --- physmask_high: compute PHYSMASK high word ---
    // Returns result in %edx.  Clobbers: %eax, %ecx.
    "_car_physmask_high:",
    // POST 0x52: computing physical-address mask width.
    "movb $0x52, %al",
    "outb %al, $0x80",
    "movl $0x80000000, %eax",
    "cpuid",
    "cmpl $0x80000008, %eax",
    "jc _car_physmask_legacy",
    "movl $0x80000008, %eax",
    "cpuid",
    "movb %al, %cl",
    "subb $32, %cl",
    "movl $1, %edx",
    "shll %cl, %edx",
    "subl $1, %edx",
    "jmp *%esp",
    "_car_physmask_legacy:",
    "movl $1, %eax",
    "cpuid",
    "andl $(1 << 6 | 1 << 17), %edx", // PAE or PSE36
    "jz 1f",
    "movl $0x0F, %edx",
    "jmp *%esp",
    "1:",
    "xorl %edx, %edx",
    "jmp *%esp",
    // --- setup_car_mtrrs: MTRR0 = CAR (WB) ---
    // Expects PHYSMASK high word in %edx.
    // Clobbers: %eax, %ecx (preserves %edx high-word pattern via rdmsr).
    "_car_setup_mtrrs:",
    // POST 0x53: programming CAR write-back MTRR.
    "movb $0x53, %al",
    "outb %al, $0x80",
    // Preload PHYSMASK high word for MTRR0 and MTRR1.
    "xorl %eax, %eax",
    "movl $0x201, %ecx", // MTRR_PHYS_MASK(0)
    "wrmsr",
    "movl $0x203, %ecx", // MTRR_PHYS_MASK(1)
    "wrmsr",
    // MTRR0 BASE = _car_base | WB
    "movl $0x200, %ecx", // MTRR_PHYS_BASE(0)
    "movl $_car_base, %eax",
    "orl $0x06, %eax", // MTRR_TYPE_WRBACK
    "xorl %edx, %edx",
    "wrmsr",
    // MTRR0 MASK = ~(car_size - 1) | VALID
    "movl $0x201, %ecx", // MTRR_PHYS_MASK(0)
    "rdmsr",             // high word was preloaded above
    "movl $_car_size, %eax",
    "negl %eax",        // ~(size - 1) for power-of-2 size
    "orl $0x800, %eax", // MTRR_PHYS_MASK_VALID
    "wrmsr",
    "jmp *%esp",
    // --- setup_rom_mtrr: MTRR1 = ROM (WRPROT) ---
    // Clobbers: %eax, %ecx, %edx
    "_car_setup_rom_mtrr:",
    // POST 0x54: programming ROM write-protect MTRR.
    "movb $0x54, %al",
    "outb %al, $0x80",
    "movl $0x202, %ecx", // MTRR_PHYS_BASE(1)
    "xorl %edx, %edx",
    "movl $_rom_mtrr_base, %eax",
    "orl $0x05, %eax", // MTRR_TYPE_WRPROT
    "wrmsr",
    "movl $0x203, %ecx", // MTRR_PHYS_MASK(1)
    "rdmsr",
    "movl $_rom_mtrr_mask, %eax",
    "orl $0x800, %eax", // MTRR_PHYS_MASK_VALID
    "wrmsr",
    "jmp *%esp",
    // --- enable_mtrrs: set MTRR_DEF_TYPE_EN ---
    // Clobbers: %eax, %ecx, %edx
    "_car_enable_mtrrs:",
    // POST 0x55: enabling MTRRs.
    "movb $0x55, %al",
    "outb %al, $0x80",
    "movl $0x2FF, %ecx", // MTRR_DEF_TYPE
    "rdmsr",
    "orl $0x800, %eax", // MTRR_DEF_TYPE_EN
    "wrmsr",
    "jmp *%esp",
    // --- enable_cache: clear CR0.CD and CR0.NW ---
    "_car_enable_cache:",
    // POST 0x56: enabling cache.
    "movb $0x56, %al",
    "outb %al, $0x80",
    "movl %cr0, %eax",
    "andl $0x9FFFFFFF, %eax", // ~(CD | NW)
    "invd",
    "movl %eax, %cr0",
    "jmp *%esp",
    // --- disable_cache: set CR0.CD ---
    "_car_disable_cache:",
    // POST 0x57: disabling cache.
    "movb $0x57, %al",
    "outb %al, $0x80",
    "movl %cr0, %eax",
    "orl $0x40000000, %eax", // CD
    "movl %eax, %cr0",
    "jmp *%esp",
    // --- fill_car_rep_stosl: zero-fill CAR region ---
    // Clobbers: %eax, %ecx, %edi
    "_car_fill_stosl:",
    // POST 0x58: filling/zeroing CAR.
    "movb $0x58, %al",
    "outb %al, $0x80",
    "cld",
    "xorl %eax, %eax",
    "movl $_car_base, %edi",
    "movl $_car_size, %ecx",
    "shrl $2, %ecx",
    "rep stosl",
    "jmp *%esp",
    // --- try_enable_l2: BBL_CR_CTL3 MSR bit 8 ---
    "_car_try_enable_l2:",
    // POST 0x59: enabling L2 cache if supported.
    "movb $0x59, %al",
    "outb %al, $0x80",
    "movl $0x11E, %ecx", // BBL_CR_CTL3
    "rdmsr",
    "orl $0x100, %eax", // bit 8 = L2 enable
    "wrmsr",
    "jmp *%esp",
    // --- send_init_ipi: INIT IPI to all excluding self ---
    // Clobbers: %eax, %esi
    "_car_send_init_ipi:",
    // POST 0x5a: sending INIT IPI to APs.
    "movb $0x5a, %al",
    "outb %al, $0x80",
    "movl $0x000C4500, %eax",
    "movl $0xFEE00300, %esi", // LAPIC ICR
    "movl %eax, (%esi)",
    "1:",
    "movl (%esi), %eax",
    "btl $12, %eax",
    "jc 1b",
    "jmp *%esp",
    // ==================================================================
    // Path: NEM (Non-Evict Mode) — Atom Pineview/Cedarview
    // ==================================================================
    // %edi selects the L2 enable MSR until the cache fill reuses it:
    // 1 on Atom, 0 on the IMC cores that lack BBL_CR_CTL3.
    "_car_nem_imc:",
    "xorl %edi, %edi",
    "jmp _car_nem_common",
    "_car_nem:",
    "movl $1, %edi",
    "_car_nem_common:",
    // POST 0x60: NEM CAR path selected.
    "movb $0x60, %al",
    "outb %al, $0x80",
    // Coreboot NEM first validates that MTRRs are clean, then sends
    // INIT to APs before the BSP starts rewriting MTRRs/CAR state.
    // Keeping APs in Wait-for-SIPI prevents them from observing the
    // transient CAR MTRR layout.
    "movl $0x2FF, %ecx",
    "rdmsr",
    "andl $0xC00, %eax", // DEF_TYPE_EN | FIX_EN
    "jz 1f",
    // Warm reset detected: a hard reset, as `cf9_reset` does it (SYS_RST,
    // then SYS_RST | RST_CPU).
    // POST 0xef: dirty MTRR state; forcing reset.
    "movb $0xef, %al",
    "outb %al, $0x80",
    "movw $0xCF9, %dx",
    "movb $0x02, %al",
    "outb %al, %dx",
    "movb $0x06, %al",
    "outb %al, %dx",
    "2: hlt",
    "jmp 2b",
    "1:",
    "movl $9f, %esp",
    "jmp _car_send_init_ipi",
    "9:",
    // Clean-up MTRR_DEF_TYPE_MSR (default type UC, MTRRs disabled).
    "movl $0x2FF, %ecx",
    "xorl %eax, %eax",
    "xorl %edx, %edx",
    "wrmsr",
    "movl $10f, %esp",
    "jmp _car_clear_fixed_mtrrs",
    "10:",
    "movl $11f, %esp",
    "jmp _car_clear_var_mtrrs",
    "11:",
    "movl $12f, %esp",
    "jmp _car_physmask_high",
    "12:",
    // %edx = physmask high word
    "movl $13f, %esp",
    "jmp _car_setup_mtrrs",
    "13:",
    "movl $14f, %esp",
    "jmp _car_setup_rom_mtrr",
    "14:",
    "movl $15f, %esp",
    "jmp _car_enable_mtrrs",
    "15:",
    "testl %edi, %edi",
    "jz 16f",
    "movl $16f, %esp",
    "jmp _car_try_enable_l2",
    "16:",
    "movl $17f, %esp",
    "jmp _car_enable_cache",
    "17:",
    // The BSP microcode update, now that the CAR and ROM MTRRs cache it
    // (coreboot `cpu/intel/car/non-evict/cache_as_ram.S`). The update clobbers
    // %ebp, which holds `_car_setup`'s continuation; %mm0/%mm1 hold the reset
    // TSC.
    "movd %ebp, %mm2",
    "movl $22f, %esp",
    "jmp _early_intel_microcode",
    "22:",
    "movd %mm2, %ebp",
    // Disable cache for NEM fill sequence.
    "movl $18f, %esp",
    "jmp _car_disable_cache",
    "18:",
    "invd",
    "movl $19f, %esp",
    "jmp _car_enable_cache",
    "19:",
    // NEM step 1: set NO_EVICT_MODE_SETUP (MSR 0x2E0 bit 0).
    // POST 0x61: entering NEM setup mode.
    "movb $0x61, %al",
    "outb %al, $0x80",
    "movl $0x2E0, %ecx",
    "rdmsr",
    "orl $1, %eax",
    "andl $0xFFFFFFFD, %eax", // clear bit 1 (RUN)
    "wrmsr",
    // NEM step 2: populate CAR by touching one dword per cache line while
    // NO_EVICT_MODE_SETUP is set.  This mirrors coreboot's Pineview path:
    // setup bit, cache-line fill, run bit, then clear the full CAR window.
    // Do not use rep stosl here; coreboot intentionally uses a 64-byte stride
    // before RUN mode is set.
    // POST 0x62: filling CAR cache lines for NEM setup.
    "movb $0x62, %al",
    "outb %al, $0x80",
    "movl $_car_base, %edi",
    "movl $_car_size, %ecx",
    "shrl $6, %ecx",
    "movl $0x40, %ebx",
    "20:",
    "movl %eax, (%edi)",
    "addl %ebx, %edi",
    "loop 20b",
    // NEM step 3: set NO_EVICT_MODE_RUN (MSR 0x2E0 bit 1) after CAR
    // lines are already populated.
    // POST 0x63: switching NEM to run mode.
    "movb $0x63, %al",
    "outb %al, $0x80",
    "movl $0x2E0, %ecx",
    "rdmsr",
    "orl $3, %eax",
    "wrmsr",
    // Coreboot clears CAR after RUN mode is active.
    "movl $21f, %esp",
    "jmp _car_fill_stosl",
    "21:",
    // Set up stack inline. Do not jump to the out-of-line `_car_done`
    // from the NEM path.
    // POST 0x64: about to load the CAR stack pointer.
    "movb $0x64, %al",
    "outb %al, $0x80",
    "movl $_ecar_stack, %esp",
    // POST 0x68: ESP loaded with `_ecar_stack`.
    "movb $0x68, %al",
    "outb %al, $0x80",
    "andl $0xFFFFFFF0, %esp",
    // POST 0x69: ESP aligned; returning to common 32-bit entry.
    "movb $0x69, %al",
    "outb %al, $0x80",
    // POST 0x6f: CAR setup complete.
    "movb $0x6f, %al",
    "outb %al, $0x80",
    "jmp *%ebp",
    // ==================================================================
    // Path: Core2 (family 6, model >= 0x0E)
    // ==================================================================
    "_car_core2:",
    // POST 0x65: Core2-style CAR path selected.
    "movb $0x65, %al",
    "outb %al, $0x80",
    "movl $30f, %esp",
    "jmp _car_send_init_ipi",
    "30:",
    "movl $31f, %esp",
    "jmp _car_clear_fixed_mtrrs",
    "31:",
    "movl $32f, %esp",
    "jmp _car_clear_var_mtrrs",
    "32:",
    // Default type = UC.
    "movl $0x2FF, %ecx",
    "rdmsr",
    "andl $0xFFFFF300, %eax", // clear type + enable bits
    "wrmsr",
    "movl $33f, %esp",
    "jmp _car_physmask_high",
    "33:",
    "movl $34f, %esp",
    "jmp _car_setup_mtrrs",
    "34:",
    "movl $35f, %esp",
    "jmp _car_enable_mtrrs",
    "35:",
    "movl $36f, %esp",
    "jmp _car_try_enable_l2",
    "36:",
    "movl $37f, %esp",
    "jmp _car_enable_cache",
    "37:",
    // Fill CAR by zeroing (fills cache as side effect).
    "movl $38f, %esp",
    "jmp _car_fill_stosl",
    "38:",
    // Disable cache to change MTRRs.
    "movl $39f, %esp",
    "jmp _car_disable_cache",
    "39:",
    // Set ROM MTRR for XIP.
    "movl $40f, %esp",
    "jmp _car_setup_rom_mtrr",
    "40:",
    // Re-enable cache.
    "movl $41f, %esp",
    "jmp _car_enable_cache",
    "41:",
    // Set up stack (inline).
    "movl $_ecar_stack, %esp",
    "andl $0xFFFFFFF0, %esp",
    "jmp _car_done",
    // ==================================================================
    // Path: P3 (family 6, model < 0x0E)
    // ==================================================================
    "_car_p3:",
    // POST 0x66: P6/P3-style CAR path selected.
    "movb $0x66, %al",
    "outb %al, $0x80",
    "movl $50f, %esp",
    "jmp _car_clear_fixed_mtrrs",
    "50:",
    "movl $51f, %esp",
    "jmp _car_clear_var_mtrrs",
    "51:",
    // Default type = UC.
    "movl $0x2FF, %ecx",
    "rdmsr",
    "andl $0xFFFFF300, %eax",
    "wrmsr",
    "movl $52f, %esp",
    "jmp _car_physmask_high",
    "52:",
    "movl $53f, %esp",
    "jmp _car_setup_mtrrs",
    "53:",
    "movl $54f, %esp",
    "jmp _car_enable_mtrrs",
    "54:",
    "movl $55f, %esp",
    "jmp _car_enable_cache",
    "55:",
    "movl $56f, %esp",
    "jmp _car_fill_stosl",
    "56:",
    "movl $57f, %esp",
    "jmp _car_disable_cache",
    "57:",
    "movl $58f, %esp",
    "jmp _car_setup_rom_mtrr",
    "58:",
    "movl $59f, %esp",
    "jmp _car_enable_cache",
    "59:",
    // Set up stack (inline).
    "movl $_ecar_stack, %esp",
    "andl $0xFFFFFFF0, %esp",
    "jmp _car_done",
    // ==================================================================
    // Path: Netburst / P4 (family 0xF)
    // ==================================================================
    "_car_netburst:",
    // POST 0x67: NetBurst/P4 CAR path selected.
    "movb $0x67, %al",
    "outb %al, $0x80",
    // Check if BSP.
    "movl $0x1B, %ecx", // LAPIC_BASE_MSR
    "rdmsr",
    "andl $0x100, %eax", // BSP flag
    "jz _car_nb_ap_halt",
    "movl $60f, %esp",
    "jmp _car_clear_fixed_mtrrs",
    "60:",
    "movl $61f, %esp",
    "jmp _car_clear_var_mtrrs",
    "61:",
    // Default type = UC.
    "movl $0x2FF, %ecx",
    "rdmsr",
    "andl $0xFFFFF300, %eax",
    "wrmsr",
    "movl $62f, %esp",
    "jmp _car_physmask_high",
    "62:",
    // Preload PHYSMASK high + LAPIC enable.
    "xorl %eax, %eax",
    "movl $0x201, %ecx",
    "wrmsr",
    "movl $0x203, %ecx",
    "wrmsr",
    // Enable LAPIC at default base.
    "movl $0x1B, %ecx",
    "rdmsr",
    "andl $0xFFFFF000, %eax",
    "orl $0xFEE00900, %eax", // default base + enable
    "wrmsr",
    // Send INIT IPI.
    "movl $63f, %esp",
    "jmp _car_send_init_ipi",
    "63:",
    "movl $64f, %esp",
    "jmp _car_setup_mtrrs",
    "64:",
    "movl $65f, %esp",
    "jmp _car_enable_mtrrs",
    "65:",
    // L2 enable — CPUID-gated for family 6 models only.
    "movl %ebx, %eax", // saved CPUID signature
    "andl $0x0F00, %eax",
    "cmpl $0x0600, %eax",
    "jne _car_nb_skip_l2",
    "movl $66f, %esp",
    "jmp _car_try_enable_l2",
    "66:",
    "_car_nb_skip_l2:",
    // Cache ROM for microcode fetch.
    "movl $67f, %esp",
    "jmp _car_setup_rom_mtrr",
    "67:",
    "movl $68f, %esp",
    "jmp _car_enable_cache",
    "68:",
    // Disable cache to change MTRRs safely.
    "movl $69f, %esp",
    "jmp _car_disable_cache",
    "69:",
    // Family F quirk: disable WRPROT MTRR.
    "movl %ebx, %eax",
    "shrl $8, %eax",
    "andl $0x0F, %eax",
    "cmpl $0x0F, %eax",
    "jne _car_nb_keep_rom",
    // Disable ROM MTRR for family F.
    "movl $0x203, %ecx", // MTRR_PHYS_MASK(1)
    "rdmsr",
    "andl $0xFFFFF7FF, %eax", // clear VALID
    "wrmsr",
    "jmp _car_nb_fill",
    "_car_nb_keep_rom:",
    "movl $70f, %esp",
    "jmp _car_setup_rom_mtrr",
    "70:",
    "_car_nb_fill:",
    "movl $71f, %esp",
    "jmp _car_enable_cache",
    "71:",
    // Fill + zero CAR.
    "movl $72f, %esp",
    "jmp _car_fill_stosl",
    "72:",
    // Set up stack (inline).
    "movl $_ecar_stack, %esp",
    "andl $0xFFFFFFF0, %esp",
    "jmp _car_done",
    // AP halt (Netburst only — APs loop here).
    "_car_nb_ap_halt:",
    // POST 0xfe: AP halted during CAR setup.
    "movb $0xfe, %al",
    "outb %al, $0x80",
    "movl %cr0, %eax",
    "andl $0x9FFFFFFF, %eax",
    "movl %eax, %cr0",
    "cli",
    "4: hlt",
    "jmp 4b",
    // ==================================================================
    // Common exit — CAR is live, %esp = stack in CAR.
    // Return to caller via %ebp (set before jmp _car_setup).
    // ==================================================================
    "_car_done:",
    // POST 0x6f: CAR setup complete; returning to 32-bit entry.
    "movb $0x6f, %al",
    "outb %al, $0x80",
    "jmp *%ebp",
    // Fixed MTRR list (shared by all paths).
    "_fixed_mtrr_list:",
    ".word 0x250", // MTRR_FIX_64K_00000
    ".word 0x258", // MTRR_FIX_16K_80000
    ".word 0x259", // MTRR_FIX_16K_A0000
    ".word 0x268", // MTRR_FIX_4K_C0000
    ".word 0x269", // MTRR_FIX_4K_C8000
    ".word 0x26A", // MTRR_FIX_4K_D0000
    ".word 0x26B", // MTRR_FIX_4K_D8000
    ".word 0x26C", // MTRR_FIX_4K_E0000
    ".word 0x26D", // MTRR_FIX_4K_E8000
    ".word 0x26E", // MTRR_FIX_4K_F0000
    ".word 0x26F", // MTRR_FIX_4K_F8000
    "_fixed_mtrr_list_end:",
    options(att_syntax),
);

// Direct native-client translation has its own provenance and section;
// it shares the stackless helpers above without changing legacy paths.
core::arch::global_asm!(include_str!("car_enhanced_nem.S"), options(att_syntax));

// _car_setup is a global_asm label, not an extern "C" function.
// It MUST be invoked via jmp (not call) because there is no stack
// before CAR is enabled.  The caller stores a continuation address
// in %ebp and jumps:
//
//     lea post_car, %ebp
//     jmp _car_setup
//   post_car:
//     // CAR is live, %esp = stack, proceed with BSS clear etc.
//
// CAR teardown lives in car_teardown.rs — it runs at the start of the
// *next* stage (ramstage), after the stack has moved to DRAM. It cannot
// run in the same stage that set up CAR because it destroys the cache
// backing the current stack and BSS.
