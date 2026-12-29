/* The main stage of an ASPEED BMC must load this ELF into DRAM and jump to it.
 * UART5 is already configured by the board. */
.syntax unified
.arm
.global _start
_start:
    ldr r0, =0x1e784000
    adr r1, message
1:  ldrb r2, [r1], #1
    cmp r2, #0
    beq 3f
2:  ldr r3, [r0, #20]
    tst r3, #32
    beq 2b
    str r2, [r0]
    b 1b
3:  b 3b
message:
    .asciz "BMC: ELF entered in DRAM\r\n"
