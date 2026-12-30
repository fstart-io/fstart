//! What the ASUS P5QC family wires to its P43 or P45, ICH10 and W83667HG-A.

use fstart_core::{FlashLayout, Platform, X86LegacyFlashLayout, hstr};
use fstart_driver_intel::ich9::{
    LpcDecodeConfig, LpcFixedIoDecode, LpcFloppyDecode, LpcGenericIoDecode, SataConfig, SataMode,
    UsbConfig,
};
use fstart_driver_intel::ich10;
use fstart_driver_intel::southbridge::pirq::{PciPin as P, PinRoute, Pirq as L};
use fstart_driver_intel::southbridge::{gpio_ich as gpio, hda};
use fstart_driver_superio::{ComPortConfig, KbcConfig, MouseConfig, SuperIoConfig};
use fstart_platform_intel::x4x::{IntelIch10Config, IntelX4xConfig, X4xIch10, X4xPlatform};

/// What differs between the boards.
struct Variant {
    board: &'static str,
    product: &'static str,
    /// A second graphics slot, on the P45.
    second_peg: bool,
    floppy: bool,
}

const VARIANT: Variant = if cfg!(feature = "p5q-pro") {
    Variant {
        board: "asus-p5q-pro",
        product: "P5Q PRO",
        second_peg: true,
        floppy: true,
    }
} else {
    Variant {
        board: "asus-p5qc",
        product: "P5QC",
        second_peg: false,
        floppy: false,
    }
};

pub type Hardware = X4xIch10;
pub const BOARD_NAME: &str = VARIANT.board;
pub const PRODUCT: &str = VARIANT.product;
pub const HAS_FLOPPY: bool = VARIANT.floppy;
pub const BOARD_PACKAGE: &str = "fstart-board-asus-p5qc";
pub const PLATFORM: Platform = Platform::X86_64;
pub const COM1_BASE: u16 = 0x3f8;
pub const COM1_BAUD: u32 = 115_200;
pub const SUPERIO_BASE: u16 = 0x2e;
pub const HWMON_BASE: u16 = 0x290;
const FLASH_SIZE: u32 = 0x10_0000;

const NORTHBRIDGE: IntelX4xConfig = IntelX4xConfig {
    spd_addresses: [0x50, 0x51, 0x52, 0x53],
    peg: true,
    peg2: VARIANT.second_peg,
    ..IntelX4xConfig::new()
};

const SOUTHBRIDGE: IntelIch10Config = IntelIch10Config {
    // The router keeps its reset values, as with the vendor firmware.
    preserve_hardware_pirq: true,
    pci_bridge_routes: PCI_SLOTS,
    gpe0_en: 1 << 6,
    power_on_after_fail: 0,
    lpc_decode: LpcDecodeConfig {
        fixed_io: LpcFixedIoDecode {
            fdd: if VARIANT.floppy {
                Some(LpcFloppyDecode::Fdd3f0)
            } else {
                None
            },
            ..LpcDecodeConfig::new().fixed_io
        },
        generic_io: LpcDecodeConfig::new().generic_io.push(LpcGenericIoDecode {
            base: HWMON_BASE,
            size: 8,
        }),
    },
    hda: Some(AUDIO),
    sata: Some(SataConfig {
        mode: SataMode::Ahci,
        ports: 0x3f,
        hotplug_map: 0,
        clock_request: false,
        traffic_monitor: false,
    }),
    usb: Some(UsbConfig {
        ehci: [true; 2],
        uhci: [true; 6],
    }),
    // Three x1 slots, then the IDE and LAN controllers.
    pcie_ports: [true, true, true, false, true, true],
    pcie_slots: [true, true, true, false, false, false],
    gpio: gpio::GpioConfig::with_pins(PINS),
    disable_lan: true,
    ..ich10::config()
};

pub static P5QC_PLATFORM: X4xPlatform<IntelIch10Config> =
    X4xPlatform::new(NORTHBRIDGE, SOUTHBRIDGE);

impl fstart_platform_intel::facts::IntelBoardFacts for crate::Board {
    type Platform = Hardware;
    const CONFIG: &'static X4xPlatform<IntelIch10Config> = &P5QC_PLATFORM;
    const FACTS: fstart_platform_intel::facts::BoardFacts =
        fstart_platform_intel::facts::BoardFacts::new(
            FlashLayout::X86Legacy(X86LegacyFlashLayout { size: FLASH_SIZE }),
            FLASH_SIZE,
        )
        .with_memory_cache()
        .with_variable_storage();
}

/// The PCI slots behind the bridge, and the FireWire controller.
const PCI_SLOTS: &[PinRoute] = &[
    PinRoute::new(0, P::A, L::A),
    PinRoute::new(0, P::B, L::B),
    PinRoute::new(0, P::C, L::C),
    PinRoute::new(0, P::D, L::D),
    PinRoute::new(1, P::A, L::B),
    PinRoute::new(1, P::B, L::C),
    PinRoute::new(1, P::C, L::D),
    PinRoute::new(1, P::D, L::A),
    PinRoute::new(2, P::A, L::C),
    PinRoute::new(2, P::B, L::D),
    PinRoute::new(2, P::C, L::A),
    PinRoute::new(2, P::D, L::B),
    PinRoute::new(3, P::A, L::D),
];

