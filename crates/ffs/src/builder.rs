//! FFS builder — constructs firmware images (std only, used by fbuild).
//!
//! The builder produces a complete firmware image:
//!
//! 1. Finalizes constant verification policy before compression.
//! 2. Compresses permitted segments and packs files into regions.
//! 3. Places the fixed-length directory and bounded boot root.
//! 4. Patches locators only in uncompressed initial storage.
//! 5. Hashes final stored/loaded file bytes into the directory.
//! 6. Serializes the directory and signs its bounded boot root.
//! 7. Returns final bytes plus pre-compression input identities.
//!
//! Signing is done by accepting a closure — the builder doesn't know
//! about private keys directly (the fstart-image-build caller provides the signer).

extern crate std;

mod fixups;
mod trust;
pub use fixups::{FileAlignment, FileLayout, FilePatch, FinalizedExternalFile};
pub use trust::PatchedInputIdentity;

use std::string::String;
use std::vec::Vec;

use crate::root::{BootstrapDescriptor, BootstrapRole, DirectoryRef, ROOT_SIZE, Root, SIGNED_SIZE};
use fstart_core::ffs::{
    Compression, EntryContent, FileType, ImageManifest, LOCATOR_MAGIC, LOCATOR_SIZE,
    LOCATOR_VERSION, LocatorBlock, Region, RegionContent, RegionEntry, Segment, SegmentFlags,
    SegmentKind, Signature, TRUST_MAX_KEYS, VerificationKey,
};
use fstart_crypto::digest;
use heapless::String as HString;

/// Protected packaging policy. Names select flat stage files, never arbitrary offsets.
#[derive(Default)]
pub struct BootRootConfig {
    pub image_family: [u8; 16],
    pub security_version: u64,
    pub fw_version: u32,
    pub bootstrap: Vec<(String, BootstrapRole)>,
}

/// A file being assembled into the FFS image.
#[derive(Clone)]
pub struct InputFile {
    /// File name.
    pub name: String,
    /// File type.
    pub file_type: FileType,
    /// Segments of this file, with their raw data.
    pub segments: Vec<InputSegment>,
}

/// A file described by the manifest but stored outside the sequential FFS blob.
///
/// This is used for XIP bootblocks that are top-aligned in flash. The manifest
/// records their real image-relative offset and digest, while the bytes are
/// supplied separately by the full-flash assembler.
#[derive(Clone)]
pub struct ExternalInputFile {
    /// File name.
    pub name: String,
    /// File type.
    pub file_type: FileType,
    /// Offset from the parent region's base.
    pub offset: u32,
    /// Segments of this file, with their raw data for digest generation.
    pub segments: Vec<InputSegment>,
}

/// A segment with its raw data, ready for inclusion in the image.
#[derive(Clone)]
pub struct InputSegment {
    /// Segment name (e.g., ".text").
    pub name: String,
    /// Content kind.
    pub kind: SegmentKind,
    /// Raw uncompressed file data (`p_filesz` bytes; empty for pure BSS).
    pub data: Vec<u8>,
    /// Total memory size including BSS tail (`p_memsz`).
    ///
    /// When `mem_size > data.len()`, the loader must zero-fill the
    /// remaining `mem_size - data.len()` bytes after loading/decompressing.
    /// If `None`, defaults to `data.len()` (no BSS tail).
    pub mem_size: Option<u64>,
    /// Load address.
    pub load_addr: u64,
    /// Compression to apply.
    pub compression: Compression,
    /// Memory flags.
    pub flags: SegmentFlags,
}

/// A region to include in the image.
#[derive(Clone)]
pub enum InputRegion {
    /// A container of files.
    Container {
        /// Region name (e.g., "ro", "rw-a").
        name: String,
        /// Files in this container.
        files: Vec<InputFile>,
    },
    /// A container with additional externally placed files.
    ContainerWithExternal {
        /// Region name (e.g., "ro").
        name: String,
        /// Files physically stored in this image blob.
        files: Vec<InputFile>,
        /// Files described by the manifest but placed by a full-flash assembler.
        external_files: Vec<ExternalInputFile>,
        /// Optional explicit region size.
        size: Option<u32>,
    },
    /// Raw reserved space that is physically present in this image.
    Raw {
        /// Region name (e.g., "nvs").
        name: String,
        /// Size in bytes.
        size: u32,
        /// Fill byte (0xFF for erased flash).
        fill: u8,
    },
    /// Raw flash region described in the manifest but not stored in this image.
    ///
    /// This is used for descriptor-based x86 platforms where a BIOS-region
    /// image needs to carry signed layout metadata for descriptor/GbE/ME
    /// regions without embedding those vendor blobs or computing digests for
    /// them.
    ExternalRaw {
        /// Region name (e.g., "descriptor", "gbe", "me").
        name: String,
        /// Region offset in the physical flash layout.
        offset: u32,
        /// Region size in bytes.
        size: u32,
        /// Erased fill byte convention for the region.
        fill: u8,
    },
}

/// Configuration for building an FFS image.
#[derive(Clone)]
pub struct FfsImageConfig {
    /// Verification keys to embed in the independent constant policy.
    pub keys: Vec<VerificationKey>,
    /// Regions to include in the image, in order.
    ///
    /// The first Container region's first file must contain an embedded
    /// `FSTART_ANCHOR` placeholder (with `LOCATOR_MAGIC` at an 8-byte-aligned
    /// offset) so the builder can find and patch it.
    pub regions: Vec<InputRegion>,
}

/// Location of a file's stored data within the built FFS image.
#[derive(Debug, Clone)]
pub struct FileDataLocation {
    /// File name (matches `InputFile::name`).
    pub name: String,
    /// Absolute byte offset in the image of the first segment's data.
    pub data_offset: u32,
    /// Total stored bytes across all segments (sum of `stored_size`).
    pub data_size: u32,
}

