//! Lenovo X200/X301 board wiring; chipset mechanisms remain in GM45/ICH9.
use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::gma::framebuffer::FramebufferConfig;
use fstart_driver_intel::gma::{FallbackMode, OutputConfig, Port};
use fstart_driver_intel::southbridge::pirq::{PinRoute, Pirq};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};
use fstart_platform_intel::facts::PciSubsystemId;
use fstart_platform_intel::gm45::{
    BacklightPwm, CState, Core2Cstates, EhciController, Gm45Ich9Config, Gm45Ich9Platform,
    Gm45IgdConfig, GpiRoute, LpcFixedIoDecode, LpcFloppyDecode, LpcGenericIoDecode,
    LpcParallelDecode, LpcSerialDecode, PciePowerLimit, SataConfig, SataMode, UsbConfig,
};
use fstart_platform_intel::igd::{IgdDisplayPolicy, VbtSource};

/// Verified from Lenovo's 6D BIOS stock update: `bcpvpd` unpacked FL1
/// followed by `ifdtool -d`. This is NOT the 7X/4 MiB
/// X200 layout and does not bundle vendor descriptor, ME, GbE or PDR bytes.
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
                kind: Kind::Me,
                offset: 0x1000,
                size: 0x5f5000,
            })
            .push(Region {
                kind: Kind::Gbe,
                offset: 0x5f6000,
                size: 0x2000,
            })
            .push(Region {
                kind: Kind::Pdr,
                offset: 0x5f8000,
                size: 0x8000,
            })
            .push(Region {
                kind: Kind::Bios,
                offset: 0x600000,
                size: 0x200000,
            }),
    )
};

pub const IS_X301: bool = cfg!(feature = "x301");
pub const BOARD_NAME: &str = if IS_X301 {
    "lenovo-x301"
} else {
    "lenovo-x200"
};
pub const PRODUCT_NAME: &str = if IS_X301 {
    "ThinkPad X301"
} else {
    "ThinkPad X200"
};
pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-x200";

const LED_VBT: &str = "data_led.vbt";
const CCFL_VBT: &str = "data_ccfl.vbt";
impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::gm45::Gm45Ich9;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] = &[&crate::mainboard::EC];
    const CONFIG: &'static Gm45Ich9Platform = &X200_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0x800000)
            .with_data_assets(&[LED_VBT, CCFL_VBT])
            .with_memory_cache()
            .with_variable_storage();
}

/// Coreboot `variants/x200/overridetree.cb`: root port 4 (00:1c.3)
/// carries `smbios_slot_desc "7" "3" "ExpressCard Slot" "8"`.
/// PC Card/ExpressCard, short, PCIe x1; PME and hot-plug are supported.
pub const EXPRESSCARD: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Slot(fstart_core::smbios::SystemSlot {
        designation: "ExpressCard Slot",
        slot_type: 0x07,
        data_bus_width: 0x08,
        length: 0x03,
        id: 0,
        characteristics: [0, 0x03],
    });
/// SMBus mux (GPIO42): high reaches the SPDs, low the identity EEPROM. The
/// GPIO table starts on the SPDs; coreboot's `mb_post_raminit_setup()`
/// switches to the EEPROM after raminit.
pub const X200_SMBUS_MUX: u8 = 42;

/// The devicetree's PMH7. coreboot's X200 devicetree leaves the dock event
/// off; this board enables it.
pub const X200_PMH7: fstart_driver_lenovo::pmh7::Pmh7Config =
    fstart_driver_lenovo::pmh7::Pmh7Config {
        backlight_enable: true,
        dock_event_enable: !IS_X301,
    };

/// H8 EC: transport, LPC windows and the AML surface. The EC SCI is ICH9
/// GPIO1, i.e. GPE 0x11.
pub const X200_H8: fstart_driver_lenovo::h8::H8Config = {
    use embedded_hal::digital::PinState;
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8BatteryThresholdBackend, H8Config, H8Resources},
    };
    H8Config {
        // `config1` is 0x05 on the X60, X61 and X201.
        config: [0xa6, 0x04, 0xa0, 0x01],
        beep_masks: [0xfe, 0x96],
        has_power_management_beeps: true,
        // event2..d; event 0/1 and e/f stay off.
        event_masks: [
            0x00, 0x00, 0xff, 0xff, 0xf4, 0x3c, 0x80, 0x01, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x00, 0x00,
        ],
        // `bdc_gpio_num` 7, see [`crate::ec::BDC_PRESENCE_GPIO`].
        bdc_gpio_level: if IS_X301 { None } else { Some(PinState::Low) },
        has_bluetooth: true,
        has_wwan: true,
        has_uwb: true,
        has_thinklight: true,
        // coreboot x200/Kconfig: H8_HAS_2ND_THERMAL_ZONE is X200-only.
        second_thermal_zone: !IS_X301,
        // coreboot x200 `mainboard_fill_gnvs()`.
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        bat_info_extended: true,
        bat_thresholds: true,
        bat_threshold_backend: H8BatteryThresholdBackend::Registers24 { bit7: false },
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x11,
            0x18,
            "IBM0068",
        )
    }
};

