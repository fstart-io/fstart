//! Lenovo ThinkPad X230 family board wiring (coreboot `mainboard/lenovo/x230`,
//! variants `x230`, `x230t`, `x230_edp`, `x230s`); the chipset mechanisms live
//! in the Sandy Bridge and bd82x6x drivers.

use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::gma::framebuffer::FramebufferConfig;
use fstart_driver_intel::gma::{FallbackMode, OutputConfig, Port};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};
use fstart_platform_intel::facts::PciSubsystemId;
use fstart_platform_intel::igd::{IgdDisplayPolicy, VbtSource};
use fstart_platform_intel::sandybridge::{
    EhciController, GpiRoute, LpcGenericIoDecode, Model206axConfig, PanelPort, PchFunction,
    PowerAfterG3, RootPort, SandybridgeBd82x6xConfig, SandybridgeBd82x6xPlatform,
    SandybridgeDevices, SandybridgeIgdConfig, SataConfig, SataSpeed, UsbPort, XhciPorts,
};

/// Which ThinkPad X230-series variant this build targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    X230,
    X230t,
    X230Edp,
    X230s,
}

pub const VARIANT: Variant = if cfg!(feature = "x230s") {
    Variant::X230s
} else if cfg!(feature = "x230_edp") {
    Variant::X230Edp
} else if cfg!(feature = "x230t") {
    Variant::X230t
} else {
    Variant::X230
};

pub const IS_X230S: bool = matches!(VARIANT, Variant::X230s);
pub const IS_X230_EDP: bool = matches!(VARIANT, Variant::X230Edp);

pub const BOARD_NAME: &str = match VARIANT {
    Variant::X230 => "lenovo-x230",
    Variant::X230t => "lenovo-x230t",
    Variant::X230Edp => "lenovo-x230-edp",
    Variant::X230s => "lenovo-x230s",
};

/// coreboot `MAINBOARD_PART_NUMBER`.
pub const PRODUCT_NAME: &str = match VARIANT {
    Variant::X230 | Variant::X230Edp => "ThinkPad X230",
    Variant::X230t => "ThinkPad X230t",
    Variant::X230s => "ThinkPad X230s",
};

pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-x230";

/// Inherited PCI subsystem device ID (coreboot `devicetree.cb` / `overridetree.cb`).
pub const SUBSYSTEM_DEVICE_ID: u16 = if IS_X230S { 0x2209 } else { 0x21fa };

const FLASH_SIZE: u32 = if IS_X230S { 0x100_0000 } else { 0xc0_0000 };
const BIOS_SIZE: u32 = if IS_X230S { 0xb0_0000 } else { 0x70_0000 };

/// Stock 12 MiB layout for X230/X230t/X230 eDP (coreboot `vboot-ro.fmd`,
/// `vboot-rwab.fmd`) or 16 MiB layout for X230s (`CBFS_SIZE = 0xB00000`):
/// descriptor, GbE, ME, then the BIOS region.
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
                size: BIOS_SIZE,
            }),
    )
};

const VBT: &str = match VARIANT {
    Variant::X230 | Variant::X230t => "data.vbt",
    Variant::X230Edp => "x230_edp.vbt",
    Variant::X230s => "x230s.vbt",
};

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::sandybridge::SandybridgeBd82x6x;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] = &[&crate::mainboard::EC];
    const CONFIG: &'static SandybridgeBd82x6xPlatform = &X230_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), FLASH_SIZE)
            .with_data_assets(&[VBT])
            .with_memory_cache()
            .with_variable_storage()
            .with_uefi_usb_on_demand();
}

/// EC SCI is GPIO1 (GPE 0x11); the EC wake GPI is GPIO13.
pub const EC_SCI_GPI: u8 = 1;
pub const EC_WAKE_GPI: u8 = 13;
/// WWAN card presence (devicetree `wwan_gpio_num`/`wwan_gpio_lvl`).
pub const WWAN_PRESENCE_GPIO: u8 = 70;
/// coreboot `DRAM_RESET_GATE_GPIO`.
pub const DRAM_RESET_GATE_GPIO: u8 = 10;

