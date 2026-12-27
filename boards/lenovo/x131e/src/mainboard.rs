//! Lenovo ThinkPad X131e mainboard work the stage `main`s call: the
//! AT24RF08C RFID lock, H8 EC policy and the identity EEPROM. No PMH7.

use fstart_core::services::SmBus;
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::H8;

use crate::config::X131E_H8;

/// coreboot `mainboard_early_init`: lock the identity EEPROM's RFID
/// interface before raminit.
pub fn early_init(smbus: &mut impl SmBus) {
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("lenovo-x131e: EEPROM RFID lock failed");
    }
}

/// What the board read from its own hardware for the tables.
#[derive(Default)]
pub struct Identity {
    pub eeprom: Option<fstart_driver_lenovo::eeprom::Identity>,
    pub ec_oem_string: Option<fstart_driver_lenovo::h8::EcOemString>,
}

/// Power USB before the optional EHCI debug console probes its port.
pub fn early_usb_power() {
    let _ = H8::early_usb_power(&X131E_H8);
}

/// The EC options this ThinkPad has, as its coreboot `cmos.layout` lists
/// them. Their board values are coreboot's defaults.
pub static EC: fstart_options::OptionSet<fstart_driver_lenovo::options::Options> = {
    use fstart_driver_lenovo::options::*;
    fstart_options::OptionSet {
        knobs: &[
            BLUETOOTH,
            WWAN,
            TOUCHPAD,
            WLAN,
            TRACKPOINT,
            FN_CTRL_SWAP,
            STICKY_FN,
            USB_ALWAYS_ON,
            VOLUME,
        ],
        board: Options::DEFAULT,
    }
};

/// coreboot `h8_enable` with the X131e devicetree and the user's `ec`
/// options. Every operation runs even if an earlier EC transaction was not
/// acknowledged.
fn h8_init(ec: &fstart_driver_lenovo::options::Options, resume: bool) -> bool {
    let h8 = H8::new(Ec::new(X131E_H8.resources.os));
    let mut acknowledged = h8.enable(&X131E_H8, true, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    acknowledged
}

/// H8 with the user's `ec` options once the chipset devices are up; the
/// identity for SMBIOS on cold boots.
pub fn init_devices(
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    resume: bool,
) -> (Identity, Acpi) {
    if !h8_init(ec, resume) {
        fstart_log::error!("lenovo-x131e: H8 EC initialization incomplete");
    }
    let mut identity = Identity::default();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "lenovo-x131e: EEPROM identity unavailable, code {}",
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(X131E_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("lenovo-x131e: H8 EC firmware id unavailable");
        }
    }
    (identity, Acpi { tpm })
}

/// The board's ACPI: H8 EC surface, sleep hooks, the PS/2 controller and the
/// TPM.
pub struct Acpi {
    pub tpm: Option<fstart_driver_tpm::Family>,
}
