// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the lotus adds to the tables: the Framework EC under the eSPI
//! bridge (with thermal sensors, AC/DC and STT `ALIB` hooks, s2idle and
//! sleep notifications), the I2C HID devices, the EC's UCSI mailbox,
//! xHCI `_UPC`/`_PLD` port metadata, NVMe `StorageD3Enable`, expansion bay
//! `Prepared` devices, iGPU `_DOD`/`LCD`, and GPIO `_AEI`/`_EVT` wake pins.
//!
//! The EC is a ChromeEC fork ([`EC`]): its ACPI EC at 0x62/0x66 raises
//! its SCI on GPIO 7, GEVENT 11, GPE 0x0B (the vendor's `EC0._GPE`, EC
//! `CONFIG_PLATFORM_EC_SCI_GPIO`), its memory map is at 0xE00, and the
//! Framework fields above it at 0xF00 (`customized_shared_memory.h`).
extern crate alloc;

use alloc::{vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{Arg, Method, MethodCall, Name, PackageBuilder, Path, Return},
    aml_linker::{device_vec, scope_vec},
    usb::{Pld, PldPanel, UpcType},
};
use fstart_driver_amd::fch::{
    aml::FchAcpi,
    gpio::{Pad, Pull, Trigger},
};
use fstart_driver_chromeec::{
    acpi::{Ec, Host},
    framework::acpi::{self as framework, Connector, Trips},
};
use fstart_platform_amd::acpi::{mobile, prt::Bridge};
use fstart_platform_amd::board::i2c::{Device as I2cDevice, GpioInterrupt};
use fstart_platform_amd::phoenix::{
    I2cBus,
    acpi::{display, port_path, routed, storage},
};

use crate::{bay::Prepared, pcie};

/// Unit 516's 2280 slot at 02.4, as MPIO placed it. Only the host uses this.
pub const SSD_BASELINE: storage::PhysicalPort = storage::PhysicalPort {
    wrapper: 1,
    local: 1,
};

/// The EC as the vendor's DSDT and coreboot's lotus port describe it,
/// waking on its SCI. Keyboard and touchpad are USB and I2C: no 8042, no
/// MKBP, no PD device of ChromeOS's (the PD controllers are the EC's, seen
/// through UCSI).
pub const EC: Ec = Ec {
    host: Host::Framework,
    sci_gpe: SCI_GEVENT,
    wake_gpe: Some(SCI_GEVENT),
    mkbp: false,
    pd: false,
    tablet_mode: false,
    keyboard_backlight: false,
};

/// GEVENT (and GPE) of the EC's SCI line, GPIO 7.
const SCI_GEVENT: u8 = 11;

/// The EC's SCI line as an edge-low SCI source, GEVENT 11 to GPE 0x0B
/// (vendor `$A11` event 11: `sci_trigger_high=false, sci_level=false`),
/// preserving the `$A10` pull-up on pin 7 (`0x08a2`).
pub static SCI_PADS: [Pad; 1] = [Pad::sci(7, Pull::Up, Trigger::EdgeLow)];

/// The I2C HID devices, as the vendor's DSDT and coreboot's lotus port
/// have them: the EC's sensor hub on I2C0 and the touchpad on I2C3, both
/// interrupting level-low.
pub static I2C: [I2cBus; 2] = [
    I2cBus {
        controller: 0,
        speed_hz: 400_000,
        devices: &[I2cDevice {
            name: "ECSH",
            ids: &["FRMW0003", "PNP0C50"],
            uid: 5,
            address: 0x51,
            interrupt: Some(GpioInterrupt::Level {
                pin: 84,
                active_low: true,
            }),
            hid_descriptor_register: Some(0x55),
        }],
    },
    I2cBus {
        controller: 3,
        speed_hz: 400_000,
        devices: &[I2cDevice {
            name: "TPAD",
            ids: &["PIXA3854", "PNP0C50"],
            uid: 6,
            address: 0x2c,
            interrupt: Some(GpioInterrupt::Level {
                pin: 8,
                active_low: true,
            }),
            hid_descriptor_register: Some(0x20),
        }],
    },
];

/// What the FCH reads back on the unit for the SoC's devices, for the host
/// checks: UART0, I2C0 and I2C3 running on IRQs of their own, the GPIO
/// controller on IRQ 7.
pub fn fch_baseline() -> FchAcpi {
    use fstart_driver_amd::fch::aml::{I2c, Uart};
    FchAcpi {
        uarts: [Uart { index: 0, irq: 3 }].into_iter().collect(),
        i2c: [I2c { index: 0, irq: 10 }, I2c { index: 3, irq: 6 }]
            .into_iter()
            .collect(),
        gpio_irq: Some(7),
        ..Default::default()
    }
}

