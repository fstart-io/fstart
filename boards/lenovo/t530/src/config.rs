//! Lenovo T530 / W530 / T430 board wiring (coreboot `mainboard/lenovo/t530`);
//! chipset mechanisms live in the Sandy Bridge and bd82x6x drivers.

use embedded_hal::digital::PinState;
use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::gma::framebuffer::FramebufferConfig;
use fstart_driver_intel::gma::{FallbackMode, OutputConfig, Port};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};
use fstart_driver_lenovo::ec::EcPorts;
use fstart_driver_lenovo::h8::{H8BatteryThresholdBackend, H8Config, H8Resources};
use fstart_platform_intel::facts::PciSubsystemId;
use fstart_platform_intel::igd::{IgdDisplayPolicy, VbtSource};
use fstart_platform_intel::sandybridge::{
    EhciController, GpiRoute, LpcGenericIoDecode, Model206axConfig, PanelPort, PchFunction,
    PowerAfterG3, RootPort, SandybridgeBd82x6xConfig, SandybridgeBd82x6xPlatform,
    SandybridgeDevices, SandybridgeIgdConfig, SataConfig, SataSpeed, UsbPort, XhciPorts,
};

/// Which ThinkPad T530-series variant this build targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    T530,
    W530,
    T430,
}

pub const VARIANT: Variant = if cfg!(feature = "w530") {
    Variant::W530
} else if cfg!(feature = "t430") {
    Variant::T430
} else {
    Variant::T530
};

/// Ricoh RCE822 card reader parameters (coreboot `drivers/ricoh/rce822`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rce822Config {
    pub disable_mask: u8,
    pub sd_wp_polarity: bool,
    pub subsystem_device: u16,
}

/// Hardware parameters that vary across T530, W530, and T430.
#[derive(Clone, Copy, Debug)]
pub struct VariantConfig {
    pub board_name: &'static str,
    pub product_name: &'static str,
    pub vbt: &'static str,
    pub spd_addresses: [u8; 4],
    pub sata_port_map: u8,
    pub xhci_ports: XhciPorts,
    pub backlight_on_delay: u16,
    pub backlight_off_delay: u16,
    pub card_reader: Option<Rce822Config>,
    pub subsystem_ids: &'static [PciSubsystemId],
    pub usb_ports: [UsbPort; 14],
}

pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-t530";

pub const VARIANT_CONFIG: VariantConfig = match VARIANT {
    Variant::T530 => VariantConfig {
        board_name: "lenovo-t530",
        product_name: "ThinkPad T530",
        vbt: "t530.vbt",
        spd_addresses: [0x50, 0, 0x51, 0],
        sata_port_map: 0x3f,
        xhci_ports: XhciPorts {
            switchable: 0xf,
            superspeed_capable: 0xf,
        },
        backlight_on_delay: 2000,
        backlight_off_delay: 2000,
        card_reader: None,
        subsystem_ids: T530_SUBSYSTEM_IDS,
        usb_ports: T530_USB_PORTS,
    },
    Variant::W530 => VariantConfig {
        board_name: "lenovo-w530",
        product_name: "ThinkPad W530",
        vbt: "w530.vbt",
        spd_addresses: [0x50, 0x52, 0x51, 0x53],
        sata_port_map: 0x3f,
        xhci_ports: XhciPorts {
            switchable: 0xf,
            superspeed_capable: 0xf,
        },
        backlight_on_delay: 2000,
        backlight_off_delay: 2000,
        card_reader: Some(Rce822Config {
            disable_mask: 0x83,
            sd_wp_polarity: true,
            subsystem_device: 0x21f6,
        }),
        subsystem_ids: W530_SUBSYSTEM_IDS,
        usb_ports: W530_USB_PORTS,
    },
    Variant::T430 => VariantConfig {
        board_name: "lenovo-t430",
        product_name: "ThinkPad T430",
        vbt: "t430.vbt",
        spd_addresses: [0x50, 0, 0x51, 0],
        sata_port_map: 0x17,
        xhci_ports: XhciPorts {
            switchable: 0x7,
            superspeed_capable: 0x7,
        },
        backlight_on_delay: 2100,
        backlight_off_delay: 2100,
        card_reader: Some(Rce822Config {
            disable_mask: 0x87,
            sd_wp_polarity: true,
            subsystem_device: 0x21f3,
        }),
        subsystem_ids: T430_SUBSYSTEM_IDS,
        usb_ports: T530_USB_PORTS,
    },
};

