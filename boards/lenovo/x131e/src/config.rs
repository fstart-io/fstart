//! Lenovo X131e board wiring (coreboot `mainboard/lenovo/x131e`); the
//! chipset mechanisms live in the Sandy Bridge and bd82x6x drivers.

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

/// The stock 12 MiB layout (coreboot `vboot-ro.fmd` / `vboot-rwab.fmd`):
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

pub const BOARD_NAME: &str = "lenovo-x131e";
pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-x131e";

const VBT: &str = "data.vbt";

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::sandybridge::SandybridgeBd82x6x;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] = &[&crate::mainboard::EC];
    const CONFIG: &'static SandybridgeBd82x6xPlatform = &X131E_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0xc0_0000)
            .with_data_assets(&[VBT])
            .with_memory_cache()
            .with_variable_storage()
            .with_uefi_usb_on_demand();
}

/// EC SCI is GPIO6 (`gpi6_routing = 2`, `THINKPAD_EC_GPE = 22`).
pub const EC_SCI_GPI: u8 = 6;

/// H8 EC transport, LPC windows and the AML surface (devicetree
/// `ec/lenovo/h8`, Kconfig `H8_HAS_BAT_INFO_EXTENDED`, `acpi_tables.c`).
///
/// The X131e does not select `EC_LENOVO_PMH7` and has no `0x15e0` LPC decode.
pub const X131E_H8: fstart_driver_lenovo::h8::H8Config = {
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8Config, H8Resources},
    };
    H8Config {
        config: X131E_H8_CONFIG,
        beep_masks: X131E_H8_BEEPS,
        has_power_management_beeps: false,
        event_masks: X131E_H8_EVENTS,
        has_bluetooth: true,
        has_wwan: true,
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        bat_info_extended: true,
        ps2_eisaids: ["MSF0001", "LEN0026"],
        ..H8Config::new(
            H8Resources::without_pmh7(EcPorts::new(0x62, 0x66), 0x1600),
            0x10 + EC_SCI_GPI,
            0x10 + EC_SCI_GPI,
            "IBM0068",
        )
    }
};

/// Devicetree `config0..3`, beep masks and event masks of the H8.
pub const X131E_H8_CONFIG: [u8; 4] = [0xa6, 0x04, 0xa0, 0x62];
/// Devicetree `beepmask0/1`.
pub const X131E_H8_BEEPS: [u8; 2] = [0x00, 0x87];
pub const X131E_H8_EVENTS: [u8; 16] = [0xff; 16];

pub static X131E_PLATFORM: SandybridgeBd82x6xPlatform = SandybridgeBd82x6xConfig::new()
    .laptop()
    .max_cpus(4)
    .pci_subsystem_ids(X131E_SUBSYSTEM_IDS)
    .spd_addresses([0x50, 0, 0x52, 0])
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
    .igd(X131E_IGD)
    .cpu(Model206axConfig::new())
    .gpio_pins(x131e_gpio_pins())
    .gpi_routing({
        let mut routing = [GpiRoute::Disabled; 16];
        routing[EC_SCI_GPI as usize] = GpiRoute::Sci;
        routing
    })
    .alt_gp_smi_en(0)
    .lpc_generic_io([
        // devicetree `gen1_dec`.
        LpcGenericIoDecode {
            base: X131E_H8.resources.auxiliary_base.raw(),
            size: fstart_driver_lenovo::h8::H8Resources::AUXILIARY_SIZE,
        },
        // devicetree `gen2_dec`.
        LpcGenericIoDecode {
            base: 0x0068,
            size: 0x08,
        },
        // devicetree `gen3_dec`.
        LpcGenericIoDecode {
            base: 0x0700,
            size: 0x10,
        },
        // devicetree `gen4_dec`.
        LpcGenericIoDecode {
            base: 0x06a0,
            size: 0x10,
        },
    ])
    // Ports 0 (2.5") and 1 (mSATA) at up to 6 Gb/s; cmos.default sata_mode=AHCI.
    .sata(SataConfig {
        interface_speed: Some(SataSpeed::Gen3),
        ..SataConfig::ahci(0x03)
    })
    .xhci_ports(XhciPorts {
        switchable: 0x3,
        superspeed_capable: 0x3,
    })
    // RP1, RP2 WLAN, RP3 card reader, RP6 Ethernet.
    .disable([
        PchFunction::Mei2,
        PchFunction::Ider,
        PchFunction::Kt,
        PchFunction::Gbe,
        PchFunction::PcieRootPort(RootPort::Rp3),
        PchFunction::PcieRootPort(RootPort::Rp4),
        PchFunction::PcieRootPort(RootPort::Rp6),
        PchFunction::PcieRootPort(RootPort::Rp7),
        PchFunction::PciBridge,
        PchFunction::Sata2,
        PchFunction::Thermal,
    ])
    .pcie_port_coalesce()
    .spi_vscc(0x2005, 0x2005)
    .usb_ports(X131E_USB_PORTS)
    .serirq_continuous()
    // cmos.default: power_on_after_fail=Disable, nmi=Enable.
    .power_on_after_fail(PowerAfterG3::Off)
    .nmi(true)
    // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
    .ehci_debug_controller(EhciController::Ehci2)
    .hda_verb(0x10ec_0269, 0x17aa_21fe, x131e_hda_pins(), X131E_HDA_MISC)
    .hda_verb(0x8086_2806, 0x8086_0101, hdmi_pins(), [])
    .build();