/// Result of building an FFS image.
pub struct FfsImage {
    /// Exact sealed external bytes, including locator and packaging fixups.
    pub external_files: Vec<FinalizedExternalFile>,
    /// Exact raw input identities after constant policy patching, before compression.
    pub patched_inputs: Vec<PatchedInputIdentity>,
    /// Exact selected policy encoding, also used for separate physical reset copies.
    pub trust_bytes: [u8; fstart_core::ffs::trust::TRUST_SIZE],
    /// The complete firmware image bytes.
    pub image: Vec<u8>,
    /// Offset of the anchor block in the image (for patching into bootblock).
    pub anchor_offset: usize,
    /// Serialized anchor block bytes (for embedding in bootblock static).
    pub anchor_bytes: Vec<u8>,
    /// Location of each file's data in the image (in layout order).
    ///
    /// Used by the assembler to find, e.g., the next stage's byte range
    /// for patching into the bootblock header.
    pub file_data: Vec<FileDataLocation>,
}

/// Build a bootable FFS image from the given configuration.
///
/// The first file in the first Container region is placed at offset 0 of
/// the image (making it directly bootable by QEMU `-bios`). Regions are
/// laid out sequentially. The directory and signed boot root are appended.
///
/// The first file must contain an embedded `FSTART_ANCHOR` placeholder
/// (with `LOCATOR_MAGIC` at an 8-byte-aligned offset). The builder scans for
/// it and patches the anchor in-place with the real layout offsets.
///
/// This convenience entry uses the development family ID and no bootstrap
/// descriptors. Real board packaging calls `build_image_with_root` with explicit
/// policy. `sign` receives the first 448 root bytes and must return Ed25519.
pub fn build_image<F>(config: &FfsImageConfig, sign: &F) -> Result<FfsImage, String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
{
    build_image_with_root(config, &BootRootConfig::default(), sign)
}

pub fn build_image_with_root<F>(
    config: &FfsImageConfig,
    root_config: &BootRootConfig,
    sign: &F,
) -> Result<FfsImage, String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
{
    build_image_internal(config, root_config, &[], |_| Ok(Vec::new()), sign, false)
}

/// Resolve bounded, fixed-size edits before final file/directory digests and
/// signing. The callback cannot resize files or mutate unrelated image bytes.
pub fn build_image_with_root_and_fixups<F, P>(
    config: &FfsImageConfig,
    root_config: &BootRootConfig,
    alignments: &[FileAlignment],
    finalize: P,
    sign: &F,
) -> Result<FfsImage, String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
    P: FnOnce(&[FileLayout]) -> Result<Vec<FilePatch>, String>,
{
    build_image_internal(config, root_config, alignments, finalize, sign, false)
}

/// Build a self-contained RW slot FFS image whose 512-byte signed [`Root`]
/// starts at byte offset `0`.
///
/// All regions and files begin at offset [`ROOT_SIZE`] (512), followed by the
/// authenticated directory. This matches the slot-relative layout expected by
/// RO slot selection (`fstart_stage::slot::select_slot`), CrabEFI preflight
/// verification (`FstartCapsuleBackend`), and UEFI FMP capsule assembly.
pub fn build_rw_slot_image_with_root<F>(
    config: &FfsImageConfig,
    root_config: &BootRootConfig,
    sign: &F,
) -> Result<FfsImage, String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
{
    build_image_internal(config, root_config, &[], |_| Ok(Vec::new()), sign, true)
}

