//! Generic SuperIO chip framework.
//!
//! x86 SuperIO controllers (ITE IT87xx, Winbond / Nuvoton W836xx, SMSC
//! SCH3xxx, ...) follow a common pattern:
//!
//! 1. Enter configuration mode by writing a magic byte sequence to an
//!    index port (commonly `0x2e` or `0x4e`).
//! 2. Select a Logical Device Number (LDN) via config register `0x07`.
//! 3. Program the LDN's registers (`0x30` = enable, `0x60/0x61` = I/O
//!    base, `0x70` = IRQ, ...).
//! 4. Exit configuration mode by writing a chip-specific sequence.
//!
//! Individual chips differ only in:
//! - The enter-config magic sequence (e.g., `[0x87, 0x87]` for ITE,
//!   `[0x87, 0x87]` twice for some W836xx, `[0x55]` for SMSC).
//! - The exit-config register/value (`(0x02, 0x02)` for ITE).
//! - Which LDNs map to which functions (COM1 is LDN 1 on ITE, LDN 2 on
//!   W836xx).
//! - The chip ID reported by reading `0x20/0x21`.
//!
//! The `SuperIoChip` trait captures all of these per-chip details as
//! associated constants. The generic `SuperIo<C>` driver then works
//! uniformly for all chips — a new chip requires only ~25 lines.
//!
//! Board authors never touch LDNs. They describe functions by name
//! ([`ComPortConfig`], [`KbcConfig`], etc.) and the driver maps names
//! to the chip's LDNs via the trait's associated constants.

#![allow(clippy::redundant_locals)]

use fstart_core::services::device::DeviceError;

use crate::{IoResource, IrqResource, LogicalDevice};
use core::marker::PhantomData;

/// Standard PC/AT i8042 data port.
pub const I8042_DATA_PORT: u16 = 0x60;

/// Standard PC/AT i8042 status and command port.
pub const I8042_COMMAND_PORT: u16 = 0x64;

/// Leave a PC/AT i8042 controller quiet for OS handoff.
///
/// This drains stale output bytes and writes a command byte with the keyboard
/// interface enabled, AUX disabled, translation enabled, and IRQ generation
/// disabled. Operating systems such as Linux run their own i8042 probe and
/// re-enable IRQs after handlers are installed.
pub fn quiesce_i8042_for_os() {
    quiesce_i8042_for_os_at(I8042_DATA_PORT, I8042_COMMAND_PORT);
}

