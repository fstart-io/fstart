//! RISC-V 64-bit entry, CSR helpers, and OpenSBI handoff.

#[cfg(not(feature = "platform-entry"))]
use core::arch::global_asm;

#[cfg(not(feature = "platform-entry"))]
global_asm!(
    r#"
    .section .text.entry
    .global _start
_start:
    // Save boot arguments before any register is clobbered.
    // QEMU / boot ROM passes: a0 = mhartid, a1 = DTB address.
    //
    // Following coreboot's approach (src/arch/riscv/bootblock.S): save DTB
    // in the mscratch CSR which is immune to stack overflow. The hart ID
    // can always be re-read from mhartid.
    csrw mscratch, a1

    // --- Multi-hart parking ---
    // Park all harts except the designated boot hart. On the SiFive FU740,
    // hart 0 is the S7 monitor core (rv64imac, no S-mode) and hart 1 is
    // the first U74 application core. _boot_hart_id is defined in the
    // linker script from the board config.
    csrr t0, mhartid
    // Load the boot hart ID from a word embedded in the code stream.
    // The linker fills _boot_hart_id (an absolute symbol = the hart ID
    // value). We store it in a .word and load it PC-relative to avoid
    // issues with `la` on small absolute values.
    lla  t1, .Lboot_hart_val
    lw   t1, 0(t1)
    bne  t0, t1, .Lpark_hart
    j    .Lboot_hart_ok

    .balign 4
.Lboot_hart_val:
    .word _boot_hart_id

.Lboot_hart_ok:

    // --- Boot hart continues ---

    // Set up stack pointer (grows downward)
    la sp, _stack_top

    // Copy .data initializers from ROM to RAM.
    // _data_load = LMA (ROM), _data_start/_data_end = VMA (RAM).
    la t0, _data_load
    la t1, _data_start
    la t2, _data_end
1:
    bgeu t1, t2, 2f
    ld t3, 0(t0)
    sd t3, 0(t1)
    addi t0, t0, 8
    addi t1, t1, 8
    j 1b
2:
    // Clear BSS section
    la t0, _bss_start
    la t1, _bss_end
3:
    bgeu t0, t1, 4f
    sd zero, 0(t0)
    addi t0, t0, 8
    j 3b
4:
    // Jump to Rust entry point.
    // a0 = handoff_ptr = 0 (no inter-stage handoff on RISC-V yet).
    li a0, 0
    call fstart_main
    // Should never return; fall through to park

    // --- Non-boot harts park here ---
    // Wait for IPI from SBI firmware (OpenSBI will wake secondary harts
    // via CLINT when Linux calls SBI_EXT_HSM / sbi_hart_start).
.Lpark_hart:
    wfi
    j .Lpark_hart
    "#
);

unsafe extern "Rust" {
    #[expect(
        dead_code,
        reason = "called from the entry assembly, which dead-code analysis cannot see"
    )]
    fn fstart_main(handoff_ptr: usize) -> !;
}

/// M-mode only (`mhartid`).
pub fn boot_hart_id() -> u64 {
    let id: u64;
    // SAFETY: a read-only CSR access; M-mode, where the stage runs.
    unsafe {
        core::arch::asm!("csrr {}, mhartid", out(reg) id);
    }
    id
}

// OpenSBI enters its next stage in S-mode with a0 = hart ID and a1 = FDT.
#[cfg(feature = "riscv64-sbi-resume")]
core::arch::global_asm!(
    r#"
    .section .text
    .balign 4
    .global _sbi_resume_trampoline
_sbi_resume_trampoline:
    la sp, _stack_top
    call fstart_sbi_resume
1:
    wfi
    j 1b
"#
);

/// Address OpenSBI should enter after its M-mode initialization.
#[cfg(feature = "riscv64-sbi-resume")]
pub fn sbi_resume_trampoline() -> u64 {
    unsafe extern "C" {
        fn _sbi_resume_trampoline();
    }
    _sbi_resume_trampoline as *const () as usize as u64
}

