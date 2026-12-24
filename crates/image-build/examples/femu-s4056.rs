//! Assemble an emulation-only S4056 image from the two published x86 stages.
//! No donor is accepted here: the release assembler requires specific vendor
//! halves. Exercise the image plan with inert files instead. Never flash it.
mod fixtures;

use fstart_amdfw_format::{apcb::build::V3Layout, directory::bios};
use fstart_image_build::{
    amd::{apcb::is_apcb, assembly::Firmware},
    build_plan::ImageOperation,
    bundle::{Bundle, OUTPUT, WORKSPACE},
    files::Files,
    image_steps::{ImageContext, execute},
};
use std::{env, fs, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let bundle = Bundle::decode(&fs::read(args.next().ok_or("expected S4056 bundle")?)?)?;
    let out = args.next().ok_or("expected output path")?;
    let m = &bundle.manifest;
    if m.board != "msi-s4056" || m.payload != "uefi-ui" || args.next().is_some() {
        return Err("expected msi-s4056-uefi-ui bundle and output path".into());
    }
    let Some(ImageOperation::AmdEfsPair(pair)) = m.plan.images.last().map(|s| &s.operation) else {
        return Err("expected an SP5 EFS pair".into());
    };
    for half in pair.iter() {
        // S4056 carries the CPU patches in BIOS directory entries 0x66,
        // indexed by instance rather than named by equivalence ID.
        let ids = match half.stage_unit.as_str() {
            "stage-genoa" => [0xa111, 0xa112, 0xaa02],
            "stage-turin" => [0xb020, 0xb021, 0xb110],
            _ => return Err("unknown SP5 stage".into()),
        };
        let Firmware::Packed { files, .. } = &half.firmware else {
            return Err("expected packed PSP firmware".into());
        };
        for file in &files.psp {
            bundle
                .files
                .write(Path::new(&file.path), file.path.as_bytes())?;
        }
        for file in &files.bios {
            let data = if is_apcb(file.key) {
                // Both paired plans only walk v3 tokens. The Genoa container
                // suffices for Turin too: no PSP consumes its DRAM settings.
                fixtures::empty_apcb(V3Layout::GENOA)?
            } else if file.key.kind == bios::MICROCODE {
                let id = ids
                    .get(usize::from(file.key.instance))
                    .ok_or("unexpected patch instance")?;
                fixtures::inert_patch(*id)?
            } else {
                file.path.as_bytes().to_vec()
            };
            bundle.files.write(Path::new(&file.path), &data)?;
        }
    }
    let images = execute(
        &m.plan,
        &ImageContext {
            files: &bundle.files,
            workspace_root: Path::new(WORKSPACE),
            board_dir: &m.board_dir,
            board_name: &m.board,
            stages: &m.stages,
            smm_images: &m.smm_images,
            output_dir: Path::new(OUTPUT),
            inputs: &Default::default(),
            payload_files: &[],
            signing_key: None,
            version: None,
            settings: &Default::default(),
        },
    )?;
    fs::write(out, bundle.files.read(&images.image)?)?;
    Ok(())
}
