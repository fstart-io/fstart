//! Byte-for-byte comparisons with coreboot's tools, on synthetic inputs; no
//! AMD binary is needed or redistributed:
//!
//! ```text
//! AMDFWTOOL=path/to/amdfwtool COREBOOT=~/src/coreboot \
//!     cargo test -p fstart-amdfw-tools --test coreboot_parity -- --ignored
//! ```
//!
//! `AMDFWTOOL` is a build of coreboot's `util/amdfwtool`; `COREBOOT` a
//! checkout, for the APCB templates, SPDs and `util/apcb/apcb_edit.py`.

use std::path::PathBuf;
use std::process::Command;

fn env_path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("set {name}"))
}

fn run(command: &mut Command) {
    let status = command.status().expect("launch");
    assert!(status.success(), "{command:?}: {status}");
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fstart-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const KEYS: [&str; 30] = [
    "AMD_PUBKEY_FILE",
    "PSPBTLDR_FILE",
    "PSP_SMUFW1_SUB1_FILE",
    "PSP_SMUFW1_SUB2_FILE",
    "PSP_SMUFW2_SUB1_FILE",
    "PSP_SMUFW2_SUB2_FILE",
    "PSPSECUREOS_FILE",
    "PSP_ABL0_FILE",
    "PSP_ABL1_FILE",
    "PSP_ABL2_FILE",
    "PSP_ABL3_FILE",
    "PSP_ABL4_FILE",
    "PSP_ABL5_FILE",
    "PSP_ABL6_FILE",
    "PSP_ABL7_FILE",
    "PSP_IKEK_FILE",
    "PSP_SECG1_FILE",
    "PSP_SECG2_FILE",
    "PSP_MP2FW1_FILE",
    "PSP_MP2FW2_FILE",
    "PSP_MP2CFG_FILE",
    "PSP_DRIVERS_FILE",
    "PSP_PMUI_FILE_SUB0_INS1",
    "PSP_PMUI_FILE_SUB0_INS4",
    "PSP_PMUI_FILE_SUB1_INS1",
    "PSP_PMUI_FILE_SUB1_INS4",
    "PSP_PMUD_FILE_SUB0_INS1",
    "PSP_PMUD_FILE_SUB0_INS4",
    "PSP_PMUD_FILE_SUB1_INS1",
    "PSP_PMUD_FILE_SUB1_INS4",
];

fn u32_at(bytes: &[u8], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

/// The directory entries that differ, for the failure message: the PSP
/// directory's (16 bytes each) and the BIOS directory's (24 bytes each),
/// found through the EFS of a Picasso image at 0xe20000.
fn entry_differences(c: &[u8], rust: &[u8]) -> String {
    let efs = |pointer: usize| u32_at(c, pointer) - 0xff00_0000 - 0xe2_0000;
    let mut out = String::new();
    for (name, directory, size) in [("PSP", efs(0x14), 16), ("BIOS", efs(0x1c), 24)] {
        for entry in 0..u32_at(c, directory + 8) {
            let at = directory + 16 + entry * size;
            let (a, b) = (&c[at..at + size], &rust[at..at + size]);
            if a != b {
                out += &format!("{name} entry {entry}: C={a:02x?} Rust={b:02x?}\n");
            }
        }
    }
    out
}

#[test]
#[ignore = "needs AMDFWTOOL"]
fn amdfwtool_parity() {
    let amdfwtool = env_path("AMDFWTOOL");
    let root = scratch("amdfw-parity");
    let mut config = format!("FIRMWARE_LOCATION {}\nSOC_NAME Picasso\n", root.display());
    for (index, key) in KEYS.iter().enumerate() {
        let name = format!("blob{index}.bin");
        std::fs::write(root.join(&name), vec![index as u8 + 1; 257 + index * 37]).unwrap();
        config += &format!("{key} {name}\n");
    }
    let config_path = root.join("fw.cfg");
    std::fs::write(&config_path, config).unwrap();
    let reset: Vec<u8> = (0..=255u8).cycle().take(256 * 512).collect();
    std::fs::write(root.join("reset.bin"), reset).unwrap();
    let mut apcb = b"APCB".to_vec();
    apcb.resize(4097, 0x55);
    std::fs::write(root.join("apcb.bin"), apcb).unwrap();

    let path = |name: &str| root.join(name).into_os_string();
    let cases: [(&[&str], &[&str]); 3] = [
        (&[], &[]),
        (
            &["--use-pspsecureos", "--load-mp2-fw"],
            &["--secure-os", "--mp2"],
        ),
        (
            &[
                "--sharedmem",
                "2011000",
                "--sharedmem-size",
                "8000",
                "--apob-nv-base",
                "200000",
                "--apob-nv-size",
                "1000",
                "--nvram-base",
                "ff202000",
                "--nvram-size",
                "1000",
            ],
            &[
                "--shared-memory",
                "0x2011000",
                "--shared-memory-size",
                "0x8000",
                "--apob-nv-offset",
                "0x200000",
                "--apob-nv-size",
                "0x1000",
                "--psp-nv-offset",
                "0x202000",
                "--psp-nv-size",
                "0x1000",
            ],
        ),
    ];
    for (index, (c_flags, rust_flags)) in cases.into_iter().enumerate() {
        let c_out = root.join(format!("c{index}.bin"));
        let rust_out = root.join(format!("rust{index}.bin"));
        run(Command::new(&amdfwtool)
            .arg("--config")
            .arg(&config_path)
            .args(["--flashsize", "1000000", "--location", "e20000", "--output"])
            .arg(&c_out)
            .args(["--spi-read-mode", "4", "--spi-speed", "0"])
            .args(["--spi-micron-flag", "0", "--soft-fuse", "0x30000000"])
            .arg("--apcb")
            .arg(path("apcb.bin"))
            .args(["--apob-base", "2001000", "--bios-bin"])
            .arg(path("reset.bin"))
            .args(["--bios-bin-dest", "2030000", "--bios-uncomp-size", "20000"])
            .arg("--bios-bin-uncomp")
            .args(c_flags));
        run(Command::new(env!("CARGO_BIN_EXE_fstart-amdfw"))
            .arg("pack")
            .arg("--config")
            .arg(&config_path)
            .arg("--source-root")
            .arg(&root)
            .args(["--flash-size", "0x1000000", "--efs-offset", "0xe20000"])
            .args(["--partition-end", "0x1000000", "--output"])
            .arg(&rust_out)
            .args(["--soft-fuse", "0x30000000", "--apcb"])
            .arg(path("apcb.bin"))
            .arg("--reset-image")
            .arg(path("reset.bin"))
            .args(["--reset-destination", "0x2030000"])
            .args(rust_flags));
        let (c, rust) = (
            std::fs::read(&c_out).unwrap(),
            std::fs::read(&rust_out).unwrap(),
        );
        if c != rust {
            let first = c.iter().zip(&rust).position(|(a, b)| a != b);
            panic!(
                "case {index}: first difference at {first:x?}, lengths {:#x}/{:#x}\n{}",
                c.len(),
                rust.len(),
                entry_differences(&c, &rust)
            );
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "needs COREBOOT and python3"]
fn apcb_edit_parity() {
    let coreboot = env_path("COREBOOT");
    let out = scratch("apcb-parity");
    let spd = coreboot.join("spd/ddr4/set-0/spd-1.hex");
    for size in [64, 128, 256, 512] {
        let template = coreboot.join(format!("src/mainboard/google/zork/uma_{size}.apcb"));
        let (c, rust) = (
            out.join(format!("python{size}.apcb")),
            out.join(format!("rust{size}.apcb")),
        );
        run(Command::new("python3")
            .arg(coreboot.join("util/apcb/apcb_edit.py"))
            .args([&template, &c])
            .args(["--hex", "--strip_manufacturer_information", "--spd_0_0"])
            .arg(&spd)
            .args(["--board_id_gpio0", "132", "1", "0"])
            .args(["--board_id_gpio1", "90", "1", "0"])
            .args(["--board_id_gpio2", "86", "3", "0"])
            .args(["--board_id_gpio3", "69", "1", "0"]));
        run(Command::new(env!("CARGO_BIN_EXE_fstart-amdfw"))
            .args(["apcb", "inject"])
            .arg("--template")
            .arg(&template)
            .arg("--output")
            .arg(&rust)
            .args(["--hex", "--strip-manufacturer", "--spd-0-0"])
            .arg(&spd)
            .args(["--gpio", "132:1:0", "--gpio", "90:1:0"])
            .args(["--gpio", "86:3:0", "--gpio", "69:1:0"]));
        assert_eq!(
            std::fs::read(&c).unwrap(),
            std::fs::read(&rust).unwrap(),
            "APCB UMA {size} differs"
        );
    }
    std::fs::remove_dir_all(out).unwrap();
}