/// H8 EC transport, LPC windows and the AML surface (coreboot `devicetree.cb`,
/// `variants/x230s/overridetree.cb`, `Kconfig`, `acpi_tables.c`).
pub const X230_H8: fstart_driver_lenovo::h8::H8Config = {
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8BatteryThresholdBackend, H8Config, H8Resources},
    };
    H8Config {
        config: X230_H8_CONFIG,
        beep_masks: X230_H8_BEEPS,
        has_power_management_beeps: false,
        event_masks: X230_H8_EVENTS,
        has_bluetooth: true,
        has_wwan: true,
        // H8Illumination::Both clears CONFIG1 bit 2 on x230/x230t/x230_edp,
        // honoring coreboot's `config1_reserved_mask = 1 << 2`.
        has_thinklight: !IS_X230S,
        has_keyboard_backlight: true,
        has_primary_fn_keys: IS_X230S,
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        bat_info_extended: true,
        bat_charge_behaviour: matches!(VARIANT, Variant::X230),
        bat_thresholds: true,
        bat_threshold_backend: H8BatteryThresholdBackend::RegistersB0,
        has_power_meter: false,
        ps2_eisaids: ["PNP0303", "LEN0020"],
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x10 + EC_SCI_GPI,
            0x10 + EC_WAKE_GPI,
            "LEN0068",
        )
    }
};

/// Devicetree `config0..3`, beep masks and event masks of the H8.
pub const X230_H8_CONFIG: [u8; 4] = if IS_X230S {
    [0xa6, 0x05, 0xa0, 0xc4]
} else {
    [0xa6, 0x09, 0xa0, 0xe0]
};
pub const X230_H8_BEEPS: [u8; 2] = [0x00, 0x86];
pub const X230_H8_EVENTS: [u8; 16] = if IS_X230S {
    [
        0x00, 0x00, 0xff, 0xff, 0xd0, 0x3c, 0x00, 0x01, 0x7b, 0xff, 0x00, 0x00, 0xff, 0xff, 0x1d,
        0x00,
    ]
} else {
    [
        0x00, 0x00, 0xff, 0xff, 0xd0, 0xfc, 0x00, 0x01, 0x7b, 0xff, 0x01, 0x00, 0xff, 0xff, 0x0d,
        0x00,
    ]
};

pub static X230_PLATFORM: SandybridgeBd82x6xPlatform = {
    let mut cfg = SandybridgeBd82x6xConfig::new()
        .laptop()
        .pci_subsystem_ids(X230_SUBSYSTEM_IDS)
        .spd_addresses(if IS_X230S {
            [0x50, 0, 0, 0]
        } else {
            [0x50, 0, 0x51, 0]
        })
        // cmos.layout: gfx_uma_size defaults to 32M.
        .gfx_uma_mib(32)
        .northbridge_devices(SandybridgeDevices {
            peg10: false,
            peg11: false,
            peg12: false,
            peg60: false,
            igd: true,
            dev4: false,
            dev7: false,
        })
        .igd(X230_IGD)
        .cpu(X230_CPU)
        .gpi_routing({
            let mut routing = [GpiRoute::Disabled; 16];
            routing[EC_SCI_GPI as usize] = GpiRoute::Sci;
            routing[EC_WAKE_GPI as usize] = GpiRoute::Sci;
            routing
        })
        .alt_gp_smi_en(0)
        .lpc_generic_io([
            LpcGenericIoDecode {
                base: X230_H8.resources.auxiliary_base.raw(),
                size: fstart_driver_lenovo::h8::H8Resources::AUXILIARY_SIZE,
            },
            LpcGenericIoDecode {
                base: X230_H8.resources.pmh7().raw(),
                size: fstart_driver_lenovo::h8::H8Resources::PMH7_SIZE as u16,
            },
            // devicetree `gen4_dec`.
            LpcGenericIoDecode {
                base: 0x06a0,
                size: 0x10,
            },
        ])
        // x230: HDD bay, dock and mSATA; x230s: HDD bay and WWAN M.2 SATA; 6 Gb/s AHCI.
        .sata(SataConfig {
            interface_speed: Some(SataSpeed::Gen3),
            ..SataConfig::ahci(if IS_X230S { 0x03 } else { 0x07 })
        })
        // Do not enable xHCI Port 4 since WWAN USB is EHCI-only.
        .xhci_ports(XhciPorts {
            switchable: 0x7,
            superspeed_capable: 0x7,
        })
        .pcie_attached(RootPort::Rp0, &CARD_READER)
        .pcie_port_coalesce()
        .spi_vscc(0x2005, 0x2005)
        .usb_ports(if IS_X230S {
            X230S_USB_PORTS
        } else {
            X230_USB_PORTS
        })
        .serirq_continuous()
        .dram_reset_gate_gpio(DRAM_RESET_GATE_GPIO)
        // cmos.default: power_on_after_fail=Disable, nmi=Enable.
        .power_on_after_fail(PowerAfterG3::Off)
        .nmi(true)
        // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
        .ehci_debug_controller(EhciController::Ehci2);
    if IS_X230S {
        cfg = cfg
            .gpio_pins(x230s_gpio_pins())
            .disable([
                PchFunction::Mei2,
                PchFunction::Ider,
                PchFunction::Kt,
                PchFunction::PcieRootPort(RootPort::Rp2),
                PchFunction::PcieRootPort(RootPort::Rp3),
                PchFunction::PcieRootPort(RootPort::Rp4),
                PchFunction::PcieRootPort(RootPort::Rp5),
                PchFunction::PcieRootPort(RootPort::Rp6),
                PchFunction::PcieRootPort(RootPort::Rp7),
                PchFunction::PciBridge,
                PchFunction::Sata2,
            ])
            .hda_verb(0x10ec_0269, 0x17aa_2209, x230s_hda_pins(), [])
            .hda_verb(0x8086_2806, 0x8086_0101, x230s_hdmi_pins(), []);
    } else {
        cfg = cfg
            .gpio_pins(x230_gpio_pins())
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
            .pcie_hotplug(RootPort::Rp2)
            .pcie_attached(RootPort::Rp2, &EXPRESSCARD)
            .docking_supported()
            .hda_verb(0x10ec_0269, 0x17aa_21fa, x230_hda_pins(), X230_HDA_MISC)
            .hda_verb(0x8086_2806, 0x8086_0101, x230_hdmi_pins(), []);
    }
    cfg.build()
};

