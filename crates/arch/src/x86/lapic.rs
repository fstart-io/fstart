//! Local APIC (xAPIC mode) register interface.
//!
//! The Local APIC is the per-CPU interrupt controller on x86. This crate
//! provides an MMIO-based interface for xAPIC mode, covering the operations
//! needed by firmware:
//!
//! - LAPIC enable and virtual-wire setup
//! - APIC ID readback
//! - BSP detection
//! - IPI delivery (INIT, SIPI, SMI, self-IPI)
//!
//! The LAPIC sits at a well-known physical address (default `0xFEE0_0000`),
//! configurable via the `IA32_APIC_BASE` MSR.  All register access is
//! 32-bit aligned MMIO with volatile semantics.
//!
//! This crate is intentionally minimal — it exposes the LAPIC as a
//! thin register interface, not a full interrupt framework.  Higher-level
//! MP orchestration lives in [`crate::x86::mp`].

// ---------------------------------------------------------------------------
// MSR constants
// ---------------------------------------------------------------------------

/// IA32_APIC_BASE MSR index.
const IA32_APIC_BASE: u32 = 0x1B;

/// LAPIC is enabled (bit 11).
const APIC_BASE_ENABLE: u64 = 1 << 11;
const APIC_BASE_X2APIC: u64 = 1 << 10;
const X2APIC_MSR_BASE: u32 = 0x800;
/// This is the bootstrap processor (bit 8).
const APIC_BASE_BSP: u64 = 1 << 8;
/// Address mask for the LAPIC base (bits 12..35).
const APIC_BASE_ADDR_MASK: u64 = 0xFFFF_F000;

// ---------------------------------------------------------------------------
// Register offsets
// ---------------------------------------------------------------------------

/// LAPIC ID register (read-only).
const REG_ID: u32 = 0x020;
/// LAPIC Version register.
const REG_VERSION: u32 = 0x030;
/// Task Priority Register.
const REG_TPR: u32 = 0x080;
/// End-Of-Interrupt register (write-only).
const REG_EOI: u32 = 0x0B0;
/// Spurious Interrupt Vector Register.
const REG_SVR: u32 = 0x0F0;
/// Error Status Register.
#[allow(dead_code)]
const REG_ESR: u32 = 0x280;
/// Interrupt Command Register (low 32 bits).
const REG_ICR_LO: u32 = 0x300;
/// Interrupt Command Register (high 32 bits — destination field).
#[allow(dead_code)]
const REG_ICR_HI: u32 = 0x310;

/// Spin budget for the ICR delivery-status wait (~1 ms), matching coreboot's
/// `icr_wait_timeout()`.
const ICR_READY_SPINS: u32 = 10_000;
/// LVT Local Interrupt 0 (LINT0).
const REG_LVT0: u32 = 0x350;
/// LVT Local Interrupt 1 (LINT1).
const REG_LVT1: u32 = 0x360;
/// LVT Error.
#[allow(dead_code)]
const REG_LVTERR: u32 = 0x370;
/// Timer Initial Count Register.
const REG_TMICT: u32 = 0x380;
/// Timer Current Count Register.
const REG_TMCCT: u32 = 0x390;
/// Timer Divide Configuration Register.
const REG_TDCR: u32 = 0x3E0;

// ---------------------------------------------------------------------------
// ICR flags
// ---------------------------------------------------------------------------

/// Destination shorthand: all including self.
pub const DEST_ALL_INCL: u32 = 0x0008_0000;
/// Destination shorthand: all excluding self.
pub const DEST_ALL_EXCL: u32 = 0x000C_0000;
/// ICR delivery status: busy.
const ICR_BUSY: u32 = 0x0000_1000;
/// Assert level (for level-triggered IPIs).
pub const INT_ASSERT: u32 = 0x0000_4000;
/// Level-triggered (vs edge-triggered).
pub const INT_LEVEL: u32 = 0x0000_8000;

// ---------------------------------------------------------------------------
// Delivery mode (message type) — ICR bits [10:8]
// ---------------------------------------------------------------------------

/// Fixed delivery.
pub const MT_FIXED: u32 = 0x000;
/// SMI delivery.
pub const MT_SMI: u32 = 0x200;
/// NMI delivery.
pub const MT_NMI: u32 = 0x400;
/// INIT delivery.
pub const MT_INIT: u32 = 0x500;
/// Startup IPI (SIPI) delivery.
pub const MT_STARTUP: u32 = 0x600;
/// ExtINT delivery.
pub const MT_EXTINT: u32 = 0x700;

// ---------------------------------------------------------------------------
// LVT flags
// ---------------------------------------------------------------------------

