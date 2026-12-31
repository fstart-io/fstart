//! One stage starting another at its reset entry, and how the second one
//! knows. The proof is the address `_start` ran at: a reset only ever runs
//! the image in the reset flash, whatever RAM and the registers still hold.

use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

#[unsafe(no_mangle)]
static BOOT_ENTRY_ADDR: AtomicU64 = AtomicU64::new(0);

/// Where this stage's `_start` was entered. For a stage that relocates
/// itself this is the copy it came from, not its link address.
pub fn entry_address() -> u64 {
    BOOT_ENTRY_ADDR.load(Ordering::Relaxed)
}

unsafe extern "C" {
    fn fstart_enter_stage(entry: u64, dtb: u64, el3: u64) -> !;
}

// The next stage relocates over this one and its page tables, and clears them
// with translation off. So EL1's MMU and data cache go off here, and nothing
// may touch memory until the caches are written back.
//
// Without our EL3 vectors the next stage starts where this one ended up, EL1.
global_asm!(
    r#"
    .section .text.fstart_enter_stage, "ax"
    .balign 4
    .global fstart_enter_stage
    .type fstart_enter_stage, @function
fstart_enter_stage:
    msr daifset, #0xf
    mrs x3, sctlr_el1
    bic x3, x3, #(1 << 0)       // M
    bic x3, x3, #(1 << 2)       // C
    msr sctlr_el1, x3
    isb
    cbz x2, 1f
    b   fstart_enter_bl31       // branches to x0 at EL3 with x0 = x1
1:
    mov x13, x0
    mov x14, x1
    bl  fstart_aarch64_dcache_clean_invalidate_all
    mov x0, x14
    br  x13
"#
);

/// Start the stage whose `_start` is at `entry` as a reset would: x0 is `dtb`,
/// and it runs at EL3 again if this stage came from there. It then sets up its
/// own EL3 vectors and Secure EL1 instead of using what it overwrites.
///
/// # Safety
/// `entry` is the first byte of a trusted, position-independent reset entry
/// outside the RAM it writes. The caller runs on the common entry's identity
/// map, alone, with no DMA under way, and has not left the secure world.
pub unsafe fn enter_stage(entry: u64, dtb: u64) -> ! {
    // SAFETY: the caller's contract. The receipt is set only by the entry that
    // installed the EL3 vectors.
    unsafe { fstart_enter_stage(entry, dtb, u64::from(super::booted_secure_el1())) }
}
