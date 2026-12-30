//! Lenovo ThinkPad T420 mainboard work the stage `main`s call: early hybrid
//! graphics (Thinker1 PMH7 power + DEVEN/GGC), the AT24RF08C RFID lock,
//! H8/PMH7 policy, the panel mux, the RCE822 card reader, the TPM and the
//! identity EEPROM.

use embedded_hal::digital::InputPin;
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

use crate::config::{SUBSYSTEM_DEVICE, SUBSYSTEM_VENDOR, T420_H8};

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

/// coreboot `hybrid_graphics_init()`: power the dGPU through PMH7 (Thinker1)
/// according to `mode` and hide any disabled GPU in `DEVEN` (plus `GGC = 2`
/// when IGD is disabled).
fn hybrid_graphics_init(dgpu_detect: &mut impl InputPin, mode: HybridGraphicsMode) {
    let pmh7 = Pmh7::new(T420_H8.resources.pmh7().raw());
    let sel = hybrid_graphics::early_select_pmh7(dgpu_detect, &pmh7, mode);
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
pub fn early_init(pins: &mut Pins, smbus: &mut impl SmBus, mode: HybridGraphicsMode) {
    hybrid_graphics_init(&mut pins.dgpu_detect, mode);
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("lenovo-t420: EEPROM RFID lock failed");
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
    let _ = H8::early_usb_power(&T420_H8);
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

/// coreboot `h8_enable` with the T420 devicetree and the user's `ec`
/// options. Every operation runs even if an earlier EC transaction was not
/// acknowledged.
fn h8_init(bdc: bool, ec: &fstart_driver_lenovo::options::Options, resume: bool) -> bool {
    let h8 = H8::new(Ec::new(T420_H8.resources.os));
    let mut acknowledged = h8.enable(&T420_H8, bdc, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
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
            reader.set_subsystem(SUBSYSTEM_VENDOR, SUBSYSTEM_DEVICE);
            fstart_log::info!("lenovo-t420: RCE822 on bus {}", bus);
            return;
        }
    }
}

/// PMH7, panel mux, H8 with the user's `ec` options and the card reader once
/// the chipset devices are up; the identity for SMBIOS on cold boots.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    discrete: bool,
    resume: bool,
) -> (Identity, Acpi) {
    // Route the LVDS panel mux to match the live DEVEN policy (no backlight
    // mux GPIO on T420).
    hybrid_graphics::mux_panel_only(&mut pins.dgpu_detect, &mut pins.panel_mux, true, discrete);

    let pmh7 = Pmh7::new(T420_H8.resources.pmh7().raw());
    pmh7.enable(
        &Pmh7Config {
            backlight_enable: true,
            dock_event_enable: true,
        },
        ec,
    );

    let bdc = T420_H8.bdc_installed(&mut pins.bluetooth_card);
    if !h8_init(bdc, ec, resume) {
        fstart_log::error!("lenovo-t420: H8 EC initialization incomplete");
    }
    card_reader_init();
    let mut identity = Identity::default();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "lenovo-t420: EEPROM identity unavailable, code {}",
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = H8::new(Ec::new(T420_H8.resources.os)).smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("lenovo-t420: H8 EC firmware id unavailable");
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