// PIC copy trampoline: a3 = src, a6 = dst/entry, a5 = len; preserves a0/a1/a2.
core::arch::global_asm!(
    r#"
    .section .text
    .balign 4
    .global _sbi_copy_trampoline
    .global _sbi_copy_trampoline_end
_sbi_copy_trampoline:
    mv   a4, a6          // a4 = write pointer (starts at entry/dst)
1:
    beqz a5, 2f           // if remaining == 0, done
    lbu  t0, 0(a3)        // load byte from src
    sb   t0, 0(a4)        // store byte to dst
    addi a3, a3, 1
    addi a4, a4, 1
    addi a5, a5, -1
    j    1b
2:
    fence rw, rw
    fence.i
    jr   a6               // jump to firmware entry point
_sbi_copy_trampoline_end:
    "#
);

/// M-mode only: reads the DTB address saved in `mscratch` by `_start`.
pub fn boot_dtb_addr() -> u64 {
    let addr: u64;
    // SAFETY: reading mscratch retrieves the DTB address saved by _start.
    // M-mode only: S-mode code gets the DTB from the SBI entry arguments.
    unsafe {
        core::arch::asm!("csrr {}, mscratch", out(reg) addr);
    }
    addr
}

/// OpenSBI `fw_dynamic_info` (passed in `a2`; ref OpenSBI `include/sbi/fw_dynamic.h`).
#[derive(Debug)]
#[repr(C)]
pub struct FwDynamicInfo {
    pub magic: u64,
    pub version: u64,
    pub next_addr: u64,
    /// `1` = Supervisor mode.
    pub next_mode: u64,
    pub options: u64,
    pub boot_hart: u64,
}

impl FwDynamicInfo {
    pub const MAGIC: u64 = 0x4942534f; // "OSBI"
    pub const VERSION: u64 = 2;
    pub const MODE_S: u64 = 1;

    pub fn new(kernel_addr: u64, boot_hart: u64) -> Self {
        Self {
            magic: Self::MAGIC,
            version: Self::VERSION,
            next_addr: kernel_addr,
            next_mode: Self::MODE_S,
            options: 0,
            boot_hart,
        }
    }
}

/// Jump to an SBI firmware (OpenSBI / RustSBI) using the fw_dynamic
/// protocol, which then enters the configured next stage in S-mode.
///
/// Register convention on entry to SBI firmware:
/// - `a0` = boot hart ID
/// - `a1` = DTB address (for Linux, passed through by SBI)
/// - `a2` = pointer to `FwDynamicInfo`
///
/// # Safety
///
/// The caller must ensure all addresses are valid and the SBI binary
/// is loaded at `sbi_addr`.
pub fn boot_sbi(sbi_addr: u64, hart_id: u64, dtb_addr: u64, info: &FwDynamicInfo) -> ! {
    // SAFETY: caller guarantees all addresses are valid mapped memory and firmware is
    // at sbi_addr; this is a non-returning M-mode to S-mode transition.
    unsafe {
        // Use explicit register constraints for a0/a1/a2 so the compiler
        // places values directly — avoids clobbering `{sbi}` with `mv`
        // instructions (the compiler is free to pick any register for
        // `{sbi}`, guaranteed not to be a0/a1/a2).
        core::arch::asm!(
            // Ensure stores to the SBI region are visible and the
            // I-cache fetches the new instructions (not stale FFS data).
            "fence rw, rw",
            "fence.i",
            "jr {sbi}",
            sbi = in(reg) sbi_addr,
            in("a0") hart_id,
            in("a1") dtb_addr,
            in("a2") info as *const FwDynamicInfo as u64,
            options(noreturn),
        );
    }
}

pub fn boot_linux(params: &fstart_core::services::BootLinuxParams<'_>) -> ! {
    let info = FwDynamicInfo::new(params.kernel_addr, params.hart_id);
    boot_sbi(params.fw_addr, params.hart_id, params.dtb_addr, &info)
}

/// Request a system reset from S-mode through OpenSBI's SRST extension.
///
/// The caller must already be executing under SBI firmware. If OpenSBI
/// returns instead of resetting, wait forever rather than returning to UEFI.
pub fn sbi_system_reset(reset_type: u64) -> ! {
    const SBI_EXT_SRST: u64 = 0x5352_5354;
    let error: i64;
    // SAFETY: `ecall` is the RISC-V SBI calling convention in S-mode.
    unsafe {
        core::arch::asm!(
            "ecall",
            inlateout("a0") reset_type as i64 => error,
            in("a1") 0_u64,
            in("a6") 0_u64,
            in("a7") SBI_EXT_SRST,
            options(nostack),
        );
    }
    let _ = error;
    halt()
}