pub const BOARD_NAME: &str = VARIANT_CONFIG.board_name;
pub const PRODUCT_NAME: &str = VARIANT_CONFIG.product_name;

/// The stock 12 MiB layout (coreboot `vboot-ro.fmd` and `vboot-rwab.fmd`):
/// descriptor, GbE, ME, then the 7 MiB BIOS region.
pub const FLASH: IntelIfdFlashLayout = {
    const FD: Region = Region {
        kind: Kind::Descriptor,
        offset: 0,
        size: 0x1000,
    };
    IntelIfdFlashLayout::new(
        ConstVec::new(FD)
            .push(FD)
            .push(Region {
                kind: Kind::Gbe,
                offset: 0x1000,
                size: 0x2000,
            })
            .push(Region {
                kind: Kind::Me,
                offset: 0x3000,
                size: 0x4fd000,
            })
            .push(Region {
                kind: Kind::Bios,
                offset: 0x500000,
                size: 0x700000,
            }),
    )
};

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::sandybridge::SandybridgeBd82x6x;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] =
        &[&crate::mainboard::EC, &crate::mainboard::HYBRID_GRAPHICS];
    const CONFIG: &'static SandybridgeBd82x6xPlatform = &T530_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0xc00000)
            .with_data_assets(&[VARIANT_CONFIG.vbt])
            .with_memory_cache()
            .with_variable_storage()
            .with_uefi_usb_on_demand();
}

/// EC SCI is GPIO1 (GPE 0x11); the EC wake GPI is GPIO13.
pub const EC_SCI_GPI: u8 = 1;
pub const EC_WAKE_GPI: u8 = 13;
/// coreboot `DRAM_RESET_GATE_GPIO`.
pub const DRAM_RESET_GATE_GPIO: u8 = 10;
/// Bluetooth daughter card presence (devicetree `bdc_gpio_num`/`bdc_gpio_lvl`).
pub const BDC_PRESENCE_GPIO: u8 = 54;
/// WWAN card presence (`variants/*/overridetree.cb`, `gpio.c`).
pub const WWAN_PRESENCE_GPIO: u8 = 70;
/// Discrete GPU presence strap (devicetree `detect_gpio`, low = installed).
pub const DGPU_DETECT_GPIO: u8 = 21;
/// Panel mux GPIO (devicetree `panel_hybrid_gpio`, high = integrated).
pub const PANEL_MUX_GPIO: u8 = 52;
pub const PANEL_INTEGRATED_HIGH: bool = true;