/// I/O the FCH forwards to the EC over eSPI: its ACPI EC, the ChromeEC
/// host command ports, the memory map and the Framework fields.
const EC_IO: [(u16, u16); 5] = [
    (0x62, 1),
    (0x66, 1),
    (0x200, 8),
    (0x800, 0x100),
    (FRAMEWORK_MEMMAP, 0x200),
];

/// The EC's memory map, then at +0x100 the Framework fields.
const FRAMEWORK_MEMMAP: u16 = Host::Framework.memmap();

const BOARD: Trips = Trips {
    hot: 0x10ec,
    critical: 0x1150,
    clamp_invalid: true,
};
const GPU: Trips = Trips {
    hot: 0x1218,
    critical: 0x12e0,
    clamp_invalid: false,
};
const SENSORS: [Trips; 8] = [BOARD, BOARD, BOARD, BOARD, GPU, GPU, GPU, GPU];

/// The lotus's tables: the EC (with its power notifications) below
/// the eSPI bridge, `\_SB.MS0X` for the SoC's PEP, the UCSI device on
/// `mailbox`, thermal zones `\_TZ.TZ00..TZ03` (+ `TZ04..TZ07` for dGPU),
/// xHCI `_UPC`/`_PLD`, NVMe `StorageD3Enable`, expansion bay devices,
/// iGPU `_DOD`/`LCD_`, GPIO `_AEI`/`_EVT`, and `\_PTS`/`\_WAK`.
pub fn acpi(
    mailbox: u32,
    bay: Prepared,
    bridges: &[Bridge],
    ssd: Option<storage::PhysicalPort>,
) -> Result<fstart_platform_amd::acpi::Board, AmlError> {
    let trips = if matches!(bay, Prepared::Gpu { .. }) {
        &SENSORS[..]
    } else {
        &SENSORS[..4]
    };
    use crate::stt;
    let power = framework::PowerHooks {
        ac_changed: "\\_SB_.ACDC",
        profile_changed: "\\_SB_.STTP",
    };
    let lpc_aml = framework::lpc_aml(&EC, trips, Some(power))?;
    let connectors = UCSI_CONNECTORS
        .iter()
        .chain(matches!(bay, Prepared::Gpu { usb_c: true }).then_some(&UCSI_GPU_CONNECTOR));
    let mut sb_aml = framework::modern_standby()?;
    sb_aml.extend(mobile::power(&stt::PARAM_IDS, &stt::PROFILES, &stt::INDEX)?);
    sb_aml.extend(mobile::pmf(60)?);
    sb_aml.extend(framework::ucsi(mailbox, connectors)?);
    sb_aml.extend(framework::thermal_zones(trips)?);
    sb_aml.extend(usb_ports()?);
    // A fitted module determines the wiring, not which root ports PCI
    // exposed. Never extend a missing bridge, e.g. a half-full dual bay.
    if routed(bridges, pcie::SSD_2280) {
        let reset = ssd.map(|p| (crate::gpio::SSD_RESET, p));
        sb_aml.extend(scope_vec(
            &port_path(pcie::SSD_2280)?,
            &storage::nvme(pcie::SSD_2280, reset)?,
        )?);
    }
    let mut bay_wake = Vec::new();
    let bay_ports: &[_] = match bay {
        Prepared::DualX4 => &[pcie::BAY_SSD1, pcie::BAY_SSD2],
        Prepared::Gpu { .. } => &[pcie::GPU],
        Prepared::Empty | Prepared::BayOff => &[],
    };
    for &port in bay_ports.iter().filter(|&&p| routed(bridges, p)) {
        let path = port_path(port)?;
        let body = if port == pcie::GPU {
            expansion_bay()?
        } else {
            storage::nvme(port, None)?
        };
        sb_aml.extend(scope_vec(&path, &body)?);
        bay_wake.push(path);
    }
    sb_aml.extend(igpu_display()?);
    let targets: Vec<_> = bay_wake.iter().map(|p| p.as_str()).collect();
    sb_aml.extend(gpio_events(&targets)?);
    sb_aml.extend(framework::sleep()?);

    Ok(fstart_platform_amd::acpi::Board {
        lpc_aml,
        sb_aml,
        peripheral_io: EC_IO.to_vec(),
        ..Default::default()
    })
}

