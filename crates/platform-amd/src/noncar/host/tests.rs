// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::board::{Board, SocId};
use crate::picasso;
use fstart_core::board::MicrocodeConfig;
use fstart_image_build::amd::assembly::{AmdAssembly, Firmware};
use fstart_image_build::build_plan::{BuildPlan, ImageOperation, UnitOutput};
use fstart_image_build::plan::{BuildSelection, CompilerFileSelection};
use sha2::{Digest, Sha256};
use std::{format, string::String};

struct Vilboz;
impl Board for Vilboz {
    const NAME: &'static str = "vilboz";
    const SOCS: &'static [SocId] = &[SocId::Picasso];
    const MAX_CPUS: u16 = 16;
    fn acpi_board() -> crate::acpi::Board {
        crate::acpi::Board::default()
    }
}

struct Mj11;
impl Board for Mj11 {
    const NAME: &'static str = "mj11";
    const SOCS: &'static [SocId] = &[SocId::Zeppelin];
    const MAX_CPUS: u16 = 32;
    fn acpi_board() -> crate::acpi::Board {
        crate::acpi::Board::default()
    }
}

/// The plan of `B` with the selection's options parsed as the plan
/// runner parses them.
fn resolve<B: Board>(selection: BuildSelection) -> Result<BuildPlan, String> {
    let options = selection.options()?;
    crate::host::resolve_board::<B>(&selection, &options).map_err(|e| e.to_string())
}

fn amd(plan: &BuildPlan) -> &AmdAssembly {
    plan.images
        .iter()
        .find_map(|step| match &step.operation {
            ImageOperation::AmdEfs(image) => Some(image.as_ref()),
            _ => None,
        })
        .unwrap()
}