const PINS: [gpio::GpioPin; 31] = {
    use gpio::GpioLevel::{High, Low};
    [
        gpio::input(1),
        gpio::input(6),
        gpio::input(7).inverted(),
        gpio::input(8),
        gpio::input(10).inverted(),
        gpio::input(12),
        gpio::input(13).inverted(),
        gpio::input(14),
        gpio::input(16),
        gpio::input(17),
        gpio::input(18),
        gpio::input(19),
        gpio::output(20, High),
        gpio::output(21, High),
        gpio::input(22),
        gpio::output(23, High),
        gpio::output(24, Low),
        gpio::output(27, Low),
        gpio::output(28, Low),
        gpio::output(32, High),
        gpio::output(33, High),
        gpio::output(34, Low),
        gpio::output(35, Low),
        gpio::input(36),
        gpio::output(37, Low),
        gpio::input(38),
        gpio::output(39, High),
        gpio::output(48, Low),
        gpio::output(49, High),
        gpio::input(56),
        gpio::output(57, High),
    ]
};

/// Realtek ALC1200.
const AUDIO: hda::HdaConfig = {
    use hda::{
        PinColor as C, PinConn as N, PinConnector as T, PinDevice as D, PinGeoLoc as G, PinLoc as L,
    };
    hda::HdaConfig::new().verb(
        hda::HdaVerbTable::new(0x10ec_0888, 0x1043_82fe)
            .pin(hda::pin_config(
                0x11,
                D::SpdifOut,
                N::Integrated,
                L::Internal,
                G::Special9,
                T::AtapiInternal,
                C::ColorUnknown,
                1,
                4,
                0,
            ))
            .pin(hda::pin_config(
                0x14,
                D::LineOut,
                N::Jack,
                L::External,
                G::Rear,
                T::StereoMono18,
                C::Green,
                0,
                1,
                0,
            ))
            .pin(hda::pin_config(
                0x15,
                D::LineOut,
                N::Jack,
                L::External,
                G::Rear,
                T::StereoMono18,
                C::Black,
                0,
                1,
                2,
            ))
            .pin(hda::pin_config(
                0x16,
                D::LineOut,
                N::Jack,
                L::External,
                G::Rear,
                T::StereoMono18,
                C::Orange,
                0,
                1,
                1,
            ))
            .pin(hda::pin_config(
                0x17,
                D::LineOut,
                N::Jack,
                L::External,
                G::Rear,
                T::StereoMono18,
                C::Grey,
                0,
                1,
                4,
            ))
            .pin(hda::pin_config(
                0x18,
                D::MicIn,
                N::Jack,
                L::External,
                G::Rear,
                T::StereoMono18,
                C::Pink,
                8,
                5,
                0,
            ))
            .pin(hda::pin_config(
                0x19,
                D::MicIn,
                N::Jack,
                L::External,
                G::Front,
                T::StereoMono18,
                C::Pink,
                13,
                6,
                0,
            ))
            .pin(hda::pin_config(
                0x1a,
                D::LineIn,
                N::Jack,
                L::External,
                G::Rear,
                T::StereoMono18,
                C::Blue,
                0,
                5,
                15,
            ))
            .pin(hda::pin_config(
                0x1b,
                D::HpOut,
                N::Jack,
                L::External,
                G::Front,
                T::StereoMono18,
                C::Green,
                13,
                2,
                0,
            ))
            .pin(hda::pin_config(
                0x1c,
                D::Cd,
                N::Nc,
                L::Internal,
                G::Special9,
                T::AtapiInternal,
                C::ColorUnknown,
                1,
                15,
                0,
            ))
            .pin(hda::pin_config(
                0x1d,
                D::Speaker,
                N::Nc,
                L::External,
                G::NA,
                T::Optical,
                C::White,
                6,
                0,
                1,
            ))
            .pin(hda::pin_config(
                0x1e,
                D::SpdifOut,
                N::Jack,
                L::External,
                G::Rear,
                T::Rca,
                C::Yellow,
                1,
                3,
                0,
            ))
            .pin(hda::pin_not_connected(0x1f, 0)),
    )
};

/// The console only.
pub fn early_superio_config() -> SuperIoConfig {
    SuperIoConfig {
        com1: Some(ComPortConfig {
            io_base: COM1_BASE,
            irq: 4,
            baud_rate: COM1_BAUD,
        }),
        ..SuperIoConfig::default()
    }
}

pub fn superio_config() -> SuperIoConfig {
    SuperIoConfig {
        keyboard: Some(KbcConfig {
            io_base: 0x60,
            io_ext: 0x64,
            irq: 1,
            enable_keyboard_irq: true,
        }),
        mouse: Some(MouseConfig { irq: 12 }),
        acpi_name: Some(hstr("SIO0")),
        ..early_superio_config()
    }
}
