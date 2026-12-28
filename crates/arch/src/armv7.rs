//! ARMv7-A entry and handoff helpers.

#[cfg(target_arch = "arm")]
use core::arch::global_asm;

#[cfg(all(target_arch = "arm", not(feature = "platform-pre-stack")))]
global_asm!(
    ".section .text.pre_stack\n\
     .weak fstart_pre_stack_entry\n\
     fstart_pre_stack_entry:\n\
     bx lr\n"
);

#[cfg(target_arch = "arm")]
global_asm!(
    r#"
    .section .text.entry
    .global _start
    .global _exception_hang
    .arm
    @ VBAR takes a multiple of 32.
    .balign 32
_start:
    b reset
    ldr pc, _undefined_addr
    ldr pc, _swi_addr
    ldr pc, _prefetch_addr
    ldr pc, _data_addr
    ldr pc, _reserved_addr
    ldr pc, _irq_addr
    ldr pc, _fiq_addr

_undefined_addr: .word _exception_hang
_swi_addr:       .word _exception_hang
_prefetch_addr:  .word _exception_hang
_data_addr:      .word _exception_hang
_reserved_addr:  .word _exception_hang
_irq_addr:       .word _exception_hang
_fiq_addr:       .word _exception_hang
                .word 0xdeadbeef

_exception_hang:
    b _exception_hang

reset:
    mov r6, r0

    @ SoC code may preserve BROM state before this generic entry changes it.
    bl fstart_pre_stack_entry

    @ Match the ARMv7 reset-mode sequence: do not use cpsid to leave HYP.
    mrc p15, 0, r0, c0, c1, 1
    and r0, r0, #0xf000
    cmp r0, #0x1000
    beq switch_to_hypervisor
switch_to_hypervisor_ret:
    mrs r0, cpsr
    and r1, r0, #0x1f
    teq r1, #0x1a
    bicne r0, r0, #0x1f
    orrne r0, r0, #0x13
    orr r0, r0, #0xc0
    msr cpsr, r0

    mrc p15, 0, r0, c1, c0, 0
    bic r0, r0, #0x2000
    mcr p15, 0, r0, c1, c0, 0
    ldr r0, =_start
    mcr p15, 0, r0, c12, c0, 0

    mrc p15, 0, r0, c1, c0, 1
    orr r0, r0, #(1 << 6)
    mcr p15, 0, r0, c1, c0, 1
    mov r0, #0
    mcr p15, 0, r0, c8, c7, 0
    mcr p15, 0, r0, c7, c5, 0
    mcr p15, 0, r0, c7, c5, 6
    dsb
    isb
    mrc p15, 0, r0, c1, c0, 0
    bic r0, r0, #0x2000
    bic r0, r0, #0x7
    orr r0, r0, #0x2
    orr r0, r0, #0x800
    orr r0, r0, #0x1000
    mcr p15, 0, r0, c1, c0, 0

    ldr r0, =_stack_top
    bic r0, r0, #7
    mov sp, r0

    @ Copy initialized data from ROM LMA to RAM VMA before BSS clear.
    ldr r0, =_data_load
    ldr r1, =_data_start
    ldr r2, =_data_end
1:
    cmp r1, r2
    ldrlo r3, [r0], #4
    strlo r3, [r1], #4
    blo 1b

    ldr r0, =_bss_start
    ldr r1, =_bss_end
    mov r2, #0
2:
    cmp r0, r1
    strlo r2, [r0]
    addlo r0, r0, #4
    blo 2b

    mov r0, r6
    bl fstart_main
2:
    wfe
    b 2b
switch_to_hypervisor:
    b switch_to_hypervisor_ret

    .ltorg
    "#
);

#[cfg(target_arch = "arm")]
pub use crate::arm_sections::TranslationTable;

/// Normal memory, cached write-back with write allocation (TEX, C and B). The
/// Cortex-A7 does not cache write-through memory.
#[cfg(target_arch = "arm")]
const WRITE_BACK: u32 = 1 << 12 | 1 << 3 | 1 << 2;
/// Strongly ordered, without instruction fetches.
#[cfg(target_arch = "arm")]
const UNCACHED: u32 = 1 << 4;

/// Map the address space flat in 1 MiB sections and turn on the MMU and the
/// D-cache. Sections wholly inside a `cached` range (start, size) are
/// cached write-back, everything else stays uncached and never executes.
///
/// [`disable_dcache`] has to run before the next stage or payload starts.
///
/// # Safety
///
/// The `cached` ranges hold the running code and are memory without read side
/// effects that nothing but this CPU writes while the D-cache is on. The
/// D-cache was not on since the CPU's reset, which leaves it empty.
#[cfg(target_arch = "arm")]
pub unsafe fn enable_dcache(table: &'static mut TranslationTable, cached: &[(u64, u64)]) {
    let table = table.map_flat(cached, WRITE_BACK, UNCACHED);
    // SAFETY: the table is written to memory (D-cache off) and maps every
    // address to itself, so execution continues where it is. Domain 0 client,
    // short descriptors from TTBR0 alone, then the MMU and D-cache on without
    // TEX remap and access flag.
    unsafe {
        core::arch::asm!(
            "dsb",
            "mcr p15, 0, {zero}, c8, c7, 0",
            "mcr p15, 0, {client}, c3, c0, 0",
            "mcr p15, 0, {zero}, c2, c0, 2",
            "mcr p15, 0, {table}, c2, c0, 0",
            "dsb",
            "isb",
            "mrc p15, 0, {ctrl}, c1, c0, 0",
            "bic {ctrl}, {ctrl}, #0x30000000",
            "orr {ctrl}, {ctrl}, #0x5",
            "mcr p15, 0, {ctrl}, c1, c0, 0",
            "isb",
            zero = in(reg) 0u32,
            client = in(reg) 1u32,
            table = in(reg) table,
            ctrl = out(reg) _,
            options(nostack, preserves_flags)
        );
    }
}

