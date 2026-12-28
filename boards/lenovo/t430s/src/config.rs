//! Lenovo ThinkPad T430s / T431s board wiring (coreboot
//! `mainboard/lenovo/t430s`, variants `t430s` and `t431s`); the chipset
//! mechanisms live in the Sandy Bridge and bd82x6x drivers.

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
    EhciController, GpiRoute, LpcGenericIoDecode, PanelPort, PchFunction, PowerAfterG3, RootPort,
    SandybridgeBd82x6xConfig, SandybridgeBd82x6xPlatform, SandybridgeDevices, SandybridgeIgdConfig,
    SataConfig, SataSpeed, UsbPort, XhciPorts,
};

/// 16 MiB IFD layout matching coreboot `Kconfig` (`BOARD_ROMSIZE_KB_16384`,
/// `CBFS_SIZE = 0xB00000`): descriptor, GbE, ME, then the 11 MiB BIOS region.
/// Note: coreboot's `vboot-ro.fmd`/`vboot-rwab.fmd` still carry stale 12 MiB
/// sizes (`FLASH 0xc00000`, `SI_BIOS 0x700000`).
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
                size: 0xb00000,
            }),
    )
};

pub const BOARD_NAME: &str = if cfg!(feature = "t431s") {
    "lenovo-t431s"
} else {
    "lenovo-t430s"
};
pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-t430s";

pub(crate) const PRODUCT_NAME: &str = if cfg!(feature = "t431s") {
    "ThinkPad T431s"
} else {
    "ThinkPad T430s"
};

const VBT: &str = if cfg!(feature = "t431s") {
    "t431s.vbt"
} else {
    "t430s.vbt"
};

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::sandybridge::SandybridgeBd82x6x;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] = &[&crate::mainboard::EC];
    const CONFIG: &'static SandybridgeBd82x6xPlatform = &T430S_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0x100_0000)
            .with_data_assets(&[VBT])
            .with_memory_cache()
            .with_variable_storage()
            .with_uefi_usb_on_demand();
}

/// EC SCI is GPIO1 (GPE 0x11); the EC wake GPI is GPIO13 (GPE 0x1d).
pub const EC_SCI_GPI: u8 = 1;
pub const EC_WAKE_GPI: u8 = 13;
/// Bluetooth daughter-card detect pin on T430s (`bdc_gpio_num` = 54, active low).
#[cfg(not(feature = "t431s"))]
pub const BDC_DETECT_GPIO: u8 = 54;
/// coreboot `DRAM_RESET_GATE_GPIO`.
pub const DRAM_RESET_GATE_GPIO: u8 = 10;

/// H8 EC transport, LPC windows and the AML surface (devicetree
/// `ec/lenovo/h8`, `overridetree.cb`, Kconfig `H8_HAS_*`, `mainboard_fill_gnvs`).
pub const T430S_H8: fstart_driver_lenovo::h8::H8Config = {
    use embedded_hal::digital::PinState;
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8BatteryThresholdBackend, H8Config, H8Resources},
    };
    H8Config {
        config: T430S_H8_CONFIG,
        beep_masks: T430S_H8_BEEPS,
        has_power_management_beeps: false,
        event_masks: T430S_H8_EVENTS,
        bdc_gpio_level: if cfg!(feature = "t431s") {
            None
        } else {
            Some(PinState::Low)
        },
        has_bluetooth: true,
        has_wwan: true,
        has_thinklight: !cfg!(feature = "t431s"),
        has_keyboard_backlight: true,
        has_primary_fn_keys: cfg!(feature = "t431s"),
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        thermal_status_levels: true,
        bat_info_extended: true,
        bat_thresholds: true,
        bat_threshold_backend: H8BatteryThresholdBackend::RegistersB0,
        ps2_eisaids: ["PNP0303", "LEN0015"],
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x10 + EC_SCI_GPI,
            0x10 + EC_WAKE_GPI,
            "IBM0068",
        )
    }
};

/// Devicetree `config0..3` (T431s `overridetree.cb` overrides 0, 1 and 3).
#[cfg(not(feature = "t431s"))]
pub const T430S_H8_CONFIG: [u8; 4] = [0xa7, 0x05, 0xa0, 0xe2];
#[cfg(feature = "t431s")]
pub const T430S_H8_CONFIG: [u8; 4] = [0xa6, 0x09, 0xa0, 0xc0];

/// Devicetree `beepmask0/1`.
pub const T430S_H8_BEEPS: [u8; 2] = [0x00, 0x86];

