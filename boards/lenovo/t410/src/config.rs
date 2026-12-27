//! Lenovo T410 board wiring (coreboot `mainboard/lenovo/t410`); chipset
//! mechanisms remain in Ironlake/Ibex Peak.
use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::gma::framebuffer::FramebufferConfig;
use fstart_driver_intel::gma::{FallbackMode, OutputConfig, Port};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};
use fstart_platform_intel::facts::PciSubsystemId;
use fstart_platform_intel::igd::{IgdDisplayPolicy, VbtSource};
use fstart_platform_intel::ironlake::{
    EhciController, GpiRoute, IronlakeIbexPeakConfig, IronlakeIbexPeakPlatform, IronlakeIgdConfig,
    LpcGenericIoDecode, PanelPort, PchFunction, SataConfig, SataMode, UsbCurrent, UsbPort,
};

/// coreboot `vboot-rwa.fmd`: descriptor, GbE and ME below a 3 MiB BIOS
/// region (`MAINBOARD_USES_IFD_GBE_REGION`, `BOARD_ROMSIZE_KB_8192`).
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
                size: 0x4ed000,
            })
            .push(Region {
                kind: Kind::Bios,
                offset: 0x500000,
                size: 0x300000,
            }),
    )
};

pub const BOARD_NAME: &str = "lenovo-t410";
pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-t410";

const VBT: &str = "data.vbt";

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::ironlake::IronlakeIbexPeak;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] =
        &[&crate::mainboard::EC, &crate::mainboard::HYBRID_GRAPHICS];
    const CONFIG: &'static IronlakeIbexPeakPlatform = &T410_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0x800000)
            .with_data_assets(&[VBT])
            .with_memory_cache();
}

/// Hybrid graphics GPIOs (coreboot `t410/devicetree.cb`).
pub const DGPU_DETECT_GPIO: u8 = 21;
pub const PANEL_MUX_GPIO: u8 = 52;
pub const PANEL_INTEGRATED_HIGH: bool = true;
pub const BACKLIGHT_MUX_GPIO: u8 = 50;
pub const BACKLIGHT_INTEGRATED_HIGH: bool = false;
pub const DGPU_POWER_GPIO: u8 = 49;
pub const DGPU_POWER_OFF_HIGH: bool = false;

/// Ricoh RCE822 card reader behind PCIe port 5 (`00:1c.4`, coreboot
/// `t410/devicetree.cb`).
pub const RCE822_ROOT_PORT_FUNC: u8 = 4;
pub const RCE822_DISABLE_MASK: u8 = 0x87;
pub const RCE822_SD_WP_INVERTED: bool = true;
pub const RCE822_SUBSYSTEM_VENDOR: u16 = 0x17aa;
pub const RCE822_SUBSYSTEM_DEVICE: u16 = 0x2134;

/// H8 EC: transport, LPC windows and the AML surface. The EC SCI is GPIO1,
/// i.e. GPE 0x11 (coreboot `ec.h`: `THINKPAD_EC_GPE 17`, `GPE_EC_SCI 1`).
pub const T410_H8: fstart_driver_lenovo::h8::H8Config = {
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8BatteryThresholdBackend, H8Config, H8Resources},
    };
    H8Config {
        config: [0xa6, 0x05, 0xa0, 0xe0],
        beep_masks: [0xfe, 0x96],
        has_power_management_beeps: true,
        // event2..e; event 0/1/b/f are 0x00.
        event_masks: [
            0x00, 0x00, 0xff, 0xff, 0xf4, 0x3c, 0x87, 0x89, 0x7b, 0xff, 0x83, 0x00, 0xff, 0xff,
            0x2d, 0x00,
        ],
        // `t410/Kconfig` omits `H8_HAS_BDC_GPIO_DETECTION` and `devicetree.cb`
        // omits `bdc_gpio_num`/`bdc_gpio_lvl` (even though `gpio.c` labels
        // GPIO48 `-BDC_PRESENCE`).
        bdc_gpio_level: None,
        has_bluetooth: true,
        has_wwan: true,
        has_thinklight: true,
        second_thermal_zone: true,
        // coreboot `t410/acpi_tables.c` `mainboard_fill_gnvs()`.
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        thermal_status_levels: true,
        bat_info_extended: true,
        bat_thresholds: true,
        // `t410/acpi/ec.asl`: `H8_BAT_THRESHOLDS_BIT7`, `thinkpad_bat_thresholds_24.asl`.
        bat_threshold_backend: H8BatteryThresholdBackend::Registers24 { bit7: true },
        has_power_meter: true,
        // `t410/Kconfig`: `PS2K_EISAID`, `PS2M_EISAID`.
        ps2_eisaids: ["PNP0303", "LEN0015"],
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x11,
            0x10 + crate::ec::EC_WAKE_GPI,
            "IBM0068",
        )
    }
};

/// The devicetree's PMH7.
pub const T410_PMH7: fstart_driver_lenovo::pmh7::Pmh7Config =
    fstart_driver_lenovo::pmh7::Pmh7Config {
        backlight_enable: true,
        dock_event_enable: true,
    };

