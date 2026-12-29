// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use crate::amd::{Blob, SingleLevelImage};
use fstart_amdfw_format::efs::BiosDirectorySlot;

/// `[package.metadata.fstart]` of a workspace Cargo.toml.
fn fstart_table(manifest: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(manifest);
    let text = std::fs::read_to_string(&path).unwrap();
    let value: toml::Value = toml::from_str(&text).unwrap();
    serde_json::to_value(&value["package"]["metadata"]["fstart"]).unwrap()
}

#[test]
fn picasso_and_vilboz_tables_resolve_in_a_blob_directory() {
    let soc: SocBlobs = serde_json::from_value(
        fstart_table("../platform-amd/Cargo.toml")["amd"]["picasso"].clone(),
    )
    .unwrap();
    let board_table = fstart_table("../../boards/google/zork/Cargo.toml");
    let board: BoardBlobs = serde_json::from_value(board_table["amd"].clone()).unwrap();
    assert_eq!(board.soc, "picasso");
    let name = board_table["board"].as_str().unwrap();
    let resolved = resolve(&soc, &board, name, Path::new("/blobs"), 0x100_0000).unwrap();
    let files = &resolved.files;
    assert_eq!(
        (files.efs_offset, files.partition_end),
        (0xe2_0000, 0x100_0000)
    );
    assert_eq!(
        files.psp[1].path,
        "/blobs/picasso/PSP/PspBootLoader_prod_RV.sbin"
    );
    // 8 PMU files, then every APCB instance with its backup.
    assert_eq!(files.bios.len(), 8 + 2 * 13);
    assert_eq!(files.bios[8].key, Key::new(bios::APCB, 0, 0));
    assert_eq!(files.bios[9].path, "/blobs/google-vilboz/apcb/0.bin");
    assert_eq!(resolved.files.microcode.len(), 3);
    assert_eq!(files.assets[1].name.as_str(), "pci1002,15dd.rom");
    assert!(files.psp_app);
    let mut escaping = soc.clone();
    escaping.psp[0].file = Some("../outside.bin".into());
    assert!(resolve(&escaping, &board, name, Path::new("/blobs"), 0x100_0000).is_err());
}

#[test]
fn zeppelin_and_mj11_tables_resolve_to_a_two_level_partition() {
    let soc: SocBlobs = serde_json::from_value(
        fstart_table("../platform-amd/Cargo.toml")["amd"]["zeppelin"].clone(),
    )
    .unwrap();
    let board_table = fstart_table("../../boards/gigabyte/mj11/Cargo.toml");
    let board: BoardBlobs = serde_json::from_value(board_table["amd"].clone()).unwrap();
    assert_eq!(board.soc, "zeppelin");
    let resolved = resolve(&soc, &board, "mj11", Path::new("/blobs"), 0x100_0000).unwrap();
    let files = &resolved.files;
    assert!(files.two_level);
    assert_eq!(
        (files.efs_offset, files.partition_end),
        (0x2_0000, 0x29_4000)
    );
    // The soft fuse and the PSP and BIOS NV areas.
    assert_eq!(files.fixed.len(), 5);
    assert_eq!(files.psp.len(), 19);
    // RTM key and 8 PMU files, then the board's four APCB entries.
    assert_eq!(files.bios.len(), 9 + 4);
    assert_eq!(files.bios[9].path, "/blobs/mj11/apcb-recovery.bin");
    assert_eq!(resolved.files.microcode.len(), 4);
    let mut levelled = soc.clone();
    levelled.levels = 1;
    assert!(resolve(&levelled, &board, "mj11", Path::new("/blobs"), 0x100_0000).is_err());
    let mut ambiguous = soc;
    ambiguous.psp[0].erased = Some(0x1000);
    assert!(resolve(&ambiguous, &board, "mj11", Path::new("/blobs"), 0x100_0000).is_err());
}

