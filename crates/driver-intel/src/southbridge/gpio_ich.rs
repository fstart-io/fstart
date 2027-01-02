//! Intel ICH/PCH southbridge GPIO controller.

use fstart_core::ConstVec;

/// Destination for an ICH GPIO event; its enable gate is separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpiRoute {
    Disabled,
    Smi,
    Sci,
}

impl GpiRoute {
    /// Two-bit GPIO_ROUT encoding.
    pub const fn encode(self) -> u32 {
        match self {
            Self::Disabled => 0,
            Self::Smi => 1,
            Self::Sci => 2,
        }
    }
}

pub(crate) fn encode_gpi_routes(routes: &[GpiRoute; 16]) -> u32 {
    routes
        .iter()
        .enumerate()
        .fold(0, |value, (pin, route)| value | route.encode() << (2 * pin))
}

const GPIO_USE_SEL: u16 = 0x00;
const GP_IO_SEL: u16 = 0x04;
const GP_LVL: u16 = 0x0C;
const GPO_BLINK: u16 = 0x18;
const GPI_INV: u16 = 0x2C;
const GP_RST_SEL1: u16 = 0x60;

const GPIO_USE_SEL2: u16 = 0x30;
const GP_IO_SEL2: u16 = 0x34;
const GP_LVL2: u16 = 0x38;
const GP_RST_SEL2: u16 = 0x64;

const GPIO_USE_SEL3: u16 = 0x40;
const GP_IO_SEL3: u16 = 0x44;
const GP_LVL3: u16 = 0x48;
const GP_RST_SEL3: u16 = 0x68;

/// Maximum GPIO pin number (zero-based, inclusive).
const MAX_GPIO: u8 = 75;

/// USE_SEL of set 0, 1 or 2. Computed rather than looked up: the runtime
/// pin accessors also run from the raw-copied SMM image, which must not
/// carry a load-address-dependent table reference.
const fn use_sel_reg(set: u8) -> u16 {
    if set == 0 {
        GPIO_USE_SEL
    } else {
        GPIO_USE_SEL2 + (set as u16 - 1) * (GPIO_USE_SEL3 - GPIO_USE_SEL2)
    }
}

/// IO_SEL of set 0, 1 or 2 (always USE_SEL + 4).
const fn io_sel_reg(set: u8) -> u16 {
    use_sel_reg(set) + (GP_IO_SEL - GPIO_USE_SEL)
}