/// coreboot `DRAM_RESET_GATE_GPIO`.
pub const DRAM_RESET_GATE_GPIO: u8 = 10;

pub static T410_PLATFORM: IronlakeIbexPeakPlatform = IronlakeIbexPeakConfig::new()
    .laptop()
    .pci_subsystem_ids(T410_SUBSYSTEM_IDS)
    // coreboot `t410/Kconfig`: `MAX_CPUS = 8`.
    .max_cpus(8)
    // `romstage.c` `mainboard_get_spd_map()`.
    .spd_addresses([0x50, 0, 0x51, 0])
    // `cmos.layout` default: `gfx_uma_size = 0` (32 MiB).
    .gfx_uma_size(0)
    // `devicetree.cb`: PEG 01.0 on; bootblock hybrid graphics clears DEVEN
    // bits at runtime according to dGPU presence and `hybrid_graphics_mode`.
    .peg(true)
    .igd(T410_IGD)
    .gpio_pins(t410_gpio_pins())
    .gpi_routing({
        let mut routing = [GpiRoute::Disabled; 16];
        routing[1] = GpiRoute::Sci;
        routing[13] = GpiRoute::Sci;
        routing
    })
    .gpe0_en(0x2002_2046)
    .alt_gp_smi_en(0)
    .lpc_generic_io([
        LpcGenericIoDecode {
            base: T410_H8.resources.auxiliary_base.raw(),
            size: fstart_driver_lenovo::h8::H8Resources::AUXILIARY_SIZE,
        },
        LpcGenericIoDecode {
            base: T410_H8.resources.pmh7_base.raw(),
            size: fstart_driver_lenovo::h8::H8Resources::PMH7_SIZE as u16,
        },
        LpcGenericIoDecode {
            base: 0x1680,
            size: 0x20,
        },
        LpcGenericIoDecode {
            base: 0x68,
            size: 0x8,
        },
    ])
    // `cmos.default`: `sata_mode=AHCI`; `devicetree.cb`: ports 0 (HDD), 1 (ODD), 4 (eSATA).
    .sata(SataConfig {
        mode: SataMode::Ahci,
        ports: 0x13,
        interface_speed: 0,
    })
    .usb_ports(T410_USB_PORTS)
    .hda_verb(0x14f1_5069, 0x17aa_214c, t410_conexant_pins(), [0u32; 0])
    .hda_verb(0x8086_2804, 0x17aa_21b5, t410_hdmi_pins(), [0u32; 0])
    // `pcie_hotplug_map = { 0, 0, 0, 1, 0, 0, 0, 0 }`: ExpressCard on port 4 (00:1c.3).
    .pcie_hotplug(3)
    // `devicetree.cb`: 16.0 (MEI), 16.2 (IDE/SATA), 1c.0..4 on; 1c.5..7 off.
    .disable([
        PchFunction::Mei2,
        PchFunction::Kt,
        PchFunction::PcieRootPort(5),
        PchFunction::PcieRootPort(6),
        PchFunction::PcieRootPort(7),
        PchFunction::Sata2,
    ])
    .docking_supported()
    // `cmos.default`: `power_on_after_fail=Disable`, `nmi=Enable`.
    .power_on_after_fail(0)
    .nmi(true)
    .dram_reset_gate_gpio(DRAM_RESET_GATE_GPIO)
    // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
    .ehci_debug_controller(EhciController::Ehci2)
    .build();

/// Devicetree IGD registers and `gma-mainboard.ads` ports (`DP2`, `HDMI2`,
/// `Analog`, `LVDS`).
const T410_IGD: IronlakeIgdConfig = IronlakeIgdConfig {
    dp_d_hotplug: 0x06,
    panel_port: PanelPort::Lvds,
    panel_power_cycle_delay: 1,
    panel_power_up_delay: 1,
    panel_power_down_delay: 600,
    panel_backlight_on_delay: 0,
    panel_backlight_off_delay: 0,
    cpu_backlight: 0x58d,
    pch_backlight: 0x061a_061a,
    vbt: VbtSource::ffs(VBT),
    display: Some(IgdDisplayPolicy {
        outputs: &[
            OutputConfig {
                port: Port::DpB,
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
            OutputConfig {
                port: Port::Lvds,
                enabled: true,
            },
        ],
        framebuffer: FramebufferConfig {
            scaling: fstart_driver_intel::gma::scaler::ScalingPolicy::PreserveAspect,
            ..FramebufferConfig::edid(FallbackMode {
                width: 1280,
                height: 800,
                refresh_hz: 60,
            })
        },
    }),
    ..IronlakeIgdConfig::new()
};

/// `romstage.c` `mainboard_usb_ports`.
const T410_USB_PORTS: [UsbPort; 14] = {
    use UsbCurrent::{I14B, I55F, I74B, I557};
    [
        UsbPort::new(I557, 0),
        UsbPort::new(I55F, 1),
        UsbPort::new(I74B, 3),
        UsbPort::new(I14B, 3),
        UsbPort::new(I14B, 3),
        UsbPort::new(I74B, 3),
        UsbPort::new(I74B, 3),
        UsbPort::new(I74B, 3),
        UsbPort::new(I55F, 4),
        UsbPort::new(I55F, 5),
        UsbPort::new(I74B, 7),
        UsbPort::new(I74B, 7),
        UsbPort::new(I557, 7),
        UsbPort::new(I55F, 7),
    ]
};

/// Devicetree `subsystemid` entries (Ricoh `00.0` behind `1c.4` is set in
/// [`crate::mainboard::init_devices`]).
const T410_SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn lenovo(device: u8, function: u8, id: u16) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x17aa, id)
    }
    &[
        lenovo(0x00, 0, 0x2193),
        lenovo(0x02, 0, 0x215a),
        lenovo(0x16, 0, 0x215f),
        lenovo(0x16, 2, 0x2161),
        lenovo(0x19, 0, 0x2153),
        lenovo(0x1a, 0, 0x2163),
        lenovo(0x1b, 0, 0x215e),
        lenovo(0x1c, 4, 0x2133),
        lenovo(0x1d, 0, 0x2163),
        lenovo(0x1f, 0, 0x2166),
        lenovo(0x1f, 2, 0x2168),
        lenovo(0x1f, 3, 0x2167),
        lenovo(0x1f, 6, 0x2190),
    ]
};

