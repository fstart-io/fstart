/* crabios boots this sector on the boards whose locks no probe reads back.
 * The line it prints comes from the next sector, so it takes INT 13h to read
 * it and INT 10h, which the BIOS mirrors to the UART, to show it. */
.code16
.global _start
_start:
    cld
    xor %ax, %ax
    mov %ax, %ds
    mov $dap, %si
    mov $0x42, %ah              /* extended read from the boot drive, DL */
    int $0x13
    mov $error, %si
    jc 1f
    mov $line, %si
1:  lodsb
    test %al, %al
    jz 2f
    mov $0x0e, %ah
    xor %bx, %bx
    int $0x10
    jmp 1b
2:  hlt
    jmp 2b
error: .asciz "FEMU: INT 13h failed\r\n"
.balign 4
dap:
    .byte 16, 0
    .word 1, line, 0            /* one sector to 0000:line */
    .quad 1                     /* from LBA 1 */
.org 510
.word 0xaa55
line: .asciz "FEMU: read over INT 13h\r\n"
.org 1024
