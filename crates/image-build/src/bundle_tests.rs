use super::*;
use fstart_core::Platform;

fn fixture() -> Bundle {
    let files = MemoryFiles::default();
    files
        .write(Path::new("/units/stage/stage.bin"), &[0; 4096])
        .unwrap();
    Bundle {
        manifest: Manifest {
            format_version: VERSION,
            board: "test-board".into(),
            payload: "halt".into(),
            revision: "test".into(),
            board_dir: "/workspace/boards/test/board".into(),
            plan: BuildPlan {
                slots: None,
                payload: "halt".into(),
                platform: Platform::X86_64,
                units: vec![],
                stages: vec!["stage".into()],
                images: vec![],
                inputs: vec![],
                run: None,
                options: Default::default(),
            },
            stages: vec![StageBinary {
                name: "stage".into(),
                path: "/units/stage/stage.elf".into(),
                run_path: "/units/stage/stage.bin".into(),
                load_addr: 0,
            }],
            smm_images: BTreeMap::new(),
            inputs: vec![],
            packed_donor: None,
            bundled_payload: None,
            files: BTreeMap::new(),
        },
        files,
    }
}

fn rewrite(bytes: &[u8], name: &str, replacement: &[u8]) -> Vec<u8> {
    let mut source = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..source.len() {
        let mut file = source.by_index(index).unwrap();
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).unwrap();
        let member = file.name().unwrap().into_owned();
        target
            .start_file(&member, zip::write::SimpleFileOptions::default())
            .unwrap();
        target
            .write_all(if member == name {
                replacement
            } else {
                &contents
            })
            .unwrap();
    }
    target.finish().unwrap().into_inner()
}

#[test]
fn compressed_round_trip_preserves_binary_identity() {
    let mut bundle = fixture();
    let encoded = bundle.encode().unwrap();
    assert!(encoded.len() < 4096);
    let decoded = Bundle::decode(&encoded).unwrap();
    assert_eq!(decoded.manifest.board, "test-board");
    assert_eq!(
        decoded
            .files
            .read(Path::new("/units/stage/stage.bin"))
            .unwrap(),
        [0; 4096]
    );
    assert!(
        decoded
            .assemble(&Supplied::default())
            .unwrap_err()
            .contains("binaries only")
    );
}

#[test]
fn rejects_changed_bytes_even_with_valid_zip_crc() {
    let encoded = fixture().encode().unwrap();
    let changed = rewrite(&encoded, "files/units/stage/stage.bin", &[1; 4096]);
    assert!(Bundle::decode(&changed).err().unwrap().contains("checksum"));
}

#[test]
fn rejects_unknown_formats_and_expansion_limits() {
    let mut bundle = fixture();
    let encoded = bundle.encode().unwrap();
    let mut manifest = serde_json::to_value(&bundle.manifest).unwrap();
    manifest["format_version"] = (VERSION - 1).into();
    // The old schema need not have a plan we can decode.
    let plan = manifest["plan"].take();
    let changed = rewrite(
        &encoded,
        "manifest.json",
        &serde_json::to_vec(&manifest).unwrap(),
    );
    assert!(
        Bundle::decode(&changed)
            .err()
            .unwrap()
            .contains("unsupported bundle format")
    );
    manifest["format_version"] = VERSION.into();
    manifest["plan"] = plan;
    manifest["files"]["/units/stage/stage.bin"]["size"] = (MAX_FILE + 1).into();
    let changed = rewrite(
        &encoded,
        "manifest.json",
        &serde_json::to_vec(&manifest).unwrap(),
    );
    assert!(Bundle::decode(&changed).is_err());
}

fn donor_zip(images: &[(&str, u8)]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, fill) in images {
        archive.start_file(*name, options).unwrap();
        archive.write_all(&vec![*fill; 1 << 20]).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

#[test]
fn rejects_ambiguous_donor_zips() {
    let bundle = fixture();
    let encoded = donor_zip(&[("a.rom", 0), ("b.bin", 1)]);
    assert!(bundle.donor(&encoded).unwrap_err().contains("different"));
    assert!(bundle.donor(&donor_zip(&[])).is_err());
}

#[test]
fn rejects_donor_zips_with_too_many_copies() {
    let bundle = fixture();
    let copies: Vec<(String, u8)> = (0..=MAX_DONOR_COPIES)
        .map(|i| (format!("copy{i}.rom"), 7))
        .collect();
    let names: Vec<(&str, u8)> = copies.iter().map(|(n, f)| (n.as_str(), *f)).collect();
    let error = bundle.donor(&donor_zip(&names)).unwrap_err();
    assert!(error.contains("too many"), "{error}");
}

#[test]
fn accepts_identical_donor_copies() {
    // Vendor updates ship one copy per flash tool (flashabl.rom, image.bin).
    let bundle = fixture();
    let encoded = donor_zip(&[("x/flashabl.rom", 7), ("x/SPI_UPD/image.bin", 7)]);
    assert_eq!(bundle.donor(&encoded).unwrap(), vec![7; 1 << 20]);
}

#[test]
fn a_bundled_payload_fills_its_input_slot() {
    let mut bundle = fixture();
    bundle.manifest.inputs = vec![InputFile {
        name: "kernel".into(),
        default: None,
        capacity: 1 << 20,
    }];
    let none = Supplied::default();
    let missing = bundle.assemble(&none).unwrap_err();
    assert!(missing.contains("missing input kernel"), "{missing}");
    bundle.manifest.bundled_payload = Some(BundledPayload {
        name: "SeaBIOS".into(),
        input: "kernel".into(),
        path: "/payloads/seabios/bios.bin.elf".into(),
        files: vec![],
    });
    // Past the input check; this fixture has no image contract.
    let unassembled = bundle.assemble(&none).unwrap_err();
    assert!(unassembled.contains("binaries only"), "{unassembled}");
}
