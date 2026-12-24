/* SPDX-License-Identifier: MIT OR Apache-2.0 */

.section .text.entry, "ax"
.global _start
.type _start, %function
_start:
    msr daifset, #0xf
    mrs x1, CurrentEL
    cmp x1, #8
    b.ne .Lhalt

    /* TF-A enters at NS-EL2 with translation and D-cache off. Never access
       physical addresses using somebody else's virtual memory regime. */
    mrs x1, sctlr_el2
    tbnz x1, #0, .Lhalt
    tbnz x1, #2, .Lhalt
    tbnz x1, #19, .Lhalt    /* WXN: TF-A leaves writable Normal RAM executable */
    tbnz x1, #25, .Lhalt    /* EE: little endian only */
    mrs x1, hcr_el2
    tbnz x1, #34, .Lhalt    /* E2H: non-VHE descriptor/register formats */
    adr x1, _start
    ldr x2, ={load_address}
    cmp x1, x2
    b.ne .Lhalt

    /* FP and SIMD must not trap: Rust uses them. With SVE, bit 8 is TZ and no
       longer RES1. */
    mov x1, #0x33ff
    mrs x2, id_aa64pfr0_el1
    ubfx x2, x2, #32, #4
    cbz x2, 1f
    bic x1, x1, #0x100
1:
    msr cptr_el2, x1
    isb

    /* TF-A ran with caches on. Write back what it left before the first store
       here, or its lines could land on the stack and tables later. */
    bl fstart_aarch64_dcache_clean_invalidate_all

    /* Use the EL2 stack; do not drop just the boot CPU to EL1. */
    msr spsel, #1
    ldr x1, =_stack_top
    mov sp, x1

    .macro clear_range start, end
    ldr x1, =\start
    ldr x2, =\end
1:
    cmp x1, x2
    b.hs 2f
    str xzr, [x1], #8
    b 1b
2:
    .endm
    clear_range _bss_start, _bss_end
    clear_range _page_tables_start, _page_tables_end

    adrp x1, .Lvectors
    add x1, x1, :lo12:.Lvectors
    msr vbar_el2, x1
    isb

    /* The TF-A HOB is at a fixed physical address, not a DTB in x0. */
    mov x0, xzr
    bl fstart_main
.Lhalt:
    wfe
    b .Lhalt
.size _start, . - _start

.section .vectors, "ax"
.balign 2048
.Lvectors:
.rept 16
    b .Lexception
    .balign 128
.endr
.Lexception:
    /* Reporting takes atomics, which fault until the MMU is on. */
    mrs x0, sctlr_el2
    tbz x0, #0, .Lunreported
    mrs x0, esr_el2
    mrs x1, elr_el2
    mrs x2, far_el2
    b ac01_el2_exception
.Lunreported:
    wfe
    b .Lunreported

/* Linker exports the aligned pool bounds; entry clears it before Rust use. */
.section .page_tables, "aw", %nobits
.space {table_pool_size}
