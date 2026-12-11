// SPDX-License-Identifier: MIT OR Apache-2.0
//! Z97E-ITX/ac platform facts, flash layout, display policy and PCH wiring
//! (coreboot `asrock/z97e-itx_ac` devicetree.cb, gpio.c, romstage.c,
//! hda_verb.c and gma-mainboard.ads).

use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::{
    gma::{FallbackMode, OutputConfig, Port, framebuffer::FramebufferConfig},
    southbridge::{
        gpio_ich::{self as gpio, GpioLevel::*, GpioMode, GpioPin, GpioReset},
        hda::{
            HdaConfig, HdaVerbTable, PinColor as C, PinConn as K, PinConnector as T,
            PinDevice as D, PinGeoLoc as G, PinLoc as L, hda_pin_cfg, pin_config as pin,
            pin_not_connected as nc,
        },
    },
};
use fstart_platform_intel::{
    facts::{BoardFacts, IntelBoardFacts, PciSubsystemId},
    haswell::{
        self as hsw, EhciController, GpioConfig, Gpios, Location, LpcGenericIoDecode, Peg, Slot,
        Usb2Port, Usb3Port,
    },
    igd::{IgdDisplayPolicy, VbtSource},
};

pub const SUPERIO_PNP_BASE: u16 = 0x2e;
pub const HWM_BASE: u16 = 0x290;

/// libgfxinit `DP2, HDMI1, HDMI2, HDMI3, Analog`. DDI-B is the DVI-I digital
/// link, DDI-C the DisplayPort connector (DP or dual-mode HDMI), DDI-D the
/// HDMI connector, the PCH DAC the DVI-I analog pins. VGA comes first: only
/// pipe A reaches the DAC. Its EDID shares DDI-B's DDC pins, which the VBT
/// names (CRT DDC pin 5); the EDID's analog/digital bit picks VGA or DVI-D.
pub const DISPLAY: IgdDisplayPolicy = IgdDisplayPolicy {
    outputs: &[
        OutputConfig {
            port: Port::Vga,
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
    ],
    framebuffer: FramebufferConfig::edid(FallbackMode {
        width: 1024,
        height: 768,
        refresh_hz: 60,
    }),
};

impl IntelBoardFacts for crate::Board {
    type Platform = hsw::HaswellTrad;
    const CONFIG: &'static hsw::Config<false> = &PLATFORM;
    const FACTS: BoardFacts = {
        // The descriptor in ASRock's BIOS 2.20 update (ifdtool -d).
        const FD: Region = Region {
            kind: Kind::Descriptor,
            offset: 0,
            size: 0x1000,
        };
        let layout = IntelIfdFlashLayout::new(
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
                    size: 0x1fd000,
                })
                .push(Region {
                    kind: Kind::Bios,
                    offset: 0x200000,
                    size: 0x600000,
                }),
        );
        BoardFacts::new(FlashLayout::IntelIfd(layout), 0x800000)
            .with_data_assets(&["data.vbt"])
            .with_memory_cache()
    };
}