/// H8 EC transport, LPC windows, and AML surface (coreboot `devicetree.cb`,
/// `variants/*/overridetree.cb`, `Kconfig`, `acpi_tables.c`).
pub const T530_H8: H8Config = {
    const BASE_EVENTS: [u8; 16] = [
        0x00, 0x00, 0xff, 0xff, 0xd0, 0xfc, 0x00, 0x01, 0x7b, 0xff, 0x01, 0x00, 0xff, 0xff, 0x0d,
        0x00,
    ];
    const T430_EVENTS: [u8; 16] = [
        0x00, 0x00, 0xff, 0xff, 0xf0, 0x3c, 0x00, 0xa1, 0x7b, 0xff, 0x00, 0x00, 0xff, 0xff, 0x0d,
        0x00,
    ];
    let (config, beep_masks, has_pm_beeps, event_masks, ps2_k) = match VARIANT {
        Variant::T530 => (
            [0xa7, 0x09, 0xa0, 0xc2],
            [0x00, 0x86],
            false,
            BASE_EVENTS,
            "LEN0071",
        ),
        Variant::W530 => (
            [0xa7, 0x01, 0xa0, 0xe2],
            [0x00, 0x86],
            false,
            BASE_EVENTS,
            "LEN0071",
        ),
        Variant::T430 => (
            [0xa7, 0x01, 0xa0, 0xe2],
            [0x02, 0x86],
            true,
            T430_EVENTS,
            "PNP0303",
        ),
    };
    H8Config {
        config,
        beep_masks,
        has_power_management_beeps: has_pm_beeps,
        event_masks,
        has_bluetooth: true,
        has_wwan: true,
        has_thinklight: true,
        has_keyboard_backlight: true,
        bdc_gpio_level: Some(PinState::Low),
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        thermal_status_levels: true,
        bat_info_extended: true,
        bat_thresholds: true,
        bat_threshold_backend: H8BatteryThresholdBackend::RegistersB0,
        ps2_eisaids: [ps2_k, "LEN0015"],
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x10 + EC_SCI_GPI,
            0x10 + EC_WAKE_GPI,
            "LEN0068",
        )
    }
};

pub const T530_PLATFORM: SandybridgeBd82x6xPlatform = {
    let base = SandybridgeBd82x6xConfig::new()
        .laptop()
        .pci_subsystem_ids(VARIANT_CONFIG.subsystem_ids)
        .spd_addresses(VARIANT_CONFIG.spd_addresses)
        // Unset in devicetree.cb: use CPU fuses.
        .max_mem_clock_mhz(0)
        // cmos.layout: gfx_uma_size defaults to 32M.
        .gfx_uma_mib(32)
        .northbridge_devices(SandybridgeDevices {
            peg10: true,
            peg11: false,
            peg12: false,
            peg60: false,
            igd: true,
            dev4: false,
            dev7: false,
        })
        .igd(T530_IGD)
        .cpu(Model206axConfig::new())
        .gpio_pins(t530_gpio_pins())
        .gpi_routing({
            let mut routing = [GpiRoute::Disabled; 16];
            routing[EC_SCI_GPI as usize] = GpiRoute::Sci;
            routing[EC_WAKE_GPI as usize] = GpiRoute::Sci;
            routing
        })
        .alt_gp_smi_en(0)
        .lpc_generic_io([
            LpcGenericIoDecode {
                base: T530_H8.resources.auxiliary_base.raw(),
                size: H8Resources::AUXILIARY_SIZE,
            },
            LpcGenericIoDecode {
                base: T530_H8.resources.pmh7().raw(),
                size: H8Resources::PMH7_SIZE as u16,
            },
            // devicetree `gen3_dec`.
            LpcGenericIoDecode {
                base: 0x06a0,
                size: 0x10,
            },
        ])
        .sata(SataConfig {
            interface_speed: Some(SataSpeed::Gen3),
            ..SataConfig::ahci(VARIANT_CONFIG.sata_port_map)
        })
        .xhci_ports(VARIANT_CONFIG.xhci_ports)
        .pcie_hotplug(RootPort::Rp2)
        .pcie_attached(RootPort::Rp2, &EXPRESSCARD)
        .pcie_port_coalesce()
        .spi_vscc(0x2005, 0x2005)
        .usb_ports(VARIANT_CONFIG.usb_ports)
        .serirq_continuous()
        .dram_reset_gate_gpio(DRAM_RESET_GATE_GPIO)
        .power_on_after_fail(PowerAfterG3::Off)
        .nmi(true)
        .docking_supported()
        // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
        .ehci_debug_controller(EhciController::Ehci2)
        .hda_verb(0x8086_2806, 0x8086_0101, hdmi_pins(), []);
    match VARIANT {
        Variant::T530 => base
            .disable([
                PchFunction::Mei2,
                PchFunction::Ider,
                PchFunction::Kt,
                PchFunction::PcieRootPort(RootPort::Rp3),
                PchFunction::PcieRootPort(RootPort::Rp4),
                PchFunction::PcieRootPort(RootPort::Rp5),
                PchFunction::PcieRootPort(RootPort::Rp6),
                PchFunction::PcieRootPort(RootPort::Rp7),
                PchFunction::PciBridge,
                PchFunction::Sata2,
            ])
            .hda_verb(
                0x10ec_0269,
                0x17aa_21fa,
                t530_w530_hda_pins(),
                T530_W530_HDA_MISC,
            ),
        Variant::W530 => base
            .disable([
                PchFunction::Mei2,
                PchFunction::Ider,
                PchFunction::PcieRootPort(RootPort::Rp3),
                PchFunction::PcieRootPort(RootPort::Rp4),
                PchFunction::PcieRootPort(RootPort::Rp5),
                PchFunction::PcieRootPort(RootPort::Rp6),
                PchFunction::PcieRootPort(RootPort::Rp7),
                PchFunction::PciBridge,
                PchFunction::Sata2,
                PchFunction::Thermal,
            ])
            .pcie_attached(RootPort::Rp0, &CARD_READER)
            .hda_verb(
                0x10ec_0269,
                0x17aa_21fa,
                t530_w530_hda_pins(),
                T530_W530_HDA_MISC,
            ),
        Variant::T430 => base
            .disable([
                PchFunction::Mei2,
                PchFunction::Ider,
                PchFunction::Kt,
                PchFunction::PcieRootPort(RootPort::Rp3),
                PchFunction::PcieRootPort(RootPort::Rp4),
                PchFunction::PcieRootPort(RootPort::Rp5),
                PchFunction::PcieRootPort(RootPort::Rp6),
                PchFunction::PcieRootPort(RootPort::Rp7),
                PchFunction::PciBridge,
                PchFunction::Sata2,
                PchFunction::Thermal,
            ])
            .pcie_attached(RootPort::Rp0, &CARD_READER)
            .hda_verb(0x10ec_0269, 0x17aa_21f3, t430_hda_pins(), []),
    }
    .build()
};