/// Framework 16 Type-C connectors (vendor `SSDT_UsbCTabl`).
const UCSI_CONNECTORS: [Connector; 4] = [
    Connector {
        name: "CR01",
        adr: 1,
        group: (3, 1),
        upc: UpcType::CUsb2SsSwitch, // JUSB1 (USB4 IP0)
    },
    Connector {
        name: "CR02",
        adr: 2,
        group: (0, 2),
        upc: UpcType::CUsb2Ss, // JUSB2 (XHC0)
    },
    Connector {
        name: "CR03",
        adr: 3,
        group: (0, 1),
        upc: UpcType::CUsb2SsSwitch, // JUSB5 (XHC0 DP-alt)
    },
    Connector {
        name: "CR04",
        adr: 4,
        group: (4, 1),
        upc: UpcType::CUsb2SsSwitch, // JUSB6 (USB4 IP1)
    },
];

/// Optional 5th Type-C connector on GPU expansion bay modules (`BTYP == 5`).
const UCSI_GPU_CONNECTOR: Connector = Connector {
    name: "CR05",
    adr: 5,
    group: (0, 3),
    upc: UpcType::CUsb2Ss,
};

/// Emit `_UPC` + `_PLD` for a USB port; supports non-connectable (`0x00`) ports.
fn usb_port_meta(connectable: bool, upc: UpcType, mut pld: Pld, visible: bool) -> Vec<u8> {
    pld.visible = visible;
    fstart_acpi::usb::port_aml_with_connection(None, upc, &pld, connectable)
}

/// Framework 16 xHCI port `_UPC`/`_PLD` matching [`UCSI_CONNECTORS`] group
/// tokens (`3:1`, `0:2`, `0:1`, `4:1`) so Linux links Type-C ports to USB hubs.
fn usb_ports() -> Result<Vec<u8>, AmlError> {
    let mut out = Vec::new();

    // RP81.XHC0: RHUB with PRT1..PRT7.
    let mut xhc0_ports = Vec::new();
    Name::new("_ADR".into(), &0u32).to_aml_bytes(&mut xhc0_ports);
    for (name, adr, upc, visible, group) in [
        ("PRT1", 1u32, UpcType::CUsb2SsSwitch, true, (0, 1)),
        ("PRT2", 2, UpcType::A, false, (0, 2)),
        ("PRT3", 3, UpcType::A, false, (0, 3)),
        ("PRT4", 4, UpcType::A, false, (0, 4)),
        ("PRT5", 5, UpcType::Internal, false, (0, 5)),
        ("PRT6", 6, UpcType::CUsb2SsSwitch, true, (0, 1)),
        ("PRT7", 7, UpcType::Usb3A, false, (0, 2)),
    ] {
        let mut p = Vec::new();
        Name::new("_ADR".into(), &adr).to_aml_bytes(&mut p);
        p.extend(usb_port_meta(true, upc, Pld::for_upc(upc, group), visible));
        xhc0_ports.extend(device_vec(name, &p)?);
    }
    out.extend(scope_vec(
        "\\_SB_.PCI0.RP81.XHC0",
        &device_vec("RHUB", &xhc0_ports)?,
    )?);

    // RP81.XHC1: RHUB with PRT1 (webcam, front panel) and PRT2 (not connectable).
    let mut xhc1_ports = Vec::new();
    Name::new("_ADR".into(), &0u32).to_aml_bytes(&mut xhc1_ports);
    let mut cam_pld = Pld::for_upc(UpcType::Internal, (1, 1));
    cam_pld.panel = PldPanel::Front;
    for (name, adr, connectable, pld) in [
        ("PRT1", 1u32, true, cam_pld),
        ("PRT2", 2, false, Pld::for_upc(UpcType::Internal, (1, 1))),
    ] {
        let mut p = Vec::new();
        Name::new("_ADR".into(), &adr).to_aml_bytes(&mut p);
        p.extend(usb_port_meta(connectable, UpcType::Internal, pld, false));
        xhc1_ports.extend(device_vec(name, &p)?);
    }
    out.extend(scope_vec(
        "\\_SB_.PCI0.RP81.XHC1",
        &device_vec("RHUB", &xhc1_ports)?,
    )?);

    // RP83.XHC3 / XHC4: SoC already emits `RHUB` + `RHUB.PRT2` (USB4 `_DSD`),
    // so add `PRT1` under `RHUB` and scope `PRT2` for `_UPC`/`_PLD`.
    for (xhc, group) in [
        ("\\_SB_.PCI0.RP83.XHC3.RHUB", (3u8, 1u8)),
        ("\\_SB_.PCI0.RP83.XHC4.RHUB", (4u8, 1u8)),
    ] {
        let meta = usb_port_meta(
            true,
            UpcType::CUsb2SsSwitch,
            Pld::for_upc(UpcType::CUsb2SsSwitch, group),
            true,
        );
        let mut prt1 = Vec::new();
        Name::new("_ADR".into(), &1u32).to_aml_bytes(&mut prt1);
        prt1.extend_from_slice(&meta);
        let mut body = device_vec("PRT1", &prt1)?;
        body.extend(scope_vec("PRT2", &meta)?);
        out.extend(scope_vec(xhc, &body)?);
    }

    Ok(out)
}