fn build_image_internal<F, P>(
    config: &FfsImageConfig,
    root_config: &BootRootConfig,
    alignments: &[FileAlignment],
    finalize: P,
    sign: &F,
    root_at_start: bool,
) -> Result<FfsImage, String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
    P: FnOnce(&[FileLayout]) -> Result<Vec<FilePatch>, String>,
{
    let mut config = config.clone();
    let (mut patched_inputs, trust_bytes) = trust::finalize_trust(&mut config, root_config)?;
    if root_config.bootstrap.len() > 2 {
        return Err("boot root supports at most two bootstrap stages".into());
    }
    for (i, key) in config.keys.iter().enumerate() {
        if config.keys[..i]
            .iter()
            .any(|prev| prev.key_id == key.key_id)
        {
            return Err("duplicate authorized key ID".into());
        }
    }
    for (i, (name, role)) in root_config.bootstrap.iter().enumerate() {
        if root_config.bootstrap[..i]
            .iter()
            .any(|(previous, previous_role)| previous == name || previous_role == role)
        {
            return Err("duplicate bootstrap name or role".into());
        }
    }
    let mut image: Vec<u8> = if root_at_start {
        vec![0u8; ROOT_SIZE]
    } else {
        Vec::new()
    };
    let mut file_data: Vec<FileDataLocation> = Vec::new();

    // ---- Phase 1: Lay out all regions ----
    let mut manifest_regions: Vec<Region> = Vec::new();

    for input_region in &config.regions {
        match input_region {
            InputRegion::Container { name, files } => {
                let region_base = image_len(&image)?;
                let mut children: Vec<RegionEntry> = Vec::new();

                for file in files {
                    let is_romstage = root_config
                        .bootstrap
                        .iter()
                        .any(|(name, role)| name == &file.name && *role == BootstrapRole::Romstage);
                    let entry = lay_out_file(
                        &mut image,
                        file,
                        region_base,
                        fixups::alignment(file, alignments)?,
                        is_romstage,
                    )?;

                    // Record file data location for the assembler.
                    if let EntryContent::File { segments, .. } = &entry.content
                        && let Some(first_seg) = segments.first()
                    {
                        let abs_offset = region_base
                            .checked_add(entry.offset)
                            .and_then(|n| n.checked_add(first_seg.offset))
                            .ok_or("file offset exceeds u32")?;
                        let total_stored = segments
                            .iter()
                            .try_fold(0u32, |sum, s| sum.checked_add(s.stored_size))
                            .ok_or("stored file exceeds u32")?;
                        file_data.push(FileDataLocation {
                            name: file.name.clone(),
                            data_offset: abs_offset,
                            data_size: total_stored,
                        });
                    }

                    children.push(entry);
                }

                let region_size = image_len(&image)? - region_base;
                let region_name: HString<64> = HString::try_from(name.as_str())
                    .map_err(|_| format!("region name too long: {name}"))?;

                manifest_regions.push(Region {
                    name: region_name,
                    offset: region_base,
                    size: region_size,
                    content: RegionContent::Container { children },
                });
            }
            InputRegion::ContainerWithExternal {
                name,
                files,
                external_files,
                size,
            } => {
                let region_base = image_len(&image)?;
                let mut children: Vec<RegionEntry> = Vec::new();

                for file in files {
                    let is_romstage = root_config
                        .bootstrap
                        .iter()
                        .any(|(name, role)| name == &file.name && *role == BootstrapRole::Romstage);
                    let entry = lay_out_file(
                        &mut image,
                        file,
                        region_base,
                        fixups::alignment(file, alignments)?,
                        is_romstage,
                    )?;

                    if let EntryContent::File { segments, .. } = &entry.content
                        && let Some(first_seg) = segments.first()
                    {
                        let abs_offset = region_base
                            .checked_add(entry.offset)
                            .and_then(|n| n.checked_add(first_seg.offset))
                            .ok_or("file offset exceeds u32")?;
                        let total_stored = segments
                            .iter()
                            .try_fold(0u32, |sum, s| sum.checked_add(s.stored_size))
                            .ok_or("stored file exceeds u32")?;
                        file_data.push(FileDataLocation {
                            name: file.name.clone(),
                            data_offset: abs_offset,
                            data_size: total_stored,
                        });
                    }

                    children.push(entry);
                }

                let mut region_size = image_len(&image)? - region_base;
                for file in external_files {
                    let entry = external_file_entry(file)?;
                    region_size = region_size.max(
                        entry
                            .offset
                            .checked_add(entry.size)
                            .ok_or("external file range exceeds u32")?,
                    );
                    children.push(entry);
                }
                if let Some(size) = size {
                    region_size = region_size.max(*size);
                }

                let region_name: HString<64> = HString::try_from(name.as_str())
                    .map_err(|_| format!("region name too long: {name}"))?;

                manifest_regions.push(Region {
                    name: region_name,
                    offset: region_base,
                    size: region_size,
                    content: RegionContent::Container { children },
                });
            }
            InputRegion::Raw { name, size, fill } => {
                let offset = image_len(&image)?;
                image.resize(
                    offset.checked_add(*size).ok_or("raw region exceeds u32")? as usize,
                    *fill,
                );

                let region_name: HString<64> = HString::try_from(name.as_str())
                    .map_err(|_| format!("region name too long: {name}"))?;

                manifest_regions.push(Region {
                    name: region_name,
                    offset,
                    size: *size,
                    content: RegionContent::Raw { fill: *fill },
                });
            }
            InputRegion::ExternalRaw {
                name,
                offset,
                size,
                fill,
            } => {
                let region_name: HString<64> = HString::try_from(name.as_str())
                    .map_err(|_| format!("region name too long: {name}"))?;

                manifest_regions.push(Region {
                    name: region_name,
                    offset: *offset,
                    size: *size,
                    content: RegionContent::Raw { fill: *fill },
                });
            }
        }
    }

    let mut manifest = ImageManifest {
        regions: manifest_regions,
    };
    let files = fixups::layouts(&image, &manifest, &config)?;
    for alignment in alignments {
        if alignment.alignment == 0
            || files
                .iter()
                .filter(|f| {
                    f.file == alignment.file
                        && (f.offset as usize).is_multiple_of(alignment.alignment)
                })
                .count()
                != 1
        {
            return Err("alignment requires one flat read-only file".into());
        }
    }
    let patches = finalize(&files)?;
    let changed = fixups::apply(&mut image, &manifest, &mut config, &files, &patches)?;
    if !patches.is_empty() {
        patched_inputs = trust::finalize_trust(&mut config, root_config)?.0;
    }

    // Keep one uncompressed policy record available for host inspection even
    // when all verifier-containing files are compressed or externally placed.
    // Runtime expected policy comes from linked code, never this media scan.
    let pad = (8 - image.len() % 8) % 8;
    image.extend(core::iter::repeat_n(0u8, pad));
    image.extend_from_slice(&trust_bytes);

    // ---- Phase 2: Reserve fixed directory and boot-root storage ----
    let directory_bytes = crate::directory::encode_manifest(&manifest)?;
    let directory_offset = u32::try_from(image.len()).map_err(|_| "image exceeds u32")?;
    image.extend_from_slice(&directory_bytes);
    let root_size = ROOT_SIZE as u32;
    let root_offset = if root_at_start {
        0u32
    } else {
        let off = u32::try_from(image.len()).map_err(|_| "image exceeds u32")?;
        image.resize(image.len() + ROOT_SIZE, 0);
        off
    };

    // ---- Phase 3: Build anchor and patch it into the bootblock binary ----
    if config.keys.len() > TRUST_MAX_KEYS {
        return Err(format!(
            "too many keys ({}, max {TRUST_MAX_KEYS})",
            config.keys.len()
        ));
    }
    // Scan the image for every `FSTART_ANCHOR` placeholder. Multi-stage
    // images contain one placeholder per FFS-using stage; all must be
    // patched because later stages reference their own embedded static.
    // If no placeholder is found, append one at the end as a fallback.
    let mut anchor_offsets = scan_for_placeholders(&image);
    if anchor_offsets.is_empty() {
        let pad = (8 - (image.len() % 8)) % 8;
        image.extend(core::iter::repeat_n(0u8, pad));
        let offset = image.len();
        image.resize(offset + LOCATOR_SIZE, 0);
        anchor_offsets.push(offset);
    }
    let anchor_offset = anchor_offsets[0];

    // Compute total_image_size *after* potentially appending the anchor,
    // so it accurately reflects the final image size.
    let total_image_size = image_len(&image)?;
    // Reject overlaps before matching inline anchors to files. An external
    // file at an overlapping offset could otherwise look like an inline file
    // containing an anchor, but its bytes are not in this blob.
    validate_external_layout(&config.regions, &manifest, image.len())?;
    let microcode = file_data
        .iter()
        .find(|file| file.name == "cpu_microcode_blob.bin");

    let anchor = LocatorBlock {
        magic: LOCATOR_MAGIC,
        version: LOCATOR_VERSION.into(),
        root_offset: root_offset.into(),
        root_size: root_size.into(),
        total_image_size: total_image_size.into(),
        anchor_offset: u32::try_from(anchor_offset)
            .map_err(|_| "anchor offset exceeds u32")?
            .into(),
        microcode_offset: microcode.map_or(0, |file| file.data_offset).into(),
        microcode_size: microcode.map_or(0, |file| file.data_size).into(),
        image_offset: 0.into(),
    };

    for &offset in &anchor_offsets {
        if offset + LOCATOR_SIZE > image.len() {
            return Err(format!(
                "anchor placeholder at offset {offset} would extend past image end (need {LOCATOR_SIZE} bytes)"
            ));
        }
        anchor.write_to(&mut image[offset..]);
    }

    // ---- Phase 4: Hash files after locator and bounded packaging fixups ----
    //
    // Anchors are patched after digests were computed, so each containing
    // file's digest in the manifest is stale.
    anchor_offsets.extend(changed);
    let external_files = recompute_file_digests(
        &image,
        &mut manifest,
        &anchor_offsets,
        &config.regions,
        &anchor,
    )?;

    let new_directory = crate::directory::encode_manifest(&manifest)?;
    if new_directory.len() != directory_bytes.len() {
        return Err("directory size changed during anchor patch".into());
    }
    image[directory_offset as usize..directory_offset as usize + new_directory.len()]
        .copy_from_slice(&new_directory);
    let new_manifest_serialized = sign_root(
        &manifest,
        root_config,
        directory_offset,
        &new_directory,
        &config.keys,
        sign,
    )?;

    if new_manifest_serialized.len() != root_size as usize {
        return Err(format!(
            "manifest size changed after digest recomputation ({} → {}); \
             this is a builder bug",
            root_size,
            new_manifest_serialized.len()
        ));
    }

    image[root_offset as usize..root_offset as usize + root_size as usize]
        .copy_from_slice(&new_manifest_serialized);

    // Return the raw anchor bytes for logging/debugging
    let mut anchor_bytes = vec![0u8; LOCATOR_SIZE];
    anchor.write_to(&mut anchor_bytes);

    Ok(FfsImage {
        external_files,
        trust_bytes,
        patched_inputs,
        image,
        anchor_offset,
        anchor_bytes,
        file_data,
    })
}