pub static PLATFORM: hsw::Config<false> = {
    let mut c = hsw::Config::new(Gpios::Traditional(&GPIO));
    c.subsystem_ids = SUBSYSTEM_IDS;
    // Channel 0 and 1 slot 0; the slot-1 positions are not populated.
    c.northbridge.slots = [
        [Slot::SmBus(0x50), Slot::Empty],
        [Slot::SmBus(0x52), Slot::Empty],
    ];
    c.northbridge.peg = [Some(Peg::DEFAULT), None, None];
    c.northbridge.igd.vbt = Some(VbtSource::ffs("data.vbt"));
    c.northbridge.igd.display = Some(DISPLAY);
    c.northbridge.igd.panel.hotplug = [4, 4, 4];
    c.northbridge.igd.panel.ddi_e_connected = true;
    c.southbridge.lpc_generic_io = &[LpcGenericIoDecode {
        base: HWM_BASE,
        size: 0x10,
    }];
    // Kconfig SERIRQ_CONTINUOUS_MODE: the NCT6776 sends IRQ1/IRQ12 by SERIRQ.
    c.southbridge.serirq_continuous = true;
    // The devicetree leaves xhci_default 0 (ports stay on EHCI until the OS
    // takes them) and turns 1f.6 off.
    c.southbridge.xhci_default = false;
    c.southbridge.thermal_enabled = false;
    c.southbridge.gpe0_en = [0x4000_2046, 0, 0, 0];
    c.southbridge.sata_port_map = 0x3f;
    c.southbridge.sata_gen3_dtle = [Some(2); 2];
    // RP1 M.2, RP4 mini-PCIe WiFi. The descriptor's PCHSTRP9 (0xf0544a81)
    // configures RP1-4 as 1x2 + 2x1, so RP2 is RP1's second lane.
    c.southbridge.pcie_ports = 0b1001;
    c.southbridge.gbe = true;
    c.southbridge.hda = Some(&ALC1150);
    c.southbridge.usb2 = &USB2;
    c.southbridge.usb3 = &USB3;
    // Kconfig USBDEBUG_HCD_INDEX 1: the top USB 2.0 port above PS/2.
    c.southbridge.ehci_debug_controller = Some(EhciController::Ehci1);
    c.build()
};

const SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn id(device: u8, function: u8, subsystem: u16) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x1849, subsystem)
    }
    &[
        id(0x00, 0, 0x0c00),
        id(0x01, 0, 0x0c01),
        id(0x02, 0, 0x0412),
        id(0x03, 0, 0x0c0c),
        id(0x14, 0, 0x8cb1),
        id(0x19, 0, 0x15a1),
        id(0x1a, 0, 0x8cad),
        id(0x1b, 0, 0x1150),
        id(0x1c, 0, 0x8c90),
        id(0x1c, 3, 0x8c96),
        id(0x1d, 0, 0x8ca6),
        id(0x1f, 0, 0x8cc4),
        id(0x1f, 2, 0x8c82),
        id(0x1f, 3, 0x8ca2),
    ]
};

/// coreboot `gpio.c`. Unlisted pads keep their native function.
static GPIO: GpioConfig = {
    use gpio::{input, output};
    let mut c = GpioConfig::new();
    let pins = [
        input(0),
        input(1),
        input(6),
        input(7),
        // USE_SEL[8] is hardwired to GPIO; coreboot leaves it a low output.
        GpioPin {
            mode: GpioMode::Native,
            reset: GpioReset::Rsmrst,
            ..output(8, Low)
        },
        input(13).inverted(),
        output(15, Low),
        input(17),
        output(24, Low),
        input(27),
        output(28, Low),
        input(31),
        output(32, High),
        output(33, High),
        input(34),
        output(35, Low),
        output(45, High),
        input(50),
        output(51, High),
        input(52),
        output(53, High),
        input(54),
        output(55, High),
        input(57),
        input(68),
        input(69),
        input(72),
    ];
    let mut i = 0;
    while i < pins.len() {
        c = c.pin(pins[i]);
        i += 1;
    }
    c
};

/// coreboot `romstage.c` `mainboard_usb2_ports`.
const USB2: [Usb2Port; 14] = {
    use Location::*;
    const fn port(length: u16, oc: u8, location: Location) -> Usb2Port {
        Usb2Port {
            length,
            enabled: true,
            oc_pin: Some(oc),
            location,
        }
    }
    [
        port(0x40, 0, Flex),
        port(0x40, 0, Flex),
        port(0x110, 1, BackPanel),
        port(0x110, 1, BackPanel),
        port(0x40, 2, Flex),
        port(0x40, 2, Flex),
        port(0x40, 3, Flex),
        port(0x40, 3, Flex),
        port(0x110, 4, BackPanel),
        port(0x110, 4, BackPanel),
        port(0x140, 5, BackPanel),
        port(0x140, 5, BackPanel),
        port(0x40, 6, Flex),
        port(0x40, 6, Flex),
    ]
};

