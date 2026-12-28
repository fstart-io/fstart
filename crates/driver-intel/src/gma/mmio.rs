//! MMIO helpers for Intel GMA display initialization.

use fstart_core::mmio::MmioWindow;
use fstart_core::typed::{Mmio32, MmioAddr};

#[inline]
const fn offset_u32(offset: usize) -> u32 {
    assert!(offset <= u32::MAX as usize, "GMA MMIO offset overflow");
    offset as u32
}

/// Volatile 32-bit MMIO register window backed by a bounded [`MmioWindow`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mmio {
    window: MmioWindow,
}

impl Mmio {
    /// Create a register window from a physical MMIO base and BAR size.
    ///
    /// # Safety
    ///
    /// The caller must ensure `[base, base + size)` is mapped and points at
    /// the GMA MMIO BAR for the duration of all accesses through the returned
    /// value.
    pub(crate) const unsafe fn new(base: MmioAddr<Mmio32>, size: u32) -> Self {
        Self {
            // SAFETY: forwarded to the caller contract above.
            window: unsafe { MmioWindow::new(base.raw() as usize, size) },
        }
    }

    /// Wrap an already-validated GMA [`MmioWindow`].
    pub(crate) const fn from_window(window: MmioWindow) -> Self {
        Self { window }
    }

    /// Read a 32-bit register at byte `offset`.
    pub(crate) fn read32(&self, offset: usize) -> u32 {
        self.window.read32(offset_u32(offset))
    }

    /// Write a 32-bit register at byte `offset`.
    pub(crate) fn write32(&self, offset: usize, value: u32) {
        self.window.write32(offset_u32(offset), value);
    }

    /// Return a typed register block at byte `offset` from this MMIO window.
    ///
    /// # Safety
    ///
    /// The caller must ensure `offset` points at a valid instance of `T` within
    /// the decoded GMA MMIO BAR and that the block's register layout matches
    /// the hardware generation being accessed.
    pub(crate) unsafe fn reg_block<T>(&self, offset: usize) -> &'static T {
        let width = core::mem::size_of::<T>();
        assert!(
            width <= u32::MAX as usize,
            "GMA register block size overflow"
        );
        let addr = self
            .window
            .register_address(offset_u32(offset), width as u32);
        assert!(
            addr.is_multiple_of(core::mem::align_of::<T>()),
            "GMA register block address is not aligned"
        );
        // SAFETY: `MmioWindow::register_address` checked `[offset, offset + width)`
        // against the BAR size and natural alignment is checked above; the caller
        // guarantees `T` matches the hardware generation layout.
        unsafe { &*(addr as *const T) }
    }

    /// Bind a `tock_registers::register_map!` handle at byte `offset`,
    /// bounds-checked against `S::SIZE` and 4-byte aligned.
    ///
    /// # Safety
    ///
    /// Same hardware-generation and ownership contract as [`Self::reg_block`],
    /// and `S` must accurately describe the registers starting at `offset`.
    pub(crate) unsafe fn reg_map<S>(&self, offset: usize) -> S
    where
        S: tock_registers::Span<Address = fstart_core::mmio::MmioBus>,
    {
        const {
            assert!(S::SIZE <= u32::MAX as usize);
        }
        let addr = self
            .window
            .register_address(offset_u32(offset), S::SIZE as u32);
        assert!(
            addr.is_multiple_of(4),
            "GMA register map is not 4-byte aligned"
        );
        // SAFETY: `MmioWindow::register_address` checked `[offset, offset + S::SIZE)`
        // and alignment was verified above; the caller guarantees `S` matches the
        // hardware generation layout.
        unsafe { S::with_addr(fstart_core::mmio::MmioBus::from_addr(addr)) }
    }

    /// Read back a register to flush posted writes.
    pub(crate) fn posting_read(&self, offset: usize) {
        let _ = self.read32(offset);
    }

    /// Clear selected bits in a 32-bit register.
    pub(crate) fn clear_bits32(&self, offset: usize, mask: u32) {
        self.window.clrbits32(offset_u32(offset), mask);
    }

    /// Clear and set selected bits in a 32-bit register.
    pub(crate) fn update32(&self, offset: usize, clear: u32, set: u32) {
        self.window.clrsetbits32(offset_u32(offset), clear, set);
    }

    /// Poll until `register & mask == value` (libgfxinit `Registers.Wait`).
    ///
    /// Like libgfxinit, the register is read once more after the deadline,
    /// so a late match still counts. Returns whether it matched.
    pub(crate) fn wait_mask(&self, offset: usize, mask: u32, value: u32, timeout_us: u64) -> bool {
        let deadline = now_us().saturating_add(timeout_us);
        let mut timed_out = false;
        loop {
            if self.read32(offset) & mask == value {
                return true;
            }
            if timed_out {
                return false;
            }
            timed_out = now_us() >= deadline;
            core::hint::spin_loop();
        }
    }
}

/// Monotonic microsecond timestamp used for libgfxinit-style deadlines.
pub(crate) fn now_us() -> u64 {
    fstart_arch::x86::timestamp_us()
}

/// Wait until the timestamp `deadline_us` (libgfxinit `Time.Delay_Until`).
pub(crate) fn delay_until(deadline_us: u64) {
    let now = now_us();
    if deadline_us > now {
        delay_us(u32::try_from(deadline_us - now).unwrap_or(u32::MAX));
    }
}

/// Short busy delay used around legacy DPLL enable/disable sequencing.
///
/// Delegates to the architecture delay (`TSC`-based on x86_64 during normal
/// stages, POST-port based under SMM) so GMA timing matches the rest of the
/// Intel drivers instead of using an uncalibrated spin loop.
pub(crate) fn delay_us(us: u32) {
    fstart_arch::udelay(us);
}