/// Scan for the exact `FSTART_ANCHOR` placeholder at 8-byte boundaries.
/// Comparing its canonical wire bytes avoids both duplicated offset decoding
/// and false matches against embedded magic constants.
fn scan_for_placeholders(image: &[u8]) -> Vec<usize> {
    let mut placeholder = [0; LOCATOR_SIZE];
    LocatorBlock::placeholder().write_to(&mut placeholder);
    image
        .windows(LOCATOR_SIZE)
        .step_by(8)
        .enumerate()
        .filter_map(|(index, window)| (window == placeholder).then_some(index * 8))
        .collect()
}

fn compress_lzma(data: &[u8]) -> Result<Vec<u8>, String> {
    use lzma_rust2::{LzmaOptions, LzmaWriter, Write};

    let mut options = LzmaOptions::with_preset(6);
    // Bound the loader's heap independently of how large the stage is.
    options.dict_size = 1 << 20;
    let encode = || -> lzma_rust2::Result<_> {
        let mut writer = LzmaWriter::new_use_header(Vec::new(), &options, Some(data.len() as u64))?;
        writer.write_all(data)?;
        writer.finish()
    };
    encode().map_err(|error| format!("LZMA compression failed: {error:?}"))
}

/// Lay out a file's segments in the image, returning a `RegionEntry`.
fn lay_out_file(
    image: &mut Vec<u8>,
    file: &InputFile,
    region_base: u32,
    alignment: usize,
    is_romstage: bool,
) -> Result<RegionEntry, String> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut digest_input: Vec<u8> = Vec::new();

    if is_romstage {
        let pad = (4096 - (image.len() % 4096)) % 4096;
        image.extend(core::iter::repeat_n(0u8, pad));
    }

    let entry_offset = image_len(image)? - region_base;

    for seg in &file.segments {
        if is_romstage && seg.compression != Compression::None {
            return Err(format!(
                "bootstrap romstage '{}' segment '{}' must be uncompressed for XIP",
                file.name, seg.name
            ));
        }
        // Structures/locators need eight-byte alignment. CPU update payloads
        // need sixteen (Intel data follows its 48-byte header; AMD's update
        // loader also requires sixteen). The pre-CAR reader cannot copy an
        // eight-aligned flash record into an aligned RAM buffer.
        // XIP romstage needs 4 KiB alignment so RO can alias it via 4 KiB PTEs.
        let alignment = if is_romstage {
            alignment.max(4096)
        } else {
            alignment
        };
        let pad = (alignment - (image.len() % alignment)) % alignment;
        image.extend(core::iter::repeat_n(0u8, pad));

        // Pad XIP romstage segments to a 4 KiB multiple with `0xcc` (x86 INT3)
        // so the entire 4 KiB-mapped PTE span is covered by the SHA-256 digest
        // and no unhashed trailing bytes are ever mapped executable.
        let padded_romstage: Vec<u8>;
        let seg_bytes: &[u8] = if is_romstage && !seg.data.len().is_multiple_of(4096) {
            let mut buf = seg.data.clone();
            let tail = 4096 - (buf.len() % 4096);
            buf.extend(core::iter::repeat_n(0xccu8, tail));
            padded_romstage = buf;
            &padded_romstage
        } else {
            &seg.data
        };

        let (stored_data, in_place_size, actual_compression) = match seg.compression {
            Compression::None => (seg_bytes.to_vec(), 0u32, Compression::None),
            Compression::Lz4 => {
                if seg_bytes.is_empty() {
                    // BSS or empty segments: nothing to compress
                    (Vec::new(), 0u32, Compression::None)
                } else {
                    let compressed = lz4_flex::block::compress(seg_bytes);
                    if compressed.len() >= seg_bytes.len() {
                        // Compression didn't help (common for tiny segments
                        // like 1-byte .data). Store uncompressed instead.
                        (seg_bytes.to_vec(), 0u32, Compression::None)
                    } else {
                        let in_place = verify_in_place_lz4(
                            &compressed,
                            seg_bytes.len(),
                            &seg.name,
                            &file.name,
                        )?;
                        (compressed, in_place, Compression::Lz4)
                    }
                }
            }
            Compression::Lzma => {
                let compressed = compress_lzma(seg_bytes)?;
                if compressed.len() >= seg_bytes.len() {
                    (seg_bytes.to_vec(), 0, Compression::None)
                } else {
                    let workspace = u32::try_from(seg_bytes.len() + compressed.len())
                        .map_err(|_| "LZMA workspace exceeds u32")?;
                    (compressed, workspace, Compression::Lzma)
                }
            }
        };

        // Record the offset relative to the entry base (which is relative to region base)
        let seg_offset = image_len(image)? - region_base - entry_offset;

        // Append stored data to the image
        image.extend_from_slice(&stored_data);

        // Accumulate uncompressed data for whole-file digest
        digest_input.extend_from_slice(seg_bytes);

        let name: HString<32> = HString::try_from(seg.name.as_str())
            .map_err(|_| format!("segment name too long: {}", seg.name))?;

        // loaded_size is total memory, initialized_size is the digest boundary.
        // A BSS tail is zeroed separately and is not part of the content hash.
        if is_romstage && seg.mem_size.is_some_and(|m| m > seg.data.len() as u64) {
            return Err(format!(
                "XIP romstage segment '{}' in '{}' cannot have a zero-fill tail (mem_size > data.len())",
                seg.name, file.name
            ));
        }
        let loaded_size = if is_romstage {
            u32::try_from(seg_bytes.len()).map_err(|_| "segment exceeds u32")?
        } else {
            seg.mem_size
                .map(|m| u32::try_from(m).map_err(|_| "segment memory size exceeds u32"))
                .transpose()?
                .unwrap_or(u32::try_from(seg_bytes.len()).map_err(|_| "segment exceeds u32")?)
        };

        segments.push(Segment {
            name,
            kind: seg.kind,
            offset: seg_offset,
            stored_size: u32::try_from(stored_data.len())
                .map_err(|_| "stored segment exceeds u32")?,
            initialized_size: u32::try_from(seg_bytes.len())
                .map_err(|_| "initialized segment exceeds u32")?,
            stored_digest: segment_hash(&stored_data),
            loaded_digest: segment_hash(seg_bytes),
            loaded_size,
            in_place_size,
            load_addr: seg.load_addr,
            compression: actual_compression,
            flags: seg.flags,
        });
    }

    // Compute digests over concatenated uncompressed segment data
    let digests = file_hash(&digest_input).map_err(|_| "no digest algorithms available")?;

    let entry_size = image_len(image)? - region_base - entry_offset;

    let name: HString<64> = HString::try_from(file.name.as_str())
        .map_err(|_| format!("file name too long: {}", file.name))?;

    Ok(RegionEntry {
        name,
        offset: entry_offset,
        size: entry_size,
        content: EntryContent::File {
            file_type: file.file_type,
            segments,
            digests,
        },
    })
}

