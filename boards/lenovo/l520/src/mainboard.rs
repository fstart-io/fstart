//! Lenovo ThinkPad L520 mainboard work the stage `main`s call: the
//! AT24RF08C RFID lock, H8/PMH7 policy and the identity EEPROM.

use fstart_core::services::SmBus;
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::H8;
use fstart_driver_lenovo::pmh7::{Pmh7, Pmh7Config};

use crate::config::L520_H8;

/// coreboot `mainboard_early_init`: lock the identity EEPROM's RFID
/// interface before raminit.
pub fn early_init(smbus: &mut impl SmBus) {
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("lenovo-l520: EEPROM RFID lock failed");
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
    // No console yet to report a failure; the console init reports a dead
    // port instead.
    let _ = H8::early_usb_power(&L520_H8);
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
            USB_ALWAYS_ON,
            VOLUME,
        ],
        board: Options::DEFAULT,
    }
};

/// coreboot `h8_enable` with the L520 devicetree and the user's `ec`
/// options. Every operation runs even if an earlier EC transaction was not
/// acknowledged.
fn h8_init(ec: &fstart_driver_lenovo::options::Options, resume: bool) -> bool {
    let h8 = H8::new(Ec::new(L520_H8.resources.os));
    // No BDC or WWAN GPIO detection on this board: assume both are fitted.
    let mut acknowledged = h8.enable(&L520_H8, true, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    acknowledged
}

/// PMH7 and H8 with the user's `ec` options once the chipset devices are up;
/// the identity for SMBIOS on cold boots.
pub fn init_devices(
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    resume: bool,
) -> (Identity, Acpi) {
    let pmh7 = Pmh7::new(L520_H8.resources.pmh7_base.raw());
    pmh7.enable(
        &Pmh7Config {
            backlight_enable: true,
            dock_event_enable: true,
        },
        ec,
    );
    if !h8_init(ec, resume) {
        fstart_log::error!("lenovo-l520: H8 EC initialization incomplete");
    }
    let mut identity = Identity::default();
    if !resume {
        // The AT24RF08C shares the SPD bus; read-only identity access never
        // touches its data or protection registers.
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "lenovo-l520: EEPROM identity unavailable, code {}",
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(L520_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("lenovo-l520: H8 EC firmware id unavailable");
        }
    }
    (identity, Acpi)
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

/// The board's ACPI: H8 EC surface, sleep hooks and the PS/2 controller.
pub struct Acpi;