#[test]
fn sp3_generation_and_board_tables_resolve() {
    let platform = fstart_table("../platform-amd/Cargo.toml");
    for (board, generations) in [
        ("../../boards/tyan/s8030/Cargo.toml", &["milan", "rome"][..]),
        ("../../boards/amd/ethanolx/Cargo.toml", &["milan"][..]),
    ] {
        let boards = board_tables(&fstart_table(board)["amd"]).unwrap();
        assert_eq!(
            boards.iter().map(|b| b.soc.as_str()).collect::<Vec<_>>(),
            generations
        );
        for board in &boards {
            let soc: SocBlobs =
                serde_json::from_value(platform["amd"][&board.soc].clone()).unwrap();
            let resolved = resolve(&soc, board, "b", Path::new("/blobs"), 0x100_0000).unwrap();
            assert!(resolved.files.two_level);
            assert_eq!(resolved.files.partition_end, 0x60_0000);
            assert!(soc.apob_destination.is_some());
            // The board's five APCB files.
            let apcbs = resolved
                .files
                .bios
                .iter()
                .filter(|f| matches!(f.key.kind, bios::APCB | bios::APCB_BACKUP))
                .count();
            assert_eq!(apcbs, 5);
        }
    }
    let naples: SocBlobs = serde_json::from_value(platform["amd"]["naples"].clone()).unwrap();
    assert_eq!(naples.microcode.len(), 2);
    // A board table naming another SoC than its key.
    let mut table = fstart_table("../../boards/tyan/s8030/Cargo.toml")["amd"].clone();
    table["rome"]["soc"] = "milan".into();
    assert!(board_tables(&table).is_err());
}

/// A vendor image with directories, a microcode patch and a video BIOS
/// outside them.
fn vendor_image() -> Vec<u8> {
    let packed = SingleLevelImage {
        bios_directory: BiosDirectorySlot::Family17hModel10,
        flash_size: 0x100_0000,
        efs_offset: 0xe2_0000,
        partition_end: 0x100_0000,
        spi_read_mode: 4,
        spi_speed: 0,
        micron: false,
        soft_fuse: 0x3000_0000,
        psp: vec![Blob {
            key: Key::new(1, 0, 0),
            bytes: vec![0x11; 0x400],
        }],
        bios: vec![
            Blob {
                key: Key::new(0x64, 1, 4),
                bytes: vec![0x22; 0x300],
            },
            Blob {
                key: Key::new(bios::APCB, 0, 0),
                bytes: vec![0x33; 0x100],
            },
            Blob {
                key: Key::new(bios::APCB, 0, 1),
                bytes: vec![0x44; 0x100],
            },
        ],
        reset_image: vec![0x55; 0x1_0000],
        reset_slot: None,
        reset_destination: 0x300_0000,
        apob_destination: 0x200_1000,
        shared_memory: None,
        apob_nv: None,
        psp_nv: None,
    }
    .pack()
    .unwrap();
    let mut image = vec![0xff; 0x100_0000];
    image[packed.offset as usize..][..packed.bytes.len()].copy_from_slice(&packed.bytes);
    // A microcode patch for 0x8201, twice (identical), and an older one.
    let patch = |id: u32| {
        let mut p = vec![0u8; 0xc80];
        p[4..8].copy_from_slice(&id.to_le_bytes());
        p[0x18..0x1a].copy_from_slice(&0x8201u16.to_le_bytes());
        p[0x20] = 0x5a;
        p
    };
    image[0x10_0040..][..0xc80].copy_from_slice(&patch(0x0820_0105));
    image[0x20_0040..][..0xc80].copy_from_slice(&patch(0x0820_0105));
    image[0x30_0000..][..0xc80].copy_from_slice(&patch(0x0820_0100));
    // A 1-block video BIOS for 1002:15dd.
    let mut rom = vec![0u8; 512];
    rom[..3].copy_from_slice(&[0x55, 0xaa, 1]);
    rom[0x18..0x1a].copy_from_slice(&0x40u16.to_le_bytes());
    rom[0x40..0x44].copy_from_slice(b"PCIR");
    rom[0x44..0x48].copy_from_slice(&[0x02, 0x10, 0xdd, 0x15]);
    let sum = rom.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    rom[511] = sum.wrapping_neg();
    image[0x40_0080..][..512].copy_from_slice(&rom);
    image
}