/// Devicetree `event0_enable`..`eventf_enable` (T431s overrides `evente_enable`).
pub const T430S_H8_EVENTS: [u8; 16] = [
    0x00,
    0x00,
    0xff,
    0xff,
    0xd0,
    0x3c,
    0x00,
    0x01,
    0x7b,
    0xff,
    0x00,
    0x00,
    0xff,
    0xff,
    if cfg!(feature = "t431s") { 0x1d } else { 0x0d },
    0x00,
];

/// Base Panther Point / Ivy Bridge configuration shared by T430s and T431s.
const fn common_platform() -> SandybridgeBd82x6xConfig {
    SandybridgeBd82x6xConfig::new()
        .laptop()
        .pci_subsystem_ids(T430S_SUBSYSTEM_IDS)
        // cmos.layout: gfx_uma_size defaults to 32M.
        .gfx_uma_mib(32)
        // T430s has optional PEG10 dGPU controlled by PMH7/enable_dual_graphics
        // (default Disable); T431s disables peg10. fstart has no option for it
        // yet, so PEG10 stays off on both and `early_init` powers the dGPU off.
        .northbridge_devices(SandybridgeDevices {
            peg10: false,
            peg11: false,
            peg12: false,
            peg60: false,
            igd: true,
            dev4: false,
            dev7: false,
        })
        .igd(T430S_IGD)
        .gpi_routing({
            let mut routing = [GpiRoute::Disabled; 16];
            routing[EC_SCI_GPI as usize] = GpiRoute::Sci;
            routing[EC_WAKE_GPI as usize] = GpiRoute::Sci;
            routing
        })
        .alt_gp_smi_en(0)
        .lpc_generic_io([
            LpcGenericIoDecode {
                base: T430S_H8.resources.auxiliary_base.raw(),
                size: fstart_driver_lenovo::h8::H8Resources::AUXILIARY_SIZE,
            },
            LpcGenericIoDecode {
                base: T430S_H8.resources.pmh7().raw(),
                size: fstart_driver_lenovo::h8::H8Resources::PMH7_SIZE as u16,
            },
            // devicetree `gen4_dec`.
            LpcGenericIoDecode {
                base: 0x06a0,
                size: 0x10,
            },
        ])
        // Wire port 4 (WWAN USB) to EHCI as it lacks SuperSpeed components.
        .xhci_ports(XhciPorts {
            switchable: 0x7,
            superspeed_capable: 0xf,
        })
        .pcie_port_coalesce()
        .spi_vscc(0x2005, 0x2005)
        .usb_ports(T430S_USB_PORTS)
        .serirq_continuous()
        .dram_reset_gate_gpio(DRAM_RESET_GATE_GPIO)
        // cmos.default: power_on_after_fail=Disable, nmi=Enable.
        .power_on_after_fail(PowerAfterG3::Off)
        .nmi(true)
        .docking_supported()
        // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
        .ehci_debug_controller(EhciController::Ehci2)
        .hda_verb(0x8086_2806, 0x8086_0101, hdmi_pins(), [])
}

#[cfg(not(feature = "t431s"))]
pub static T430S_PLATFORM: SandybridgeBd82x6xPlatform = common_platform()
    .spd_addresses([0x50, 0, 0x51, 0])
    .gpio_pins(t430s_gpio_pins())
    // HDD bay (0), ODD bay (1), mSATA (2) and dock (4) at up to 6 Gb/s.
    .sata(SataConfig {
        interface_speed: Some(SataSpeed::Gen3),
        ..SataConfig::ahci(0x17)
    })
    // RP2 WLAN, RP3 ExpressCard (hot-plug), RP5 Thunderbolt (hot-plug).
    .disable([
        PchFunction::Mei2,
        PchFunction::Ider,
        PchFunction::Kt,
        PchFunction::PcieRootPort(RootPort::Rp0),
        PchFunction::PcieRootPort(RootPort::Rp3),
        PchFunction::PcieRootPort(RootPort::Rp5),
        PchFunction::PcieRootPort(RootPort::Rp6),
        PchFunction::PcieRootPort(RootPort::Rp7),
        PchFunction::PciBridge,
        PchFunction::Sata2,
    ])
    .pcie_hotplug(RootPort::Rp2)
    .pcie_hotplug(RootPort::Rp4)
    .pcie_attached(RootPort::Rp2, &EXPRESSCARD)
    .hda_verb(0x10ec_0269, 0x17aa_21fb, t430s_hda_pins(), T430S_HDA_MISC)
    .build();