/// LVT entry: masked (bit 16).
const LVT_MASKED: u32 = 1 << 16;
/// LVT entry: interrupt input pin polarity (bit 13, 0 = active high).
const LVT_INPUT_POLARITY: u32 = 1 << 13;
/// LVT delivery mode mask (bits [10:8]).
const LVT_DM_MASK: u32 = 7 << 8;
/// LVT delivery mode: NMI.
const LVT_DM_NMI: u32 = 4 << 8;
/// LVT delivery mode: ExtINT.
const LVT_DM_EXTINT: u32 = 7 << 8;

// ---------------------------------------------------------------------------
// SVR flags
// ---------------------------------------------------------------------------

/// Software enable bit in the Spurious Interrupt Vector Register.
const SVR_ENABLE: u32 = 0x100;

/// Default LAPIC MMIO base address.
pub const DEFAULT_BASE: usize = 0xFEE0_0000;

use crate::x86::msr::{rdmsr, wrmsr};

// ---------------------------------------------------------------------------
// Lapic struct
// ---------------------------------------------------------------------------

/// Local APIC register interface. `from_msr` follows the current CPU's
/// xAPIC (MMIO) or x2APIC (MSRs) mode; `at` is explicitly MMIO.
///
/// # Example
///
/// ```ignore
/// let lapic = Lapic::from_msr();
/// lapic.enable();
/// lapic.setup_virtual_wire(Lapic::is_bsp());
/// ```
pub struct Lapic {
    base: usize,
    x2apic: bool,
}

// SAFETY: LAPIC registers are per-CPU (each CPU has its own LAPIC at
// the same physical address).  Firmware is single-threaded per core
// during init — no concurrent access to the same LAPIC instance.
unsafe impl Send for Lapic {}
unsafe impl Sync for Lapic {}

#[test]
fn ioapic_virtual_wire_masks_lint0_without_masking_nmi() {
    let mut registers = [0u32; 1024];
    let lapic = Lapic::at(registers.as_mut_ptr() as usize);
    for lint0 in [true, false, false, true] {
        lapic.setup_virtual_wire(lint0);
        assert_eq!(
            lapic.read(REG_LVT0) & (LVT_DM_MASK | LVT_MASKED),
            LVT_DM_EXTINT | if lint0 { 0 } else { LVT_MASKED }
        );
        assert_eq!(
            lapic.read(REG_LVT1) & (LVT_DM_MASK | LVT_MASKED),
            LVT_DM_NMI
        );
    }
}

impl Lapic {
    // ---- Construction ----

    /// Read the LAPIC base from `IA32_APIC_BASE` and construct.
    pub fn from_msr() -> Self {
        // SAFETY: IA32_APIC_BASE (0x1B) is architecturally defined on
        // all x86 CPUs with a local APIC.
        let msr = unsafe { rdmsr(IA32_APIC_BASE) };
        Self {
            base: (msr & APIC_BASE_ADDR_MASK) as usize,
            x2apic: msr & APIC_BASE_X2APIC != 0,
        }
    }

    /// Construct from a known MMIO base address.
    pub const fn at(base: usize) -> Self {
        Self {
            base,
            x2apic: false,
        }
    }

    /// Switch the current processor to x2APIC, if advertised by CPUID.
    /// Call before using any LAPIC handle for this processor.
    pub fn enable_x2apic() -> bool {
        if crate::x86::cpuid(1).2 & (1 << 21) == 0 {
            return false;
        }
        // SAFETY: privileged firmware; CPUID advertises x2APIC. Transition
        // through enabled xAPIC first if the APIC was disabled.
        unsafe {
            let old = rdmsr(IA32_APIC_BASE);
            let enabled = old | APIC_BASE_ENABLE;
            if old != enabled {
                wrmsr(IA32_APIC_BASE, enabled);
            }
            if enabled & APIC_BASE_X2APIC == 0 {
                wrmsr(IA32_APIC_BASE, enabled | APIC_BASE_X2APIC);
            }
        }
        true
    }

    pub const fn is_x2apic(&self) -> bool {
        self.x2apic
    }

    const fn x2_msr(offset: u32) -> u32 {
        X2APIC_MSR_BASE + (offset >> 4)
    }

    // ---- Register access ----

    /// Read a 32-bit LAPIC register at `offset`.
    #[inline]
    fn read(&self, offset: u32) -> u32 {
        if self.x2apic {
            // SAFETY: only architectural x2APIC registers are passed here.
            return unsafe { rdmsr(Self::x2_msr(offset)) } as u32;
        }
        let addr = (self.base + offset as usize) as *const u32;
        // SAFETY: LAPIC registers are 32-bit aligned MMIO at known offsets.
        unsafe { fstart_core::mmio::read32(addr) }
    }

