//! Lenovo ThinkPad T530 / W530 / T430 mainboard work the stage `main`s call:
//! hybrid graphics policy, AT24RF08C RFID lock, H8/PMH7 policy, optional Ricoh
//! RCE822 card reader setup, and identity EEPROM read.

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

use crate::config::{PANEL_INTEGRATED_HIGH, T530_H8, VARIANT_CONFIG};

/// The PCH GPIOs the board's own devices hang off.
pub struct Pins {
    /// Discrete GPU presence strap (low = dGPU installed).
    pub dgpu_detect: IchPin,
    /// Hybrid graphics internal panel mux (high = integrated).
    pub panel_mux: IchPin,
    /// Bluetooth daughter card fitted (low when present).
    pub bdc_presence: IchPin,
    /// WWAN card fitted (low when present).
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

/// Power USB before the optional EHCI debug console probes its port.
pub fn early_usb_power() {
    let _ = H8::early_usb_power(&T530_H8);
}

/// coreboot `mainboard_early_init`: apply Thinker1 hybrid graphics selection
/// and lock the identity EEPROM's RFID interface before raminit.
pub fn early_init(
    smbus: &mut impl SmBus,
    dgpu_detect: &mut impl InputPin,
    mode: HybridGraphicsMode,
) {
    let pmh7 = Pmh7::new(T530_H8.resources.pmh7().raw());
    let sel = hybrid_graphics::early_select_pmh7(dgpu_detect, &pmh7, mode);
    if !(sel.peg && sel.igd) {
        // SAFETY: ECAM is enabled in bootblock pre_console_init before entry.
        let host = unsafe { EcamDevice::new(0, 0, 0).reg_map::<host_bridge_config::Real>() };
        if !sel.igd {
            // Disable IGD VGA decode, no GTT or GFX stolen (coreboot GGC = 2).
            host.ggc().set(GGC::IVD::SET.value);
        }
        host.deven()
            .modify(DEVEN::PEG10.val(u32::from(sel.peg)) + DEVEN::IGD.val(u32::from(sel.igd)));
    }
    if fstart_driver_lenovo::eeprom::lock_rfid(smbus).is_err() {
        fstart_log::error!("{}: EEPROM RFID lock failed", crate::config::BOARD_NAME);
    }
}

/// What the board read from its own hardware for the tables.
#[derive(Default)]
pub struct Identity {
    pub eeprom: Option<fstart_driver_lenovo::eeprom::Identity>,
    pub ec_oem_string: Option<fstart_driver_lenovo::h8::EcOemString>,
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
        ],
        board: Options::DEFAULT,
    }
};

/// Hybrid graphics mode option (`hybrid_graphics_mode`, default integrated).
pub static HYBRID_GRAPHICS: fstart_options::OptionSet<HybridGraphicsOptions> =
    fstart_options::OptionSet {
        knobs: &[hybrid_graphics::HYBRID_GRAPHICS_MODE],
        board: HybridGraphicsOptions::DEFAULT,
    };

/// Configure the Ricoh RCE822 card reader behind PCIe root port 1 on W530 and
/// T430.
fn card_reader_init() {
    let Some(cfg) = VARIANT_CONFIG.card_reader else {
        return;
    };
    let Some(bus) = EcamDevice::new(0, 0x1c, 0).secondary_bus() else {
        return;
    };
    if let Ok(reader) = fstart_driver_ricoh::rce822::Rce822::probe(EcamDevice::new(bus, 0, 0)) {
        reader.disable_functions(cfg.disable_mask);
        reader.set_sd_write_protect_polarity(cfg.sd_wp_polarity);
        reader.set_subsystem(0x17aa, cfg.subsystem_device);
        fstart_log::info!("{}: RCE822 on bus {}", crate::config::BOARD_NAME, bus);
    }
}

/// PMH7, panel mux, H8, optional RCE822, and cold-boot identity reads once
/// chipset devices are up.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    ec: &fstart_driver_lenovo::options::Options,
    tpm: Option<fstart_driver_tpm::Family>,
    resume: bool,
) -> (Identity, Acpi) {
    let pmh7 = Pmh7::new(T530_H8.resources.pmh7().raw());
    pmh7.enable(
        &Pmh7Config {
            backlight_enable: true,
            dock_event_enable: true,
        },
        ec,
    );
    // SAFETY: ECAM is enabled before ramstage enters.
    let host = unsafe { EcamDevice::new(0, 0, 0).reg_map::<host_bridge_config::Real>() };
    let discrete = !host.deven().is_set(DEVEN::IGD) && host.deven().is_set(DEVEN::PEG10);
    hybrid_graphics::mux_panel_only(
        &mut pins.dgpu_detect,
        &mut pins.panel_mux,
        PANEL_INTEGRATED_HIGH,
        discrete,
    );
    let bdc = T530_H8.bdc_installed(&mut pins.bdc_presence);
    let wwan = pins.wwan_presence.is_low().unwrap_or(false);
    let h8_cfg = H8Config {
        has_wwan: wwan,
        ..T530_H8
    };
    let h8 = H8::new(Ec::new(T530_H8.resources.os));
    let mut acknowledged = h8.enable(&h8_cfg, bdc, ec, resume);
    acknowledged &= h8.trackpoint_enable(ec.trackpoint);
    if !acknowledged {
        fstart_log::error!(
            "{}: H8 EC initialization incomplete",
            crate::config::BOARD_NAME
        );
    }
    card_reader_init();
    let mut identity = Identity::default();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "{}: EEPROM identity unavailable, code {}",
                    crate::config::BOARD_NAME,
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = h8.smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!(
                "{}: H8 EC firmware id unavailable",
                crate::config::BOARD_NAME
            );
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

/// The board's ACPI: H8 EC surface with ThinkLight, sleep hooks, and the TPM.
pub struct Acpi {
    pub bdc: bool,
    pub wwan: bool,
    pub tpm: Option<fstart_driver_tpm::Family>,
}
