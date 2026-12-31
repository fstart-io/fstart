//! Lenovo L520 board wiring (coreboot `mainboard/lenovo/l520`); the chipset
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
    EhciController, GpiRoute, LpcGenericIoDecode, Model206axConfig, PanelPort, PchFunction,
    PowerAfterG3, PsiState, RootPort, SandybridgeBd82x6xConfig, SandybridgeBd82x6xPlatform,
    SandybridgeDevices, SandybridgeIgdConfig, SataConfig, SataSpeed, UsbPort, Vr12Phases,
};

/// 4 MiB IFD layout (coreboot `Kconfig`: `BOARD_ROMSIZE_KB_4096`, no GbE
/// region). Coreboot ships no `.fmd` or `CBFS_SIZE` override for L520; this
/// uses the common 4 MiB Cougar Point split with a 2 MiB BIOS region.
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
                size: 0x1ff000,
            })
            .push(Region {
                kind: Kind::Bios,
                offset: 0x200000,
                size: 0x200000,
            }),
    )
};

pub const BOARD_NAME: &str = "lenovo-l520";
pub const BOARD_PACKAGE: &str = "fstart-board-lenovo-l520";

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = fstart_platform_intel::sandybridge::SandybridgeBd82x6x;
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] = &[&crate::mainboard::EC];
    const CONFIG: &'static SandybridgeBd82x6xPlatform = &L520_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(FlashLayout::IntelIfd(FLASH), 0x400000)
            // CrabEFI with network boot does not fit the 2 MiB BIOS region with LZ4.
            .with_ramstage_compression(fstart_core::Compression::Lzma)
            .with_memory_cache()
            .with_variable_storage()
            .with_uefi_usb_on_demand();
}

/// coreboot `ec.h`: `GPE_EC_SCI` is GPIO6 (`THINKPAD_EC_GPE` = 22 = 0x16).
/// No separate `THINKPAD_EC_WAKE_GPE` is defined for L520.
pub const EC_SCI_GPI: u8 = 6;
/// coreboot `DRAM_RESET_GATE_GPIO`.
pub const DRAM_RESET_GATE_GPIO: u8 = 10;

/// H8 EC transport, LPC windows and the AML surface (devicetree
/// `ec/lenovo/h8`, `mainboard_fill_gnvs`).
pub const L520_H8: fstart_driver_lenovo::h8::H8Config = {
    use fstart_driver_lenovo::{
        ec::EcPorts,
        h8::{H8Config, H8Resources},
    };
    H8Config {
        config: L520_H8_CONFIG,
        beep_masks: L520_H8_BEEPS,
        has_power_management_beeps: false,
        event_masks: L520_H8_EVENTS,
        has_bluetooth: true,
        has_wwan: true,
        critical_temp_celsius: 100,
        passive_temp_celsius: 90,
        ps2_eisaids: ["PNP0303", "LEN0017"],
        ..H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x10 + EC_SCI_GPI,
            // H8Config::wake_gpe is non-optional; point _PRW at the EC SCI
            // GPE without emitting a separate wake_gpe_aml handler.
            0x10 + EC_SCI_GPI,
            "IBM0068",
        )
    }
};

/// Devicetree `config0..3`, beep masks and event masks of the H8.
pub const L520_H8_CONFIG: [u8; 4] = [0xa7, 0x09, 0xa0, 0xc2];
pub const L520_H8_BEEPS: [u8; 2] = [0x00, 0x86];
pub const L520_H8_EVENTS: [u8; 16] = [
    0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
];

