//! National Semiconductor PC87392 SuperIO driver descriptor.
//!
//! The ThinkPad X61 dock exposes a PC87392 at LPC PnP config port `0x2e`.
//! This descriptor maps the logical devices used by coreboot's X61 dock
//! configuration, including the dock WDT LDN so board code can explicitly keep
//! it disabled.

use crate::{SuperIo, SuperIoChip};

pub use crate::{
    CirConfig, ComPortConfig, EcConfig, GpioConfig, KbcConfig, MouseConfig, ParallelConfig,
    SuperIoConfig,
};

/// Zero-sized chip descriptor for the NSC PC87392.
pub struct Pc87392Chip;

impl SuperIoChip for Pc87392Chip {
    const ENTER_SEQ: &'static [u8] = &[];
    const EXIT_REG: u8 = 0;
    const EXIT_VAL: u8 = 0;
    const EXIT_NOOP: bool = true;
    // The dock-side chip is behind a board-controlled LPC switch and coreboot
    // configures it as a fixed PnP resource.  Skip the generic ID check.
    const CHIP_ID: u16 = 0;
    const COM1_LDN: Option<u8> = Some(0x03);
    const COM2_LDN: Option<u8> = Some(0x02);
    const KBC_LDN: Option<u8> = None;
    const MOUSE_LDN: Option<u8> = None;
    const EC_LDN: Option<u8> = None;
    const GPIO_LDN: Option<u8> = Some(0x07);
    const CIR_LDN: Option<u8> = None;
    const PARALLEL_LDN: Option<u8> = Some(0x01);
}

/// Dock-side PC87392 SuperIO driver.
pub type Pc87392 = SuperIo<Pc87392Chip>;

/// Board-facing PC87392 config.
#[derive(Debug, Clone, Default)]
pub struct Pc87392Config(pub SuperIoConfig);

impl core::ops::Deref for Pc87392Config {
    type Target = SuperIoConfig;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl core::ops::DerefMut for Pc87392Config {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl From<SuperIoConfig> for Pc87392Config {
    fn from(config: SuperIoConfig) -> Self {
        Self(config)
    }
}

/// PC87392 floppy-controller logical-device number from coreboot's X61 dock config.
pub const PC87392_FDC_LDN: u8 = 0x00;

/// PC87392 watchdog logical-device number from coreboot's `pc87392.h`.
pub const PC87392_WDT_LDN: u8 = 0x0a;

use fstart_core::pio::PioRegister;
use fstart_core::services::device::DeviceError;
use tock_registers::RegisterLongName;
use tock_registers::interfaces::Writeable;

/// Complete GPIO mode images used by the reference LPC dock configuration.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum GpioMode {
    InputPullUp = 0x04,
    InputDebouncedPullUp = 0x44,
    OutputPullUp = 0x05,
    OutputPushPull = 0x03,
}

#[derive(Clone, Copy, Debug)]
pub struct GpioPinConfig {
    /// Physical pin number, e.g. 10 rather than the selector 10h.
    pub pin: u8,
    pub mode: GpioMode,
    pub smi: bool,
}

/// Board-selected complete images for the chip's global pin-function registers.
/// These are not inferred from the presence of a dock or GPIO controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinMux {
    pub register24: u8,
    pub register25: u8,
    pub register26: u8,
    pub register28: u8,
}

tock_registers::register_bitfields![u8,
    /// Global register 24h (8-bit): complete pin-function selection image.
    PIN_FUNCTION24 [IMAGE OFFSET(0) NUMBITS(8) []],
    /// Global register 25h (8-bit): complete pin-function selection image.
    PIN_FUNCTION25 [IMAGE OFFSET(0) NUMBITS(8) []],
    /// Global register 26h (8-bit): complete pin-function selection image.
    PIN_FUNCTION26 [IMAGE OFFSET(0) NUMBITS(8) []],
    /// Global register 28h (8-bit): complete interrupt-routing image.
    INTERRUPT_ROUTING [IMAGE OFFSET(0) NUMBITS(8) []],
    /// Global register 29h (8-bit): dock clock request and ready status.
    CLOCK_CONTROL [READY OFFSET(3) NUMBITS(1) []],
    /// GPIO LDN register F1h (8-bit): complete reference mode image.
    GPIO_MODE [IMAGE OFFSET(0) NUMBITS(8) []],
    /// GPIO LDN register F2h (8-bit): SMI routing image.
    GPIO_INTERRUPT [SMI OFFSET(1) NUMBITS(1) []]
];

fn validate_gpio_pins(pins: &[GpioPinConfig]) -> Result<(), DeviceError> {
    if pins.iter().enumerate().any(|(i, p)| {
        !matches!(p.pin, 0..=7 | 10..=17 | 20..=27 | 30..=37)
            || pins.iter().take(i).any(|other| other.pin == p.pin)
    }) {
        return Err(DeviceError::ConfigError);
    }
    Ok(())
}

impl SuperIo<Pc87392Chip> {
    /// Request the reference 14.318 MHz clock and wait for ready.
    pub fn start_14mhz_clock(
        &self,
        timeout_ms: u32,
        delay_us: impl FnMut(u32),
    ) -> Result<(), DeviceError> {
        let session = self.config_mode();
        crate::nsc::start_external_14mhz_clock(
            &session.register::<CLOCK_CONTROL::Register>(0x29),
            0x06,
            CLOCK_CONTROL::READY,
            timeout_ms,
            delay_us,
        )
    }