/// devicetree.cb: `smbios_slot_desc "7" "3" "ExpressCard Slot" "8"` on
/// PCIe root port 3 (index 2): PCMCIA/ExpressCard, short, PCIe x1, PME and hot-plug.
pub const EXPRESSCARD: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Slot(fstart_core::smbios::SystemSlot {
        designation: "ExpressCard Slot",
        slot_type: 0x07,
        data_bus_width: 0x08,
        length: 0x03,
        id: 0,
        characteristics: [0, 0x03],
    });

/// The Ricoh RCE822 card reader soldered behind PCIe root port 1 (index 0).
pub const CARD_READER: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Onboard(fstart_core::smbios::OnboardDevice {
        designation: "Card Reader",
        kind: fstart_core::smbios::OnboardType::Other,
    });

/// `devicetree.cb` `usb_port_config` (enabled, current index, over-current pin).
const X230_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(0, Some(0)), // P0 (left, fan side), OC 0
    UsbPort::new(0, Some(1)), // P1 (left touchpad side), OC 1
    UsbPort::new(1, Some(3)), // P2: dock, OC 3
    UsbPort::new(1, None),    // P3: wwan, no OC
    UsbPort::new(1, None),    // P4: Wacom tablet on X230t, otherwise empty
    UsbPort::new(1, None),    // P5: ExpressCard, no OC
    UsbPort::DISABLED,        // P6: Empty
    UsbPort::new(2, None),    // P7: dock, no OC
    UsbPort::DISABLED,        // P8: Empty
    UsbPort::new(2, Some(5)), // P9: Right (EHCI debug), OC 5
    UsbPort::new(1, None),    // P10: fingerprint reader, no OC
    UsbPort::new(1, None),    // P11: bluetooth, no OC
    UsbPort::new(1, None),    // P12: wlan, no OC
    UsbPort::new(1, None),    // P13: webcam, no OC
];

