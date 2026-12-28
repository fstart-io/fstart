//! Lenovo ThinkPad T520 / W520 board wiring (coreboot `mainboard/lenovo/t520`,
//! variants `t520` and `w520`); the chipset mechanisms live in the Sandy Bridge
//! and bd82x6x drivers.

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
    PowerAfterG3, PsiState, RootPort, SandybridgeBd82x6xConfig, SandybridgeBd82x6xPlatform,
    SandybridgeDevices, SandybridgeIgdConfig, SataConfig, SataSpeed, UsbPort, Vr12Phases,
};

/// Which ThinkPad T520-family variant this build targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    T520,
    W520,
}

pub const VARIANT: Variant = if cfg!(feature = "w520") {
    Variant::W520
} else {
    Variant::T520
};

pub const BOARD_NAME: &str = match VARIANT {
    Variant::T520 => "lenovo-t520",
    Variant::W520 => "lenovo-w520",
};

pub const PRODUCT_NAME: &str = match VARIANT {
    Variant::T520 => "ThinkPad T520",
    Variant::W520 => "ThinkPad W520",
};

pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-t520";

/// The stock 8 MiB layout (coreboot `vboot-ro.fmd` / `vboot-rwa.fmd`):
/// descriptor, GbE, ME (`0x3000..0x4f0000`), gap, then the 3 MiB BIOS region.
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

/// Only T520 ships `variants/t520/data.vbt` (`INTEL_GMA_HAVE_VBT`); W520 has
/// no VBT in coreboot.
const T520_VBT: &str = "t520.vbt";

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::sandybridge::SandybridgeBd82x6x;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] =
        &[&crate::mainboard::EC, &crate::mainboard::HYBRID_GRAPHICS];
    const CONFIG: &'static SandybridgeBd82x6xPlatform = &T520_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts = {
        let base =
            fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0x800000)
                .with_memory_cache()
                .with_variable_storage()
                .with_uefi_usb_on_demand();
        match VARIANT {
            Variant::T520 => base.with_data_assets(&[T520_VBT]),
            Variant::W520 => base,
        }
    };
}

/// EC SCI is GPIO1 (GPE 0x11); the EC wake GPI is GPIO13 (GPE 0x1d).
pub const EC_SCI_GPI: u8 = 1;
pub const EC_WAKE_GPI: u8 = 13;
/// Discrete GPU presence strap (`-DISCRETE_GFX_PRESENCE`, low = installed).
pub const DGPU_DETECT_GPIO: u8 = 21;
/// Panel hybrid mux (`OPTIMUS_ENABLE`, high = integrated, low = discrete).
pub const PANEL_MUX_GPIO: u8 = 52;
/// Bluetooth daughter card presence (`bdc_gpio_num = 54`, low = installed).
pub const BDC_PRESENCE_GPIO: u8 = 54;
/// WWAN card presence (`-WWAN_DTCT`, low = installed). Coreboot specifies
/// `wwan_gpio_num = 70` in `variants/t520/overridetree.cb`; W520 configures
/// GPIO70 identically in `variants/w520/gpio.c`.
pub const WWAN_PRESENCE_GPIO: u8 = 70;
/// coreboot `DRAM_RESET_GATE_GPIO`.
pub const DRAM_RESET_GATE_GPIO: u8 = 10;

/// H8 EC transport, LPC windows and the AML surface (devicetree
/// `ec/lenovo/h8`, Kconfig `H8_HAS_BAT_*`, `mainboard_fill_gnvs`).
pub const T520_H8: fstart_driver_lenovo::h8::H8Config = {
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8BatteryThresholdBackend, H8Config, H8Resources},
    };
    H8Config {
        config: T520_H8_CONFIG,
        beep_masks: T520_H8_BEEPS,
        has_power_management_beeps: false,
        bdc_gpio_level: Some(embedded_hal::digital::PinState::Low),
        event_masks: T520_H8_EVENTS,
        has_bluetooth: true,
        has_wwan: true,
        has_thinklight: true,
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        bat_info_extended: true,
        bat_thresholds: true,
        bat_threshold_backend: H8BatteryThresholdBackend::RegistersB0,
        ps2_eisaids: ["PNP0303", "LEN0015"],
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x10 + EC_SCI_GPI,
            0x10 + EC_WAKE_GPI,
            "LEN0068",
        )
    }
};

