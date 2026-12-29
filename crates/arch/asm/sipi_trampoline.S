/* SPDX-License-Identifier: MIT */
/*
 * x86 AP SIPI trampoline for fstart.
 *
 * Copied by the BSP to SIPI_VECTOR_ADDR.  APs start in real mode at
 * CS = SIPI_VECTOR_ADDR >> 4, IP = 0.  The trampoline enters 32-bit
 * protected mode, claims a 0-based AP index with an atomic xadd, enables
 * long mode using the BSP-provided CR3, sets a per-AP stack, and tail-calls
 * fstart_ap_entry(index).
 *
 * With FSTART_PROTECTED_MODE (the 32-bit target) the AP stays in flat
 * protected mode without paging and tail-calls the cdecl entry instead.
 */

.set SIPI_BASE, 0x8000
.set CODE32_SEL, 0x08
.set DATA_SEL, 0x10
.set CODE64_SEL, 0x18
.set CR0_PE, 1
.set CR0_NW, (1 << 29)
.set CR0_CD, (1 << 30)
.set CR4_PAE, (1 << 5)
.set CR4_OSFXSR, (1 << 9)
.set CR4_OSXMMEXCPT, (1 << 10)
.set EFER_MSR, 0xc0000080
.set EFER_LME, (1 << 8)
.set CR0_PG, (1 << 31)

.section .text, "ax"
.balign 16
.global fstart_sipi_start
.global fstart_sipi_end
.global fstart_sipi_cr3
.global fstart_sipi_entry
.global fstart_sipi_stack_base
.global fstart_sipi_stack_size
.global fstart_sipi_ap_limit
.global fstart_sipi_ap_counter
.global fstart_sipi_msr_count
.global fstart_sipi_unlock_msr
.global fstart_sipi_unlock_bits
.global fstart_sipi_msr_table

.code16
fstart_sipi_start:
	cli
	cld
	xorw %ax, %ax
	movw %ax, %ss
	movw $0x7000, %sp

	lgdtl %cs:(gdtr - fstart_sipi_start)
	movl %cr0, %eax
	orl $CR0_PE, %eax
	movl %eax, %cr0
	/* Match coreboot's startup vector: transfer directly to the flat code
	 * selector without another memory access in the mode-switch window.
	 */
	ljmpl $CODE32_SEL, $(SIPI_BASE + prot32 - fstart_sipi_start)

.balign 4
.code32
prot32:
	movw $DATA_SEL, %ax
	movw %ax, %ds
	movw %ax, %es
	movw %ax, %ss
	xorl %eax, %eax
	movw %ax, %fs
	movw %ax, %gs

	/* EAX/ESI = unique 0-based AP index.  Keep it in a register; the
	 * trampoline page is shared by all APs, so a memory slot would race when
	 * multiple cores arrive at once.
	 */
	movl $1, %eax
	lock xaddl %eax, SIPI_BASE + fstart_sipi_ap_counter - fstart_sipi_start
	movl %eax, %esi

	/* Broadcast SIPIs wake every AP, including CPUs beyond firmware's static
	 * capacity. Reset on an excess responder before it indexes the stack
	 * arena: it would never be SMBASE-relocated, so it must not outlive MP
	 * bring-up. */
	cmpl SIPI_BASE + fstart_sipi_ap_limit - fstart_sipi_start, %eax
	jae excess_ap

	/* ESP = stack_base + (index + 1) * stack_size. */
	movl %eax, %ebx
	incl %ebx
	movl SIPI_BASE + fstart_sipi_stack_size - fstart_sipi_start, %ecx
	imull %ecx, %ebx
	addl SIPI_BASE + fstart_sipi_stack_base - fstart_sipi_start, %ebx
#ifdef FSTART_PROTECTED_MODE
	/* cdecl tail call: the index argument plus a null return address, with
	 * ESP % 16 == 12 at entry as if called with an aligned stack.
	 */
	andl $-16, %ebx
	subl $12, %ebx
	movl %ebx, %esp
	pushl %esi
	pushl $0
#else
	/* A tail jump into the Rust entry must present the SysV function-entry
	 * alignment (RSP % 16 == 8), as if a return address had been pushed.
	 */
	andl $-16, %ebx
	subl $8, %ebx
	movl %ebx, %esp