/// The tables of the SoC [`vendor_image`] is for, and of its board.
fn vendor_tables() -> (SocBlobs, BoardBlobs) {
    let file = |kind, subprogram, instance, file: &str| DirectoryFile {
        kind,
        subprogram,
        instance,
        file: Some(file.into()),
        ..Default::default()
    };
    let soc = SocBlobs {
        bios_directory: BiosDirectorySlot::Family17hModel10.into(),
        levels: 1,
        generation_mask: None,
        psp_id: None,
        generation_word: None,
        efs_offset: 0xe2_0000,
        partition_end: 0x100_0000,
        spi_read_mode: Some(4),
        spi_speed: Some(0),
        micron: false,
        soft_fuse: Some(0x3000_0000),
        apob_destination: None,
        psp: vec![file(1, 0, 0, "psp/boot.bin"), file(2, 0, 0, "psp/os.bin")],
        bios: vec![file(0x64, 1, 4, "bios/pmu.bin")],
        microcode: vec![MicrocodeFile {
            equivalence_id: 0x8201,
            file: "ucode/rv2.bin".into(),
        }],
        vendor_image: None,
        vbios: vec![VbiosFile {
            vendor: 0x1002,
            image_device: None,
            device: 0x15dd,
            file: "vbios/rv2.bin".into(),
        }],
    };
    let board = BoardBlobs {
        soc: "picasso".into(),
        donor_half: None,
        donor_sha256: None,
        firmware: None,
        psp_app: true,
        apcb: BoardApcb::Files { instances: 2 },
        apob_destination: None,
        efs_espi: None,
        apcb_tokens: vec![],
        apcb_v2_params: vec![],
        cxl_regions: vec![],
    };
    (soc, board)
}

#[test]
fn extracts_directory_files_microcode_and_vbios_from_a_vendor_image() {
    let image = vendor_image();
    let (soc, board) = vendor_tables();
    let (found, missing) = extract(&soc, &board, "board", &image).unwrap();
    assert_eq!(missing, ["psp/os.bin"]);
    let get = |name: &str| found.iter().find(|f| f.file == name).unwrap();
    assert_eq!(get("psp/boot.bin").bytes, [0x11; 0x400]);
    assert_eq!(get("bios/pmu.bin").bytes, [0x22; 0x300]);
    assert_eq!(get("board/apcb/1.bin").bytes[0], 0x44);
    // The newest patch, whichever copy.
    let patch = &get("ucode/rv2.bin");
    assert_eq!(patch.bytes[4..8], 0x0820_0105u32.to_le_bytes());
    assert_eq!(patch.origin, "flash offset 0x100040");
    assert_eq!(get("vbios/rv2.bin").origin, "flash offset 0x400080");
    assert_eq!(get("vbios/rv2.bin").bytes.len(), 512);
}

/// The plan names every file in [`crate::files::BLOBS_DIR`], wherever the
/// blob directory is: each table's microcode and video BIOS fits the FFS
/// configuration's fixed-size path there.
#[test]
fn every_tables_files_fit_the_ffs_paths_in_the_plans_blob_directory() {
    let platform = fstart_table("../platform-amd/Cargo.toml");
    let tables = platform["amd"].as_object().unwrap();
    assert!(tables.contains_key("siena"));
    for (name, table) in tables {
        let soc: SocBlobs = serde_json::from_value(table.clone()).unwrap();
        let path = |file: &str| format!("{}/{file}", crate::files::BLOBS_DIR);
        for m in &soc.microcode {
            let path = path(&m.file);
            assert!(
                heapless::String::<128>::try_from(path.as_str()).is_ok(),
                "{name}: {path}"
            );
        }
        for v in &soc.vbios {
            let path = path(&v.file);
            assert!(
                heapless::String::<256>::try_from(path.as_str()).is_ok(),
                "{name}: {path}"
            );
        }
    }
}

#[test]
fn a_vendor_zip_donates_as_its_flash_image() {
    let (soc, board) = vendor_tables();
    let board_table = serde_json::json!({
        "board": "board",
        "amd": serde_json::to_value(&board).unwrap(),
    });
    let platform_table = serde_json::json!({
        "amd": { "picasso": serde_json::to_value(&soc).unwrap() },
    });
    let image = vendor_image();
    let raw = crate::donor::extract(&board_table, &platform_table, &image, true).unwrap();
    assert_eq!(raw.member, None);
    assert_eq!(raw.found.len(), 6);
    // The vendor's update: its flash tool, a capsule and an image of no
    // SoC of the board besides the ROM.
    let other = vec![0xff; image.len()];
    let zip = crate::donor::tests::zip(&[
        ("flash.nsh", b"AfuEfix64.efi BIOS.ROM /p /b /n"),
        ("BIOS.CAP", &image),
        ("old/BIOS.bin", &other),
        ("BIOS.ROM", &image),
    ]);
    let donated = crate::donor::extract(&board_table, &platform_table, &zip, true).unwrap();
    assert_eq!(donated.member.as_deref(), Some("BIOS.ROM"));
    assert_eq!(
        Donated {
            member: None,
            ..donated
        },
        raw
    );
    // Without it, the ZIP has no image for the board.
    let zip = crate::donor::tests::zip(&[("old/BIOS.bin", &other)]);
    let error = crate::donor::extract(&board_table, &platform_table, &zip, true).unwrap_err();
    assert!(
        error.contains("no ROM/bin/fd image with firmware"),
        "{error}"
    );
}