/// Devicetree `config0..3`, beep masks and event masks of the H8.
pub const T520_H8_CONFIG: [u8; 4] = [0xa7, 0x09, 0xa0, 0xc2];
pub const T520_H8_BEEPS: [u8; 2] = [0x00, 0x86];
pub const T520_H8_EVENTS: [u8; 16] = [
    0x00, 0x00, 0xff, 0xff, 0xd0, 0xfc, 0x00, 0x01, 0x7b, 0xff, 0x01, 0x00, 0xff, 0xff, 0x0d, 0x00,
];

/// Variant-specific facts from `variants/t520/` and `variants/w520/`.
struct VariantConfig {
    spd_addresses: [u8; 4],
    vbt: VbtSource,
    disabled_pch: &'static [PchFunction],
    subsystem_ids: &'static [PciSubsystemId],
}

const T520_DISABLED_PCH: &[PchFunction] = &[
    PchFunction::Xhci,
    PchFunction::Mei2,
    PchFunction::Ider,
    PchFunction::Kt,
    PchFunction::PcieRootPort(RootPort::Rp0),
    PchFunction::PcieRootPort(RootPort::Rp2),
    PchFunction::PcieRootPort(RootPort::Rp5),
    PchFunction::PcieRootPort(RootPort::Rp6),
    PchFunction::PcieRootPort(RootPort::Rp7),
    PchFunction::PciBridge,
    PchFunction::Sata2,
    PchFunction::Thermal,
];

/// W520 enables `pcie_rp7` for the discrete USB 3.0 controller.
const W520_DISABLED_PCH: &[PchFunction] = &[
    PchFunction::Xhci,
    PchFunction::Mei2,
    PchFunction::Ider,
    PchFunction::Kt,
    PchFunction::PcieRootPort(RootPort::Rp0),
    PchFunction::PcieRootPort(RootPort::Rp2),
    PchFunction::PcieRootPort(RootPort::Rp5),
    PchFunction::PcieRootPort(RootPort::Rp7),
    PchFunction::PciBridge,
    PchFunction::Sata2,
    PchFunction::Thermal,
];

const fn lenovo_subid(device: u8, function: u8, id: u16) -> PciSubsystemId {
    PciSubsystemId::new(device, function, 0x17aa, id)
}

/// Devicetree `subsystemid 0x17aa 0x21cf inherit`, IGD `0x21d1`, GbE `0x21ce`.
/// Coalesced root ports appear at `1c.0..=1c.2` (T520) / `1c.0..=1c.3` (W520).
const T520_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo_subid(0x00, 0, 0x21cf),
    lenovo_subid(0x01, 0, 0x21cf),
    lenovo_subid(0x02, 0, 0x21d1),
    lenovo_subid(0x16, 0, 0x21cf),
    lenovo_subid(0x19, 0, 0x21ce),
    lenovo_subid(0x1a, 0, 0x21cf),
    lenovo_subid(0x1b, 0, 0x21cf),
    lenovo_subid(0x1c, 0, 0x21cf),
    lenovo_subid(0x1c, 1, 0x21cf),
    lenovo_subid(0x1c, 2, 0x21cf),
    lenovo_subid(0x1d, 0, 0x21cf),
    lenovo_subid(0x1f, 0, 0x21cf),
    lenovo_subid(0x1f, 2, 0x21cf),
    lenovo_subid(0x1f, 3, 0x21cf),
];

