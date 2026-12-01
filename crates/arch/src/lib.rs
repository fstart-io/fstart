//! Architecture-specific utilities.
//!
//! Provides delay functions, processor halt, and other low-level operations
//! that vary between CPU architectures (ARMv7-A, AArch64, RISC-V, x86_64).

#![no_std]

#[cfg(any(feature = "alloc", test))]
extern crate alloc;

pub mod messages;

#[cfg(all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64")))]
extern crate x86 as x86_crate;

// ---------------------------------------------------------------------------
// udelay — microsecond delay (generic spin loop)
// ---------------------------------------------------------------------------

#[cfg(all(
    not(all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64"))),
    not(all(feature = "aarch64", target_arch = "aarch64")),
    any(
        feature = "armv7",
        feature = "armv5te",
        feature = "aarch64",
        feature = "riscv64"
    )
))]
pub fn udelay(us: u32) {
    for _ in 0..us.saturating_mul(100) {
        core::hint::spin_loop();
    }
}

#[cfg(all(feature = "aarch64", target_arch = "aarch64"))]
pub use aarch64::{set_cntfrq, udelay};
#[cfg(all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64")))]
pub use x86::udelay;
#[cfg(all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64")))]
pub use x86::wait_us;

#[cfg(all(feature = "aarch64", target_arch = "aarch64"))]
pub mod aarch64;
#[cfg(all(feature = "armv5te", target_arch = "arm"))]
pub mod armv5te;
#[cfg(all(feature = "armv7", target_arch = "arm"))]
pub mod armv7;
#[cfg(all(feature = "riscv64", target_arch = "riscv64"))]
pub mod riscv64;
/// x86 CPU primitives and the stage runtime ([`x86::boot`]), shared by the
/// long-mode (`x86_64`) and 32-bit protected-mode (`x86`) targets. The
/// `x86_64` feature name predates protected-mode support and covers both.
#[cfg(all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64")))]
pub mod x86;
// ---------------------------------------------------------------------------
// mdelay — millisecond delay
// ---------------------------------------------------------------------------

#[cfg(any(
    feature = "armv7",
    feature = "armv5te",
    feature = "aarch64",
    feature = "riscv64",
))]
pub fn mdelay(ms: u32) {
    for _ in 0..ms {
        udelay(1000);
    }
}

// ---------------------------------------------------------------------------
// sdelay — cycle-accurate delay (ARM only)
// ---------------------------------------------------------------------------

#[cfg(all(feature = "armv7", target_arch = "arm"))]
pub fn sdelay(count: u32) {
    unsafe {
        core::arch::asm!(
            "2:",
            "subs {cnt}, {cnt}, #1",
            "bne 2b",
            cnt = inout(reg) count => _,
            options(nostack, nomem, preserves_flags),
        );
    }
}

#[cfg(all(feature = "aarch64", target_arch = "aarch64"))]
pub fn sdelay(count: u32) {
    if count == 0 {
        return;
    }
    unsafe {
        core::arch::asm!(
            "2:",
            "subs {cnt:w}, {cnt:w}, #1",
            "b.ne 2b",
            cnt = inout(reg) count => _,
            options(nostack, nomem),
        );
    }
}

#[cfg(all(feature = "riscv64", target_arch = "riscv64"))]
pub fn sdelay(count: u32) {
    if count == 0 {
        return;
    }
    let count = u64::from(count);
    unsafe {
        core::arch::asm!(
            "2:",
            "addi {cnt}, {cnt}, -1",
            "bnez {cnt}, 2b",
            cnt = inout(reg) count => _,
            options(nostack, nomem),
        );
    }
}

#[cfg(not(any(
    all(feature = "armv7", target_arch = "arm"),
    all(feature = "aarch64", target_arch = "aarch64"),
    all(feature = "riscv64", target_arch = "riscv64"),
)))]
pub fn sdelay(_count: u32) {}

// ---------------------------------------------------------------------------
// set_cntfrq — ARM Generic Timer frequency register
// ---------------------------------------------------------------------------

/// Program the ARM Generic Timer frequency register (CNTFRQ).
///
/// The CNTFRQ register tells software (Linux, other OSes) the tick rate
/// of the Generic Timer.  It is NOT automatically set by hardware — the
/// boot firmware must program it.
///
/// Must be called from secure mode — CNTFRQ is a banked secure register
/// and writes from non-secure state are silently ignored.
///
/// On Allwinner ARMv7 SoCs, the Generic Timer is clocked from OSC24M,
/// so `freq` should be `24_000_000`.
///
/// U-Boot does this in `board_init()` (board/sunxi/board.c) and again
/// in `_nonsec_init()` (arch/arm/cpu/armv7/nonsec_virt.S) as a safety
/// net before the secure→non-secure transition.
#[cfg(all(feature = "armv7", target_arch = "arm"))]
pub fn set_cntfrq(freq: u32) {
    // SAFETY: writing CNTFRQ from secure SVC mode is architecturally
    // defined.  We first check that the Generic Timer extension is
    // present (ID_PFR1 bits [19:16] != 0), matching U-Boot's guard.
    unsafe {
        core::arch::asm!(
            // Read ID_PFR1 to check for Generic Timer extension.
            "mrc p15, 0, {tmp}, c0, c1, 1",
            "and {tmp}, {tmp}, #0x000F0000",  // bits [19:16] = GenTimer
            "cmp {tmp}, #0",
            "beq 1f",                         // skip if no Generic Timer
            "mcr p15, 0, {freq}, c14, c0, 0", // write CNTFRQ
            "1:",
            tmp = out(reg) _,
            freq = in(reg) freq,
            options(nomem, nostack),
        );
    }
}

/// No-op on non-ARM targets.
#[cfg(not(any(
    all(feature = "armv7", target_arch = "arm"),
    all(feature = "aarch64", target_arch = "aarch64"),
)))]
pub fn set_cntfrq(_freq: u32) {}

// ---------------------------------------------------------------------------
// halt — put processor in low-power wait state
// ---------------------------------------------------------------------------

#[cfg(all(feature = "armv7", target_arch = "arm"))]
pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("wfe") };
    }
}

#[cfg(all(feature = "armv5te", target_arch = "arm"))]
pub fn halt() -> ! {
    loop {
        armv5te::wait_for_interrupt();
    }
}

#[cfg(all(feature = "aarch64", target_arch = "aarch64"))]
pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("wfe") };
    }
}

#[cfg(all(feature = "riscv64", target_arch = "riscv64"))]
pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("wfi") };
    }
}

#[cfg(all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64")))]
pub fn halt() -> ! {
    loop {
        // SAFETY: `hlt` puts the CPU in a low-power wait state until the
        // next interrupt. In firmware context interrupts are typically
        // disabled, so this is effectively a permanent halt.
        unsafe { core::arch::asm!("hlt", options(nostack, nomem, preserves_flags)) };
    }
}

#[cfg(not(any(
    all(feature = "armv7", target_arch = "arm"),
    all(feature = "armv5te", target_arch = "arm"),
    all(feature = "aarch64", target_arch = "aarch64"),
    all(feature = "riscv64", target_arch = "riscv64"),
    all(feature = "x86_64", any(target_arch = "x86", target_arch = "x86_64")),
)))]
pub fn halt() -> ! {
    loop {
        core::hint::spin_loop();
    }
}
