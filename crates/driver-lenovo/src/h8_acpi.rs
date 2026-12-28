//! Complete H8 DSDT surface, ported from coreboot `ec/lenovo/h8/acpi/*.asl`
//! into `acpi_dsl!` fragments.
//!
//! The fragments are concatenated by [`dsdt_aml`] and expect to be placed
//! inside a single DSDT:
//!
//! 1. root-scope helper names (`\TCRT`, `\TPSV`, `\FLVL`, `\PWRS`, `\PNOT`,
//!    `\PPKG`, brightness stubs) that the EC methods and thermal zones
//!    reference,
//! 2. the `EC__` device under the board's LPC scope (plus the ECMM/ECGS/TWRI
//!    raw-resource devices),
//! 3. the `\_TZ` thermal zones with the fan power resource,
//! 4. the `\_SI._SST` system-status indicator,
//! 5. optionally, HKEY charge-behaviour / threshold extensions.

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::vec::Vec;
use fstart_acpi::{AcpiPath, PcNamespace};
use fstart_acpi_macros::acpi_dsl;

use super::h8::{H8Config, H8IdleFan, H8Queries};

/// The EC device, `EC__` on the platform's LPC bridge (coreboot's
/// `h8_acpi_name()`), where the OS and board glue find the ThinkPad
/// methods (`...EC__.HKEY`).
#[must_use]
pub const fn ec<N: PcNamespace>() -> AcpiPath {
    N::LPC.child("EC")
}

/// `\_GPE._Lgg` on the EC's wake GPE (coreboot `ec/lenovo/h8/acpi/gpe.asl`):
/// read `EC__.WAKE`, wait 10 ms for the EC to deassert the line, and notify
/// the matching ACPI devices. Pass `has_dock = true` only when the board
/// emits `\_SB_.DOCK`.
#[must_use]
pub fn wake_gpe_aml<N: PcNamespace>(cfg: &H8Config, has_dock: bool) -> Vec<u8> {
    use fstart_acpi::Aml;
    use fstart_acpi::aml::{And, If, Local, Method, Notify, Path, Scope, Store};
    use fstart_acpi::ext::sleep::Sleep;
    let ec = ec::<N>();
    let wake_path = ec.child("WAKE");
    let bat0_path = ec.child("BAT0");
    let bat1_path = ec.child("BAT1");
    let lid_path = ec.child("LID_");
    let slpb_path = ec.child("SLPB");
    let wake = Path::new(wake_path.as_str());
    let bat0 = Path::new(bat0_path.as_str());
    let bat1 = Path::new(bat1_path.as_str());
    let lid = Path::new(lid_path.as_str());
    let slpb = Path::new(slpb_path.as_str());
    let dock = Path::new("\\_SB_.DOCK");

    let local0 = Local(0);
    let read_wake = Store::new(&local0, &wake);
    let debounce_ms: u8 = 10;
    let debounce = Sleep::new(&debounce_ms);
    let notify_status: u8 = 0x80;
    let notify_wake: u8 = 0x02;
    let notify_dock: u8 = 0x03;
    let notify_bat0 = Notify::new(&bat0, &notify_status);
    let notify_bat1 = Notify::new(&bat1, &notify_status);

    let bit_lid: u8 = 0x04;
    let bit_dock: u8 = 0x08;
    let bit_slpb: u8 = 0x10;
    let bit_generic: u8 = 0x80;
    let lid_cond = And::new(&fstart_acpi::aml::ZERO, &local0, &bit_lid);
    let lid_notify = Notify::new(&lid, &notify_wake);
    let on_lid = If::new(&lid_cond, alloc::vec![&lid_notify]);

    let dock_cond = And::new(&fstart_acpi::aml::ZERO, &local0, &bit_dock);
    let dock_notify = Notify::new(&dock, &notify_dock);
    let dock_slpb = Notify::new(&slpb, &notify_wake);
    let on_dock = if has_dock {
        If::new(&dock_cond, alloc::vec![&dock_notify, &dock_slpb])
    } else {
        If::new(&dock_cond, alloc::vec![&dock_slpb])
    };

    let slpb_cond = And::new(&fstart_acpi::aml::ZERO, &local0, &bit_slpb);
    let slpb_notify = Notify::new(&slpb, &notify_wake);
    let on_slpb = If::new(&slpb_cond, alloc::vec![&slpb_notify]);

    let generic_cond = And::new(&fstart_acpi::aml::ZERO, &local0, &bit_generic);
    let generic_notify = Notify::new(&slpb, &notify_wake);
    let on_generic = If::new(&generic_cond, alloc::vec![&generic_notify]);

    let method = alloc::format!("_L{:02X}", cfg.wake_gpe);
    let handler = Method::new(
        Path::new(&method),
        0,
        false,
        alloc::vec![
            &read_wake,
            &debounce,
            &notify_bat0,
            &notify_bat1,
            &on_lid,
            &on_dock,
            &on_slpb,
            &on_generic,
        ],
    );
    let mut bytes = Vec::new();
    Scope::new(Path::new("\\_GPE"), alloc::vec![&handler]).to_aml_bytes(&mut bytes);
    bytes
}

/// Produce all H8-related DSDT fragments: the EC device on the platform's
/// LPC bridge and the root-scope objects that reach it.
#[must_use]
pub fn dsdt_aml<N: PcNamespace>(cfg: &H8Config) -> Vec<u8> {
    dsdt_aml_with_brightness::<N>(
        cfg,
        &acpi_dsl! {
            Scope("\\") {
                Method("BRTU", 0, NotSerialized) { }
                Method("BRTD", 0, NotSerialized) { }
            }
        },
    )
}

/// Emit H8 with board-supplied root BRTU/BRTD methods. Boards without a
/// graphics brightness interface retain the no-op hooks in [`dsdt_aml`].
#[must_use]
pub fn dsdt_aml_with_brightness<N: PcNamespace>(
    cfg: &H8Config,
    brightness_hooks: &[u8],
) -> Vec<u8> {
    let mut lpc = ec_device_aml::<N>(cfg);
    // The EC is the keyboard controller too, whatever the southbridge.
    lpc.extend(fstart_acpi::devices::i8042_aml_with_ids(
        [0x60, 0x64],
        1,
        Some(12),
        cfg.ps2_eisaids,
    ));
    if cfg.has_radio_switch {
        lpc.extend_from_slice(&acpi_dsl! {
            Scope("EC__.HKEY") {
                Method("WLSW", 0, NotSerialized) { Return(GSTS); }
            }
        });
    }
    if cfg.bat_charge_behaviour {
        lpc.extend(hkey_charge_behaviour_aml());
    }
    if cfg.bat_thresholds {
        lpc.extend(match cfg.bat_threshold_backend {
            super::h8::H8BatteryThresholdBackend::RegistersB0 => hkey_thresholds_aml(),
            super::h8::H8BatteryThresholdBackend::Registers24 { bit7 } => thresholds_24_aml(bit7),
        });
        lpc.extend(threshold_interface_aml());
    }
    if cfg.has_power_meter {
        lpc.extend(power_meter_aml());
    }
    lpc.extend(thermal_alarm_aml(cfg));
    if let Some(fan) = cfg.idle_fan {
        lpc.extend(fan_reset_aml(fan));
    }

    let mut out = root_helpers_aml(cfg);
    out.extend_from_slice(brightness_hooks);
    out.extend(
        fstart_acpi::aml_linker::scope_vec(N::LPC.as_str(), &lpc)
            .expect("H8 required LPC scope emission failed"),
    );
    out.extend(thermal_zone_aml::<N>(cfg));
    if let Some(fan) = cfg.idle_fan {
        out.extend(idle_fan_aml::<N>(fan));
    }
    out.extend(si_status_aml::<N>(cfg));
    out
}

