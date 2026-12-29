// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use crate::host::{SMM_STACK_SIZE, SMM_UNIT, STAGE_FEATURE};
use crate::sp3::layout::{LAYOUT, RESET};
use fstart_amdfw_format::BiosSource;
use fstart_core::board::MicrocodeConfig;
use fstart_core::layout::RegionKind;
use fstart_core::{FirmwareImagePolicy, StageLayout};
use fstart_image_build::amd::assembly::{AmdAssembly, Firmware};
use fstart_image_build::amd::halves;
use fstart_image_build::build_plan::{CargoTarget, ImageOperation, UnitOutput};

use fstart_image_build::build_plan::BuildPlan;
use fstart_image_build::plan::BuildSelection;

struct RomeMilanBoard;
impl Board for RomeMilanBoard {
    const NAME: &'static str = "rome-milan-board";
    const SOCS: &'static [SocId] = &[SocId::Rome, SocId::Milan];
    const MAX_CPUS: u16 = 256;
    fn acpi_board() -> crate::acpi::Board {
        crate::acpi::Board::default()
    }
}

/// The selection packing the board's tables from a blob directory
/// with the PSP firmware of the generations in `present`.
fn packed_selection(name: &str, present: &[&str]) -> BuildSelection {
    let dir = std::env::temp_dir().join(std::format!("fstart-sp3-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for soc in present {
        std::fs::create_dir_all(dir.join(soc)).unwrap();
        std::fs::write(dir.join(soc).join("boot.bin"), [0u8; 16]).unwrap();
    }
    let mut selection = BuildSelection {
        options: [("blobs".into(), dir.to_str().unwrap().into())].into(),
        ..Default::default()
    };
    let apcb = |soc: &str| {
        serde_json::json!({ "apcb": { "entries": [
            { "type": 0x68, "file": format!("b/{soc}/apcb.bin") },
        ]}})
    };
    selection.manifests.board = serde_json::json!({
        "board": "b",
        "amd": { "milan": apcb("milan"), "rome": apcb("rome") },
    });
    let soc = |name: &str, slot: &str| {
        serde_json::json!({
            "bios-directory": slot, "levels": 2,
            "efs-offset": 0x2_0000, "partition-end": 0x60_0000,
            "apob-destination": 0x3000_0000,
            "psp": [{ "type": 1, "file": format!("{name}/boot.bin") }],
            "bios": [],
            "microcode": [{ "equivalence-id": 0x8310, "file": format!("{name}/ucode.bin") }],
        })
    };
    selection.manifests.platform = serde_json::json!({ "amd": {
        "rome": soc("rome", "Family17hModel30"),
        "milan": soc("milan", "Family19h"),
    }});
    selection
}

const ROME: BiosDirectorySlot = BiosDirectorySlot::Family17hModel30;
const MILAN: BiosDirectorySlot = BiosDirectorySlot::Family19h;

fn generations(plan: &BuildPlan) -> std::vec::Vec<BiosSource> {
    sp3(plan).iter().map(|half| half.bios_directory).collect()
}

/// The plan of `B` with the selection's options parsed as the plan
/// runner parses them.
fn resolve<B: Board>(selection: &BuildSelection) -> Result<BuildPlan, std::string::String> {
    let options = selection.options().map_err(|e| e.to_string())?;
    crate::host::resolve_board::<B>(selection, &options).map_err(|e| e.to_string())
}

fn sp3(plan: &BuildPlan) -> &[AmdAssembly] {
    plan.images
        .iter()
        .find_map(|step| match &step.operation {
            ImageOperation::AmdEfs(halves) => Some(halves.as_slice()),
            _ => None,
        })
        .expect("no AMD flash assembly")
}

#[test]
fn plan_has_one_reset_unit_for_every_board_generation() {
    let plan = resolve::<RomeMilanBoard>(&BuildSelection::default()).unwrap();
    assert_eq!(plan.stages, [STAGE_UNIT]);
    let unit = plan.unit(STAGE_UNIT).unwrap();
    assert_eq!(unit.features, [STAGE_FEATURE]);
    assert!(unit.environment_values.is_empty());
    let UnitOutput::Executable {
        expectations,
        load_address,
        flat_capacity,
    } = &unit.output
    else {
        panic!("not executable")
    };
    assert_eq!((*load_address, *flat_capacity), (0x75d0_0000, 0x30_0000));
    assert_eq!(expectations.entry, Some(0x75ff_fff0));
    let script = unit.linker_script.as_deref().unwrap();
    for needle in [
        "ORIGIN = 0x75d00000, LENGTH = 0x300000",
        ".amd.entry16 (0x76000000 - 0x1000)",
        "ORIGIN = 0x75000000, LENGTH = 0x101000",
        "_fstart_layout_start = .;",
        "QUAD(0x400000)",
        "the common 0x300000 image",
    ] {
        assert!(script.contains(needle), "{needle}");
    }
    struct Nothing;
    impl Board for Nothing {
        const NAME: &'static str = "nothing";
        const SOCS: &'static [SocId] = &[];
        const MAX_CPUS: u16 = 1;
        fn acpi_board() -> crate::acpi::Board {
            crate::acpi::Board::default()
        }
    }
    assert!(resolve::<Nothing>(&BuildSelection::default()).is_err());
}

#[test]
fn packs_one_half_per_generation_the_blobs_have() {
    let selection = packed_selection("both", &["rome", "milan"]);
    let plan = resolve::<RomeMilanBoard>(&selection).unwrap();
    assert_eq!(generations(&plan), [ROME.into(), MILAN.into()]);
    let Firmware::Packed { files, .. } = &sp3(&plan)[1].firmware else {
        panic!("not packed")
    };
    assert_eq!(files.bios[0].path.rsplit('/').next(), Some("apcb.bin"));
    let Some(MicrocodeConfig::Amd(microcode)) = &plan.ffs_assembly().unwrap().microcode else {
        panic!("no microcode")
    };
    assert_eq!(microcode.files.len(), 2);
    // A Rome-only donor makes a Rome-only image, with Rome's microcode.
    let rome = packed_selection("rome", &["rome"]);
    let mut plan = resolve::<RomeMilanBoard>(&rome).unwrap();
    assert_eq!(generations(&plan), [ROME.into(), MILAN.into()]);
    // The image steps find the plan's blob directory at the host's.
    let in_dir = |selection: &BuildSelection| {
        let blobs = Some(selection.options["blobs"].as_str().into());
        move |path: &str| {
            use fstart_image_build::files::{Files, HostFiles};
            HostFiles {
                blobs: blobs.clone(),
            }
            .named_exists(std::path::Path::new("/"), std::path::Path::new(path))
        }
    };
    halves::keep_present(&mut plan, &in_dir(&rome)).unwrap();
    assert_eq!(generations(&plan), [ROME.into()]);
    let Some(MicrocodeConfig::Amd(microcode)) = &plan.ffs_assembly().unwrap().microcode else {
        panic!("no microcode")
    };
    assert!(microcode.files.iter().all(|file| file.contains("rome")));
    let none = packed_selection("none", &[]);
    let mut plan = resolve::<RomeMilanBoard>(&none).unwrap();
    assert!(halves::keep_present(&mut plan, &in_dir(&none)).is_err());
    // Every listed generation needs a board table.
    let mut no_milan_table = selection;
    no_milan_table.manifests.board["amd"]
        .as_object_mut()
        .unwrap()
        .remove("milan");
    assert!(resolve::<RomeMilanBoard>(&no_milan_table).is_err());
}

#[test]
fn the_options_store_is_the_flash_plans_settings_store() {
    use fstart_image_build::options::OptionStore;
    let plan = resolve::<RomeMilanBoard>(&packed_selection("store", &["rome"])).unwrap();
    for half in sp3(&plan) {
        let slot = half.nvram.unwrap();
        assert_eq!(
            plan.options.store,
            Some(OptionStore::Varstore {
                offset: slot.offset,
                size: slot.size,
            })
        );
        // It ends where the reset image starts.
        assert_eq!(slot.offset + slot.size, RESET.flash_offset);
    }
    assert_eq!(plan.options.options[0].key, "debug_level");
}

#[test]
fn smm_unit_feeds_its_image_to_the_reset_unit() {
    let plan = resolve::<RomeMilanBoard>(&BuildSelection::default()).unwrap();
    let order: std::vec::Vec<_> = plan
        .order()
        .unwrap()
        .iter()
        .map(|u| u.name.as_str())
        .collect();
    assert_eq!(order, [SMM_UNIT, STAGE_UNIT]);
    let smm = plan.unit(SMM_UNIT).unwrap();
    assert!(matches!(smm.cargo_target, CargoTarget::BoardLibrary));
    assert_eq!(smm.features, ["smm", "bundle-smm"]);
    assert!(smm.release_only && smm.rustflags.iter().any(|f| f == "-Cpanic=abort"));
    assert_eq!(smm.environment_values["FSTART_LOG_LEVEL"], "off");
    let UnitOutput::SmmImage {
        entry_count,
        stack_size,
        coreboot_module_args: false,
        coreboot_header: false,
    } = smm.output
    else {
        panic!("not a native SMM image")
    };
    // One entry stub per thread the MP code may bring up.
    assert_eq!((entry_count, stack_size), (256, SMM_STACK_SIZE));

    let reset = plan.unit(STAGE_UNIT).unwrap();
    assert!(reset.rustflags.contains(&"-Zplt=yes".into()));
    assert!(reset.rustflags.contains(&"sha2_backend=\"soft\"".into()));
    assert!(
        reset
            .rustflags
            .contains(&"sha2_backend_soft=\"compact\"".into())
    );
    assert!(reset.bindings.is_empty());
    assert!(reset.environment_values.is_empty());
    let smm_ffs = plan
        .ffs_assembly()
        .unwrap()
        .smm
        .as_ref()
        .expect("FFS packs the SMM image");
    assert_eq!(smm_ffs.unit, SMM_UNIT);
    let check = smm_ffs.amd_tseg_check.expect("AMD TSEG check configured");
    assert_eq!((check.tseg_size, check.max_cpus), (8_388_608, 256));
    // Only the stage unit is a stage.
    assert_eq!(plan.stages, [STAGE_UNIT]);
}

#[test]
fn every_half_has_the_stage_and_the_ffs() {
    let selection = packed_selection("window", &["rome", "milan"]);
    let plan = resolve::<RomeMilanBoard>(&selection).unwrap();
    // One stage and one FFS, which both halves carry at the same place.
    assert_eq!(plan.stages, [STAGE_UNIT]);
    for half in sp3(&plan) {
        assert_eq!(half.stage_unit, STAGE_UNIT);
        assert_eq!(half.reset_destination, 0x75d0_0000);
        let window = half.ffs.as_ref().unwrap();
        assert_eq!((window.offset, window.size), (0x60_0000, 0x6c_0000));
    }
    let config = plan.config("rome-milan-board").unwrap();
    assert_eq!(
        config.build.firmware_image,
        FirmwareImagePolicy::memory_mapped(0xff60_0000, 0x6c_0000)
    );
    let StageLayout::Monolithic(stage) = &config.stages else {
        panic!("not monolithic")
    };
    assert!(stage.external && stage.load_addr == 0x75d0_0000);
    assert!(config.payload.is_none() && plan.inputs.is_empty());
    // Without blobs, the units and the FFS but no flash image.
    let unpacked = resolve::<RomeMilanBoard>(&BuildSelection::default()).unwrap();
    assert!(unpacked.images.iter().all(|step| step.name == "ffs"));

    // Payloads and what is refused.
    let select = |payload: &str| BuildSelection {
        payload: Some(payload.into()),
        ..Default::default()
    };
    let linux = resolve::<RomeMilanBoard>(&BuildSelection {
        options: [("x86-linux-bootargs".into(), "console=ttyS0,115200".into())].into(),
        ..select("linux")
    })
    .unwrap();
    let unit = linux.unit(STAGE_UNIT).unwrap();
    assert_eq!(unit.features.last().unwrap(), "payload-linux");
    assert_eq!(linux.inputs[0].name, "kernel");
    let payload = linux.ffs_assembly().unwrap().payload.as_ref().unwrap();
    let fstart_core::PayloadKind::LinuxBoot(kernel) = &payload.kind else {
        panic!("expected Linux")
    };
    assert_eq!(kernel.bootargs.as_deref(), Some("console=ttyS0,115200"));
    let uefi = resolve::<RomeMilanBoard>(&select("uefi")).unwrap();
    assert_eq!(
        uefi.unit(STAGE_UNIT).unwrap().features.last().unwrap(),
        "payload-uefi"
    );
    let ui = resolve::<RomeMilanBoard>(&select("uefi-ui")).unwrap();
    assert_eq!(ui.payload, "uefi-ui");
    assert_eq!(
        ui.unit(STAGE_UNIT).unwrap().features.last().unwrap(),
        "payload-uefi-ui-core"
    );
    assert!(ui.ffs_assembly().unwrap().payload.is_some());
    assert!(ui.inputs.is_empty());
    // CrabEFI's full profile keeps Secure Boot in the settings store.
    assert!(uefi.options.secure_boot && ui.options.secure_boot);
    assert!(
        !resolve::<RomeMilanBoard>(&select("uefi-basic"))
            .unwrap()
            .options
            .secure_boot
    );
    assert!(!linux.options.secure_boot);
    assert!(resolve::<RomeMilanBoard>(&select("coreboot")).is_err());
    assert!(
        resolve::<RomeMilanBoard>(&BuildSelection {
            options: [("x86-linux-print-mtrrs".into(), "true".into())].into(),
            ..Default::default()
        })
        .is_err()
    );
    assert!(
        resolve::<RomeMilanBoard>(&BuildSelection {
            options: [("image-config".into(), "/tmp/dump.rom".into())].into(),
            ..Default::default()
        })
        .is_err()
    );
    // The plan round-trips through fbuild's JSON transport.
    let json = serde_json::to_string(&plan).unwrap();
    let back: BuildPlan = serde_json::from_str(&json).unwrap();
    back.order().unwrap();
    assert_eq!(generations(&back), generations(&plan));
}

#[test]
fn descriptor_decodes_with_the_layout_regions() {
    let bytes = LAYOUT.descriptor().unwrap();
    let layout = fstart_core::layout::Layout::parse(bytes.as_bytes()).unwrap();
    let find = |kind| layout.regions().find(|r| r.kind == kind).unwrap();
    assert_eq!(find(RegionKind::Image).base, 0x75d0_0000);
    assert_eq!(find(RegionKind::Firmware).base, 0xff60_0000);
    assert_eq!(find(RegionKind::Firmware).end(), Some(0xffcc_0000));
    assert_eq!(find(RegionKind::Flash).base, 0xff00_0000);
    assert_eq!(find(RegionKind::Stack).end(), Some(LAYOUT.stack.end()));
}

/// `layout=ro-a-b` splits the FFS window, and the FFS then has the stage that
/// RO starts from a slot. Without blobs there is no flash to split.
#[test]
fn a_slot_layout_splits_the_ffs_window() {
    let mut selection = packed_selection("slots", &["rome"]);
    selection.options.insert("layout".into(), "ro-a-b".into());
    let plan = resolve::<RomeMilanBoard>(&selection).unwrap();
    let half = &sp3(&plan)[0];
    let slots = half.slots.unwrap().to_slot_layout();
    let ro = half.ffs.as_ref().unwrap();
    slots.validate(ro.offset).unwrap();
    assert!(slots.is_ab() && ro.offset + ro.size == 0xcc_0000);
    assert_eq!(plan.ffs_assembly().unwrap().bootstrap.len(), 1);

    selection.options.remove("blobs");
    let plan = resolve::<RomeMilanBoard>(&selection).unwrap();
    assert!(plan.ffs_assembly().unwrap().bootstrap.is_empty());
}

/// The halves of a board whose APCBs place its SoCs apart have a stage each,
/// and one FFS window.
#[test]
fn placed_halves_have_a_stage_each() {
    use crate::sp5::Placement;
    struct GenoaTurinBoard;
    impl Board for GenoaTurinBoard {
        const NAME: &'static str = "genoa-turin-board";
        const SOCS: &'static [SocId] = &[SocId::Genoa, SocId::Turin];
        const PLACEMENTS: &'static [Placement] = &[Placement {
            soc: SocId::Genoa,
            apob: 0x75ba_0000,
            reset: 0x75ca_0000,
        }];
        const MAX_CPUS: u16 = 256;
        fn acpi_board() -> crate::acpi::Board {
            crate::acpi::Board::default()
        }
    }
    let plan = resolve::<GenoaTurinBoard>(&BuildSelection::default()).unwrap();
    assert_eq!(plan.stages, ["stage-genoa", "stage-turin"]);
    let base = |stage: &str| match plan.unit(stage).unwrap().output {
        UnitOutput::Executable { load_address, .. } => load_address,
        _ => panic!("not executable"),
    };
    assert_eq!(base("stage-genoa"), 0x75ca_0000);
    assert_eq!(base("stage-turin"), 0x75cc_0000);
}

