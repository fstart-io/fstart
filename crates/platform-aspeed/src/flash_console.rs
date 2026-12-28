//! SPI flash log (`fbuild --debug flash-console`) appended to CE0's erased
//! [`FLASH_CONSOLE`] region. CE0 user mode disables XIP fetches, so
//! `aspeed_fmc_program` runs from `.data` (SRAM/DRAM) and restores read mode
//! before returning.

#[cfg(feature = "armv7")]
use crate::layout::FIRMWARE_WINDOW_SIZE;
use crate::layout::{FLASH_ALIAS, FLASH_CONSOLE, FLASH_CONSOLE_SIZE};
use fstart_core::services::ServiceError;
use fstart_driver_flash_console::{FlashConsole, Medium};
use fstart_log::StaticConsole;

/// Where the commands go through CE0's window; in user mode every address of
/// it is the same.
#[cfg(not(feature = "armv7"))]
const COMMAND_WINDOW: u64 = FLASH_ALIAS;
/// Behind what the stages cache, since the ARMv7 cache is write-back.
#[cfg(feature = "armv7")]
const COMMAND_WINDOW: u64 = FLASH_ALIAS + FIRMWARE_WINDOW_SIZE;

/// SPI NOR page size: one program command stays within a page.
const PAGE: u32 = 256;

unsafe extern "C" {
    /// Write-enable, page-program `len` bytes from `src` at the 3-byte
    /// flash address `address`, and wait for the chip to finish. Returns 0,
    /// 1 when the chip did not take the write enable, 2 when it stayed busy.
    fn aspeed_fmc_program(fmc: usize, window: usize, address: u32, src: *const u8, len: u32)
    -> u32;
}

// Registers: FMC00 (CE type, bit 16 enables writes to CE0) and FMC10 (CE0
// control: [1:0] = 3 user mode, bit 2 ends the command by raising CE#,
// [11:8] the SPI clock, 0 = HCLK/16, [27:24] the CE# inactive time). The
// window reads with the data cache line invalidated first, since the main
// stage may cache it, and every command write is drained before CE# moves.
core::arch::global_asm!(
    r#"
    .section .data.aspeed_fmc_program, "awx", %progbits
    .syntax unified
    .arm
    .balign 4
    .global aspeed_fmc_program
    .type aspeed_fmc_program, %function
aspeed_fmc_program:
    push    {{r4-r10, lr}}
    ldr     r4, [sp, #32]
    mov     r10, #0
    mov     r12, #0
    ldr     r8, [r0]
    ldr     r9, [r0, #0x10]
    orr     r5, r8, #0x10000
    str     r5, [r0]
    and     r6, r9, #0x0f000000
    orr     r6, r6, #7
    bic     r7, r6, #4
    str     r6, [r0, #0x10]

    @ Write enable, then check it took.
    mcr     p15, 0, r10, c7, c10, 4
    str     r7, [r0, #0x10]
    mov     r5, #0x06
    strb    r5, [r1]
    mcr     p15, 0, r10, c7, c10, 4
    str     r6, [r0, #0x10]
    str     r7, [r0, #0x10]
    mov     r5, #0x05
    strb    r5, [r1]
    mcr     p15, 0, r10, c7, c10, 4
    mcr     p15, 0, r1, c7, c6, 1
    ldrb    r5, [r1]
    str     r6, [r0, #0x10]
    tst     r5, #2
    moveq   r12, #1
    beq     3f

    @ Page program.
    str     r7, [r0, #0x10]
    mov     r5, #0x02
    strb    r5, [r1]
    lsr     r5, r2, #16
    strb    r5, [r1]
    lsr     r5, r2, #8
    strb    r5, [r1]
    strb    r2, [r1]
1:  subs    r4, r4, #1
    ldrbpl  r5, [r3], #1
    strbpl  r5, [r1]
    bpl     1b
    mcr     p15, 0, r10, c7, c10, 4
    str     r6, [r0, #0x10]

    @ Wait for the write in progress bit to clear.
    str     r7, [r0, #0x10]
    mov     r5, #0x05
    strb    r5, [r1]
    mcr     p15, 0, r10, c7, c10, 4
    mov     r4, #0x200000
2:  mcr     p15, 0, r1, c7, c6, 1
    ldrb    r5, [r1]
    tst     r5, #1
    beq     4f
    subs    r4, r4, #1
    bne     2b
    mov     r12, #2
4:  str     r6, [r0, #0x10]

3:  mcr     p15, 0, r10, c7, c10, 4
    str     r9, [r0, #0x10]
    str     r8, [r0]
    mov     r0, r12
    pop     {{r4-r10, pc}}
    .size aspeed_fmc_program, . - aspeed_fmc_program
    .text
"#
);

struct Ce0Log;

impl Medium for Ce0Log {
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), ServiceError> {
        let base = (FLASH_ALIAS + FLASH_CONSOLE) as usize + offset as usize;
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: CE0's decode window maps the boot flash, and the log
            // region lies in it.
            *byte = unsafe { fstart_core::mmio::read8((base + index) as *const u8) };
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), ServiceError> {
        let mut address = FLASH_CONSOLE as u32 + offset;
        let mut rest = bytes;
        while !rest.is_empty() {
            let length = rest.len().min((PAGE - address % PAGE) as usize);
            // SAFETY: the routine runs from RAM and returns with CE0 back in
            // its read mode and the chip idle; the address lies in the
            // erased log region the image reserves.
            let status = unsafe {
                aspeed_fmc_program(
                    aspeed_pac::FMC.as_ptr() as usize,
                    COMMAND_WINDOW as usize,
                    address,
                    rest.as_ptr(),
                    length as u32,
                )
            };
            if status != 0 {
                return Err(ServiceError::HardwareError);
            }
            address += length as u32;
            rest = &rest[length..];
        }
        Ok(())
    }
}

static LOG: StaticConsole<FlashConsole<Ce0Log>> = StaticConsole::new();

/// Continue the flash log next to the console.
pub(crate) fn install() {
    let console = FlashConsole::open(Ce0Log, FLASH_CONSOLE_SIZE as u32, None);
    if console.online() {
        LOG.install_debug(console);
    }
}
