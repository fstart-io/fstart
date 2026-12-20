/* SeaBIOS boots this sector after fstart hands off. Read the actual LPC
 * registers at that point, not just the writes in the firmware trace. */
.code16
.global _start
_start:
    cli
    xor %ax, %ax
    mov %ax, %ds
    lgdt gdt_ptr
    mov %cr0, %eax
    or $1, %eax
    mov %eax, %cr0
    ljmpl $8, $check

.code32
check:
    mov $16, %ax
    mov %ax, %ds
    cld
    mov $0xcf8, %dx
    /* Read RCBA via 00:1f.0, require enabled decode and GCS.BILD. */
    mov $0x8000f8f0, %eax
    out %eax, %dx
    mov $0xcfc, %dx
    in %dx, %eax
    test $1, %al
    jz fail
    and $0xffffc000, %eax
    cmp $0xfed1c000, %eax
    jne fail
    mov 0x3410(%eax), %ecx
    cmp $-1, %ecx
    je fail
    test $1, %cl
    jz fail
#ifdef X60
    movw 0x3020(%eax), %ax  /* ICH7 SPIS.LOCK */
#else
    movw 0x3804(%eax), %ax  /* PCH6 HSFS.FLOCKDN */
#endif
    cmp $0xffff, %ax
    je fail
    test $0x8000, %ax
    jz fail
    mov $ok, %esi
    jmp print
fail:
    mov $error, %esi
print:
    mov $0x3f8, %dx
1:  lodsb
    test %al, %al
    jz 2f
    out %al, %dx
    jmp 1b
2:  hlt
    jmp 2b
ok: .asciz "FEMU: flash policy OK"
error: .asciz "FEMU: flash policy failed"
.balign 8
gdt:
    .quad 0, 0x00cf9a000000ffff, 0x00cf92000000ffff
gdt_ptr:
    .word . - gdt - 1
    .long gdt
.org 510
.word 0xaa55