const W520_SUBSYSTEM_IDS: &[PciSubsystemId] = &[
    lenovo_subid(0x00, 0, 0x21cf),
    lenovo_subid(0x01, 0, 0x21cf),
    lenovo_subid(0x02, 0, 0x21d1),
    lenovo_subid(0x16, 0, 0x21cf),
    lenovo_subid(0x19, 0, 0x21ce),
    lenovo_subid(0x1a, 0, 0x21cf),
    lenovo_subid(0x1b, 0, 0x21cf),
    lenovo_subid(0x1c, 0, 0x21cf),
    lenovo_subid(0x1c, 1, 0x21cf),
    lenovo_subid(0x1c, 2, 0x21cf),
    lenovo_subid(0x1c, 3, 0x21cf),
    lenovo_subid(0x1d, 0, 0x21cf),
    lenovo_subid(0x1f, 0, 0x21cf),
    lenovo_subid(0x1f, 2, 0x21cf),
    lenovo_subid(0x1f, 3, 0x21cf),
];

const VARIANT_CONFIG: VariantConfig = match VARIANT {
    Variant::T520 => VariantConfig {
        spd_addresses: [0x50, 0, 0x51, 0],
        vbt: VbtSource::ffs(T520_VBT),
        disabled_pch: T520_DISABLED_PCH,
        subsystem_ids: T520_SUBSYSTEM_IDS,
    },
    Variant::W520 => VariantConfig {
        spd_addresses: [0x50, 0x52, 0x51, 0x53],
        vbt: VbtSource::NONE,
        disabled_pch: W520_DISABLED_PCH,
        subsystem_ids: W520_SUBSYSTEM_IDS,
    },
};

pub static T520_PLATFORM: SandybridgeBd82x6xPlatform = {
    let mut cfg = SandybridgeBd82x6xConfig::new()
        .laptop()
        // Sandy Bridge mobile quad-core (W520/upgraded T520): up to 4C/8T.
        .max_cpus(8)
        .pci_subsystem_ids(VARIANT_CONFIG.subsystem_ids)
        .spd_addresses(VARIANT_CONFIG.spd_addresses)
        // cmos.layout: gfx_uma_size defaults to 32M.
        .gfx_uma_mib(32)
        .northbridge_devices(SandybridgeDevices {
            peg10: true, // NVIDIA GF119M [NVS 4200M] / Quadro 1000M/2000M
            peg11: false,
            peg12: false,
            peg60: false,
            igd: true,
            dev4: false,
            dev7: false,
        })
        .igd(T520_IGD)
        .cpu(T520_CPU)
        .gpi_routing({
            let mut routing = [GpiRoute::Disabled; 16];
            routing[EC_SCI_GPI as usize] = GpiRoute::Sci;
            routing[EC_WAKE_GPI as usize] = GpiRoute::Sci;
            routing
        })
        .alt_gp_smi_en(0)
        .lpc_generic_io([
            LpcGenericIoDecode {
                base: T520_H8.resources.auxiliary_base.raw(),
                size: fstart_driver_lenovo::h8::H8Resources::AUXILIARY_SIZE,
            },
            LpcGenericIoDecode {
                base: T520_H8.resources.pmh7().raw(),
                size: fstart_driver_lenovo::h8::H8Resources::PMH7_SIZE as u16,
            },
            // devicetree `gen4_dec`.
            LpcGenericIoDecode {
                base: 0x06a0,
                size: 0x10,
            },
        ])
        // HDD bay, ODD bay, mSATA, eSATA and dock at up to 6 Gb/s; cmos.default AHCI.
        .sata(SataConfig {
            interface_speed: Some(SataSpeed::Gen3),
            ..SataConfig::ahci(0x1f)
        })
        .pcie_hotplug(RootPort::Rp3)
        .pcie_attached(RootPort::Rp3, &EXPRESSCARD)
        .pcie_attached(RootPort::Rp4, &CARD_READER)
        .pcie_port_coalesce()
        .spi_vscc(0x2005, 0x2005)
        .usb_ports(T520_USB_PORTS)
        .serirq_continuous()
        .dram_reset_gate_gpio(DRAM_RESET_GATE_GPIO)
        // cmos.default: power_on_after_fail=Disable, nmi=Enable.
        .power_on_after_fail(PowerAfterG3::Off)
        .nmi(true)
        // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
        .ehci_debug_controller(EhciController::Ehci2)
        .hda_verb(0x14f1_506e, 0x17aa_21cf, t520_hda_pins(), T520_HDA_MISC);

    cfg = match VARIANT {
        Variant::T520 => cfg.gpio_pins(T520_GPIO_PINS),
        Variant::W520 => cfg.gpio_pins(W520_GPIO_PINS),
    };
    let mut i = 0;
    while i < VARIANT_CONFIG.disabled_pch.len() {
        cfg = cfg.disable([VARIANT_CONFIG.disabled_pch[i]]);
        i += 1;
    }
    cfg.build()
};