/// LVL of set 0, 1 or 2.
const fn lvl_reg(set: u8) -> u16 {
    if set == 0 {
        GP_LVL
    } else {
        use_sel_reg(set) + (GP_LVL2 - GPIO_USE_SEL2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpioMode {
    /// Pin controlled by its native hardware function (USE_SEL = 0).
    Native,
    /// Pin is a general-purpose I/O (USE_SEL = 1).
    #[default]
    Gpio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpioDir {
    /// Pin drives an output (IO_SEL = 0).
    #[default]
    Output,
    /// Pin reads an input (IO_SEL = 1).
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpioLevel {
    /// Output driven low / reads as low (LVL = 0).
    #[default]
    Low,
    /// Output driven high / reads as high (LVL = 1).
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpioReset {
    /// Reset on PWROK de-assertion (RST_SEL = 0).
    #[default]
    Pwrok,
    /// Reset on RSMRST# de-assertion — survives S3/S4 (RST_SEL = 1).
    Rsmrst,
}

#[derive(Debug, Clone, Copy)]
pub struct GpioPin {
    pub pin: u8,
    pub mode: GpioMode,
    pub dir: GpioDir,
    pub level: GpioLevel,
    /// Blink enable (set 1 only, pins 0–31). Default: `false`.
    pub blink: bool,
    /// Input inversion (set 1 only, pins 0–31). Default: `false`.
    pub invert: bool,
    pub reset: GpioReset,
}

#[derive(Debug, Clone, Copy)]
pub struct GpioConfig {
    pub pins: ConstVec<GpioPin, 76>,
}

impl GpioConfig {
    #[must_use]
    pub const fn with_pins<const N: usize>(pins: [GpioPin; N]) -> Self {
        let mut config = Self::new();
        let mut i = 0;
        while i < N {
            config.pins = config.pins.push(pins[i]);
            i += 1;
        }
        config
    }

    #[must_use]
    pub const fn new() -> Self {
        Self {
            pins: ConstVec::new(input(0)),
        }
    }

    #[must_use]
    pub const fn pin(mut self, pin: GpioPin) -> Self {
        self.pins = self.pins.push(pin);
        self
    }
}

impl Default for GpioConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[must_use]
pub const fn output(pin: u8, level: GpioLevel) -> GpioPin {
    GpioPin {
        pin,
        mode: GpioMode::Gpio,
        dir: GpioDir::Output,
        level,
        blink: false,
        invert: false,
        reset: GpioReset::Pwrok,
    }
}

#[must_use]
pub const fn input(pin: u8) -> GpioPin {
    GpioPin {
        pin,
        mode: GpioMode::Gpio,
        dir: GpioDir::Input,
        level: GpioLevel::Low,
        blink: false,
        invert: false,
        reset: GpioReset::Pwrok,
    }
}

impl GpioPin {
    /// Enable input inversion (set 1 only, pins 0-31).
    #[must_use]
    pub const fn inverted(mut self) -> Self {
        self.invert = true;
        self
    }

    /// Enable blink (set 1 only, pins 0-31).
    #[must_use]
    pub const fn blink(mut self) -> Self {
        self.blink = true;
        self
    }

    /// Reset on RSMRST# instead of PWROK (survives S3/S4).
    #[must_use]
    pub const fn rsmrst(mut self) -> Self {
        self.reset = GpioReset::Rsmrst;
        self
    }
}

struct GpioRegisters {
    use_sel: [u32; 3],
    io_sel: [u32; 3],
    lvl: [u32; 3],
    blink: u32,
    invert: u32,
    rst_sel: [u32; 3],
}

impl GpioRegisters {
    fn from_config(cfg: &GpioConfig) -> Self {
        let mut regs = Self {
            use_sel: [0; 3],
            io_sel: [0; 3],
            lvl: [0; 3],
            blink: 0,
            invert: 0,
            rst_sel: [0; 3],
        };

        for p in cfg.pins.as_slice() {
            if p.pin > MAX_GPIO {
                continue;
            }
            let set = (p.pin / 32) as usize;
            let bit = 1u32 << (p.pin % 32);

            if p.mode == GpioMode::Gpio {
                regs.use_sel[set] |= bit;
            }
            if p.dir == GpioDir::Input {
                regs.io_sel[set] |= bit;
            }
            if p.level == GpioLevel::High {
                regs.lvl[set] |= bit;
            }
            if p.reset == GpioReset::Rsmrst {
                regs.rst_sel[set] |= bit;
            }
            // Blink and invert are set 1 only.
            if set == 0 {
                if p.blink {
                    regs.blink |= bit;
                }
                if p.invert {
                    regs.invert |= bit;
                }
            }
        }

        regs
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IchGpio {
    base: u16,
    size: u16,
}

impl IchGpio {
    /// The GPIO controller of an ICH7, ICH8 or ICH9 at the given GPIOBASE:
    /// 64 bytes, pins 0 to 63.
    ///
    /// The caller must ensure GPIOBASE has been programmed in the LPC
    /// PCI config space (register 0x48) and GPIO_CNTL is enabled.
    pub const fn ich(gpiobase: u16) -> Self {
        Self {
            base: gpiobase,
            size: 0x40,
        }
    }

    /// The GPIO controller of a 5 to 8 Series PCH at the given GPIOBASE, as
    /// for [`Self::ich`]: 128 bytes, pins 0 to 75 and their reset selects.
    pub const fn pch(gpiobase: u16) -> Self {
        Self {
            base: gpiobase,
            size: 0x80,
        }
    }

    pub const fn io(self) -> super::IoBlock {
        super::IoBlock {
            base: self.base,
            size: self.size,
        }
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    const fn last_pin(self) -> u8 {
        if self.is_pch() { MAX_GPIO } else { 63 }
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    const fn is_pch(self) -> bool {
        self.size > GPIO_USE_SEL3
    }

    /// One pin of this controller, as an embedded-hal input and output.
    /// Board code hands these to the drivers of what is wired to them.
    #[must_use]
    pub const fn pin(self, pin: u8) -> IchPin {
        IchPin { gpio: self, pin }
    }

    /// from coreboot `setup_pch_gpios()`:
    ///
    /// 1. Write level first (to set output values before pins switch)
    /// 2. Write USE_SEL (switch pins to GPIO mode)
    /// 3. Write IO_SEL (set direction)
    /// 4. Write level again (in case pins were gated)
    /// 5. Write RST_SEL, GPI_INV, GPO_BLINK
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn setup(&self, cfg: &GpioConfig) {
        let regs = GpioRegisters::from_config(cfg);

        // SAFETY: GPIOBASE was programmed by the southbridge driver
        // and decodes `self.size` ports.
        unsafe {
            fstart_core::pio::outl(self.base + GP_LVL, regs.lvl[0]);
            fstart_core::pio::outl(self.base + GPIO_USE_SEL, regs.use_sel[0]);
            fstart_core::pio::outl(self.base + GP_IO_SEL, regs.io_sel[0]);
            fstart_core::pio::outl(self.base + GP_LVL, regs.lvl[0]);
            if self.is_pch() {
                fstart_core::pio::outl(self.base + GP_RST_SEL1, regs.rst_sel[0]);
            }
            fstart_core::pio::outl(self.base + GPI_INV, regs.invert);
            fstart_core::pio::outl(self.base + GPO_BLINK, regs.blink);

            fstart_core::pio::outl(self.base + GP_LVL2, regs.lvl[1]);
            fstart_core::pio::outl(self.base + GPIO_USE_SEL2, regs.use_sel[1]);
            fstart_core::pio::outl(self.base + GP_IO_SEL2, regs.io_sel[1]);
            fstart_core::pio::outl(self.base + GP_LVL2, regs.lvl[1]);

            if self.is_pch() {
                fstart_core::pio::outl(self.base + GP_RST_SEL2, regs.rst_sel[1]);
                fstart_core::pio::outl(self.base + GP_LVL3, regs.lvl[2]);
                fstart_core::pio::outl(self.base + GPIO_USE_SEL3, regs.use_sel[2]);
                fstart_core::pio::outl(self.base + GP_IO_SEL3, regs.io_sel[2]);
                fstart_core::pio::outl(self.base + GP_LVL3, regs.lvl[2]);
                fstart_core::pio::outl(self.base + GP_RST_SEL3, regs.rst_sel[2]);
            }
        }

        fstart_log::info!("ich-gpio: {} pins configured", cfg.pins.len());
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn setup(&self, cfg: &GpioConfig) {
        fstart_log::info!("ich-gpio: setup ({} pins, stub)", cfg.pins.len());
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn get(&self, pin: u8) -> bool {
        if pin > self.last_pin() {
            return false;
        }
        let (set, bit) = (pin / 32, pin % 32);
        let reg = lvl_reg(set);
        let val = unsafe { fstart_core::pio::inl(self.base + reg) };
        val & (1 << bit) != 0
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn get(&self, _pin: u8) -> bool {
        false
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn set(&self, pin: u8, high: bool) {
        if pin > self.last_pin() {
            return;
        }
        let (set, bit) = (pin / 32, pin % 32);
        let reg = lvl_reg(set);
        unsafe {
            let mut val = fstart_core::pio::inl(self.base + reg);
            if high {
                val |= 1 << bit;
            } else {
                val &= !(1 << bit);
            }
            fstart_core::pio::outl(self.base + reg, val);
        }
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn set(&self, _pin: u8, _high: bool) {}

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn is_native(&self, pin: u8) -> bool {
        if pin > self.last_pin() {
            return false;
        }
        let (set, bit) = (pin / 32, pin % 32);
        let reg = use_sel_reg(set);
        let val = unsafe { fstart_core::pio::inl(self.base + reg) };
        val & (1 << bit) == 0
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn is_native(&self, _pin: u8) -> bool {
        false
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    fn set_gpio_mode(&self, pin: u8) {
        if pin > self.last_pin() {
            return;
        }
        let (set, bit) = (pin / 32, pin % 32);
        let reg = use_sel_reg(set);
        unsafe {
            let val = fstart_core::pio::inl(self.base + reg);
            if val & (1 << bit) == 0 {
                fstart_core::pio::outl(self.base + reg, val | (1 << bit));
            }
        }
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    fn set_gpio_mode(&self, _pin: u8) {}

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn input(&self, pin: u8) {
        if pin > self.last_pin() {
            return;
        }
        self.set_gpio_mode(pin);
        let (set, bit) = (pin / 32, pin % 32);
        let reg = io_sel_reg(set);
        unsafe {
            let val = fstart_core::pio::inl(self.base + reg);
            if val & (1 << bit) == 0 {
                fstart_core::pio::outl(self.base + reg, val | (1 << bit));
            }
        }
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn input(&self, _pin: u8) {}

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn output(&self, pin: u8, high: bool) {
        if pin > self.last_pin() {
            return;
        }
        self.set_gpio_mode(pin);
        self.set(pin, high);
        let (set, bit) = (pin / 32, pin % 32);
        let reg = io_sel_reg(set);
        unsafe {
            let val = fstart_core::pio::inl(self.base + reg);
            if val & (1 << bit) != 0 {
                fstart_core::pio::outl(self.base + reg, val & !(1 << bit));
            }
        }
        // Set level again in case output register was gated.
        self.set(pin, high);
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn output(&self, _pin: u8, _high: bool) {}

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    pub fn invert(&self, pin: u8, enable: bool) {
        if pin >= 32 {
            return; // GPI_INV only exists for set 1.
        }
        unsafe {
            let mut val = fstart_core::pio::inl(self.base + GPI_INV);
            if enable {
                val |= 1 << pin;
            } else {
                val &= !(1 << pin);
            }
            fstart_core::pio::outl(self.base + GPI_INV, val);
        }
    }

    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    pub fn invert(&self, _pin: u8, _enable: bool) {}
}

/// One ICH GPIO. Configuration (mode, direction, reset) comes from the
/// chipset's [`GpioConfig`]; this only reads and drives the level.
#[derive(Debug, Clone, Copy)]
pub struct IchPin {
    gpio: IchGpio,
    pin: u8,
}

impl IchPin {
    #[must_use]
    pub const fn number(&self) -> u8 {
        self.pin
    }
}

impl embedded_hal::digital::ErrorType for IchPin {
    type Error = core::convert::Infallible;
}

impl embedded_hal::digital::InputPin for IchPin {
    fn is_high(&mut self) -> Result<bool, Self::Error> {
        Ok(self.gpio.get(self.pin))
    }

    fn is_low(&mut self) -> Result<bool, Self::Error> {
        Ok(!self.gpio.get(self.pin))
    }
}

impl embedded_hal::digital::OutputPin for IchPin {
    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.gpio.set(self.pin, true);
        Ok(())
    }

    fn set_low(&mut self) -> Result<(), Self::Error> {
        self.gpio.set(self.pin, false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_produces_zero_registers() {
        let cfg = GpioConfig::default();
        let regs = GpioRegisters::from_config(&cfg);
        for i in 0..3 {
            assert_eq!(regs.use_sel[i], 0);
            assert_eq!(regs.io_sel[i], 0);
            assert_eq!(regs.lvl[i], 0);
            assert_eq!(regs.rst_sel[i], 0);
        }
        assert_eq!(regs.blink, 0);
        assert_eq!(regs.invert, 0);
    }

    #[test]
    fn single_gpio_output_low() {
        let cfg = GpioConfig::default().pin(GpioPin {
            pin: 6,
            mode: GpioMode::Gpio,
            dir: GpioDir::Output,
            level: GpioLevel::Low,
            blink: false,
            invert: false,
            reset: GpioReset::Pwrok,
        });
        let regs = GpioRegisters::from_config(&cfg);
        assert_eq!(regs.use_sel[0], 1 << 6); // GPIO mode
        assert_eq!(regs.io_sel[0], 0); // output
        assert_eq!(regs.lvl[0], 0); // low
    }

    #[test]
    fn gpio_input_pin_33() {
        let cfg = GpioConfig::default().pin(GpioPin {
            pin: 33,
            mode: GpioMode::Gpio,
            dir: GpioDir::Input,
            level: GpioLevel::Low,
            blink: false,
            invert: false,
            reset: GpioReset::Pwrok,
        });
        let regs = GpioRegisters::from_config(&cfg);
        assert_eq!(regs.use_sel[1], 1 << 1);
        assert_eq!(regs.io_sel[1], 1 << 1);
    }

    #[test]
    fn blink_and_invert_only_set1() {
        let cfg = GpioConfig::default()
            .pin(GpioPin {
                pin: 3,
                mode: GpioMode::Gpio,
                dir: GpioDir::Output,
                level: GpioLevel::Low,
                blink: true,
                invert: false,
                reset: GpioReset::Pwrok,
            })
            // Pin 40 with blink — should be ignored (set 2).
            .pin(GpioPin {
                pin: 40,
                mode: GpioMode::Gpio,
                dir: GpioDir::Output,
                level: GpioLevel::Low,
                blink: true,
                invert: true,
                reset: GpioReset::Pwrok,
            });

        let regs = GpioRegisters::from_config(&cfg);
        assert_eq!(regs.blink, 1 << 3); // only set 1 pin
        assert_eq!(regs.invert, 0); // pin 40's invert ignored
    }

    #[test]
    fn rsmrst_reset_type() {
        let cfg = GpioConfig::default().pin(GpioPin {
            pin: 10,
            mode: GpioMode::Gpio,
            dir: GpioDir::Output,
            level: GpioLevel::High,
            blink: false,
            invert: false,
            reset: GpioReset::Rsmrst,
        });
        let regs = GpioRegisters::from_config(&cfg);
        assert_eq!(regs.use_sel[0], 1 << 10);
        assert_eq!(regs.lvl[0], 1 << 10); // high
        assert_eq!(regs.rst_sel[0], 1 << 10); // rsmrst
    }

    #[test]
    fn pin_out_of_range_ignored() {
        let cfg = GpioConfig::default().pin(GpioPin {
            pin: 80, // invalid
            mode: GpioMode::Gpio,
            dir: GpioDir::Output,
            level: GpioLevel::High,
            blink: false,
            invert: false,
            reset: GpioReset::Pwrok,
        });
        let regs = GpioRegisters::from_config(&cfg);
        assert_eq!(regs.use_sel, [0; 3]);
    }
}
