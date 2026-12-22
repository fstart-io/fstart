// SPDX-License-Identifier: MIT OR Apache-2.0
//! The lotus DSDT as the stage builds it: Phoenix's FCH devices with the
//! I2C HID devices, AOAC power methods, native `\_SB.ALIB`, the PEP, the
//! Framework EC (thermal zones, AC/DC + STT hooks), UCSI, xHCI `_UPC`/`_PLD`,
//! NVMe `StorageD3Enable`, expansion bay modes, iGPU `_DOD`/`LCD_`, and GPIO
//! `_AEI`/`_EVT`. Disassembles with `iasl` and executes in `acpiexec`.
extern crate std;

use crate::bay::Prepared;
use fstart_core::acpi::AcpiSmiConfig;
use fstart_pci::PciRole::{Forwarded, Own, Window};
use fstart_pci::{PciRoot, PciRootInfo};
use fstart_platform_amd::acpi::{Inputs, build, prt::Bridge};
use fstart_platform_amd::noncar::acpi::{FCH_IOAPIC_ID, cpus, root_bridge};
use fstart_platform_amd::phoenix;

fn build_lotus_dsdt(bay: Prepared) -> std::vec::Vec<u8> {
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
    let bridges = phoenix_bridges(bay);
    let mut rb = root_bridge(0, &root, 0xfd38_0000, None, false);
    rb.routes = Some(&bridges);
    let root = [rb];
    let cpus = cpus(&(0..16).collect::<std::vec::Vec<_>>(), false);
    let board =
        crate::acpi::acpi(0x0981_f000, bay, &bridges, Some(crate::acpi::SSD_BASELINE)).unwrap();
    let soc_aml = phoenix::acpi::baseline_aml(
        &crate::acpi::fch_baseline(),
        &crate::CONFIG,
        &bridges,
        bay.lanes().ports,
    )
    .unwrap();
    let smi = phoenix::smm::fch_smi(&crate::CONFIG);
    let tables = build(&Inputs {
        soc: &phoenix::acpi::soc(&crate::CONFIG),
        pci,
        cpus: &cpus,
        fch_ioapic_id: FCH_IOAPIC_ID,
        hpet_block_id: 0x1022_8201,
        root_bridges: &root,
        numa: None,
        power: None,
        acpi_smi: Some(AcpiSmiConfig {
            smi_cmd: smi.command.into(),
            acpi_enable: smi.acpi_enable,
            acpi_disable: smi.acpi_disable,
        }),
        bmc_sx_notify: None,
        tpm: None,
        devices: &[],
        ivrs_devices: &[],
        sb_aml: &soc_aml,
        sb_osc: phoenix::acpi::sb_osc(&crate::CONFIG).as_deref(),
        tables: &[],
        apei: None,
        board: &board,
    })
    .unwrap();
    fstart_acpi::platform::build_dsdt(&tables.dsdt)
}

fn disassemble(tag: &str, dsdt: &[u8]) -> Option<(std::path::PathBuf, std::string::String)> {
    let dir = std::env::temp_dir().join(std::format!(
        "fstart-lotus-dsdt-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dsdt.aml"), dsdt).unwrap();
    let output = run(&dir, "iasl", &["-d", "dsdt.aml"])?;
    let log = std::string::String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && !log.contains("Error"),
        "iasl ({tag}): {log}"
    );
    let dsl = std::fs::read_to_string(dir.join("dsdt.dsl")).unwrap();
    Some((dir, dsl))
}

