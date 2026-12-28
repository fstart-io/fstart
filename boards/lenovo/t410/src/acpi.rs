//! ThinkPad T410 ACPI and SMBIOS tables. Ramstage-only: they need the heap.

extern crate alloc;

use crate::mainboard::{Acpi, Identity};
use alloc::vec::Vec;
use fstart_acpi::PcNamespace;
use fstart_acpi::devices::tpm::{TpmFamily, TpmTisAcpi};
use fstart_acpi_macros::acpi_dsl;
use fstart_driver_lenovo::h8::H8Config;
use fstart_driver_lenovo::h8_acpi::ec;
use fstart_driver_tpm::Family;
use fstart_platform_intel::ironlake::IronlakeIbexPeak;

impl Identity {
    pub fn smbios(&self) -> fstart_acpi::smbios::SmbiosIdentity<'_> {
        fstart_driver_lenovo::thinkpad::smbios_identity(
            T410_SMBIOS_IDENTITY,
            self.eeprom.as_ref(),
            self.ec_oem_string.as_ref(),
        )
    }
}

impl fstart_acpi::device::AcpiDevice for Acpi {
    type Config = ();

    fn dsdt_aml(&self, _: &Self::Config) -> Vec<u8> {
        let mut aml = t410_mainboard_dsdt_aml();
        if let Some(family) = self.tpm {
            // coreboot `lpc_tpm_fill_ssdt()` places it under `\_SB_.PCI0`.
            let tpm = TpmTisAcpi {
                family: match family {
                    Family::Tpm12 => TpmFamily::Tpm12,
                    Family::Tpm20 => TpmFamily::Tpm20,
                },
                server: false,
                log: None,
            };
            aml.extend(
                fstart_acpi::aml_linker::scope_vec("\\_SB_.PCI0", &tpm.dsdt_aml())
                    .expect("T410 TPM emission"),
            );
        }
        aml
    }
}

impl fstart_platform_intel::acpi::BoardAcpi for crate::Board {
    type Acpi = Acpi;

    fn acpi_baseline() -> Self::Acpi {
        Acpi {
            tpm: Some(Family::Tpm12),
        }
    }
}

/// Assemble the T410 DSDT.
pub fn t410_mainboard_dsdt_aml() -> Vec<u8> {
    dsdt_aml::<IronlakeIbexPeak>(
        &crate::config::T410_H8,
        fstart_platform_intel::ironlake::IBEXPEAK_GPIOBASE,
    )
}

/// Board DSDT (coreboot `t410/dsdt.asl`, `acpi/*.asl`): H8 surface with
/// hotkey brightness through the IGD (guarded with `CondRefOf` for
/// discrete-only mode), ThinkLight, sleep hooks, EC wake GPE, and Mini Dock.
#[must_use]
pub fn dsdt_aml<N: PcNamespace>(h8: &H8Config, gpio_base: u16) -> Vec<u8> {
    let mut aml = fstart_driver_lenovo::thinkpad::h8_dsdt_aml::<N>(h8, true);
    aml.extend(dock_aml::<N>(gpio_base));
    aml
}