/// Conventional PCI wiring from coreboot `lenovo/x200/acpi/ich9_pci_irqs.asl`.
const PCI_BRIDGE_ROUTES: &[PinRoute] = {
    use Pirq::{A, B, C, D};
    [
        PinRoute::slot(0, [A, B, C, D]),
        PinRoute::slot(1, [B, C, D, A]),
        PinRoute::slot(2, [C, D, A, B]),
        PinRoute::slot(3, [A, B, C, D]),
        PinRoute::slot(4, [A, B, C, D]),
        PinRoute::slot(5, [B, C, D, A]),
    ]
    .as_flattened()
};

/// The X200/X301 SPD mux is initially on the DIMM sockets; GPIO42 selects the
/// board EEPROM only after memory initialization (coreboot romstage.c).
pub static X200_PLATFORM: Gm45Ich9Platform = {
    let base = Gm45Ich9Config::new()
        .laptop()
        .pci_subsystem_ids(X200_SUBSYSTEM_IDS)
        // devicetree: 03.1, 03.2 and 03.3 off; HECI 03.0 stays.
        .disabled_me_functions(0b1110)
        .max_cpus(2)
        .spd_addresses([0x50, 0, 0x51, 0])
        // coreboot i82801ix leaves DxxIP/DxxIR as found and reads DxxIR
        // when building _PRT; preserve that mapping instead of inventing one.
        .preserve_hardware_pirq(PCI_BRIDGE_ROUTES)
        .pirq_routing([0x0b, 0x0b, 0x0b, 0x0b, 0x80, 0x80, 0x80, 0x80])
        // WWAN, WLAN, UWB (ports 0..=2) are Mini PCIe slots at 10 W on both
        // variants; port 3 (ExpressCard, hot-pluggable) exists only on X200.
        .pcie_port(0, true)
        .pcie_port(1, true)
        .pcie_port(2, true)
        .pcie_slot(0, MINI_PCIE_POWER, false)
        .pcie_slot(1, MINI_PCIE_POWER, false)
        .pcie_slot(2, MINI_PCIE_POWER, false)
        .gpe0_en(0x0100_0000)
        .gpi_routing([
            GpiRoute::Disabled,
            GpiRoute::Sci,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Sci,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
            GpiRoute::Disabled,
        ])
        .c_states(true, true, true)
        .slfm(true)
        .throttle_duty(2)
        // cmos.default: power_on_after_fail=Disable.
        .power_on_after_fail(0)
        .lpc_fixed_io(LpcFixedIoDecode {
            com_a: LpcSerialDecode::Com1,
            com_b: LpcSerialDecode::Com2,
            lpt: Some(LpcParallelDecode::Lpt378),
            fdd: Some(LpcFloppyDecode::Fdd3f0),
        })
        .lpc_generic_io([
            LpcGenericIoDecode {
                base: X200_H8.resources.auxiliary_base.raw(),
                size: fstart_driver_lenovo::h8::H8Resources::AUXILIARY_SIZE,
            },
            LpcGenericIoDecode {
                base: X200_H8.resources.pmh7_base.raw(),
                size: fstart_driver_lenovo::h8::H8Resources::PMH7_SIZE as u16,
            },
            LpcGenericIoDecode {
                base: 0x1680,
                size: 0x20,
            },
        ])
        .sata(SataConfig {
            mode: SataMode::Ahci,
            ports: 0x03,
            hotplug_map: 0,
            clock_request: false,
            traffic_monitor: false,
        })
        .usb(UsbConfig {
            ehci: [true; 2],
            uhci: [true; 6],
        })
        // coreboot `USBDEBUG_HCD_INDEX=2`: port 1 of EHCI2 (00:1a.7).
        .ehci_debug_controller(EhciController::Ehci2)
        .igd(X200_IGD)
        .cstates(X200_CSTATES)
        .hda_verb(0x14f1_5051, 0x17aa_20ff, x200_hda_pins(), X200_BEEP_VERBS);
    if IS_X301 {
        base.gpio_pins(x301_gpio_pins()).build()
    } else {
        base.pcie_port(3, true)
            .pcie_slot(3, MINI_PCIE_POWER, true)
            .pcie_attached(3, &EXPRESSCARD)
            .gpio_pins(x200_gpio_pins())
            .build()
    }
};