/// devicetree.cb: `smbios_slot_desc "7" "3" "ExpressCard Slot" "8"` on
/// PCIe root port 4: PCMCIA/ExpressCard, short, PCIe x1, PME and hot-plug.
pub const EXPRESSCARD: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Slot(fstart_core::smbios::SystemSlot {
        designation: "ExpressCard Slot",
        slot_type: 0x07,
        data_bus_width: 0x08,
        length: 0x03,
        id: 0,
        characteristics: [0, 0x03],
    });

/// The Ricoh MMC/SDXC + IEEE1394 controller behind PCIe root port 5.
pub const CARD_READER: fstart_core::smbios::Attached<'static> =
    fstart_core::smbios::Attached::Onboard(fstart_core::smbios::OnboardDevice {
        designation: "Card Reader",
        kind: fstart_core::smbios::OnboardType::Other,
    });

/// `devicetree.cb` `usb_port_config` (enabled, current index, OC pin).
const T520_USB_PORTS: [UsbPort; 14] = [
    UsbPort::new(1, Some(0)), // P0: system port 4, OC0
    UsbPort::new(1, Some(1)), // P1: system port 2 (EHCI debug), OC1
    UsbPort::new(1, None),    // P2: HALF MINICARD (WLAN)
    UsbPort::new(0, None),    // P3: WWAN
    UsbPort::new(0, None),    // P4: smartcard
    UsbPort::new(1, None),    // P5: ExpressCard
    UsbPort::DISABLED,        // P6: empty
    UsbPort::DISABLED,        // P7: empty
    UsbPort::new(1, Some(4)), // P8: system port 3, OC4
    UsbPort::new(1, Some(5)), // P9: system port 1 (EHCI debug), OC5
    UsbPort::new(0, None),    // P10: fingerprint reader
    UsbPort::new(0, None),    // P11: bluetooth
    UsbPort::new(1, None),    // P12: docking
    UsbPort::new(1, None),    // P13: camera (LCD)
];

/// Devicetree `chip cpu/intel/model_206ax` (only PSI2 and PSI3 are set).
const T520_CPU: Model206axConfig = {
    let psi = [
        PsiState::DEFAULT,
        PsiState {
            phases: Vr12Phases::All,
            current: 5,
        },
        PsiState {
            phases: Vr12Phases::All,
            current: 1,
        },
    ];
    let mut cpu = Model206axConfig::new();
    cpu.pp0_psi = psi;
    cpu.pp1_psi = psi;
    cpu.hyper_threading = true;
    cpu
};

/// Devicetree GPU registers and the ports of coreboot's `gma-mainboard.ads`,
/// in its probe order: DP1..3, HDMI1..3, VGA, then the LVDS panel.
const T520_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    igd.dp_d_hotplug = 0x06;
    igd.panel_port = PanelPort::Lvds;
    igd.panel_power_cycle_delay = 5;
    igd.panel_power_up_delay = 300;
    igd.panel_power_down_delay = 300;
    igd.panel_backlight_on_delay = 2000;
    igd.panel_backlight_off_delay = 2000;
    igd.cpu_backlight = 0x1155;
    igd.pch_backlight = 0x0610_0610;
    igd.vbt = VARIANT_CONFIG.vbt;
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