/// devicetree.cb: `smbios_slot_desc "7" "3" "ExpressCard Slot" "8"` on
/// PCIe root port 3.
pub const EXPRESSCARD: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Slot(fstart_core::smbios::SystemSlot {
        designation: "ExpressCard Slot",
        slot_type: 0x07,
        data_bus_width: 0x08,
        length: 0x03,
        id: 0,
        characteristics: [0, 0x03],
    });

/// The Ricoh RCE822 card reader behind PCIe root port 1 on W530 and T430.
pub const CARD_READER: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Onboard(fstart_core::smbios::OnboardDevice {
        designation: "Card Reader",
        kind: fstart_core::smbios::OnboardType::Other,
    });

/// `variants/t530/overridetree.cb` and `variants/t430/overridetree.cb`
/// `usb_port_config`.
const T530_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(1, Some(0)), // P0: USB double port upper, USB3, OC 0
    UsbPort::new(1, Some(1)), // P1: USB double port lower, USB3, (EHCI debug) OC 1
    UsbPort::new(2, Some(3)), // P2: Dock, USB3, OC 3
    UsbPort::new(1, None),    // P3: WWAN slot
    UsbPort::new(1, Some(2)), // P4: yellow USB, OC 2
    UsbPort::new(0, None),    // P5: ExpressCard slot
    UsbPort::DISABLED,        // P6: empty
    UsbPort::new(2, None),    // P7: docking
    UsbPort::new(0, None),    // P8: smart card reader
    UsbPort::new(1, Some(5)), // P9: USB port single (EHCI debug), OC 5
    UsbPort::new(0, None),    // P10: fingerprint reader
    UsbPort::new(0, None),    // P11: bluetooth
    UsbPort::new(3, None),    // P12: wlan
    UsbPort::new(1, None),    // P13: camera
];