/// `devicetree.cb` `usb_port_config` (enabled, current index, over-current pin).
const X131E_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(1, Some(0)), // P0: USB 3.0 1 (OC0)
    UsbPort::new(1, Some(0)), // P1: USB 3.0 2 (OC0)
    UsbPort::DISABLED,        // P2
    UsbPort::new(1, None),    // P3: Camera (no OC)
    UsbPort::new(0, None),    // P4: WLAN (no OC)
    UsbPort::new(0, None),    // P5: WWAN (no OC)
    UsbPort::DISABLED,        // P6
    UsbPort::DISABLED,        // P7
    UsbPort::DISABLED,        // P8
    UsbPort::new(1, Some(4)), // P9: USB 2.0 (AUO4) (OC4)
    UsbPort::DISABLED,        // P10
    UsbPort::DISABLED,        // P11
    UsbPort::DISABLED,        // P12
    UsbPort::new(0, None),    // P13: Bluetooth (no OC)
];

/// Devicetree GPU registers and the ports of coreboot's `gma-mainboard.ads`,
/// in its probe order: HDMI1, Analog (VGA), LVDS.
const X131E_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    igd.dp_d_hotplug = 0x04;
    igd.panel_port = PanelPort::Lvds;
    igd.panel_power_cycle_delay = 4;
    igd.panel_power_up_delay = 100;
    igd.panel_power_down_delay = 100;
    igd.panel_backlight_on_delay = 3000;
    igd.panel_backlight_off_delay = 2000;
    igd.cpu_backlight = 0x1155;
    igd.pch_backlight = 0x1155_1155;
    igd.vbt = VbtSource::ffs(VBT);
    igd.display = Some(IgdDisplayPolicy {
        outputs: &[
            OutputConfig {
                port: Port::HdmiA,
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

/// Devicetree `subsystemid 0x17aa 0x21fe inherit`.
const X131E_SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn lenovo(device: u8, function: u8) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x17aa, 0x21fe)
    }
    &[
        lenovo(0x00, 0),
        lenovo(0x02, 0),
        lenovo(0x14, 0),
        lenovo(0x16, 0),
        lenovo(0x1a, 0),
        lenovo(0x1b, 0),
        lenovo(0x1c, 0),
        lenovo(0x1c, 1),
        lenovo(0x1c, 2),
        lenovo(0x1c, 3),
        lenovo(0x1d, 0),
        lenovo(0x1f, 0),
        lenovo(0x1f, 2),
        lenovo(0x1f, 3),
    ]
};

/// Coreboot x131e `hda_verb.c`: Realtek ALC269 pin defaults.
const fn x131e_hda_pins() -> [hda::PinConfig; 10] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        // NID 0x12: 0x90a60930 DMIC
        hda::pin_config(
            0x12,
            D::MicIn,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherDigital,
            C::ColorUnknown,
            9,
            3,
            0,
        ),
        // NID 0x14: 0x90170110 SPEAKER-OUT (Port-D)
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
        // NID 0x15: 0x0321101f HP-OUT (Port-A)
        hda::pin_config(
            0x15,
            D::HpOut,
            K::Jack,
            L::External,
            G::Left,
            T::StereoMono18,
            C::Black,
            0,
            1,
            15,
        ),
        // NID 0x17: 0x411111f0 MONO-OUT (Port-H)
        hda::pin_not_connected(0x17, 0),
        // NID 0x18: 0x03a11820 MIC1 (Port-B)
        hda::pin_config(
            0x18,
            D::MicIn,
            K::Jack,
            L::External,
            G::Left,
            T::StereoMono18,
            C::Black,
            8,
            2,
            0,
        ),
        // NID 0x19: 0x411111f0 MIC2 (Port-F)
        hda::pin_not_connected(0x19, 0),
        // NID 0x1a: 0x411111f0 LINE1 (Port-C)
        hda::pin_not_connected(0x1a, 0),
        // NID 0x1b: 0x411111f0 LINE2 (Port-E)
        hda::pin_not_connected(0x1b, 0),
        // NID 0x1d: 0x4016862d PC-BEEP
        hda::pin_config(
            0x1d,
            D::Speaker,
            K::Nc,
            L::External,
            G::NA,
            T::OtherDigital,
            C::Purple,
            6,
            2,
            13,
        ),
        // NID 0x1e: 0x411111f0 S/PDIF-OUT
        hda::pin_not_connected(0x1e, 0),
    ]
}