/// `variants/x230s/overridetree.cb` `usb_port_config`.
const X230S_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(3, Some(0)), // SSP1: Right
    UsbPort::new(3, Some(1)), // SSP2: Left, EHCI Debug
    UsbPort::DISABLED,        // SSP3
    UsbPort::new(3, None),    // B0P4: WWAN USB
    UsbPort::DISABLED,        // B0P5
    UsbPort::DISABLED,        // B0P6
    UsbPort::DISABLED,        // B0P7
    UsbPort::DISABLED,        // B0P8
    UsbPort::DISABLED,        // B1P1
    UsbPort::DISABLED,        // B1P2
    UsbPort::new(1, None),    // B1P3: Fingerprint Reader
    UsbPort::DISABLED,        // B1P4
    UsbPort::new(3, None),    // B1P5: WLAN USB
    UsbPort::new(1, None),    // B1P6: Camera
];

/// CPU configuration (`cmos.default`: `hyper_threading=Enable`).
const X230_CPU: Model206axConfig = {
    let mut cpu = Model206axConfig::new();
    cpu.hyper_threading = true;
    cpu
};

const X230_OUTPUTS: &[OutputConfig] = &[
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
];

const X230_EDP_OUTPUTS: &[OutputConfig] = &[
    OutputConfig {
        port: Port::DpC,
        enabled: true,
    },
    OutputConfig {
        port: Port::DpA,
        enabled: true,
    },
    OutputConfig {
        port: Port::DpB,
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
        port: Port::Vga,
        enabled: true,
    },
];

const X230S_OUTPUTS: &[OutputConfig] = &[
    OutputConfig {
        port: Port::DpA,
        enabled: true,
    },
    OutputConfig {
        port: Port::HdmiA,
        enabled: true,
    },
    OutputConfig {
        port: Port::Vga,
        enabled: true,
    },
    OutputConfig {
        port: Port::Edp,
        enabled: true,
    },
];

/// Devicetree GPU registers and the ports of coreboot's variant
/// `gma-mainboard.ads`, in probe order.
const X230_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    match VARIANT {
        Variant::X230 | Variant::X230t => {
            igd.dp_d_hotplug = 0x06;
            igd.panel_port = PanelPort::Lvds;
            igd.panel_power_cycle_delay = 6;
            igd.panel_power_up_delay = 100;
            igd.panel_power_down_delay = 100;
            igd.panel_backlight_on_delay = 2100;
            igd.panel_backlight_off_delay = 2100;
            igd.display = Some(IgdDisplayPolicy {
                outputs: X230_OUTPUTS,
                framebuffer: FramebufferConfig {
                    scaling: fstart_driver_intel::gma::scaler::ScalingPolicy::PreserveAspect,
                    ..FramebufferConfig::edid(FallbackMode {
                        width: 1366,
                        height: 768,
                        refresh_hz: 60,
                    })
                },
            });
        }
        Variant::X230Edp => {
            igd.dp_d_hotplug = 0x06;
            igd.panel_port = PanelPort::DpD;
            igd.panel_power_cycle_delay = 5;
            igd.panel_power_up_delay = 2000;
            igd.panel_power_down_delay = 100;
            igd.panel_backlight_on_delay = 1;
            igd.panel_backlight_off_delay = 1;
            igd.display = Some(IgdDisplayPolicy {
                outputs: X230_EDP_OUTPUTS,
                framebuffer: FramebufferConfig {
                    scaling: fstart_driver_intel::gma::scaler::ScalingPolicy::PreserveAspect,
                    ..FramebufferConfig::edid(FallbackMode {
                        width: 1920,
                        height: 1080,
                        refresh_hz: 60,
                    })
                },
            });
        }
        Variant::X230s => {
            igd.dp_b_hotplug = 4;
            igd.dp_c_hotplug = 4;
            igd.dp_d_hotplug = 4;
            igd.panel_port = PanelPort::DpA;
            igd.panel_power_cycle_delay = 6;
            igd.panel_power_up_delay = 2000;
            igd.panel_power_down_delay = 500;
            igd.panel_backlight_on_delay = 1;
            igd.panel_backlight_off_delay = 1;
            igd.display = Some(IgdDisplayPolicy {
                outputs: X230S_OUTPUTS,
                framebuffer: FramebufferConfig {
                    scaling: fstart_driver_intel::gma::scaler::ScalingPolicy::PreserveAspect,
                    ..FramebufferConfig::edid(FallbackMode {
                        width: 1366,
                        height: 768,
                        refresh_hz: 60,
                    })
                },
            });
        }
    }
    igd.cpu_backlight = 0x1155;
    igd.pch_backlight = 0x1155_1155;
    igd.vbt = VbtSource::ffs(VBT);
    igd
};

