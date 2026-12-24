// SPDX-License-Identifier: MIT OR Apache-2.0
//! FSP-T in the reset path: cache-as-RAM before there is a stack.
//!
//! The linker script of a bootblock that gets its cache-as-RAM from FSP-T
//! points the reset entry's `_car_entry` here and gives the component's
//! address as `_fsp_t_base`. The bootblock provides the component's
//! configuration, in flash, as the symbol `_fsp_t_upd`. Other bootblocks
//! reference none of this and drop it.

// In and out as fstart's own `_car_setup`: jumped to with the return address
// in %ebp, returns with %esp on the bootblock's stack. FspTempRamInit
// preserves EBX, ESI, EDI, EBP, MM0 and MM1 (the reset timestamp). It takes
// its argument and return address from a stack, which is a constant here.
core::arch::global_asm!(
    ".section .text.asm._car_fsp_t, \"ax\"",
    ".code32",
    ".global _car_fsp_t",
    "_car_fsp_t:",
    "movl $_fsp_t_base, %ebx",
    "movl {entry}(%ebx), %eax",
    "addl {base}(%ebx), %eax",
    "movl $1f, %esp",
    "jmp *%eax",
    ".balign 4",
    "1:",
    ".long 2f",
    ".long _fsp_t_upd",
    "2:",
    "testl %eax, %eax",
    "jnz 3f",
    // The memory it set up, from %ecx to %edx, must reach from the start of the
    // linked window, where FSP-M works, to the bootblock's stack.
    "cmpl $_car_base, %ecx",
    "ja 3f",
    "cmpl $_ecar_stack, %edx",
    "jb 3f",
    "movl $_ecar_stack, %esp",
    "andl $-16, %esp",
    "jmp *%ebp",
    // POST 0xef: FSP-T failed or set up other memory. There is no memory to report anything else.
    "3:",
    "movb $0xef, %al",
    "outb %al, $0x80",
    "4:",
    "hlt",
    "jmp 4b",
    ".code64",
    entry = const crate::component::TEMP_RAM_INIT_OFFSET,
    base = const crate::component::IMAGE_BASE_OFFSET,
    options(att_syntax),
);