#[test]
fn an_image_with_a_corrupt_directory_has_no_firmware() {
    let (soc, board) = vendor_tables();
    let tables = [(soc, board)];
    let image = vendor_image();
    assert!(has_firmware(&tables, &image));
    for cookie in [b"$BHD", b"$PSP"] {
        let mut corrupt = image.clone();
        let at = (0..corrupt.len() - 4)
            .find(|&at| corrupt[at..at + 4] == *cookie)
            .unwrap();
        corrupt[at] = 0;
        // The EFS still names it.
        assert!(donor_image(&corrupt, &tables[0].0).is_some());
        assert!(!has_firmware(&tables, &corrupt));
    }
}

#[test]
fn a_corrupt_copy_does_not_make_a_vendor_zip_ambiguous() {
    let (soc, board) = vendor_tables();
    let board_table = serde_json::json!({
        "board": "board",
        "amd": serde_json::to_value(&board).unwrap(),
    });
    let platform_table = serde_json::json!({
        "amd": { "picasso": serde_json::to_value(&soc).unwrap() },
    });
    let image = vendor_image();
    let mut corrupt = image.clone();
    let at = (0..corrupt.len() - 4)
        .find(|&at| corrupt[at..at + 4] == *b"$BHD")
        .unwrap();
    corrupt[at] = 0;
    let zip = crate::donor::tests::zip(&[("damaged.bin", &corrupt), ("BIOS.ROM", &image)]);
    let donated = crate::donor::extract(&board_table, &platform_table, &zip, true).unwrap();
    assert_eq!(donated.member.as_deref(), Some("BIOS.ROM"));
}

#[test]
fn entries_share_a_file_only_with_the_same_bytes() {
    let image = vendor_image();
    let file = |kind, subprogram, instance, file: &str| DirectoryFile {
        kind,
        subprogram,
        instance,
        file: Some(file.into()),
        ..Default::default()
    };
    let soc = |psp: Vec<DirectoryFile>, bios: Vec<DirectoryFile>| SocBlobs {
        bios_directory: BiosDirectorySlot::Family17hModel10.into(),
        levels: 1,
        generation_mask: None,
        psp_id: None,
        generation_word: None,
        efs_offset: 0xe2_0000,
        partition_end: 0x100_0000,
        spi_read_mode: Some(4),
        spi_speed: Some(0),
        micron: false,
        soft_fuse: Some(0x3000_0000),
        apob_destination: None,
        psp,
        bios,
        microcode: vec![],
        vendor_image: None,
        vbios: vec![],
    };
    let board = BoardBlobs {
        soc: "picasso".into(),
        donor_half: None,
        donor_sha256: None,
        firmware: None,
        psp_app: false,
        apcb: BoardApcb::Files { instances: 0 },
        apob_destination: None,
        efs_espi: None,
        apcb_tokens: vec![],
        apcb_v2_params: vec![],
        cxl_regions: vec![],
    };
    // The same entry twice: one file.
    let same = soc(vec![file(1, 0, 0, "a.bin"), file(1, 0, 0, "a.bin")], vec![]);
    let (found, _) = extract(&same, &board, "board", &image).unwrap();
    assert_eq!(found.len(), 1);
    // Different bytes for one file.
    let differ = soc(
        vec![file(1, 0, 0, "a.bin")],
        vec![file(0x64, 1, 4, "a.bin")],
    );
    let error = extract(&differ, &board, "board", &image).unwrap_err();
    assert!(error.starts_with("a.bin: "), "{error}");
}

/// A 16 MiB half with an EFS at 0x20000: `generation`, BIOS directory
/// pointer `bios` in `slot`.
fn efs_half(generation: u32, slot: BiosDirectorySlot, bios: u32) -> Vec<u8> {
    use fstart_amdfw_format::efs::Efs;
    use zerocopy::IntoBytes;
    let mut efs = Efs::erased();
    efs.generation.set(generation);
    efs.bios_directory_mut(slot).set(bios);
    let mut half = vec![0xff; fstart_amdfw_format::HALF_SIZE];
    half[0x20000..0x20060].copy_from_slice(efs.as_bytes());
    half
}

