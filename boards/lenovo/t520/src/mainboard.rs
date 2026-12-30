//! Lenovo ThinkPad T520 / W520 mainboard work the stage `main`s call:
//! Thinker1 hybrid graphics, the AT24RF08C RFID lock, H8/PMH7 policy, the TPM
//! and the identity EEPROM.

use embedded_hal::digital::InputPin;
use fstart_core::mmio::tock_registers::{Read, Write};
use fstart_core::services::SmBus;
use fstart_driver_intel::sandybridge::regs::{
    DEVEN, GGC,
    host_bridge_config::{self, Interface as _},
};
use fstart_driver_intel::southbridge::gpio_ich::{IchGpio, IchPin};
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::{H8, H8Config};
use fstart_driver_lenovo::hybrid_graphics::{self, HybridGraphicsMode, HybridGraphicsOptions};
use fstart_driver_lenovo::pmh7::{Pmh7, Pmh7Config};
use fstart_pci::EcamDevice;

use crate::config::T520_H8;

/// The PCH GPIOs the board's own devices hang off.
pub struct Pins {
    /// Discrete GPU presence strap (low = dGPU installed).
    pub dgpu_detect: IchPin,
    /// Panel mux (`OPTIMUS_ENABLE`, high = integrated, low = discrete).
    pub panel_mux: IchPin,
    /// Bluetooth daughter card fitted (low = present).
    pub bdc_presence: IchPin,
    /// WWAN card fitted (low = present).
    pub wwan_presence: IchPin,
}

impl Pins {
    pub const fn of(gpio: IchGpio) -> Self {
        Self {
            dgpu_detect: gpio.pin(crate::config::DGPU_DETECT_GPIO),
            panel_mux: gpio.pin(crate::config::PANEL_MUX_GPIO),
            bdc_presence: gpio.pin(crate::config::BDC_PRESENCE_GPIO),
            wwan_presence: gpio.pin(crate::config::WWAN_PRESENCE_GPIO),
        }
    }
}

/// Apply the bootblock hybrid-graphics selection to host bridge `DEVEN` and
/// `GGC` (coreboot `t520/early_init.c`).
fn apply_graphics_selection(sel: hybrid_graphics::GraphicsSelection) {
    if sel.igd && sel.peg {
        return;
    }
    // SAFETY: ECAM is enabled in bootblock pre_console_init before entry.
    let host = unsafe { EcamDevice::new(0, 0, 0).reg_map::<host_bridge_config::Real>() };
    if !sel.igd {
        // Disable IGD VGA decode, no GTT or GFX stolen.
        host.ggc().set(GGC::IVD::SET.value);
    }
    host.deven()
        .modify(DEVEN::PEG10.val(u32::from(sel.peg)) + DEVEN::IGD.val(u32::from(sel.igd)));
}

/// coreboot `mainboard_early_init()` hybrid graphics step: power or unpower
/// the dGPU through Thinker1 PMH7 and hide the disabled GPU in `DEVEN`/`GGC`.
pub fn early_graphics(detect: &mut impl InputPin, mode: HybridGraphicsMode) {
    let pmh7 = Pmh7::new(T520_H8.resources.pmh7().raw());
    let sel = hybrid_graphics::early_select_pmh7(detect, &pmh7, mode);
    apply_graphics_selection(sel);
}

/// coreboot `mainboard_early_init`: lock the identity EEPROM's RFID
/// interface before raminit.
pub fn early_init(smbus: &mut impl SmBus) {
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("{}: EEPROM RFID lock failed", crate::BOARD_NAME);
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
    let _ = H8::early_usb_power(&T520_H8);
}

/// The EC options this ThinkPad has, as its coreboot `cmos.layout` lists
/// them.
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

/// Hybrid graphics mode (`hybrid_graphics_mode`), defaulting to integrated only.
pub static HYBRID_GRAPHICS: fstart_options::OptionSet<HybridGraphicsOptions> =
    fstart_options::OptionSet {
        knobs: &[hybrid_graphics::HYBRID_GRAPHICS_MODE],
        board: HybridGraphicsOptions::DEFAULT,
    };

fn dgpu_only() -> bool {
    // SAFETY: ECAM is enabled before this helper is called.
    let host = unsafe { EcamDevice::new(0, 0, 0).reg_map::<host_bridge_config::Real>() };
    host.deven().is_set(DEVEN::PEG10) && !host.deven().is_set(DEVEN::IGD)
}

fn h8_init(
    bdc: bool,
    wwan: bool,
    ec: &fstart_driver_lenovo::options::Options,
    resume: bool,
) -> bool {
    let h8 = H8::new(Ec::new(T520_H8.resources.os));
    let cfg = H8Config {
        has_wwan: wwan,
        ..T520_H8
    };
    let mut acknowledged = h8.enable(&cfg, bdc, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    acknowledged
}

/// Panel mux, PMH7, H8 with the user's `ec` options once the chipset devices
/// are up; the identity for SMBIOS on cold boots.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    resume: bool,
) -> (Identity, Acpi) {
    // Use the live DEVEN policy, not a second evaluation of CMOS.
    hybrid_graphics::mux_panel_only(
        &mut pins.dgpu_detect,
        &mut pins.panel_mux,
        true,
        dgpu_only(),
    );
    let pmh7 = Pmh7::new(T520_H8.resources.pmh7().raw());
    pmh7.enable(
        &Pmh7Config {
            backlight_enable: true,
            dock_event_enable: true,
        },
        ec,
    );
    // H8_HAS_BDC_GPIO_DETECTION / H8_HAS_WWAN_GPIO_DETECTION: low = fitted.
    let bdc = T520_H8.bdc_installed(&mut pins.bdc_presence);
    let wwan = pins.wwan_presence.is_low().unwrap_or(false);
    if !h8_init(bdc, wwan, ec, resume) {
        fstart_log::error!("{}: H8 EC initialization incomplete", crate::BOARD_NAME);
    }
    let mut identity = Identity::default();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "{}: EEPROM identity unavailable, code {}",
                    crate::BOARD_NAME,
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(T520_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("{}: H8 EC firmware id unavailable", crate::BOARD_NAME);
        }
    }
    (identity, Acpi { bdc, wwan, tpm })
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
/// controller and the TPM.
pub struct Acpi {
    pub bdc: bool,
    pub wwan: bool,
    pub tpm: Option<fstart_driver_tpm::Family>,
}