fn external_file_entry(file: &ExternalInputFile) -> Result<RegionEntry, String> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut digest_input: Vec<u8> = Vec::new();
    let mut entry_size = 0u32;

    for seg in &file.segments {
        if seg.compression != Compression::None {
            return Err(format!(
                "external file '{}' segment '{}' cannot be compressed",
                file.name, seg.name
            ));
        }
        let seg_offset = entry_size;
        digest_input.extend_from_slice(&seg.data);
        let loaded_size = seg
            .mem_size
            .map(|m| u32::try_from(m).map_err(|_| "segment memory size exceeds u32"))
            .transpose()?
            .unwrap_or(u32::try_from(seg.data.len()).map_err(|_| "segment exceeds u32")?);
        segments.push(Segment {
            name: HString::try_from(seg.name.as_str())
                .map_err(|_| format!("segment name too long: {}", seg.name))?,
            kind: seg.kind,
            offset: seg_offset,
            stored_size: u32::try_from(seg.data.len()).map_err(|_| "stored segment exceeds u32")?,
            initialized_size: u32::try_from(seg.data.len())
                .map_err(|_| "initialized segment exceeds u32")?,
            stored_digest: segment_hash(&seg.data),
            loaded_digest: segment_hash(&seg.data),
            loaded_size,
            in_place_size: 0,
            load_addr: seg.load_addr,
            compression: Compression::None,
            flags: seg.flags,
        });
        entry_size = entry_size
            .checked_add(u32::try_from(seg.data.len()).map_err(|_| "external segment exceeds u32")?)
            .ok_or("external file exceeds u32")?;
    }

    let digests = file_hash(&digest_input).map_err(|_| "no digest algorithms available")?;
    let name: HString<64> = HString::try_from(file.name.as_str())
        .map_err(|_| format!("file name too long: {}", file.name))?;

    Ok(RegionEntry {
        name,
        offset: file.offset,
        size: entry_size,
        content: EntryContent::File {
            file_type: file.file_type,
            segments,
            digests,
        },
    })
}

