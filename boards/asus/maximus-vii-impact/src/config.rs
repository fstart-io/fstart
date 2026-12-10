// SPDX-License-Identifier: MIT OR Apache-2.0
//! Maximus VII Impact platform facts, flash layout, display policy and PCH
//! wiring (coreboot `asus/maximus_vii_series` with its `maximus_vii_impact`
//! variant: devicetree.cb, gpio.c, romstage.c, hda_verb.c).

use fstart_core::{
    ConstVec, FlashLayout, IntelIfdFlashLayout, IntelIfdRegion as Kind,
    IntelIfdRegionConfig as Region,
};
use fstart_driver_intel::{
    gma::{FallbackMode, OutputConfig, Port, framebuffer::FramebufferConfig},
    southbridge::{
        gpio_ich::{self as gpio, GpioLevel::*},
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

/// The VBT's two child devices: DisplayPort (dual mode) on DDI-B and HDMI on
/// DDI-D. A passive DP-to-HDMI adapter makes DDI-B HDMI.
pub const DISPLAY: IgdDisplayPolicy = IgdDisplayPolicy {
    outputs: &[
        OutputConfig {
            port: Port::DpB,
            enabled: true,
        },
        OutputConfig {
            port: Port::HdmiA,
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
        // The descriptor in ASUS's BIOS 3003 capsule (ifdtool -d); coreboot's
        // CBFS_SIZE 0x680000 fills the same BIOS region.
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
                    size: 0x17d000,
                })
                .push(Region {
                    kind: Kind::Bios,
                    offset: 0x180000,
                    size: 0x680000,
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
    // Channel 0 and 1 slot 0.
    c.northbridge.slots = [
        [Slot::SmBus(0x50), Slot::Empty],
        [Slot::SmBus(0x52), Slot::Empty],
    ];
    // PEG x16 slot on 01.0; the M.2 socket on 01.2 (x8/x4/x4 bifurcation).
    c.northbridge.peg = [Some(Peg::DEFAULT), None, Some(Peg::DEFAULT)];
    c.northbridge.igd.vbt = Some(VbtSource::ffs("data.vbt"));
    c.northbridge.igd.display = Some(DISPLAY);
    c.northbridge.igd.panel.hotplug = [4, 0, 4];
    c.southbridge.lpc_generic_io = &[
        // Super I/O hardware monitor.
        LpcGenericIoDecode {
            base: HWM_BASE,
            size: 0x8,
        },
        // The ROG embedded controller (ASUS GamingEC).
        LpcGenericIoDecode {
            base: 0x68,
            size: 0x8,
        },
    ];
    // Kconfig SERIRQ_CONTINUOUS_MODE: the NCT6791D sends IRQ1/IRQ12 by SERIRQ.
    c.southbridge.serirq_continuous = true;
    // The devicetree leaves xhci_default 0 and turns 1f.6 off.
    c.southbridge.xhci_default = false;
    c.southbridge.thermal_enabled = false;
    c.southbridge.gpe0_en = [0x4000_2246, 0, 0, 0];
    c.southbridge.sata_port_map = 0x3f;
    c.southbridge.sata_gen3_dtle = [Some(2); 2];
    // RP1 and RP4 (mini-PCIe WiFi).
    c.southbridge.pcie_ports = 0b1001;
    c.southbridge.gbe = true;
    c.southbridge.hda = Some(&ALC1150);
    c.southbridge.usb2 = &USB2;
    c.southbridge.usb3 = &USB3;
    // Kconfig USBDEBUG_HCD_INDEX 2.
    c.southbridge.ehci_debug_controller = Some(EhciController::Ehci2);
    c.build()
};

/// The devicetree's `subsystemid 0x1043 0x8534 inherit`, with GbE and HDA
/// overridden.
const SUBSYSTEM_IDS: &[PciSubsystemId] = {
    const fn id(device: u8, function: u8, subsystem: u16) -> PciSubsystemId {
        PciSubsystemId::new(device, function, 0x1043, subsystem)
    }
    &[
        id(0x00, 0, 0x8534),
        id(0x01, 0, 0x8534),
        id(0x01, 2, 0x8534),
        id(0x02, 0, 0x8534),
        id(0x03, 0, 0x8534),
        id(0x14, 0, 0x8534),
        id(0x16, 0, 0x8534),
        id(0x19, 0, 0x85c4),
        id(0x1a, 0, 0x8534),
        id(0x1b, 0, 0x8603),
        id(0x1c, 0, 0x8534),
        id(0x1c, 3, 0x8534),
        id(0x1d, 0, 0x8534),
        id(0x1f, 0, 0x8534),
        id(0x1f, 2, 0x8534),
        id(0x1f, 3, 0x8534),
    ]
};

/// coreboot `gpio.c`. Unlisted pads keep their native function.
static GPIO: GpioConfig = {
    use gpio::{input, output};
    let mut c = GpioConfig::new();
    let pins = [
        input(0),
        input(1),
        input(2).inverted(),
        input(3),
        input(4).inverted(),
        input(5),
        input(6).inverted(),
        input(7),
        output(8, High).rsmrst(),
        input(13).inverted(),
        input(14).inverted(),
        output(15, Low),
        input(17),
        input(18),
        input(19),
        input(20),
        input(21),
        input(22),
        input(23),
        output(24, Low),
        input(25),
        input(26),
        input(27),
        output(28, Low),
        input(29),
        input(30),
        input(31),
        output(32, High),
        output(33, High),
        input(34),
        input(35),
        input(36),
        input(37),
        input(38),
        input(39),
        input(44),
        input(45),
        input(46),
        output(48, Low),
        input(50),
        output(51, High),
        input(52),
        output(53, High),
        input(54),
        output(55, High),
        input(57),
        input(68),
        input(69),
        input(70),
        input(71),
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
    const fn port(length: u16, oc_pin: Option<u8>, location: Location) -> Usb2Port {
        Usb2Port {
            length,
            enabled: true,
            oc_pin,
            location,
        }
    }
    [
        port(0x40, Some(0), BackPanel),
        port(0x40, None, Flex),
        port(0x110, Some(1), BackPanel),
        port(0x110, Some(1), BackPanel),
        port(0x110, Some(2), BackPanel),
        port(0x40, Some(2), BackPanel),
        port(0x140, Some(3), BackPanel),
        port(0x40, Some(3), BackPanel),
        port(0x110, Some(4), BackPanel),
        port(0x110, Some(4), BackPanel),
        port(0x40, Some(5), BackPanel),
        port(0x40, Some(5), BackPanel),
        port(0x40, Some(6), BackPanel),
        port(0x40, Some(6), BackPanel),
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

/// Realtek ALC1150 on the SupremeFX Impact II card (coreboot `hda_verb.c`).
/// NID 0x17's `0x4007c000` has a reserved colour, so it goes in raw.
static ALC1150: HdaConfig = {
    let pin_17 = hda_pin_cfg(0, 0x17, 0x4007_c000);
    let mut codec = HdaVerbTable::new(0x10ec_0900, 0x1043_8603)
        .pin(nc(0x11, 0))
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
        .pin(nc(0x15, 0))
        .pin(nc(0x16, 0))
        .pin(jack(
            0x18,
            D::MicIn,
            G::Rear,
            T::StereoMono18,
            C::Pink,
            0,
            5,
            0,
        ))
        .pin(jack(
            0x19,
            D::MicIn,
            G::Front,
            T::StereoMono18,
            C::Pink,
            0,
            6,
            0,
        ))
        .pin(jack(
            0x1a,
            D::LineIn,
            G::Rear,
            T::StereoMono18,
            C::Blue,
            0,
            5,
            15,
        ))
        .pin(jack(
            0x1b,
            D::HpOut,
            G::Front,
            T::StereoMono18,
            C::Green,
            0,
            1,
            15,
        ))
        .pin(jack(
            0x1e,
            D::SpdifOut,
            G::Rear,
            T::Optical,
            C::Orange,
            1,
            4,
            0,
        ));
    let mut i = 0;
    while i < pin_17.len() {
        codec = codec.extra_verb(pin_17[i]);
        i += 1;
    }
    HdaConfig::new().verb(codec)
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