/// Brightness hooks for [`dsdt_aml_with_brightness`] that step the
/// platform IGD's backlight (`INCB`/`DECB`, which the IGD AML provides).
#[must_use]
pub fn igd_brightness<N: PcNamespace>() -> Vec<u8> {
    acpi_dsl! {
        Scope("\\") {
            Method("BRTU", 0, NotSerialized) {
                If (CondRefOf(#{const path 4 N::IGD.child("INCB")})) {
                    #{const path 4 N::IGD.child("INCB")}();
                }
            }
            Method("BRTD", 0, NotSerialized) {
                If (CondRefOf(#{const path 4 N::IGD.child("DECB")})) {
                    #{const path 4 N::IGD.child("DECB")}();
                }
            }
        }
    }
    .into()
}

/// `\UCMS`, through which `thinkpad_acpi` switches the ThinkLight (coreboot
/// `ec/lenovo/h8/acpi/thinklight.asl`, which a board's DSDT includes).
#[must_use]
pub fn thinklight<N: PcNamespace>() -> Vec<u8> {
    acpi_dsl! {
        Scope("\\") {
            Method("UCMS", 1, Serialized) {
                If (Arg0 == 0x0Cu32) {
                    #{const path 5 ec::<N>().child("LGHT")}(1u32);
                }
                If (Arg0 == 0x0Du32) {
                    #{const path 5 ec::<N>().child("LGHT")}(0u32);
                }
            }
        }
    }
    .into()
}

/// Root-scope names and fallback methods referenced across the H8 surface.
fn root_helpers_aml(cfg: &H8Config) -> Vec<u8> {
    let tcrt = cfg.critical_temp_celsius;
    let tpsv = cfg.passive_temp_celsius;
    acpi_dsl! {
        Scope("\\") {
            // Critical/passive trip temperatures in degrees Celsius; zero
            // lets the thermal-zone methods fall back to safe defaults
            // (coreboot reads these from the mainboard devicetree).
            Name("TCRT", #{byte tcrt});
            Name("TPSV", #{byte tpsv});

            // Fan level: 1 = disengaged (full speed), 0 = automatic.
            Name("FLVL", 0u32);

            // Power state indicator updated by the AC device.
            Name("PWRS", 0u32);

            // Coreboot speedstep cpu.asl: re-evaluate _PPC, then _CST, on
            // power-source changes. The Core 2 CPU AML defines \CNOT.
            Method("PNOT", 0, Serialized) {
                #{const "\\CNOT"}(0x80u32);
                Sleep(100u32);
                #{const "\\CNOT"}(0x81u32);
            }

        }
    }
    .into()
}

/// The relative `EC__` device plus its sibling raw-resource devices.
fn ec_device_aml<N: PcNamespace>(cfg: &H8Config) -> Vec<u8> {
    let ec_gpe = cfg.ec_gpe as u64;
    let wake_gpe = cfg.wake_gpe as u64;
    let os_data = cfg.resources.os.data.raw();
    let os_command = cfg.resources.os.command.raw();
    let smm_data = cfg.resources.smm().data.raw();
    let smm_command = cfg.resources.smm().command.raw();
    let gravity_data = cfg.resources.gravity().data.raw();
    let gravity_command = cfg.resources.gravity().command.raw();
    let battery_base = cfg.resources.battery_base();
    let battery_size = super::h8::H8Resources::BATTERY_SIZE;
    let pmh7_size = super::h8::H8Resources::PMH7_SIZE;
    let hkey_eisaid = u64::from(fstart_acpi::eisa_id(cfg.hkey_eisaid));
    let hbdc: u8 = cfg.has_bluetooth as u8;
    let hwan: u8 = cfg.has_wwan as u8;
    let hklt: u8 = cfg.has_thinklight as u8;
    let hkbl: u8 = cfg.has_keyboard_backlight as u8;
    let huwb: u8 = cfg.has_uwb as u8;
    let extended: u8 = cfg.bat_info_extended as u8;
    let mut aml: Vec<u8> = acpi_dsl! {
            Device("EC__") {
                Name("_HID", EisaId("PNP0C09"));
                Name("_UID", 0u32);
                Name("_GPE", #{byte ec_gpe});
                Method("_PRW", 0, NotSerialized) { Return(Package(#{dword wake_gpe}, 0x03u32)); }
                Mutex("ECLK", 0u8);

                OperationRegion("ERAM", EmbeddedControl, 0x00u32, 0x100u32);
                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0x02),
                    DKR1, 1,
                    Offset(0x05),
                    HSPA, 1,
                    Offset(0x06),
                    SNDS, 8,
                    Offset(0x0C),
                    LEDS, 8,
                    Offset(0x0D),
                    , 6,
                    KBBL, 2,
                    Offset(0x0F),
                    , 7,
                    TBSW, 1,
                    Offset(0x1A),
                    DKR2, 1,
                    Offset(0x2A),
                    EVNT, 8,
                    Offset(0x2F),
                    , 6,
                    FAND, 1,
                    FANA, 1,
                    Offset(0x30),
                    , 6,
                    ALMT, 1,
                    Offset(0x31),
                    , 2,
                    UWBE, 1,
                    Offset(0x32),
                    , 2,
                    WKLD, 1,
                    , 1,
                    WKFN, 1,
                    Offset(0x38),
                    B0ST, 4,
                    , 1,
                    B0CH, 1,
                    B0DI, 1,
                    B0PR, 1,
                    Offset(0x39),
                    B1ST, 4,
                    , 1,
                    B1CH, 1,
                    B1DI, 1,
                    B1PR, 1,
                    Offset(0x3A),
                    AMUT, 1,
                    , 3,
                    BTEB, 1,
                    WLEB, 1,
                    WWEB, 1,
                    Offset(0x3B),
                    , 1,
                    KBLT, 1,
                    , 2,
                    USPW, 1,
                    Offset(0x46),
                    , 2,
                    LIDS, 1,
                }

                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0x46),
                    , 4,
                    HPAC, 1,
                    Offset(0x48),
                    HPPI, 1,
                    GSTS, 1,
                    Offset(0x4E),
                    WAKE, 16,
                    Offset(0x78),
                    TMP0, 8,
                    TMP1, 8,
                    Offset(0x81),
                    PAGE, 8,
                    Offset(0x83),
                    FNKY, 8,
                    Offset(0xFE),
                    , 4,
                    DKR3, 1,
                }

                // Initialize the HKEY radio resume state when the EC
                // operation-region handler first becomes available.
                Method("_REG", 2, NotSerialized) {
                    If (Arg1 == 1u32) {
                        If (#{const "^HKEY.INIT"} == 0u32) {
                            Store(BTEB, #{const "^HKEY.WBDC"});
                            Store(WWEB, #{const "^HKEY.WWAN"});
                            Store(1u32, #{const "^HKEY.INIT"});
                        }
                    }
                }

                // Battery state bits (coreboot battery.asl).
                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0xA0),
                    BARC, 16,
                    BAFC, 16,
                    Offset(0xA8),
                    BAPR, 16,
                    BAVO, 16,
                }

                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0xA0),
                    BAMA, 16,
                    Offset(0xA4),
                    BACC, 16,
                }

                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0xA0),
                    BADC, 16,
                    BADV, 16,
                    , 16,
                    , 16,
                    , 16,
                    BASN, 16,
                }

                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0xA0),
                    BATY, 32,
                }

                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0xA0),
                    BAOE, 128,
                }

                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0xA0),
                    BANA, 128,
                }

                // Called on OperationRegion driver changes.
                Method("_CRS", 0, Serialized) {
                    Name("ECMD", ResourceTemplate {
                        IO(#{word os_data}, #{word os_data}, 0x01u8, 0x01u8);
                        IO(#{word os_command}, #{word os_command}, 0x01u8, 0x01u8);
                    });
                    Return(ECMD);
                }

                Method("TLED", 1, NotSerialized) { LEDS = Arg0; }
                Method("LED_", 2, NotSerialized) { TLED(Arg0 | Arg1); }
                Method("_INI", 0, NotSerialized) { }
                Method("MUTE", 1, NotSerialized) { AMUT = Arg0; }
                Method("RADI", 1, NotSerialized) { WLEB = Arg0; WWEB = Arg0; BTEB = Arg0; }
                Method("USBP", 1, NotSerialized) { USPW = Arg0; }
                Method("LGHT", 1, NotSerialized) { KBLT = Arg0; }
                Method("BEEP", 1, NotSerialized) { SNDS = Arg0; }

                Method("FANE", 1, Serialized) {
                    If (Arg0) {
                        FAND = 1u32;
                        FANA = 0u32;
                    } Else {
                        FAND = 0u32;
                        FANA = 1u32;
                    }
                }

                // Sleep button pressed.
                Method("_Q13", 0, NotSerialized) { Notify(SLPB, 0x80u32); }
                Method("_Q14", 0, NotSerialized) { BRTU(); }
                Method("_Q15", 0, NotSerialized) { BRTD(); }
                Method("_Q16", 0, NotSerialized) { Notify(#{const path 3 N::IGD}, 0x82u32); }

                Method("_Q26", 0, NotSerialized) {
                    Notify(AC__, 0x80u32);
                    PNOT();
                }

                // Lid opened / closed.
                Method("_Q2A", 0, NotSerialized) {
                    #{const "^HKEY.MHKQ"}(0x5002u32);
                    Notify(LID_, 0x80u32);
                }
                Method("_Q2B", 0, NotSerialized) {
                    #{const "^HKEY.MHKQ"}(0x5001u32);
                    Notify(LID_, 0x80u32);
                }

                // Hardware radio switch: on this event Linux updates its rfkill
                // state from HKEY.WLSW.
                Method("_Q41", 0, NotSerialized) { #{const "^HKEY.MHKQ"}(0x7000u32); }

                Device("BAT0") {
                    Name("_HID", EisaId("PNP0C0A"));
                    Name("_UID", 0u32);
                    Name("_PCL", Package(#{const "\\_SB_"}));
                    Name("BATS", Package(
                        0u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        1u32,
                        10800u32,
                        0u32,
                        0u32,
                        1u32,
                        1u32,
                        "",
                        "",
                        "",
                        "",
                    ));
                    Name("BATX", Package(
                        0u32,
                        0u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        1u32,
                        0xFFFFFFFFu32,
                        0u32,
                        0u32,
                        0xFFFFFFFFu32,
                        0x00017318u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        0x03E8u32,
                        0x01F4u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        "",
                        "",
                        "",
                        "",
                    ));
                    Name("BATI", Package(0u32, 0u32, 0u32, 0u32));

                    Method("_BIF", 0, NotSerialized) {
                        Return(BINF(BATS, BATX, 0x00u32));
                    }
                    Method("_BST", 0, NotSerialized) {
                        If (B0PR) {
                            Return(BSTA(0x00u32, BATI, B0CH, B0DI));
                        }
                        Return(Package(0u32, 0u32, 0u32, 0u32));
                    }
                    Method("_STA", 0, NotSerialized) {
                        If (B0PR) { Return(0x1Fu32); }
                        Return(0x0Fu32);
                    }
                }

                Device("BAT1") {
                    Name("_HID", EisaId("PNP0C0A"));
                    Name("_UID", 1u32);
                    Name("_PCL", Package(#{const "\\_SB_"}));
                    Name("BATS", Package(
                        0u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        1u32,
                        10800u32,
                        0u32,
                        0u32,
                        1u32,
                        1u32,
                        "",
                        "",
                        "",
                        "",
                    ));
                    Name("BATX", Package(
                        0u32,
                        0u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        1u32,
                        0xFFFFFFFFu32,
                        0u32,
                        0u32,
                        0xFFFFFFFFu32,
                        0x00017318u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        0x03E8u32,
                        0x01F4u32,
                        0xFFFFFFFFu32,
                        0xFFFFFFFFu32,
                        "",
                        "",
                        "",
                        "",
                    ));
                    Name("BATI", Package(0u32, 0u32, 0u32, 0u32));

                    Method("_BIF", 0, NotSerialized) {
                        Return(BINF(BATS, BATX, 0x10u32));
                    }
                    Method("_BST", 0, NotSerialized) {
                        If (B1PR) {
                            Return(BSTA(0x10u32, BATI, B1CH, B1DI));
                        }
                        Return(Package(0u32, 0u32, 0u32, 0u32));
                    }
                    Method("_STA", 0, NotSerialized) {
                        If (B1PR) { Return(0x1Fu32); }
                        Return(0x0Fu32);
                    }
                }

                // Battery critical low, trip point, thermal, attach and state-change events.
                Method("_Q22", 0, NotSerialized) {
                    If (B0PR) { Notify(BAT0, 0x80u32); }
                    If (B1PR) { Notify(BAT1, 0x80u32); }
                }
                Method("_Q24", 0, NotSerialized) { Notify(BAT0, 0x80u32); }
                Method("_Q25", 0, NotSerialized) { Notify(BAT1, 0x80u32); }
                Method("_Q46", 0, NotSerialized) { #{const "^HKEY.MHKQ"}(0x6012u32); }
                Method("_Q4A", 0, NotSerialized) { Notify(BAT0, 0x81u32); }
                Method("_Q4B", 0, NotSerialized) { Notify(BAT0, 0x80u32); }
                Method("_Q4C", 0, NotSerialized) { Notify(BAT1, 0x81u32); }
                Method("_Q4D", 0, NotSerialized) { Notify(BAT1, 0x80u32); }

                Device("LID_") {
                    Name("_HID", "PNP0C0D");
                    Method("_LID", 0, NotSerialized) { Return(LIDS); }
                    Method("_PRW", 0, NotSerialized) { Return(Package(#{dword wake_gpe}, 0x03u32)); }
                    Method("_PSW", 1, NotSerialized) {
                        If (Arg0) { WKLD = 1u32; } Else { WKLD = 0u32; }
                    }
                }

                Device("AC__") {
                    Name("_HID", "ACPI0003");
                    Name("_UID", 0u32);
                    Name("_PCL", Package(#{const "\\_SB_"}));
                    Method("_PSR", 0, NotSerialized) {
                        Local0 = HPAC;
                        PWRS = Local0;
                        PNOT();
                        Return(Local0);
                    }
                    Method("_STA", 0, NotSerialized) { Return(0x0Fu32); }
                }

                Device("SLPB") {
                    Name("_HID", EisaId("PNP0C0E"));
                    Method("_PRW", 0, NotSerialized) { Return(Package(#{dword wake_gpe}, 0x03u32)); }
                    Method("_PSW", 1, NotSerialized) {
                        If (Arg0) {
                            FNKY = 6u32;
                            WKFN = 1u32;
                        } Else {
                            FNKY = 0u32;
                            WKFN = 0u32;
                        }
                    }
                }

                Device("HKEY") {
                    Name("_HID", #{dword hkey_eisaid});
                    Name("BTN_", 0u32);
                    Name("BTAB", 0u32);
                    Name("DHKN", 0x080Cu32);
                    Name("EMSK", 0u32);
                    Name("ETAB", 0u32);
                    Name("EN__", 0u32);
                    Name("DHKC", 0u32);
                    Name("INIT", 0u32);
                    Name("HAST", 0u32);
                    Name("WBDC", 0u32);
                    Name("WWAN", 0u32);

                    Method("_STA", 0, NotSerialized) { Return(0x0Fu32); }

                    Method("MHKP", 0, NotSerialized) {
                        Local0 = BTN_;
                        If (Local0 != 0u32) {
                            BTN_ = 0u32;
                            Return(Local0);
                        }
                        Local0 = BTAB;
                        If (Local0 != 0u32) {
                            BTAB = 0u32;
                            Local0 = Local0 + 0x5000u32;
                            Return(Local0);
                        }
                        Return(0u32);
                    }

                    Method("RHK_", 1, NotSerialized) {
                        Local0 = 1u32 << (Arg0 - 1u32);
                        If (EMSK & Local0) {
                            BTN_ = 0x1000u32 + Arg0;
                            Notify(HKEY, 0x80u32);
                        }
                    }

                    Method("RHKX", 1, NotSerialized) {
                        If (EN__) {
                            BTN_ = Arg0;
                            Notify(HKEY, 0x80u32);
                        }
                    }

                    // Queue extended HKEY event (compatible with vendor firmware).
                    Method("MHKQ", 1, NotSerialized) {
                        RHKX(Arg0);
                    }

                    Method("RTAB", 1, NotSerialized) {
                        Local0 = 1u32 << (Arg0 - 1u32);
                        If (ETAB & Local0) {
                            BTAB = Arg0;
                            Notify(HKEY, 0x80u32);
                        }
                    }

                    Method("MHKC", 1, NotSerialized) {
                        DHKC = Arg0;
                        If (Arg0) {
                            EMSK = DHKN;
                            ETAB = 0xFFFFFFFFu32;
                        } Else {
                            EMSK = 0u32;
                            ETAB = 0u32;
                        }
                        EN__ = Arg0;
                    }

                    Method("MHKM", 2, NotSerialized) {
                        If (Arg0 <= 0x20u32) {
                            Local0 = 1u32 << (Arg0 - 1u32);
                            If (Arg1 != 0u32) {
                                DHKN = DHKN | Local0;
                            } Else {
                                DHKN = DHKN & ~Local0;
                            }
                            If (EN__) {
                                EMSK = DHKN;
                            }
                        }
                    }

                    Method("MHKA", 0, NotSerialized) { Return(0x07FFFFFFu32); }
                    Method("MHKG", 0, NotSerialized) { Return(TBSW << 3u32); }
                    Method("SSMS", 1, NotSerialized) { ALMT = Arg0; }
                    Method("MHKV", 0, NotSerialized) { Return(0x0100u32); }
                    Method("MMTS", 1, NotSerialized) {
                        If (Arg0) {
                            TLED(0x8Eu32);
                        } Else {
                            TLED(0x0Eu32);
                        }
                    }

                    Method("GBDC", 0, NotSerialized) {
                        HAST = 1u32;
                        If (HBDC) {
                            Local0 = 1u32;
                            If (BTEB != 0u32) { Local0 = Local0 | 2u32; }
                            Local0 = Local0 | (WBDC << 2u32);
                            Return(Local0);
                        }
                        Return(0u32);
                    }

                    Method("SBDC", 1, NotSerialized) {
                        HAST = 1u32;
                        If (HBDC) {
                            Local0 = (Arg0 & 2u32) >> 1u32;
                            BTEB = Local0;
                            Local0 = (Arg0 & 4u32) >> 2u32;
                            WBDC = Local0;
                        }
                    }

                    Method("GWAN", 0, NotSerialized) {
                        HAST = 1u32;
                        If (HWAN) {
                            Local0 = 1u32;
                            If (WWEB != 0u32) { Local0 = Local0 | 2u32; }
                            Local0 = Local0 | WWAN << 2u32;
                            Return(Local0);
                        }
                        Return(0u32);
                    }

                    Method("SWAN", 1, NotSerialized) {
                        HAST = 1u32;
                        If (HWAN) {
                            Local0 = (Arg0 & 2u32) >> 1u32;
                            WWEB = Local0;
                            WWAN = (Arg0 & 4u32) >> 2u32;
                        }
                    }

                    Method("MLCG", 1, NotSerialized) {
                        Local0 = 0x0u32;
                        If (HKBL) {
                            Local0 = Local0 | 0x200u32;
                            Local0 = Local0 | KBBL & 0x3u32;
                        }
                        If (HKLT) {
                            Local0 = Local0 | (KBLT & 0x1u32) << 4u32;
                        }
                        Return(Local0);
                    }

                    Method("MLCS", 1, NotSerialized) {
                        If (HKBL) {
                            KBBL = Arg0 & 0x3u32;
                        }
                    }

                    Method("GUWB", 0, NotSerialized) {
                        If (HUWB) {
                            Local0 = 1u32;
                            If (UWBE != 0u32) { Local0 = Local0 | 2u32; }
                            Return(Local0);
                        }
                        Return(0u32);
                    }

                    Method("SUWB", 1, NotSerialized) {
                        If (HUWB) {
                            Local0 = (Arg0 & 2u32) >> 1u32;
                            UWBE = Local0;
                        }
                    }

                    // Called from _WAK: restore radio resume states.
                    Method("WAKE", 1, NotSerialized) {
                        If (HAST) {
                            BTEB = WBDC;
                            WWEB = WWAN;
                        }
                    }
                }

                Method("_Q64", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x05u32); }
                Method("_Q65", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x06u32); }
                Method("_Q6A", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x1Bu32); }
                Method("_Q1F", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x12u32); }
                Method("_Q63", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x14u32); }
                Method("_Q19", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x18u32); }
                Method("_Q1C", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x19u32); }
                Method("_Q1D", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x1Au32); }

                // Battery information helpers shared by BAT0/BAT1.
                Method("BPAG", 1, NotSerialized) { PAGE = Arg0; }
                Method("BSTA", 4, NotSerialized) {
                    Acquire(ECLK, 0xffffu16);
                    Local0 = 0u32;
                    BPAG(Arg0 | 1u32);
                    Local1 = BAMA;
                    Local1 = Local1 >> 0x0Fu32;
                    BPAG(Arg0);
                    Local2 = BAPR;
                    If (Arg2) {
                        Local0 = Local0 | 2u32;
                    } Else {
                        If (Arg3) {
                            Local0 = Local0 | 1u32;
                            Local2 = 0x10000u32 - Local2;
                        } Else {
                            Local2 = 0u32;
                        }
                    }
                    If (Local2 >= 0x8000u32) {
                        Local2 = 0u32;
                    }
                    Arg1[0] = Local0;
                    If (Local1 != 0u32) {
                        Arg1[2] = BARC * 10u32;
                        Local2 = Local2 * BAVO;
                        Local2 /= 1000u32;
                        Arg1[1] = Local2;
                    } Else {
                        Arg1[2] = BARC;
                        Arg1[1] = Local2;
                    }
                    Arg1[3] = BAVO;
                    Release(ECLK);
                    Return(Arg1);
                }

                Method("BINF", 3, Serialized) {
                    BINX(Arg1, Arg2);
                    Arg0[0] = DeRefOf(Index(Arg1, 0x01u32));
                    Arg0[1] = DeRefOf(Index(Arg1, 0x02u32));
                    Arg0[2] = DeRefOf(Index(Arg1, 0x03u32));
                    Arg0[3] = DeRefOf(Index(Arg1, 0x04u32));
                    Local0 = DeRefOf(Index(Arg1, 0x05u32));
                    If (Local0 != 0xFFFFFFFFu32) {
                        Arg0[4] = Local0;
                    }
                    Arg0[5] = DeRefOf(Index(Arg1, 0x06u32));
                    Arg0[6] = DeRefOf(Index(Arg1, 0x07u32));
                    Local0 = DeRefOf(Index(Arg1, 0x0Eu32));
                    If (Local0 != 0xFFFFFFFFu32) {
                        Arg0[7] = Local0;
                    }
                    Local0 = DeRefOf(Index(Arg1, 0x0Fu32));
                    If (Local0 != 0xFFFFFFFFu32) {
                        Arg0[8] = Local0;
                    }
                    Arg0[9] = DeRefOf(Index(Arg1, 0x10u32));
                    Arg0[10] = DeRefOf(Index(Arg1, 0x11u32));
                    Arg0[11] = DeRefOf(Index(Arg1, 0x12u32));
                    Arg0[12] = DeRefOf(Index(Arg1, 0x13u32));
                    Return(Arg0);
                }

                Method("BINX", 2, Serialized) {
                    Acquire(ECLK, 0xffffu16);
                    BPAG(Arg1 | 1u32);
                    Local0 = BAMA;
                    Local0 = Local0 >> 0x0Fu32;
                    If (#{byte extended}) { Local5 = BACC; }
                    BPAG(Arg1);
                    Local2 = BAFC;
                    BPAG(Arg1 | 2u32);
                    Local1 = BADC;
                    Local3 = BADV;
                    Local4 = 0u32;
                    If (Local0 != 0u32) {
                        Local1 = Local1 * 10u32;
                        Local2 = Local2 * 10u32;
                        Local4 = 200u32;
                    } ElseIf (Local3 != 0u32) {
                        Local4 = 200000u32;
                        Local4 /= Local3;
                    }
                    Arg0[1] = Local0 ^ 1u32;
                    Arg0[2] = Local1;
                    Arg0[3] = Local2;
                    Arg0[5] = Local3;
                    Arg0[6] = Local2 / 20u32;
                    Arg0[7] = Local4;
                    If (#{byte extended}) { Arg0[8] = Local5; }
                    Local0 = BASN;
                    Name("SERN", Buffer(
                        0x20u8, 0x20u8, 0x20u8, 0x20u8, 0x20u8, 0x00u8
                    ));
                    Local1 = 4u32;
                    While (Local0 != 0u32) {
                        Local2 = Local0 % 10u32;
                        Local0 /= 10u32;
                        SERN[Local1] = Local2 + 48u32;
                        Local1--;
                    }
                    Arg0[17] = SERN;
                    BPAG(Arg1 | 4u32);
                    Name("TYPE", Buffer(0u8, 0u8, 0u8, 0u8, 0u8));
                    TYPE = BATY;
                    Arg0[18] = TYPE;
                    BPAG(Arg1 | 5u32);
                    Arg0[19] = BAOE;
                    BPAG(Arg1 | 6u32);
                    Arg0[16] = BANA;
                    Release(ECLK);
                    Return(Arg0);
                }

                // Radio presence flags consumed by HKEY (coreboot ssdt.c).
                Name("HBDC", #{byte hbdc});
                Name("HWAN", #{byte hwan});
                Name("HKLT", #{byte hklt});
                Name("HKBL", #{byte hkbl});
                Name("HUWB", #{byte huwb});
            }

            // EC SMM interface.
            Device("ECMM") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 10u32);
                Name("_CRS", ResourceTemplate {
                    IO(#{word smm_data}, #{word smm_data}, 0x01u8, 0x01u8);
                    IO(#{word smm_command}, #{word smm_command}, 0x01u8, 0x01u8);
                });
            }

            // EC gravity sensor interface.
            Device("ECGS") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 11u32);
                Name("_CRS", ResourceTemplate {
                    IO(#{word gravity_data}, #{word gravity_data}, 0x01u8, 0x01u8);
                    IO(#{word gravity_command}, #{word gravity_command}, 0x01u8, 0x01u8);
                });
            }

            // Battery two-wire interface.
            Device("TWRI") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 12u32);
                Name("_CRS", ResourceTemplate {
                    IO(#{word battery_base}, #{word battery_base}, #{byte battery_size}, #{byte battery_size});
                });
            }
    }
    .into();
    if let Some(pmh7_base) = cfg.resources.pmh7_base {
        let pmh7_base = pmh7_base.get();
        // PMH7 resource window.
        aml.extend_from_slice(&Vec::<u8>::from(acpi_dsl! {
            Device("PMH7") {
                Name("_HID", EisaId("PNP0C02"));
                Name("_UID", 13u32);
                Name("_CRS", ResourceTemplate {
                    IO(#{word pmh7_base}, #{word pmh7_base}, #{byte pmh7_size}, #{byte pmh7_size});
                });
            }
        }));
    }
    aml.extend(match cfg.queries {
        H8Queries::Classic => classic_queries_aml(2, 3),
        H8Queries::AltFnF2F3 => classic_queries_aml(0, 2),
        H8Queries::UsbC => usbc_queries_aml(),
    });
    if cfg.bat_info_extended {
        aml.extend_from_slice(&acpi_dsl! {
            Scope("EC__.BAT0") {
                Method("_BIX", 0, NotSerialized) { Return(BINX(BATX, 0x00u32)); }
            }
            Scope("EC__.BAT1") {
                Method("_BIX", 0, NotSerialized) { Return(BINX(BATX, 0x10u32)); }
            }
        });
    }
    aml
}

/// The queries that only [`H8Queries::Classic`] and [`H8Queries::AltFnF2F3`]
/// have, or that mean something else there. `fn_f2` and `fn_f3` are the
/// hotkeys that 0x11 and 0x12 report, 0 for none.
fn classic_queries_aml(fn_f2: u8, fn_f3: u8) -> Vec<u8> {
    acpi_dsl! {
        Scope("EC__") {
            // AC removed. The T60's dock wants an eject request then.
            Method("_Q27", 0, NotSerialized) {
                Notify(AC__, 0x80u32);
                EVNT = 0x50u32;
                PNOT();
            }
            // Battery hot, battery critically hot.
            Method("_Q4E", 0, NotSerialized) { #{const "^HKEY.MHKQ"}(0x6011u32); }
            Method("_Q4F", 0, NotSerialized) { #{const "^HKEY.MHKQ"}(0x6012u32); }

            Method("_Q10", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x01u32); }
            Method("_Q11", 0, NotSerialized) {
                If (#{byte fn_f2}) { #{const "^HKEY.RHK_"}(#{byte fn_f2}); }
            }
            Method("_Q12", 0, NotSerialized) { #{const "^HKEY.RHK_"}(#{byte fn_f3}); }
            Method("_Q17", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x08u32); }
            // Fn-F9, not the dock's eject button (0x50).
            Method("_Q18", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x09u32); }
            Method("_Q66", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x0Au32); }
            Method("_Q1A", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x0Bu32); }
            Method("_Q1B", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x0Cu32); }
            Method("_Q62", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x0Du32); }
            Method("_Q60", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x0Eu32); }
            Method("_Q61", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x0Fu32); }
            Method("_Q67", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x13u32); }
            Method("_Q5C", 0, NotSerialized) { #{const "^HKEY.RTAB"}(0x0Bu32); }
            Method("_Q5D", 0, NotSerialized) { #{const "^HKEY.RTAB"}(0x0Cu32); }
            Method("_Q5E", 0, NotSerialized) { #{const "^HKEY.RTAB"}(0x09u32); }
            Method("_Q5F", 0, NotSerialized) { #{const "^HKEY.RTAB"}(0x0Au32); }
        }
    }
    .into()
}

/// The queries of [`H8Queries::UsbC`].
fn usbc_queries_aml() -> Vec<u8> {
    acpi_dsl! {
        Scope("EC__") {
            Method("_Q27", 0, NotSerialized) {
                Notify(AC__, 0x80u32);
                PNOT();
            }
            // A battery's full charge capacity changed: `_BIF` is stale.
            Method("_Q2F", 0, NotSerialized) {
                If (B0PR) { Notify(BAT0, 0x81u32); }
                If (B1PR) { Notify(BAT1, 0x81u32); }
            }
            // UCSI: a platform that describes the USB-C ports to the OS must
            // notify its UCSI device here. None does.
            Method("_Q4F", 0, NotSerialized) { }

            Method("_Q11", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x02u32); }
            Method("_Q66", 0, NotSerialized) { #{const "^HKEY.RHK_"}(0x09u32); }
            Method("_Q60", 0, NotSerialized) { #{const "^HKEY.RHKX"}(0x1314u32); }
            Method("_Q61", 0, NotSerialized) { #{const "^HKEY.RHKX"}(0x1315u32); }
            Method("_Q62", 0, NotSerialized) { #{const "^HKEY.RHKX"}(0x1311u32); }
        }
    }
    .into()
}

/// The `\_TZ` thermal zones (coreboot `thermal.asl`). `X61` selects both
/// zones via `H8_HAS_2ND_THERMAL_ZONE`.
fn thermal_zone_aml<N: PcNamespace>(cfg: &H8Config) -> Vec<u8> {
    let mut aml: Vec<u8> = acpi_dsl! {
        Scope("\\_TZ_") {
            Method("CTOK", 1, NotSerialized) {
                Local0 = Arg0 * 10u32;
                Local0 = Local0 + 2732u32;
                If (Local0 <= 2732u32) { Return(3000u32); }
                If (Local0 > 4012u32) { Return(3000u32); }
                Return(Local0);
            }
            ThermalZone("THM0") {
                Name("_TZP", 100u32);
                Name("_TSP", 100u32);
                Name("_TC1", 0x02u32);
                Name("_TC2", 0x05u32);
                Method("_PSL", 0, Serialized) { Return(#{const "PPKG"}); }
                Method("GCRT", 0, NotSerialized) {
                    Local0 = TCRT;
                    If (Local0 > 0u32) { Return(Local0); }
                    Return(127u32);
                }
                Method("GPSV", 0, NotSerialized) {
                    Local0 = TPSV;
                    If (Local0 > 0u32) { Return(Local0); }
                    Return(95u32);
                }
                Method("_CRT", 0, NotSerialized) { Return(CTOK(GCRT())); }
                Method("_PSV", 0, NotSerialized) { Return(CTOK(GPSV())); }
                Method("_TMP", 0, NotSerialized) {
                    Local0 = #{const path 5 ec::<N>().child("TMP0")};
                    If (Local0 == 128u32) { Return(CTOK(40u32)); }
                    Return(CTOK(Local0));
                }
                Method("_AC0", 0, NotSerialized) {
                    Local0 = GPSV();
                    Local0 = Local0 - 10u32;
                    If (FLVL != 0u32) { Local0 = Local0 - 5u32; }
                    Return(CTOK(Local0));
                }
                Name("_AL0", Package(FAN_));
                PowerResource("FPWR", 0u8, 0u16) {
                    Method("_STA", 0, NotSerialized) { Return(FLVL); }
                    Method("_ON", 0, NotSerialized) {
                        #{const path 5 ec::<N>().child("FANE")}(1u32);
                        FLVL = 1u32;
                        Notify(#{const "\\_TZ_.THM0"}, 0x82u32);
                    }
                    Method("_OFF", 0, NotSerialized) {
                        #{const path 5 ec::<N>().child("FANE")}(0u32);
                        FLVL = 0u32;
                        Notify(#{const "\\_TZ_.THM0"}, 0x82u32);
                    }
                }
                Device("FAN_") {
                    Name("_HID", EisaId("PNP0C0B"));
                    Name("_PR0", Package(FPWR));
                }
            }
        }
    }
    .into();
    if cfg.second_thermal_zone {
        aml.extend_from_slice(&acpi_dsl! {
            Scope("\\_TZ_") {
                ThermalZone("THM1") {
                    Name("_TZP", 100u32);
                    Name("_TSP", 100u32);
                    Name("_TC1", 0x02u32);
                    Name("_TC2", 0x05u32);
                    Method("_PSL", 0, Serialized) { Return(#{const "PPKG"}); }
                    Method("_CRT", 0, NotSerialized) { Return(CTOK(99u32)); }
                    Method("_PSV", 0, NotSerialized) { Return(CTOK(94u32)); }
                    Method("_TMP", 0, NotSerialized) {
                        Local0 = #{const path 5 ec::<N>().child("TMP1")};
                        If (Local0 == 128u32) { Return(CTOK(40u32)); }
                        Return(CTOK(Local0));
                    }
                }
            }
        });
    }
    aml
}

/// ACPI power meter for the AC adapter's input power, and `HKEY.PWMC`, by
/// which Lenovo's Windows driver learns that the EC measures it.
///
/// The EC averages over a fixed 2 s and reports units of 100 mW, high byte
/// first.
fn power_meter_aml() -> Vec<u8> {
    acpi_dsl! {
        Scope("EC__") {
            Field("ERAM", ByteAcc, NoLock, Preserve) {
                Offset(0xCC),
                ACPH, 8,
                ACPL, 8,
            }
            Device("PWRM") {
                Name("_HID", "ACPI000D");
                Name("_UID", 0u32);
                Name("_PMC", Package(
                    1u32,       // Measures, without limits or trip points.
                    0u32,       // Unit: mW.
                    0u32,       // Input power.
                    80000u32,   // Accuracy: 80 %, in 0.001 %.
                    1000u32,    // Sampling time, ms.
                    2000u32,    // Minimum averaging interval, ms.
                    2000u32,    // Maximum averaging interval, ms.
                    0u32,       // Hysteresis margin.
                    0u32,       // The hardware limit is fixed.
                    0u32,       // Minimum hardware limit.
                    0u32,       // Maximum hardware limit.
                    "AC adapter",
                    "",
                    "H8 EC",
                ));
                Name("_PMD", Package(#{const "\\_SB_"}));
                Method("_PMM", 0, Serialized) {
                    If (HPAC == 0u32) { Return(0u32); }
                    Local0 = ACPH;
                    Local1 = ACPL;
                    // The EC updated the word between the two reads.
                    Local2 = ACPH;
                    If (Local0 != Local2) { Local1 = ACPL; }
                    Return(((Local2 << 8u32) | Local1) * 100u32);
                }
                Method("_GAI", 0, NotSerialized) { Return(2000u32); }
                Method("_PAI", 1, NotSerialized) {
                    If (Arg0 == 2000u32) { Return(0u32); }
                    Return(1u32);
                }
            }
        }
        Scope("EC__.HKEY") {
            Method("PWMC", 0, NotSerialized) { Return(1u32); }
        }
    }
    .into()
}

/// `_Q40`: a sensor crossed a threshold of the EC's thermal table. The OS
/// reads the temperature right away instead of at its next 10 s poll.
fn thermal_alarm_aml(cfg: &H8Config) -> Vec<u8> {
    if cfg.thermal_status_levels {
        acpi_dsl! {
            Scope("EC__") {
                Field("ERAM", ByteAcc, NoLock, Preserve) {
                    Offset(0x8A),
                    // One bit per sensor above thermal status level 2.
                    TSL2, 7,
                }
                Method("_Q40", 0, NotSerialized) {
                    Notify(#{const "\\_TZ_.THM0"}, 0x80u32);
                    If (TSL2 != 0u32) { #{const "^HKEY.MHKQ"}(0x6022u32); }
                }
            }
        }
        .into()
    } else {
        acpi_dsl! {
            Scope("EC__") {
                Method("_Q40", 0, NotSerialized) {
                    Notify(#{const "\\_TZ_.THM0"}, 0x80u32);
                }
            }
        }
        .into()
    }
}

/// `EC__.FRST`: make the EC forget that the fan was on. In automatic mode it
/// otherwise never leaves the lowest level. The EC keeps control of the fan
/// and starts it again from its own thermal table.
///
/// The OS may call this at any temperature, for example while it sets up the
/// fan device, so the EC's reading decides: 0 and 128, for which `_TMP` makes
/// up a temperature, and a warm CPU leave the fan alone, as does a fan the OS
/// or the user drives. `FRSD` records that the reset went out.
fn fan_reset_aml(fan: H8IdleFan) -> Vec<u8> {
    let stop_below = fan.stop_below;
    acpi_dsl! {
        Scope("EC__") {
            Field("ERAM", ByteAcc, NoLock, Preserve) {
                Offset(0x23),
                MISC, 8,
            }
            Method("FRST", 0, Serialized) {
                Local0 = TMP0;
                If ((Local0 != 0u32) && (Local0 < #{byte stop_below})) {
                    If ((FANA != 0u32) && (FAND == 0u32)) {
                        MISC = 0x0Au32;
                        Store(1u32, #{const "\\_TZ_.THM0.FRSD"});
                    }
                }
            }
        }
    }
    .into()
}

/// The second active trip point of `THM0`, whose "fan" is the EC's fan state:
/// switching it off resets that state, switching it on does nothing.
///
/// The trip point rises only after a reset. After a refused one it stays, so
/// the OS tries again the next time the CPU cools down past it.
fn idle_fan_aml<N: PcNamespace>(fan: H8IdleFan) -> Vec<u8> {
    let H8IdleFan {
        stop_below,
        rearm_at,
    } = fan;
    acpi_dsl! {
        Scope("\\_TZ_.THM0") {
            // The state the OS asked for, not whether the fan turns: `_STA`
            // must not read the EC.
            Name("FST1", 1u32);
            Name("FRSD", 0u32);
            Method("_AC1", 0, NotSerialized) {
                If (FRSD) { Return(CTOK(#{byte rearm_at})); }
                Return(CTOK(#{byte stop_below}));
            }
            PowerResource("FPW1", 0u8, 0u16) {
                Method("_STA", 0, NotSerialized) { Return(FST1); }
                Method("_ON", 0, NotSerialized) {
                    FST1 = 1u32;
                    FRSD = 0u32;
                    // 0x81: the trip points changed.
                    Notify(#{const "\\_TZ_.THM0"}, 0x81u32);
                }
                Method("_OFF", 0, NotSerialized) {
                    #{const path 5 ec::<N>().child("FRST")}();
                    FST1 = 0u32;
                    Notify(#{const "\\_TZ_.THM0"}, 0x81u32);
                }
            }
            Device("FAN1") {
                Name("_HID", EisaId("PNP0C0B"));
                Name("_UID", 1u32);
                Name("_PR0", Package(FPW1));
            }
            Name("_AL1", Package(FAN1));
        }
        // Two fans need distinct `_UID`s.
        Scope("\\_TZ_.THM0.FAN_") { Name("_UID", 0u32); }
    }
    .into()
}

/// `\_SI._SST` system status indicator (coreboot `systemstatus.asl`).
fn si_status_aml<N: PcNamespace>(cfg: &H8Config) -> Vec<u8> {
    if cfg.has_led_logo {
        acpi_dsl! {
            Scope("\\_SI") {
                Method("_SST", 1, NotSerialized) {
                    If (Arg0 == 0u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0x00u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x07u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x0Au32);
                    }
                    If (Arg0 == 1u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0x80u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x07u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x8Au32);
                    }
                    If (Arg0 == 2u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0x80u32);
                        #{const path 5 ec::<N>().child("TLED")}(0xC7u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x8Au32);
                    }
                    If (Arg0 == 3u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0xA0u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x87u32);
                        #{const path 5 ec::<N>().child("TLED")}(0xAAu32);
                    }
                }
            }
        }
        .into()
    } else {
        acpi_dsl! {
            Scope("\\_SI") {
                Method("_SST", 1, NotSerialized) {
                    If (Arg0 == 0u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0x00u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x07u32);
                    }
                    If (Arg0 == 1u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0x80u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x07u32);
                    }
                    If (Arg0 == 2u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0x80u32);
                        #{const path 5 ec::<N>().child("TLED")}(0xC7u32);
                    }
                    If (Arg0 == 3u32) {
                        #{const path 5 ec::<N>().child("TLED")}(0xA0u32);
                        #{const path 5 ec::<N>().child("TLED")}(0x87u32);
                    }
                }
            }
        }
        .into()
    }
}

/// HKEY charge-behaviour extension (coreboot
/// `thinkpad_bat_charge_behaviour.asl`), re-opening the HKEY scope.
fn hkey_charge_behaviour_aml() -> Vec<u8> {
    acpi_dsl! {
        Scope("EC__") {
            Field("ERAM", ByteAcc, NoLock, Preserve) {
                Offset(0x0F),
                B0IC, 1,
                B1IC, 1,
                B0FD, 1,
                B1FD, 1,
                Offset(0x21),
                BAET, 16,
                Offset(0xB4),
                B0CB, 8,
                Offset(0xB5),
                B1CB, 8,
            }

            // BDSS: set force-discharge state.
            Method("BDSS", 1, NotSerialized) {
                Local0 = Arg0 & 0x1u32;
                Local1 = (Arg0 >> 8u32) & 0x3u32;
                Local2 = (Arg0 >> 1u32) & 0x1u32;
                Local3 = 0x0u32;
                If (Local0 != 0u32) {
                    If (HPAC == 0u32) { Return(0x0u32); }
                    Local3 = 0x6u32;
                } Else {
                    // Command 0x3 (disable force-discharge) affects all batteries.
                    Local3 = 0x3u32;
                }
                If (Local2 == 0u32) {
                    If (Local1 == 1u32) {
                        B0CB = Local3;
                        Return(0x0u32);
                    }
                    If (Local1 == 2u32) {
                        B1CB = Local3;
                        Return(0x0u32);
                    }
                }
                Return(1u32 << 31u32);
            }

            // BDSG: get force-discharge state.
            Method("BDSG", 1, NotSerialized) {
                Local0 = 0x0u32;
                Local1 = 0x0u32;
                Local2 = 0x0u32;
                If (Arg0 == 1u32) {
                    Local0 = B0PR;
                    Local1 = B0FD;
                } ElseIf (Arg0 == 2u32) {
                    Local0 = B1PR;
                    Local1 = B1FD;
                } Else {
                    Return(1u32 << 31u32);
                }
                If (Local0 != 0u32) {
                    Local2 = Local2 | 0x100u32;
                    If (Local1 != 0u32) {
                        Local2 = Local2 | 0x1u32;
                    }
                }
                Return(Local2);
            }

            // BICS: set inhibit-charge state.
            Method("BICS", 1, NotSerialized) {
                Local0 = Arg0 & 0x1u32;
                Local1 = (Arg0 >> 4u32) & 0x3u32;
                Local2 = (Arg0 >> 8u32) & 0xffffu32;
                Local3 = 0x0u32;
                Local4 = 0x0u32;
                If (Local2 != 0xffffu32) {
                    Local4 = Local2 >> 8u32;
                }
                If (Local4 == 0x0u32) {
                    If (Local0 != 0u32) {
                        // Command 0x5 inhibits only the battery of the register written;
                        // command 0x2 inhibits all batteries on dual-battery systems.
                        Local3 = 0x5u32;
                    } Else {
                        // Command 0x1 (disable inhibit-charge) affects all batteries.
                        Local3 = 0x1u32;
                    }
                    If (Local1 == 1u32) {
                        BAET = Local2;
                        B0CB = Local3;
                        Return(0x0u32);
                    }
                    If (Local1 == 2u32) {
                        BAET = Local2;
                        B1CB = Local3;
                        Return(0x0u32);
                    }
                }
                Return(1u32 << 31u32);
            }

            // BICG: get inhibit-charge state.
            Method("BICG", 1, NotSerialized) {
                Local0 = 0x0u32;
                Local1 = 0x0u32;
                Local2 = 0x0u32;
                If (Arg0 == 1u32) {
                    Local0 = B0PR;
                    Local1 = B0IC;
                } ElseIf (Arg0 == 2u32) {
                    Local0 = B1PR;
                    Local1 = B1IC;
                } Else {
                    Return(1u32 << 31u32);
                }
                If (Local0 != 0u32) {
                    Local2 = Local2 | 0x20u32;
                    If (Local1 != 0u32) {
                        Local2 = Local2 | 0x1u32;
                    }
                }
                Return(Local2);
            }

            // RBCB: reset charge behaviour on AC detach (called from _Q27).
            Method("RBCB", 1, NotSerialized) {
                If (Arg0 == 0u32) {
                    BDSS(0x100u32);
                    BDSS(0x200u32);
                }
            }
        }
    }
    .into()
}

/// Selector-based backend (coreboot `thinkpad_bat_thresholds_24.asl`).
/// A shared mutex protects selector + data across both battery methods.
fn thresholds_24_aml(bit7: bool) -> Vec<u8> {
    let write_mask = if bit7 { 0u32 } else { 0x80u32 };
    let read_mask = if bit7 { 0xffu32 } else { 0x7fu32 };
    acpi_dsl! {
        Scope("EC__") {
            Mutex("BTMX", 0u8);
            Field("ERAM", ByteAcc, NoLock, Preserve) {
                Offset(0x03), , 2, BSTP, 1,
                Offset(0x24), TSH0, 8, TSH1, 8,
            }
        }
        Scope("EC__.BAT0") {
            Method("SETT", 2, Serialized) {
                If ((Arg0 <= 1u32) && (Arg1 <= 100u32)) {
                    Acquire(BTMX, 0xffffu16);
                    BSTP = Arg0;
                    TSH0 = Arg1 | #{byte write_mask};
                    Release(BTMX);
                }
            }
            Method("GETT", 1, Serialized) {
                If (Arg0 <= 1u32) {
                    Acquire(BTMX, 0xffffu16);
                    BSTP = Arg0;
                    Local0 = TSH0 & #{byte read_mask};
                    Release(BTMX);
                    Return(Local0);
                }
                Return(0u32);
            }
        }
        Scope("EC__.BAT1") {
            Method("SETT", 2, Serialized) {
                If ((Arg0 <= 1u32) && (Arg1 <= 100u32)) {
                    Acquire(BTMX, 0xffffu16);
                    BSTP = Arg0;
                    TSH1 = Arg1 | #{byte write_mask};
                    Release(BTMX);
                }
            }
            Method("GETT", 1, Serialized) {
                If (Arg0 <= 1u32) {
                    Acquire(BTMX, 0xffffu16);
                    BSTP = Arg0;
                    Local0 = TSH1 & #{byte read_mask};
                    Release(BTMX);
                    Return(Local0);
                }
                Return(0u32);
            }
        }
    }
    .into()
}

/// ThinkPad public threshold API, shared by both register backends. References
/// are relative to HKEY's EC parent, so relocated LPC namespaces keep working.
/// Selector 0 retains Coreboot's "any battery" policy: either successful
/// readback is sufficient. Selectors 1/2 require that battery's readback.
fn threshold_interface_aml() -> Vec<u8> {
    acpi_dsl! {
        Scope("EC__.HKEY") {
            Method("BCSS", 1, Serialized) {
                Local0 = Arg0 & 0xffu32;
                Local1 = (Arg0 >> 8u32) & 3u32;
                If (Local0 > 100u32) { Return(0x80000000u32); }
                If (Local1 == 0u32) {
                    #{const "^^BAT0.SETT"}(1u32, Local0);
                    #{const "^^BAT1.SETT"}(1u32, Local0);
                    Local2 = ^^BAT0.GETT(1u32);
                    Local3 = ^^BAT1.GETT(1u32);
                    Local2 = Local0 != Local2;
                    Local3 = Local0 != Local3;
                    Return(((Local2 && Local3) & 1u32) << 31u32);
                }
                If (Local1 == 1u32) {
                    #{const "^^BAT0.SETT"}(1u32, Local0);
                    Local2 = ^^BAT0.GETT(1u32);
                    Return(((Local0 != Local2) & 1u32) << 31u32);
                }
                If (Local1 == 2u32) {
                    #{const "^^BAT1.SETT"}(1u32, Local0);
                    Local2 = ^^BAT1.GETT(1u32);
                    Return(((Local0 != Local2) & 1u32) << 31u32);
                }
                Return(0x80000000u32);
            }
            Method("BCCS", 1, Serialized) {
                Local0 = Arg0 & 0xffu32;
                Local1 = (Arg0 >> 8u32) & 3u32;
                If (Local0 > 100u32) { Return(0x80000000u32); }
                If (Local1 == 0u32) {
                    #{const "^^BAT0.SETT"}(0u32, Local0);
                    #{const "^^BAT1.SETT"}(0u32, Local0);
                    Local2 = ^^BAT0.GETT(0u32);
                    Local3 = ^^BAT1.GETT(0u32);
                    Local2 = Local0 != Local2;
                    Local3 = Local0 != Local3;
                    Return(((Local2 && Local3) & 1u32) << 31u32);
                }
                If (Local1 == 1u32) {
                    #{const "^^BAT0.SETT"}(0u32, Local0);
                    Local2 = ^^BAT0.GETT(0u32);
                    Return(((Local0 != Local2) & 1u32) << 31u32);
                }
                If (Local1 == 2u32) {
                    #{const "^^BAT1.SETT"}(0u32, Local0);
                    Local2 = ^^BAT1.GETT(0u32);
                    Return(((Local0 != Local2) & 1u32) << 31u32);
                }
                Return(0x80000000u32);
            }
            Method("BCSG", 1, Serialized) {
                If (Arg0 == 1u32) {
                    Local0 = ^^BAT0.GETT(1u32);
                    Return(0x300u32 | Local0);
                }
                If (Arg0 == 2u32) {
                    Local0 = ^^BAT1.GETT(1u32);
                    Return(0x300u32 | Local0);
                }
                Return(0x80000000u32);
            }
            Method("BCTG", 1, Serialized) {
                If (Arg0 == 1u32) {
                    Local0 = ^^BAT0.GETT(0u32);
                    Return(0x300u32 | Local0);
                }
                If (Arg0 == 2u32) {
                    Local0 = ^^BAT1.GETT(0u32);
                    Return(0x300u32 | Local0);
                }
                Return(0x80000000u32);
            }
        }
    }
    .into()
}

/// HKEY battery-threshold extension (coreboot
/// `thinkpad_bat_thresholds_b0.asl`), re-opening EC and battery scopes.
fn hkey_thresholds_aml() -> Vec<u8> {
    acpi_dsl! {
        Scope("EC__") {
            Field("ERAM", ByteAcc, NoLock, Preserve) {
                Offset(0xB0),
                TSL0, 8,
                Offset(0xB1),
                TSH0, 8,
                Offset(0xB2),
                TSL1, 8,
                Offset(0xB3),
                TSH1, 8,
            }
        }
        Scope("EC__.BAT0") {
            Method("SETT", 2, NotSerialized) {
                If (Arg1 <= 100u32) {
                    If (Arg0 == 0u32) {
                        TSL0 = Arg1;
                    }
                    If (Arg0 == 1u32) {
                        TSH0 = Arg1;
                    }
                }
            }
            Method("GETT", 1, NotSerialized) {
                If (Arg0 == 0u32) { Return(TSL0); }
                If (Arg0 == 1u32) { Return(TSH0); }
                Return(0u32);
            }
        }
        Scope("EC__.BAT1") {
            Method("SETT", 2, NotSerialized) {
                If (Arg1 <= 100u32) {
                    If (Arg0 == 0u32) {
                        TSL1 = Arg1;
                    }
                    If (Arg0 == 1u32) {
                        TSH1 = Arg1;
                    }
                }
            }
            Method("GETT", 1, NotSerialized) {
                If (Arg0 == 0u32) { Return(TSL1); }
                If (Arg0 == 1u32) { Return(TSH1 & ~0x80u32); }
                Return(0u32);
            }
        }
    }
    .into()
}

/// The Intel chipset namespace of the supported ThinkPads, for tests.
#[cfg(test)]
pub(crate) struct TestNamespace;

#[cfg(test)]
impl PcNamespace for TestNamespace {
    const LPC: AcpiPath = AcpiPath::SB.child("PCI0").child("LPCB");
    const IGD: AcpiPath = AcpiPath::SB.child("PCI0").child("GFX0");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};

    /// Run the ACPICA `batch` on `dir/dsdt.aml`; `None` when ACPICA is not
    /// installed, which skips the test like the other `acpiexec` tests.
    fn acpiexec(dir: &std::path::Path, batch: &str) -> Option<std::process::Output> {
        match std::process::Command::new("acpiexec")
            .current_dir(dir)
            .args(["-dt", "-fv", "0", "-b", batch, "dsdt.aml"])
            .output()
        {
            Ok(result) => Some(result),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::eprintln!("skipping: acpiexec not installed");
                None
            }
            Err(error) => panic!("acpiexec: {error}"),
        }
    }

    #[test]
    fn threshold_methods_execute_for_both_register_layouts() {
        use super::super::h8::H8BatteryThresholdBackend;
        for (index, backend) in [
            H8BatteryThresholdBackend::RegistersB0,
            H8BatteryThresholdBackend::Registers24 { bit7: false },
            H8BatteryThresholdBackend::Registers24 { bit7: true },
        ]
        .into_iter()
        .enumerate()
        {
            // Simulated memory stands in for EC RAM. It checks selector and
            // encoding, not the real 0x24 firmware's multiplexed storage.
            let mut aml: Vec<u8> = acpi_dsl! {
                Device("PCI0") { Device("LPCB") { Device("EC__") {
                    OperationRegion("ERAM", SystemMemory, 0x10000u32, 0x100u32);
                    Device("BAT0") { }
                    Device("BAT1") { }
                    Device("HKEY") { }
                } } }
            }
            .into();
            let mut extension = match backend {
                H8BatteryThresholdBackend::RegistersB0 => hkey_thresholds_aml(),
                H8BatteryThresholdBackend::Registers24 { bit7 } => thresholds_24_aml(bit7),
            };
            extension.extend(threshold_interface_aml());
            extension.extend_from_slice(&acpi_dsl! {
                Scope("EC__.HKEY") {
                    Method("TST0", 0, Serialized) {
                        Local0 = BCCS(60u32);
                        If (Local0 != 0u32) { Return(7u32); }
                        Local0 = BCTG(2u32);
                        If (Local0 != 0x33cu32) { Return(8u32); }
                        Local0 = BCCS(0x150u32);
                        If (Local0 != 0u32) { Return(1u32); }
                        Local0 = BCTG(1u32);
                        If (Local0 != 0x350u32) { Return(2u32); }
                        Local0 = BCCS(0x1ffu32);
                        If (Local0 != 0x80000000u32) { Return(9u32); }
                        Local0 = BCSS(0x264u32);
                        If (Local0 != 0u32) { Return(3u32); }
                        Local0 = BCSG(2u32);
                        If (Local0 != 0x364u32) { Return(4u32); }
                        Local0 = BCSS(0x300u32);
                        If (Local0 != 0x80000000u32) { Return(5u32); }
                        Local0 = BCTG(3u32);
                        If (Local0 != 0x80000000u32) { Return(6u32); }
                        Return(0u32);
                    }
                }
            });
            aml.extend(fstart_acpi::aml_linker::scope_vec("\\_SB_.PCI0.LPCB", &extension).unwrap());
            let dir = std::env::temp_dir().join(std::format!(
                "fstart-h8-thresholds-{}-{index}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("dsdt.aml"),
                fstart_acpi::platform::build_dsdt(&aml),
            )
            .unwrap();
            let extra = if index == 0 {
                ""
            } else {
                ";execute \\_SB.PCI0.LPCB.EC.BSTP;execute \\_SB.PCI0.LPCB.EC.TSH0;execute \\_SB.PCI0.LPCB.EC.TSH1"
            };
            let batch = std::format!("execute \\_SB.PCI0.LPCB.EC.HKEY.TST0{extra}");
            let Some(result) = acpiexec(&dir, &batch) else {
                fs::remove_dir_all(dir).unwrap();
                return;
            };
            let text = std::format!(
                "{}{}",
                std::string::String::from_utf8_lossy(&result.stdout),
                std::string::String::from_utf8_lossy(&result.stderr)
            );
            assert!(
                result.status.success() && !text.contains("AE_") && !text.contains("ACPI Error"),
                "{text}"
            );
            let first = text.split("Evaluating ").nth(1).unwrap();
            assert!(first.contains("[Integer] = 0000000000000000"), "{text}");
            if index != 0 {
                assert!(
                    text.contains("[Integer] = 0000000000000001"),
                    "selector: {text}"
                );
                let (start, stop) = if index == 1 {
                    ("00000000000000D0", "00000000000000E4")
                } else {
                    ("0000000000000050", "0000000000000064")
                };
                assert!(
                    text.contains(start) && text.contains(stop),
                    "encoding: {text}"
                );
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn hotkeys_and_extended_battery_information_execute() {
        use crate::{ec::EcPorts, h8::H8Resources};

        for (index, (extended, alternative)) in
            [(false, false), (false, true), (true, false), (true, true)]
                .into_iter()
                .enumerate()
        {
            let cfg = H8Config {
                bat_info_extended: extended,
                queries: if alternative {
                    H8Queries::AltFnF2F3
                } else {
                    H8Queries::Classic
                },
                ..H8Config::new(
                    H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
                    0x11,
                    0x18,
                    "IBM0068",
                )
            };
            let mut aml: Vec<u8> = acpi_dsl! {
                Scope("\\_SB_") { Device("PCI0") { Device("LPCB") { } } }
            }
            .into();
            let h8 = dsdt_aml::<TestNamespace>(&cfg);
            assert_eq!(
                h8.windows(4).filter(|bytes| *bytes == b"_BIX").count(),
                if extended { 2 } else { 0 }
            );
            aml.extend(h8);
            let f2: u32 = if alternative { 0 } else { 0x1002 };
            let f3: u32 = if alternative { 0x1002 } else { 0x1003 };
            let has_extended: u8 = extended as u8;
            // ACPICA simulates EC address space, not the PAGE-banked firmware.
            // Set a distinct cycle count before each battery's _BIX call.
            let check: Vec<u8> = acpi_dsl! {
                Scope("\\_SB_.PCI0.LPCB.EC__") {
                    Method("TEST", 0, Serialized) {
                        Store(0xFFFFFFFFu32, #{const "^HKEY.EMSK"});
                        _Q11();
                        Local0 = ^HKEY.MHKP();
                        If (Local0 != #{dword f2}) { Return(1u32); }
                        _Q12();
                        Local0 = ^HKEY.MHKP();
                        If (Local0 != #{dword f3}) { Return(2u32); }
                        _Q18();
                        Local0 = ^HKEY.MHKP();
                        If (Local0 != 0x1009u32) { Return(11u32); }
                        Local0 = ^BAT0._BIF();
                        If (SizeOf(Local0) != 13u32) { Return(3u32); }
                        Local0 = ^BAT1._BIF();
                        If (SizeOf(Local0) != 13u32) { Return(4u32); }
                        If (#{byte has_extended}) {
                            BACC = 321u32;
                            Local0 = ^BAT0._BIX();
                            If (SizeOf(Local0) != 20u32) { Return(5u32); }
                            Local1 = DeRefOf(Index(Local0, 8u32));
                            If (Local1 != 321u32) { Return(6u32); }
                            If (PAGE != 6u32) { Return(7u32); }
                            BACC = 654u32;
                            Local0 = ^BAT1._BIX();
                            If (SizeOf(Local0) != 20u32) { Return(8u32); }
                            Local1 = DeRefOf(Index(Local0, 8u32));
                            If (Local1 != 654u32) { Return(9u32); }
                            If (PAGE != 0x16u32) { Return(10u32); }
                        }
                        Return(0u32);
                    }
                }
            }
            .into();
            aml.extend(check);
            let dir = env::temp_dir().join(std::format!(
                "fstart-h8-battery-hotkeys-{}-{index}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("dsdt.aml"),
                fstart_acpi::platform::build_dsdt(&aml),
            )
            .unwrap();
            let Some(result) = acpiexec(&dir, "execute \\_SB.PCI0.LPCB.EC.TEST") else {
                fs::remove_dir_all(dir).unwrap();
                return;
            };
            let text = std::format!(
                "{}{}",
                std::string::String::from_utf8_lossy(&result.stdout),
                std::string::String::from_utf8_lossy(&result.stderr)
            );
            assert!(
                result.status.success() && !text.contains("AE_") && !text.contains("ACPI Error"),
                "{text}"
            );
            assert!(text.contains("[Integer] = 0000000000000000"), "{text}");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Run `\_SB_.PCI0.LPCB.EC__.TEST` from `check` in the H8 DSDT of `cfg`;
    /// it returns 0 or the number of the step that failed. ACPICA backs the EC
    /// address space with memory. Returns ACPICA's output, which is empty when
    /// it is not installed.
    fn run_check(name: &str, cfg: &H8Config, check: &[u8]) -> std::string::String {
        let mut aml: Vec<u8> = acpi_dsl! {
            Scope("\\_SB_") { Device("PCI0") { Device("LPCB") { } } }
        }
        .into();
        aml.extend(dsdt_aml::<TestNamespace>(cfg));
        aml.extend_from_slice(check);
        let dir = env::temp_dir().join(std::format!("fstart-h8-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("dsdt.aml"),
            fstart_acpi::platform::build_dsdt(&aml),
        )
        .unwrap();
        let result = acpiexec(&dir, "execute \\_SB.PCI0.LPCB.EC.TEST");
        fs::remove_dir_all(dir).unwrap();
        let Some(result) = result else {
            return std::string::String::new();
        };
        let text = std::format!(
            "{}{}",
            std::string::String::from_utf8_lossy(&result.stdout),
            std::string::String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            result.status.success() && !text.contains("AE_") && !text.contains("ACPI Error"),
            "{text}"
        );
        assert!(text.contains("[Integer] = 0000000000000000"), "{text}");
        text
    }

    /// How often ACPICA delivered `value` to `device`, a four-character name.
    fn notifies(text: &str, device: &str, value: u8) -> usize {
        text.lines()
            .filter(|line| line.contains(&std::format!("Notify on [{device}]")))
            .filter(|line| line.contains(&std::format!("Value {value:#04x} ")))
            .count()
    }

    fn plain_config() -> H8Config {
        use crate::{ec::EcPorts, h8::H8Resources};
        H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x11,
            0x1d,
            "IBM0068",
        )
    }

    #[test]
    fn radio_switch_query_reaches_the_hotkey_driver() {
        let check: Vec<u8> = acpi_dsl! {
            Scope("\\_SB_.PCI0.LPCB.EC__") {
                Method("TEST", 0, Serialized) {
                    _Q41();
                    If (^HKEY.MHKP() != 0u32) { Return(1u32); }
                    #{const "^HKEY.MHKC"}(1u32);
                    _Q41();
                    If (^HKEY.MHKP() != 0x7000u32) { Return(2u32); }
                    Return(0u32);
                }
            }
        }
        .into();
        run_check("radio-switch", &plain_config(), &check);
    }

    #[test]
    fn thermal_alarm_notifies_and_reports_only_critical_sensors() {
        let without = dsdt_aml::<TestNamespace>(&plain_config());
        assert!(!without.windows(4).any(|w| w == b"TSL2"));
        // The byte at 0x8a is other data on the boards without the levels.
        let check = |event: u32| -> Vec<u8> {
            acpi_dsl! {
                Scope("\\_SB_.PCI0.LPCB.EC__") {
                    Field("ERAM", ByteAcc, NoLock, Preserve) { Offset(0x8A), T8A_, 8, }
                    Method("TEST", 0, Serialized) {
                        #{const "^HKEY.MHKC"}(1u32);
                        // Bit 7 is no sensor.
                        T8A_ = 0x80u32;
                        _Q40();
                        If (^HKEY.MHKP() != 0u32) { Return(1u32); }
                        T8A_ = 0x04u32;
                        _Q40();
                        If (^HKEY.MHKP() != #{dword event}) { Return(2u32); }
                        Return(0u32);
                    }
                }
            }
            .into()
        };
        let with = H8Config {
            thermal_status_levels: true,
            ..plain_config()
        };
        for (name, cfg, event) in [
            ("alarm", plain_config(), 0u32),
            ("alarm-levels", with, 0x6022),
        ] {
            let text = run_check(name, &cfg, &check(event));
            assert!(
                text.is_empty() || notifies(&text, "THM0", 0x80) == 2,
                "{text}"
            );
        }
    }

    #[test]
    fn power_meter_reports_the_adapter_power() {
        let has = |aml: &[u8], name: &[u8]| aml.windows(name.len()).any(|w| w == name);
        let without = dsdt_aml::<TestNamespace>(&plain_config());
        assert!(!has(&without, b"ACPI000D") && !has(&without, b"PWMC"));

        let cfg = H8Config {
            has_power_meter: true,
            ..plain_config()
        };
        let check: Vec<u8> = acpi_dsl! {
            Scope("\\_SB_.PCI0.LPCB.EC__") {
                Method("TEST", 0, Serialized) {
                    ACPH = 0x01u32;
                    ACPL = 0x68u32;
                    HPAC = 0u32;
                    Local0 = ^PWRM._PMM();
                    If (Local0 != 0u32) { Return(1u32); }
                    HPAC = 1u32;
                    Local0 = ^PWRM._PMM();
                    If (Local0 != 36000u32) { Return(2u32); }
                    Local0 = ^PWRM._GAI();
                    If (Local0 != 2000u32) { Return(7u32); }
                    Local0 = ^PWRM._PAI(2000u32);
                    If (Local0 != 0u32) { Return(3u32); }
                    Local0 = ^PWRM._PAI(1000u32);
                    If (Local0 == 0u32) { Return(4u32); }
                    // Linux rejects any other length.
                    If (SizeOf(^PWRM._PMC) != 14u32) { Return(5u32); }
                    Local0 = ^HKEY.PWMC();
                    If (Local0 != 1u32) { Return(6u32); }
                    Return(0u32);
                }
            }
        }
        .into();
        run_check("power-meter", &cfg, &check);
    }

    /// The reset goes out only for a valid temperature below the threshold
    /// with the EC in control of the fan, and never changes who controls it.
    #[test]
    fn idle_fan_reset_leaves_the_ec_in_control() {
        let without = dsdt_aml::<TestNamespace>(&plain_config());
        assert!(!without.windows(4).any(|w| w == b"_AC1" || w == b"FRST"));

        let cfg = H8Config {
            idle_fan: Some(H8IdleFan::new(45, 50)),
            ..plain_config()
        };
        let check: Vec<u8> = acpi_dsl! {
            Scope("\\") { Name("TRIP", 0u32); }
            Scope("\\_TZ_.THM0") {
                Method("READ", 0, Serialized) { TRIP = _AC1(); }
            }
            Scope("\\_SB_.PCI0.LPCB.EC__") {
                // Switch the idle fan off at Arg0 degrees with the fan
                // control bits Arg1 (automatic) and Arg2 (disengaged).
                // Returns the command the EC got, or 0xFF if the control
                // bits changed.
                Method("IDLE", 3, Serialized) {
                    TMP0 = Arg0;
                    FANA = Arg1;
                    FAND = Arg2;
                    MISC = 0u32;
                    #{const "\\_TZ_.THM0.FPW1._ON_"}();
                    If (MISC != 0u32) { Return(0xFFu32); }
                    #{const "\\_TZ_.THM0.FPW1._OFF"}();
                    If ((FANA != Arg1) || (FAND != Arg2)) { Return(0xFFu32); }
                    Return(MISC);
                }
                Method("TEST", 0, Serialized) {
                    Local0 = IDLE(44u32, 1u32, 0u32);
                    If (Local0 != 0x0Au32) { Return(1u32); }
                    // Reset: the trip point rises to 50 degrees, on: 45.
                    #{const "\\_TZ_.THM0.READ"}();
                    If (TRIP != 3232u32) { Return(2u32); }
                    #{const "\\_TZ_.THM0.FPW1._ON_"}();
                    #{const "\\_TZ_.THM0.READ"}();
                    If (TRIP != 3182u32) { Return(3u32); }
                    Local0 = IDLE(45u32, 1u32, 0u32);
                    If (Local0 != 0u32) { Return(4u32); }
                    // Refused: the trip point stays, for another try.
                    #{const "\\_TZ_.THM0.READ"}();
                    If (TRIP != 3182u32) { Return(10u32); }
                    Local0 = IDLE(90u32, 1u32, 0u32);
                    If (Local0 != 0u32) { Return(5u32); }
                    // Readings that `_TMP` replaces.
                    Local0 = IDLE(128u32, 1u32, 0u32);
                    If (Local0 != 0u32) { Return(6u32); }
                    Local0 = IDLE(0u32, 1u32, 0u32);
                    If (Local0 != 0u32) { Return(7u32); }
                    // Full speed, and a level set by the user.
                    Local0 = IDLE(44u32, 0u32, 1u32);
                    If (Local0 != 0u32) { Return(8u32); }
                    Local0 = IDLE(44u32, 0u32, 0u32);
                    If (Local0 != 0u32) { Return(9u32); }
                    Return(0u32);
                }
            }
        }
        .into();
        run_check("idle-fan", &cfg, &check);
    }

    #[test]
    fn usb_c_queries_follow_their_own_map() {
        use crate::{ec::EcPorts, h8::H8Resources};
        let cfg = H8Config {
            queries: H8Queries::UsbC,
            has_led_logo: true,
            ..H8Config::new(
                H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
                22,
                0x18,
                "LEN0268",
            )
        };
        let check: Vec<u8> = acpi_dsl! {
            Scope("\\_SB_.PCI0.LPCB.EC__") {
                Method("TEST", 0, Serialized) {
                    // RHKX must be suppressed while HKEY is disabled.
                    _Q60();
                    If (^HKEY.MHKP() != 0u32) { Return(1u32); }
                    #{const "^HKEY.MHKC"}(1u32);
                    Store(0xFFFFFFFFu32, #{const "^HKEY.EMSK"});
                    _Q66();
                    If (^HKEY.MHKP() != 0x1009u32) { Return(2u32); }
                    _Q60();
                    If (^HKEY.MHKP() != 0x1314u32) { Return(3u32); }
                    _Q61();
                    If (^HKEY.MHKP() != 0x1315u32) { Return(4u32); }
                    _Q62();
                    If (^HKEY.MHKP() != 0x1311u32) { Return(5u32); }
                    _Q11();
                    If (^HKEY.MHKP() != 0x1002u32) { Return(6u32); }
                    // A USB-C event is not a battery emergency (0x6012).
                    _Q4F();
                    If (^HKEY.MHKP() != 0u32) { Return(7u32); }
                    // AC removal does not raise the dock's eject query.
                    EVNT = 0u32;
                    _Q27();
                    If (EVNT != 0u32) { Return(8u32); }
                    // Only a fitted battery has a new capacity: battery 1
                    // here, then both.
                    B0PR = 0u32;
                    B1PR = 1u32;
                    _Q2F();
                    B0PR = 1u32;
                    _Q2F();
                    Return(0u32);
                }
            }
            Scope("\\") { Method("CNOT", 1, NotSerialized) { } }
        }
        .into();
        let text = run_check("usb-c", &cfg, &check);
        if !text.is_empty() {
            assert_eq!(notifies(&text, "BAT0", 0x81), 1, "{text}");
            assert_eq!(notifies(&text, "BAT1", 0x81), 2, "{text}");
            // `_Q27`.
            assert_eq!(notifies(&text, "AC__", 0x80), 1, "{text}");
        }

        let aml = dsdt_aml::<TestNamespace>(&cfg);
        for gone in [
            b"_Q10", b"_Q12", b"_Q17", b"_Q18", b"_Q1A", b"_Q1B", b"_Q4E", b"_Q5C", b"_Q67",
        ] {
            assert!(!aml.windows(4).any(|name| name == gone), "{gone:?}");
        }
    }

    #[test]
    fn dsdt_assembles_and_contains_key_objects() {
        use crate::{ec::EcPorts, h8::H8Resources};
        let cfg = H8Config {
            second_thermal_zone: true,
            ..H8Config::new(
                H8Resources::new(EcPorts::new(0x72, 0x76), 0x2600, 0x25e0),
                0x12,
                0x18,
                "IBM0068",
            )
        };
        let aml = dsdt_aml::<TestNamespace>(&cfg);
        // Relocating the supplied resources must relocate every emitted window.
        for (base, alignment, length) in [
            (cfg.resources.os.data.raw(), 1, 1),
            (cfg.resources.os.command.raw(), 1, 1),
            (cfg.resources.smm().data.raw(), 1, 1),
            (cfg.resources.smm().command.raw(), 1, 1),
            (cfg.resources.gravity().data.raw(), 1, 1),
            (cfg.resources.gravity().command.raw(), 1, 1),
            (
                cfg.resources.battery_base(),
                H8Resources::BATTERY_SIZE,
                H8Resources::BATTERY_SIZE,
            ),
            (
                cfg.resources.pmh7().raw(),
                H8Resources::PMH7_SIZE,
                H8Resources::PMH7_SIZE,
            ),
        ] {
            let [low, high] = base.to_le_bytes();
            let descriptor = [0x47, 1, low, high, low, high, alignment, length];
            assert!(
                aml.windows(descriptor.len())
                    .any(|bytes| bytes == descriptor),
                "missing relocated I/O window at {base:#x}"
            );
        }
        for name in [
            "EC__", "HKEY", "BAT0", "BAT1", "THM0", "THM1", "FPWR", "ECMM", "PMH7",
        ] {
            assert!(
                aml.windows(4).any(|w| w == name.as_bytes()),
                "missing {name}"
            );
        }
        if env::var_os("H8_DUMP_AML").is_some() {
            // Write the full surface wrapped in a minimal DSDT table so
            // `iasl -d` can validate the encoding end-to-end.
            let aml = dsdt_aml::<TestNamespace>(&cfg);
            let mut table = alloc::vec::Vec::new();
            table.extend_from_slice(b"DSDT");
            let len = 36 + aml.len();
            table.extend((len as u32).to_le_bytes());
            table.push(2); // revision
            table.push(0); // checksum placeholder
            table.extend_from_slice(b"FSTART");
            table.extend_from_slice(b"X61H8___");
            table.extend(0u32.to_le_bytes());
            table.extend_from_slice(b"FSTB");
            table.extend(1u32.to_le_bytes());
            assert_eq!(table.len(), 36);
            let cs = (256 - (table.iter().map(|b| *b as u32).sum::<u32>() % 256)) as u8;
            table[9] = cs;
            table.extend_from_slice(&aml);
            fs::write("/tmp/h8_full_table.aml", &table).unwrap();
        }
    }

    #[test]
    fn radio_switch_controls_wlsw_method() {
        use crate::{ec::EcPorts, h8::H8Resources};
        let with_switch = H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            22,
            0x18,
            "LEN0268",
        );
        assert!(with_switch.has_radio_switch);
        let aml_with = dsdt_aml::<TestNamespace>(&with_switch);
        assert!(aml_with.windows(4).any(|w| w == b"WLSW"));

        let without_switch = H8Config {
            has_radio_switch: false,
            ..with_switch
        };
        let aml_without = dsdt_aml::<TestNamespace>(&without_switch);
        assert!(!aml_without.windows(4).any(|w| w == b"WLSW"));
    }

    #[test]
    fn wake_handler_and_prw_name_the_same_gpe() {
        use crate::{ec::EcPorts, h8::H8Resources};
        let cfg = H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            0x11,
            0x1d,
            "IBM0068",
        );
        assert!(
            wake_gpe_aml::<TestNamespace>(&cfg, false)
                .windows(4)
                .any(|w| w == b"_L1D")
        );
        assert!(
            !wake_gpe_aml::<TestNamespace>(&cfg, false)
                .windows(4)
                .any(|w| w == b"DOCK")
        );
        assert!(
            wake_gpe_aml::<TestNamespace>(&cfg, true)
                .windows(4)
                .any(|w| w == b"DOCK")
        );
        // Package(0x1d, 3) in LID_ and SLPB.
        let aml = dsdt_aml::<TestNamespace>(&cfg);
        // Return(Package(2) { DWord 0x1d, 3 }) in EC__, LID_ and SLPB.
        let prw = [0xa4, 0x12, 0x09, 0x02, 0x0c, 0x1d, 0, 0, 0, 0x0a, 0x03];
        assert_eq!(aml.windows(prw.len()).filter(|w| *w == prw).count(), 3);
    }

    #[test]
    fn without_pmh7_omits_pmh7_device() {
        use crate::{ec::EcPorts, h8::H8Resources};
        let with_pmh7 = H8Config::new(
            H8Resources::new(EcPorts::new(0x62, 0x66), 0x1600, 0x15e0),
            22,
            0x18,
            "LEN0268",
        );
        assert!(
            dsdt_aml::<TestNamespace>(&with_pmh7)
                .windows(4)
                .any(|w| w == b"PMH7")
        );
        let without_pmh7 = H8Config::new(
            H8Resources::without_pmh7(EcPorts::new(0x62, 0x66), 0x1600),
            22,
            0x18,
            "LEN0268",
        );
        assert!(
            !dsdt_aml::<TestNamespace>(&without_pmh7)
                .windows(4)
                .any(|w| w == b"PMH7")
        );
    }
}