pub static L520_PLATFORM: SandybridgeBd82x6xPlatform = SandybridgeBd82x6xConfig::new()
    .laptop()
    .pci_subsystem_ids(L520_SUBSYSTEM_IDS)
    .spd_addresses([0x50, 0, 0x52, 0])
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
    .igd(L520_IGD)
    .cpu(L520_CPU)
    .gpio_pins(l520_gpio_pins())
    .gpi_routing({
        let mut routing = [GpiRoute::Disabled; 16];
        routing[EC_SCI_GPI as usize] = GpiRoute::Sci;
        routing
    })
    .alt_gp_smi_en(0)
    .lpc_generic_io([
        // devicetree `gen1_dec`.
        LpcGenericIoDecode {
            base: L520_H8.resources.auxiliary_base.raw(),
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
        // Coreboot leaves `gen4_dec` zero, but PMH7 requires 0x15e0/0x10.
        LpcGenericIoDecode {
            base: L520_H8.resources.pmh7().raw(),
            size: fstart_driver_lenovo::h8::H8Resources::PMH7_SIZE as u16,
        },
    ])
    // SATA ports 0, 1, 3, 4, 5 at up to 6 Gb/s; cmos.default sata_mode=AHCI.
    .sata(SataConfig {
        interface_speed: Some(SataSpeed::Gen3),
        ..SataConfig::ahci(0x3b)
    })
    // Cougar Point has no xHCI; devicetree disables MEI2, IDER, KT, GbE,
    // RP7..8, PCI bridge, SATA2 and thermal.
    .disable([
        PchFunction::Xhci,
        PchFunction::Mei2,
        PchFunction::Ider,
        PchFunction::Kt,
        PchFunction::Gbe,
        PchFunction::PcieRootPort(RootPort::Rp6),
        PchFunction::PcieRootPort(RootPort::Rp7),
        PchFunction::PciBridge,
        PchFunction::Sata2,
        PchFunction::Thermal,
    ])
    // devicetree `pcie_hotplug_map = { 0, 0, 1, 1, 1, 0, 0, 0 }`.
    .pcie_hotplug(RootPort::Rp2)
    .pcie_hotplug(RootPort::Rp3)
    .pcie_hotplug(RootPort::Rp4)
    .pcie_port_coalesce()
    .spi_vscc(0, 0x2005)
    .usb_ports([UsbPort::new(0, None); 14])
    .serirq_continuous()
    .dram_reset_gate_gpio(DRAM_RESET_GATE_GPIO)
    // cmos.default: power_on_after_fail=Disable, nmi=Enable.
    .power_on_after_fail(PowerAfterG3::Off)
    .nmi(true)
    .docking_supported()
    // coreboot `USBDEBUG_HCD_INDEX=2`: EHCI2 (00:1a.0).
    .ehci_debug_controller(EhciController::Ehci2)
    .hda_verb(0x10ec_0269, 0x17aa_21de, l520_hda_pins(), [])
    .hda_verb(0x8086_2805, 0x8086_0101, hdmi_pins(), [])
    .build();

/// Devicetree `chip cpu/intel/model_206ax` (vendor BIOS values).
const L520_CPU: Model206axConfig = {
    let mut cpu = Model206axConfig::new();
    cpu.pp0_psi[1] = PsiState {
        phases: Vr12Phases::All,
        current: 5,
    };
    cpu.pp0_psi[2] = PsiState {
        phases: Vr12Phases::All,
        current: 1,
    };
    cpu.pp1_psi[1] = PsiState {
        phases: Vr12Phases::All,
        current: 5,
    };
    cpu.pp1_psi[2] = PsiState {
        phases: Vr12Phases::All,
        current: 1,
    };
    cpu.hyper_threading = true;
    cpu
};

/// Devicetree GPU registers and the ports of coreboot's `gma-mainboard.ads`:
/// DP1..3, HDMI1..3, VGA, then LVDS. Coreboot ships no `data.vbt` for L520.
const L520_IGD: SandybridgeIgdConfig = {
    let mut igd = SandybridgeIgdConfig::new();
    igd.panel_port = PanelPort::Lvds;
    igd.vbt = VbtSource::NONE;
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

/// Devicetree `subsystemid 0x17aa 0x21dd inherit`.
const L520_SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn lenovo(device: u8, function: u8) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x17aa, 0x21dd)
    }
    &[
        lenovo(0x00, 0),
        lenovo(0x01, 0),
        lenovo(0x02, 0),
        lenovo(0x16, 0),
        lenovo(0x1a, 0),
        lenovo(0x1b, 0),
        lenovo(0x1c, 0),
        lenovo(0x1c, 1),
        lenovo(0x1c, 2),
        lenovo(0x1c, 3),
        lenovo(0x1c, 4),
        lenovo(0x1c, 5),
        lenovo(0x1d, 0),
        lenovo(0x1f, 0),
        lenovo(0x1f, 2),
        lenovo(0x1f, 3),
    ]
};

/// Coreboot L520 `hda_verb.c`: Realtek ALC269 pin defaults.
const fn l520_hda_pins() -> [hda::PinConfig; 10] {
    use hda::{
        PinColor as C, PinConn as K, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    [
        hda::pin_config(
            0x12,
            D::MicIn,
            K::Integrated,
            L::Internal,
            G::Special9,
            T::AtapiInternal,
            C::ColorUnknown,
            9,
            2,
            0,
        ),
        hda::pin_config(
            0x14,
            D::Speaker,
            K::Integrated,
            L::Internal,
            G::Special9,
            T::AtapiInternal,
            C::ColorUnknown,
            1,
            1,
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
            D::LineOut,
            K::Nc,
            L::External,
            G::NA,
            T::OtherAnalog,
            C::Pink,
            10,
            2,
            13,
        ),
        hda::pin_not_connected(0x1e, 0),
        hda::pin_config(
            0x21,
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
    ]
}

/// The PCH HDMI codec (address 3, `8086:2805`) pin defaults.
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

/// Coreboot `lenovo/l520/gpio.c`; unlisted pads keep native functions.
/// `gpio59` omits direction and level in coreboot, so it defaults to output low.
const fn l520_gpio_pins() -> [gpio::GpioPin; 51] {
    use gpio::{GpioLevel as Level, input, output};
    [
        output(0, Level::High),
        input(1).inverted(),
        output(2, Level::High),
        input(3),
        output(4, Level::High),
        output(5, Level::High),
        input(6).inverted(),
        input(7),
        output(8, Level::Low),
        output(12, Level::Low),
        output(13, Level::Low),
        output(15, Level::Low),
        input(16),
        input(17),
        output(19, Level::Low),
        output(21, Level::Low),
        input(22),
        output(23, Level::Low),
        output(24, Level::High).rsmrst(),
        output(27, Level::High),
        output(28, Level::High),
        output(29, Level::High),
        output(30, Level::High).rsmrst(),
        output(33, Level::Low),
        output(35, Level::High),
        input(36),
        input(37),
        input(38),
        input(39),
        input(40),
        input(41),
        input(48),
        input(49),
        output(50, Level::High),
        output(51, Level::High),
        output(52, Level::High),
        output(53, Level::High),
        output(54, Level::Low),
        output(55, Level::High),
        input(57),
        output(59, Level::Low),
        output(60, Level::Low),
        output(61, Level::Low),
        output(64, Level::Low),
        output(65, Level::Low),
        output(66, Level::Low),
        input(67),
        input(68),
        output(69, Level::Low),
        output(70, Level::High),
        output(71, Level::Low),
    ]
}
