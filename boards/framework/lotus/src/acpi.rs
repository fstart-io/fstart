// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the lotus adds to the tables: the Framework EC under the eSPI
//! bridge (with thermal sensors, AC/DC and STT `ALIB` hooks, s2idle and
//! sleep notifications), the I2C HID devices, the EC's UCSI mailbox,
//! xHCI `_UPC`/`_PLD` port metadata, NVMe `StorageD3Enable`, expansion bay
//! `Prepared` devices, iGPU `_DOD`/`LCD`, and GPIO `_AEI`/`_EVT` wake pins.
//!
//! The EC is a ChromeEC fork ([`EC`]): its ACPI EC at 0x62/0x66 raises
//! its SCI on GPIO 7, GEVENT 11, GPE 0x0B, its memory map is at 0xE00, and
//! the Framework fields above it at 0xF00.
extern crate alloc;

use alloc::{vec, vec::Vec};
use fstart_acpi::{
    AcpiPath, Aml, AmlError, acpi_dsl,
    aml::{Arg, BufferData, Equal, If, Method, MethodCall, Name, PackageBuilder, Path, Return},
    aml_linker::{device_vec, scope_vec},
    usb::{Pld, PldPanel, UpcType},
};
use fstart_driver_amd::fch::{
    aml::FchAcpi,
    gpio::{Pad, Pull, Trigger},
    i2c::Speed,
};
use fstart_driver_chromeec::framework::{
    self,
    acpi::{Connector, Ec, Namespace, Temperature, Trips, Ucsi},
};
use fstart_platform_amd::acpi::{display, mobile, prt::Bridge};
use fstart_platform_amd::board::i2c::{AcpiId, Device as I2cDevice, GpioInterrupt, SpeedBus};
use fstart_platform_amd::phoenix::{
    I2c,
    acpi::{port_path, routed, storage},
};

use crate::{bay::Prepared, pcie};

/// The 2280 slot at 02.4, as MPIO places it on the laptop. Only the host
/// uses this.
pub const SSD_BASELINE: storage::PhysicalPort = storage::PhysicalPort {
    wrapper: 1,
    local: 1,
};

/// The EC, waking on its SCI, with what every unit has: the four sensors
/// of the board, the SoC's methods for external power and the thermal
/// profile, the Modern Standby hook of the SoC's PEP and the sleep hooks.
/// [`acpi`] adds what the boot found: the sensors of a GPU module and the
/// UCSI mailbox.
pub const EC: Ec<'static> = Ec {
    sci_gpe: SCI_GEVENT,
    wake_gpe: Some(SCI_GEVENT),
    sensors: [
        Some(BOARD),
        Some(BOARD),
        Some(BOARD),
        Some(BOARD),
        None,
        None,
        None,
        None,
    ],
    ac_changed: Some(AcpiPath::SB.child("ACDC")),
    profile_changed: Some(AcpiPath::SB.child("STTP")),
    ucsi: None,
    modern_standby: true,
    sleep_hooks: true,
};

/// GEVENT (and GPE) of the EC's SCI line, GPIO 7.
const SCI_GEVENT: u8 = 11;

/// The EC's SCI line as an edge-low SCI source, GEVENT 11 to GPE 0x0B,
/// with the pull-up pin 7 has in [`crate::gpio::GPIOS`] (`0x08a2`).
pub static SCI_PADS: [Pad; 1] = [Pad::sci(7, Pull::Up, Trigger::EdgeLow)];

/// The I2C HID devices: the EC's sensor hub on I2C0 and the touchpad on
/// I2C3, both interrupting level-low. I2C1 is the bus of a touchscreen that
/// is not fitted, and nothing is on the pads of I2C2.
pub static I2C: [I2c; 4] = [
    I2c::Described(SpeedBus {
        speed: Speed::Fast,
        devices: &[I2cDevice {
            hid: "FRMW0003",
            cids: &["PNP0C50"],
            address: 0x51,
            interrupt: Some(GpioInterrupt {
                pin: 84,
                trigger: Trigger::LevelLow,
            }),
            hid_descriptor_register: Some(0x55),
            acpi_id: Some(AcpiId {
                name: "ECSH",
                uid: 5,
            }),
        }],
    }),
    I2c::Powered,
    I2c::Off,
    I2c::Described(SpeedBus {
        speed: Speed::Fast,
        devices: &[I2cDevice {
            hid: "PIXA3854",
            cids: &["PNP0C50"],
            address: 0x2c,
            interrupt: Some(GpioInterrupt {
                pin: 8,
                trigger: Trigger::LevelLow,
            }),
            hid_descriptor_register: Some(0x20),
            acpi_id: Some(AcpiId {
                name: "TPAD",
                uid: 6,
            }),
        }],
    }),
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

/// The sensors of the board, and those of a GPU module in the bay.
const BOARD: Trips = Trips::new(Temperature::celsius(160), Temperature::celsius(170));
const GPU: Trips = Trips::new(Temperature::celsius(190), Temperature::celsius(210));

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
    let mut ec = EC;
    if matches!(bay, Prepared::Gpu { .. }) {
        ec.sensors[4..].fill(Some(GPU));
    }
    let connectors: Vec<_> = UCSI_CONNECTORS
        .iter()
        .chain(matches!(bay, Prepared::Gpu { usb_c: true }).then_some(&UCSI_GPU_CONNECTOR))
        .copied()
        .collect();
    ec.ucsi = Some(Ucsi {
        mailbox,
        connectors: &connectors,
    });
    let Namespace {
        lpc: lpc_aml,
        sb: mut sb_aml,
    } = ec.aml()?;
    use crate::stt;
    sb_aml.extend(mobile::power(&stt::PARAM_IDS, &stt::PROFILES, &stt::INDEX)?);
    sb_aml.extend(pmf()?);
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

    Ok(fstart_platform_amd::acpi::Board {
        lpc_aml,
        sb_aml,
        peripheral_io: framework::IO.to_vec(),
        ..Default::default()
    })
}