/// Coreboot x131e `hda_verb.c` `pc_beep_verbs`.
const X131E_HDA_MISC: [u32; 6] = [
    0x0017_0500,
    0x0147_0740,
    0x0147_0c02,
    0x0143_b01f,
    0x00c3_7100,
    0x00b3_7410,
];

/// Intel Panther Point HDMI codec (address 3) pin defaults.
const fn hdmi_pins() -> [hda::PinConfig; 3] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        // NID 0x05: 0x18560010 Digital Out at Int HDMI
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
        // NID 0x06: 0x58560020 Not Connected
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
        // NID 0x07: 0x58560030 Not Connected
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

/// Coreboot `x131e/gpio.c`; unlisted pads keep native functions.
const fn x131e_gpio_pins() -> [gpio::GpioPin; 49] {
    use gpio::{GpioLevel as Level, input, output};
    [
        output(0, Level::High),
        input(1).inverted(),
        output(2, Level::High),
        output(3, Level::High),
        output(4, Level::High),
        output(5, Level::High),
        input(6).inverted(),
        input(7),
        output(8, Level::Low),
        output(12, Level::Low),
        output(13, Level::Low),
        input(15),
        output(16, Level::High),
        output(17, Level::High),
        output(19, Level::Low),
        output(21, Level::Low),
        input(22),
        output(23, Level::Low),
        output(24, Level::High).rsmrst(),
        input(27),
        output(28, Level::High),
        output(29, Level::High),
        output(33, Level::Low),
        output(34, Level::High),
        output(35, Level::High),
        input(36),
        input(37),
        input(38),
        input(39),
        input(40),
        input(41),
        output(48, Level::Low),
        input(49),
        output(51, Level::High),
        output(53, Level::High),
        input(54),
        input(57),
        input(59),
        output(60, Level::High),
        output(61, Level::Low),
        output(64, Level::High),
        output(65, Level::Low),
        output(66, Level::High),
        input(67),
        input(68),
        output(69, Level::Low),
        output(70, Level::High),
        output(71, Level::High),
        output(72, Level::High),
    ]
}
