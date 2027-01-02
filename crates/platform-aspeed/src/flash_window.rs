//! How CE0 of the AST2500 reads the flash above 16 MiB.
//!
//! After a reset the FMC sends 3 address bytes. Here it sends 4, with the
//! commands that always take 4. The chip itself stays as it was, so the next
//! reset finds it the way the SoC reads it.

use aspeed_pac as pac;

/// FMC04: CE0 sends 4 address bytes.
const CE0_4B: u32 = 1;
/// FMC10: \[1:0\] is the read mode, 0 for command 03h and 1 for the command in
/// \[23:16\].
const MODE: u32 = 0b11;
const MODE_COMMAND: u32 = 0b01;
const COMMAND: u32 = 0xff << 16;
/// Read and dual output fast read, with 4 address bytes.
const READ_4B: u32 = 0x13 << 16;
const READ_DUAL_4B: u32 = 0x3C << 16;

unsafe extern "C" {
    /// Write FMC04 and FMC10.
    fn aspeed_fmc_read_mode(fmc: usize, address: u32, control: u32);
}

// In between CE0 reads nonsense, and the bootblock runs from it. So this runs
// from `.data` in SRAM, and the CPU must not fetch what follows the return
// before both writes have arrived. It fetches some instructions ahead, which
// are the nops.
core::arch::global_asm!(
    r#"
    .section .data.aspeed_fmc_read_mode, "awx", %progbits
    .syntax unified
    .arm
    .balign 32
    .global aspeed_fmc_read_mode
    .type aspeed_fmc_read_mode, %function
aspeed_fmc_read_mode:
    mov     r3, #0
    str     r1, [r0, #0x04]
    str     r2, [r0, #0x10]
    ldr     r2, [r0, #0x10]
    mcr     p15, 0, r3, c7, c10, 4
    .rept 16
    mov     r0, r0
    .endr
    bx      lr
    .size aspeed_fmc_read_mode, . - aspeed_fmc_read_mode
    .text
"#
);

fn set(address: u32, control: u32) {
    // SAFETY: the routine is in SRAM and the two values belong together, so the
    // code after it reads as before.
    unsafe { aspeed_fmc_read_mode(pac::FMC.as_ptr() as usize, address, control) }
}

/// Read with 4 address bytes, at the clock that CE0 has.
pub(crate) fn open() {
    let control = pac::FMC.CE_N_CTRL(0).read().0;
    let command = if control & MODE == 0 {
        READ_4B
    } else {
        READ_DUAL_4B
    };
    set(
        pac::FMC.CE_CTRL().read().0 | CE0_4B,
        control & !(COMMAND | MODE) | command | MODE_COMMAND,
    );
}

/// Undo [`open`], if a reset of the ARM alone has left CE0 that way. If the
/// strap or the boot watchdog chose 4 address bytes, the command is another
/// one, and it stays.
pub(crate) fn close() {
    let control = pac::FMC.CE_N_CTRL(0).read().0;
    if control & MODE == MODE_COMMAND && matches!(control & COMMAND, READ_4B | READ_DUAL_4B) {
        set(pac::FMC.CE_CTRL().read().0 & !CE0_4B, 0);
    }
}
