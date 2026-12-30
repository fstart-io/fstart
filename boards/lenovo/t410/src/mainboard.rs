//! Lenovo ThinkPad T410 mainboard work the stage `main`s call: early USB
//! power, hybrid graphics policy, Ricoh RCE822 setup, H8/PMH7 policy, dock
//! connection, identity EEPROM, and optional TPM resume.

use crate::config;
use crate::ec;
use embedded_hal::digital::InputPin;
use fstart_core::services::SmBus;
use fstart_driver_intel::ironlake::{
    DEVEN,
    ironlake_host_bridge_config::{self, Interface as _},
};
use fstart_driver_intel::southbridge::gpio_ich::{IchGpio, IchPin};
use fstart_driver_lenovo::hybrid_graphics::{
    self, GraphicsSelection, HybridGraphicsMode, HybridGraphicsOptions,
};
use fstart_pci::EcamDevice;
use tock_registers::{Read, Write};

/// coreboot `t410/early_init.c` `bootblock_mainboard_early_init()`: power
/// the USB ports before the EHCI debug console starts.
pub fn early_usb_power() {
    let _ = fstart_driver_lenovo::h8::H8::early_usb_power(&config::T410_H8);
}

/// The PCH GPIOs the board's own devices hang off.
pub struct Pins {
    /// Dock ID straps GPIO3..5; 7 means no dock.
    pub dock_id: [IchPin; 3],
    /// Discrete GPU presence strap (GPIO21, low = dGPU installed).
    pub dgpu_detect: IchPin,
    /// Discrete GPU power enable (GPIO49, low = off).
    pub dgpu_power: IchPin,
    /// Internal panel mux (GPIO52, high = integrated).
    pub panel_mux: IchPin,
    /// Backlight mux (GPIO50, low = integrated).
    pub backlight_mux: IchPin,
}

impl Pins {
    pub const fn of(gpio: IchGpio) -> Self {
        let [a, b, c] = ec::DOCK_ID_GPIOS;
        Self {
            dock_id: [gpio.pin(a), gpio.pin(b), gpio.pin(c)],
            dgpu_detect: gpio.pin(config::DGPU_DETECT_GPIO),
            dgpu_power: gpio.pin(config::DGPU_POWER_GPIO),
            panel_mux: gpio.pin(config::PANEL_MUX_GPIO),
            backlight_mux: gpio.pin(config::BACKLIGHT_MUX_GPIO),
        }
    }
}

/// Pre-raminit hybrid graphics `DEVEN`/`GGC` selection (coreboot
/// `t410/romstage.c` `hybrid_graphics_init()`): probe `detect` (low = dGPU
/// installed), choose `(igd, peg)` from `mode`, update host bridge `DEVEN`,
/// and write `GGC = 2` (disable VGA decode and stolen memory) when IGD is
/// disabled. Does not touch `GPIO49` because `setup_pch_gpios()` runs later
/// inside `train_memory()` and resets it low.
pub fn early_hybrid_graphics_deven(
    detect: &mut impl InputPin,
    mode: HybridGraphicsMode,
) -> GraphicsSelection {
    let sel = if !detect.is_low().unwrap_or(false) {
        GraphicsSelection {
            igd: true,
            peg: false,
        }
    } else {
        match mode {
            HybridGraphicsMode::IntegratedOnly => GraphicsSelection {
                igd: true,
                peg: false,
            },
            HybridGraphicsMode::DiscreteOnly => GraphicsSelection {
                igd: false,
                peg: true,
            },
            HybridGraphicsMode::DualGraphics => GraphicsSelection {
                igd: true,
                peg: true,
            },
        }
    };
    // SAFETY: ECAM is enabled by `Bootblock::console()` before this runs.
    let hb = unsafe { EcamDevice::new(0, 0, 0).reg_map::<ironlake_host_bridge_config::Real>() };
    let mut deven = hb.deven().extract();
    deven.modify(if sel.peg {
        DEVEN::PEG10::SET
    } else {
        DEVEN::PEG10::CLEAR
    });
    if sel.igd {
        deven.modify(DEVEN::IGD::SET);
    } else {
        deven.modify(DEVEN::IGD::CLEAR);
        hb.ggc().set(2);
    }
    hb.deven().set(deven.get());
    sel
}

/// Live hybrid-graphics state from `DEVEN`: discrete-only when `IGD` is
/// cleared and `PEG10` is set.
pub fn is_discrete_only() -> bool {
    // SAFETY: ECAM is enabled before ramstage calls this.
    let hb = unsafe { EcamDevice::new(0, 0, 0).reg_map::<ironlake_host_bridge_config::Real>() };
    let deven = hb.deven().extract();
    !deven.is_set(DEVEN::IGD) && deven.is_set(DEVEN::PEG10)
}