#[test]
fn a_flash_has_no_third_half() {
    struct ThreeSocs;
    impl Board for ThreeSocs {
        const NAME: &'static str = "three-socs";
        const SOCS: &'static [SocId] = &[SocId::Naples, SocId::Rome, SocId::Milan];
        const MAX_CPUS: u16 = 256;
        fn acpi_board() -> crate::acpi::Board {
            crate::acpi::Board::default()
        }
    }
    let error = host::<ThreeSocs>().err().unwrap();
    assert!(error.contains("two halves"), "{error}");
}

#[test]
fn the_apob_is_between_the_stack_and_the_reset_image() {
    let placement = |apob| crate::sp5::Placement {
        apob,
        ..crate::turin::PLACEMENT
    };
    let stack_end = crate::turin::PLACEMENT.layout().stack.end();
    assert!(placement(stack_end).check());
    assert!(!placement(stack_end - 0x1000).check());
    assert!(!placement(crate::turin::PLACEMENT.reset).check());
}

/// The reset image ends the half after the FFS and the settings store.
#[test]
fn the_reset_image_ends_the_half() {
    struct Single<const SIENA: bool>;
    impl<const SIENA: bool> Board for Single<SIENA> {
        const NAME: &'static str = "single";
        const SOCS: &'static [SocId] = if SIENA {
            &[SocId::Siena]
        } else {
            &[SocId::Genoa]
        };
        const MAX_CPUS: u16 = 256;
        fn acpi_board() -> crate::acpi::Board {
            crate::acpi::Board::default()
        }
    }
    for host in [host::<Single<false>>(), host::<Single<true>>()] {
        let host = host.unwrap();
        let layout = *host.layout();
        let Image::Packed(halves) = &host.image else {
            panic!("packed halves")
        };
        let reset = u64::from(halves[0].source.reset_offset);
        assert_eq!(reset + layout.image.size, layout.flash.size);
        let ffs_end = layout.ffs.unwrap().end() - layout.flash.base;
        match host.option_store {
            Some(OptionStore::Varstore { offset, size }) => {
                assert_eq!((offset, size), (0xcc_0000, 0x4_0000));
                assert_eq!(ffs_end, u64::from(offset));
                assert_eq!(u64::from(offset + size), reset);
            }
            None => assert_eq!(ffs_end, reset),
            other => panic!("unexpected settings store: {other:?}"),
        }
    }
}