/// Devicetree `subsystemid 0x17aa 0x21fa inherit` (X230s: `0x2209`),
/// GbE `0x17aa 0x21f3`.
const X230_SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn lenovo(device: u8, function: u8, id: u16) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x17aa, id)
    }
    if IS_X230S {
        &[
            lenovo(0x00, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x02, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x14, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x16, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x19, 0, 0x21f3),
            lenovo(0x1a, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1b, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1c, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1c, 1, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1d, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 2, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 3, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 6, SUBSYSTEM_DEVICE_ID),
        ]
    } else {
        &[
            lenovo(0x00, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x02, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x14, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x16, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x19, 0, 0x21f3),
            lenovo(0x1a, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1b, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1c, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1c, 1, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1c, 2, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1d, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 0, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 2, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 3, SUBSYSTEM_DEVICE_ID),
            lenovo(0x1f, 6, SUBSYSTEM_DEVICE_ID),
        ]
    }
};

/// Coreboot `variants/x230/hda_verb.c`: Realtek ALC269VC pin defaults.
const fn x230_hda_pins() -> [hda::PinConfig; 14] {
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

/// Coreboot `variants/x230/hda_verb.c`: misc verbs, ALC coefficients, Vrefout,
/// D0 power state, then `pc_beep_verbs` (digital PC beep gain).
const X230_HDA_MISC: [u32; 17] = [
    0x0197_0804,
    0x0187_0803,
    0x0147_0740,
    0x0097_0640,
    0x0037_0680,
    0x0027_0680,
    0x0147_0c02,
    0x0157_0c02,
    0x0205_0008,
    0x0204_0700,
    0x0205_0018,
    0x0204_5184,
    0x0205_001c,
    0x0204_2800,
    0x0187_0724,
    0x0017_0500,
    0x0217_7a00,
];

/// Coreboot `variants/x230s/hda_verb.c`: Realtek ALC269 pin defaults.
const fn x230s_hda_pins() -> [hda::PinConfig; 10] {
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
        hda::pin_config(
            0x17,
            D::LineOut,
            K::Nc,
            L::External,
            G::NA,
            T::Unknown,
            C::Purple,
            0,
            0,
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
            0,
            3,
            0,
        ),
        hda::pin_not_connected(0x19, 0),
        hda::pin_not_connected(0x1a, 0),
        hda::pin_not_connected(0x1b, 0),
        hda::pin_config(
            0x1d,
            D::DeviceOther,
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

/// Coreboot `variants/x230/hda_verb.c`: Intel Panther Point HDMI codec (addr 3).
const fn x230_hdmi_pins() -> [hda::PinConfig; 3] {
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

/// Coreboot `variants/x230s/hda_verb.c`: Intel Panther Point HDMI codec (addr 3).
const fn x230s_hdmi_pins() -> [hda::PinConfig; 3] {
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
            K::Nc,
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
            K::Nc,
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

/// Coreboot `variants/x230/gpio.c`; unlisted pads keep native functions.
const fn x230_gpio_pins() -> [gpio::GpioPin; 44] {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(0),
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        input(6).inverted(),
        input(7),
        output(8, Level::Low),
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::Low),
        input(17),
        input(21),
        output(22, Level::High),
        output(24, Level::Low),
        input(27),
        output(28, Level::Low),
        output(29, Level::High),
        input(33),
        output(34, Level::Low),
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

/// Coreboot `variants/x230s/gpio.c`; unlisted pads keep native functions.
const fn x230s_gpio_pins() -> [gpio::GpioPin; 51] {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(0),
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        input(6).inverted(),
        input(7),
        output(8, Level::Low),
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::Low),
        input(16),
        input(17),
        input(19),
        input(21),
        output(22, Level::High),
        output(24, Level::Low).rsmrst(),
        input(26),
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
        input(44),
        input(45),
        input(47),
        input(48),
        input(49),
        input(50),
        output(51, Level::High),
        output(52, Level::High),
        output(53, Level::High),
        input(54),
        output(55, Level::High),
        input(56),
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
