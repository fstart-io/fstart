// SPDX-License-Identifier: MIT OR Apache-2.0
//! Framework EC extensions to the ChromeEC namespace under PCI0.LPCB.
//! The board supplies connector placement, sensor limits and optional
//! platform power methods. The EC owns its register map and query events.
extern crate alloc;
use crate::acpi::{Ec, Host, LpcPolicy, PowerNotify};
use alloc::{format, vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{Arg, If, Method, MethodCall, Name, Notify, Package, Path, Return, Store},
    aml_linker::{device_vec, scope_vec},
    ext::thermal_zone::ThermalZone,
    usb::{Pld, UpcType, port_aml},
};

/// One EC temperature channel, in EST1..EST8 order. Trip points in tenths of a kelvin.
#[derive(Clone, Copy)]
pub struct Trips {
    pub hot: u32,
    pub critical: u32,
    pub clamp_invalid: bool,
}

/// Platform ACPI methods, each taking one integer read from the EC.
pub struct PowerHooks {
    /// Whether external power is present.
    pub ac_changed: &'static str,
    /// The thermal profile index selected by the EC.
    pub profile_changed: &'static str,
}

pub fn lpc_aml(ec: &Ec, trips: &[Trips], power: Option<PowerHooks>) -> Result<Vec<u8>, AmlError> {
    if ec.host != Host::Framework || trips.len() > 8 {
        return Err(AmlError::InvalidOperand);
    }
    let policy = LpcPolicy {
        power_notify: Some(PowerNotify {
            method: "\\_SB_.PCI0.LPCB.EC0_.ACAL",
            ac_state: "\\_SB_.PCI0.LPCB.EC0_.PWRS",
            lid_state: "\\_SB_.PCI0.LPCB.EC0_.LIDC",
        }),
        ..Default::default()
    };
    let mut lpc_aml = ec.lpc_aml_with_policy(policy)?;
    let fields = u64::from(super::MEMMAP + 0x100);
    let mut body = Vec::new();
    acpi_dsl! {
        // Temperature sensors at EC memmap 0xE00..0xE07 (in `EMEM`).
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
        OperationRegion("FWMM", SystemIO, #{word fields}, 0x100u32);
        Field("FWMM", ByteAcc, NoLock, Preserve) {
            // SYSTEM_FLAGS: ACPI driver ready, -, UCSI event.
            ADRD, 1,
            , 1,
            UCEV, 1,
            Offset(0x01),
            // POWER_STATE: S0ix entry and resume.
            , 6,
            S0IE, 1,
            S0IR, 1,
            Offset(0x12),
            UVER, 16,
            UCCI, 32,
            UCTL, 64,
            // UCSI 1.x MESSAGE_IN (16 bytes at 0xF20..0xF2F).
            Offset(0x20),
            UMGI, 128,
            // UCSI MESSAGE_OUT (16 bytes at 0xF30..0xF3F).
            Offset(0x30),
            UMGO, 128,
            // STT table index at 0xF54.
            Offset(0x54),
            STTN, 8,
            // UCSI 2.x MESSAGE_IN (34 bytes at 0xF71..0xF92, vendor USEC +0x5F).
            Offset(0x71),
            UMI2, 272,
        }
        Name("PWRS", 0u8);
        Name("LIDC", 1u8);
    }
    .emit(&mut body)?;
    if let Some(hooks) = power {
        let ready = Path::new("ADRD");
        let set_ready = Store::new(&ready, &1u8);
        let external = Path::new("ACEX");
        let ac = MethodCall::new(Path::new(hooks.ac_changed), vec![&external]);
        Method::new("ACAL".into(), 0, true, vec![&set_ready, &ac]).to_aml_bytes(&mut body);
        let index = Path::new("STTN");
        let profile = MethodCall::new(Path::new(hooks.profile_changed), vec![&index]);
        Method::new("_Q39".into(), 0, true, vec![&profile]).to_aml_bytes(&mut body);
    } else {
        body.extend_from_slice(&acpi_dsl! { Method("ACAL", 0, Serialized) { ADRD = 1u8; } });
    }
    acpi_dsl! {
        // ACPI driver ready, for `\_PTS` and `\_WAK`.
        Method("ADRS", 1, Serialized) { ADRD = Arg0; }
        Device("PWRB") {
            Name("_HID", EisaId("PNP0C0C"));
            Name("_UID", 1u8);
        }
        Method("DEGC", 1, NotSerialized) {
            Return((Arg0 + 0xc8u32) * 0x0au32);
        }
        Method("EST1", 0, NotSerialized) { Return(DEGC(TMPL)); }
        Method("EST2", 0, NotSerialized) { Return(DEGC(TMPD)); }
        Method("EST3", 0, NotSerialized) { Return(DEGC(TMPC)); }
        Method("EST4", 0, NotSerialized) { Return(DEGC(TMPA)); }
        Method("EST5", 0, NotSerialized) { Return(DEGC(TDGV)); }
        Method("EST6", 0, NotSerialized) { Return(DEGC(TDVR)); }
        Method("EST7", 0, NotSerialized) { Return(DEGC(TAMB)); }
        Method("EST8", 0, NotSerialized) { Return(DEGC(TMPG)); }
        Method("_Q03", 0, NotSerialized) { Notify(PWRB, 0x80u8); }
        Method("_Q3C", 0, NotSerialized) { Notify(BAT0, 0x80u8); }
        // Modern Standby entry: the EC changes its power state after the
        // vendor's 210 ms; exit.
        Method("MS0X", 1, Serialized) {
            If (Arg0) {
                S0IE = 1u8;
                Sleep(210u32);
            } Else {
                S0IR = 1u8;
            }
        }
        Device("FWIO") {
            Name("_HID", EisaId("PNP0C02"));
            Name("_UID", 5u8);
            Name("_CRS", ResourceTemplate {
                IO(#{word fields}, #{word fields}, 1u8, 0xFFu8);
            });
        }
    }
    .emit(&mut body)?;

    // `_Q3B`: refresh UCSI VERSION/MESSAGE_IN/CCI before notifying `\_SB.UBTC`.
    let rcci = MethodCall::new(Path::new("\\_SB_.UBTC.RCCI"), vec![]);
    let ubtc = Path::new("\\_SB_.UBTC");
    let notify = Notify::new(&ubtc, &0x80u8);
    Method::new("_Q3B".into(), 0, false, vec![&rcci, &notify]).to_aml_bytes(&mut body);

    let tz_paths: Vec<Path> = (0..trips.len())
        .map(|i| Path::new(&format!("\\_TZ_.TZ{i:02}")))
        .collect();
    let tz_notifies: Vec<Notify> = tz_paths.iter().map(|p| Notify::new(p, &0x80u8)).collect();
    let tz_refs: Vec<&dyn Aml> = tz_notifies.iter().map(|n| n as &dyn Aml).collect();
    Method::new("_Q3D".into(), 0, false, tz_refs).to_aml_bytes(&mut body);

    lpc_aml.extend(scope_vec("EC0_", &body)?);
    Ok(lpc_aml)
}

pub fn thermal_zones(trips: &[Trips]) -> Result<Vec<u8>, AmlError> {
    let mut body = Vec::new();
    // Clamp invalid/unplugged sensor reads (>= 160 °C / 4332 dK) to 0 °C (2732 dK).
    body.extend_from_slice(&acpi_dsl! {
        Method("ECFL", 1, NotSerialized) {
            If (Arg0 >= 0x10ecu32) {
                Return(0x0aacu32);
            }
            Return(Arg0);
        }
    });

    let emit_zone = |out: &mut Vec<u8>, name: &str, est: &str, clamp: bool, hot: u32, crt: u32| {
        let est_call = MethodCall::new(Path::new(est), vec![]);
        let clamped = MethodCall::new(Path::new("ECFL"), vec![&est_call]);
        let ret_tmp: Return = if clamp {
            Return::new(&clamped)
        } else {
            Return::new(&est_call)
        };
        let tmp = Method::new("_TMP".into(), 0, false, vec![&ret_tmp]);
        let ret_hot = Return::new(&hot);
        let m_hot = Method::new("_HOT".into(), 0, false, vec![&ret_hot]);
        let ret_crt = Return::new(&crt);
        let m_crt = Method::new("_CRT".into(), 0, false, vec![&ret_crt]);
        let ret_tzp = Return::new(&0u8);
        let m_tzp = Method::new("_TZP".into(), 0, false, vec![&ret_tzp]);
        ThermalZone::new(name.into(), vec![&tmp, &m_hot, &m_crt, &m_tzp]).to_aml_bytes(out);
    };

    for (i, trip) in trips.iter().enumerate() {
        emit_zone(
            &mut body,
            &format!("TZ{i:02}"),
            &format!("\\_SB_.PCI0.LPCB.EC0_.EST{}", i + 1),
            trip.clamp_invalid,
            trip.hot,
            trip.critical,
        );
    }
    scope_vec("\\_TZ_", &body)
}

/// `\_SB.MS0X`, the hook the SoC's PEP calls on Modern Standby entry (1)
/// and exit (0): the EC's.
pub fn modern_standby() -> Result<Vec<u8>, AmlError> {
    let argument = Arg(0);
    let call = MethodCall::new(Path::new("\\_SB_.PCI0.LPCB.EC0_.MS0X"), vec![&argument]);
    let mut aml = Vec::new();
    Method::new("MS0X".into(), 1, true, vec![&call]).to_aml_bytes(&mut aml);
    Ok(aml)
}

pub struct Connector {
    pub name: &'static str,
    pub adr: u8,
    pub group: (u8, u8),
    pub upc: UpcType,
}

/// The UCSI 2.x device (`USBC000`, Linux `ucsi_acpi`) on the 4 KiB `mailbox`:
/// `UBOX` spans 0x210 bytes with `MESSAGE_OUT` at `+0x110` for UCSI 2.x (and
/// `+0x20` for 1.x fallback), and `MESSAGE_IN` at `+0x10` (34 bytes from EC
/// `0xF71..0xF92` for 2.x, 16 bytes from `0xF20..0xF2F` for 1.x). `_DSM` fn1
/// copies `MESSAGE_OUT` before `CONTROL` to the EC and sets `UCEV`; fn2 and
/// `_Q3B` both call `RCCI` to refresh `VERSION`, `MESSAGE_IN`, and `CCI`.
pub fn ucsi<'a>(
    mailbox: u32,
    connectors: impl Iterator<Item = &'a Connector>,
) -> Result<Vec<u8>, AmlError> {
    let mailbox = u64::from(mailbox);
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
        // Single receive path for both `_DSM` fn2 and `_Q3B`: refresh VERSION,
        // copy the matching MESSAGE_IN buffer (16B v1 or 34B v2), then CCI.
        Method("RCCI", 0, Serialized) {
            VER = ^^PCI0.LPCB.EC0.UVER;
            If (VER < 0x0200u16) {
                MGI1 = ^^PCI0.LPCB.EC0.UMGI;
            } Else {
                MGI2 = ^^PCI0.LPCB.EC0.UMI2;
            }
            CCI = ^^PCI0.LPCB.EC0.UCCI;
        }
        Method("_DSM", 4, Serialized) {
            If (Arg0 == ToUUID("6f8398c2-7ca4-11e4-ad36-631042b5008f")) {
                // Supported functions: 0 (query), 1 (write), 2 (read), 5 (UCSI 2.x).
                If (Arg2 == 0u8) { Return(Buffer(0x27u8)); }
                If (Arg2 == 1u8) {
                    If (VER < 0x0200u16) {
                        Store(MGO1, ^^PCI0.LPCB.EC0.UMGO);
                    } Else {
                        Store(MGO2, ^^PCI0.LPCB.EC0.UMGO);
                    }
                    Store(CTL, ^^PCI0.LPCB.EC0.UCTL);
                    Store(1u8, ^^PCI0.LPCB.EC0.UCEV);
                    Return(0u8);
                }
                If (Arg2 == 2u8) {
                    RCCI();
                    Return(0u8);
                }
                // Vendor `SSDT_UsbCTabl` returns Buffer { 0x01 } for UCSI 2.x opt-in.
                If (Arg2 == 5u8) { Return(Buffer(0x01u8)); }
            }
            Return(Buffer(0x00u8));
        }
    }
    .emit(&mut body)?;
    for connector in connectors {
        let mut conn = Vec::new();
        Name::new("_ADR".into(), &connector.adr).to_aml_bytes(&mut conn);
        let pld = Pld::for_upc(connector.upc, connector.group);
        conn.extend(port_aml(None, connector.upc, &pld));
        body.extend(device_vec(connector.name, &conn)?);
    }
    device_vec("UBTC", &body)
}

/// `\_PTS` and `\_WAK`: before S4/S5 the EC goes back to its pre-OS mode,
/// in which the power button powers on the system itself; after it the
/// OS has it again (coreboot's `framework/common/ec.asl`).
pub fn sleep() -> Result<Vec<u8>, AmlError> {
    let ready =
        |value: &'static u8| MethodCall::new(Path::new("\\_SB_.PCI0.LPCB.EC0_.ADRS"), vec![value]);
    let (off, on) = (ready(&0), ready(&1));
    let mut body = Vec::new();
    let leaving = If::new(&Arg(0), vec![&off]);
    Method::new("_PTS".into(), 1, false, vec![&leaving]).to_aml_bytes(&mut body);
    let back = If::new(&Arg(0), vec![&on]);
    let result = Package::new(vec![&0u8, &0u8]);
    let done = Return::new(&result);
    Method::new("_WAK".into(), 1, false, vec![&back, &done]).to_aml_bytes(&mut body);
    scope_vec("\\", &body)
}