#endif

	/* Replay the BSP's fixed/variable MTRRs and PAT with caching disabled.
	 *
	 * On some CPUs the MTRRs belong to the core, not to the thread (AMD
	 * Family 17h: MtrrVarBase/Mask, MtrrFix and MTRRdefType are per core,
	 * PAT is per thread). The other thread of this core may already run with
	 * caching on: the BSP, or an AP that got here first. Disabling the MTRRs
	 * under it makes its memory uncacheable while its dirty lines are still
	 * in the cache, and it reads stale data. So the APs replay one at a time,
	 * write only the records that differ, and disable the MTRRs only when an
	 * MTRR differs, which a core whose other thread runs never needs.
	 *
	 * The APs take turns in ordinal order, waiting with plain loads: no
	 * locked operation once caching is disabled. On Atom Pineview (D410/D510)
	 * a locked RMW from the AP thread in this state could wedge the BSP thread
	 * of the same core, depending on what the BSP had cached (Intel D400
	 * specification update AAR51: hang during a locked operation). Ordinals
	 * are handed out in arrival order, so every lower ordinal is already here.
	 * ESI retains the AP ordinal; EBX/EDI/EBP are scratch until long64.
	 */
	movl %cr0, %eax
	orl $CR0_CD, %eax
	andl $~CR0_NW, %eax
	movl %eax, %cr0
replay_wait:
	cmpl SIPI_BASE + fstart_sipi_replay_turn - fstart_sipi_start, %esi
	je replay_turn
	pause
	jmp replay_wait
replay_turn:
	/* Load Intel AP microcode before MTRR replay and before enabling caching:
	 * some updates (e.g. Bay Trail Silvermont) clear IA32_MTRR_DEF_TYPE.
	 * ESI holds the AP ordinal; CPUID clobbers EAX/EBX/ECX/EDX only. */
	movl SIPI_BASE + fstart_sipi_ucode_ptr - fstart_sipi_start, %edi
	testl %edi, %edi
	jz ucode_done
	xorl %eax, %eax
	xorl %edx, %edx
	movl $0x8b, %ecx /* IA32_BIOS_SIGN_ID */
	wrmsr
	movl $1, %eax
	cpuid
	movl $0x8b, %ecx
	rdmsr
	cmpl SIPI_BASE + fstart_sipi_ucode_rev - fstart_sipi_start, %edx
	jae ucode_done
	movl %edi, %eax
	xorl %edx, %edx
	movl $0x79, %ecx /* IA32_BIOS_UPDT_TRIG */
	pusha
	wrmsr
	popa
ucode_done:
	/* Some MSRs of the table are only readable and writable with an unlock
	 * bit set in another MSR (AMD: SYSCFG.MtrrFixDramModEn for the fixed
	 * MTRRs' RdDram/WrDram, a per-thread bit). Set it on the AP's own
	 * value. */
	movl SIPI_BASE + fstart_sipi_unlock_msr - fstart_sipi_start, %ecx
	testl %ecx, %ecx
	jz 1f
	rdmsr
	orl SIPI_BASE + fstart_sipi_unlock_bits - fstart_sipi_start, %eax
	wrmsr
1:
	/* Only actual MTRRs may trigger disabling the shared core's MTRRs.
	 * A per-thread ECAM/routing MSR can differ on the BSP's SMT sibling
	 * while its MTRRs already match: disabling them would disrupt BSP. */
	movl $SIPI_BASE + fstart_sipi_msr_table - fstart_sipi_start, %edi
	movl SIPI_BASE + fstart_sipi_msr_count - fstart_sipi_start, %ebp
mtrr_compare:
	testl %ebp, %ebp
	jz msr_replay_start
	movl 0(%edi), %ecx
	addl $12, %edi
	decl %ebp
	cmpl $0x2ff, %ecx /* MTRR_DEF_TYPE */
	je mtrr_read
	cmpl $0x200, %ecx /* up to32 variable base/mask pairs */
	jb mtrr_compare
	cmpl $0x240, %ecx
	jb mtrr_read
	cmpl $0x250, %ecx
	je mtrr_read
	cmpl $0x258, %ecx
	je mtrr_read
	cmpl $0x259, %ecx
	je mtrr_read
	cmpl $0x268, %ecx
	jb mtrr_compare
	cmpl $0x270, %ecx
	jae mtrr_compare
mtrr_read:
	rdmsr
	cmpl -8(%edi), %eax
	jne mtrr_differs
	cmpl -4(%edi), %edx
	je mtrr_compare
mtrr_differs:
	/* INIT can retain MSRs: disable the MTRRs explicitly before the
	 * replay. The final table record restores IA32_MTRR_DEF_TYPE. */
	movl $0x2ff, %ecx
	rdmsr
	andl $~(1 << 11), %eax
	wrmsr
msr_replay_start:
	movl $SIPI_BASE + fstart_sipi_msr_table - fstart_sipi_start, %edi
	movl SIPI_BASE + fstart_sipi_msr_count - fstart_sipi_start, %ebp
msr_replay:
	testl %ebp, %ebp
	jz msr_replay_done
	movl 0(%edi), %ecx
	rdmsr
	cmpl 4(%edi), %eax
	jne msr_write
	cmpl 8(%edi), %edx
	je msr_next
msr_write:
	movl 4(%edi), %eax
	movl 8(%edi), %edx
	wrmsr