    /// Write a 32-bit LAPIC register at `offset`.
    #[inline]
    fn write(&self, offset: u32, val: u32) {
        if self.x2apic {
            // SAFETY: architectural x2APIC register, zero upper bits.
            unsafe { wrmsr(Self::x2_msr(offset), u64::from(val)) };
            return;
        }
        let addr = (self.base + offset as usize) as *mut u32;
        // SAFETY: LAPIC registers are 32-bit aligned MMIO at known offsets.
        unsafe { fstart_core::mmio::write32(addr, val) }
    }

    /// Read-modify-write: `reg = (reg & !clear) | set`.
    #[inline]
    fn update(&self, offset: u32, clear: u32, set: u32) {
        let val = self.read(offset);
        self.write(offset, (val & !clear) | set);
    }

    // ---- Queries ----

    /// Read this CPU's APIC ID (32 bits in x2APIC mode).
    pub fn id(&self) -> u32 {
        let id = self.read(REG_ID);
        if self.x2apic { id } else { id >> 24 }
    }

    /// Read the LAPIC version register.
    pub fn version(&self) -> u32 {
        self.read(REG_VERSION)
    }

    /// Return the MMIO base address.
    pub fn base(&self) -> usize {
        self.base
    }

    /// Check if the current CPU is the bootstrap processor.
    ///
    /// Reads `IA32_APIC_BASE` directly — can be called before
    /// constructing a `Lapic` instance.
    pub fn is_bsp() -> bool {
        // SAFETY: IA32_APIC_BASE is architecturally defined.
        let msr = unsafe { rdmsr(IA32_APIC_BASE) };
        (msr & APIC_BASE_BSP) != 0
    }

    // ---- Enable / setup ----

    /// Enable the LAPIC (set MSR enable bit + SVR software enable).
    ///
    /// After this call the LAPIC accepts interrupts.  Call
    /// [`setup_virtual_wire`](Self::setup_virtual_wire) to configure
    /// the LVT entries for firmware use.
    pub fn enable(&self) {
        // Set the enable bit in IA32_APIC_BASE if not already set.
        // SAFETY: IA32_APIC_BASE is architecturally defined; setting
        // the enable bit is the documented way to activate the LAPIC.
        unsafe {
            let msr = rdmsr(IA32_APIC_BASE);
            if (msr & APIC_BASE_ENABLE) == 0 {
                wrmsr(IA32_APIC_BASE, msr | APIC_BASE_ENABLE);
            }
        }
        // Set SVR: software enable + spurious vector 0x0F.
        self.update(REG_SVR, 0xFF | SVR_ENABLE, SVR_ENABLE | 0x0F);
    }

    /// Configure the LAPIC for virtual-wire mode.
    ///
    /// Sets up:
    /// - Task priority to 0 (accept all)
    /// - Spurious vector to 0x0F with software enable
    /// - LINT0: unmasked only if the platform routes ExtINT here
    /// - LINT1: NMI
    ///
    /// This matches coreboot's `setup_lapic_interrupts()`.
    pub fn setup_virtual_wire(&self, lint0_extint: bool) {
        // Accept all priorities.
        self.write(REG_TPR, 0);

        // SVR: enable + vector 0x0F.
        self.update(REG_SVR, 0xFF | SVR_ENABLE, SVR_ENABLE | 0x0F);

        // LINT0: ExtINT delivery; masked on APs and IOAPIC-wired BSPs.
        let lvt0_mask = LVT_MASKED | INT_LEVEL | LVT_INPUT_POLARITY | LVT_DM_MASK;
        if lint0_extint {
            self.update(REG_LVT0, lvt0_mask, LVT_DM_EXTINT);
        } else {
            self.update(REG_LVT0, lvt0_mask, LVT_MASKED | LVT_DM_EXTINT);
        }

        // LINT1: NMI delivery.
        self.update(REG_LVT1, lvt0_mask, LVT_DM_NMI);
    }

    /// Mask/unmask an already configured LINT0 ExtINT route. Return its old
    /// mask, or None when LINT0 has another delivery mode. Used while the
    /// 8259 initialization sequence temporarily clears its interrupt masks.
    pub fn set_extint_masked(&self, masked: bool) -> Option<bool> {
        let old = self.read(REG_LVT0);
        if old & LVT_DM_MASK != LVT_DM_EXTINT {
            return None;
        }
        self.write(
            REG_LVT0,
            (old & !LVT_MASKED) | if masked { LVT_MASKED } else { 0 },
        );
        Some(old & LVT_MASKED != 0)
    }

    // ---- EOI ----

    /// Signal end-of-interrupt.
    pub fn eoi(&self) {
        self.write(REG_EOI, 0);
    }

    // ---- IPI delivery ----

    /// Check if the LAPIC is busy delivering an IPI.
    #[inline]
    pub fn busy(&self) -> bool {
        // x2APIC's ICR has no delivery-status field.
        !self.x2apic && (self.read(REG_ICR_LO) & ICR_BUSY) != 0
    }