#[test]
fn donor_halves_by_generation() {
    use BiosDirectorySlot::{Family17hModel30, Family19h};
    let soc = |slot: BiosDirectorySlot| SocBlobs {
        bios_directory: slot.into(),
        ..serde_json::from_value(fstart_table("../platform-amd/Cargo.toml")["amd"]["rome"].clone())
            .unwrap()
    };
    let (rome, milan) = (soc(Family17hModel30), soc(Family19h));
    // Milan's EFS also names a Rome BIOS directory and its generation
    // word satisfies Rome's boot ROM: Rome takes its own half regardless
    // of the order.
    let rome_half = efs_half(0xffff_fffe, Family17hModel30, 0x40000);
    let mut milan_half = efs_half(0xffff_fffc, Family19h, 0x50000);
    milan_half[0x20000 + 0x20..0x20000 + 0x24].copy_from_slice(&0x60000u32.to_le_bytes());
    for rom in [
        [milan_half.clone(), rome_half.clone()].concat(),
        [rome_half.clone(), milan_half.clone()].concat(),
    ] {
        assert_eq!(donor_image(&rom, &rome).unwrap()[0x20024], 0xfe);
        assert_eq!(donor_image(&rom, &milan).unwrap()[0x20024], 0xfc);
    }
    // A single noncanonical half the boot ROM takes is the donor.
    let rome_only = efs_half(0x7fff_fffe, Family17hModel30, 0x40000);
    assert!(donor_image(&rome_only, &rome).is_some());
    // No BIOS directory for the SoC, or a generation it can't boot.
    assert!(donor_image(&rome_half, &milan).is_none());
    assert!(donor_image(&efs_half(0xffff_ffff, Family17hModel30, 0x40000), &rome).is_none());
}

#[test]
fn a_soc_the_donor_lacks_is_absent() {
    let board = fstart_table("../../boards/tyan/s8030/Cargo.toml");
    let platform = fstart_table("../platform-amd/Cargo.toml");
    // A donor of none of them.
    let none = vec![0xff; fstart_amdfw_format::HALF_SIZE];
    let error = crate::donor::extract(&board, &platform, &none, false).unwrap_err();
    assert!(error.contains("none of the board's SoCs"), "{error}");
    // Each SoC the donor lacks is listed, not an error of its own.
    let donated = crate::donor::extract(&board, &platform, &none, true).unwrap();
    assert_eq!(donated.board, "tyan-s8030");
    assert_eq!(donated.absent, ["milan", "rome"]);
}

#[test]
fn s4056_donor_never_falls_back_to_the_other_family19h_half() {
    let board = fstart_table("../../boards/msi/s4056/Cargo.toml");
    let tables = tables(&board, &serde_json::Value::Null).unwrap();
    let [(genoa, genoa_board), (turin, turin_board)] = tables.as_slice() else {
        panic!("two inventories")
    };
    // Both take their BIOS directory from the Family 19h slot.
    let slot = BiosDirectorySlot::Family19h;
    assert_eq!(
        (genoa.bios_directory, turin.bios_directory),
        (slot.into(), slot.into())
    );
    let lower = efs_half(genoa.generation_word.unwrap(), slot, 0x2f1000);
    let upper = efs_half(turin.generation_word.unwrap(), slot, 0x2f2000);
    let rom = [&lower[..], &upper[..]].concat();
    // Synthetic bytes don't match the production pins.
    assert!(board_donor(&rom, genoa, genoa_board).is_none());
    let mut g = genoa_board.clone();
    g.donor_sha256 = Some(
        fstart_crypto::digest::hash_sha256(&lower)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    );
    let mut t = turin_board.clone();
    t.donor_sha256 = None;
    assert!(board_donor(&rom, genoa, &g).is_some());
    assert!(board_donor(&rom, turin, &t).is_some());
    let swapped = [&upper[..], &lower[..]].concat();
    assert!(board_donor(&swapped, genoa, &g).is_none());
    assert!(board_donor(&swapped, turin, &t).is_none());
    assert!(board_donor(&upper, turin, &t).is_none());
    let mut damaged = rom;
    damaged[0x21000] ^= 1;
    assert!(board_donor(&damaged, genoa, &g).is_none());
}