#[cfg(feature = "t431s")]
pub static T430S_PLATFORM: SandybridgeBd82x6xPlatform = common_platform()
    // GAP: coreboot maps ch0 slot0 to `SPD_MEMORY_DOWN` (samsung_4gb.spd.hex),
    // but driver-intel's sandybridge raminit only reads SMBus SPDs today.
    .spd_addresses([0, 0, 0x51, 0])
    .gpio_pins(t431s_gpio_pins())
    // HDD bay (0), WWAN M.2 SATA (1) and dock (4) at up to 6 Gb/s.
    .sata(SataConfig {
        interface_speed: Some(SataSpeed::Gen3),
        ..SataConfig::ahci(0x13)
    })
    // RP1 Ricoh RCE822 card reader, RP2 WLAN; no ExpressCard/Thunderbolt/thermal.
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
        PchFunction::Thermal,
    ])
    .pcie_attached(RootPort::Rp0, &CARD_READER)
    .hda_verb(0x10ec_0269, 0x17aa_2208, t431s_hda_pins(), [])
    .build();

/// devicetree.cb: `smbios_slot_desc "7" "3" "ExpressCard Slot" "8"` on
/// PCIe root port 3 (index 2): ExpressCard, short, PCIe x1, PME and hot-plug.
#[cfg(not(feature = "t431s"))]
pub const EXPRESSCARD: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Slot(fstart_core::smbios::SystemSlot {
        designation: "ExpressCard Slot",
        slot_type: 0x07,
        data_bus_width: 0x08,
        length: 0x03,
        id: 0,
        characteristics: [0, 0x03],
    });

/// The Ricoh RCE822 card reader soldered behind PCIe root port 1 on T431s.
#[cfg(feature = "t431s")]
pub const CARD_READER: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Onboard(fstart_core::smbios::OnboardDevice {
        designation: "Card Reader",
        kind: fstart_core::smbios::OnboardType::Other,
    });

/// `variants/t430s/overridetree.cb` `usb_port_config`.
#[cfg(not(feature = "t431s"))]
const T430S_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(0, Some(0)), // P0: OC 0
    UsbPort::new(1, Some(1)), // P1: EHCI debug, OC 1
    UsbPort::new(1, Some(3)), // P2: OC 3
    UsbPort::new(0, None),    // P3: no OC
    UsbPort::new(2, None),    // P4: WWAN USB, no OC
    UsbPort::new(1, None),    // P5: no OC
    UsbPort::new(1, None),    // P6: no OC
    UsbPort::DISABLED,        // P7: empty
    UsbPort::new(1, None),    // P8: smart card reader
    UsbPort::new(0, Some(5)), // P9: EHCI debug, OC 5
    UsbPort::new(0, None),    // P10: fingerprint reader
    UsbPort::new(1, None),    // P11: bluetooth
    UsbPort::DISABLED,        // P12: WLAN
    UsbPort::new(1, None),    // P13: camera
];

/// `variants/t431s/overridetree.cb` `usb_port_config`.
#[cfg(feature = "t431s")]
const T430S_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(0, Some(0)), // SSP1: right
    UsbPort::new(0, Some(1)), // SSP2: left, EHCI debug
    UsbPort::new(1, Some(3)), // SSP3: dock USB3
    UsbPort::new(1, None),    // B0P4: WWAN USB
    UsbPort::new(1, Some(2)), // B0P5: dock USB2
    UsbPort::DISABLED,        // B0P6
    UsbPort::DISABLED,        // B0P7
    UsbPort::new(2, None),    // B0P8: unknown
    UsbPort::new(0, None),    // B1P1: smart card reader
    UsbPort::DISABLED,        // B1P2
    UsbPort::new(1, None),    // B1P3: fingerprint reader
    UsbPort::DISABLED,        // B1P4
    UsbPort::new(1, None),    // B1P5: WLAN USB
    UsbPort::new(1, None),    // B1P6: camera
];

/// Devicetree GPU registers and `variants/t430s/gma-mainboard.ads`.
#[cfg(not(feature = "t431s"))]
const T430S_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    igd.dp_d_hotplug = 0x06;
    igd.panel_port = PanelPort::Lvds;
    igd.panel_power_cycle_delay = 6;
    igd.panel_power_up_delay = 100;
    igd.panel_power_down_delay = 100;
    igd.panel_backlight_on_delay = 2100;
    igd.panel_backlight_off_delay = 2100;
    igd.cpu_backlight = 0x1155;
    igd.pch_backlight = 0x1155_1155;
    igd.vbt = VbtSource::ffs(VBT);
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
                width: 1600,
                height: 900,
                refresh_hz: 60,
            })
        },
    });
    igd
};

