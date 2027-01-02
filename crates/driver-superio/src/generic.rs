use fstart_core::services::device::DeviceError;

use crate::{IoResource, IrqResource, LogicalDevice};
use core::marker::PhantomData;
use fstart_driver_uart::ns16550::{AccessMode, Ns16550, Ns16550Config};
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use tock_registers::interfaces::{Readable, Writeable};
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use tock_registers::register_bitfields;

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
register_bitfields![u8,
    /// i8042 status register, command/status port read (8 bits).
    I8042Status [
        OBF OFFSET(0) NUMBITS(1) [],
        IBF OFFSET(1) NUMBITS(1) []
    ],
    /// i8042 controller command byte, written via command 0x60 (8 bits).
    I8042CommandByte [
        KBD_IRQ OFFSET(0) NUMBITS(1) [],
        AUX_IRQ OFFSET(1) NUMBITS(1) [],
        SYS_FLAG OFFSET(2) NUMBITS(1) [],
        KBD_DISABLE OFFSET(4) NUMBITS(1) [],
        AUX_DISABLE OFFSET(5) NUMBITS(1) [],
        XLATE OFFSET(6) NUMBITS(1) []
    ]
];

pub const I8042_DATA_PORT: u16 = 0x60;

pub const I8042_COMMAND_PORT: u16 = 0x64;

