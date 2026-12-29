//! The Super I/O, and the console on it.

use fstart_core::services::ServiceError;
use fstart_driver_superio::w83667hg::{GpioGroup, W83667hg};
use fstart_driver_uart::ns16550::{AccessMode, Ns16550Config};

pub const fn console() -> Ns16550Config {
    Ns16550Config {
        regs: AccessMode::Pio {
            base: crate::COM1_BASE as u64,
        },
        clock_freq: 1_843_200,
        baud_rate: crate::COM1_BAUD,
    }
}

/// COM1, for the bootblock console.
pub fn setup_early_superio() -> Result<(), ServiceError> {
    W83667hg::new_at_base(crate::early_superio_config(), crate::SUPERIO_BASE)?.init()?;
    Ok(())
}

pub fn setup_superio() -> Result<(), ServiceError> {
    let mut sio = W83667hg::new_at_base(crate::superio_config(), crate::SUPERIO_BASE)?;
    sio.set_pin_functions(if crate::HAS_FLOPPY { 0x30 } else { 0x00 }, 0x22, 0x00);
    sio.select_mouse_pins();
    sio.init()?;
    if crate::HAS_FLOPPY {
        sio.enable_floppy(0x3f0, 6, 2);
    }
    let levels = if crate::HAS_FLOPPY { 0x82 } else { 0x02 };
    sio.set_gpio_group(GpioGroup::Gpio8, 0xfb, levels);
    for group in [
        GpioGroup::Gpio3,
        GpioGroup::Gpio4,
        GpioGroup::Gpio5,
        GpioGroup::Gpio8,
    ] {
        sio.enable_gpio_group(group);
    }
    sio.enable_dram_standby_gate();
    sio.enable_hwmon(crate::HWMON_BASE);
    Ok(())
}

/// The board's part of the DSDT.
pub struct Acpi;