/// coreboot `t410/acpi/dock.asl`: dock follows EC `DKR1` and switches all
/// three EC dock links with GPIO28 (`\GP28`, GPIOBASE + 0x0c).
///
/// `_Q18` is left to `h8_acpi` (Fn-F9 hotkey, matching `x201`), while dock
/// events use `_Q45`, `_Q50`, `_Q58`, and `_Q37`.
fn dock_aml<N: PcNamespace>(gpio_base: u16) -> Vec<u8> {
    let gpio_level = u32::from(gpio_base) + 0x0c;
    let mut aml: Vec<u8> = acpi_dsl! {
        Scope("\\") {
            OperationRegion("GPLV", SystemIO, #{dword gpio_level}, 0x04u32);
            Field("GPLV", ByteAcc, NoLock, Preserve) {
                , 28,
                GP28, 1,
            }
        }
    }
    .into();
    aml.extend_from_slice(&acpi_dsl! {
        Scope(#{const path 4 ec::<N>()}) {
            Method("DKSE", 1, NotSerialized) {
                DKR1 = Arg0;
                DKR2 = Arg0;
                DKR3 = Arg0;
            }
        }
    });
    aml.extend_from_slice(&acpi_dsl! {
        Scope(#{const "\\_SB_"}) {
            Device("DOCK") {
                Name("_HID", "ACPI0003");
                Name("_UID", 0u32);
                Name("_PCL", Package(#{const "\\_SB_"}));
                Method("_DCK", 1, NotSerialized) {
                    GP28 = Arg0;
                    #{const path 5 ec::<N>().child("DKSE")}(Arg0);
                    Local1 = #{const path 5 ec::<N>().child("DKR1")};
                    Local0 = Arg0 ^ Local1;
                    Return(Local0);
                }
                Method("_STA", 0, NotSerialized) {
                    Local0 = #{const path 5 ec::<N>().child("DKR1")};
                    Return(Local0);
                }
            }
        }
    });
    aml.extend_from_slice(&acpi_dsl! {
        Scope(#{const path 4 ec::<N>()}) {
            Method("_Q45", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 3u32); }
            Method("_Q50", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 3u32); }
            Method("_Q58", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 0u32); }
            Method("_Q37", 0, NotSerialized) { Notify(#{const "\\_SB_.DOCK"}, 0u32); }
        }
    });
    aml
}

static T410_SMBIOS_PROCESSOR_SOCKETS: [&str; 1] = ["PGA988"];

pub static T410_SMBIOS_IDENTITY: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity {
        bios_vendor: "fstart",
        bios_version: "CBET4000 fstart 0.1.0",
        bios_release_date: fstart_platform_intel::SMBIOS_RELEASE_DATE,
        sys_manufacturer: "LENOVO",
        sys_product: "ThinkPad T410",
        sys_version: "ThinkPad T410",
        sys_serial: None,
        sys_uuid: None,
        bb_manufacturer: "LENOVO",
        bb_product: "ThinkPad T410",
        bb_version: "1.0",
        bb_serial: None,
        chassis_type: fstart_acpi::smbios::ChassisType::Notebook,
        chassis_manufacturer: "LENOVO",
        chassis_serial: None,
        processor_sockets: &T410_SMBIOS_PROCESSOR_SOCKETS,
        oem_string: None,
        ipmi: None,
    };

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_acpi::device::AcpiDevice;
    use fstart_driver_intel::ibexpeak::IntelIbexPeak;
    use fstart_driver_intel::ironlake::IntelIronlake;
    use fstart_driver_intel::namespace::SouthbridgeAcpi;
    use fstart_driver_intel::{IntelNorthbridgeDriver, IntelSouthbridgeDriver};
    use std::{fs, process::Command};

    fn iasl(dir: &std::path::Path, arguments: &[&str]) {
        let output = Command::new("iasl")
            .current_dir(dir)
            .args(arguments)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "iasl {arguments:?} failed: {}{}",
            std::string::String::from_utf8_lossy(&output.stdout),
            std::string::String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn complete_dsdt_iasl_round_trip() {
        let north_config = &crate::T410_PLATFORM.northbridge;
        let south_config = &crate::T410_PLATFORM.southbridge;
        let north = IntelIronlake::new_from_config(north_config).unwrap();
        let south = IntelIbexPeak::new_from_config(south_config).unwrap();

        let mut aml = north.dsdt_aml(north_config);
        aml.extend(south.dsdt_aml(
            south_config,
            &fstart_driver_intel::namespace::pci_root::<IntelIronlake>(),
        ));
        aml.extend(
            Acpi {
                tpm: Some(Family::Tpm12),
            }
            .dsdt_aml(&()),
        );
        let dsdt = fstart_acpi::platform::build_dsdt(&aml);

        let dir =
            std::env::temp_dir().join(std::format!("fstart-t410-dsdt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dsdt.aml"), &dsdt).unwrap();
        iasl(&dir, &["-d", "dsdt.aml"]);
        let source = fs::read_to_string(dir.join("dsdt.dsl")).unwrap();
        for method in [
            "_Q18", "_Q37", "_Q45", "_Q50", "_Q58", "_DCK", "_L1D", "UCMS",
        ] {
            assert!(
                source.contains(&std::format!("Method ({method},")),
                "missing {method}"
            );
        }
        assert!(source.contains("EisaId (\"LEN0015\")"));
        assert!(source.contains("EisaId (\"PNP0C31\")"));
        assert!(source.contains("GFX0.INCB ()"));
        assert!(source.contains("Device (PWRM)"));
        assert!(source.contains("Name (_GPE, 0x11)"));
        fs::rename(dir.join("dsdt.aml"), dir.join("original.aml")).unwrap();
        iasl(&dir, &["-oa", "-tc", "dsdt.dsl"]);
        fs::remove_dir_all(dir).unwrap();
    }
}