/// `variants/t431s/overridetree.cb` GPU overrides and `gma-mainboard.ads`.
#[cfg(feature = "t431s")]
const T430S_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    igd.dp_b_hotplug = 4;
    igd.dp_c_hotplug = 4;
    igd.dp_d_hotplug = 4;
    igd.panel_port = PanelPort::DpA;
    igd.panel_power_cycle_delay = 6;
    igd.panel_power_up_delay = 2000;
    igd.panel_power_down_delay = 500;
    igd.panel_backlight_on_delay = 1;
    igd.panel_backlight_off_delay = 1;
    igd.cpu_backlight = 0x03d2;
    igd.pch_backlight = 0x1155_1155;
    igd.vbt = VbtSource::ffs(VBT);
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
                port: Port::Edp,
                enabled: true,
            },
        ],
        framebuffer: FramebufferConfig {
            scaling: fstart_driver_intel::gma::scaler::ScalingPolicy::PreserveAspect,
            ..FramebufferConfig::edid(FallbackMode {
                width: 1600,
                height: 900,
                refresh_hz: 60,
            })
        },
    });
    igd
};

const fn lenovo_subid(device: u8, function: u8, id: u16) -> PciSubsystemId {
    PciSubsystemId::new(device, function, 0x17aa, id)
}

/// Devicetree `subsystemid 0x17aa 0x21fb inherit`, GbE `0x21f3`.
#[cfg(not(feature = "t431s"))]
const T430S_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo_subid(0x00, 0, 0x21fb),
    lenovo_subid(0x02, 0, 0x21fb),
    lenovo_subid(0x14, 0, 0x21fb),
    lenovo_subid(0x16, 0, 0x21fb),
    lenovo_subid(0x19, 0, 0x21f3),
    lenovo_subid(0x1a, 0, 0x21fb),
    lenovo_subid(0x1b, 0, 0x21fb),
    lenovo_subid(0x1c, 0, 0x21fb),
    lenovo_subid(0x1c, 1, 0x21fb),
    lenovo_subid(0x1c, 2, 0x21fb),
    lenovo_subid(0x1d, 0, 0x21fb),
    lenovo_subid(0x1f, 0, 0x21fb),
    lenovo_subid(0x1f, 2, 0x21fb),
    lenovo_subid(0x1f, 3, 0x21fb),
    lenovo_subid(0x1f, 6, 0x21fb),
];

/// `variants/t431s/overridetree.cb`: `subsystemid 0x17aa 0x2208 inherit`, GbE
/// keeps `0x21f3` from `devicetree.cb`.
#[cfg(feature = "t431s")]
const T430S_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo_subid(0x00, 0, 0x2208),
    lenovo_subid(0x02, 0, 0x2208),
    lenovo_subid(0x14, 0, 0x2208),
    lenovo_subid(0x16, 0, 0x2208),
    lenovo_subid(0x19, 0, 0x21f3),
    lenovo_subid(0x1a, 0, 0x2208),
    lenovo_subid(0x1b, 0, 0x2208),
    lenovo_subid(0x1c, 0, 0x2208),
    lenovo_subid(0x1c, 1, 0x2208),
    lenovo_subid(0x1d, 0, 0x2208),
    lenovo_subid(0x1f, 0, 0x2208),
    lenovo_subid(0x1f, 2, 0x2208),
    lenovo_subid(0x1f, 3, 0x2208),
];

/// Coreboot `variants/t430s/hda_verb.c`: Realtek ALC269VC pin defaults.
#[cfg(not(feature = "t431s"))]
const fn t430s_hda_pins() -> [hda::PinConfig; 15] {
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

/// Coreboot `variants/t430s/hda_verb.c`: extra codec verbs (Vref, pin
/// controls, combo jack sense) followed by `pc_beep_verbs`.
#[cfg(not(feature = "t431s"))]
const T430S_HDA_MISC: [u32; 13] = [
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

/// Coreboot `variants/t431s/hda_verb.c`: Realtek ALC269 pin defaults.
#[cfg(feature = "t431s")]
const fn t431s_hda_pins() -> [hda::PinConfig; 10] {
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

/// Coreboot `variants/t430s/gpio.c`; unlisted pads keep native functions.
#[cfg(not(feature = "t431s"))]
const fn t430s_gpio_pins() -> [gpio::GpioPin; 44] {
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
        output(8, Level::High),
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::High),
        input(17),
        input(21),
        output(22, Level::Low),
        output(24, Level::Low).rsmrst(),
        output(27, Level::High),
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

/// Coreboot `variants/t431s/gpio.c`; unlisted pads keep native functions.
#[cfg(feature = "t431s")]
const fn t431s_gpio_pins() -> [gpio::GpioPin; 37] {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(1).inverted(),
        output(3, Level::High),
        input(4),
        output(5, Level::Low),
        input(8),
        output(10, Level::High),
        input(13).inverted(),
        input(15),
        input(21),
        output(24, Level::High).rsmrst(),
        input(26),
        input(27),
        output(28, Level::Low),
        output(29, Level::High),
        input(31),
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
        input(56),
        input(57),
        input(64),
        input(65),
        input(66),
        input(67),
        input(69),
        input(70),
        input(71),
    ]
}
