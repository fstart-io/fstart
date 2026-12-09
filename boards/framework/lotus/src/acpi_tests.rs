// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lotus DSDT as the stage builds it: Phoenix's FCH devices with the
//! I2C HID devices, the PEP, the Framework EC and UCSI. It disassembles
//! with `iasl`, and loads and runs in `acpiexec`, when they are installed:
//! an unresolved reference (coreboot's `\_SB.ALIB` from `EC0._REG`) fails
//! it.
extern crate std;

use fstart_core::acpi::AcpiSmiConfig;
use fstart_driver_amd::fch::smi;
use fstart_pci::PciRole::{Forwarded, Own, Window};
use fstart_pci::{PciRoot, PciRootInfo};
use fstart_platform_amd::acpi::{Inputs, build};
use fstart_platform_amd::noncar::acpi::{FCH_IOAPIC_ID, cpus, root_bridge};
use fstart_platform_amd::phoenix;

#[test]
fn lotus_dsdt_loads() {
    let pci = phoenix_segment();
    let root = PciRoot::new(
        pci,
        [
            Forwarded.io(0, 0x1000),
            Window.io(0x1000, 0xf000),
            Forwarded.mmio(0xa_0000, 0x2_0000),
            Window.mmio(0x8000_0000, 0x6000_0000),
            Own.mmio(phoenix::ECAM, 256 << 20),
        ],
    )
    .unwrap();
    let root = [root_bridge(0, &root, phoenix::NBIO_IOAPIC, None, false)];
    let cpus = cpus(&(0..16).collect::<std::vec::Vec<_>>(), false);
    let board = crate::acpi::acpi(0x0981_f000).unwrap();
    let fch = crate::acpi::fch_baseline();
    let soc_aml = phoenix::acpi::sb_aml(&fch, crate::CONFIG.i2c).unwrap();
    let tables = build(&Inputs {
        soc: &phoenix::acpi::ACPI,
        pci,
        cpus: &cpus,
        fch_ioapic_id: FCH_IOAPIC_ID,
        hpet_block_id: 0x1022_8201,
        root_bridges: &root,
        numa: None,
        power: None,
        acpi_smi: Some(AcpiSmiConfig {
            smi_cmd: smi::APM_CNT.into(),
            acpi_enable: smi::ACPI_ENABLE,
            acpi_disable: smi::ACPI_DISABLE,
        }),
        bmc_sx_notify: None,
        tpm: None,
        devices: &[],
        ivrs_devices: &[],
        sb_aml: &soc_aml,
        tables: &[],
        apei: None,
        board: &board,
    })
    .unwrap();
    let dir = std::env::temp_dir().join(std::format!("fstart-lotus-dsdt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("dsdt.aml"),
        fstart_acpi::platform::build_dsdt(&tables.dsdt),
    )
    .unwrap();
    let Some(output) = run(&dir, "iasl", &["-d", "dsdt.aml"]) else {
        return;
    };
    let log = std::string::String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && !log.contains("Error"),
        "iasl: {log}"
    );
    let dsl = std::fs::read_to_string(dir.join("dsdt.dsl")).unwrap();
    for object in [
        "Name (_HID, \"FRMWC004\"",
        "OperationRegion (EMEM, SystemIO, 0x0E00, 0xFF)",
        "Name (_GPE, 0x0B)",
        "Name (_HID, \"AMDI0009\"",
        "Name (_HID, \"AMDI0030\"",
        "Name (_HID, \"PIXA3854\"",
        "Name (_HID, \"FRMW0003\"",
        "Name (_HID, \"USBC000\"",
        "Name (_S0,",
        "Name (_S5,",
    ] {
        assert!(dsl.contains(object), "{object} missing:\n{dsl}");
    }
    assert!(!dsl.contains("Name (_S3,"), "s2idle only:\n{dsl}");
    assert!(!dsl.contains("ALIB"), "nothing calls ALIB:\n{dsl}");
    // The EC's `_REG` and queries, the PEP's Modern Standby entry and
    // exit into the EC, the UCSI read and write, `_PTS` and `_WAK`.
    const AMD_LPS0: &str = "(52 24 f3 e3 bc fe ce 43 90 39 93 21 22 d3 77 21)";
    const MS_LPS0: &str = "(56 0d e0 11 64 ce ce 47 83 7b 1f 89 8f 9a a4 61)";
    const UCSI: &str = "(c2 98 83 6f a4 7c e4 11 ad 36 63 10 42 b5 00 8f)";
    let batch = [
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._REG 3 1"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0.LID0._LID"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q03"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q3B"),
        std::format!(r"\_SB.PEP._DSM {AMD_LPS0} 0 0 [0]"),
        std::format!(r"\_SB.PEP._DSM {MS_LPS0} 0 7 [0]"),
        std::format!(r"\_SB.PEP._DSM {MS_LPS0} 0 8 [0]"),
        std::format!(r"\_SB.UBTC._DSM {UCSI} 1 1 [0]"),
        std::format!(r"\_SB.UBTC._DSM {UCSI} 1 2 [0]"),
        std::string::String::from(r"\_PTS 5"),
        std::string::String::from(r"\_WAK 5"),
    ]
    .map(|method| std::format!("execute {method}"))
    .join(";");
    let Some(output) = run(
        &dir,
        "acpiexec",
        &["-dt", "-fv", "0", "-b", &batch, "dsdt.aml"],
    ) else {
        return;
    };
    let log = std::string::String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && !log.contains("AE_")
            && !log.contains("Warning")
            && log.matches("Evaluating ").count() == 11,
        "{log}"
    );
}

fn phoenix_segment() -> PciRootInfo {
    PciRootInfo {
        segment: 0,
        ecam_base: phoenix::ECAM,
        bus_start: 0,
        bus_end: 255,
    }
}

/// Run `tool` in `dir`; `None` if it isn't installed.
fn run(dir: &std::path::Path, tool: &str, args: &[&str]) -> Option<std::process::Output> {
    match std::process::Command::new(tool)
        .current_dir(dir)
        .args(args)
        .output()
    {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::eprintln!("{tool} not found, skipping");
            None
        }
        output => Some(output.unwrap()),
    }
}