/// What the board read from its own hardware for SMBIOS.
#[derive(Default)]
pub struct Identity {
    pub eeprom: Option<fstart_driver_lenovo::eeprom::Identity>,
    pub ec_oem_string: Option<fstart_driver_lenovo::h8::EcOemString>,
}

/// The EC options this ThinkPad has (`t410/cmos.layout`).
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
            LOW_BATTERY_BEEP,
            USB_ALWAYS_ON,
        ],
        board: Options::DEFAULT,
    }
};

/// Hybrid graphics option (`hybrid_graphics_mode`).
///
/// Note: `t410/cmos.layout` exposes Integrated Only (0) and Discrete Only (1);
/// `fstart_driver_lenovo::hybrid_graphics::HYBRID_GRAPHICS_MODE` also lists
/// Dual Graphics (2).
pub static HYBRID_GRAPHICS: fstart_options::OptionSet<HybridGraphicsOptions> =
    fstart_options::OptionSet {
        knobs: &[hybrid_graphics::HYBRID_GRAPHICS_MODE],
        board: HybridGraphicsOptions::DEFAULT,
    };

/// Ricoh RCE822 behind PCIe port 5 (`00:1c.4`, `t410/devicetree.cb`).
fn card_reader_init() {
    let Some(bus) = EcamDevice::new(0, 0x1c, config::RCE822_ROOT_PORT_FUNC).secondary_bus() else {
        return;
    };
    if let Ok(reader) = fstart_driver_ricoh::rce822::Rce822::probe(EcamDevice::new(bus, 0, 0)) {
        reader.disable_functions(config::RCE822_DISABLE_MASK);
        reader.set_sd_write_protect_polarity(config::RCE822_SD_WP_INVERTED);
        reader.set_subsystem(
            config::RCE822_SUBSYSTEM_VENDOR,
            config::RCE822_SUBSYSTEM_DEVICE,
        );
        fstart_log::info!("lenovo-t410: RCE822 on bus {}", bus);
    }
}

/// Hybrid graphics panel/backlight mux, EC/PMH7, dock, Ricoh RCE822, and
/// identity EEPROM.
pub fn init_devices(
    pins: &mut Pins,
    smbus: &mut impl SmBus,
    options: &fstart_driver_lenovo::options::Options,
    discrete: bool,
    tpm: Option<fstart_driver_tpm::Family>,
    resume: bool,
) -> (Identity, Acpi) {
    hybrid_graphics::mux_panel(
        &mut pins.dgpu_detect,
        &mut pins.panel_mux,
        config::PANEL_INTEGRATED_HIGH,
        &mut pins.backlight_mux,
        config::BACKLIGHT_INTEGRATED_HIGH,
        discrete,
    );
    let mut identity = Identity::default();
    if !ec::init(&mut pins.dock_id, options, resume) {
        fstart_log::error!("lenovo-t410: H8 EC initialization incomplete");
    }
    card_reader_init();
    if !resume {
        identity.eeprom = fstart_driver_lenovo::eeprom::Identity::read(smbus)
            .inspect_err(|error| {
                fstart_log::error!(
                    "lenovo-t410: EEPROM identity unavailable, code {}",
                    *error as u8
                )
            })
            .ok();
        identity.ec_oem_string = fstart_driver_lenovo::h8::H8::new(
            fstart_driver_lenovo::ec::Ec::new(config::T410_H8.resources.os),
        )
        .smbios_oem_string();
        if identity.ec_oem_string.is_none() {
            fstart_log::error!("lenovo-t410: H8 EC firmware id unavailable");
        }
    }
    (identity, Acpi { tpm })
}

/// Route EC events to the installed SMM handler until OSPM enables ACPI.
/// Call only on cold boot: S3 must retain the OS's SCI ownership.
pub fn legacy_ec_events() {
    use fstart_driver_intel::southbridge::smi::{ICH8_GPE0, IchSmi};
    let smi = IchSmi::new(fstart_platform_intel::ironlake::IBEXPEAK_PMBASE, ICH8_GPE0);
    // SAFETY: the BSP owns PCI config after MP/SMM installation completes.
    unsafe { smi.route_gpi(ec::EC_SCI_GPI, false) };
}

/// The board's ACPI: H8 EC surface, sleep hooks, ThinkLight, dock, and TPM.
pub struct Acpi {
    pub tpm: Option<fstart_driver_tpm::Family>,
}