// Runs from registers alone while the D-cache goes off: the stack may still
// be in it.
#[cfg(target_arch = "arm")]
global_asm!(
    r#"
    .section .text._disable_dcache,"ax",%progbits
    .global _disable_dcache
    .type _disable_dcache, %function
    .arm
_disable_dcache:
    push {{r4-r8, lr}}
    mrc p15, 0, r0, c1, c0, 0
    bic r0, r0, #0x4
    mcr p15, 0, r0, c1, c0, 0
    isb
    dmb

    @ Clean and invalidate every set and way of the levels up to the point
    @ of coherency; r0 = level in the format of CSSELR.
    mrc p15, 1, r1, c0, c0, 1
    ubfx r2, r1, #24, #3
    lsl r2, r2, #1
    mov r0, #0
1:
    cmp r0, r2
    bhs 5f
    add r3, r0, r0, lsr #1
    lsr r3, r1, r3
    and r3, r3, #7
    cmp r3, #2
    blo 4f
    mcr p15, 2, r0, c0, c0, 0
    isb
    mrc p15, 1, r3, c0, c0, 0
    and r4, r3, #7
    add r4, r4, #4
    ubfx r5, r3, #3, #10
    clz r6, r5
    ubfx r7, r3, #13, #15
2:
    mov r8, r5
3:
    orr r3, r0, r8, lsl r6
    orr r3, r3, r7, lsl r4
    mcr p15, 0, r3, c7, c14, 2
    subs r8, r8, #1
    bpl 3b
    subs r7, r7, #1
    bpl 2b
4:
    add r0, r0, #2
    b 1b
5:
    mov r0, #0
    mcr p15, 2, r0, c0, c0, 0
    dsb

    @ MMU off, then drop TLBs, I-cache and branch predictor.
    mrc p15, 0, r1, c1, c0, 0
    bic r1, r1, #0x1
    mcr p15, 0, r1, c1, c0, 0
    isb
    mcr p15, 0, r0, c8, c7, 0
    mcr p15, 0, r0, c7, c5, 0
    mcr p15, 0, r0, c7, c5, 6
    dsb
    isb
    pop {{r4-r8, pc}}
    "#
);

/// Write the D-cache back and turn it and the MMU off, as the next stage or
/// payload expects it, and let instruction fetch see the code just loaded.
/// Works with the D-cache off as well.
#[cfg(target_arch = "arm")]
pub fn disable_dcache() {
    unsafe extern "C" {
        fn _disable_dcache();
    }
    // SAFETY: the running code is mapped flat if the MMU is on, so turning it
    // off changes no address; all dirty lines go to memory.
    unsafe { _disable_dcache() }
}

/// Jump unconditionally to an ARMv7 stage or payload entry.
#[cfg(target_arch = "arm")]
#[inline(always)]
pub fn jump_to(addr: u64) -> ! {
    let addr = addr as u32;
    // SAFETY: caller provides a valid executable ARM entry point.
    unsafe { core::arch::asm!("bx {addr}", addr = in(reg) addr, options(noreturn)) }
}

/// Jump to an ARMv7 entry with a handoff pointer in `r0`.
#[cfg(target_arch = "arm")]
#[inline(always)]
pub fn jump_to_with_handoff(addr: u64, handoff_addr: usize) -> ! {
    let addr = addr as u32;
    let handoff_addr = handoff_addr as u32;
    // SAFETY: caller provides a valid entry point and handoff buffer.
    unsafe {
        core::arch::asm!(
            "bx {addr}",
            addr = in(reg) addr,
            in("r0") handoff_addr,
            options(noreturn),
        )
    }
}

/// Disable the I-cache and branch predictor before Linux handoff.
#[cfg(target_arch = "arm")]
pub fn cleanup_before_linux() {
    // SAFETY: cache maintenance is valid from secure ARMv7 firmware.
    unsafe {
        core::arch::asm!(
            "mrc p15, 0, r0, c1, c0, 0",
            "bic r0, r0, #(1 << 12)",
            "mcr p15, 0, r0, c1, c0, 0",
            "isb",
            "mov r0, #0",
            "mcr p15, 0, r0, c7, c5, 0",
            "mcr p15, 0, r0, c7, c5, 6",
            "dsb",
            "isb",
            out("r0") _,
            options(nomem, nostack),
        );
    }
}

/// Clean up ARM state and boot a Linux kernel using its DT-only protocol.
#[cfg(target_arch = "arm")]
pub fn boot_linux(params: &fstart_core::services::BootLinuxParams<'_>) -> ! {
    cleanup_before_linux();
    boot_linux_direct(params.kernel_addr, params.dtb_addr)
}

/// Boot a Linux kernel using the ARM DT-only protocol.
#[cfg(target_arch = "arm")]
#[inline(always)]
pub fn boot_linux_direct(kernel_addr: u64, dtb_addr: u64) -> ! {
    let kernel = kernel_addr as u32;
    let dtb = dtb_addr as u32;
    // SAFETY: caller supplies a valid ARM kernel and DTB in RAM.
    unsafe {
        core::arch::asm!(
            "cpsid aif, #0x13",
            "bx {kernel}",
            kernel = in(reg) kernel,
            in("r0") 0u32,
            in("r1") 0xffff_ffffu32,
            in("r2") dtb,
            options(noreturn),
        )
    }
}