/// Coreboot x200/blc.c mainboard_vbt_filename(): only a known PWM frequency
/// of 200 Hz or less identifies a CCFL backlight.
const fn x200_vbt(pwm_hz: u16) -> VbtSource {
    if pwm_hz != 0 && pwm_hz <= 200 {
        VbtSource::ffs(CCFL_VBT)
    } else {
        VbtSource::ffs(LED_VBT)
    }
}

/// Devicetree gpu_panel_* delays, x200/blc.c panels and gma-mainboard.ads
/// ports (DP2, HDMI2, Analog, LVDS: logical DpB/HdmiB are hardware port C).
const X200_IGD: Gm45IgdConfig = Gm45IgdConfig {
    vbt: x200_vbt,
    panel_power_up_delay: 250,
    panel_power_down_delay: 250,
    panel_backlight_on_delay: 2500,
    panel_backlight_off_delay: 2500,
    panel_power_cycle_delay: 3,
    backlight_pwm: &[
        BacklightPwm {
            panel: "LTD121EQ3B",
            hz: 447,
        },
        BacklightPwm {
            panel: "LTD121EWVB",
            hz: 165,
        },
        BacklightPwm {
            panel: "LTD133EQ1B",
            hz: 264,
        },
        BacklightPwm {
            panel: "B121EW03 V6 ",
            hz: 165,
        },
        BacklightPwm {
            panel: "B121EW09 V3 ",
            hz: 400,
        },
        BacklightPwm {
            panel: "HV121WX4-120",
            hz: 110,
        },
        BacklightPwm {
            panel: "LTN121AT03001",
            hz: 110,
        },
        BacklightPwm {
            panel: "LTN121AT07L02",
            hz: 750,
        },
        BacklightPwm {
            panel: "LTN121AP03001",
            hz: 750,
        },
        BacklightPwm {
            panel: "LP121WX3-TLC1",
            hz: 400,
        },
    ],
    default_pwm_freq: 0,
    duty_cycle: 0,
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
};

/// Coreboot x200/cstates.c: C3 on AC, C6 (MWAIT 0x50) on battery.
const X200_CSTATES: Core2Cstates = Core2Cstates {
    ac: &[
        CState {
            ctype: 1,
            latency: 1,
            power: 1000,
            mwait_hint: 0x00,
        },
        CState {
            ctype: 2,
            latency: 1,
            power: 500,
            mwait_hint: 0x10,
        },
        CState {
            ctype: 3,
            latency: 0x37,
            power: 250,
            mwait_hint: 0x20,
        },
    ],
    battery: &[
        CState {
            ctype: 1,
            latency: 1,
            power: 1000,
            mwait_hint: 0x00,
        },
        CState {
            ctype: 2,
            latency: 1,
            power: 500,
            mwait_hint: 0x10,
        },
        CState {
            ctype: 3,
            latency: 0x37,
            power: 250,
            mwait_hint: 0x50,
        },
    ],
};

/// Devicetree `subsystemid` entries; Linux keys X200 fixups on them, e.g.
/// the CX20561 pin quirk on HDA 17aa:20f2.
const X200_SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn lenovo(device: u8, function: u8, id: u16) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x17aa, id)
    }
    &[
        lenovo(0x00, 0, 0x20e0),
        lenovo(0x02, 0, 0x20e4),
        lenovo(0x02, 1, 0x20e4),
        lenovo(0x03, 0, 0x20e6),
        lenovo(0x1a, 0, 0x20f0),
        lenovo(0x1a, 1, 0x20f0),
        lenovo(0x1a, 2, 0x20f0),
        lenovo(0x1a, 7, 0x20f1),
        lenovo(0x1b, 0, 0x20f2),
        lenovo(0x1c, 0, 0x20f3),
        lenovo(0x1c, 1, 0x20f3),
        lenovo(0x1c, 2, 0x20f3),
        lenovo(0x1c, 3, 0x20f3),
        lenovo(0x1d, 0, 0x20f0),
        lenovo(0x1d, 1, 0x20f0),
        lenovo(0x1d, 2, 0x20f0),
        lenovo(0x1d, 7, 0x20f1),
        lenovo(0x1e, 0, 0x20f4),
        lenovo(0x1f, 0, 0x20f5),
        lenovo(0x1f, 2, 0x20f8),
        lenovo(0x1f, 3, 0x20f9),
    ]
};

const MINI_PCIE_POWER: PciePowerLimit = PciePowerLimit {
    value: 10,
    scale: 0,
};

