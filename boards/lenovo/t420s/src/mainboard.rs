//! Lenovo ThinkPad T420s mainboard work the stage `main`s call: early hybrid
//! graphics (Thinker1 PMH7 power + DEVEN/GGC), the AT24RF08C RFID lock,
//! H8/PMH7 policy, the panel mux, the TPM and the identity EEPROM.

use fstart_core::mmio::tock_registers::{Read, Write};
use fstart_core::services::SmBus;
use fstart_driver_intel::sandybridge::regs::{
    DEVEN, GGC,
    host_bridge_config::{self, Interface as _},
};
use fstart_driver_intel::southbridge::gpio_ich::{IchGpio, IchPin};
use fstart_driver_lenovo::ec::Ec;
use fstart_driver_lenovo::h8::H8;
use fstart_driver_lenovo::hybrid_graphics::{self, HybridGraphicsMode, HybridGraphicsOptions};
use fstart_driver_lenovo::pmh7::{Pmh7, Pmh7Config};
use fstart_pci::EcamDevice;

use crate::config::T420S_H8;

/// The PCH GPIOs the board's own devices hang off.
pub struct Pins {
    /// Discrete GPU presence strap (`detect_gpio`, low = fitted).
    pub dgpu_detect: IchPin,
    /// Panel hybrid mux (`panel_hybrid_gpio`, high = iGPU, low = dGPU).
    pub panel_mux: IchPin,
    /// Bluetooth daughter card fitted (`bdc_gpio_num`, low = fitted).
    pub bluetooth_card: IchPin,
}

impl Pins {
    pub const fn of(gpio: IchGpio) -> Self {
        Self {
            dgpu_detect: gpio.pin(crate::config::DGPU_DETECT_GPIO),
            panel_mux: gpio.pin(crate::config::PANEL_MUX_GPIO),
            bluetooth_card: gpio.pin(crate::config::BDC_PRESENCE_GPIO),
        }
    }
}

/// Whether the integrated GPU is still decoded in `DEVEN`.
pub fn igd_enabled() -> bool {
    // SAFETY: ECAM is enabled before this helper is called.
    let host = unsafe { EcamDevice::new(0, 0, 0).reg_map::<host_bridge_config::Real>() };
    host.deven().is_set(DEVEN::IGD)
}

/// coreboot `hybrid_graphics_init()`: configure the dGPU detect strap as a
/// GPIO input (pre-raminit `setup_pch_gpios()` has not run yet), power the
/// dGPU through PMH7 (Thinker1) according to `mode`, and hide any disabled
/// GPU in `DEVEN` (plus `GGC = 2` when IGD is disabled).
fn hybrid_graphics_init(gpio: IchGpio, mode: HybridGraphicsMode) {
    // Cougar Point resets GPIO21 to native SATA0GP; configure it before reading.
    gpio.input(crate::config::DGPU_DETECT_GPIO);
    let mut dgpu_detect = gpio.pin(crate::config::DGPU_DETECT_GPIO);
    let pmh7 = Pmh7::new(T420S_H8.resources.pmh7().raw());
    let sel = hybrid_graphics::early_select_pmh7(&mut dgpu_detect, &pmh7, mode);
    if sel.peg && sel.igd {
        return;
    }
    // SAFETY: ECAM is enabled in bootblock pre_console_init before entry.
    let host = unsafe { EcamDevice::new(0, 0, 0).reg_map::<host_bridge_config::Real>() };
    if !sel.igd {
        // Disable IGD VGA decode, no GTT or GFX stolen memory.
        host.ggc().set(GGC::IVD::SET.value);
    }
    host.deven()
        .modify(DEVEN::PEG10.val(u32::from(sel.peg)) + DEVEN::IGD.val(u32::from(sel.igd)));
}

/// coreboot `mainboard_early_init`: run hybrid graphics selection and lock
/// the identity EEPROM's RFID interface before raminit.
pub fn early_init(gpio: IchGpio, smbus: &mut impl SmBus, mode: HybridGraphicsMode) {
    hybrid_graphics_init(gpio, mode);
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("lenovo-t420s: EEPROM RFID lock failed");
    }
}

/// What the board read from its own hardware for the tables.
#[derive(Default)]
pub struct Identity {
    pub eeprom: Option<fstart_driver_lenovo::eeprom::Identity>,
    pub ec_oem_string: Option<fstart_driver_lenovo::h8::EcOemString>,
}

/// coreboot `bootblock_mainboard_early_init()`: power the USB ports before
/// the debug console needs one.
pub fn early_usb_power() {
    let _ = H8::early_usb_power(&T420S_H8);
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

/// Hybrid graphics mode (`hybrid_graphics_mode` in coreboot `cmos.layout`).
pub static HYBRID_GRAPHICS: fstart_options::OptionSet<HybridGraphicsOptions> =
    fstart_options::OptionSet {
        knobs: &[hybrid_graphics::HYBRID_GRAPHICS_MODE],
        board: HybridGraphicsOptions::DEFAULT,
    };

/// coreboot `h8_enable` with the T420s devicetree and the user's `ec`
/// options. Every operation runs even if an earlier EC transaction was not
/// acknowledged.
fn h8_init(bdc: bool, ec: &fstart_driver_lenovo::options::Options, resume: bool) -> bool {
    let h8 = H8::new(Ec::new(T420S_H8.resources.os));
    let mut acknowledged = h8.enable(&T420S_H8, bdc, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    acknowledged
}

/// PMH7, panel mux and H8 with the user's `ec` options once the chipset
/// devices are up; the identity for SMBIOS on cold boots.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    discrete: bool,
    resume: bool,
) -> (Identity, Acpi) {
    // Route the LVDS panel mux to match the live DEVEN policy (no backlight
    // mux GPIO on T420s).
    hybrid_graphics::mux_panel_only(&mut pins.dgpu_detect, &mut pins.panel_mux, true, discrete);

    let pmh7 = Pmh7::new(T420S_H8.resources.pmh7().raw());
    pmh7.enable(
        &Pmh7Config {
            backlight_enable: true,
            dock_event_enable: true,
        },
        ec,
    );

    let bdc = T420S_H8.bdc_installed(&mut pins.bluetooth_card);
    if !h8_init(bdc, ec, resume) {
        fstart_log::error!("lenovo-t420s: H8 EC initialization incomplete");
    }
    let mut identity = Identity::default();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "lenovo-t420s: EEPROM identity unavailable, code {}",
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(T420S_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("lenovo-t420s: H8 EC firmware id unavailable");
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

/// The board's ACPI: H8 EC surface with ThinkLight, sleep hooks, the PS/2
/// controller and the TPM.
pub struct Acpi {
    pub tpm: Option<fstart_driver_tpm::Family>,
}