/// `variants/w530/overridetree.cb` `usb_port_config` (P6 enables the color
/// sensor).
const W530_USB_PORTS: [UsbPort; 14] = {
    let mut ports = T530_USB_PORTS;
    ports[6] = UsbPort::new(0, None);
    ports
};

/// Devicetree GPU registers and the ports of coreboot's `gma-mainboard.ads`.
const T530_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    igd.dp_d_hotplug = 0x06;
    igd.panel_port = PanelPort::Lvds;
    igd.panel_power_cycle_delay = 6;
    igd.panel_power_up_delay = 100;
    igd.panel_power_down_delay = 100;
    igd.panel_backlight_on_delay = VARIANT_CONFIG.backlight_on_delay;
    igd.panel_backlight_off_delay = VARIANT_CONFIG.backlight_off_delay;
    igd.cpu_backlight = 0x1155;
    igd.pch_backlight = 0x1155_1155;
    igd.vbt = VbtSource::ffs(VARIANT_CONFIG.vbt);
    igd.display = Some(IgdDisplayPolicy {
        outputs: &[
            OutputConfig {
                port: Port::DpA,
                enabled: true,
            },
            OutputConfig {
                port: Port::DpB,
                enabled: true,
            },
            OutputConfig {
                port: Port::DpC,
                enabled: true,
            },
            OutputConfig {
                port: Port::HdmiA,
                enabled: true,
            },
            OutputConfig {
                port: Port::HdmiB,
                enabled: true,
            },
            OutputConfig {
                port: Port::HdmiC,
                enabled: true,
            },
            OutputConfig {
                port: Port::Vga,
                enabled: true,
            },
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ],
        framebuffer: FramebufferConfig {
            scaling: fstart_driver_intel::gma::scaler::ScalingPolicy::PreserveAspect,
            ..FramebufferConfig::edid(FallbackMode {
                width: 1366,
                height: 768,
                refresh_hz: 60,
            })
        },
    });
    igd
};

const fn lenovo(device: u8, function: u8, id: u16) -> PciSubsystemId {
    PciSubsystemId::new(device, function, 0x17aa, id)
}

/// T530: domain 0 `0x21f6` inherit, GbE `0x21f3`, `me_kt` off, `thermal` on.
const T530_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo(0x00, 0, 0x21f6),
    lenovo(0x01, 0, 0x21f6),
    lenovo(0x02, 0, 0x21f6),
    lenovo(0x14, 0, 0x21f6),
    lenovo(0x16, 0, 0x21f6),
    lenovo(0x19, 0, 0x21f3),
    lenovo(0x1a, 0, 0x21f6),
    lenovo(0x1b, 0, 0x21f6),
    lenovo(0x1c, 0, 0x21f6),
    lenovo(0x1c, 1, 0x21f6),
    lenovo(0x1c, 2, 0x21f6),
    lenovo(0x1d, 0, 0x21f6),
    lenovo(0x1f, 0, 0x21f6),
    lenovo(0x1f, 2, 0x21f6),
    lenovo(0x1f, 3, 0x21f6),
    lenovo(0x1f, 6, 0x21f6),
];

/// W530: domain 0 `0x21f6` inherit, IGD `0x21f5`, GbE `0x21f3`, `me_kt` on,
/// `thermal` off.
const W530_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo(0x00, 0, 0x21f6),
    lenovo(0x01, 0, 0x21f6),
    lenovo(0x02, 0, 0x21f5),
    lenovo(0x14, 0, 0x21f6),
    lenovo(0x16, 0, 0x21f6),
    lenovo(0x16, 3, 0x21f6),
    lenovo(0x19, 0, 0x21f3),
    lenovo(0x1a, 0, 0x21f6),
    lenovo(0x1b, 0, 0x21f6),
    lenovo(0x1c, 0, 0x21f6),
    lenovo(0x1c, 1, 0x21f6),
    lenovo(0x1c, 2, 0x21f6),
    lenovo(0x1d, 0, 0x21f6),
    lenovo(0x1f, 0, 0x21f6),
    lenovo(0x1f, 2, 0x21f6),
    lenovo(0x1f, 3, 0x21f6),
];