msr_next:
	addl $12, %edi
	decl %ebp
	jmp msr_replay
msr_replay_done:
	movl SIPI_BASE + fstart_sipi_unlock_msr - fstart_sipi_start, %ecx
	testl %ecx, %ecx
	jz 1f
	rdmsr
	movl SIPI_BASE + fstart_sipi_unlock_bits - fstart_sipi_start, %ebx
	notl %ebx
	andl %ebx, %eax
	/* Preserve the AP's own state. Optional vendor routing bits become
	 * active only AFTER fixed-MTRR DRAM routing was replayed, and before
	 * caching is enabled. No BSP-only SYSCFG value is transplanted. */
	orl SIPI_BASE + fstart_sipi_post_set - fstart_sipi_start, %eax
	testl SIPI_BASE + fstart_sipi_post_test - fstart_sipi_start, %eax
	jz 2f
	orl SIPI_BASE + fstart_sipi_post_then - fstart_sipi_start, %eax
2:
	wrmsr
1:
	/* Hand the replay to the next ordinal. */
	leal 1(%esi), %eax
	movl %eax, SIPI_BASE + fstart_sipi_replay_turn - fstart_sipi_start

#ifdef FSTART_PROTECTED_MODE
	/* No paging: join cache coherency now that the BSP's MTRRs/PAT are in
	 * place, then enter Rust.
	 */
	movl %cr0, %eax
	andl $~(CR0_CD | CR0_NW), %eax
	movl %eax, %cr0
	xorl %ebp, %ebp
	movl SIPI_BASE + fstart_sipi_entry - fstart_sipi_start, %eax
	jmp *%eax
#else
	movl %cr4, %eax
	orl $(CR4_PAE | CR4_OSFXSR | CR4_OSXMMEXCPT), %eax
	movl %eax, %cr4

	movl SIPI_BASE + fstart_sipi_cr3 - fstart_sipi_start, %eax
	movl %eax, %cr3

	movl $EFER_MSR, %ecx
	rdmsr
	orl $EFER_LME, %eax
	wrmsr

	movl %cr0, %eax
	orl $CR0_PG, %eax
	movl %eax, %cr0

	/* The BSP's MTRRs/PAT and page tables are now installed. Only now join
	 * normal cache coherency, before entering Rust.
	 */
	andl $~(CR0_CD | CR0_NW), %eax
	movl %eax, %cr0

	ljmpl $CODE64_SEL, $(SIPI_BASE + long64 - fstart_sipi_start)
#endif

excess_ap:
	/* Hard reset through the ICH/Q35 reset control register. A halted CPU
	 * still services SMI at the default SMBASE, so halting is not safe. */
	cli
	movw $0x0cf9, %dx
	movb $0x06, %al
	outb %al, %dx
1:	hlt
	jmp 1b

#ifndef FSTART_PROTECTED_MODE
.balign 16
.code64
long64:
	movw $DATA_SEL, %ax
	movw %ax, %ds
	movw %ax, %es
	movw %ax, %ss
	xorq %rbp, %rbp
	movl %esi, %edi
	movq fstart_sipi_entry(%rip), %rax
	jmp *%rax
#endif

.balign 8
gdtr:
	.word gdt_end - gdt - 1
	.long SIPI_BASE + gdt - fstart_sipi_start

gdt:
	.quad 0x0000000000000000
	/* Keep the accessed bit set, matching coreboot/Linux startup GDTs. This
	 * avoids a descriptor-table write during the fragile AP mode switch. */
	.quad 0x00cf9b000000ffff /* 32-bit flat code */
	.quad 0x00cf93000000ffff /* flat data */
	.quad 0x00af9b0000000000 /* 64-bit flat code */
gdt_end:

.balign 8
fstart_sipi_cr3:
	.quad 0
fstart_sipi_entry:
	.quad 0
fstart_sipi_stack_base:
	.quad 0
fstart_sipi_stack_size:
	.long 0
fstart_sipi_ap_limit:
	.long 0
fstart_sipi_ap_counter:
	.long 0
fstart_sipi_replay_turn:
	.long 0
fstart_sipi_ucode_ptr:
	.long 0
fstart_sipi_ucode_rev:
	.long 0
fstart_sipi_unlock_msr:
	.long 0
fstart_sipi_unlock_bits:
	.long 0
fstart_sipi_post_set:
	.long 0
fstart_sipi_post_test:
	.long 0
fstart_sipi_post_then:
	.long 0
fstart_sipi_msr_count:
	.long 0
.balign 4
fstart_sipi_msr_table:
	/* The remainder of the reserved SIPI page holds packed MSR records.
	 * Rust checks the actual linked capacity before copying the snapshot.
	 */
	.space 4096 - (. - fstart_sipi_start)
fstart_sipi_end:
