//! Lenovo ThinkPad X220 mainboard work the stage `main`s call: the
//! AT24RF08C RFID lock, H8/PMH7 policy, the RCE822 card reader, the TPM
//! and the identity EEPROM.

use embedded_hal::digital::InputPin;
use fstart_core::services::SmBus;
use fstart_driver_intel::southbridge::gpio_ich::{IchGpio, IchPin};
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::H8;
use fstart_driver_lenovo::pmh7::Pmh7;
use fstart_pci::EcamDevice;

use crate::config::{BOARD_NAME, SUBSYSTEM_DEVICE_ID, X220_H8};

/// The PCH GPIOs the board's own devices hang off.
pub struct Pins {
    /// WWAN card fitted (low when present).
    pub wwan_presence: IchPin,
}

impl Pins {
    pub const fn of(gpio: IchGpio) -> Self {
        Self {
            wwan_presence: gpio.pin(crate::config::WWAN_PRESENCE_GPIO),
        }
    }
}

/// coreboot `mainboard_early_init`: lock the identity EEPROM's RFID
/// interface before raminit.
pub fn early_init(smbus: &mut impl SmBus) {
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
    // No console yet to report a failure; the console init reports a dead
    // port instead.
    let _ = H8::early_usb_power(&X220_H8);
}

/// The EC options this ThinkPad has, as its coreboot `cmos.layout` lists
/// them. Their board values are coreboot's defaults.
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
            POWER_MANAGEMENT_BEEPS,
            USB_ALWAYS_ON,
            VOLUME,
        ],
        board: Options::DEFAULT,
    }
};

/// coreboot `h8_enable` with the X220 devicetree and the user's `ec`
/// options. Every operation runs even if an earlier EC transaction was not
/// acknowledged.
fn h8_init(wwan: bool, ec: &fstart_driver_lenovo::options::Options, resume: bool) -> bool {
    let h8 = H8::new(Ec::new(X220_H8.resources.os));
    // No BDC detection on this board: assume the card is fitted.
    let mut acknowledged = h8.enable(&X220_H8, true, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    acknowledged &= h8.wwan_enable(wwan && ec.wwan);
    acknowledged
}

/// The RCE822 behind a root port: function disable mask 0x87 and the SD
/// write-protect polarity from the devicetree, plus the subsystem ID.
fn card_reader_init() {
    for func in 0..8u8 {
        let Some(bus) = EcamDevice::new(0, 0x1c, func).secondary_bus() else {
            continue;
        };
        if let Ok(reader) = fstart_driver_ricoh::rce822::Rce822::probe(EcamDevice::new(bus, 0, 0)) {
            reader.disable_functions(0x87);
            reader.set_sd_write_protect_polarity(true);
            reader.set_subsystem(0x17aa, SUBSYSTEM_DEVICE_ID);
            fstart_log::info!("{}: RCE822 on bus {}", BOARD_NAME, bus);
            return;
        }
    }
}

/// PMH7, H8 with the user's `ec` options and the card reader once the
/// chipset devices are up; the identity for SMBIOS on cold boots. Restores
/// the optional TPM on S3 before returning the identity and the board ACPI
/// device.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    resume: bool,
) -> (Identity, Acpi) {
    let pmh7 = Pmh7::new(X220_H8.resources.pmh7_base.raw());
    pmh7.backlight_enable(true);
    pmh7.dock_event_enable(true);
    pmh7.touchpad_enable(ec.touchpad);
    pmh7.trackpoint_enable(ec.trackpoint);
    pmh7.log_identity();
    // H8_HAS_WWAN_GPIO_DETECTION: GPIO70 low means a card is fitted.
    let wwan = pins.wwan_presence.is_low().unwrap_or(false);
    if !h8_init(wwan, ec, resume) {
        fstart_log::error!("{}: H8 EC initialization incomplete", BOARD_NAME);
    }
    card_reader_init();
    let mut identity = Identity::default();
    if !resume {
        // The AT24RF08C shares the SPD bus; read-only identity access never
        // touches its data or protection registers.
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "{}: EEPROM identity unavailable, code {}",
                    BOARD_NAME,
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(X220_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("{}: H8 EC firmware id unavailable", BOARD_NAME);
        }
    }
    (identity, Acpi { wwan, tpm })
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

/// The board's ACPI: H8 EC surface with ThinkLight, sleep hooks, the PS/2
/// controller, the USB port descriptions and the TPM.
pub struct Acpi {
    pub wwan: bool,
    pub tpm: Option<fstart_driver_tpm::Family>,
}