/// coreboot `romstage.c` `mainboard_usb3_ports`.
const USB3: [Usb3Port; 6] = {
    const fn port(oc: u8) -> Usb3Port {
        Usb3Port {
            enabled: true,
            oc_pin: Some(oc),
        }
    }
    [port(0), port(0), port(1), port(1), port(2), port(2)]
};

/// Realtek ALC1150: coreboot `hda_verb.c` pins, which equal the vendor
/// BIOS's front-panel-HD table (HDAudioSmi), plus what that table adds: the
/// NID 0x1d customization word and four processing coefficients on NID 0x20.
/// No PC beep verbs.
static ALC1150: HdaConfig = {
    let pin_1d = hda_pin_cfg(0, 0x1d, 0x4025_e601);
    let coefficients = [
        0x0205_0006,
        0x0204_2000,
        0x0205_001d,
        0x0204_8282,
        0x0205_0004,
        0x0204_03f1,
        0x0205_0013,
        0x0204_0000,
    ];
    let mut codec = HdaVerbTable::new(0x10ec_0900, 0x1849_1150);
    let mut i = 0;
    while i < pin_1d.len() {
        codec = codec.extra_verb(pin_1d[i]);
        i += 1;
    }
    let mut i = 0;
    while i < coefficients.len() {
        codec = codec.extra_verb(coefficients[i]);
        i += 1;
    }
    HdaConfig::new().verb(
        codec
            .pin(pin(
                0x11,
                D::LineOut,
                K::Nc,
                L::External,
                G::NA,
                T::Unknown,
                C::ColorUnknown,
                0,
                0,
                0,
            ))
            .pin(jack(
                0x14,
                D::LineOut,
                G::Rear,
                T::StereoMono18,
                C::Green,
                0,
                1,
                0,
            ))
            .pin(jack(
                0x15,
                D::LineOut,
                G::Rear,
                T::StereoMono18,
                C::Black,
                0,
                1,
                2,
            ))
            .pin(jack(
                0x16,
                D::LineOut,
                G::Rear,
                T::StereoMono18,
                C::Orange,
                0,
                1,
                1,
            ))
            .pin(nc(0x17, 0))
            .pin(jack(
                0x18,
                D::MicIn,
                G::Rear,
                T::StereoMono18,
                C::Pink,
                0,
                4,
                0,
            ))
            .pin(jack(
                0x19,
                D::MicIn,
                G::Front,
                T::StereoMono18,
                C::Pink,
                0,
                5,
                0,
            ))
            .pin(jack(
                0x1a,
                D::LineIn,
                G::Rear,
                T::StereoMono18,
                C::Blue,
                0,
                4,
                15,
            ))
            .pin(jack(
                0x1b,
                D::HpOut,
                G::Front,
                T::StereoMono18,
                C::Green,
                0,
                2,
                0,
            ))
            .pin(jack(
                0x1e,
                D::SpdifOut,
                G::Rear,
                T::Optical,
                C::Black,
                1,
                3,
                0,
            )),
    )
};

/// A chassis jack; `misc` 0 = presence detect, 1 = no presence detect.
#[allow(clippy::too_many_arguments)]
const fn jack(
    nid: u8,
    device: D,
    geo: G,
    connector: T,
    color: C,
    misc: u8,
    group: u8,
    seq: u8,
) -> fstart_driver_intel::southbridge::hda::PinConfig {
    pin(
        nid,
        device,
        K::Jack,
        L::External,
        geo,
        connector,
        color,
        misc,
        group,
        seq,
    )
}

#[cfg(test)]
mod tests {
    use fstart_driver_intel::gma::{Cpu, caps_for};

    /// The display policy names only ports desktop Haswell drives, or the
    /// GMA driver rejects all of it before probing.
    #[test]
    fn display_ports_are_haswell_ports() {
        let ports = caps_for(Cpu::Haswell).ports;
        for output in super::DISPLAY.outputs {
            assert!(ports.contains(&output.port), "{:?}", output.port);
        }
    }
}