/// Typed PC/AT i8042 keyboard controller port pair.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
struct I8042 {
    data: fstart_core::pio::PioRegister<u8>,
    status: fstart_core::pio::PioRegister<u8, I8042Status::Register>,
    command: fstart_core::pio::PioRegister<u8>,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl I8042 {
    const fn new(data_port: u16, command_port: u16) -> Self {
        Self {
            data: fstart_core::pio::PioRegister::new(data_port),
            status: fstart_core::pio::PioRegister::new(command_port),
            command: fstart_core::pio::PioRegister::new(command_port),
        }
    }

    fn wait_input_empty(&self) -> bool {
        for _ in 0..100_000 {
            if !self.status.is_set(I8042Status::IBF) {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    fn wait_output_full(&self) -> bool {
        for _ in 0..100_000 {
            if self.status.is_set(I8042Status::OBF) {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    fn flush(&self) -> bool {
        for _ in 0..1024 {
            if !self.wait_input_empty() {
                return false;
            }
            let status = self.status.extract();
            if !status.is_set(I8042Status::OBF) && !status.is_set(I8042Status::IBF) {
                return true;
            }
            if status.is_set(I8042Status::OBF) {
                let _ = self.data.get();
            }
        }
        false
    }

    fn send_command(&self, cmd: u8) -> bool {
        if !self.wait_input_empty() {
            return false;
        }
        self.command.set(cmd);
        true
    }

    fn write_command_byte(
        &self,
        value: tock_registers::fields::FieldValue<u8, I8042CommandByte::Register>,
    ) -> bool {
        if !self.send_command(0x60) || !self.wait_input_empty() {
            return false;
        }
        self.data.set(value.value);
        self.wait_input_empty()
    }

    fn send_keyboard(&self, cmd: u8) -> Option<u8> {
        if !self.wait_input_empty() {
            return None;
        }
        self.data.set(cmd);
        self.wait_output_full().then(|| self.data.get())
    }

    fn quiesce(&self) {
        if !self.flush() {
            return;
        }
        // Keyboard enabled, AUX disabled, translation + system flag set, IRQs off.
        let _ = self.write_command_byte(
            I8042CommandByte::XLATE::SET
                + I8042CommandByte::AUX_DISABLE::SET
                + I8042CommandByte::SYS_FLAG::SET,
        );
        let _ = self.flush();
    }

    fn init(&self, enable_aux: bool, enable_irq: bool) {
        // Drain stale bytes, self-test the 8042, then enable IRQs only after
        // the keyboard (and optional AUX mouse) have been reset/programmed.
        // Probe AUX only when the board advertises a mouse.
        if !self.flush() || !self.send_command(0xAA) {
            return;
        }
        if !self.wait_output_full() || self.data.get() != 0x55 {
            return;
        }
        let _ = self.flush();

        if !self.send_command(0xAB) || !self.wait_output_full() {
            return;
        }
        let _ = self.data.get();

        // Enable keyboard interface and keep AUX disabled until the mouse
        // path is explicitly tested. IRQs stay off while cleaning/programming.
        if !self.write_command_byte(I8042CommandByte::AUX_DISABLE::SET) {
            return;
        }
        let _ = self.flush();

        if enable_aux {
            if !self.send_command(0xA8) || !self.send_command(0xA9) {
                return;
            }
            if !self.wait_output_full() || self.data.get() != 0x00 {
                let _ = self.write_command_byte(I8042CommandByte::AUX_DISABLE::SET);
            } else {
                let _ = self.flush();
            }
        }

        // Reset keyboard and require the standard ACK/self-test sequence.
        // If no keyboard is present, leave the 8042 command byte
        // at AUX_DISABLE (keyboard interface enabled, IRQ1 disabled, AUX
        // disabled) instead of unconditionally enabling IRQ1 on a floating line.
        if self.send_keyboard(0xFF) != Some(0xFA) {
            let _ = self.flush();
            return;
        }
        if !self.wait_output_full() || self.data.get() != 0xAA {
            let _ = self.flush();
            return;
        }
        if self.send_keyboard(0xF5) != Some(0xFA)
            || self.send_keyboard(0xF0) != Some(0xFA)
            || self.send_keyboard(0x02) != Some(0xFA)
        {
            return;
        }
        // Never enable a floating interrupt or start scanning before the
        // keyboard has acknowledged reset and scan-set programming.
        if enable_irq && self.send_keyboard(0xF4) == Some(0xFA) {
            // Translation, system flag, keyboard IRQ; AUX remains disabled.
            let _ = self.write_command_byte(
                I8042CommandByte::XLATE::SET
                    + I8042CommandByte::AUX_DISABLE::SET
                    + I8042CommandByte::SYS_FLAG::SET
                    + I8042CommandByte::KBD_IRQ::SET,
            );
        }
    }
}

/// Leave a PC/AT i8042 controller quiet for OS handoff.
///
/// This drains stale output bytes and writes a command byte with the keyboard
/// interface enabled, AUX disabled, translation enabled, and IRQ generation
/// disabled. Operating systems such as Linux run their own i8042 probe and
/// re-enable IRQs after handlers are installed.
pub fn quiesce_i8042_for_os() {
    quiesce_i8042_for_os_at(I8042_DATA_PORT, I8042_COMMAND_PORT);
}

pub fn quiesce_i8042_for_os_at(data_port: u16, command_port: u16) {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    I8042::new(data_port, command_port).quiesce();

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        let _ = (data_port, command_port);
    }
}

const SIO_REG_DEVID_HI: u8 = 0x20;
const SIO_REG_DEVID_LO: u8 = 0x21;

pub trait SuperIoChip: Send + Sync + 'static {
    const ENTER_SEQ: &'static [u8];
    const EXIT_REG: u8;
    const EXIT_VAL: u8;
    const CHIP_ID: u16;
    /// Mask off revision bits embedded in the ID on some Winbond parts.
    const CHIP_ID_MASK: u16 = 0xffff;
    /// A compatible alternate ID can share the same logical-device layout.
    fn matches_chip_id(id: u16) -> bool {
        id & Self::CHIP_ID_MASK == Self::CHIP_ID
    }
    /// Combined keyboard/mouse LDNs store the mouse IRQ in slot 1 (0x72).
    const MOUSE_IRQ_SECONDARY: bool = false;

    const COM1_LDN: Option<u8>;
    const COM2_LDN: Option<u8>;
    const KBC_LDN: Option<u8>;
    const MOUSE_LDN: Option<u8>;
    const EC_LDN: Option<u8>;
    const GPIO_LDN: Option<u8>;
    const CIR_LDN: Option<u8>;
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

    /// Required non-zero bitmask for single-window I/O resources (COM1, COM2,
    /// parallel, CIR). `None` skips mask checks.
    const IO_WINDOW_MASK: Option<u16> = None;

    /// Required non-zero bitmask for KBC I/O ports (`io_base`, `io_ext`).
    /// `None` skips mask checks.
    const KBC_IO_MASK: Option<u16> = None;

    fn validate_config(config: &SuperIoConfig) -> Result<(), DeviceError> {
        validate_declarative::<Self>(config)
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

#[derive(Debug, Clone, Default)]
pub struct SuperIoConfig {
    pub com1: Option<ComPortConfig>,
    pub com2: Option<ComPortConfig>,
    pub keyboard: Option<KbcConfig>,
    pub mouse: Option<MouseConfig>,
    pub env_controller: Option<EcConfig>,
    pub parallel: Option<ParallelConfig>,
    pub cir: Option<CirConfig>,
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

#[derive(Debug, Clone, Copy)]
pub struct ComPortConfig {
    pub io_base: u16,
    pub irq: u8,
    /// Desired baud rate (default 115200).
    pub baud_rate: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct KbcConfig {
    pub io_base: u16,
    pub io_ext: u16,
    pub irq: u8,
    /// Enable keyboard scanning and interrupts after a successful probe.
    /// Boards requiring a quiet controller at OS handoff set this to false.
    pub enable_keyboard_irq: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct MouseConfig {
    pub irq: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct EcConfig {
    pub io_base: u16,
    /// Secondary (extended) EC I/O base; 0 for none.
    pub io_ext: u16,
}

#[derive(Debug, Clone, Copy)]
pub struct ParallelConfig {
    pub io_base: u16,
    pub irq: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct CirConfig {
    pub io_base: u16,
    pub irq: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct GpioConfig {
    pub io_base: u16,
}

pub struct SuperIo<C: SuperIoChip> {
    base_port: u16,
    pub(crate) config: SuperIoConfig,
    /// Resolved PIO console UART when `config.console_port` selects COM1/COM2.
    console: Option<Ns16550>,
    /// S3 resume: restore the KBC resources without touching the 8042.
    resume: bool,
    _phantom: PhantomData<C>,
}

// SAFETY: All I/O is port-based with CPU-exclusive ownership; no shared
// state across threads (firmware is single-threaded).
unsafe impl<C: SuperIoChip> Send for SuperIo<C> {}
unsafe impl<C: SuperIoChip> Sync for SuperIo<C> {}

impl<C: SuperIoChip> SuperIo<C> {
    #[inline]
    pub(crate) fn idx_port(&self) -> u16 {
        self.base_port
    }

    #[inline]
    pub(crate) fn data_port(&self) -> u16 {
        self.base_port + 1
    }

    pub(crate) fn config_mode(&self) -> ConfigMode<'_, C> {
        for b in C::ENTER_SEQ {
            // SAFETY: base_port is from the board metadata, `b` is a chip constant.
            unsafe { fstart_core::pio::outb(self.idx_port(), *b) };
        }
        if let Some(last) = C::enter_last_byte(self.base_port) {
            unsafe { fstart_core::pio::outb(self.idx_port(), last) };
        }
        ConfigMode(self)
    }
}

/// Declarative preflight shared by chips: rejects functions whose `*_LDN` is
/// `None` and enforces optional `IO_WINDOW_MASK` / `KBC_IO_MASK` constraints.
pub(crate) fn validate_declarative<C: SuperIoChip + ?Sized>(
    config: &SuperIoConfig,
) -> Result<(), DeviceError> {
    let unsupported = [
        (C::COM1_LDN, config.com1.is_some()),
        (C::COM2_LDN, config.com2.is_some()),
        (C::KBC_LDN, config.keyboard.is_some()),
        (C::MOUSE_LDN, config.mouse.is_some()),
        (C::EC_LDN, config.env_controller.is_some()),
        (C::GPIO_LDN, config.gpio.is_some()),
        (C::CIR_LDN, config.cir.is_some()),
        (C::PARALLEL_LDN, config.parallel.is_some()),
    ]
    .into_iter()
    .any(|(ldn, requested)| requested && ldn.is_none());
    if unsupported {
        return Err(DeviceError::ConfigError);
    }
    if let Some(mask) = C::IO_WINDOW_MASK {
        for base in [
            config.com1.map(|c| c.io_base),
            config.com2.map(|c| c.io_base),
            config.parallel.map(|c| c.io_base),
            config.cir.map(|c| c.io_base),
        ]
        .into_iter()
        .flatten()
        {
            if base == 0 || base & !mask != 0 {
                return Err(DeviceError::ConfigError);
            }
        }
    }
    if let Some(mask) = C::KBC_IO_MASK
        && let Some(kbc) = config.keyboard
    {
        for base in [kbc.io_base, kbc.io_ext] {
            if base == 0 || base & !mask != 0 {
                return Err(DeviceError::ConfigError);
            }
        }
    }
    Ok(())
}

#[must_use = "dropping the session leaves configuration mode"]
pub(crate) struct ConfigMode<'a, C: SuperIoChip>(&'a SuperIo<C>);

impl<C: SuperIoChip> Drop for ConfigMode<'_, C> {
    fn drop(&mut self) {
        if C::EXIT_NOOP {
            return;
        }
        // SAFETY: chip-provided constants; base_port validated in new_at_base.
        unsafe {
            if let Some(byte) = C::EXIT_RAW {
                fstart_core::pio::outb(self.0.idx_port(), byte);
            } else {
                fstart_core::pio::outb(self.0.idx_port(), C::EXIT_REG);
                fstart_core::pio::outb(self.0.data_port(), C::EXIT_VAL);
            }
        }
    }
}

impl<C: SuperIoChip> ConfigMode<'_, C> {
    pub(crate) fn register<R: tock_registers::RegisterLongName>(
        &self,
        reg: u8,
    ) -> fstart_core::pio::IndexedPioRegister<R> {
        fstart_core::pio::IndexedPioRegister::ports(self.0.idx_port(), self.0.data_port(), reg)
    }

    pub(crate) fn write_reg(&self, reg: u8, val: u8) {
        use tock_registers::interfaces::Writeable;
        self.register::<()>(reg).set(val);
    }

    pub(crate) fn read_reg(&self, reg: u8) -> u8 {
        use tock_registers::interfaces::Readable;
        self.register::<()>(reg).get()
    }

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

    pub(crate) fn read_chip_id(&self) -> u16 {
        let hi = self.read_reg(SIO_REG_DEVID_HI) as u16;
        let lo = self.read_reg(SIO_REG_DEVID_LO) as u16;
        (hi << 8) | lo
    }

    /// Verify the chip ID matches [`SuperIoChip::matches_chip_id`] when
    /// `C::CHIP_ID != 0`.
    pub(crate) fn require_chip(&self) -> Result<(), DeviceError> {
        if C::CHIP_ID != 0 && !C::matches_chip_id(self.read_chip_id()) {
            return Err(DeviceError::InitFailed);
        }
        Ok(())
    }
    pub(crate) fn program_com(&self, ldn: u8, cfg: &ComPortConfig) {
        let mut device = self.logical_device(ldn);
        // Disable before relocating I/O base and IRQ, then re-enable.
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(cfg.io_base));
        device.set_irq(IrqResource::Primary(cfg.irq));
        device.set_enabled(true);
    }

    fn program_ec(&self, ldn: u8, cfg: &EcConfig) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(IoResource::Primary(cfg.io_base));
        device.set_io_base(IoResource::Secondary(cfg.io_ext));
        device.set_enabled(true);
    }

    fn program_kbc(&self, ldn: u8, cfg: &KbcConfig) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(IoResource::Primary(cfg.io_base));
        device.set_io_base(IoResource::Secondary(cfg.io_ext));
        device.set_irq(IrqResource::Primary(cfg.irq));
        device.set_enabled(true);
        // coreboot pc_keyboard_init: the OS owns the 8042 across S3.
        if self.0.resume {
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        I8042::new(cfg.io_base, cfg.io_ext)
            .init(self.0.config.mouse.is_some(), cfg.enable_keyboard_irq);
        if !cfg.enable_keyboard_irq {
            quiesce_i8042_for_os_at(cfg.io_base, cfg.io_ext);
        }
    }

    fn program_mouse(&self, ldn: u8, cfg: &MouseConfig) {
        let mut device = self.logical_device(ldn);
        device.set_irq(if C::MOUSE_IRQ_SECONDARY {
            IrqResource::Secondary(cfg.irq)
        } else {
            IrqResource::Primary(cfg.irq)
        });
        device.set_enabled(true);
    }

    pub(crate) fn program_simple(&self, ldn: u8, io_base: u16, irq: u8) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(IoResource::Primary(io_base));
        device.set_irq(IrqResource::Primary(irq));
        device.set_enabled(true);
    }

    pub(crate) fn program_gpio(&self, ldn: u8, cfg: &GpioConfig) {
        let mut device = self.logical_device(ldn);
        device.set_io_base(C::gpio_io_resource(cfg.io_base));
        device.set_enabled(true);
    }

    /// Program each enabled function.
    ///
    /// If the board requests a function that the chip doesn't support (LDN is
    /// `None`), fail so the misconfiguration is caught at boot, not later.
    /// Return these errors without formatted logging: fixed-resource SMM
    /// callers must not pull the formatter's panic paths into their handler.
    fn program_functions(&self) -> Result<(), DeviceError> {
        let required = |ldn: Option<u8>| ldn.ok_or(DeviceError::MissingResource("unsupported LDN"));
        let config = &self.0.config;
        if let Some(cfg) = &config.com1 {
            self.program_com(required(C::COM1_LDN)?, cfg);
        }
        if let Some(cfg) = &config.com2 {
            self.program_com(required(C::COM2_LDN)?, cfg);
        }
        if let Some(cfg) = &config.keyboard {
            self.program_kbc(required(C::KBC_LDN)?, cfg);
        }
        if let Some(cfg) = &config.mouse {
            self.program_mouse(required(C::MOUSE_LDN)?, cfg);
        }
        if let Some(cfg) = &config.env_controller {
            self.program_ec(required(C::EC_LDN)?, cfg);
        }
        if let Some(cfg) = &config.parallel {
            self.program_simple(required(C::PARALLEL_LDN)?, cfg.io_base, cfg.irq);
        }
        if let Some(cfg) = &config.cir {
            self.program_simple(required(C::CIR_LDN)?, cfg.io_base, cfg.irq);
        }
        if let Some(cfg) = &config.gpio {
            self.program_gpio(required(C::GPIO_LDN)?, cfg);
        }
        Ok(())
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
        let session = self.config_mode();
        session.require_chip()?;
        for ldn in unconfigured_ldns(&requests) {
            let mut device = session.logical_device(ldn);
            if session.read_reg(0x07) != ldn {
                return Err(DeviceError::InitFailed);
            }
            device.set_enabled(false);
            if device.is_enabled() {
                return Err(DeviceError::InitFailed);
            }
        }
        Ok(())
    }

    /// Read back only requested UART activation, base and interrupt resources.
    /// This does not establish baud, physical signaling or other LDN state.
    pub fn verify_com_ports(&mut self) -> Result<(), DeviceError> {
        let session = self.config_mode();
        for (ldn, config) in [
            (C::COM1_LDN, self.config.com1),
            (C::COM2_LDN, self.config.com2),
        ] {
            let Some(config) = config else { continue };
            let ldn = ldn.ok_or(DeviceError::MissingResource("unsupported LDN"))?;
            let mut device = session.logical_device(ldn);
            if session.read_reg(0x07) != ldn
                || !device.is_enabled()
                || !device.matches_io_base(IoResource::Primary(config.io_base))
                || !device.matches_irq(IrqResource::Primary(config.irq))
            {
                return Err(DeviceError::InitFailed);
            }
        }
        Ok(())
    }

    /// On S3 resume, [`Self::init`] restores logical-device resources but
    /// sends no controller or keyboard commands.
    #[must_use]
    pub const fn resuming(mut self, resume: bool) -> Self {
        self.resume = resume;
        self
    }

    pub fn new_at_base(config: SuperIoConfig, base_port: u16) -> Result<Self, DeviceError> {
        C::validate_config(&config)?;
        if base_port == 0 || base_port == u16::MAX {
            return Err(DeviceError::MissingResource("lpc_base"));
        }
        let console = resolve_console_uart(&config)?;
        Ok(Self {
            base_port,
            config,
            console,
            resume: false,
            _phantom: PhantomData,
        })
    }
}

impl<C: SuperIoChip> SuperIo<C> {
    pub fn init(&mut self) -> Result<(), DeviceError> {
        C::validate_config(&self.config)?;
        let session = self.config_mode();

        // Chip ID sanity check.  A CHIP_ID of 0 means the board uses a fixed
        // PnP resource where the chip ID registers are not reliable/available.
        if C::CHIP_ID != 0 {
            let id = session.read_chip_id();
            if !C::matches_chip_id(id) {
                // Don't hold the chip in configuration mode while logging.
                drop(session);
                fstart_log::error!("superio: chip ID mismatch: read {:#06x}", id);
                return Err(DeviceError::InitFailed);
            }
        }

        C::chip_init(self.base_port);
        session.program_functions()?;
        drop(session);

        if let Some(uart) = self.console.as_mut() {
            uart.init_pc_superio()?;
        }

        Ok(())
    }
}

/// Standard ISA UART input clock (1.8432 MHz).
const ISA_UART_CLOCK: u32 = 1_843_200;

fn resolve_console_uart(config: &SuperIoConfig) -> Result<Option<Ns16550>, DeviceError> {
    let com = match config.console_port.as_deref() {
        Some("com1") => config.com1,
        Some("com2") => config.com2,
        _ => None,
    };
    let Some(com) = com else {
        return Ok(None);
    };
    let baud_rate = if com.baud_rate == 0 {
        115_200
    } else {
        com.baud_rate
    };
    Ns16550::new(Ns16550Config {
        regs: AccessMode::Pio {
            base: u64::from(com.io_base),
        },
        clock_freq: ISA_UART_CLOCK,
        baud_rate,
    })
    .map(Some)
}

impl<C: SuperIoChip> fstart_core::services::Console for SuperIo<C> {
    fn uart_port(&self) -> Option<fstart_core::services::UartPort> {
        self.console.as_ref()?.uart_port()
    }

    fn write_byte(&self, byte: u8) -> Result<(), fstart_core::services::ServiceError> {
        self.console
            .as_ref()
            .ok_or(fstart_core::services::ServiceError::NotSupported)?
            .write_byte(byte)
    }

    fn read_byte(&self) -> Result<Option<u8>, fstart_core::services::ServiceError> {
        self.console
            .as_ref()
            .ok_or(fstart_core::services::ServiceError::NotSupported)?
            .read_byte()
    }

    fn flush(&self) -> Result<(), fstart_core::services::ServiceError> {
        self.console
            .as_ref()
            .ok_or(fstart_core::services::ServiceError::NotSupported)?
            .flush()
    }
}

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

    fn ec_device(cfg: &EcConfig) -> Vec<u8> {
        let base1 = u64::from(cfg.io_base);
        let base2 = u64::from(cfg.io_ext);
        // No second decode, rather than the DMA controller's ports.
        if cfg.io_ext == 0 {
            return emit(&fstart_acpi_macros::acpi_dsl! {
                Device("EC00") {
                    Name("_HID", EisaId("PNP0C02"));
                    Name("_UID", 0u32);
                    Name("_CRS", ResourceTemplate {
                        IO(#{word base1}, #{word base1}, 0x01u8, 0x08u8);
                    });
                }
            });
        }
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