/// Coreboot x200/hda_verb.c: retain the exact codec pin defaults.
const fn x200_hda_pins() -> [hda::PinConfig; 8] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        hda::pin_config(
            0x16,
            D::HpOut,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Green,
            0,
            15,
            0,
        ),
        hda::pin_config(
            0x17,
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
        hda::pin_config(
            0x18,
            D::MicIn,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Pink,
            0,
            15,
            0,
        ),
        hda::pin_config(
            0x19,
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
        hda::pin_config(
            0x1a,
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
        hda::pin_config(
            0x1b,
            D::DeviceOther,
            K::Nc,
            L::External,
            G::NA,
            T::Unknown,
            C::ColorUnknown,
            1,
            15,
            0,
        ),
        hda::pin_config(
            0x1c,
            D::DeviceOther,
            K::Nc,
            L::External,
            G::NA,
            T::Unknown,
            C::ColorUnknown,
            1,
            15,
            0,
        ),
        hda::pin_config(
            0x1d,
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
const X200_BEEP_VERBS: [u32; 8] = [
    0x0017_0500,
    0x0147_0500,
    0x0147_0100,
    0x0147_0740,
    0x00b3_7517,
    0x00c3_7100,
    0x00c3_b015,
    0x0143_b000,
];

/// Coreboot variants/x200/gpio.c. Unlisted pads select their native functions.
const fn x200_gpio_pins() -> [gpio::GpioPin; 31] {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        input(6),
        input(7),
        input(8).inverted(),
        output(9, Level::High),
        input(13),
        input(17),
        input(18),
        output(19, Level::High),
        output(20, Level::High),
        input(21),
        output(22, Level::High),
        input(24),
        output(27, Level::Low),
        output(28, Level::Low),
        output(33, Level::High),
        output(34, Level::Low),
        input(36),
        input(37),
        input(38),
        input(39),
        output(41, Level::High),
        output(42, Level::High),
        input(48),
        output(49, Level::High),
        input(56),
        input(57),
    ]
}

/// Coreboot variants/x301/gpio.c. Unlisted pads select their native functions.
const fn x301_gpio_pins() -> [gpio::GpioPin; 46] {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        input(6),
        input(7),
        input(8).inverted(),
        output(9, Level::High),
        input(13),
        input(17),
        output(18, Level::High),
        input(19),
        output(20, Level::High),
        input(21),
        input(22),
        input(23),
        output(24, Level::High),
        output(27, Level::Low),
        output(28, Level::Low),
        input(29),
        input(31),
        output(33, Level::High),
        output(34, Level::Low),
        input(36),
        input(37),
        input(38),
        input(39),
        input(41),
        output(42, Level::High),
        input(43),
        input(44),
        input(45),
        input(46),
        input(47),
        input(48),
        output(49, Level::High),
        input(50),
        output(51, Level::High),
        input(52),
        output(53, Level::High),
        input(54),
        output(55, Level::High),
        input(56),
        input(57),
        input(60),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expresscard_slot_and_variant_identity_follow_selected_variant() {
        use fstart_platform_intel::IntelPlatformConfig;
        if IS_X301 {
            assert_eq!(BOARD_NAME, "lenovo-x301");
            assert_eq!(PRODUCT_NAME, "ThinkPad X301");
            assert!(!X200_H8.second_thermal_zone);
            assert!(!X200_PLATFORM.southbridge.pcie_ports[3]);
            assert!(!X200_PLATFORM.southbridge.pcie_slots[3]);
            assert!(!X200_PLATFORM.southbridge.pcie_hotplug[3]);
            assert_eq!(X200_PLATFORM.pcie_attached()[3], None);
        } else {
            assert_eq!(BOARD_NAME, "lenovo-x200");
            assert_eq!(PRODUCT_NAME, "ThinkPad X200");
            assert!(X200_H8.second_thermal_zone);
            assert!(X200_PLATFORM.southbridge.pcie_ports[3]);
            assert_eq!(X200_PLATFORM.pcie_attached()[3], Some(&EXPRESSCARD));
            assert!(X200_PLATFORM.southbridge.pcie_slots[3]);
            assert!(X200_PLATFORM.southbridge.pcie_hotplug[3]);
        }
    }

    #[test]
    fn vendor_ifd_and_codec_facts_match_x200_6d() {
        assert_eq!(FLASH.size(), 8 << 20);
        assert_eq!(FLASH.bios_region().unwrap().offset, 0x600000);
        assert_eq!(FLASH.bios_region().unwrap().size, 0x200000);
        assert_eq!(X200_PLATFORM.northbridge.spd_addresses, [0x50, 0, 0x51, 0]);
        assert!(X200_PLATFORM.southbridge.pirq.is_none());
        assert!(X200_PLATFORM.southbridge.preserve_hardware_pirq);
        assert_eq!(
            x200_hda_pins().map(|p| p.encode()),
            [
                0x042140f0, 0x61a190f0, 0x04a190f0, 0x612140f0, 0x901701f0, 0x40f001f0, 0x40f001f0,
                0x90a601f0,
            ]
        );
    }
}