/// T430: domain 0 `0x21f3` inherit, GbE `0x21f3`, `me_kt` off, `thermal` off.
const T430_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo(0x00, 0, 0x21f3),
    lenovo(0x01, 0, 0x21f3),
    lenovo(0x02, 0, 0x21f3),
    lenovo(0x14, 0, 0x21f3),
    lenovo(0x16, 0, 0x21f3),
    lenovo(0x19, 0, 0x21f3),
    lenovo(0x1a, 0, 0x21f3),
    lenovo(0x1b, 0, 0x21f3),
    lenovo(0x1c, 0, 0x21f3),
    lenovo(0x1c, 1, 0x21f3),
    lenovo(0x1c, 2, 0x21f3),
    lenovo(0x1d, 0, 0x21f3),
    lenovo(0x1f, 0, 0x21f3),
    lenovo(0x1f, 2, 0x21f3),
    lenovo(0x1f, 3, 0x21f3),
];

/// Coreboot `variants/{t530,w530}/hda_verb.c`: Realtek ALC269VC pins.
const fn t530_w530_hda_pins() -> [hda::PinConfig; 14] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        hda::pin_config(
            0x0a,
            D::MicIn,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Black,
            0,
            2,
            0,
        ),
        hda::pin_config(
            0x0b,
            D::HpOut,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Black,
            0,
            1,
            15,
        ),
        hda::pin_config(
            0x0c,
            D::DeviceOther,
            K::Nc,
            L::External,
            G::NA,
            T::Unknown,
            C::ColorUnknown,
            0,
            15,
            0,
        ),
        hda::pin_config(
            0x0d,
            D::Speaker,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherAnalog,
            C::ColorUnknown,
            1,
            1,
            0,
        ),
        hda::pin_config(
            0x0f,
            D::DeviceOther,
            K::Nc,
            L::External,
            G::NA,
            T::Unknown,
            C::ColorUnknown,
            0,
            15,
            0,
        ),
        hda::pin_config(
            0x11,
            D::MicIn,
            K::JackAndIntegrated,
            L::Internal,
            G::Top,
            T::AtapiInternal,
            C::ColorUnknown,
            1,
            4,
            0,
        ),
        hda::pin_config(
            0x12,
            D::MicIn,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherDigital,
            C::ColorUnknown,
            1,
            4,
            0,
        ),
        hda::pin_config(
            0x14,
            D::Speaker,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherAnalog,
            C::ColorUnknown,
            1,
            1,
            0,
        ),
        hda::pin_config(
            0x15,
            D::HpOut,
            K::Jack,
            L::External,
            G::Left,
            T::StereoMono18,
            C::Black,
            0,
            2,
            0,
        ),
        hda::pin_config(
            0x18,
            D::MicIn,
            K::Jack,
            L::External,
            G::Left,
            T::StereoMono18,
            C::Black,
            8,
            3,
            0,
        ),
        hda::pin_not_connected(0x19, 0),
        hda::pin_not_connected(0x1a, 0),
        hda::pin_config(
            0x1d,
            D::Speaker,
            K::Nc,
            L::External,
            G::NA,
            T::AtapiInternal,
            C::Purple,
            2,
            0,
            5,
        ),
        hda::pin_not_connected(0x1e, 0),
    ]
}

/// Coreboot `variants/{t530,w530}/hda_verb.c`: raw verbs and `pc_beep_verbs`.
/// The first four verbs appear between pins `0x19` and `0x1a` in coreboot;
/// none of them address pins `0x1a`, `0x1d`, or `0x1e`.
const T530_W530_HDA_MISC: [u32; 13] = [
    0x0197_0804,
    0x0187_0803,
    0x0147_0740,
    0x0097_0600,
    0x0037_0600,
    0x0027_0600,
    0x00b7_07c0,
    0x00d7_0740,
    0x0017_a200,
    0x0017_c621,
    0x0017_a208,
    0x0017_0500,
    0x0217_7a00,
];