#[test]
fn lotus_dsdt_loads() {
    let dsdt = build_lotus_dsdt(Prepared::Empty);
    let Some((dir, dsl)) = disassemble("empty", &dsdt) else {
        return;
    };
    for object in [
        "Name (_HID, \"FRMWC004\"",
        "OperationRegion (EMEM, SystemIO, 0x0E00, 0xFF)",
        "Name (_GPE, 0x0B)",
        "Name (_HID, \"AMDI0009\"",
        "Name (_HID, \"AMDI0030\"",
        "Name (_HID, \"AMDI0102\"",
        "Method (APMF, 2, Serialized)",
        "Name (_HID, \"PIXA3854\"",
        "Name (_HID, \"FRMW0003\"",
        "Name (_HID, \"USBC000\"",
        "Device (CR01)",
        "Device (CR04)",
        "Method (ALIB, 2, Serialized)",
        "ThermalZone (TZ00)",
        "ThermalZone (TZ03)",
        "PowerResource (P0NV",
        "Device (NVME)",
        "StorageD3Enable",
        "Device (LCD)",
        "Name (_AEI,",
        "Method (_EVT, 1, Serialized)",
        "Method (_Q39, 0, Serialized)",
        "Name (_S0,",
        "Name (_S5,",
    ] {
        assert!(dsl.contains(object), "{object} missing:\n{dsl}");
    }
    assert!(!dsl.contains("Name (_S3,"), "s2idle only:\n{dsl}");
    assert!(!dsl.contains("External (SMNI"), "SMNR field broken:\n{dsl}");
    assert!(!dsl.contains("External (TDST"), "AOAC field broken:\n{dsl}");
    assert!(!dsl.contains("Device (CR05)"), "no CR05 without BTYP=5");
    assert!(!dsl.contains("ThermalZone (TZ04)"), "no TZ04 without dGPU");

    const AMD_LPS0: &str = "(52 24 f3 e3 bc fe ce 43 90 39 93 21 22 d3 77 21)";
    const MS_LPS0: &str = "(56 0d e0 11 64 ce ce 47 83 7b 1f 89 8f 9a a4 61)";
    const UCSI: &str = "(c2 98 83 6f a4 7c e4 11 ad 36 63 10 42 b5 00 8f)";
    let methods = [
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._REG 3 1"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0.LID0._LID"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q03"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q04"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q05"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q39"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q3B"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q3C"),
        std::string::String::from(r"\_SB.PCI0.LPCB.EC0._Q3D"),
        std::string::String::from(r"\_TZ.TZ00._TMP"),
        std::string::String::from(r"\_SB.PCI0.RP81.VGA._DOD"),
        std::string::String::from(r"\_SB.PCI0.RP81.VGA.LCD._BCL"),
        std::string::String::from(r"\_SB.GPIO._EVT 0x3A"),
        std::string::String::from(r"\_SB.PCI0.RP24.P0NV._ON"),
        std::string::String::from(r"\_SB.PCI0.RP24.P0NV._OFF"),
        std::format!(r"\_SB.PEP._DSM {AMD_LPS0} 0 0 [0]"),
        std::format!(r"\_SB.PEP._DSM {MS_LPS0} 0 7 [0]"),
        std::format!(r"\_SB.PEP._DSM {MS_LPS0} 0 8 [0]"),
        std::format!(r"\_SB.UBTC._DSM {UCSI} 1 0 [0]"),
        std::format!(r"\_SB.UBTC._DSM {UCSI} 1 1 [0]"),
        std::format!(r"\_SB.UBTC._DSM {UCSI} 1 2 [0]"),
        std::format!(r"\_SB.UBTC._DSM {UCSI} 1 5 [0]"),
        std::string::String::from(r"\_SB.UBTC.CR01._PLD"),
        std::string::String::from(r"\_SB.PCI0.RP83.XHC3.RHUB.PRT2._PLD"),
        std::string::String::from(r"\_SB.PMF.APMF 0 0"),
        std::string::String::from(r"\_SB.PMF.APMF 1 0"),
        std::string::String::from(r"\_SB.PMF.APMF 2 0"),
        std::string::String::from(r"\_PTS 5"),
        std::string::String::from(r"\_WAK 5"),
    ];
    let mut combined = std::string::String::new();
    for chunk in methods.chunks(12) {
        let batch = chunk
            .iter()
            .map(|method| std::format!("execute {method}"))
            .collect::<std::vec::Vec<_>>()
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
                && log.matches("Evaluating ").count() == chunk.len(),
            "{log}"
        );
        combined.push_str(&log);
    }
    let log = combined;
    assert!(
        log.contains("[Buffer] Length 01 =     0000: 27"),
        "expected _DSM fn0 Buffer(0x27):\n{log}"
    );
    assert!(
        log.contains("[Buffer] Length 01 =     0000: 01"),
        "expected _DSM fn5 Buffer(0x01):\n{log}"
    );
    assert!(
        log.contains("PLD_GroupToken : 3") && log.contains("PLD_GroupPosition : 1"),
        "expected CR01 _PLD group (3, 1):\n{log}"
    );
}