/// Leave an i8042 controller quiet for OS handoff using explicit ports.
pub fn quiesce_i8042_for_os_at(data_port: u16, command_port: u16) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        // SAFETY: callers select the legacy i8042 I/O ports decoded by the platform.
        unsafe {
            if !i8042_flush(data_port, command_port) || !i8042_wait_input_empty(command_port) {
                return;
            }

            fstart_core::pio::outb(command_port, 0x60);
            if !i8042_wait_input_empty(command_port) {
                return;
            }
            fstart_core::pio::outb(data_port, 0x64);
            let _ = i8042_flush(data_port, command_port);
        }
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        let _ = (data_port, command_port);
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
unsafe fn i8042_wait_input_empty(status_port: u16) -> bool {
    for _ in 0..100_000 {
        // SAFETY: caller selected a decoded i8042 status port.
        if unsafe { fstart_core::pio::inb(status_port) } & 0x02 == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
unsafe fn i8042_flush(data_port: u16, status_port: u16) -> bool {
    for _ in 0..256 {
        // SAFETY: caller selected decoded i8042 data/status ports.
        let status = unsafe { fstart_core::pio::inb(status_port) };
        if status & 0x01 == 0 {
            return true;
        }
        // SAFETY: output buffer is full; reading drains one byte.
        let _ = unsafe { fstart_core::pio::inb(data_port) };
    }
    false
}

// ===================================================================
// Common SuperIO configuration register indices
// ===================================================================

/// Device ID high byte.
const SIO_REG_DEVID_HI: u8 = 0x20;
/// Device ID low byte.
const SIO_REG_DEVID_LO: u8 = 0x21;

// ---------------------------------------------------------------------------
// The SuperIoChip trait — per-chip specialization
// ---------------------------------------------------------------------------

/// Per-chip characterization for the generic [`SuperIo`] driver.
///
/// A chip descriptor is a zero-sized type that implements this trait
/// as a bag of associated constants. Each constant tells the generic
/// driver how to talk to this particular chip.
pub trait SuperIoChip: Send + Sync + 'static {
    /// Magic byte sequence that unlocks configuration mode.
    ///
    /// Written in order to the chip's index port. For ITE parts this
    /// is `[0x87, 0x87]`; for Winbond `[0x87, 0x87]` twice is common.
    const ENTER_SEQ: &'static [u8];
    /// Register offset to write for exiting configuration mode.
    const EXIT_REG: u8;
    /// Value to write at [`Self::EXIT_REG`] to exit configuration mode.
    const EXIT_VAL: u8;
    /// Expected chip ID (combined from registers `0x20` and `0x21`).
    ///
    /// `0x20` is the high byte, `0x21` the low byte. Driver init fails
    /// with [`DeviceError::InitFailed`] if the read value does not match.
    const CHIP_ID: u16;
    /// Mask off revision bits embedded in the ID on some Winbond parts.
    const CHIP_ID_MASK: u16 = 0xffff;
    /// A compatible alternate ID can share the same logical-device layout.
    fn matches_chip_id(id: u16) -> bool {
        id & Self::CHIP_ID_MASK == Self::CHIP_ID
    }
    /// Combined keyboard/mouse LDNs store the mouse IRQ in slot 1 (0x72).
    const MOUSE_IRQ_SECONDARY: bool = false;

    /// LDN for COM1, if supported.
    const COM1_LDN: Option<u8>;
    /// LDN for COM2, if supported.
    const COM2_LDN: Option<u8>;
    /// LDN for the PS/2 keyboard controller, if supported.
    const KBC_LDN: Option<u8>;
    /// LDN for the PS/2 mouse, if supported.
    const MOUSE_LDN: Option<u8>;
    /// LDN for the embedded controller / environment controller.
    const EC_LDN: Option<u8>;
    /// LDN for GPIO, if supported.
    const GPIO_LDN: Option<u8>;
    /// LDN for consumer IR, if supported.
    const CIR_LDN: Option<u8>;
    /// LDN for the parallel port, if supported.
    const PARALLEL_LDN: Option<u8>;

    /// Raw exit byte written straight to the index port instead of the
    /// `EXIT_REG`/`EXIT_VAL` register/value pair.
    ///
    /// SMSC parts (LPC47M15x: `0xAA`) exit configuration mode with a
    /// single write to the index port; a register write would land on an
    /// unrelated data port after the exit. `None` (default) keeps the
    /// register/value behavior used by ITE/Winbond/NSC parts.
    const EXIT_RAW: Option<u8> = None;

    /// Always-accessible controllers (NSC) have no configuration-exit command.
    const EXIT_NOOP: bool = false;

    /// GPIO address slot. Preserve historical Secondary-slot programming by
    /// default; conventional single-base controllers override it to Primary.
    fn gpio_io_resource(base: u16) -> IoResource {
        IoResource::Secondary(base)
    }

    /// Pure chip-specific preflight, before construction or initialization I/O.
    fn validate_config(_config: &SuperIoConfig) -> Result<(), DeviceError> {
        Ok(())
    }

    /// Optional chip-specific init hook, invoked inside config mode
    /// after the ID check and before any LDN is configured.
    fn chip_init(_base_port: u16) {}

    /// Optional override byte appended to the enter sequence.
    ///
    /// ITE parts use `0x55` for port 0x2E and `0xAA` for port 0x4E as
    /// the fourth byte. Chips that don't need this return `None`.
    fn enter_last_byte(base_port: u16) -> Option<u8> {
        let _ = base_port;
        None
    }
}

// ---------------------------------------------------------------------------
// Config types
// ---------------------------------------------------------------------------

/// Top-level SuperIO config shared by every chip.
///
/// Board authors enable individual functions by setting the matching
/// field to `Some(...)`. The base port (e.g., `0x2e`) comes from the
/// device's `bus: Lpc(0x2e)` attachment, not from this config.
#[derive(Debug, Clone, Default)]
pub struct SuperIoConfig {
    /// Primary UART (COM1).
    pub com1: Option<ComPortConfig>,
    /// Secondary UART (COM2).
    pub com2: Option<ComPortConfig>,
    /// PS/2 keyboard controller.
    pub keyboard: Option<KbcConfig>,
    /// PS/2 mouse.
    pub mouse: Option<MouseConfig>,
    /// Embedded / environment controller.
    pub env_controller: Option<EcConfig>,
    /// Parallel port.
    pub parallel: Option<ParallelConfig>,
    /// Consumer IR receiver.
    pub cir: Option<CirConfig>,
    /// General-purpose I/O.
    pub gpio: Option<GpioConfig>,
    /// ACPI namespace name for the SuperIO container device (e.g., "SIO0").
    ///
    /// When set, ACPI generation emits child device nodes for each
    /// enabled LDN (COM1, KBC, mouse, etc.) with standard PNP HIDs.
    pub acpi_name: Option<heapless::String<8>>,
    /// Which COM port to use as the firmware console.
    ///
    /// When set to `"com1"` or `"com2"`, the SuperIO driver implements
    /// the `Console` service directly — no separate NS16550 child
    /// device is needed.  The driver initializes the 16550 registers
    /// (baud divisor, 8N1, FIFO enable) during `init()` and provides
    /// `write_byte`/`read_byte` via port I/O at the COM port's
    /// configured `io_base`.
    pub console_port: Option<heapless::String<8>>,
}

/// 16550-compatible UART settings exposed by the SuperIO.
#[derive(Debug, Clone, Copy)]
pub struct ComPortConfig {
    /// I/O base port (e.g., `0x3F8`).
    pub io_base: u16,
    /// IRQ number.
    pub irq: u8,
    /// Desired baud rate (default 115200).
    pub baud_rate: u32,
}

/// PS/2 keyboard controller settings.
#[derive(Debug, Clone, Copy)]
pub struct KbcConfig {
    /// Primary I/O base (typically `0x60`).
    pub io_base: u16,
    /// Extended I/O base (typically `0x64`).
    pub io_ext: u16,
    /// IRQ number (typically 1).
    pub irq: u8,
    /// Enable keyboard scanning and interrupts after a successful probe.
    /// Boards requiring a quiet controller at OS handoff set this to false.
    pub enable_keyboard_irq: bool,
}

/// PS/2 mouse settings.
#[derive(Debug, Clone, Copy)]
pub struct MouseConfig {
    /// IRQ number (typically 12).
    pub irq: u8,
}

/// Embedded controller / environment controller settings.
#[derive(Debug, Clone, Copy)]
pub struct EcConfig {
    /// Primary EC I/O base.
    pub io_base: u16,
    /// Secondary (extended) EC I/O base.
    pub io_ext: u16,
}

/// Parallel port settings.
#[derive(Debug, Clone, Copy)]
pub struct ParallelConfig {
    /// I/O base port (typically `0x378`).
    pub io_base: u16,
    /// IRQ number (typically 7).
    pub irq: u8,
}

/// Consumer IR receiver settings.
#[derive(Debug, Clone, Copy)]
pub struct CirConfig {
    /// I/O base port.
    pub io_base: u16,
    /// IRQ number.
    pub irq: u8,
}

/// GPIO block settings.
#[derive(Debug, Clone, Copy)]
pub struct GpioConfig {
    /// Base I/O port for the GPIO registers.
    pub io_base: u16,
}

// ---------------------------------------------------------------------------
// Generic SuperIo<C> driver
// ---------------------------------------------------------------------------

/// Generic SuperIO driver parameterized by a [`SuperIoChip`] descriptor.
///
/// Constructed via [`SuperIo::new_at_base`] with the board's LPC PnP index port.
///
/// When the `com1` config is present, the driver implements [`Console`]
/// by accessing the classic NS16550 registers at `com1.io_base`. This
/// makes the SuperIO usable as an early console without needing a separate
/// NS16550 runtime device.
pub struct SuperIo<C: SuperIoChip> {
    /// LPC config index port (e.g., `0x2e` or `0x4e`).
    base_port: u16,
    /// Saved config (used at `init()` time to actually program the chip).
    pub(crate) config: SuperIoConfig,
    /// S3 resume: restore the KBC resources without touching the 8042.
    resume: bool,
    _phantom: PhantomData<C>,
}

// SAFETY: All I/O is port-based with CPU-exclusive ownership; no shared
// state across threads (firmware is single-threaded).
unsafe impl<C: SuperIoChip> Send for SuperIo<C> {}
unsafe impl<C: SuperIoChip> Sync for SuperIo<C> {}

impl<C: SuperIoChip> SuperIo<C> {
    /// Index port (writes select the config register).
    #[inline]
    pub(crate) fn idx_port(&self) -> u16 {
        self.base_port
    }

    /// Data port (reads/writes the currently-selected register).
    #[inline]
    pub(crate) fn data_port(&self) -> u16 {
        self.base_port + 1
    }

    /// Enter configuration mode by writing the chip-specific sequence.
    pub(crate) fn enter_config(&self) {
        for b in C::ENTER_SEQ {
            // SAFETY: base_port is from the board metadata, `b` is a chip constant.
            unsafe { fstart_core::pio::outb(self.idx_port(), *b) };
        }
        // Some chips (ITE) need a port-dependent final byte.
        if let Some(last) = C::enter_last_byte(self.base_port) {
            unsafe { fstart_core::pio::outb(self.idx_port(), last) };
        }
    }

    /// Exit configuration mode.
    pub(crate) fn exit_config(&self) {
        if C::EXIT_NOOP {
            return;
        }
        // SAFETY: chip-provided constants; base_port validated in new_at_base.
        unsafe {
            if let Some(byte) = C::EXIT_RAW {
                fstart_core::pio::outb(self.idx_port(), byte);
            } else {
                fstart_core::pio::outb(self.idx_port(), C::EXIT_REG);
                fstart_core::pio::outb(self.data_port(), C::EXIT_VAL);
            }
        }
    }

    /// Typed config register; callers bracket accesses with enter/exit_config.
    pub(crate) fn register<R: tock_registers::RegisterLongName>(
        &self,
        reg: u8,
    ) -> fstart_core::pio::IndexedPioRegister<R> {
        fstart_core::pio::IndexedPioRegister::ports(self.idx_port(), self.data_port(), reg)
    }

    /// Write an 8-bit value inside the caller-owned configuration session.
    pub(crate) fn write_reg(&self, reg: u8, val: u8) {
        use tock_registers::interfaces::Writeable;
        self.register::<()>(reg).set(val);
    }

    /// Read an 8-bit value inside the caller-owned configuration session.
    fn read_reg(&self, reg: u8) -> u8 {
        use tock_registers::interfaces::Readable;
        self.register::<()>(reg).get()
    }

    /// Select an LDN inside the caller-owned configuration session.
    pub(crate) fn logical_device(
        &self,
        ldn: u8,
    ) -> LogicalDevice<impl FnMut(u8) -> u8 + '_, impl FnMut(u8, u8) + '_> {
        LogicalDevice::select(
            ldn,
            |reg| self.read_reg(reg),
            |reg, value| self.write_reg(reg, value),
        )
    }

    /// Read the 16-bit chip ID from config registers.
    pub(crate) fn read_chip_id(&self) -> u16 {
        let hi = self.read_reg(SIO_REG_DEVID_HI) as u16;
        let lo = self.read_reg(SIO_REG_DEVID_LO) as u16;
        (hi << 8) | lo
    }

    /// Program a COM-port LDN (io_base, IRQ, enable).
    pub(crate) fn program_com(&self, ldn: u8, cfg: &ComPortConfig) {
        let mut device = self.logical_device(ldn);
        // Match coreboot's ite_enable_serial() relocation order.
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(cfg.io_base));
        device.set_irq(IrqResource::Primary(cfg.irq));
        device.set_enabled(true);
    }

    /// Program an EC/env-controller LDN (two I/O bases).
    fn program_ec(&self, ldn: u8, cfg: &EcConfig) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(IoResource::Primary(cfg.io_base));
        device.set_io_base(IoResource::Secondary(cfg.io_ext));
        device.set_enabled(true);
    }

    /// Program the keyboard controller LDN.
    fn program_kbc(&self, ldn: u8, cfg: &KbcConfig) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(IoResource::Primary(cfg.io_base));
        device.set_io_base(IoResource::Secondary(cfg.io_ext));
        device.set_irq(IrqResource::Primary(cfg.irq));
        device.set_enabled(true);
        // coreboot pc_keyboard_init: the OS owns the 8042 across S3.
        if self.resume {
            return;
        }
        self.init_kbc_coreboot(
            cfg.io_base,
            cfg.io_ext,
            self.config.mouse.is_some(),
            cfg.enable_keyboard_irq,
        );
        if !cfg.enable_keyboard_irq {
            quiesce_i8042_for_os_at(cfg.io_base, cfg.io_ext);
        }
    }

    fn init_kbc_coreboot(
        &self,
        data_port: u16,
        command_port: u16,
        enable_aux: bool,
        enable_irq: bool,
    ) {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        unsafe {
            // Port the essential parts of coreboot pc_keyboard_init(): drain
            // stale bytes, self-test the 8042, then enable IRQs only after the
            // keyboard (and optional AUX mouse) have been reset/programmed.
            // Probe AUX only when the board advertises a mouse.
            if !Self::kbc_flush(data_port, command_port) {
                return;
            }
            if !Self::kbc_wait_input_empty(command_port) {
                return;
            }
            fstart_core::pio::outb(command_port, 0xAA); // controller self-test
            if !Self::kbc_wait_output_full(command_port) || fstart_core::pio::inb(data_port) != 0x55
            {
                return;
            }
            let _ = Self::kbc_flush(data_port, command_port);

            if !Self::kbc_wait_input_empty(command_port) {
                return;
            }
            fstart_core::pio::outb(command_port, 0xAB); // keyboard interface test
            if !Self::kbc_wait_output_full(command_port) {
                return;
            }
            let _ = fstart_core::pio::inb(data_port);

            // Enable keyboard interface and keep AUX disabled until the mouse
            // path is explicitly tested.  IRQs stay off while cleaning/programming.
            if !Self::kbc_write_command_byte(data_port, command_port, 0x20) {
                return;
            }
            let _ = Self::kbc_flush(data_port, command_port);

            if enable_aux {
                if !Self::kbc_wait_input_empty(command_port) {
                    return;
                }
                fstart_core::pio::outb(command_port, 0xA8); // enable AUX interface
                if !Self::kbc_wait_input_empty(command_port) {
                    return;
                }
                fstart_core::pio::outb(command_port, 0xA9); // AUX interface test
                if !Self::kbc_wait_output_full(command_port)
                    || fstart_core::pio::inb(data_port) != 0x00
                {
                    let _ = Self::kbc_write_command_byte(data_port, command_port, 0x20);
                } else {
                    let _ = Self::kbc_flush(data_port, command_port);
                }
            }

            // Reset keyboard and require the same ACK/self-test sequence as
            // coreboot. If no keyboard is present, leave the 8042 command byte
            // at 0x20 (keyboard interface enabled, IRQ1 disabled, AUX disabled)
            // instead of unconditionally enabling IRQ1 on a floating line.
            if Self::kbc_send_keyboard(data_port, command_port, 0xFF) != Some(0xFA) {
                let _ = Self::kbc_flush(data_port, command_port);
                return;
            }
            if !Self::kbc_wait_output_full(command_port) || fstart_core::pio::inb(data_port) != 0xAA
            {
                let _ = Self::kbc_flush(data_port, command_port);
                return;
            }
            if Self::kbc_send_keyboard(data_port, command_port, 0xF5) != Some(0xFA) {
                return;
            }
            if Self::kbc_send_keyboard(data_port, command_port, 0xF0) != Some(0xFA) {
                return;
            }
            if Self::kbc_send_keyboard(data_port, command_port, 0x02) != Some(0xFA) {
                return;
            }
            // Never enable a floating interrupt or start scanning before the
            // keyboard has acknowledged reset and scan-set programming.
            if enable_irq && Self::kbc_send_keyboard(data_port, command_port, 0xF4) == Some(0xFA) {
                // Translation, system flag, keyboard IRQ; AUX remains disabled.
                let _ = Self::kbc_write_command_byte(data_port, command_port, 0x65);
            }
        }
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe fn kbc_wait_input_empty(status_port: u16) -> bool {
        for _ in 0..100_000 {
            // SAFETY: caller selected a decoded i8042 status port.
            if unsafe { fstart_core::pio::inb(status_port) } & 0x02 == 0 {
                return true;
            }
        }
        false
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe fn kbc_wait_output_full(status_port: u16) -> bool {
        for _ in 0..100_000 {
            // SAFETY: caller selected a decoded i8042 status port.
            if unsafe { fstart_core::pio::inb(status_port) } & 0x01 != 0 {
                return true;
            }
        }
        false
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe fn kbc_flush(data_port: u16, status_port: u16) -> bool {
        for _ in 0..1024 {
            // SAFETY: caller selected decoded i8042 data/status ports.
            let status = unsafe { fstart_core::pio::inb(status_port) };
            if status & 0x03 == 0 {
                return true;
            }
            if status & 0x01 != 0 {
                // SAFETY: output buffer is full; reading drains one byte.
                let _ = unsafe { fstart_core::pio::inb(data_port) };
            }
        }
        false
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe fn kbc_write_command_byte(data_port: u16, command_port: u16, value: u8) -> bool {
        // SAFETY: caller selected decoded i8042 data/status ports.
        if !unsafe { Self::kbc_wait_input_empty(command_port) } {
            return false;
        }
        // SAFETY: caller selected decoded i8042 command/data ports.
        unsafe { fstart_core::pio::outb(command_port, 0x60) };
        // SAFETY: caller selected decoded i8042 data/status ports.
        if !unsafe { Self::kbc_wait_input_empty(command_port) } {
            return false;
        }
        // SAFETY: caller selected decoded i8042 command/data ports.
        unsafe { fstart_core::pio::outb(data_port, value) };
        // SAFETY: caller selected decoded i8042 data/status ports.
        unsafe { Self::kbc_wait_input_empty(command_port) }
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    unsafe fn kbc_send_keyboard(data_port: u16, status_port: u16, command: u8) -> Option<u8> {
        // SAFETY: caller selected decoded i8042 data/status ports.
        if !unsafe { Self::kbc_wait_input_empty(status_port) } {
            return None;
        }
        // SAFETY: caller selected decoded i8042 data/status ports.
        unsafe { fstart_core::pio::outb(data_port, command) };
        // SAFETY: caller selected decoded i8042 data/status ports.
        if !unsafe { Self::kbc_wait_output_full(status_port) } {
            return None;
        }
        // SAFETY: output buffer is full; reading consumes the keyboard response.
        Some(unsafe { fstart_core::pio::inb(data_port) })
    }

    /// Program the mouse LDN (IRQ only).
    ///
    /// IT8721F exposes PS/2 mouse as its own LDN 0x06, and coreboot's
    /// D41S config programs IRQ register 0x70 on that LDN.
    fn program_mouse(&self, ldn: u8, cfg: &MouseConfig) {
        let mut device = self.logical_device(ldn);
        device.set_irq(if C::MOUSE_IRQ_SECONDARY {
            IrqResource::Secondary(cfg.irq)
        } else {
            IrqResource::Primary(cfg.irq)
        });
        device.set_enabled(true);
    }

    /// Program a simple single-base LDN (parallel, CIR).
    pub(crate) fn program_simple(&self, ldn: u8, io_base: u16, irq: u8) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(IoResource::Primary(io_base));
        device.set_irq(IrqResource::Primary(irq));
        device.set_enabled(true);
    }

    /// Program the GPIO LDN (io_base, no IRQ).
    pub(crate) fn program_gpio(&self, ldn: u8, cfg: &GpioConfig) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(C::gpio_io_resource(cfg.io_base));
        device.set_enabled(true);
    }
}

fn unconfigured_ldns(requests: &[(Option<u8>, bool)]) -> impl Iterator<Item = u8> + '_ {
    requests
        .iter()
        .enumerate()
        .filter_map(move |(index, (ldn, _))| {
            let ldn = (*ldn)?;
            (!requests[..index]
                .iter()
                .any(|(other, _)| *other == Some(ldn))
                && !requests
                    .iter()
                    .any(|(other, enabled)| *other == Some(ldn) && *enabled))
            .then_some(ldn)
        })
}

impl<C: SuperIoChip> SuperIo<C> {
    /// Disable functions explicitly omitted by this owner's configuration.
    /// Unlike `init`, this deliberately does not preserve inherited decodes.
    /// Shared LDNs stay enabled if ANY of their functions is requested; chip
    /// functions outside the generic inventory (EC firmware, power, etc.) are
    /// untouched. Call before publishing an OS inventory that omits them.
    pub fn disable_unconfigured_functions(&mut self) -> Result<(), DeviceError> {
        let requests = [
            (C::COM1_LDN, self.config.com1.is_some()),
            (C::COM2_LDN, self.config.com2.is_some()),
            (C::KBC_LDN, self.config.keyboard.is_some()),
            (C::MOUSE_LDN, self.config.mouse.is_some()),
            (C::EC_LDN, self.config.env_controller.is_some()),
            (C::PARALLEL_LDN, self.config.parallel.is_some()),
            (C::CIR_LDN, self.config.cir.is_some()),
            (C::GPIO_LDN, self.config.gpio.is_some()),
        ];
        if requests
            .iter()
            .any(|(ldn, enabled)| *enabled && ldn.is_none())
        {
            return Err(DeviceError::MissingResource("unsupported LDN"));
        }
        self.enter_config();
        let result = (|| {
            if C::CHIP_ID != 0 && !C::matches_chip_id(self.read_chip_id()) {
                return Err(DeviceError::InitFailed);
            }
            for ldn in unconfigured_ldns(&requests) {
                let mut device = self.logical_device(ldn);
                if self.read_reg(0x07) != ldn {
                    return Err(DeviceError::InitFailed);
                }
                device.set_enabled(false);
                if device.is_enabled() {
                    return Err(DeviceError::InitFailed);
                }
            }
            Ok(())
        })();
        self.exit_config();
        result
    }

    /// Read back only requested UART activation, base and interrupt resources.
    /// This does not establish baud, physical signaling or other LDN state.
    pub fn verify_com_ports(&mut self) -> Result<(), DeviceError> {
        self.enter_config();
        let result = (|| {
            for (ldn, config) in [
                (C::COM1_LDN, self.config.com1),
                (C::COM2_LDN, self.config.com2),
            ] {
                let Some(config) = config else { continue };
                let ldn = ldn.ok_or(DeviceError::MissingResource("unsupported LDN"))?;
                let mut device = self.logical_device(ldn);
                if self.read_reg(0x07) != ldn
                    || !device.is_enabled()
                    || !device.matches_io_base(IoResource::Primary(config.io_base))
                    || !device.matches_irq(IrqResource::Primary(config.irq))
                {
                    return Err(DeviceError::InitFailed);
                }
            }
            Ok(())
        })();
        self.exit_config();
        result
    }

    /// On S3 resume, [`Self::init`] restores logical-device resources but
    /// sends no controller or keyboard commands.
    #[must_use]
    pub const fn resuming(mut self, resume: bool) -> Self {
        self.resume = resume;
        self
    }

    /// Construct a SuperIO at a fixed LPC PnP config port.
    pub fn new_at_base(config: SuperIoConfig, base_port: u16) -> Result<Self, DeviceError> {
        C::validate_config(&config)?;
        if base_port == 0 || base_port == u16::MAX {
            return Err(DeviceError::MissingResource("lpc_base"));
        }
        Ok(Self {
            base_port,
            config,
            resume: false,
            _phantom: PhantomData,
        })
    }
}

// ---------------------------------------------------------------------------
// Initialization
// ---------------------------------------------------------------------------

impl<C: SuperIoChip> SuperIo<C> {
    /// Validate configuration, check the chip ID, and program every enabled
    /// logical device.
    pub fn init(&mut self) -> Result<(), DeviceError> {
        C::validate_config(&self.config)?;
        self.enter_config();

        // Chip ID sanity check.  A CHIP_ID of 0 means the board uses a fixed
        // PnP resource where the chip ID registers are not reliable/available.
        if C::CHIP_ID != 0 {
            let id = self.read_chip_id();
            if !C::matches_chip_id(id) {
                self.exit_config();
                fstart_log::error!("superio: chip ID mismatch: read {:#06x}", id);
                return Err(DeviceError::InitFailed);
            }
        }

        C::chip_init(self.base_port);

        // Program each enabled function.  If the board requests a
        // function that the chip doesn't support (LDN is None), fail
        // so the misconfiguration is caught at boot, not later. Return these
        // errors without formatted logging: fixed-resource SMM callers must
        // not pull the formatter's panic paths into their handler.
        if let Some(cfg) = self.config.com1 {
            if let Some(ldn) = C::COM1_LDN {
                self.program_com(ldn, &cfg);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(cfg) = self.config.com2 {
            if let Some(ldn) = C::COM2_LDN {
                self.program_com(ldn, &cfg);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(cfg) = self.config.keyboard {
            if let Some(ldn) = C::KBC_LDN {
                self.program_kbc(ldn, &cfg);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(cfg) = self.config.mouse {
            if let Some(ldn) = C::MOUSE_LDN {
                self.program_mouse(ldn, &cfg);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(cfg) = self.config.env_controller {
            if let Some(ldn) = C::EC_LDN {
                self.program_ec(ldn, &cfg);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(cfg) = self.config.parallel {
            if let Some(ldn) = C::PARALLEL_LDN {
                self.program_simple(ldn, cfg.io_base, cfg.irq);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(cfg) = self.config.cir {
            if let Some(ldn) = C::CIR_LDN {
                self.program_simple(ldn, cfg.io_base, cfg.irq);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }
        if let Some(ref cfg) = self.config.gpio {
            if let Some(ldn) = C::GPIO_LDN {
                self.program_gpio(ldn, cfg);
            } else {
                self.exit_config();
                return Err(DeviceError::MissingResource("unsupported LDN"));
            }
        }

        self.exit_config();

        // If a console port is configured, initialize the 16550
        // registers (divisor latch, 8N1, FIFO enable) so the
        // SuperIO can serve as a Console without a separate NS16550
        // child device.
        if let Some(com) = self.console_com() {
            uart_init(com.io_base, com.baud_rate);
        }

        Ok(())
    }
}

impl<C: SuperIoChip> SuperIo<C> {
    /// Resolve the console COM port config from the `console_port` field.
    fn console_com(&self) -> Option<ComPortConfig> {
        let port = self.config.console_port.as_deref()?;
        match port {
            "com1" => self.config.com1,
            "com2" => self.config.com2,
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Console implementation — 16550 register access via PIO
// ---------------------------------------------------------------------------

// 16550 register indices (byte offset from io_base).
const UART_THR: u16 = 0; // Transmit Holding / Receive Buffer / Divisor Low
const UART_IER: u16 = 1; // Interrupt Enable / Divisor High
const UART_FCR: u16 = 2; // FIFO Control (write-only)
const UART_LCR: u16 = 3; // Line Control
const UART_MCR: u16 = 4; // Modem Control
const UART_LSR: u16 = 5; // Line Status

/// LSR bit: Transmitter Holding Register Empty.
const LSR_THRE: u8 = 1 << 5;
/// LSR bit: Data Ready.
const LSR_DR: u8 = 1 << 0;
/// LCR bit: Divisor Latch Access Bit.
const LCR_DLAB: u8 = 1 << 7;

/// Standard ISA UART input clock (1.8432 MHz).
const ISA_UART_CLOCK: u32 = 1_843_200;
/// Conservative transmit wait bound, matching coreboot's 8250 I/O driver.
const UART_SINGLE_CHAR_TIMEOUT: u32 = 50_000;

/// Initialize a 16550 UART at `io_base` to 8N1 at the given baud rate.
///
/// Matches coreboot's 8250 I/O init path: do not wait for TEMT before
/// programming the UART.  A disabled or not-yet-decoded SuperIO UART may
/// report LSR=0, and an unbounded pre-init wait would hang before the first
/// console byte is possible.
fn uart_init(io_base: u16, baud_rate: u32) {
    let baud = if baud_rate == 0 { 115_200 } else { baud_rate };
    // Divide before rounding to avoid overflowing baud * 16 to zero. This
    // is equivalent to (clock + baud * 8) / (baud * 16) without overflow.
    let divisor = (ISA_UART_CLOCK / baud + 8) / 16;

    // SAFETY: io_base comes from the board metadata config.
    unsafe {
        // Disable interrupts.
        fstart_core::pio::outb(io_base + UART_IER, 0);
        // Enable FIFO and clear both FIFOs.
        fstart_core::pio::outb(io_base + UART_FCR, 0x07);
        // Assert DTR + RTS + OUT2. OUT2 gates the 16550 interrupt output on
        // PC-compatible SuperIO UARTs; leaving it low can produce confused
        // legacy IRQ behaviour once Linux switches from earlycon to 8250.
        fstart_core::pio::outb(io_base + UART_MCR, 0x0b);
        // Set baud via divisor latch, with 8N1 selected.
        fstart_core::pio::outb(io_base + UART_LCR, LCR_DLAB | 0x03);
        fstart_core::pio::outb(io_base + UART_THR, divisor as u8);
        fstart_core::pio::outb(io_base + UART_IER, (divisor >> 8) as u8);
        fstart_core::pio::outb(io_base + UART_LCR, 0x03);
    }
}

impl<C: SuperIoChip> fstart_core::services::Console for SuperIo<C> {
    fn write_byte(&self, byte: u8) -> Result<(), fstart_core::services::ServiceError> {
        let com = match self.console_com() {
            Some(c) => c,
            None => return Err(fstart_core::services::ServiceError::NotSupported),
        };
        // SAFETY: io_base from board config.
        unsafe {
            let mut timeout = UART_SINGLE_CHAR_TIMEOUT;
            while timeout != 0 && fstart_core::pio::inb(com.io_base + UART_LSR) & LSR_THRE == 0 {
                timeout -= 1;
                core::hint::spin_loop();
            }
            fstart_core::pio::outb(com.io_base + UART_THR, byte);
        }
        Ok(())
    }

    fn read_byte(&self) -> Result<Option<u8>, fstart_core::services::ServiceError> {
        let com = match self.console_com() {
            Some(c) => c,
            None => return Err(fstart_core::services::ServiceError::NotSupported),
        };
        // SAFETY: io_base from board config.
        unsafe {
            if fstart_core::pio::inb(com.io_base + UART_LSR) & LSR_DR != 0 {
                Ok(Some(fstart_core::pio::inb(com.io_base + UART_THR)))
            } else {
                Ok(None)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ACPI device generation — one DSDT node per enabled logical device
// ---------------------------------------------------------------------------

#[cfg(feature = "acpi")]
mod acpi_impl {
    extern crate alloc;
    use alloc::vec::Vec;
    use fstart_acpi::{AcpiPath, device::AcpiDevice};

    use super::*;

    // PNP ACPI HIDs for standard SuperIO logical devices.
    const HID_COM: &str = "PNP0501"; // 16550A-compatible COM port
    const HID_LPT: &str = "PNP0400"; // Standard LPT parallel port

    fn emit_named<const N: usize, const K: usize>(
        fragment: &fstart_acpi::BoundAmlFragment<N, K>,
        name: &str,
        irq: Option<u8>,
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        fragment
            .emit(&mut bytes)
            .expect("required Super I/O AML operands are invalid");
        assert!(
            name.len() <= 4
                && fstart_acpi::aml_linker::AmlPath::new(name).is_ok()
                && !name.contains(['\\', '^', '.']),
            "invalid Super I/O device NameSeg"
        );
        let name_offset = 3 + usize::from(bytes[2] >> 6);
        assert_eq!(&bytes[name_offset..name_offset + 4], b"____");
        bytes[name_offset..name_offset + 4].fill(b'_');
        bytes[name_offset..name_offset + name.len()].copy_from_slice(name.as_bytes());
        if let Some(irq) = irq {
            assert!(irq < 16, "Super I/O ISA IRQ exceeds 15");
            let descriptor = bytes
                .windows(3)
                .position(|window| window == [0x22, 0x01, 0x00] || window == [0x23, 0x01, 0x00])
                .expect("Super I/O IRQ descriptor missing");
            bytes[descriptor + 1..descriptor + 3].copy_from_slice(&(1u16 << irq).to_le_bytes());
        }
        bytes
    }

    /// Emit an IO resource descriptor for the given port/size, plus an
    /// optional IRQ descriptor.
    fn ldn_device(
        name: &str,
        hid: &str,
        uid: u32,
        io_base: u16,
        io_size: u16,
        irq: Option<u8>,
        shared_irq: bool,
    ) -> Vec<u8> {
        let uid = u64::from(uid);
        let io_base = u64::from(io_base);
        let io_size = u64::from(io_size);
        let hid = u64::from(fstart_acpi::eisa_id(hid));
        if irq.is_some() && shared_irq {
            let fragment = fstart_acpi_macros::acpi_dsl! {
                Device("____") {
                    Name("_HID", #{dword hid});
                    Name("_UID", #{dword uid});
                    Name("_CRS", ResourceTemplate {
                        IO(#{word io_base}, #{word io_base}, 0x01u8, #{byte io_size});
                        IRQ(Edge, ActiveHigh, Shared, 0u8);
                    });
                }
            };
            emit_named(&fragment, name, irq)
        } else if irq.is_some() {
            let fragment = fstart_acpi_macros::acpi_dsl! {
                Device("____") {
                    Name("_HID", #{dword hid});
                    Name("_UID", #{dword uid});
                    Name("_CRS", ResourceTemplate {
                        IO(#{word io_base}, #{word io_base}, 0x01u8, #{byte io_size});
                        IRQNoFlags(0u8);
                    });
                }
            };
            emit_named(&fragment, name, irq)
        } else {
            let fragment = fstart_acpi_macros::acpi_dsl! {
                Device("____") {
                    Name("_HID", #{dword hid});
                    Name("_UID", #{dword uid});
                    Name("_CRS", ResourceTemplate {
                        IO(#{word io_base}, #{word io_base}, 0x01u8, #{byte io_size});
                    });
                }
            };
            emit_named(&fragment, name, None)
        }
    }

    fn emit<const N: usize, const K: usize>(
        fragment: &fstart_acpi::BoundAmlFragment<N, K>,
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        fragment
            .emit(&mut bytes)
            .expect("required Super I/O AML operands are invalid");
        bytes
    }

    /// Environment controller resources.
    fn ec_device(cfg: &EcConfig) -> Vec<u8> {
        let base1 = u64::from(cfg.io_base);
        let base2 = u64::from(cfg.io_ext);
        emit(&fstart_acpi_macros::acpi_dsl! {
            Device("EC00") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 0u32);
                Name("_CRS", ResourceTemplate {
                    IO(#{word base1}, #{word base1}, 0x01u8, 0x08u8);
                    IO(#{word base2}, #{word base2}, 0x01u8, 0x04u8);
                });
            }
        })
    }

    const UART_NAMES: [&str; 9] = [
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    ];
    const DEFAULT_UART_POLICY: UartAcpiPolicy = UartAcpiPolicy {
        numbers: [1, 2],
        shared_irq: false,
    };

    fn uart_name(number: u8) -> &'static str {
        UART_NAMES[usize::from(number) - 1]
    }

    /// Produce unscoped DSDT AML for all enabled SuperIO logical devices.
    pub fn superio_dsdt_aml(config: &SuperIoConfig) -> Vec<u8> {
        superio_dsdt_aml_with_uart_policy(config, DEFAULT_UART_POLICY)
    }

    /// SPCR for a board's fixed COM1 console. The board must have enabled COM1
    /// and placed `superio_dsdt_aml(config)` under `lpc`, with ISA IRQ = GSI.
    pub fn superio_com1_spcr(config: &SuperIoConfig, lpc: AcpiPath) -> Option<Vec<u8>> {
        let com = config.com1.as_ref()?;
        let path = lpc.child(uart_name(DEFAULT_UART_POLICY.numbers[0]));
        Some(fstart_acpi::serialize(
            &fstart_acpi::spcr::build_spcr_16550_io_named(
                com.io_base,
                com.irq,
                com.baud_rate,
                &path,
            ),
        ))
    }

    /// Board-assigned UART identity and ISA interrupt-sharing policy.
    #[derive(Debug, Clone, Copy)]
    pub struct UartAcpiPolicy {
        pub numbers: [u8; 2],
        /// Both UART descriptors use shareable edge/high IRQs. This describes
        /// OS resources, not electrical sharing or interrupt-controller setup.
        pub shared_irq: bool,
    }

    /// Emit UART nodes with board-assigned COM numbers and unique PNP0501
    /// UIDs. Multiple controllers may share an LPC scope: callers must choose
    /// distinct numbers across controllers and emit nonserial resources once.
    /// Numbers 1–9 fit an ACPI NameSeg. The default API retains COM1/2, UID0/1.
    pub fn superio_dsdt_aml_with_uart_policy(
        config: &SuperIoConfig,
        policy: UartAcpiPolicy,
    ) -> Vec<u8> {
        let uart_numbers = policy.numbers;
        assert!(uart_numbers.iter().all(|number| (1..=9).contains(number)));
        assert_ne!(uart_numbers[0], uart_numbers[1]);
        let mut aml = Vec::new();

        if let Some(ref com) = config.com1 {
            aml.extend(ldn_device(
                uart_name(uart_numbers[0]),
                HID_COM,
                u32::from(uart_numbers[0] - 1),
                com.io_base,
                8,
                Some(com.irq),
                policy.shared_irq,
            ));
        }
        if let Some(ref com) = config.com2 {
            aml.extend(ldn_device(
                uart_name(uart_numbers[1]),
                HID_COM,
                u32::from(uart_numbers[1] - 1),
                com.io_base,
                8,
                Some(com.irq),
                policy.shared_irq,
            ));
        }
        if let Some(ref kbc) = config.keyboard {
            aml.extend(fstart_acpi::devices::i8042_aml(
                kbc.io_base,
                kbc.io_ext,
                kbc.irq,
                config.mouse.as_ref().map(|mouse| mouse.irq),
            ));
        }
        if let Some(ref pp) = config.parallel {
            aml.extend(ldn_device(
                "LPT0",
                HID_LPT,
                0,
                pp.io_base,
                8,
                Some(pp.irq),
                false,
            ));
        }
        if let Some(ref ec) = config.env_controller {
            aml.extend(ec_device(ec));
        }
        if let Some(ref cir) = config.cir {
            aml.extend(ldn_device(
                "CIR0",
                "PNP0510",
                0,
                cir.io_base,
                8,
                Some(cir.irq),
                false,
            ));
        }

        aml
    }

    impl<C: SuperIoChip> AcpiDevice for SuperIo<C> {
        type Config = SuperIoConfig;

        /// Produce DSDT AML for all enabled SuperIO logical devices.
        fn dsdt_aml(&self, config: &Self::Config) -> Vec<u8> {
            superio_dsdt_aml(config)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn second_controller_has_distinct_uart_names_uids_and_resources() {
            let config = SuperIoConfig {
                com1: Some(ComPortConfig {
                    io_base: 0x3e8,
                    irq: 6,
                    baud_rate: 115200,
                }),
                com2: Some(ComPortConfig {
                    io_base: 0x2e8,
                    irq: 6,
                    baud_rate: 115200,
                }),
                ..SuperIoConfig::default()
            };
            let aml = superio_dsdt_aml_with_uart_policy(
                &config,
                UartAcpiPolicy {
                    numbers: [3, 4],
                    shared_irq: true,
                },
            );
            for name in [b"COM3", b"COM4"] {
                assert!(aml.windows(4).any(|bytes| bytes == name));
            }
            for uid in [2, 3] {
                assert!(
                    aml.windows(10)
                        .any(|bytes| bytes == [8, b'_', b'U', b'I', b'D', 12, uid, 0, 0, 0])
                );
            }
            for base in [0x3e8u16, 0x2e8] {
                let [low, high] = base.to_le_bytes();
                assert!(
                    aml.windows(8)
                        .any(|bytes| bytes == [0x47, 1, low, high, low, high, 1, 8])
                );
            }
            assert_eq!(
                aml.windows(4)
                    .filter(|bytes| *bytes == [0x23, 0x40, 0, 0x11])
                    .count(),
                2
            );
        }
    }
}

#[cfg(feature = "acpi")]
pub use acpi_impl::{
    UartAcpiPolicy, superio_com1_spcr, superio_dsdt_aml, superio_dsdt_aml_with_uart_policy,
};

#[cfg(test)]
mod lifecycle_tests {
    extern crate std;
    use super::unconfigured_ldns;
    use std::vec::Vec;

    #[test]
    fn omitted_functions_do_not_disable_requested_siblings_or_repeat_shared_ldns() {
        // A keyboard/mouse pair shares LDN5. Either enabled request keeps
        // the entire LDN alive, regardless of inventory ordering.
        for requests in [
            [
                (Some(5), true),
                (Some(5), false),
                (Some(3), false),
                (Some(3), false),
                (None, false),
            ],
            [
                (Some(5), false),
                (Some(5), true),
                (Some(3), false),
                (Some(3), false),
                (None, false),
            ],
        ] {
            assert_eq!(unconfigured_ldns(&requests).collect::<Vec<_>>(), [3]);
        }
        assert_eq!(
            unconfigured_ldns(&[(Some(5), false), (Some(5), false)]).collect::<Vec<_>>(),
            [5],
        );
    }
}
