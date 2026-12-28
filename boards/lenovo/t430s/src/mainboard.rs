//! Lenovo ThinkPad T430s / T431s mainboard work the stage `main`s call:
//! AT24RF08C RFID lock, H8/PMH7 policy, the T431s RCE822 card reader, the TPM
//! and the identity EEPROM.

use fstart_core::services::SmBus;
use fstart_driver_intel::southbridge::gpio_ich::IchGpio;
#[cfg(not(feature = "t431s"))]
use fstart_driver_intel::southbridge::gpio_ich::IchPin;
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::H8;
use fstart_driver_lenovo::pmh7::{Pmh7, Pmh7Config};

use crate::config::{BOARD_NAME, T430S_H8};

/// The PCH GPIOs the board's own devices hang off.
pub struct Pins {
    /// Bluetooth daughter-card detect pin on T430s (`bdc_gpio_num` = 54).
    #[cfg(not(feature = "t431s"))]
    pub bdc_detect: IchPin,
}

impl Pins {
    #[cfg(not(feature = "t431s"))]
    pub const fn of(gpio: IchGpio) -> Self {
        Self {
            bdc_detect: gpio.pin(crate::config::BDC_DETECT_GPIO),
        }
    }

    #[cfg(feature = "t431s")]
    pub const fn of(_gpio: IchGpio) -> Self {
        Self {}
    }
}

/// coreboot `mainboard_early_init`: power off the T430s's discrete GPU, whose
/// root port the board disables, and lock the identity EEPROM's RFID interface
/// before raminit.
pub fn early_init(smbus: &mut impl SmBus) {
    #[cfg(not(feature = "t431s"))]
    {
        let pmh7 = Pmh7::new(T430S_H8.resources.pmh7().raw());
        if pmh7.dgpu_power_state() {
            pmh7.dgpu_power_enable(false);
        }
    }
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("{}: EEPROM RFID lock failed", BOARD_NAME);
    }
}

/// What the board read from its own hardware for the tables.
#[derive(Default)]
pub struct Identity {
    pub eeprom: Option<fstart_driver_lenovo::eeprom::Identity>,
    pub ec_oem_string: Option<fstart_driver_lenovo::h8::EcOemString>,
}

/// coreboot `bootblock_mainboard_early_init()`: the EC powers the USB
/// ports before the debug console needs one.
pub fn early_usb_power() {
    let _ = H8::early_usb_power(&T430S_H8);
}

/// The EC options this ThinkPad has, as coreboot `cmos.layout` lists them.
pub static EC: fstart_options::OptionSet<fstart_driver_lenovo::options::Options> = {
    use fstart_driver_lenovo::options::*;
    fstart_options::OptionSet {
        knobs: &[
            FIRST_BATTERY,
            BLUETOOTH,
            WWAN,
            TOUCHPAD,
            WLAN,
            TRACKPOINT,
            FN_CTRL_SWAP,
            STICKY_FN,
            USB_ALWAYS_ON,
            VOLUME,
            #[cfg(feature = "t431s")]
            F1_TO_F12_AS_PRIMARY,
        ],
        board: Options::DEFAULT,
    }
};

/// coreboot `h8_enable` with the devicetree and the user's `ec` options.
fn h8_init(bluetooth: bool, ec: &fstart_driver_lenovo::options::Options, resume: bool) -> bool {
    let h8 = H8::new(Ec::new(T430S_H8.resources.os));
    let mut acknowledged = h8.enable(&T430S_H8, bluetooth, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    #[cfg(feature = "t431s")]
    {
        acknowledged &= h8.f1_to_f12_as_primary(ec.f1_to_f12_as_primary);
    }
    acknowledged
}

/// The RCE822 behind root port 1 on T431s (`disable_mask` 0x87, `sdwppol` 0).
#[cfg(feature = "t431s")]
fn card_reader_init() {
    use fstart_pci::EcamDevice;
    for func in 0..8u8 {
        let Some(bus) = EcamDevice::new(0, 0x1c, func).secondary_bus() else {
            continue;
        };
        if let Ok(reader) = fstart_driver_ricoh::rce822::Rce822::probe(EcamDevice::new(bus, 0, 0)) {
            reader.disable_functions(0x87);
            reader.set_sd_write_protect_polarity(false);
            reader.set_subsystem(0x17aa, 0x2208);
            fstart_log::info!("lenovo-t431s: RCE822 on bus {}", bus);
            return;
        }
    }
}

/// PMH7, H8 with the user's `ec` options and (on T431s) the card reader once
/// the chipset devices are up; reads SMBIOS identity on cold boot.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    resume: bool,
) -> (Identity, Acpi) {
    let pmh7 = Pmh7::new(T430S_H8.resources.pmh7().raw());
    pmh7.enable(
        &Pmh7Config {
            backlight_enable: true,
            dock_event_enable: true,
        },
        ec,
    );
    #[cfg(not(feature = "t431s"))]
    let bluetooth = T430S_H8.bdc_installed(&mut pins.bdc_detect);
    #[cfg(feature = "t431s")]
    let bluetooth = {
        let _ = pins;
        true
    };
    if !h8_init(bluetooth, ec, resume) {
        fstart_log::error!("{}: H8 EC initialization incomplete", BOARD_NAME);
    }
    #[cfg(feature = "t431s")]
    card_reader_init();
    let mut identity = Identity::default();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "{}: EEPROM identity unavailable, code {}",
                    BOARD_NAME,
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(T430S_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("{}: H8 EC firmware id unavailable", BOARD_NAME);
        }
    }
    (identity, Acpi { tpm })
}

/// Route EC events to the installed SMM handler until OSPM enables ACPI.
/// Call only on cold boot: S3 must retain the OS's SCI ownership.
pub fn legacy_ec_events() {
    use fstart_driver_intel::southbridge::smi::{ICH8_GPE0, IchSmi};
    let smi = IchSmi::new(
        fstart_platform_intel::sandybridge::BD82X6X_PMBASE,
        ICH8_GPE0,
    );
    // SAFETY: the BSP owns PCI config after MP/SMM installation completes.
    unsafe { smi.route_gpi(crate::config::EC_SCI_GPI, false) };
}

/// The board's ACPI: H8 EC surface, sleep hooks, PS/2 controller and TPM 1.2.
pub struct Acpi {
    pub tpm: Option<fstart_driver_tpm::Family>,
}
