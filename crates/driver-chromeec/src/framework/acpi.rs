// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Framework EC adds to ChromeEC's namespace ([`crate::acpi`]):
//! the power button, thermal zones from its temperature channels, the AC
//! and thermal profile events and, where a board has them, the UCSI
//! mailboxes of its memory map, the Modern Standby hook and the sleep
//! hooks.
//!
//! The EC is `\_SB.PCI0.LPCB.EC0`. A board says in [`Ec`] what it has and
//! places the two pieces of [`Ec::aml`]; the register map and the queries
//! are the EC's. A query, a hook and what it calls or notifies come
//! together or not at all.
extern crate alloc;
use super::EXTENSION;
use crate::acpi::{LpcPolicy, PowerNotify};
use crate::{Host, HostEvent};
use alloc::{format, vec, vec::Vec};
use fstart_acpi::{
    AcpiPath, Aml, AmlError, acpi_dsl,
    aml::{Acquire, Method, MethodCall, Name, Notify, Path, Release, Return},
    aml_linker::{device_vec, scope_vec},
    ext::thermal_zone::ThermalZone,
    usb::{Pld, UpcType, port_aml},
};

/// The EC.
const EC0: AcpiPath = AcpiPath::SB.child("PCI0").child("LPCB").child("EC0");
/// The UCSI device.
const UBTC: AcpiPath = AcpiPath::SB.child("UBTC");
/// The method of the EC that ChromeEC's AML runs when the OS's EC driver
/// registers and on an AC event, with the integers it keeps for it.
const ACAL: AcpiPath = EC0.child("ACAL");
const PWRS: AcpiPath = EC0.child("PWRS");
const LIDC: AcpiPath = EC0.child("LIDC");
/// The mutex a thread of the OS holds while it writes a bit of `FWMM` or
/// copies between the EC's UCSI registers and the mailbox. The EC's
/// queries and the OS's UCSI driver run on threads of their own; a bit
/// shares its byte with others, so its write is a read and a write of the
/// byte, and a UCSI message is copied register by register.
const LOCK: AcpiPath = EC0.child("FWMX");

/// The EC's temperature channels: the byte of the memory map each has,
/// from the map's first, and the method of the EC that reads it. A byte
/// is its sensor's temperature in kelvin less 200.
const CHANNELS: [(&str, &str); 8] = [
    ("TMPL", "EST1"),
    ("TMPD", "EST2"),
    ("TMPC", "EST3"),
    ("TMPA", "EST4"),
    ("TDGV", "EST5"),
    ("TDVR", "EST6"),
    ("TAMB", "EST7"),
    ("TMPG", "EST8"),
];

/// From this value up a channel's byte is no temperature but the reason
/// the EC has none: its sensor is not calibrated, not powered, failed or
/// not present (0xFF). [`crate::acpi`]'s thermal methods name them.
const NO_READING: u8 = 0xFC;

/// A temperature as ACPI has it, in tenths of a kelvin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Temperature(u32);

impl Temperature {
    /// `degrees` Celsius, of a trip point.
    pub const fn celsius(degrees: u16) -> Self {
        Self(2732 + 10 * degrees as u32)
    }
}

/// What a zone reports while the EC has no reading of its sensor, which
/// may be not fitted or not powered.
const WITHOUT_READING: u32 = Temperature::celsius(0).0;

/// The trip points of a temperature channel's thermal zone.
#[derive(Debug, Clone, Copy)]
pub struct Trips {
    hot: Temperature,
    critical: Temperature,
}

impl Trips {
    /// `_HOT` and `_CRT`. A `hot` above `critical` is refused: in a
    /// board's `const`, when the board is compiled.
    pub const fn new(hot: Temperature, critical: Temperature) -> Self {
        assert!(hot.0 <= critical.0, "hot trip point above the critical");
        Self { hot, critical }
    }
}

/// A USB Type-C connector of the EC's PD controllers.
#[derive(Debug, Clone, Copy)]
pub struct Connector {
    pub name: &'static str,
    /// The connector's UCSI number, from 1.
    pub adr: u8,
    /// The `_PLD` group token and position, which the USB port wired to
    /// the connector has too.
    pub group: (u8, u8),
    pub upc: UpcType,
}