/// Recompute the digest for whichever file contains `anchor_offset`.
///
/// After the anchor is patched, that file's on-image bytes differ from
/// the data that was hashed during layout. This function reads the actual
/// bytes from the image and updates the digest in the manifest.
fn recompute_file_digests(
    image: &[u8],
    manifest: &mut ImageManifest,
    anchor_offsets: &[usize],
    input_regions: &[InputRegion],
    anchor: &LocatorBlock,
) -> Result<Vec<FinalizedExternalFile>, String> {
    recompute_inline_file_digests(image, manifest, anchor_offsets)?;
    recompute_external_file_digests(manifest, input_regions, anchor)
}

fn validate_external_layout(
    input_regions: &[InputRegion],
    manifest: &ImageManifest,
    image_len: usize,
) -> Result<(), String> {
    let image_end = u64::try_from(image_len)
        .map_err(|_| format!("FFS image length {image_len:#x} exceeds u64"))?;

    for input_region in input_regions {
        let InputRegion::ContainerWithExternal {
            name,
            external_files,
            ..
        } = input_region
        else {
            continue;
        };
        if external_files.is_empty() {
            continue;
        }

        let region = manifest
            .regions
            .iter()
            .find(|region| region.name.as_str() == name.as_str())
            .ok_or_else(|| format!("container '{name}' missing from manifest"))?;
        let region_start = u64::from(region.offset);
        let region_end = region_start
            .checked_add(u64::from(region.size))
            .ok_or_else(|| format!("container '{name}' size overflows u64"))?;
        let children = match &region.content {
            RegionContent::Container { children } => children,
            RegionContent::Raw { .. } => continue,
        };

        let mut external_ranges: Vec<(u64, u64, &str)> = Vec::new();
        for file in external_files {
            let entry = children
                .iter()
                .find(|entry| entry.name.as_str() == file.name.as_str())
                .ok_or_else(|| {
                    format!(
                        "external file '{}' missing from container '{name}'",
                        file.name
                    )
                })?;
            let start = region_start
                .checked_add(u64::from(entry.offset))
                .ok_or_else(|| format!("external file '{}' offset overflows u64", file.name))?;
            let end = start
                .checked_add(u64::from(entry.size))
                .ok_or_else(|| format!("external file '{}' size overflows u64", file.name))?;
            if end > region_end {
                return Err(format!(
                    "external file '{}' range [{start:#x}..{end:#x}) exceeds container '{name}' end {region_end:#x}",
                    file.name
                ));
            }
            if start < image_end {
                return Err(format!(
                    "FFS blob length {image_end:#x} overlaps external file '{}' at [{start:#x}..{end:#x})",
                    file.name
                ));
            }
            external_ranges.push((start, end, file.name.as_str()));
        }

        external_ranges.sort_by_key(|(start, _, _)| *start);
        for pair in external_ranges.windows(2) {
            let (_, prev_end, prev_name) = pair[0];
            let (next_start, next_end, next_name) = pair[1];
            if next_start < prev_end {
                return Err(format!(
                    "external file '{next_name}' range [{next_start:#x}..{next_end:#x}) overlaps external file '{prev_name}' ending at {prev_end:#x}"
                ));
            }
        }
    }

    Ok(())
}

fn recompute_inline_file_digests(
    image: &[u8],
    manifest: &mut ImageManifest,
    anchor_offsets: &[usize],
) -> Result<(), String> {
    for region in manifest.regions.iter_mut() {
        let region_offset = region.offset as usize;

        let children = match &mut region.content {
            RegionContent::Container { children } => children,
            _ => continue,
        };

        for entry in children.iter_mut() {
            let entry_abs = region_offset + entry.offset as usize;
            let entry_end = entry_abs + entry.size as usize;

            if !anchor_offsets
                .iter()
                .any(|&anchor_offset| anchor_offset >= entry_abs && anchor_offset < entry_end)
            {
                continue;
            }

            let (segments, digests) = match &mut entry.content {
                EntryContent::File {
                    segments, digests, ..
                } => (segments, digests),
                _ => continue,
            };

            let mut digest_input: Vec<u8> = Vec::new();
            for seg in segments.iter_mut() {
                if seg.compression != Compression::None {
                    return Err(format!(
                        "segment '{}' in file '{}' uses {:?} compression —                          files containing FSTART_ANCHOR must be uncompressed                          because anchors are patched directly into the image",
                        seg.name, entry.name, seg.compression,
                    ));
                }
                let abs_offset = region_offset + entry.offset as usize + seg.offset as usize;
                let end = abs_offset + seg.stored_size as usize;
                if end > image.len() {
                    return Err(format!(
                        "segment '{}' extends past image end during digest recomputation",
                        seg.name
                    ));
                }
                seg.stored_digest = segment_hash(&image[abs_offset..end]);
                seg.loaded_digest = seg.stored_digest;
                digest_input.extend_from_slice(&image[abs_offset..end]);
            }

            *digests = file_hash(&digest_input).map_err(|_| "no digest algorithms available")?;
        }
    }

    Ok(())
}