    /// Wait until the LAPIC is ready to accept an IPI.
    ///
    /// Bounded like coreboot's `icr_wait_timeout()`: a wedged ICR delivery
    /// status must not hang the boot. Returns whether the ICR came ready; a
    /// timeout is logged and the caller proceeds without the IPI.
    pub fn wait_ready(&self) -> bool {
        let mut spins = ICR_READY_SPINS;
        while self.busy() {
            spins -= 1;
            if spins == 0 {
                fstart_log::error!("lapic: ICR stayed busy; dropping this IPI");
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }

    /// Send an INIT IPI to all processors except self.
    pub fn send_init_all_but_self(&self) {
        if self.wait_ready() {
            self.write(REG_ICR_LO, DEST_ALL_EXCL | INT_ASSERT | MT_INIT);
        }
    }

    /// Send a Startup IPI (SIPI) to all processors except self.
    ///
    /// `vector_page` is the 4K-aligned physical page number where the
    /// SIPI trampoline has been placed (e.g., `0x01` for address `0x1000`).
    pub fn send_sipi_all_but_self(&self, vector_page: u8) {
        if !self.wait_ready() {
            return;
        }
        self.write(
            REG_ICR_LO,
            DEST_ALL_EXCL | INT_ASSERT | MT_STARTUP | (vector_page as u32),
        );
    }

    /// Send an IPI to one processor by local APIC ID (coreboot's
    /// `lapic_send_ipi`): the destination goes into ICR_HI, then the
    /// delivery flags into ICR_LO.
    pub fn send_ipi(&self, apic_id: u32, flags: u32) {
        if !self.wait_ready() {
            return;
        }
        if self.x2apic {
            // SAFETY: architectural x2APIC ICR, with the full destination.
            unsafe {
                wrmsr(
                    Self::x2_msr(REG_ICR_LO),
                    (u64::from(apic_id) << 32) | u64::from(flags),
                )
            };
        } else if apic_id <= u32::from(u8::MAX) {
            self.write(REG_ICR_HI, apic_id << 24);
            self.write(REG_ICR_LO, flags);
        } else {
            fstart_log::error!("lapic: xAPIC cannot address CPU {}", apic_id);
        }
    }

    /// Send an SMI to this processor, for SMM relocation.
    ///
    /// The SMI delivery mode does not accept the destination *shorthand*, so
    /// the local APIC ID is placed in the destination field instead, exactly as
    /// coreboot's `lapic_send_ipi_self` does. With the shorthand the IPI is
    /// silently dropped: the entry stub is never entered and every CPU keeps
    /// the architectural default SMBASE.
    pub fn send_smi_self(&self) {
        self.send_ipi(self.id(), INT_ASSERT | MT_SMI);
    }

    /// Wait for ICR delivery without touching any global console locks (safe
    /// during terminal AP teardown).
    fn wait_ready_silent(&self) {
        let mut spins = ICR_READY_SPINS;
        while self.busy() && spins > 0 {
            spins -= 1;
            core::hint::spin_loop();
        }
    }

    /// Write an ICR IPI to self without acquiring any global locks (safe
    /// during terminal AP teardown, in both xAPIC and x2APIC modes).
    fn write_icr_self_silent(&self, flags: u32) {
        self.wait_ready_silent();
        let apic_id = self.id();
        if self.x2apic {
            // SAFETY: architectural x2APIC ICR (MSR 0x830), full 32-bit
            // destination in EDX; MSR 0x831 is reserved and faults with #GP.
            unsafe {
                wrmsr(
                    Self::x2_msr(REG_ICR_LO),
                    (u64::from(apic_id) << 32) | u64::from(flags),
                )
            };
        } else {
            self.write(REG_ICR_HI, apic_id << 24);
            self.write(REG_ICR_LO, flags);
        }
        self.wait_ready_silent();
    }

    /// Assert a level-triggered INIT IPI to self (first half of coreboot's
    /// `stop_this_cpu()`), without acquiring any global locks.
    pub fn assert_init_self(&self) {
        self.write_icr_self_silent(INT_LEVEL | INT_ASSERT | MT_INIT);
    }

    /// Deassert a level-triggered INIT IPI to self (second half of coreboot's
    /// `stop_this_cpu()`), without acquiring any global locks.
    pub fn deassert_init_self(&self) {
        self.write_icr_self_silent(INT_LEVEL | MT_INIT);
    }

    // ---- Timer (for future use) ----

    /// Set the LAPIC timer initial count.
    pub fn set_timer_count(&self, count: u32) {
        self.write(REG_TMICT, count);
    }

    /// Read the LAPIC timer current count.
    pub fn timer_count(&self) -> u32 {
        self.read(REG_TMCCT)
    }

    /// Set the timer divide configuration.
    pub fn set_timer_divide(&self, div: u32) {
        self.write(REG_TDCR, div);
    }
}