/// Coreboot `t520/hda_verb.c`: CX20590 pin defaults (subsystem `0x17aa_21cf`).
const fn t520_hda_pins() -> [hda::PinConfig; 10] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        hda::pin_config(
            0x19,
            D::HpOut,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Black,
            0,
            4,
            0,
        ),
        hda::pin_config(
            0x1a,
            D::MicIn,
            K::Nc,
            L::SeparateChassis,
            G::Rear,
            T::StereoMono18,
            C::Pink,
            0,
            5,
            0,
        ),
        hda::pin_config(
            0x1b,
            D::MicIn,
            K::Jack,
            L::External,
            G::Right,
            T::StereoMono18,
            C::Black,
            0,
            6,
            0,
        ),
        hda::pin_config(
            0x1c,
            D::HpOut,
            K::Nc,
            L::SeparateChassis,
            G::Rear,
            T::StereoMono18,
            C::Green,
            0,
            1,
            15,
        ),
        hda::pin_config(
            0x1d,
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
            0x1e,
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
            0x1f,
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
            0x20,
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
            0x22,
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
            0x23,
            D::MicIn,
            K::Integrated,
            L::Internal,
            G::NA,
            T::OtherDigital,
            C::ColorUnknown,
            1,
            7,
            0,
        ),
    ]
}

/// CX20590 combo-jack and port-power verbs, followed by `pc_beep_verbs`.
const T520_HDA_MISC: [u32; 9] = [
    0x00b7_07c0,
    0x00d7_0740,
    0x0017_a200,
    0x0017_c621,
    0x0017_a208,
    0x0017_0500,
    0x0017_0500,
    0x0017_0500,
    0x0217_7a00,
];

/// Coreboot `variants/t520/gpio.c`; unlisted pads keep native functions.
const T520_GPIO_PINS: [gpio::GpioPin; 40] = {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(0),
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        input(6),
        input(7).inverted(),
        output(8, Level::High),
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::Low),
        input(17),
        input(21),
        output(22, Level::Low),
        output(24, Level::Low),
        input(27),
        output(28, Level::Low),
        output(29, Level::High),
        output(33, Level::High),
        input(34),
        output(35, Level::Low),
        input(36),
        input(38),
        input(39),
        output(41, Level::Low),
        output(42, Level::High),
        input(48),
        input(49),
        input(50),
        output(51, Level::High),
        output(52, Level::High),
        output(53, Level::High),
        input(54),
        output(55, Level::High),
        input(57),
        input(68),
        input(69),
        input(70),
        input(71),
    ]
};

/// Coreboot `variants/w520/gpio.c`; differs from T520 on GPIOs 0, 16, 24,
/// 37, and 41. Unlisted pads keep native functions.
const W520_GPIO_PINS: [gpio::GpioPin; 42] = {
    use gpio::{GpioLevel as Level, input, output};
    [
        input(0).inverted(),
        input(1).inverted(),
        input(2),
        input(3),
        input(4),
        input(5),
        input(6),
        input(7).inverted(),
        output(8, Level::High),
        output(10, Level::High),
        input(13).inverted(),
        output(15, Level::Low),
        input(16),
        input(17),
        input(21),
        output(22, Level::Low),
        output(24, Level::Low).rsmrst(),
        input(27),
        output(28, Level::Low),
        output(29, Level::High),
        output(33, Level::High),
        input(34),
        output(35, Level::Low),
        input(36),
        input(37),
        input(38),
        input(39),
        output(41, Level::High),
        output(42, Level::High),
        input(48),
        input(49),
        input(50),
        output(51, Level::High),
        output(52, Level::High),
        output(53, Level::High),
        input(54),
        output(55, Level::High),
        input(57),
        input(68),
        input(69),
        input(70),
        input(71),
    ]
};