/// Copy an SBI firmware blob to its load address, then jump to it
/// using the fw_dynamic protocol.
///
/// This is needed when the firmware's load address overlaps with the
/// currently-executing code (e.g., both at 0x80000000). The copy +
/// jump is performed from a position-independent trampoline that is
/// first copied to a safe location (near the stack top) so it
/// survives the firmware overwrite.
///
/// # Safety
///
/// - `fw_src` and `fw_dst` must point to valid memory.
/// - `fw_len` must be the exact size of the firmware binary.
/// - The trampoline destination (`trampoline_addr`) must be in safe
///   RAM that won't be overwritten by the firmware copy.
/// - All other payload files must already be loaded.
pub fn copy_and_boot_sbi(
    fw_src: *const u8,
    fw_dst: u64,
    fw_len: usize,
    hart_id: u64,
    dtb_addr: u64,
    info: &FwDynamicInfo,
    trampoline_addr: u64,
) -> ! {
    // Copy the trampoline (defined in assembly below) to a safe
    // high-memory location, then jump to it.  The trampoline copies
    // the firmware blob from FFS to its load address and jumps.

    unsafe extern "C" {
        fn _sbi_copy_trampoline();
        fn _sbi_copy_trampoline_end();
    }
    let tramp_src = _sbi_copy_trampoline as *const u8;
    let tramp_end = _sbi_copy_trampoline_end as *const u8;
    let tramp_size = tramp_end as usize - tramp_src as usize;
    let tramp_dst = trampoline_addr as *mut u8;

    // Copy trampoline to safe location.
    // SAFETY: trampoline_addr is in safe high RAM (near stack top).
    unsafe {
        core::ptr::copy_nonoverlapping(tramp_src, tramp_dst, tramp_size);
    }

    // Flush I-cache for the trampoline region.
    // SAFETY: fence instructions are always safe.
    unsafe {
        core::arch::asm!("fence rw, rw");
        core::arch::asm!("fence.i");
    }

    // Jump to the trampoline with all parameters in registers.
    // a3 = src, a4 = dst, a5 = len, a6 = entry point (same as dst)
    // SAFETY: all addresses are valid, trampoline is at trampoline_addr.
    unsafe {
        core::arch::asm!(
            "jr {tramp}",
            tramp = in(reg) trampoline_addr,
            in("a0") hart_id,
            in("a1") dtb_addr,
            in("a2") info as *const FwDynamicInfo as u64,
            in("a3") fw_src as u64,
            in("a4") fw_dst,
            in("a5") fw_len,
            in("a6") fw_dst, // entry point = destination base
            options(noreturn),
        );
    }
}

#[inline(always)]
pub fn halt() -> ! {
    loop {
        // SAFETY: wfi is a hint instruction that is always safe to execute; it waits
        // for the next interrupt.
        unsafe {
            core::arch::asm!("wfi");
        }
    }
}

/// Jump to an address, transferring control unconditionally.
///
/// Used by `StageLoad` and `PayloadLoad` to transfer control to the
/// next stage or payload after loading it into memory.
///
/// # Safety
///
/// The caller must ensure:
/// - `addr` points to valid executable code
/// - The stack and BSS will be set up by the target code (its own `_start`)
/// - This function never returns
#[inline(always)]
pub fn jump_to(addr: u64) -> ! {
    // SAFETY: caller guarantees entry is a valid code address in mapped memory; this
    // is a non-returning jump.
    unsafe {
        core::arch::asm!(
            "jr {0}",
            in(reg) addr,
            options(noreturn),
        );
    }
}

/// Jump to an address, passing a handoff address in `a0`.
///
/// Same as [`jump_to`], plus: `handoff_addr` must point to a valid
/// serialized `StageHandoff` in DRAM (or be 0 for no handoff).
///
/// On RISC-V the convention is to pass the handoff address in `a0`.
/// The next stage's `_start` saves `a0` and makes it available via
/// [`boot_hart_id`] or a dedicated handoff reader.
#[inline(always)]
pub fn jump_to_with_handoff(addr: u64, handoff_addr: usize) -> ! {
    // SAFETY: caller guarantees entry and handoff_ptr are valid addresses in mapped
    // memory.
    unsafe {
        core::arch::asm!(
            "jr {addr}",
            addr = in(reg) addr,
            in("a0") handoff_addr,
            options(noreturn),
        );
    }
}