/// Expansion bay `Prepared::Gpu` (`RP11`, `00:01.1`): BOCO `PowerResource`
/// holding/releasing the PCIe link via `ALIB(0x12/0x13)` and the Navi 33
/// `SWUS.SWDS.{VGA_,HDAU}` switch hierarchy.
fn expansion_bay() -> Result<Vec<u8>, AmlError> {
    let mut body = Vec::new();
    // ALIB maps the bridge's devfn to the lower lane assigned by MPIO.
    let devfn = fstart_pci::devfn(pcie::GPU.device, pcie::GPU.function);
    let hold_call = MethodCall::new(Path::new("\\_SB_.ALIB"), vec![&Arg(0), &devfn]);
    let ret = Return::new(&hold_call);
    Method::new("MPHL".into(), 1, false, vec![&ret]).to_aml_bytes(&mut body);

    body.extend_from_slice(&acpi_dsl! {
        Name("_S0W", 4u8);
        PowerResource("DGPU", 0u8, 0u16) {
            Name("PSTA", 1u8);
            Method("_STA", 0, NotSerialized) { Return(PSTA); }
            Method("_ON", 0, Serialized) {
                If (PSTA == 0u8) {
                    If (MPHL(0x13u32) == 1u32) {
                        PSTA = 1u8;
                    }
                }
            }
            Method("_OFF", 0, Serialized) {
                If (PSTA == 1u8) {
                    If (MPHL(0x12u32) == 1u32) {
                        PSTA = 0u8;
                    }
                }
            }
        }
        Device("SWUS") {
            Name("_ADR", 0u32);
            Method("_RMV", 0, NotSerialized) { Return(0u8); }
            Device("SWDS") {
                Name("_ADR", 0u32);
                Device("VGA_") {
                    Name("_ADR", 0u32);
                }
                Device("HDAU") {
                    Name("_ADR", 1u32);
                }
            }
        }
    });

    let mut pr = PackageBuilder::new();
    pr.add_element(&Path::new("DGPU"));
    Name::new("_PR0".into(), &pr).to_aml_bytes(&mut body);
    Name::new("_PR3".into(), &pr).to_aml_bytes(&mut body);

    Ok(body)
}

fn igpu_display() -> Result<Vec<u8>, AmlError> {
    let outputs = [
        0x0001_0110u32,
        0x0001_0210,
        0x0001_0220,
        0x0001_0230,
        0x0001_0240,
        0x0003_1000,
        0x0003_2000,
    ];
    display::panel(&outputs, 0x0110, 90, 60, (2..=100).step_by(2))
}

fn gpio_events(pin2_targets: &[&str]) -> Result<Vec<u8>, AmlError> {
    use Trigger::*;
    use fstart_driver_amd::fch::aml::wake::{self, WakePin};
    use fstart_driver_amd::fch::gpio::Pin;
    wake::gpio_events(&[
        WakePin {
            pin: Pin(0x3a),
            trigger: LevelHigh,
            targets: &["\\_SB_.PCI0.RP81.XHC0"],
        },
        WakePin {
            pin: Pin(0x3b),
            trigger: LevelHigh,
            targets: &["\\_SB_.PCI0.RP81.XHC1"],
        },
        WakePin {
            pin: Pin(0x3d),
            trigger: LevelHigh,
            targets: &["\\_SB_.PCI0.RP81"],
        },
        WakePin {
            pin: Pin(0x3e),
            trigger: LevelHigh,
            targets: &["\\_SB_.PCI0.RP81"],
        },
        WakePin {
            pin: Pin(2),
            trigger: EdgeLow,
            targets: pin2_targets,
        },
        WakePin {
            pin: Pin(6),
            trigger: EdgeLow,
            targets: &["\\_SB_.PCI0.RP22"],
        },
        WakePin {
            pin: Pin(0x12),
            trigger: EdgeLow,
            targets: &["\\_SB_.PCI0.RP22"],
        },
        WakePin {
            pin: Pin(0x36),
            trigger: EdgeHigh,
            targets: &["\\_SB_.PCI0.RP81"],
        },
    ])
}