    /// Apply complete pin-function images supplied by board policy. This
    /// replaces the registers; the driver does not choose wiring or IRQ routes.
    pub fn configure_pin_mux(&self, mux: &PinMux) {
        let session = self.config_mode();
        session
            .register::<PIN_FUNCTION24::Register>(0x24)
            .write(PIN_FUNCTION24::IMAGE.val(mux.register24));
        session
            .register::<PIN_FUNCTION25::Register>(0x25)
            .write(PIN_FUNCTION25::IMAGE.val(mux.register25));
        session
            .register::<PIN_FUNCTION26::Register>(0x26)
            .write(PIN_FUNCTION26::IMAGE.val(mux.register26));
        session
            .register::<INTERRUPT_ROUTING::Register>(0x28)
            .write(INTERRUPT_ROUTING::IMAGE.val(mux.register28));
    }

    /// Program board-selected pin modes before activating the GPIO window,
    /// and return its runtime registers. The caller owns LPC decode, pin
    /// wiring and reset/power sequencing.
    pub fn enable_gpio(&self, base: u16, pins: &[GpioPinConfig]) -> Result<Gpio, DeviceError> {
        validate_gpio_pins(pins)?;
        let runtime = self.gpio(base)?;
        let session = self.config_mode();
        let mut gpio = session.logical_device(7);
        gpio.set_io_base(crate::IoResource::Primary(base));
        for pin in pins {
            session
                .register::<()>(0xf0)
                .set((pin.pin / 10) * 16 + pin.pin % 10);
            session
                .register::<GPIO_MODE::Register>(0xf1)
                .write(GPIO_MODE::IMAGE.val(pin.mode as u8));
            session
                .register::<GPIO_INTERRUPT::Register>(0xf2)
                .write(GPIO_INTERRUPT::SMI.val(u8::from(pin.smi)));
        }
        gpio.set_enabled(true);
        Ok(runtime)
    }

    /// Bind the GPIO runtime registers without I/O. The caller must ensure
    /// the GPIO LDN is active at `base` before accessing the registers.
    pub fn gpio(&self, base: u16) -> Result<Gpio, DeviceError> {
        if base < 0x100
            || base & 15 != 0
            || (base <= self.idx_port().saturating_add(1) && self.idx_port() <= base + 15)
        {
            return Err(DeviceError::ConfigError);
        }
        Ok(Gpio { base })
    }

    pub fn disable_watchdog(&self) {
        let session = self.config_mode();
        session.logical_device(PC87392_WDT_LDN).set_enabled(false);
    }
}

/// GPIO runtime registers used by coreboot's X61 dock code. The caller
/// selects the bitfields for its board wiring and serializes register access.
#[derive(Debug, Clone, Copy)]
pub struct Gpio {
    base: u16,
}

impl Gpio {
    /// Port 0 data input, +0x01 (8-bit).
    pub const fn port0_data_in<R: RegisterLongName>(&self) -> PioRegister<u8, R> {
        PioRegister::new(self.base + 0x01)
    }

    /// Port 0 event enable, +0x02 (8-bit).
    pub const fn port0_event_enable<R: RegisterLongName>(&self) -> PioRegister<u8, R> {
        PioRegister::new(self.base + 0x02)
    }

    /// Port 0 event status, +0x03 (8-bit).
    pub const fn port0_event_status<R: RegisterLongName>(&self) -> PioRegister<u8, R> {
        PioRegister::new(self.base + 0x03)
    }

    /// Port 1 data output, +0x04 (8-bit).
    pub const fn port1_data_out<R: RegisterLongName>(&self) -> PioRegister<u8, R> {
        PioRegister::new(self.base + 0x04)
    }

    /// Port 2 data output, +0x08 (8-bit).
    pub const fn port2_data_out<R: RegisterLongName>(&self) -> PioRegister<u8, R> {
        PioRegister::new(self.base + 0x08)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_gpio_policies_fail_before_io() {
        let pin = GpioPinConfig {
            pin: 10,
            mode: GpioMode::InputPullUp,
            smi: false,
        };
        assert!(validate_gpio_pins(&[pin]).is_ok());
        let dock = Pc87392::new_at_base(SuperIoConfig::default(), 0x2e).unwrap();
        assert!(dock.enable_gpio(0x1621, &[pin]).is_err());
        assert!(dock.enable_gpio(0x1620, &[pin, pin]).is_err());
        assert!(
            dock.enable_gpio(0x1620, &[GpioPinConfig { pin: 8, ..pin }])
                .is_err()
        );
    }

    #[test]
    fn runtime_registers_follow_the_port_layout() {
        let dock = Pc87392::new_at_base(SuperIoConfig::default(), 0x2e).unwrap();
        let gpio = dock.gpio(0x1620).unwrap();
        assert_eq!(gpio.port0_data_in::<()>().port(), 0x1621);
        assert_eq!(gpio.port0_event_enable::<()>().port(), 0x1622);
        assert_eq!(gpio.port0_event_status::<()>().port(), 0x1623);
        assert_eq!(gpio.port1_data_out::<()>().port(), 0x1624);
        assert_eq!(gpio.port2_data_out::<()>().port(), 0x1628);
        assert!(dock.gpio(0x1621).is_err());
        assert!(dock.gpio(0x20).is_err());
        assert!(dock.gpio(u16::MAX).is_err());
        let overlapping = Pc87392::new_at_base(SuperIoConfig::default(), 0x162e).unwrap();
        assert!(overlapping.gpio(0x1620).is_err());
    }
}