#[test]
fn failed_gpu_power_does_not_publish_a_gpu() {
    let off = Prepared::BayOff;
    assert_eq!(off.lanes().ports, &crate::pcie::ONBOARD_ONLY);
    // The disabled bay adds no GPU, wake targets, thermal zones or USB-C port.
    assert_eq!(build_lotus_dsdt(off), build_lotus_dsdt(Prepared::Empty));
}

#[test]
fn lotus_dsdt_gpu_bay_and_dual_nvme() {
    let dsdt_gpu = build_lotus_dsdt(Prepared::Gpu { usb_c: true });
    if let Some((dir, dsl)) = disassemble("gpu", &dsdt_gpu) {
        for obj in [
            "Device (CR05)",
            "ThermalZone (TZ04)",
            "ThermalZone (TZ07)",
            "PowerResource (DGPU,",
            // ALIB takes devfn 09 for RP11, not its _ADR or PHY lane.
            r"Return (\_SB.ALIB (Arg0, 0x09))",
            "Device (SWUS)",
            "Device (SWDS)",
            "Device (HDAU)",
        ] {
            assert!(dsl.contains(obj), "gpu bay missing {obj}:\n{dsl}");
        }
        if let Some(output) = run(
            &dir,
            "acpiexec",
            &[
                "-dt",
                "-fv",
                "0",
                "-b",
                r"execute \_TZ.TZ04._TMP;execute \_SB.PCI0.RP11.DGPU._OFF;execute \_SB.PCI0.RP11.DGPU._ON",
                "dsdt.aml",
            ],
        ) {
            let log = std::string::String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && !log.contains("AE_") && !log.contains("Warning"),
                "gpu acpiexec:\n{log}"
            );
        }
    }

    let dsdt_x4 = build_lotus_dsdt(Prepared::DualX4);
    if let Some((_, dsl)) = disassemble("dualx4", &dsdt_x4) {
        assert!(!dsl.contains("RP14"), "unpopulated second bay slot");
        assert_eq!(
            dsl.matches("Device (NVME)").count(),
            2,
            "expected RP24 and the populated RP15 bay slot:\n{dsl}"
        );
    }
}

fn phoenix_bridges(bay: Prepared) -> std::vec::Vec<Bridge> {
    use crate::pcie::{BAY_SSD1, BAY_X4X4, BAY_X8, GPU, SSD_2230, SSD_2280, WLAN};
    let (plan, fitted): (&[_], &[_]) = match bay {
        // A bay that is off has the bridges of an empty one.
        Prepared::Empty | Prepared::BayOff => (&BAY_X8, &[WLAN, SSD_2280]),
        Prepared::Gpu { .. } => (&BAY_X8, &[GPU, WLAN, SSD_2280]),
        // The 2230 slot and only one of the two expansion slots are populated.
        Prepared::DualX4 => (&BAY_X4X4, &[BAY_SSD1, SSD_2230, WLAN, SSD_2280]),
    };
    phoenix::acpi::baseline_bridges(&crate::CONFIG, plan, fitted)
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
