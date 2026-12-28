//! ThinkPad X131e ACPI and SMBIOS tables. Ramstage-only: they need the heap.

extern crate alloc;

use crate::config::X131E_H8;
use crate::mainboard::{Acpi, Identity};
use alloc::vec::Vec;
use fstart_acpi::devices::tpm::{TpmFamily, TpmTisAcpi};
use fstart_acpi_macros::acpi_dsl;
use fstart_driver_lenovo::h8_acpi;
use fstart_driver_tpm::Family;
use fstart_platform_intel::sandybridge::SandybridgeBd82x6x;

impl Identity {
    /// The SMBIOS identity: like coreboot (`at24rf08c/lenovo_serials.c`),
    /// the EEPROM fields describe both system and board.
    pub fn smbios(&self) -> fstart_acpi::smbios::SmbiosIdentity<'_> {
        fstart_driver_lenovo::thinkpad::smbios_identity(
            X131E_SMBIOS_IDENTITY,
            self.eeprom.as_ref(),
            self.ec_oem_string.as_ref(),
        )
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

impl fstart_acpi::device::AcpiDevice for Acpi {
    type Config = ();

    fn dsdt_aml(&self, _: &Self::Config) -> Vec<u8> {
        let mut aml = x131e_mainboard_dsdt_aml();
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
                    .expect("X131e TPM emission"),
            );
        }
        aml
    }
}

/// Assemble the X131e board DSDT content (coreboot `dsdt.asl`,
/// `acpi/platform.asl`, `acpi/ec.asl`, `acpi/superio.asl`).
///
/// Omits `wake_gpe_aml` and `thinklight`: coreboot `x131e/ec.h` does not
/// define `THINKPAD_EC_WAKE_GPE` (and emitting `_GPE._L16` would collide with
/// `EC__._GPE = 0x16`), and `x131e/dsdt.asl` does not include
/// `thinklight.asl`.
pub fn x131e_mainboard_dsdt_aml() -> Vec<u8> {
    let mut aml = h8_acpi::dsdt_aml_with_brightness::<SandybridgeBd82x6x>(
        &X131E_H8,
        &h8_acpi::igd_brightness::<SandybridgeBd82x6x>(),
    );
    aml.extend_from_slice(&acpi_dsl! {
        Scope("\\") {
            Method("_PTS", 1, NotSerialized) {
                #{const "\\_SB_.PCI0.LPCB.EC__.MUTE"}(1u32);
                #{const "\\_SB_.PCI0.LPCB.EC__.USBP"}(0u32);
                #{const "\\_SB_.PCI0.LPCB.EC__.RADI"}(0u32);
            }
            Method("_WAK", 1, NotSerialized) {
                #{const "\\_SB_.PCI0.LPCB.EC__.HKEY.WAKE"}(Arg0);
                Return(Package(0u32, 0u32));
            }
        }
    });
    aml
}

static X131E_SMBIOS_PROCESSOR_SOCKETS: [&str; 1] = ["BGA1023"];

pub static X131E_SMBIOS_IDENTITY: fstart_acpi::smbios::SmbiosIdentity<'static> =
    fstart_acpi::smbios::SmbiosIdentity {
        bios_vendor: "fstart",
        // Non-OEM firmware ID, following coreboot and the X200/X201/X220
        // bindings; Linux thinkpad_acpi validates this before the ThinkPad
        // model string.
        bios_version: "CBET4000 fstart 0.1.0",
        bios_release_date: fstart_platform_intel::SMBIOS_RELEASE_DATE,
        sys_manufacturer: "LENOVO",
        sys_product: "ThinkPad X131e",
        sys_version: "ThinkPad X131e",
        sys_serial: None,
        sys_uuid: None,
        bb_manufacturer: "LENOVO",
        bb_product: "ThinkPad X131e",
        bb_version: "1.0",
        bb_serial: None,
        chassis_type: fstart_acpi::smbios::ChassisType::Notebook,
        chassis_manufacturer: "LENOVO",
        chassis_serial: None,
        processor_sockets: &X131E_SMBIOS_PROCESSOR_SOCKETS,
        oem_string: None,
        ipmi: None,
    };

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_acpi::device::AcpiDevice;
    use fstart_driver_intel::bd82x6x::IntelBd82x6x;
    use fstart_driver_intel::namespace::SouthbridgeAcpi;
    use fstart_driver_intel::sandybridge::IntelSandybridge;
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

    /// The chipset and board DSDT parts disassemble and recompile, and
    /// carry coreboot's X131e surface (EC, sleep hooks, PS/2 IDs, TPM).
    #[test]
    fn complete_dsdt_iasl_round_trip() {
        let north_config = &crate::X131E_PLATFORM.northbridge;
        let south_config = &crate::X131E_PLATFORM.southbridge;
        let north = IntelSandybridge::new_from_config(north_config).unwrap();
        let south = IntelBd82x6x::new_from_config(south_config).unwrap();

        let mut aml = north.dsdt_aml(north_config);
        aml.extend(south.dsdt_aml(
            south_config,
            &fstart_driver_intel::namespace::pci_root::<IntelSandybridge>(),
        ));
        aml.extend(
            Acpi {
                tpm: Some(Family::Tpm12),
            }
            .dsdt_aml(&()),
        );
        let dsdt = fstart_acpi::platform::build_dsdt(&aml);

        let dir =
            std::env::temp_dir().join(std::format!("fstart-x131e-dsdt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dsdt.aml"), &dsdt).unwrap();
        iasl(&dir, &["-d", "dsdt.aml"]);
        let source = fs::read_to_string(dir.join("dsdt.dsl")).unwrap();
        for method in ["_PTS", "_WAK"] {
            assert!(
                source.contains(&std::format!("Method ({method},")),
                "missing {method}"
            );
        }
        assert!(!source.contains("Method (_L16,"), "unexpected _L16");
        assert!(!source.contains("Method (UCMS,"), "unexpected UCMS");
        assert!(source.contains("Name (_GPE, 0x16)"));
        assert!(source.contains("EisaId (\"MSF0001\")"));
        assert!(source.contains("EisaId (\"LEN0026\")"));
        assert!(source.contains("EisaId (\"PNP0C31\")"));
        assert!(source.contains("GFX0.INCB ()"));
        fs::rename(dir.join("dsdt.aml"), dir.join("original.aml")).unwrap();
        iasl(&dir, &["-oa", "-tc", "dsdt.dsl"]);
        fs::remove_dir_all(dir).unwrap();
    }
}