/// The EC's PD controllers as the UCSI device `\_SB.UBTC` (`USBC000`).
///
/// The device copies between a page of memory and the EC's registers: its
/// `_DSM` function 1 takes the OS's `MESSAGE_OUT` and `CONTROL` to the EC
/// and raises the EC's UCSI event, function 2 and the EC's query `_Q3B`
/// fetch `VERSION`, `MESSAGE_IN` and `CCI`.
#[derive(Debug, Clone, Copy)]
pub struct Ucsi<'a> {
    /// The page, which the OS's UCSI driver and this AML share: not the
    /// first of memory, and page aligned. It has `MESSAGE_IN` at +0x10
    /// and `MESSAGE_OUT` at +0x20 for UCSI 1.x (16 bytes each) and at
    /// +0x110 for UCSI 2.x, of whose `MESSAGE_IN` the EC has 34 bytes.
    pub mailbox: u32,
    pub connectors: &'a [Connector],
}

/// A Framework EC's ACPI devices for a board.
#[derive(Debug, Clone, Copy)]
pub struct Ec<'a> {
    /// The GPE of the EC's SCI.
    pub sci_gpe: u8,
    /// The GPE the EC wakes the system on: `_PRW` of the lid and of the
    /// command device.
    pub wake_gpe: Option<u8>,
    /// The EC's temperature channels, from the first: a thermal zone
    /// `\_TZ.TZ00` to `\_TZ.TZ07` for each one in use.
    pub sensors: [Option<Trips>; CHANNELS.len()],
    /// The platform's ACPI method for external power: it takes whether
    /// there is any, when the OS's EC driver registers and on an AC event.
    pub ac_changed: Option<AcpiPath>,
    /// The platform's ACPI method for the EC's thermal profile event: it
    /// takes the profile the EC selected, from 1.
    pub profile_changed: Option<AcpiPath>,
    pub ucsi: Option<Ucsi<'a>>,
    /// `\_SB.MS0X`, the hook a platform calls on Modern Standby entry (1)
    /// and exit (0): the EC then changes its power state.
    pub modern_standby: bool,
    /// `\_PTS` and `\_WAK`, for a board without other use of them: going
    /// to sleep the EC is told the OS's ACPI driver is gone, so that it
    /// handles the power button itself, and after the wake that the
    /// driver is back.
    pub sleep_hooks: bool,
}

/// A Framework EC's AML by where a board places it. Each piece refers to
/// the other: a board places both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Namespace {
    /// For the LPC/eSPI bridge's scope, `\_SB.PCI0.LPCB`.
    pub lpc: Vec<u8>,
    /// For `\_SB`. The thermal zones and the sleep hooks are in here too,
    /// in scopes of their own, `\_TZ` and `\`.
    pub sb: Vec<u8>,
}