/// The AMD Platform Management Framework device (`\_SB.PMF`, `AMDI0102`)
/// as the vendor firmware has it: `APMF` advertises
/// `notif_mask = 0x1c`, `funcs_mask = 0x80` (slider event notification),
/// `notify = 0x81`, and a 60 s heartbeat, leaving static thermal/power
/// limits to the EC's `_Q39` / `\_SB.ALIB` path.
fn pmf() -> Result<Vec<u8>, AmlError> {
    const HEARTBEAT_SECONDS: u32 = 60;
    let fn0: [u8; 12] = [
        0x0c, 0x00, // size = 12
        0x01, 0x00, // version = 1
        0x1c, 0x00, 0x00, 0x00, // notification_mask
        0x80, 0x00, 0x00, 0x00, // supported_functions (bit 7 = fn 8)
    ];
    let mut fn1: [u8; 15] = [
        0x0f, 0x00, // size = 15
        0x03, 0x00, 0x00, 0x00, // valid_mask
        0x01, 0x00, 0x00, 0x00, // flags (notify 0x81)
        0x00, // command_code
        0, 0, 0, 0, // heartbeat_int
    ];
    fn1[11..].copy_from_slice(&HEARTBEAT_SECONDS.to_le_bytes());
    let mut fn2 = [0u8; 72];
    fn2[0] = 0x48;

    let mut body: Vec<u8> = acpi_dsl! {
        Name("_HID", "AMDI0102");
        Name("_UID", 0u8);
    }
    .into();
    let b0 = BufferData::new(fn0.to_vec());
    let b1 = BufferData::new(fn1.to_vec());
    let b2 = BufferData::new(fn2.to_vec());
    let b_empty = BufferData::new(vec![0u8]);
    let r0 = Return::new(&b0);
    let r1 = Return::new(&b1);
    let r2 = Return::new(&b2);
    let r8 = Return::new(&0u8);
    let r_def = Return::new(&b_empty);
    let c0 = Equal::new(&Arg(0), &0u8);
    let c1 = Equal::new(&Arg(0), &1u8);
    let c2 = Equal::new(&Arg(0), &2u8);
    let c8 = Equal::new(&Arg(0), &8u8);
    let i0 = If::new(&c0, vec![&r0]);
    let i1 = If::new(&c1, vec![&r1]);
    let i2 = If::new(&c2, vec![&r2]);
    let i8 = If::new(&c8, vec![&r8]);
    Method::new("APMF".into(), 2, true, vec![&i0, &i1, &i2, &i8, &r_def]).to_aml_bytes(&mut body);
    device_vec("PMF", &body)
}

/// Framework 16 Type-C connectors.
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

/// `_UPC` and `_PLD` of a port that is wired to something.
fn usb_port_meta(upc: UpcType, mut pld: Pld, visible: bool) -> Vec<u8> {
    pld.visible = visible;
    fstart_acpi::usb::port_aml(None, upc, &pld)
}

/// Framework 16 xHCI port `_UPC`/`_PLD` matching [`UCSI_CONNECTORS`] group
/// tokens (`3:1`, `0:2`, `0:1`, `4:1`) so the OS links Type-C ports to USB hubs.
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
        p.extend(usb_port_meta(upc, Pld::for_upc(upc, group), visible));
        xhc0_ports.extend(device_vec(name, &p)?);
    }
    out.extend(scope_vec(
        "\\_SB_.PCI0.RP81.XHC0",
        &device_vec("RHUB", &xhc0_ports)?,
    )?);

    // RP81.XHC1: RHUB with PRT1 (webcam, front panel) and PRT2 (wired to
    // nothing).
    let mut xhc1_ports = Vec::new();
    Name::new("_ADR".into(), &0u32).to_aml_bytes(&mut xhc1_ports);
    let mut cam_pld = Pld::for_upc(UpcType::Internal, (1, 1));
    cam_pld.panel = PldPanel::Front;
    for (name, adr, meta) in [
        (
            "PRT1",
            1u32,
            usb_port_meta(UpcType::Internal, cam_pld, false),
        ),
        ("PRT2", 2, fstart_acpi::usb::unused_port_aml()),
    ] {
        let mut p = Vec::new();
        Name::new("_ADR".into(), &adr).to_aml_bytes(&mut p);
        p.extend(meta);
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
    let gpu = fstart_platform_amd::phoenix::acpi::GPU;
    display::panel(gpu, &outputs, 0x0110, 90, 60, (2..=100).step_by(2))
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
