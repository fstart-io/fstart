//! CI only: pack inert donors with the board's directory geometry. Never flash
//! the donor or output. femu runs the real x86 stage after a modeled PSP handoff.
mod fixtures;
use fstart_image_build::{
    amd::{
        apcb::is_apcb,
        assembly::{Firmware, PspFiles},
        blobs::SocBlobs,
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
        return fixtures::empty_apcb(layout);
    }
    Ok(path.as_bytes().to_vec())
}

// With no FFS in the donor, its window can hold the patch formats the
// extractor looks for outside the PSP and BIOS directories.
fn patches(soc: &SocBlobs, mut free: &mut [u8]) -> Result<(), &'static str> {
    assert!(soc.vbios.is_empty());
    for entry in &soc.microcode {
        free.write_all(&fixtures::inert_patch(entry.equivalence_id)?)
            .map_err(|_| "test patches exceed FFS window")?;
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
    let ImageOperation::AmdEfs(halves) = operation else {
        return Err("expected an AMD flash".into());
    };
    if !matches!(
        manifest.board.as_str(),
        "gigabyte-mj11-ec1" | "tyan-s8040" | "tyan-s8030"
    ) {
        return Err("unsupported AMD fixture".into());
    }
    let mut donor = Vec::new();
    for mut half in halves {
        // The donor tables need not be listed in flash order.
        let (soc, _) = (tables.iter())
            .find(|(soc, _)| soc.bios_directory == half.bios_directory)
            .ok_or("missing SoC's blob table")?;
        let window = half.ffs.take().ok_or("missing FFS window")?;
        let Firmware::Packed { files, .. } = &half.firmware else {
            return Err("expected packed PSP firmware".into());
        };
        let blobs = half
            .bindings()?
            .iter()
            .map(|b| placeholder(files, &b.path))
            .collect::<Result<Vec<_>, _>>()?;
        let refs: Vec<_> = blobs.iter().map(Vec::as_slice).collect();
        let mut image = half.assemble(&refs, &vec![0x55; half.reset_size as usize], None)?;
        assert!(image.is_whole_flash(half.flash_size));
        patches(
            soc,
            &mut image.bytes[window.offset as usize..][..window.size as usize],
        )?;
        donor.extend(image.bytes);
    }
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