fn recompute_external_file_digests(
    manifest: &mut ImageManifest,
    input_regions: &[InputRegion],
    anchor: &LocatorBlock,
) -> Result<Vec<FinalizedExternalFile>, String> {
    let mut finalized = Vec::new();
    for input_region in input_regions {
        let InputRegion::ContainerWithExternal {
            name,
            external_files,
            ..
        } = input_region
        else {
            continue;
        };

        let Some(region) = manifest
            .regions
            .iter_mut()
            .find(|region| region.name.as_str() == name.as_str())
        else {
            continue;
        };
        let region_offset = region.offset;
        let children = match &mut region.content {
            RegionContent::Container { children } => children,
            _ => continue,
        };

        for file in external_files {
            let Some(entry) = children
                .iter_mut()
                .find(|entry| entry.name.as_str() == file.name.as_str())
            else {
                continue;
            };
            let EntryContent::File {
                segments, digests, ..
            } = &mut entry.content
            else {
                continue;
            };

            let mut digest_input: Vec<u8> = Vec::new();
            let mut segment_base = 0u32;
            for (input_segment, segment) in file.segments.iter().zip(segments.iter_mut()) {
                if segment.compression != Compression::None {
                    return Err(format!(
                        "segment '{}' in external file '{}' uses {:?} compression — external files containing FSTART_ANCHOR must be uncompressed",
                        segment.name, entry.name, segment.compression,
                    ));
                }

                let mut data = input_segment.data.clone();
                let placeholders = scan_for_placeholders(&data);
                for placeholder_offset in placeholders {
                    let anchor_offset = region_offset
                        .checked_add(file.offset)
                        .and_then(|offset| offset.checked_add(segment_base))
                        .and_then(|offset| offset.checked_add(placeholder_offset as u32))
                        .ok_or_else(|| {
                            format!("external file '{}' anchor offset overflows u32", file.name)
                        })?;
                    let mut patched_anchor = *anchor;
                    patched_anchor.anchor_offset.set(anchor_offset);
                    patched_anchor.write_to(&mut data[placeholder_offset..]);
                }
                segment.stored_digest = segment_hash(&data);
                segment.loaded_digest = segment.stored_digest;
                digest_input.extend_from_slice(&data);
                segment_base = segment_base
                    .checked_add(segment.stored_size)
                    .ok_or_else(|| format!("external file '{}' size overflows u32", file.name))?;
            }

            *digests = file_hash(&digest_input).map_err(|_| "no digest algorithms available")?;
            finalized.push(FinalizedExternalFile {
                file: file.name.clone(),
                offset: region_offset
                    .checked_add(file.offset)
                    .ok_or("external offset overflow")?,
                data: digest_input,
            });
        }
    }

    Ok(finalized)
}

/// Empty pure zero-fill segments have no content digest.
fn segment_hash(bytes: &[u8]) -> [u8; 32] {
    if bytes.is_empty() {
        [0; 32]
    } else {
        digest::hash_sha256(bytes)
    }
}
fn file_hash(bytes: &[u8]) -> Result<fstart_core::ffs::DigestSet, digest::DigestError> {
    Ok(fstart_core::ffs::DigestSet {
        sha256: Some(digest::hash_sha256(bytes)),
        sha3_256: None,
    })
}

fn sign_root<F>(
    manifest: &ImageManifest,
    config: &BootRootConfig,
    directory_offset: u32,
    directory: &[u8],
    keys: &[VerificationKey],
    sign: &F,
) -> Result<Vec<u8>, String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
{
    let mut descriptors = [None; 2];
    for (i, (name, role)) in config.bootstrap.iter().enumerate() {
        let count = manifest
            .regions
            .iter()
            .map(|r| match &r.content {
                RegionContent::Container { children } => {
                    children.iter().filter(|e| e.name.as_str() == name).count()
                }
                _ => 0,
            })
            .sum::<usize>();
        if count != 1 {
            return Err(format!("bootstrap '{name}' must identify exactly one file"));
        }
        let (region, entry) = manifest
            .regions
            .iter()
            .find_map(|r| {
                if let RegionContent::Container { children } = &r.content {
                    children
                        .iter()
                        .find(|e| e.name.as_str() == name)
                        .map(|e| (r, e))
                } else {
                    None
                }
            })
            .ok_or_else(|| format!("bootstrap file '{name}' missing"))?;
        let EntryContent::File {
            file_type: FileType::StageCode,
            segments,
            ..
        } = &entry.content
        else {
            return Err(format!("bootstrap '{name}' is not stage code"));
        };
        if segments.len() != 1 {
            return Err(format!("bootstrap '{name}' must be a flat image"));
        }
        let seg = &segments[0];
        if !seg.flags.execute || seg.initialized_size != seg.loaded_size {
            return Err(format!(
                "bootstrap '{name}' must contain initialized executable bytes only"
            ));
        }
        let descriptor = BootstrapDescriptor {
            role: *role,
            compression: seg.compression,
            offset: u64::from(region.offset) + u64::from(entry.offset) + u64::from(seg.offset),
            stored_size: u64::from(seg.stored_size),
            loaded_size: u64::from(seg.initialized_size),
            load_addr: seg.load_addr,
            entry_offset: 0,
            // Stable compressed buffer + distinct decoder destination; no overlap.
            scratch_size: if seg.compression != Compression::None {
                u64::from(seg.stored_size) + u64::from(seg.initialized_size)
            } else {
                0
            },
            stored_digest: seg.stored_digest,
            loaded_digest: seg.loaded_digest,
        };
        if *role == BootstrapRole::Romstage
            && (descriptor.compression != Compression::None
                || !descriptor.offset.is_multiple_of(4096)
                || !descriptor.stored_size.is_multiple_of(4096)
                || descriptor.stored_size > 0x20_0000
                || !descriptor.load_addr.is_multiple_of(4096))
        {
            return Err(format!(
                "bootstrap romstage '{name}' must be uncompressed, <= 2 MiB, and 4 KiB aligned/padded (offset={:#x}, size={:#x}, load_addr={:#x})",
                descriptor.offset, descriptor.stored_size, descriptor.load_addr
            ));
        }
        descriptor
            .validate(u64::MAX)
            .map_err(|e| format!("invalid bootstrap '{name}': {e:?}"))?;
        descriptors[i] = Some(descriptor);
    }
    let key = keys.first().ok_or("boot root requires an Ed25519 key")?;
    if key.signature_kind() != Some(fstart_core::ffs::SignatureKind::Ed25519) {
        return Err("boot root revision 1 requires Ed25519; ECDSA roots unsupported".into());
    }
    let mut root = Root {
        security_version: config.security_version,
        fw_version: config.fw_version,
        image_family: config.image_family,
        key_id: u32::from(key.key_id),
        descriptors,
        directory: DirectoryRef {
            offset: u64::from(directory_offset),
            size: directory.len() as u64,
            digest: digest::hash_sha256(directory),
        },
        signature: [0; 64],
    };
    let bytes = root.encode();
    let signature = sign(&bytes[..SIGNED_SIZE])?;
    if signature.kind != fstart_core::ffs::SignatureKind::Ed25519 || signature.key_id != key.key_id
    {
        return Err("root signer must use the selected Ed25519 key".into());
    }
    fstart_crypto::verify::verify_signature(&bytes[..SIGNED_SIZE], &signature, key)
        .map_err(|e| format!("root signer verification: {e:?}"))?;
    root.signature = signature.signature_bytes();
    Ok(root.encode().to_vec())
}