/// Coreboot `variants/t430/hda_verb.c`: Realtek ALC269VC pins.
const fn t430_hda_pins() -> [hda::PinConfig; 10] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        hda::pin_config(
            0x12,
            D::MicIn,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherDigital,
            C::ColorUnknown,
            1,
            4,
            0,
        ),
        hda::pin_config(
            0x14,
            D::Speaker,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherAnalog,
            C::ColorUnknown,
            1,
            1,
            0,
        ),
        hda::pin_config(
            0x15,
            D::HpOut,
            K::Jack,
            L::External,
            G::Left,
            T::StereoMono18,
            C::Black,
            0,
            2,
            0,
        ),
        hda::pin_not_connected(0x17, 0),
        hda::pin_config(
            0x18,
            D::MicIn,
            K::Jack,
            L::External,
            G::Left,
            T::StereoMono18,
            C::Black,
            8,
            3,
            0,
        ),
        hda::pin_not_connected(0x19, 0),
        hda::pin_not_connected(0x1a, 0),
        hda::pin_not_connected(0x1b, 0),
        hda::pin_config(
            0x1d,
            D::Speaker,
            K::Nc,
            L::External,
            G::NA,
            T::AtapiInternal,
            C::Purple,
            2,
            0,
            5,
        ),
        hda::pin_not_connected(0x1e, 0),
    ]
}

/// The PCH HDMI codec (address 3) pin defaults.
const fn hdmi_pins() -> [hda::PinConfig; 3] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        hda::pin_config(
            0x05,
            D::DigitalOtherOut,
            K::Jack,
            L::Internal,
            G::Special8,
            T::OtherDigital,
            C::ColorUnknown,
            0,
            1,
            0,
        ),
        hda::pin_config(
            0x06,
            D::DigitalOtherOut,
            K::Jack,
            L::Internal,
            G::Special8,
            T::OtherDigital,
            C::ColorUnknown,
            0,
            2,
            0,
        ),
        hda::pin_config(
            0x07,
            D::DigitalOtherOut,
            K::Jack,
            L::Internal,
            G::Special8,
            T::OtherDigital,
            C::ColorUnknown,
            0,
            3,
            0,
        ),
    ]
}

/// Coreboot `variants/{t530,w530,t430}/gpio.c`; unlisted pads keep native
/// functions.
const fn t530_gpio_pins() -> [gpio::GpioPin; 44] {
    use gpio::{GpioLevel as Level, input, output};
    let gpio6 = match VARIANT {
        Variant::T430 => input(6).inverted(),
        Variant::T530 | Variant::W530 => input(6),
    };
    let gpio22 = match VARIANT {
        Variant::T530 => output(22, Level::Low),
        Variant::W530 | Variant::T430 => output(22, Level::High),
    };
    let gpio24 = match VARIANT {
        Variant::T530 => output(24, Level::Low),
        Variant::W530 | Variant::T430 => output(24, Level::Low).rsmrst(),
    };
    [
        input(0),
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        gpio6,
        input(7),
        output(8, Level::Low),
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::Low),
        input(17),
        input(21),
        gpio22,
        gpio24,
        input(27),
        output(28, Level::Low),
        output(29, Level::High),
        output(33, Level::High),
        input(34),
        input(35),
        input(36),
        input(37),
        input(38),
        input(39),
        output(43, Level::High),
        input(48),
        input(49),
        input(50),
        output(51, Level::High),
        output(52, Level::High),
        output(53, Level::High),
        input(54),
        output(55, Level::High),
        input(57),
        input(64),
        input(65),
        input(66),
        input(67),
        input(68),
        input(69),
        input(70),
        input(71),
    ]
}
