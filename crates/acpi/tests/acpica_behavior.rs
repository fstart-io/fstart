//! Synthetic namespace/behavior checks with ACPICA's simulated SystemMemory
//! handler. These do not validate real EC hardware, SMM or suspend semantics.
use fstart_acpi::aml_linker::AmlWriter;
use fstart_acpi_macros::acpi_dsl;
use std::{fs, path::Path, process::Command};

fn run(dir: &Path, tool: &str, args: &[&str]) -> String {
    let output = Command::new(tool)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{tool} failed: {text}");
    assert!(
        !text.contains("AE_")
            && !text.contains("ACPI Error")
            && !text.contains("Compilation failed"),
        "{text}"
    );
    text
}

#[test]
fn complete_table_set_resolves_external_calls_and_reads_live_region_state() {
    let dir = std::env::temp_dir().join(format!("fstart-acpi-behavior-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    // This fragment requires parent \\_SB_, exports EC00.TEMP (arity 0),
    // SETT (arity 1) and _LID (arity 0); all field references are internal.
    let fragment = acpi_dsl! {
        Device("EC00") {
            Name("_HID", "FST0001");
            Name("EVCT", 0u8);
            Name("_CRS", ResourceTemplate { Memory32Fixed(ReadWrite, 0x1000u32, 0x100u32); });
            OperationRegion("REGN", SystemMemory, 0x1000u32, 0x100u32);
            Field("REGN", ByteAcc, NoLock, Preserve) { TRAW, 16, LIDS, 8, }
            Method("SETT", 1, Serialized) { Store(Arg0, TRAW); }
            Method("SLID", 1, Serialized) { Store(Arg0, LIDS); }
            Method("TEMP", 0, Serialized) { Return(TRAW + 2732u32); }
            Method("_LID", 0, Serialized) { Return(LIDS); }
            Method("_Q42", 0, Serialized) { Increment(EVCT); Notify(EC00, 0x80u8); }
        }
    };
    let mut storage = [0; 1024];
    let table = AmlWriter::table(
        &mut storage,
        *b"DSDT",
        2,
        *b"FSTART",
        *b"BEHAVIOR",
        1,
        |writer| writer.scope("\\_SB_", |writer| writer.emit(&fragment, &[])),
    )
    .unwrap();
    fs::write(dir.join("dsdt.aml"), table.as_slice().unwrap()).unwrap();
    // Independent ASL supplies a cross-table consumer with a rooted reference
    // and a zero-argument call. No namespace search redirects this call.
    fs::write(
        dir.join("ssdt.dsl"),
        r#"
DefinitionBlock ("", "SSDT", 2, "FSTART", "EXTTEST_", 1) {
    External (\_SB.EC00.TEMP, MethodObj)
    Scope (\_SB) {
        ThermalZone (THM0) {
            Method (_TMP, 0, Serialized) { Return (\_SB.EC00.TEMP ()) }
        }
    }
}
"#,
    )
    .unwrap();
    let compiled = run(&dir, "iasl", &["-tc", "ssdt.dsl"]);
    assert!(compiled.contains("0 Errors"), "{compiled}");
    // Disassemble the set together, then compile each disassembly. Compiler
    // header normalization and noncanonical integer widths need not be equal.
    run(&dir, "iasl", &["-e", "ssdt.aml", "-d", "dsdt.aml"]);
    run(&dir, "iasl", &["-e", "dsdt.aml", "-d", "ssdt.aml"]);
    for file in ["dsdt.dsl", "ssdt.dsl"] {
        let compiled = run(&dir, "iasl", &["-tc", file]);
        assert!(compiled.contains("0 Errors"), "{compiled}");
    }
    // Use the original linker output for execution, not the recompiled DSDT.
    fs::write(dir.join("dsdt.aml"), table.as_slice().unwrap()).unwrap();
    // Disable ACPICA's own allocation-tracking diagnostics: this checks AML
    // behavior, not the interpreter's cache accounting at process shutdown.
    let output = run(
        &dir,
        "acpiexec",
        &[
            "-dt",
            "-fv",
            "0",
            "-b",
            "execute \\_SB.EC00.SETT 0x12C;execute \\_SB.THM0._TMP;execute \\_SB.EC00.SLID 1;execute \\_SB.EC00._LID;execute \\_SB.EC00.SLID 0;execute \\_SB.EC00._LID;execute \\_SB.EC00._Q42;execute \\_SB.EC00.EVCT;execute \\_SB.EC00._CRS",
            "dsdt.aml",
            "ssdt.aml",
        ],
    );
    assert!(
        output.contains("Received a Device Notify") && output.contains("Value 0x80"),
        "notification missing: {output}"
    );
    assert!(
        output.contains("0000000000000BD8"),
        "thermal return missing: {output}"
    ); // 300 + 2732
    assert!(
        output.matches("[Integer] = 0000000000000001").count() >= 2,
        "lid/event return missing: {output}"
    );
    assert!(
        output.contains("[Integer] = 0000000000000000"),
        "live lid change missing: {output}"
    );
    assert!(
        output.contains("86 09 00 01 00 10 00 00 00 01 00 00 79 00"),
        "resource buffer missing: {output}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pci_osc_negotiates_only_validated_control_and_rejects_bad_requests() {
    let dir = std::env::temp_dir().join(format!("fstart-pci-osc-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let osc = fstart_acpi::osc::pci_host_osc(fstart_acpi::osc::PciControl::CAPABILITY::SET);
    let identity = acpi_dsl! { Name("_HID",EisaId("PNP0A08")); Name("_CID",EisaId("PNP0A03")); };
    let test = acpi_dsl! {
        Name("BUF0",Buffer(0u8,0u8,0u8,0u8,15u8,0u8,0u8,0u8,255u8,0u8,0u8,0u8));
        Name("SHRT",Buffer(0u8,0u8,0u8,0u8));
        Name("TINY",Buffer(0u8));
        Method("TEST",1,Serialized) {
            Local0=BUF0;
            Local1=ToUUID("33db4d5b-1ff7-401c-9657-7441c03dd766");
            Local2=1u8; Local3=3u8;
            CreateDwordField(Local0,0u8,"QURY");
            CreateDwordField(Local0,8u8,"CTRL");
            If (Arg0==1u8) { QURY=1u8; }
            If (Arg0==2u8) { Local1=ToUUID("00000000-0000-0000-0000-000000000000"); }
            If (Arg0==3u8) { Local2=2u8; }
            If (Arg0==4u8) { Local0=SHRT; Local3=1u8; }
            If (Arg0==5u8) { CTRL=16u8; }
            If (Arg0==6u8) { Local0=TINY; }
            Return(_OSC(Local1,Local2,Local3,Local0));
        }
    };
    let mut storage = [0; 4096];
    let table = AmlWriter::table(
        &mut storage,
        *b"DSDT",
        2,
        *b"FSTART",
        *b"OSC_TEST",
        1,
        |writer| {
            writer.scope("\\_SB_", |writer| {
                writer.device("PCI0", |writer| {
                    writer.emit(&identity, &[])?;
                    writer.raw(&osc)?;
                    writer.emit(&test, &[])
                })
            })
        },
    )
    .unwrap();
    fs::write(dir.join("dsdt.aml"), table.as_slice().unwrap()).unwrap();
    run(&dir, "iasl", &["-d", "dsdt.aml"]);
    assert!(run(&dir, "iasl", &["-tc", "dsdt.dsl"]).contains("0 Errors"));
    let expected = [
        "10 00 00 00 0F 00 00 00 10 00 00 00",
        "11 00 00 00 0F 00 00 00 10 00 00 00",
        "04 00 00 00 0F 00 00 00 FF 00 00 00",
        "08 00 00 00 0F 00 00 00 FF 00 00 00",
        "02 00 00 00",
        "00 00 00 00 0F 00 00 00 10 00 00 00",
        "02 00 00 00",
    ];
    for (case, expected) in expected.iter().enumerate() {
        let command = format!("execute \\_SB.PCI0.TEST {case}");
        let output = run(&dir, "acpiexec", &["-dt", "-b", &command, "dsdt.aml"]);
        assert!(output.contains(expected), "case {case}: {output}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The CXL host bridge `_OSC`, OS-first and firmware-first: PCI controls
/// (CDW3) through either UUID, CXL controls (CDW5) through the CXL one as
/// AMD's handler decides from the OS's support (CDW4).
#[test]
fn cxl_osc_grants_what_the_platform_policy_leaves_the_os() {
    use fstart_acpi::osc::{CxlControls, cxl_host_osc, pci_control};
    let dir = std::env::temp_dir().join(format!("fstart-cxl-osc-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let identity = acpi_dsl! { Name("_HID","ACPI0016"); Name("_CID",EisaId("PNP0A08")); };
    // CDW1 0, CDW2 0x1F, CDW3 0xFF (AER, DPC among them), CDW4 0x1F (BUF1:
    // 0, no CXL register access nor isolation support), CDW5 0x3F.
    let test = acpi_dsl! {
        Name("BUF0",Buffer(0u8,0u8,0u8,0u8,31u8,0u8,0u8,0u8,255u8,0u8,0u8,0u8,
            31u8,0u8,0u8,0u8,63u8,0u8,0u8,0u8));
        Name("BUF1",Buffer(0u8,0u8,0u8,0u8,31u8,0u8,0u8,0u8,255u8,0u8,0u8,0u8,
            0u8,0u8,0u8,0u8,63u8,0u8,0u8,0u8));
        Method("TEST",1,Serialized) {
            Local0=BUF0;
            Local1=ToUUID("68f2d50b-c469-4d8a-bd3d-941a103fd3fc");
            Local3=5u8;
            If (Arg0==1u8) { Local1=ToUUID("33db4d5b-1ff7-401c-9657-7441c03dd766"); Local3=3u8; }
            If (Arg0==2u8) { Local1=ToUUID("00000000-0000-0000-0000-000000000000"); }
            If (Arg0==3u8) { Local0=BUF1; }
            Return(_OSC(Local1,1u8,Local3,Local0));
        }
    };
    let all = CxlControls {
        memory_error_reporting: true,
        isolation: true,
    };
    let none = CxlControls {
        memory_error_reporting: false,
        isolation: false,
    };
    for (name, pci, cxl, expected) in [
        (
            "os-first",
            !0,
            all,
            [
                "10 00 00 00 1F 00 00 00 FF 00 00 00 1F 00 00 00 23 00 00 00",
                "00 00 00 00 1F 00 00 00 FF 00 00 00 1F 00 00 00 3F 00 00 00",
                "04 00 00 00 1F 00 00 00 FF 00 00 00 1F 00 00 00 3F 00 00 00",
                "10 00 00 00 1F 00 00 00 FF 00 00 00 00 00 00 00 00 00 00 00",
            ],
        ),
        (
            "firmware-first",
            !pci_control::FIRMWARE_FIRST,
            none,
            [
                "10 00 00 00 1F 00 00 00 77 00 00 00 1F 00 00 00 00 00 00 00",
                "10 00 00 00 1F 00 00 00 77 00 00 00 1F 00 00 00 3F 00 00 00",
                "04 00 00 00 1F 00 00 00 FF 00 00 00 1F 00 00 00 3F 00 00 00",
                "10 00 00 00 1F 00 00 00 77 00 00 00 00 00 00 00 00 00 00 00",
            ],
        ),
    ] {
        let osc = cxl_host_osc(pci, cxl);
        let mut storage = [0; 4096];
        let table = AmlWriter::table(
            &mut storage,
            *b"DSDT",
            2,
            *b"FSTART",
            *b"OSC_TEST",
            1,
            |writer| {
                writer.scope("\\_SB_", |writer| {
                    writer.device("PC00", |writer| {
                        writer.emit(&identity, &[])?;
                        writer.raw(&osc)?;
                        writer.emit(&test, &[])
                    })
                })
            },
        )
        .unwrap();
        fs::write(dir.join("dsdt.aml"), table.as_slice().unwrap()).unwrap();
        run(&dir, "iasl", &["-d", "dsdt.aml"]);
        assert!(run(&dir, "iasl", &["-tc", "dsdt.dsl"]).contains("0 Errors"));
        for (case, expected) in expected.iter().enumerate() {
            let command = format!("execute \\_SB.PC00.TEST {case}");
            let output = run(&dir, "acpiexec", &["-dt", "-b", &command, "dsdt.aml"]);
            // The returned buffer's dump, 16 bytes a line.
            let bytes: Vec<&str> = (output.lines())
                .skip_while(|line| !line.contains("[Buffer]"))
                .skip(1)
                .take_while(|line| line.trim_start().starts_with("00"))
                .flat_map(|line| {
                    let dump = line.split("//").next().unwrap();
                    dump.split_once(':').unwrap().1.split_whitespace()
                })
                .collect();
            assert_eq!(bytes.join(" "), *expected, "{name} case {case}: {output}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pci_prt_resolves_bridge_scope_and_preserves_wide_gsi_values() {
    let dir = std::env::temp_dir().join(format!("fstart-prt-behavior-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let root = fstart_acpi::pirq::prt_name_aml([(7u8, 0u8, 27u32)].into_iter());
    let child = fstart_acpi::pirq::prt_name_aml([(0u8, 2u8, 0x123u32), (1, 3, 98)].into_iter());
    let identity = acpi_dsl! { Name("_HID",EisaId("PNP0A08")); Name("_CID",EisaId("PNP0A03")); };
    let adr = acpi_dsl! { Name("_ADR",0x00070001u32); };
    let mut storage = [0; 4096];
    let table = AmlWriter::table(
        &mut storage,
        *b"DSDT",
        2,
        *b"FSTART",
        *b"PRT_TEST",
        1,
        |w| {
            w.scope("\\_SB_", |w| {
                w.device("PCI0", |w| {
                    w.emit(&identity, &[])?;
                    w.raw(&root)?;
                    w.device("P039", |w| {
                        w.emit(&adr, &[])?;
                        w.raw(&child)
                    })
                })
            })
        },
    )
    .unwrap();
    fs::write(dir.join("dsdt.aml"), table.as_slice().unwrap()).unwrap();
    run(&dir, "iasl", &["-d", "dsdt.aml"]);
    assert!(run(&dir, "iasl", &["-tc", "dsdt.dsl"]).contains("0 Errors"));
    let output = run(
        &dir,
        "acpiexec",
        &[
            "-dt",
            "-b",
            "evaluate \\_SB.PCI0._PRT;evaluate \\_SB.PCI0.P039._PRT",
            "dsdt.aml",
        ],
    );
    for value in [
        "000000000007FFFF",
        "000000000000001B",
        "0000000000000123",
        "0000000000000062",
    ] {
        assert!(output.contains(value), "{value}: {output}");
    }
    fs::remove_dir_all(dir).unwrap();
}