/// Reserve disjoint compressed input and decoder destination. Do not construct
/// overlapping Rust slices, even for a decoder with an overlap-aware algorithm.
fn verify_in_place_lz4(
    compressed: &[u8],
    original_size: usize,
    _seg_name: &str,
    _file_name: &str,
) -> Result<u32, String> {
    original_size
        .checked_add(compressed.len())
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "LZ4 workspace exceeds u32".into())
}

/// Finalize a non-bootstrap, uncompressed initial stage (pins/ROM headers), then
/// rebuild its digests, the directory digest and root signature. No other bytes
/// can be changed by the callback, avoiding stale authenticated descriptors.
pub fn finalize_initial_stage<F, P>(
    built: &mut FfsImage,
    initial_name: &str,
    patch: P,
    sign: &F,
) -> Result<(), String>
where
    F: Fn(&[u8]) -> Result<Signature, String>,
    P: FnOnce(&mut [u8], &Root) -> Result<(), String>,
{
    let anchor = zerocopy::FromBytes::read_from_bytes(&built.anchor_bytes)
        .map_err(|_| "invalid locator block".to_string())?;
    let anchor: LocatorBlock = anchor;
    let root_start = anchor.root_offset.get() as usize;
    let mut root = Root::parse(
        built
            .image
            .get(root_start..root_start + ROOT_SIZE)
            .ok_or("root outside image")?,
    )
    .map_err(|e| format!("root parse: {e:?}"))?;
    let dir_start =
        usize::try_from(root.directory.offset).map_err(|_| "directory offset overflow")?;
    let dir_size = usize::try_from(root.directory.size).map_err(|_| "directory size overflow")?;
    let directory = built
        .image
        .get(
            dir_start
                ..dir_start
                    .checked_add(dir_size)
                    .ok_or("directory range overflow")?,
        )
        .ok_or("directory outside image")?;
    root.directory
        .verify_bytes(directory)
        .map_err(|e| format!("directory digest: {e:?}"))?;
    let mut manifest = crate::directory::DirectoryView::parse(directory)
        .and_then(|v| v.to_owned_manifest())
        .map_err(|e| format!("directory: {e:?}"))?;
    let (start, size) = manifest
        .regions
        .iter()
        .find_map(|region| {
            let RegionContent::Container { children } = &region.content else {
                return None;
            };
            children
                .iter()
                .find(|e| e.name.as_str() == initial_name)
                .map(|entry| (region, entry))
        })
        .ok_or("initial stage missing")
        .and_then(|(region, entry)| {
            let EntryContent::File { segments, .. } = &entry.content else {
                return Err("initial stage not a file");
            };
            if segments.len() != 1 || segments[0].compression != Compression::None {
                return Err("initial stage must be flat and uncompressed");
            }
            Ok((
                region.offset as usize + entry.offset as usize + segments[0].offset as usize,
                segments[0].stored_size as usize,
            ))
        })?;
    if root
        .descriptors
        .iter()
        .flatten()
        .any(|d| d.offset < (start + size) as u64 && d.offset + d.stored_size > start as u64)
    {
        return Err("cannot finalize a bootstrap target".into());
    }
    patch(
        built
            .image
            .get_mut(start..start + size)
            .ok_or("initial stage outside image")?,
        &root,
    )?;
    recompute_inline_file_digests(&built.image, &mut manifest, &[start])?;
    let directory = crate::directory::encode_manifest(&manifest)?;
    if directory.len() != dir_size {
        return Err("directory size changed during finalization".into());
    }
    built.image[dir_start..dir_start + dir_size].copy_from_slice(&directory);
    root.directory.digest = digest::hash_sha256(&directory);
    let signature = sign(&root.encode()[..SIGNED_SIZE])?;
    if signature.kind != fstart_core::ffs::SignatureKind::Ed25519
        || u32::from(signature.key_id) != root.key_id
    {
        return Err("invalid root signer".into());
    }
    root.signature = signature.signature_bytes();
    built.image[root_start..root_start + ROOT_SIZE].copy_from_slice(&root.encode());
    Ok(())
}

fn image_len(image: &[u8]) -> Result<u32, String> {
    u32::try_from(image.len()).map_err(|_| "image exceeds u32 directory offsets".into())
}
