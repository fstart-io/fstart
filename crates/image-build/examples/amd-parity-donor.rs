//! CI only: pack inert donors with the board's directory geometry. Never flash
//! the donor or output. femu runs the real x86 stage after a modeled PSP handoff.
use fstart_amdfw_format::{apcb::build, microcode};
use fstart_image_build::{
    amd::{
        apcb::is_apcb,
        assembly::{Firmware, PspFiles},
        blobs::SocBlobs,
        halved_flash::HALF_SIZE,
    },
    build_plan::ImageOperation,
    bundle::Bundle,
};
use std::{
    env, fs,
    io::{Cursor, Write},
};

// A v3 overlay walks the defaults even when it synthesizes the other APCBs.
// Use the format crate to supply an empty, checksummed token container.
fn placeholder(files: &PspFiles, path: &str) -> Result<Vec<u8>, String> {
    if let Some(layout) = files.apcb_overlay.synthesize_v3
        && files
            .bios
            .iter()
            .any(|file| file.path == path && is_apcb(file.key))
    {
        let mut bytes = vec![0xff; 4096];
        build::write_override_apcb(&mut bytes, layout, 1, None, &[])
            .map_err(|e| format!("{path}: {e:?}"))?;
        return Ok(bytes);
    }
    Ok(path.as_bytes().to_vec())
}

// With no FFS in the donor, its window can hold the patch formats the
// extractor looks for outside the PSP and BIOS directories.
fn patches(soc: &SocBlobs, mut free: &mut [u8]) -> Result<(), &'static str> {
    assert!(soc.vbios.is_empty());
    for entry in &soc.microcode {
        let size = microcode::patch_size(entry.equivalence_id).ok_or("unknown test patch size")?;
        let (dummy, rest) = free
            .split_at_mut_checked(size)
            .ok_or("test patches exceed FFS window")?;
        dummy.fill(0);
        dummy[4] = 1; // Nonzero patch ID; the payload is intentionally all zero.
        dummy[0x18..0x1a].copy_from_slice(&entry.equivalence_id.to_le_bytes());
        free = rest;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let bundle = Bundle::decode(&fs::read(args.next().ok_or("expected AMD bundle")?)?)?;
    let out = args.next().ok_or("expected fixture output path")?;
    let zip_out = args.next();
    let mut manifest = bundle.manifest;
    let tables = manifest
        .packed_donor
        .ok_or("missing AMD blob tables")?
        .tables;
    let operation = manifest
        .plan
        .images
        .pop()
        .ok_or("no image recipe")?
        .operation;
    let donor = match (manifest.board.as_str(), operation) {
        ("gigabyte-mj11-ec1" | "tyan-s8040", ImageOperation::AmdEfs(mut image)) => {
            let [(soc, _)] = tables.as_slice() else {
                return Err("expected one SoC".into());
            };
            let window = image.ffs.take().ok_or("missing FFS window")?;
            let Firmware::Packed { files, .. } = &image.firmware;
            let blobs = image
                .bindings()?
                .iter()
                .map(|b| placeholder(files, &b.path))
                .collect::<Result<Vec<_>, _>>()?;
            let refs: Vec<_> = blobs.iter().map(Vec::as_slice).collect();
            let mut donor = image.assemble(&refs, &vec![0x55; image.reset_size as usize], None)?;
            assert!(donor.is_whole_flash(image.flash_size));
            patches(
                soc,
                &mut donor.bytes[window.offset as usize..][..window.size as usize],
            )?;
            donor.bytes
        }
        ("tyan-s8030", ImageOperation::AmdHalvedFlash(image)) => {
            let plan = &image.compose;
            let mut donor = Vec::with_capacity(2 * HALF_SIZE);
            for half in &image.packed {
                // The donor tables need not be listed in flash order.
                let (soc, _) = tables
                    .iter()
                    .find(|(soc, _)| soc.bios_directory == half.generation)
                    .ok_or("missing generation's blob table")?;
                let mut bytes = half.pack(plan, &|path| placeholder(&half.files, path))?;
                patches(
                    soc,
                    &mut bytes[plan.ffs_offset as usize..plan.ffs_limit() as usize],
                )?;
                donor.extend(bytes);
            }
            donor
        }
        _ => return Err("unsupported AMD fixture".into()),
    };
    fs::write(out, &donor)?;
    if let Some(zip_out) = zip_out {
        // Wrap the synthetic ROM in a vendor-style update ZIP alongside
        // non-matching members so both assemblers exercise ZIP extraction.
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in [
            ("flash.nsh", &b"echo synthetic update\n"[..]),
            ("other.rom", &vec![0xff; 1 << 20][..]),
            ("SYNTHETIC.ROM", &donor[..]),
        ] {
            archive.start_file(name, options)?;
            archive.write_all(bytes)?;
        }
        fs::write(zip_out, archive.finish()?.into_inner())?;
    }
    Ok(())
}