/// `hda_verb.c`: Conexant CX20585.
const fn t410_conexant_pins() -> [hda::PinConfig; 10] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        // Headphone jack (`0x042110f0`).
        hda::pin_config(
            0x19,
            D::HpOut,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Black,
            0,
            15,
            0,
        ),
        // Dock mic jack (`0x61a190f0`).
        hda::pin_config(
            0x1a,
            D::MicIn,
            K::Nc,
            L::SeparateChassis,
            G::Rear,
            T::StereoMono18,
            C::Pink,
            0,
            15,
            0,
        ),
        // Mic jack (`0x04a110f0`).
        hda::pin_config(
            0x1b,
            D::MicIn,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Black,
            0,
            15,
            0,
        ),
        // Dock headphone jack (`0x612140f0`).
        hda::pin_config(
            0x1c,
            D::HpOut,
            K::Nc,
            L::SeparateChassis,
            G::Rear,
            T::StereoMono18,
            C::Green,
            0,
            15,
            0,
        ),
        unused(0x1d),
        unused(0x1e),
        // Internal speaker (`0x901701f0`).
        hda::pin_config(
            0x1f,
            D::Speaker,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherAnalog,
            C::ColorUnknown,
            1,
            15,
            0,
        ),
        unused(0x20),
        unused(0x22),
        // Internal mic (`0x90a601f0`).
        hda::pin_config(
            0x23,
            D::MicIn,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherDigital,
            C::ColorUnknown,
            1,
            15,
            0,
        ),
    ]
}

/// Conexant's unused pins: `0x40f001f0`.
const fn unused(nid: u8) -> hda::PinConfig {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    hda::pin_config(
        nid,
        D::DeviceOther,
        K::Nc,
        L::External,
        G::NA,
        T::Unknown,
        C::ColorUnknown,
        1,
        15,
        0,
    )
}

/// `hda_verb.c`: Intel Ibex Peak HDMI codec (`0x80862804`).
const fn t410_hdmi_pins() -> [hda::PinConfig; 3] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    const fn display(nid: u8, group: u8) -> hda::PinConfig {
        hda::pin_config(
            nid,
            D::DigitalOtherOut,
            K::Jack,
            L::Internal,
            G::Special8,
            T::OtherDigital,
            C::ColorUnknown,
            0,
            group,
            0,
        )
    }
    [display(0x04, 1), display(0x05, 2), display(0x06, 3)]
}

/// `gpio.c`: the pads in GPIO mode; unlisted pads keep their native function.
const fn t410_gpio_pins() -> [gpio::GpioPin; 34] {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(0).inverted(),
        input(1).inverted(),
        input(2),
        // DOCK0..2.
        input(3),
        input(4),
        input(5),
        input(6),
        // -SC_DTCT.
        input(7),
        output(8, Level::High),
        // DRAM_RESET_GATE_GPIO: high keeps the DIMM reset ungated.
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::High),
        // -1394_DTCT.
        input(16),
        // DGFX_PWRGD.
        input(17),
        // Hybrid graphics dGPU detect.
        input(21),
        output(22, Level::Low),
        output(24, Level::High).rsmrst(),
        output(27, Level::High),
        output(28, Level::High),
        output(29, Level::High),
        output(30, Level::High).rsmrst(),
        // PLANARID0..3.
        input(36),
        input(37),
        input(38),
        input(39),
        // -MDC_KILL.
        output(41, Level::High),
        // SMB_3B_EN.
        output(42, Level::High),
        // -BDC_PRESENCE.
        input(48),
        // GFX_PWR_EN_D.
        output(49, Level::Low),
        // BKLT_CTRL_SEL.
        output(50, Level::Low),
        // DISCRETE_ENABLE.
        output(52, Level::Low),
        output(53, Level::High),
        // DDC_MUX_SEL.
        output(54, Level::High),
        // -DEBUGCARD.
        input(57),
    ]
}