fn units_hash(plan: &BuildPlan) -> String {
    Sha256::digest(serde_json::to_vec(&plan.units).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn picasso_payload_plan_includes_smm_and_verified_ffs() {
    let selected = BuildSelection {
        payload: Some("uefi".into()),
        ..Default::default()
    };
    let plan = resolve::<Vilboz>(selected.clone()).unwrap();
    plan.validate_compiler_selections(&selected).unwrap();
    assert_eq!(plan.units.len(), 2);
    assert_eq!(plan.units[0].name, "smm");
    let unit = &plan.units[1];
    assert_eq!(unit.name, "stage");
    assert!(unit.release_only);
    assert_eq!(unit.features, ["bundle", "payload-uefi"]);
    assert!(unit.bindings.is_empty());
    let UnitOutput::Executable { expectations, .. } = &unit.output else {
        unreachable!()
    };
    assert_eq!(expectations.entry, Some(picasso::LAYOUT.reset_vector()));
    let ffs = plan.ffs_assembly().unwrap();
    assert_eq!(ffs.smm.as_ref().unwrap().unit, "smm");
    let mut invalid = selected;
    invalid
        .compiler_files
        .push(CompilerFileSelection::parse("MICROCODE=ignored.bin").unwrap());
    assert!(resolve::<Vilboz>(invalid).is_err());
}

#[test]
fn picasso_ui_reserves_the_larger_reset_image_and_entry() {
    let plan = resolve::<Vilboz>(BuildSelection {
        payload: Some("uefi-ui".into()),
        ..Default::default()
    })
    .unwrap();
    let unit = plan.units.iter().find(|unit| unit.name == "stage").unwrap();
    assert_eq!(unit.features, ["bundle", "payload-uefi-ui"]);
    let UnitOutput::Executable {
        expectations,
        load_address,
        flat_capacity,
    } = &unit.output
    else {
        unreachable!()
    };
    assert_eq!(*load_address, 0x0300_0000);
    assert_eq!(*flat_capacity, 0x40_0000);
    assert_eq!(expectations.entry, Some(0x033f_fff0));
    assert_eq!(expectations.symbols["_sp3_entry16"], 0x033f_f000);
    assert_eq!(expectations.symbols["_sp3_page_tables"], 0x0202_0000);
    assert_eq!(picasso::LAYOUT.early.end(), 0x0340_0000);
    assert_eq!(picasso::LAYOUT.image.end(), picasso::LAYOUT.early.end());
    // The shared entry: firmware RAM below the image, the image in place.
    assert_eq!(expectations.runtime[1].base, 0x0200_0000);
    assert_eq!(expectations.runtime[1].size, 0x100_0000);
    let script = unit.linker_script.as_ref().unwrap();
    assert!(script.contains("ENTRY(_sp3_reset_vector)"));
    assert!(script.contains("IMAGE (rwx) : ORIGIN = 0x3000000, LENGTH = 0x400000"));
    assert!(script.contains("PAGES (rw)  : ORIGIN = 0x2020000, LENGTH = 0x2000"));
}

/// A blob directory in a deeply nested checkout: longer than any
/// fixed-size field of the plan.
fn nested_blobs(name: &str) -> String {
    let nested = "a-deeply-nested-checkout/".repeat(12);
    format!("/home/someone/{nested}target/fstart-blobs/{name}/0123456789abcdef-01234567")
}

#[test]
fn picasso_packs_the_blob_tables_into_a_native_image() {
    let blobs = nested_blobs("test-board");
    let mut selection = BuildSelection {
        payload: Some("uefi".into()),
        options: [("blobs".into(), blobs.clone())].into(),
        ..Default::default()
    };
    selection.manifests.board = serde_json::json!({
        "board": "test-board",
        "amd": { "soc": "picasso", "psp-app": true, "apcb": { "instances": 1 } },
    });
    selection.manifests.platform = serde_json::json!({ "amd": { "picasso": {
        "bios-directory": "Family17hModel10",
        "efs-offset": 0xe2_0000, "partition-end": 0x100_0000,
        "spi-read-mode": 4, "spi-speed": 0, "soft-fuse": 0x3000_0000,
        "psp": [{ "type": 1, "file": "psp/boot.bin" }],
        "bios": [],
        "microcode": [{ "equivalence-id": 0x8201, "file": "ucode.bin" }],
        "vbios": [{ "device": 0x15dd, "file": "vbios.bin" }],
    }}});
    let plan = resolve::<Vilboz>(selection.clone()).unwrap();
    let image = amd(&plan);
    let Firmware::Packed {
        files,
        reset_offset,
    } = &image.firmware;
    assert_eq!(*reset_offset, Some(0x78_0000));
    assert_eq!(image.reset_size, 0x40_0000);
    assert_eq!(image.reset_destination, 0x0300_0000);
    assert!(files.psp_app && image.psp.compress_reset);
    let window = image.ffs.as_ref().unwrap();
    assert_eq!(window.offset, 0xb8_0000);
    assert_eq!(reset_offset.unwrap() + image.reset_size, window.offset);
    assert_eq!(window.size, 0x29_f000);
    assert_eq!(files.bios[0].path, "/inputs/blobs/test-board/apcb/0.bin");
    let ffs = plan.ffs_assembly().unwrap();
    assert_eq!(ffs.file_assets[0].name.as_str(), "pci1002,15dd.rom");
    assert_eq!(ffs.file_assets[0].path.as_str(), "/inputs/blobs/vbios.bin");
    assert!(
        matches!(&ffs.microcode, Some(MicrocodeConfig::Amd(m)) if m.files[..] == ["/inputs/blobs/ucode.bin"])
    );
    // The plan, and the units compiled from it, name no host directory:
    // the same blobs anywhere make the same plan.
    let json = serde_json::to_string(&plan).unwrap();
    assert!(!json.contains("a-deeply-nested-checkout"), "{json}");
    let mut elsewhere = selection.clone();
    elsewhere.set_option("blobs", "/b");
    assert_eq!(
        serde_json::to_string(&resolve::<Vilboz>(elsewhere).unwrap()).unwrap(),
        json
    );
    // The tables are for another SoC.
    selection.manifests.board["amd"]["soc"] = "zeppelin".into();
    assert!(resolve::<Vilboz>(selection).is_err());
}

/// The compilation units, hence the stage binaries, stay as they are.
/// (Re-pinned for the SMM unit's `smm` board feature, again without the
/// entry cfg, again without the payload cfg, for the AMD reset sections'
/// rename from `.sp3.*` to `.amd.*` in the linker script, for the one
/// AMD host plan, for SMM `-Cjump-tables=no` + `-Zemit-stack-sizes`, for
/// expanding the Zeppelin reset image to 3 MiB, for stage `-Zplt=yes`
/// with compact soft `sha1`/`sha2`, for moving `smm.bin` to FFS without
/// per-board `FSTART_SMM_IMAGE`/`FSTART_MP_MAX_CPUS` unit env, for
/// Zeppelin's NVRAM reservation, and for separating `.data` VMA/LMA in the
/// AMD PSP reset image.)
#[test]
fn zeppelin_units_are_pinned() {
    let units = |payload: &str| {
        units_hash(
            &resolve::<Mj11>(BuildSelection {
                payload: Some(payload.into()),
                ..Default::default()
            })
            .unwrap(),
        )
    };
    assert_eq!(
        ["halt", "linux", "uefi"].map(units),
        [
            "5c051e045e193283d4964e43443c506d11022cb272ecedc8a77cce3118cc55ee",
            "2e823c086cf2be417ab2d61d0b562d0d100ef54d81eae87207bc88ffa4571140",
            "fa745ef4359ab91ee2f888de84bdb9232b3f995f965c04a90f8c96e0ccb824d8",
        ]
    );
}

#[test]
fn zeppelin_packs_a_two_level_native_image() {
    let mut selection = BuildSelection {
        payload: Some("linux".into()),
        options: [("blobs".into(), nested_blobs("test-board"))].into(),
        ..Default::default()
    };
    selection.manifests.board = serde_json::json!({
        "board": "test-board",
        "amd": { "soc": "zeppelin", "apcb": { "entries": [
            { "type": 0x60, "level": 2, "file": "board/apcb.bin" },
        ]}},
    });
    selection.manifests.platform = serde_json::json!({ "amd": { "zeppelin": {
        "bios-directory": "Family17hModel00", "levels": 2,
        "efs-offset": 0x2_0000, "partition-end": 0x29_4000,
        "spi-read-mode": 7, "spi-speed": 1,
        "psp": [
            { "type": 0, "level": 1, "file": "psp/key.bin" },
            { "type": 0x0b, "level": 2, "value": 1 },
            { "type": 0x22, "level": 2, "erased": 0x1000 },
        ],
        "bios": [{ "type": 0x63, "level": 2, "erased": 0x2_0000 }],
        "microcode": [{ "equivalence-id": 0x8012, "file": "ucode.bin" }],
    }}});
    let plan = resolve::<Mj11>(selection.clone()).unwrap();
    let image = amd(&plan);
    let Firmware::Packed {
        files,
        reset_offset,
    } = &image.firmware;
    assert_eq!(*reset_offset, Some(0xd0_0000));
    assert!(files.two_level && image.psp.compress_reset);
    assert_eq!((files.spi_read_mode, files.spi_speed), (Some(7), Some(1)));
    assert_eq!(files.fixed.len(), 3);
    assert_eq!(
        files.bios[0].level,
        fstart_image_build::amd::levels::Level::Two
    );
    let ffs = image.ffs.as_ref().unwrap();
    assert_eq!(
        (ffs.offset, ffs.size, image.reset_size),
        (0x29_4000, 0xcc_0000 - 0x29_4000, 0x30_0000)
    );
    assert_eq!(
        image.nvram,
        Some(fstart_image_build::amd::FlashRegion {
            offset: 0xcc_0000,
            size: 0x4_0000,
        })
    );
    assert!(
        matches!(&plan.ffs_assembly().unwrap().microcode, Some(MicrocodeConfig::Amd(m)) if m.files.len() == 1)
    );
    // A vendor image is no option: it only donates blobs.
    let mut vendor = selection;
    vendor.options.remove("blobs");
    vendor.set_option("image-config", "vendor.rom");
    assert!(resolve::<Mj11>(vendor).is_err());
}

#[test]
fn zeppelin_ab_plan_emits_ro_rw_and_update_contract() {
    struct Mj11Ab;
    impl Board for Mj11Ab {
        const NAME: &'static str = "mj11-ab";
        const SOCS: &'static [SocId] = &[SocId::Zeppelin];
        const MAX_CPUS: u16 = 32;
        fn acpi_board() -> crate::acpi::Board {
            crate::acpi::Board::default()
        }
        const AB_UPDATE: Option<crate::board::AbUpdateConfig> =
            Some(crate::board::AbUpdateConfig {
                image_family: "gigabyte-mj11-ec1",
                firmware_guid: [0x11; 16],
                lowest_supported_version: 1,
                capsule_trust_certs: &[],
                tpm_floor: crate::board::AbTpmFloorPolicy::Disabled,
                fail_trial_before_confirm: false,
            });
    }

    let mut selection = BuildSelection {
        payload: Some("uefi".into()),
        options: [
            ("ab".into(), "true".into()),
            ("blobs".into(), nested_blobs("mj11")),
            ("dev-keys".into(), "true".into()),
        ]
        .into(),
        ..Default::default()
    };
    selection.manifests.board = serde_json::json!({
        "board": "mj11",
        "amd": { "soc": "zeppelin", "apcb": { "entries": [
            { "type": 0x60, "level": 2, "file": "board/apcb.bin" },
        ]}},
    });
    selection.manifests.platform = serde_json::json!({ "amd": { "zeppelin": {
        "bios-directory": "Family17hModel00", "levels": 2,
        "efs-offset": 0x2_0000, "partition-end": 0x29_4000,
        "spi-read-mode": 7, "spi-speed": 1,
        "psp": [
            { "type": 0, "level": 1, "file": "psp/key.bin" },
            { "type": 0x0b, "level": 2, "value": 1 },
        ],
        "bios": [{ "type": 0x63, "level": 2, "erased": 0x2_0000 }],
    }}});

    let plan = resolve::<Mj11Ab>(selection).unwrap();
    assert_eq!(plan.stages, ["ro", "stage"]);
    let update = plan.update.as_ref().unwrap();
    assert!(update.ab);
    assert!(update.capsule_trust_provisioned);
    assert_eq!(update.slot_size, crate::ab::ZEPPELIN_AB_SLOT_SIZE);

    let ro = plan.units.iter().find(|u| u.name == "ro").unwrap();
    let UnitOutput::Executable {
        load_address: ro_addr,
        flat_capacity: ro_cap,
        ..
    } = ro.output
    else {
        unreachable!()
    };
    assert_eq!(ro_addr, crate::ab::ZEPPELIN_AB_RO_DRAM_BASE);
    assert_eq!(ro_cap, u64::from(crate::ab::AB_RO_SIZE));

    let rw = plan.units.iter().find(|u| u.name == "stage").unwrap();
    assert!(rw.features.contains(&"bundle".to_string()));
    assert!(rw.board_features.contains(&"dev-keys".to_string()));
    let UnitOutput::Executable {
        load_address: rw_addr,
        flat_capacity: rw_cap,
        ..
    } = rw.output
    else {
        unreachable!()
    };
    assert_eq!(rw_addr, crate::ab::ZEPPELIN_AB_RW_IMAGE_BASE);
    assert_eq!(rw_cap, crate::ab::AB_RW_IMAGE_SIZE);

    let image = amd(&plan);
    assert_eq!(image.stage_unit, "ro");
    assert_eq!(image.reset_destination, crate::ab::ZEPPELIN_AB_RO_DRAM_BASE);
    assert_eq!(image.reset_size, crate::ab::AB_RO_SIZE);
    assert_eq!(image.ab, Some(crate::ab::host::zeppelin_slot_layout()));
    let ffs = image.ffs.as_ref().unwrap();
    assert_eq!(ffs.offset, crate::ab::ZEPPELIN_AB_SLOT_A_OFFSET);
    assert_eq!(ffs.size, crate::ab::ZEPPELIN_AB_SLOT_SIZE);
}