impl Ec<'_> {
    /// What ChromeEC's own devices say of a Framework board, which has
    /// none of a Chromebook's: its keyboard is no MKBP device, its PD
    /// controllers are the UCSI device's.
    const fn chromeec(&self) -> crate::acpi::Ec {
        crate::acpi::Ec {
            sci_gpe: self.sci_gpe,
            wake_gpe: self.wake_gpe,
            mkbp: false,
            pd: false,
            tablet_mode: false,
            keyboard_backlight: false,
        }
    }

    /// The host events this AML handles: what the EC should raise its SCI
    /// for ([`super::Events::sci`]). ChromeEC's, and the power button,
    /// which is a device of this EC.
    pub const fn sci_events(&self) -> u32 {
        self.chromeec().sci_events() | HostEvent::PowerButton.mask()
    }

    /// The EC's devices, methods and queries, and what the board has of
    /// the UCSI device, the thermal zones and the hooks.
    pub fn aml(&self) -> Result<Namespace, AmlError> {
        let mut sb = Vec::new();
        if self.modern_standby {
            sb.extend_from_slice(&acpi_dsl! {
                Method("MS0X", 1, Serialized) {
                    #{const path 5 EC0.child("MS0X")}(Arg0);
                }
            });
        }
        if let Some(ucsi) = &self.ucsi {
            sb.extend(ucsi.device()?);
        }
        sb.extend(self.thermal_zones()?);
        if self.sleep_hooks {
            sb.extend_from_slice(&acpi_dsl! {
                Scope("\\") {
                    Method("_PTS", 1, NotSerialized) {
                        If (Arg0) {
                            #{const path 5 EC0.child("ADRS")}(0u8);
                        }
                    }
                    Method("_WAK", 1, NotSerialized) {
                        If (Arg0) {
                            #{const path 5 EC0.child("ADRS")}(1u8);
                        }
                        Return(Package(0u8, 0u8));
                    }
                }
            });
        }
        Ok(Namespace {
            lpc: self.lpc()?,
            sb,
        })
    }

    /// The channels with a thermal zone: their number from 0 and their
    /// trip points.
    fn zones(&self) -> impl Iterator<Item = (usize, Trips)> {
        (self.sensors.into_iter().enumerate())
            .filter_map(|(channel, trips)| Some((channel, trips?)))
    }

    /// [`crate::acpi::Ec::lpc_aml`] on Framework's host interface, with
    /// Framework's fields, methods and queries in `EC0`.
    fn lpc(&self) -> Result<Vec<u8>, AmlError> {
        let policy = LpcPolicy {
            power_notify: Some(PowerNotify {
                method: ACAL.as_str(),
                ac_state: PWRS.as_str(),
                lid_state: LIDC.as_str(),
            }),
            ..Default::default()
        };
        let mut lpc_aml = self.chromeec().lpc_aml_for(Host::Framework, policy)?;
        let mut body: Vec<u8> = acpi_dsl! {
            // The temperature channels, the first bytes of the memory map.
            Field("EMEM", ByteAcc, NoLock, Preserve) {
                TMPL, 8,
                TMPD, 8,
                TMPC, 8,
                TMPA, 8,
                TDGV, 8,
                TDVR, 8,
                TAMB, 8,
                TMPG, 8,
            }
            // Framework's bytes of the memory map.
            OperationRegion("FWMM", SystemIO, #{const word EXTENSION}, 0x100u32);
            Field("FWMM", ByteAcc, NoLock, Preserve) {
                // What the OS tells the EC of itself: its ACPI driver is
                // ready; it wrote a UCSI command.
                ADRD, 1,
                , 1,
                UCEV, 1,
                // The sleep states the OS enters and leaves: Modern
                // Standby entry and exit.
                Offset(0x01),
                , 6,
                S0IE, 1,
                S0IR, 1,
                // UCSI: VERSION, CCI, CONTROL, the 16 bytes of 1.x's
                // MESSAGE_IN, MESSAGE_OUT.
                Offset(0x12),
                UVER, 16,
                UCCI, 32,
                UCTL, 64,
                UMGI, 128,
                UMGO, 128,
                // The thermal profile the EC selected, from 1.
                Offset(0x54),
                STTN, 8,
                // The 34 bytes of UCSI 2.x's MESSAGE_IN.
                Offset(0x71),
                UMI2, 272,
            }
            Mutex("FWMX", 0);
            Name("PWRS", 0u8);
            Name("LIDC", 1u8);
        }
        .into();
        // `ACAL` runs when the OS's EC driver registers and on an AC event:
        // the OS's ACPI driver is ready from then on.
        let ready = acpi_dsl! {
            Acquire(FWMX, 0xFFFFu16);
            ADRD = 1u8;
            Release(FWMX);
        };
        let external = Path::new("ACEX");
        let hook = (self.ac_changed.as_ref().map(method).transpose()?)
            .map(|hook| MethodCall::new(hook, vec![&external]));
        let mut acal: Vec<&dyn Aml> = vec![&ready];
        acal.extend(hook.iter().map(|hook| hook as &dyn Aml));
        Method::new("ACAL".into(), 0, true, acal).to_aml_bytes(&mut body);
        if let Some(hook) = &self.profile_changed {
            let index = Path::new("STTN");
            let profile = MethodCall::new(method(hook)?, vec![&index]);
            Method::new("_Q39".into(), 0, true, vec![&profile]).to_aml_bytes(&mut body);
        }
        if self.sleep_hooks {
            body.extend_from_slice(&acpi_dsl! {
                Method("ADRS", 1, Serialized) {
                    Acquire(FWMX, 0xFFFFu16);
                    ADRD = Arg0;
                    Release(FWMX);
                }
            });
        }
        body.extend_from_slice(&acpi_dsl! {
            Device("PWRB") {
                Name("_HID", EisaId("PNP0C0C"));
                Name("_UID", 1u8);
            }
        });
        if self.zones().next().is_some() {
            body.extend_from_slice(&acpi_dsl! {
                Method("DEGC", 1, NotSerialized) {
                    If (Arg0 >= #{const byte NO_READING}) {
                        Return(#{const word WITHOUT_READING});
                    }
                    Return((Arg0 + 0xc8u32) * 0x0au32);
                }
            });
        }
        for (channel, _) in self.zones() {
            let (byte, read) = CHANNELS[channel];
            let byte = Path::new(byte);
            let temperature = MethodCall::new("DEGC".into(), vec![&byte]);
            let reading = Return::new(&temperature);
            Method::new(read.into(), 0, false, vec![&reading]).to_aml_bytes(&mut body);
        }
        body.extend_from_slice(&acpi_dsl! {
            Method("_Q03", 0, NotSerialized) { Notify(PWRB, 0x80u8); }
            Method("_Q3C", 0, NotSerialized) { Notify(BAT0, 0x80u8); }
        });
        if self.modern_standby {
            // The EC gets 210 ms to change its power state on the entry.
            body.extend_from_slice(&acpi_dsl! {
                Method("MS0X", 1, Serialized) {
                    Acquire(FWMX, 0xFFFFu16);
                    If (Arg0) {
                        S0IE = 1u8;
                    } Else {
                        S0IR = 1u8;
                    }
                    Release(FWMX);
                    If (Arg0) {
                        Sleep(210u32);
                    }
                }
            });
        }
        body.extend_from_slice(&acpi_dsl! {
            Device("FWIO") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 5u8);
                Name("_CRS", ResourceTemplate {
                    IO(#{const word EXTENSION}, #{const word EXTENSION}, 1u8, 0x80u8);
                    IO(#{const word EXTENSION + 0x80}, #{const word EXTENSION + 0x80}, 1u8, 0x80u8);
                });
            }
        });
        if self.ucsi.is_some() {
            // The UCSI event: the device takes what the EC has for it.
            body.extend_from_slice(&acpi_dsl! {
                Method("_Q3B", 0, NotSerialized) {
                    #{const path 3 UBTC.child("RCCI")}();
                    Notify(#{const path 2 UBTC}, 0x80u8);
                }
            });
        }
        // The thermal event: every zone reads its temperature again.
        let zones: Vec<Path> = (self.zones())
            .map(|(channel, _)| Path::new(&format!("\\_TZ_.TZ{channel:02}")))
            .collect();
        if !zones.is_empty() {
            let notifies: Vec<Notify> = zones.iter().map(|z| Notify::new(z, &0x80u8)).collect();
            let notifies: Vec<&dyn Aml> = notifies.iter().map(|n| n as &dyn Aml).collect();
            Method::new("_Q3D".into(), 0, false, notifies).to_aml_bytes(&mut body);
        }

        lpc_aml.extend(scope_vec("EC0_", &body)?);
        Ok(lpc_aml)
    }

    /// `\_TZ.TZ00` and up, the zones of the channels in use.
    fn thermal_zones(&self) -> Result<Vec<u8>, AmlError> {
        let mut body = Vec::new();
        for (channel, trips) in self.zones() {
            let read = format!("{}.{}", EC0.as_str(), CHANNELS[channel].1);
            let reading = MethodCall::new(Path::new(&read), vec![]);
            let temperature = Return::new(&reading);
            let hot = Return::new(&trips.hot.0);
            let critical = Return::new(&trips.critical.0);
            let period = Return::new(&0u8);
            ThermalZone::new(
                format!("TZ{channel:02}").as_str().into(),
                vec![
                    &Method::new("_TMP".into(), 0, false, vec![&temperature]),
                    &Method::new("_HOT".into(), 0, false, vec![&hot]),
                    &Method::new("_CRT".into(), 0, false, vec![&critical]),
                    &Method::new("_TZP".into(), 0, false, vec![&period]),
                ],
            )
            .to_aml_bytes(&mut body);
        }
        if body.is_empty() {
            return Ok(body);
        }
        scope_vec("\\_TZ_", &body)
    }
}

/// The path of a method: an object below the root.
fn method(path: &AcpiPath) -> Result<Path, AmlError> {
    if path.depth() == 0 {
        return Err(AmlError::InvalidPath);
    }
    Ok(Path::new(path.as_str()))
}

impl Ucsi<'_> {
    fn device(&self) -> Result<Vec<u8>, AmlError> {
        // `_CRS` claims the page.
        if self.mailbox == 0 || !self.mailbox.is_multiple_of(0x1000) {
            return Err(AmlError::InvalidRange);
        }
        let mailbox = u64::from(self.mailbox);
        let mut body = Vec::new();
        acpi_dsl! {
            Name("_HID", "USBC000");
            Name("_CID", EisaId("PNP0CA0"));
            Name("_UID", 0u8);
            Name("_DDN", "USB Type C");
            Name("_CRS", ResourceTemplate {
                Memory32Fixed(ReadWrite, #{dword mailbox}, 0x1000u32);
            });
            OperationRegion("UBOX", SystemMemory, #{dword mailbox}, 0x210u32);
            Field("UBOX", ByteAcc, NoLock, Preserve) {
                VER, 16,
                RSV, 16,
                CCI, 32,
                CTL, 64,
                MGI1, 128,
                MGO1, 128,
            }
            Field("UBOX", ByteAcc, NoLock, Preserve) {
                Offset(0x10),
                MGI2, 272,
                Offset(0x110),
                MGO2, 128,
            }
            Method("_STA", 0, NotSerialized) { Return(0x0Fu8); }
        }
        .emit(&mut body)?;
        // Both ways through the mailbox hold the EC's mutex from the first
        // register to the last: the version says which message to copy.
        let lock = Acquire::new(Path::new(LOCK.as_str()), 0xFFFF);
        let unlock = Release::new(Path::new(LOCK.as_str()));
        // In: the version first, CCI last.
        let fetch = acpi_dsl! {
            VER = #{const path 5 EC0.child("UVER")};
            If (VER < 0x0200u16) {
                MGI1 = #{const path 5 EC0.child("UMGI")};
            } Else {
                MGI2 = #{const path 5 EC0.child("UMI2")};
            }
            CCI = #{const path 5 EC0.child("UCCI")};
        };
        Method::new("RCCI".into(), 0, true, vec![&lock, &fetch, &unlock]).to_aml_bytes(&mut body);
        // Out: the version again, as the OS may write before it ever read,
        // the message, the command, then the EC's UCSI event.
        let send = acpi_dsl! {
            VER = #{const path 5 EC0.child("UVER")};
            If (VER < 0x0200u16) {
                Store(MGO1, #{const path 5 EC0.child("UMGO")});
            } Else {
                Store(MGO2, #{const path 5 EC0.child("UMGO")});
            }
            Store(CTL, #{const path 5 EC0.child("UCTL")});
            Store(1u8, #{const path 5 EC0.child("UCEV")});
        };
        Method::new("WCMD".into(), 0, true, vec![&lock, &send, &unlock]).to_aml_bytes(&mut body);
        body.extend_from_slice(&acpi_dsl! {
            Method("_DSM", 4, Serialized) {
                If (Arg0 == ToUUID("6f8398c2-7ca4-11e4-ad36-631042b5008f")) {
                    // Functions 0 (this query), 1 (write), 2 (read) and 5.
                    If (Arg2 == 0u8) { Return(Buffer(0x27u8)); }
                    If (Arg2 == 1u8) {
                        WCMD();
                        Return(0u8);
                    }
                    If (Arg2 == 2u8) {
                        RCCI();
                        Return(0u8);
                    }
                    // The device has the UCSI 2.x layout.
                    If (Arg2 == 5u8) { Return(Buffer(0x01u8)); }
                }
                Return(Buffer(0x00u8));
            }
        });
        for connector in self.connectors {
            let mut port = Vec::new();
            Name::new("_ADR".into(), &connector.adr).to_aml_bytes(&mut port);
            let pld = Pld::for_upc(connector.upc, connector.group);
            port.extend(port_aml(None, connector.upc, &pld));
            body.extend(device_vec(connector.name, &port)?);
        }
        device_vec("UBTC", &body)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::acpi::tests::{dsdt_with, run};
    use std::string::String;

    #[test]
    fn namespace_disassembles_and_its_methods_run() {
        const BOARD: Trips = Trips::new(Temperature::celsius(160), Temperature::celsius(170));
        let connector = Connector {
            name: "CR01",
            adr: 1,
            group: (3, 1),
            upc: UpcType::CUsb2SsSwitch,
        };
        let ec = Ec {
            sci_gpe: 11,
            wake_gpe: Some(11),
            sensors: [Some(BOARD); 8],
            ac_changed: Some(AcpiPath::SB.child("ACDC")),
            profile_changed: Some(AcpiPath::SB.child("STTP")),
            ucsi: Some(Ucsi {
                mailbox: 0x0981_f000,
                connectors: &[connector],
            }),
            modern_standby: true,
            sleep_hooks: true,
        };
        let aml = ec.aml().unwrap();
        let mut sb: Vec<u8> = acpi_dsl! {
            // The platform's methods for the power events.
            Method("ACDC", 1, NotSerialized) {}
            Method("STTP", 1, NotSerialized) {}
            // Every sensor's byte as the EC has it.
            Method("TEMP", 1, Serialized) {
                Store(Arg0, ^PCI0.LPCB.EC0.TMPL);
                Store(Arg0, ^PCI0.LPCB.EC0.TMPD);
                Store(Arg0, ^PCI0.LPCB.EC0.TMPC);
                Store(Arg0, ^PCI0.LPCB.EC0.TMPA);
                Store(Arg0, ^PCI0.LPCB.EC0.TDGV);
                Store(Arg0, ^PCI0.LPCB.EC0.TDVR);
                Store(Arg0, ^PCI0.LPCB.EC0.TAMB);
                Store(Arg0, ^PCI0.LPCB.EC0.TMPG);
            }
            // An EC of UCSI version Arg0 with a MESSAGE_IN in either
            // layout, and the OS's MESSAGE_OUT in either.
            Method("UCSI", 1, Serialized) {
                Store(Arg0, ^PCI0.LPCB.EC0.UVER);
                Store(0x11u8, ^PCI0.LPCB.EC0.UMGI);
                Store(0x22u8, ^PCI0.LPCB.EC0.UMI2);
                Store(0x33u8, ^UBTC.MGO1);
                Store(0x44u8, ^UBTC.MGO2);
            }
            // The first byte of the MESSAGE_IN the OS got, then of the
            // MESSAGE_OUT the EC got.
            Method("UGOT", 0, Serialized) {
                Local0 = ^UBTC.MGI1;
                Local1 = ^PCI0.LPCB.EC0.UMGO;
                Return((DeRefOf(Index(Local0, 0u8)) << 8u8) | DeRefOf(Index(Local1, 0u8)));
            }
        }
        .into();
        sb.extend(aml.sb);
        let dir = dsdt_with("framework", aml.lpc, &sb);

        let Some(log) = run(&dir, "iasl", &["-d", "dsdt.aml"]) else {
            return;
        };
        assert!(!log.contains("Error"), "{log}");
        let dsl: String = (std::fs::read_to_string(dir.join("dsdt.dsl")).unwrap())
            .split_whitespace()
            .collect();
        for object in [
            "Name(_HID,\"FRMWC004\"",
            "OperationRegion(EMEM,SystemIO,0x0E00,0xFF)",
            "OperationRegion(FWMM,SystemIO,0x0F00,0x0100)",
            "Field(FWMM,ByteAcc,NoLock,Preserve){ADRD,1,,1,UCEV,1,Offset(0x01),,6,S0IE,1,S0IR,1,\
             Offset(0x12),UVER,16,UCCI,32,UCTL,64,UMGI,128,UMGO,128,Offset(0x54),STTN,8,\
             Offset(0x71),UMI2,272}",
            "OperationRegion(UBOX,SystemMemory,0x0981F000,0x0210)",
            "{Offset(0x10),MGI2,272,Offset(0x110),MGO2,128}",
        ] {
            assert!(dsl.contains(object), "{object} missing");
        }

        // What the OS's UCSI driver passes: the UUID, revision 1, the
        // function and an empty package.
        let read = "\\_SB.UBTC._DSM (C2 98 83 6F A4 7C E4 11 AD 36 63 10 42 B5 00 8F) 1 2 []";
        let write = "\\_SB.UBTC._DSM (C2 98 83 6F A4 7C E4 11 AD 36 63 10 42 B5 00 8F) 1 1 []";
        let zones: Vec<String> = (0..8).map(|n| std::format!("\\_TZ.TZ0{n}._TMP")).collect();
        // No reading (0xFF: no sensor) is 0 °C on every channel.
        let without_reading = zones.iter().map(|zone| (zone.as_str(), Some(0x0aac)));
        // Each with the integer it returns, where that is the point.
        let mut methods = std::vec![
            ("\\_SB.PCI0.LPCB.EC0._Q03", None),
            ("\\_SB.PCI0.LPCB.EC0._Q04", None),
            ("\\_SB.PCI0.LPCB.EC0._Q39", None),
            ("\\_SB.PCI0.LPCB.EC0._Q3B", None),
            ("\\_SB.PCI0.LPCB.EC0._Q3D", None),
            ("\\_SB.MS0X 1", None),
            ("\\_SB.MS0X 0", None),
            ("\\_PTS 5", None),
            ("\\_WAK 5", None),
            // 161 °C is above the hot trip point of 160 °C.
            ("\\_SB.TEMP 0xEA", None),
            ("\\_TZ.TZ00._TMP", Some(0x10f4)),
            ("\\_TZ.TZ00._HOT", Some(0x10ec)),
            ("\\_SB.TEMP 0xFF", None),
        ];
        methods.extend(without_reading);
        methods.extend([
            // UCSI 1.x, then 2.x: the messages of that layout move.
            ("\\_SB.UCSI 0x0100", None),
            (read, None),
            (write, None),
            ("\\_SB.UGOT", Some(0x1133)),
            ("\\_SB.UCSI 0x0200", None),
            (read, None),
            (write, None),
            ("\\_SB.UGOT", Some(0x2244)),
        ]);
        let batch = methods
            .iter()
            .map(|(method, _)| std::format!("execute {method}"))
            .collect::<Vec<_>>()
            .join(";");
        let Some(log) = run(
            &dir,
            "acpiexec",
            &["-dt", "-fv", "0", "-b", &batch, "dsdt.aml"],
        ) else {
            return;
        };
        assert!(!log.contains("AE_") && !log.contains("ACPI Error"), "{log}");
        let results: Vec<&str> = log.split("Evaluating ").skip(1).collect();
        assert_eq!(results.len(), methods.len(), "{log}");
        for ((method, value), result) in methods.iter().zip(results) {
            if let Some(value) = value {
                let returned = std::format!("[Integer] = {value:016X}");
                assert!(result.contains(&returned), "{method}: {result}");
            }
        }
        // Once more with ACPICA's trace of the execution: it names a mutex
        // that a method still held at its end, which it then releases.
        let traced = ["-dt", "-fv", "0", "-x", "0x200", "-b", &batch, "dsdt.aml"];
        let trace = run(&dir, "acpiexec", &traced).unwrap();
        assert!(trace.contains("Acquired: Mutex"), "no mutex in the trace");
        let held: Vec<&str> = (trace.lines())
            .filter(|line| line.contains("force-release"))
            .collect();
        assert!(held.is_empty(), "{held:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
