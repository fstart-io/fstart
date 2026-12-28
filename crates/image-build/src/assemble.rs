use crate::build_plan::{BootImageFormat, FfsAssembly};
use crate::files::Files;
use crate::image_steps::ImageContext;
use crate::summary::{FlashArea, Placement};
use fstart_core::ffs::{
    Compression, FileType, SegmentFlags, SegmentKind, Signature, VerificationKey,
};
use fstart_core::memory::{FlashLayout, IntelIfdFlashLayout};
use fstart_core::{
    BoardConfig, FdtSource, FirmwareImagePolicy, PayloadKind, RunsFrom, StageLayout,
};
use fstart_ffs::builder::{
    BootRootConfig, ExternalInputFile, FfsImage, FfsImageConfig, FileAlignment,
    FinalizedExternalFile, InputFile, InputRegion, InputSegment, build_image_with_root_and_fixups,
    finalize_initial_stage,
};
use std::path::{Path, PathBuf};

use crate::StageBinary;

/// The FFS of a slot, next to RO's, if they differ.
pub(crate) const SLOT_EXTENSION: &str = "slot";

/// One FFS image step.
pub(crate) struct FfsStep<'a> {
    pub ctx: &'a ImageContext<'a>,
    pub image: &'a FfsAssembly,
    /// The SMM image the plan's unit produced.
    pub smm_image: Option<&'a [u8]>,
    /// The signed root opens the image, where an x86 prolog looks for it.
    pub root_at_start: bool,
    /// Release and deployed slot capacity for a signed update.
    pub capsule: Option<(crate::image_steps::Release, u32)>,
}

impl FfsStep<'_> {
    /// Collect the files, lay them out, sign them and write the image.
    pub(crate) fn assemble(&self) -> Result<PathBuf, String> {
        let ctx = self.ctx;
        let config = &self.image.config(ctx.board_name)?;
        let (signing_key, verification_key) = load_signing_key(ctx.files, ctx.signing_key, config)?;

        let mut ro_files = self.stage_files(config)?;
        self.add_data_files(config, &mut ro_files)?;
        self.add_payload(config, &mut ro_files)?;
        let fit_enabled = matches!(&config.microcode, Some(fstart_core::board::MicrocodeConfig::Intel(mc)) if mc.fit);
        let fit_plan = if fit_enabled {
            if !config.full_flash_image
                || !matches!(
                    config.platform,
                    fstart_core::Platform::X86 | fstart_core::Platform::X86_64
                )
                || config.build.flash_image.is_some()
            {
                return Err("Intel FIT requires a single-bank x86 full-flash image".into());
            }
            let elf = ctx
                .files
                .read(&ctx.stages[0].path)
                .map_err(|e| format!("FIT reset ELF: {e}"))?;
            crate::intel_fit::validate_pointer_section(&elf)?;
            Some(crate::intel_fit::Plan::prepare(&mut ro_files)?)
        } else {
            None
        };
        let image_config = FfsImageConfig {
            keys: vec![verification_key],
            regions: ffs_input_regions(config, ro_files)?,
        };

        let family_digest = fstart_crypto::digest::hash_sha256(config.name.as_bytes());
        let root_config = BootRootConfig {
            image_family: family_digest[..16].try_into().unwrap(),
            security_version: self.capsule.map_or(0, |(v, _)| v.security),
            fw_version: self.capsule.map_or(0, |(v, _)| v.firmware.get()),
            bootstrap: (self.image.bootstrap.iter())
                .map(|(name, role)| (name.clone(), role.wire()))
                .collect(),
            root_at_start: self.root_at_start,
        };
        eprintln!(
            "[fstart] firmware version {}, security version {}",
            root_config.fw_version, root_config.security_version
        );
        let sign = |manifest_bytes: &[u8]| sign_with_p384(&signing_key, manifest_bytes);
        let mut resolved_fit = None;
        let mut alignments: Vec<FileAlignment> = (self.image.file_alignments.iter())
            .map(|req| FileAlignment {
                file: req.file.clone(),
                alignment: req.alignment,
            })
            .collect();
        if fit_enabled {
            alignments.push(FileAlignment {
                file: crate::intel_fit::NAME.into(),
                alignment: 16,
            });
        }
        let mut ffs_image = build_image_with_root_and_fixups(
            &image_config,
            &root_config,
            &alignments,
            |files| {
                if let Some(plan) = &fit_plan {
                    let image = firmware_image_from_policy(config)?
                        .ok_or("FIT requires a firmware mapping")?;
                    let (patches, resolved) = plan.resolve(files, image, &ctx.stages[0].name)?;
                    resolved_fit = Some(resolved);
                    Ok(patches)
                } else {
                    Ok(vec![])
                }
            },
            &sign,
        )?;

        if self.image.boot_image_format == BootImageFormat::AllwinnerEgon {
            finalize_egon(&mut ffs_image, ctx.stages, &sign)?;
        }
        let finalized_initial = if fit_enabled {
            if ffs_image.external_files.len() != 1 {
                return Err("FIT requires exactly one sealed external reset image".into());
            }
            Some(&ffs_image.external_files[0])
        } else {
            None
        };
        let image_bytes = &ffs_image.image;
        if let Some(region) = config
            .build
            .reserved_regions
            .iter()
            .find(|region| (region.offset as usize) < image_bytes.len())
        {
            return Err(format!(
                "FFS blob ({:#x} bytes) reaches reserved flash region '{}' at {:#x}",
                image_bytes.len(),
                region.name,
                region.offset
            ));
        }

        ctx.files
            .create_dir_all(ctx.output_dir)
            .map_err(|e| format!("failed to create output dir: {e}"))?;
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let identities = ffs_image.patched_inputs.iter().map(|input| format!(
            "region={:?} file={:?} segment={} patched_input_sha256={} constant_trust_sha256={}\n",
            input.region, input.file, input.segment, hex(&input.sha256), hex(&input.trust_sha256),
        )).collect::<String>();
        ctx.files
            .write(
                &ctx.output_dir.join(format!("{}.inputs.txt", config.name)),
                identities.as_bytes(),
            )
            .map_err(|e| format!("write patched artifact identities: {e}"))?;
        let image_path = ctx.output_dir.join(format!("{}.ffs", config.name));
        ctx.files
            .write(&image_path, image_bytes)
            .map_err(|e| format!("failed to write FFS image: {e}"))?;

        let slot_bytes;
        let slot_bytes = if self.image.slot_stages.is_empty() {
            image_bytes
        } else {
            slot_bytes = self.slot_ffs(image_config, &root_config, &sign)?;
            ctx.files
                .write(&image_path.with_extension(SLOT_EXTENSION), &slot_bytes)?;
            &slot_bytes
        };
        if let Some((_, size)) = self.capsule {
            if slot_bytes.len() > size as usize {
                return Err(format!(
                    "FFS image ({:#x} bytes) exceeds the {size:#x}-byte update slot",
                    slot_bytes.len()
                ));
            }
            let mut slot = slot_bytes.to_vec();
            slot.resize(size as usize, fstart_ffs::slot_state::ERASED_BYTE);
            let path = image_path.with_extension("cap");
            ctx.files
                .write(&path, &crate::capsule::sign(&slot, &signing_key)?)?;
            eprintln!("[fstart] signed update: {}", path.display());
        }
        let (out_path, placement) = if config.full_flash_image {
            let full_flash = FullFlashInput {
                files: ctx.files,
                config,
                bootblock_elf: &ctx.stages[0].path,
                bootblock_bin: &ctx.stages[0].run_path,
                ffs_data: image_bytes,
                trust_bytes: &ffs_image.trust_bytes,
                finalized_initial,
                fit: resolved_fit.as_ref(),
                ffs_anchor_offset: ffs_image.anchor_offset,
                ffs_path: &image_path,
            };
            create_full_flash_image(full_flash)?
        } else {
            (image_path, Placement::bare())
        };

        let manifest = {
            let reader = fstart_ffs::FfsReader::new(image_bytes);
            let anchor = reader
                .read_anchor(ffs_image.anchor_offset)
                .map_err(|e| format!("failed to re-read FFS anchor: {e:?}"))?;
            reader
                .read_manifest(&anchor)
                .map_err(|e| format!("failed to re-read FFS manifest: {e:?}"))?
        };
        let file_size = ctx
            .files
            .len(&out_path)
            .map_err(|e| format!("failed to stat {}: {e}", out_path.display()))?;
        let shown_path = out_path
            .strip_prefix(ctx.workspace_root)
            .unwrap_or(&out_path);
        eprint!(
            "\n{}",
            crate::summary::render(
                &shown_path.display().to_string(),
                file_size,
                image_bytes.len() as u64,
                &manifest,
                &placement,
            )
        );

        Ok(out_path)
    }

    /// The linked stages. An external one is only in the image's container.
    fn stage_files(&self, config: &BoardConfig) -> Result<Vec<InputFile>, String> {
        let ctx = self.ctx;
        let read = |stage: &StageBinary| {
            ctx.files
                .read(Path::new(&stage.run_path))
                .map_err(|e| format!("failed to read {}: {e}", stage.run_path.display()))
        };
        let file = |name: &str, data, load_addr, compression| InputFile {
            name: name.to_string(),
            file_type: FileType::StageCode,
            segments: vec![InputSegment {
                name: ".flat".to_string(),
                kind: SegmentKind::Code,
                data,
                mem_size: None,
                load_addr,
                compression,
                flags: SegmentFlags::CODE,
            }],
        };
        let stages = match &config.stages {
            StageLayout::Monolithic(mono) if mono.external => return Ok(vec![]),
            StageLayout::Monolithic(mono) => {
                let compression = self.image.stage_compression.unwrap_or(Compression::None);
                let data = read(&ctx.stages[0])?;
                return Ok(vec![file("stage", data, mono.load_addr, compression)]);
            }
            StageLayout::MultiStage(stages) => stages,
        };
        let mut ro_files = Vec::new();
        for (i, stage) in ctx.stages.iter().enumerate() {
            let mut compression = Compression::None;
            if i != 0 {
                compression = stages
                    .iter()
                    .find(|config| config.name.as_str() == stage.name)
                    .ok_or_else(|| format!("stage '{}' missing from board config", stage.name))?
                    .compression;
                if compression != Compression::None
                    && !stage_loaded_via_stage_load(stages, &stage.name)
                {
                    return Err(format!(
                        "stage '{}' requests {:?} compression but is not loaded by the stage-load helper",
                        stage.name, compression
                    ));
                }
            }
            let mut data = read(stage)?;
            if i == 0 && self.image.boot_image_format == BootImageFormat::AllwinnerEgon {
                crate::image::egon::prepare_image(&mut data)?;
            }
            ro_files.push(file(&stage.name, data, stage.load_addr, compression));
        }
        Ok(ro_files)
    }

    /// The FFS of a slot whose stages RO's FFS does not have
    /// ([`FfsAssembly::slot_stages`]): RO's files, and the stages.
    fn slot_ffs(
        &self,
        mut config: FfsImageConfig,
        root: &BootRootConfig,
        sign: &impl Fn(&[u8]) -> Result<Signature, String>,
    ) -> Result<Vec<u8>, String> {
        let ctx = self.ctx;
        let [InputRegion::Container { files, .. }] = config.regions.as_mut_slice() else {
            return Err("the FFS of a slot has one region".into());
        };
        for name in self.image.slot_stages.iter().rev() {
            let stage = (ctx.stages.iter())
                .find(|stage| stage.name == *name)
                .ok_or_else(|| format!("stage unit {name} was not built"))?;
            files.insert(
                0,
                InputFile {
                    name: name.clone(),
                    file_type: FileType::StageCode,
                    segments: vec![InputSegment {
                        name: ".flat".into(),
                        kind: SegmentKind::Code,
                        data: ctx.files.read(&stage.run_path)?,
                        mem_size: None,
                        load_addr: stage.load_addr,
                        compression: self.image.stage_compression.unwrap_or(Compression::None),
                        flags: SegmentFlags::CODE,
                    }],
                },
            );
        }
        let root = BootRootConfig {
            image_family: root.image_family,
            security_version: root.security_version,
            fw_version: root.fw_version,
            root_at_start: true,
            bootstrap: (self.image.slot_stages.iter())
                .map(|name| (name.clone(), fstart_ffs::root::BootstrapRole::Mainstage))
                .collect(),
        };
        Ok(build_image_with_root_and_fixups(&config, &root, &[], |_| Ok(vec![]), sign)?.image)
    }

    /// Microcode, the board's data files and the SMM image.
    fn add_data_files(
        &self,
        config: &BoardConfig,
        ro_files: &mut Vec<InputFile>,
    ) -> Result<(), String> {
        let ctx = self.ctx;
        if let Some(ref microcode) = config.microcode {
            assemble_microcode(
                ctx.files,
                microcode,
                ctx.workspace_root,
                ctx.board_dir,
                ro_files,
            )?;
        }

        let mut data_file = |name: String, data: Vec<u8>| {
            ro_files.push(InputFile {
                name,
                file_type: FileType::Data,
                segments: vec![InputSegment {
                    name: ".data".to_string(),
                    kind: SegmentKind::ReadOnlyData,
                    data,
                    mem_size: None,
                    load_addr: 0,
                    compression: Compression::None,
                    flags: SegmentFlags::RODATA,
                }],
            });
        };
        // Board-shipped files and files from the image configuration use the
        // same authenticated data-file path.
        for name in &config.data_assets {
            let path = ctx.board_dir.join(name.as_str());
            let data = ctx
                .files
                .read(Path::new(&path))
                .map_err(|e| format!("failed to read data asset {name}: {e}"))?;
            data_file(name.as_str().to_string(), data);
        }
        for asset in &config.file_assets {
            let path = Path::new(asset.path.as_str());
            let data = ctx
                .files
                .read_named(ctx.workspace_root, path)
                .map_err(|e| format!("failed to read data asset {}: {e}", path.display()))?;
            data_file(asset.name.as_str().to_string(), data);
        }
        if let Some(bytes) = self.smm_image {
            data_file(
                fstart_core::ffs::SMM_IMAGE_ASSET.to_string(),
                bytes.to_vec(),
            );
        }
        Ok(())
    }

    /// The payload with its firmware and device tree.
    fn add_payload(
        &self,
        config: &BoardConfig,
        ro_files: &mut Vec<InputFile>,
    ) -> Result<(), String> {
        let ctx = self.ctx;
        let kernel = ctx.input(FfsAssembly::KERNEL)?;
        let firmware = ctx.input(FfsAssembly::FIRMWARE)?;
        let fit = ctx.input(FfsAssembly::FIT)?;
        let dtb = ctx.input(FfsAssembly::DTB)?;
        if !ctx.payload_files.is_empty()
            && !matches!(
                config.payload.as_ref().map(|p| &p.kind),
                Some(PayloadKind::Coreboot { .. })
            )
        {
            return Err("--payload-file is only for coreboot payloads".into());
        }
        if let Some(ref payload) = config.payload {
            let input_path = |file: Option<&str>| {
                (kernel.as_ref())
                    .map(PathBuf::from)
                    .or_else(|| file.map(|name| ctx.board_dir.join(name)))
            };
            match &payload.kind {
                PayloadKind::FitImage(image) => assemble_fit_payload(
                    ctx.files,
                    payload,
                    image,
                    ctx.board_dir,
                    fit.as_deref().or(kernel.as_deref()),
                    ro_files,
                )?,
                PayloadKind::Coreboot { file } => {
                    let elf = input_path(file.as_deref())
                        .ok_or("coreboot payload needs its ELF (--kernel)")?;
                    crate::coreboot_payload::add(
                        ctx.files,
                        payload.compression,
                        &elf,
                        ctx.payload_files,
                        ro_files,
                    )?;
                }
                PayloadKind::CustomElf { file } => {
                    let elf = input_path(file.as_deref())
                        .ok_or("ELF payload needs its ELF (--kernel)")?;
                    crate::elf_payload::add(ctx.files, payload.compression, &elf, ro_files)?;
                }
                PayloadKind::LinuxBoot(linux) => {
                    add_firmware_blob(
                        ctx.files,
                        payload,
                        ctx.board_dir,
                        firmware.as_deref(),
                        ro_files,
                    )?;
                    assemble_linux_payload(
                        ctx.files,
                        linux,
                        payload.compression,
                        input_path(linux.kernel_file.as_deref()),
                        ro_files,
                    )?;
                }
                PayloadKind::UefiPayload | PayloadKind::Shell => {
                    add_firmware_blob(
                        ctx.files,
                        payload,
                        ctx.board_dir,
                        firmware.as_deref(),
                        ro_files,
                    )?;
                }
            }

            if let FdtSource::Override(ref dtb_name) = payload.fdt {
                let dtb_path = dtb
                    .as_ref()
                    .map_or_else(|| ctx.board_dir.join(dtb_name.as_str()), PathBuf::from);
                if ctx.files.exists(&dtb_path) {
                    let dtb_data = ctx
                        .files
                        .read(&dtb_path)
                        .map_err(|e| format!("failed to read DTB {}: {e}", dtb_path.display()))?;
                    let dtb_load_addr = payload.dtb_addr.unwrap_or(0);

                    ro_files.push(InputFile {
                        name: dtb_name.to_string(),
                        file_type: FileType::Fdt,
                        segments: vec![InputSegment {
                            name: ".fdt".to_string(),
                            kind: SegmentKind::ReadOnlyData,
                            data: dtb_data,
                            mem_size: None,
                            load_addr: dtb_load_addr,
                            compression: Compression::None,
                            flags: SegmentFlags::RODATA,
                        }],
                    });
                } else {
                    eprintln!("[fstart] warning: DTB not found: {}", dtb_path.display());
                }
            }
        }
        Ok(())
    }
}

/// Bind the eGON initial stage to its successor in the packed image, and
/// checksum its header.
fn finalize_egon(
    ffs_image: &mut FfsImage,
    stage_binaries: &[StageBinary],
    sign: &impl Fn(&[u8]) -> Result<Signature, String>,
) -> Result<(), String> {
    let total_size = u32::try_from(ffs_image.image.len()).map_err(|_| "image exceeds u32")?;
    let initial_name = stage_binaries
        .first()
        .ok_or("missing initial stage")?
        .name
        .as_str();
    let next_location = stage_binaries
        .get(1)
        .and_then(|next| ffs_image.file_data.iter().find(|f| f.name == next.name))
        .cloned();
    finalize_initial_stage(
        ffs_image,
        initial_name,
        |initial, root| {
            if initial.len() < 0x38 {
                return Err("initial stage too small for eGON header".into());
            }
            let placeholders: Vec<usize> = initial
                .windows(160)
                .enumerate()
                .filter_map(|(i, b)| (b[..8] == *b"FSTPIN01" && b[8..] == [0; 152]).then_some(i))
                .collect();
            if stage_binaries.len() > 1 {
                if placeholders.len() != 1 {
                    return Err(format!(
                        "initial stage requires exactly one bootstrap pin (found {})",
                        placeholders.len()
                    ));
                }
                let descriptor = root
                    .descriptors
                    .iter()
                    .flatten()
                    .find(|d| d.role == fstart_ffs::root::BootstrapRole::Mainstage)
                    .ok_or("root missing mainstage descriptor")?;
                let offset = placeholders[0];
                initial[offset..offset + 160].copy_from_slice(&descriptor.encode());
                let next = next_location.as_ref().ok_or("next stage data missing")?;
                let (hdr, _) = zerocopy::FromBytes::mut_from_prefix(initial)
                    .map_err(|_| "initial stage too small for eGON header")?;
                let hdr: &mut crate::image::egon::EgonBootHeader = hdr;
                hdr.next_data_offset = zerocopy::little_endian::U32::new(next.data_offset);
                hdr.next_data_size = zerocopy::little_endian::U32::new(next.data_size);
            }
            let bootblock_size = {
                let (hdr, _) = zerocopy::FromBytes::mut_from_prefix(initial)
                    .map_err(|_| "initial stage too small for eGON header")?;
                let hdr: &mut crate::image::egon::EgonBootHeader = hdr;
                hdr.total_image_size = zerocopy::little_endian::U32::new(total_size);
                hdr.length.get()
            };
            crate::image::egon::patch_ffs(initial, bootblock_size)
        },
        sign,
    )
}

fn ffs_input_regions(
    config: &BoardConfig,
    ro_files: Vec<InputFile>,
) -> Result<Vec<InputRegion>, String> {
    let has_mutable = !config.build.mutable_regions.is_empty();
    if has_mutable && !config.full_flash_image {
        return Err("mutable flash prefixes require a full-flash image".into());
    }
    let reserved = &config.build.reserved_regions;
    if !reserved.is_empty()
        && (!config.full_flash_image || has_mutable || config.memory.flash_layout.is_some())
    {
        return Err(
            "reserved flash regions need a full-flash image without a flash layout or mutable prefix"
                .into(),
        );
    }
    let Some(FlashLayout::IntelIfd(layout)) = &config.memory.flash_layout else {
        if config.full_flash_image {
            let flash_image = firmware_image_from_policy(config)?.ok_or_else(|| {
                "full_flash_image requires a firmware image build policy".to_string()
            })?;
            let flash_size = flash_image.size;
            let flash_size_u32 = u32::try_from(flash_size)
                .map_err(|_| format!("flash size {flash_size:#x} exceeds FFS u32 limits"))?;
            if has_mutable {
                return cached_ro_regions(config, ro_files, flash_size_u32, 0);
            }
            let (files, external_files) =
                externalize_xip_bootblock(config, ro_files, flash_size_u32)?;
            if !reserved.is_empty() {
                if !external_files.is_empty() {
                    return Err("reserved flash regions need a bottom-aligned bootblock".into());
                }
                return reserved_raw_regions(files, reserved, flash_size_u32);
            }
            if !external_files.is_empty() {
                return Ok(vec![InputRegion::Container {
                    name: "ro".to_string(),
                    files,
                    external_files,
                    size: Some(flash_size_u32),
                }]);
            }
            return Ok(vec![InputRegion::container("ro", files)]);
        }
        return Ok(vec![InputRegion::container("ro", ro_files)]);
    };

    let bios = layout
        .bios_region()
        .ok_or_else(|| "Intel IFD flash_layout requires a BIOS region".to_string())?;
    if bios.size == 0 {
        return Err("Intel IFD BIOS region must not be empty".to_string());
    }

    let mut regions = Vec::new();
    // The legacy directory also described physical flash outside BIOS.
    // Extended layouts can have 16 FLREGs, more than the runtime FFS can
    // hold. Their physical map lives in the IFD and assembly report; only
    // BIOS contents belong in the FFS. Keep existing legacy images stable.
    if layout.version == fstart_core::memory::IfdVersion::V1 {
        regions.extend(
            layout
                .regions
                .as_slice()
                .iter()
                .map(|region| InputRegion::ExternalRaw {
                    name: region.kind.as_str().to_string(),
                    offset: region.offset,
                    size: region.size,
                    fill: 0xff,
                }),
        );
    }
    if has_mutable {
        regions.extend(cached_ro_regions(config, ro_files, bios.size, bios.offset)?);
        if regions.len() > fstart_core::ffs::MAX_IMAGE_REGIONS {
            return Err("mutable flash regions exceed FFS region capacity".into());
        }
        return Ok(regions);
    }
    let (files, external_files) = externalize_xip_bootblock(config, ro_files, bios.size)?;

    regions.push(InputRegion::Container {
        name: "ro".to_string(),
        files,
        external_files,
        size: Some(bios.size),
    });

    Ok(regions)
}

/// The RO container, then the reserved regions at their fixed offsets. The
/// assembler checks that the FFS blob ends below them.
fn reserved_raw_regions(
    files: Vec<InputFile>,
    reserved: &[fstart_core::board::ReservedFlashRegion],
    image_size: u32,
) -> Result<Vec<InputRegion>, String> {
    if reserved.len() >= fstart_core::ffs::MAX_IMAGE_REGIONS {
        return Err("reserved flash regions leave no FFS region for RO".into());
    }
    let mut regions = vec![InputRegion::container("ro", files)];
    for (index, region) in reserved.iter().enumerate() {
        let end = region
            .offset
            .checked_add(region.size)
            .filter(|&end| region.size > 0 && end <= image_size)
            .ok_or_else(|| {
                format!(
                    "reserved flash region '{}' is outside the image",
                    region.name
                )
            })?;
        let clash = reserved[..index].iter().any(|other| {
            other.name.eq_ignore_ascii_case(&region.name)
                || (other.offset < end && region.offset < other.offset + other.size)
        });
        if region.name.is_empty() || region.name.eq_ignore_ascii_case("ro") || clash {
            return Err(format!(
                "reserved flash region '{}' repeats a name or overlaps another",
                region.name
            ));
        }
        regions.push(InputRegion::ExternalRaw {
            name: region.name.to_string(),
            offset: region.offset,
            size: region.size,
            fill: 0xff,
        });
    }
    Ok(regions)
}

/// Platform-supplied mutable regions physically prefix the firmware image;
/// RO offsets must be relative to its shortened container,
/// while linked external load addresses stay fixed.
fn cached_ro_regions(
    config: &BoardConfig,
    files: Vec<InputFile>,
    bios_size: u32,
    physical_offset: u32,
) -> Result<Vec<InputRegion>, String> {
    let mutable = &config.build.mutable_regions;
    let prefix = fstart_core::board::mutable_prefix_size(mutable, physical_offset)?;
    if mutable.len() >= fstart_core::ffs::MAX_IMAGE_REGIONS {
        return Err("mutable flash regions leave no FFS region for RO".into());
    }
    let ro_size = bios_size
        .checked_sub(prefix)
        .filter(|&n| n > 4096)
        .ok_or("mutable flash regions leave no RO/reset capacity")?;
    let (files, mut external_files) = externalize_xip_bootblock(config, files, bios_size)?;
    if external_files.is_empty() {
        return Err("mutable flash regions require an external top-aligned XIP bootblock".into());
    }
    for file in &mut external_files {
        file.offset = file
            .offset
            .checked_sub(prefix)
            .ok_or("mutable flash regions overlap the bootblock")?;
    }
    let mut regions: Vec<InputRegion> = mutable
        .iter()
        .map(|region| InputRegion::Raw {
            name: region.name.to_string(),
            size: region.size,
            fill: 0xff,
        })
        .collect();
    regions.push(InputRegion::Container {
        name: "ro".into(),
        files,
        external_files,
        size: Some(ro_size),
    });
    Ok(regions)
}

fn externalize_xip_bootblock(
    config: &BoardConfig,
    mut files: Vec<InputFile>,
    container_size: u32,
) -> Result<(Vec<InputFile>, Vec<ExternalInputFile>), String> {
    let first_stage_is_xip = match &config.stages {
        StageLayout::MultiStage(stages) => stages
            .first()
            .is_some_and(|stage| stage.runs_from == RunsFrom::Rom),
        _ => false,
    };
    if !config.platform.is_x86() || !first_stage_is_xip || files.is_empty() {
        return Ok((files, Vec::new()));
    }

    let image_base = if let Some(FlashLayout::IntelIfd(layout)) = &config.memory.flash_layout {
        layout
            .bios_base()
            .ok_or_else(|| "Intel IFD flash_layout requires a BIOS region".to_string())?
    } else {
        firmware_image_from_policy(config)?
            .and_then(|image| image.contiguous_window())
            .map(|window| window.cpu_base)
            .ok_or_else(|| {
                "x86 XIP bootblock requires a contiguous firmware image build policy".to_string()
            })?
    };
    let mut bootblock = files.remove(0);
    let bootblock_size = input_file_stored_size(&bootblock)?;
    if bootblock_size > container_size {
        return Err(format!(
            "bootblock size {bootblock_size:#x} exceeds container size {container_size:#x}"
        ));
    }
    let bootblock_offset = container_size - bootblock_size;

    let mut segment_offset = 0u64;
    for segment in &mut bootblock.segments {
        segment.load_addr = image_base + u64::from(bootblock_offset) + segment_offset;
        segment_offset += u64::try_from(segment.data.len()).map_err(|_| {
            format!(
                "file '{}' segment '{}' is too large",
                bootblock.name, segment.name
            )
        })?;
    }

    Ok((
        files,
        vec![ExternalInputFile {
            name: bootblock.name,
            file_type: bootblock.file_type,
            offset: bootblock_offset,
            segments: bootblock.segments,
        }],
    ))
}

fn firmware_image_from_policy(
    config: &BoardConfig,
) -> Result<Option<fstart_core::services::FirmwareImage>, String> {
    match config.build.firmware_image {
        FirmwareImagePolicy::None => Ok(None),
        FirmwareImagePolicy::MemoryMapped { cpu_base, size } => Ok(Some(
            fstart_core::services::FirmwareImage::single_window(cpu_base, size),
        )),
        FirmwareImagePolicy::Auto => Ok(config
            .memory
            .firmware_window()
            .map(|(base, size)| fstart_core::services::FirmwareImage::single_window(base, size))),
    }
}

fn input_file_stored_size(file: &InputFile) -> Result<u32, String> {
    file.segments.iter().try_fold(0u32, |acc, segment| {
        let len = u32::try_from(segment.data.len()).map_err(|_| {
            format!(
                "file '{}' segment '{}' is too large",
                file.name, segment.name
            )
        })?;
        acc.checked_add(len)
            .ok_or_else(|| format!("file '{}' size overflows u32", file.name))
    })
}

#[derive(Clone, Copy)]
struct FullFlashInput<'a> {
    files: &'a dyn Files,
    config: &'a BoardConfig,
    bootblock_elf: &'a Path,
    bootblock_bin: &'a Path,
    ffs_data: &'a [u8],
    trust_bytes: &'a [u8; fstart_core::ffs::trust::TRUST_SIZE],
    ffs_anchor_offset: usize,
    ffs_path: &'a Path,
    finalized_initial: Option<&'a FinalizedExternalFile>,
    fit: Option<&'a crate::intel_fit::Resolved>,
}

/// Compose a non-x86 XIP image from the linked stage and its separate FFS
/// window. The two windows are board data: no board-name dispatch is needed.
#[expect(clippy::too_many_arguments, reason = "the full-flash inputs, unpacked")]
fn create_xip_flash_image(
    files: &dyn Files,
    config: &BoardConfig,
    bootblock_elf: &Path,
    bootblock_bin: &Path,
    ffs_data: &[u8],
    trust_bytes: &[u8; fstart_core::ffs::trust::TRUST_SIZE],
    ffs_anchor_offset: usize,
    ffs_path: &Path,
) -> Result<(PathBuf, Placement), String> {
    let flash_image = config
        .build
        .flash_image
        .and_then(policy_window)
        .and_then(|image| image.contiguous_window())
        .ok_or_else(|| "XIP flash image requires a contiguous flash_image policy".to_string())?;
    let ffs_image = firmware_image_from_policy(config)?
        .and_then(|image| image.contiguous_window())
        .ok_or_else(|| "XIP flash image requires a contiguous firmware image policy".to_string())?;
    let flash_end = flash_image
        .cpu_base
        .checked_add(flash_image.size)
        .ok_or_else(|| "XIP flash image window overflows".to_string())?;
    let ffs_end = ffs_image
        .cpu_base
        .checked_add(ffs_image.size)
        .ok_or_else(|| "FFS window overflows".to_string())?;
    if ffs_image.cpu_base < flash_image.cpu_base || ffs_end > flash_end {
        return Err("FFS window lies outside the composite flash image".to_string());
    }
    if ffs_data.len() > ffs_image.size as usize {
        return Err(format!(
            "FFS image ({} bytes) exceeds its firmware window ({} bytes)",
            ffs_data.len(),
            ffs_image.size
        ));
    }

    let elf_data = files.read(Path::new(bootblock_elf)).map_err(|e| {
        format!(
            "failed to read bootblock ELF {}: {e}",
            bootblock_elf.display()
        )
    })?;
    let segments = crate::elf::load_segments(&elf_data, bootblock_elf)?;
    let mut image = vec![0xff; flash_image.size as usize];
    let mut stage_segment_count = 0;
    for segment in segments.into_iter().filter(|segment| segment.filesz != 0) {
        let segment_end = segment
            .paddr
            .checked_add(segment.filesz)
            .ok_or_else(|| "stage ELF segment address overflows".to_string())?;
        if segment.paddr < flash_image.cpu_base || segment_end > flash_end {
            continue;
        }
        let dst_start = usize::try_from(segment.paddr - flash_image.cpu_base)
            .map_err(|_| "stage ELF segment offset is too large".to_string())?;
        let size = usize::try_from(segment.filesz)
            .map_err(|_| "stage ELF segment size is too large".to_string())?;
        let src_start = usize::try_from(segment.offset)
            .map_err(|_| "stage ELF segment file offset is too large".to_string())?;
        let src_end = src_start
            .checked_add(size)
            .ok_or_else(|| "stage ELF segment file range overflows".to_string())?;
        if src_end > elf_data.len() {
            return Err("stage ELF segment extends past end of file".to_string());
        }
        image[dst_start..dst_start + size].copy_from_slice(&elf_data[src_start..src_end]);
        stage_segment_count += 1;
    }
    let ffs_start = usize::try_from(ffs_image.cpu_base - flash_image.cpu_base)
        .map_err(|_| "FFS offset is too large".to_string())?;
    if stage_segment_count == 0 {
        // A RAM-linked stage is still flashed at offset zero for its reset
        // stub to relocate. Its flat binary is already contiguous by PT_LOAD
        // address, unlike an ELF whose addresses intentionally lie in RAM.
        let stage = files.read(Path::new(bootblock_bin)).map_err(|e| {
            format!(
                "failed to read RAM-linked bootblock binary {}: {e}",
                bootblock_bin.display()
            )
        })?;
        if stage.len() > ffs_start {
            return Err(format!(
                "RAM-linked stage ({} bytes) overlaps the FFS window at {ffs_start:#x}",
                stage.len()
            ));
        }
        image[..stage.len()].copy_from_slice(&stage);
    }

    let ffs_end = ffs_start
        .checked_add(ffs_data.len())
        .ok_or_else(|| "FFS range overflows composite flash image".to_string())?;
    image[ffs_start..ffs_end].copy_from_slice(ffs_data);
    if ffs_start != 0 {
        // Two-bank placement has a separate uncompressed reset copy. In the
        // single-bank packed case the builder already finalized the initial
        // stage at offset zero, including its locator and constant policy.
        patch_initial_trust(&mut image[..ffs_start], trust_bytes);
        patch_stage_anchor(&mut image, ffs_data, ffs_anchor_offset)?;
    }

    let mib = image.len() / (1024 * 1024);
    let out_path = ffs_path.with_file_name(format!("{}-{mib}m.pflash", config.name));
    files.write(&out_path, &image).map_err(|e| {
        format!(
            "failed to write XIP flash image {}: {e}",
            out_path.display()
        )
    })?;
    Ok((
        out_path,
        Placement {
            areas: vec![
                FlashArea::new("stage", 0u64, ffs_start as u64),
                FlashArea::new("ffs", ffs_start as u64, ffs_image.size),
            ],
            ffs_offset: ffs_start as u64,
        },
    ))
}

/// Patch only the uncompressed initial extent, with the identical constant
/// policy used by the builder before hashing external/inline file inputs.
fn patch_initial_trust(
    initial: &mut [u8],
    trust_bytes: &[u8; fstart_core::ffs::trust::TRUST_SIZE],
) {
    use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
    let mut placeholder = [0; TRUST_SIZE];
    TrustBlock::placeholder().write_to(&mut placeholder);
    for offset in (0..initial.len().saturating_sub(TRUST_SIZE - 1)).step_by(8) {
        if initial[offset..offset + TRUST_SIZE] == placeholder {
            initial[offset..offset + TRUST_SIZE].copy_from_slice(trust_bytes);
        }
    }
}

fn patch_stage_anchor(
    image: &mut [u8],
    ffs_data: &[u8],
    ffs_anchor_offset: usize,
) -> Result<(), String> {
    let anchor_size = fstart_core::ffs::LOCATOR_SIZE;
    let anchor_end = ffs_anchor_offset
        .checked_add(anchor_size)
        .ok_or_else(|| "FFS anchor range overflows".to_string())?;
    let anchor = ffs_data
        .get(ffs_anchor_offset..anchor_end)
        .ok_or_else(|| "FFS anchor lies outside the FFS image".to_string())?;
    let placeholder = fstart_core::ffs::LocatorBlock::placeholder();
    let placeholder = unsafe {
        core::slice::from_raw_parts(
            &placeholder as *const fstart_core::ffs::LocatorBlock as *const u8,
            anchor_size,
        )
    };
    let offset = image
        .windows(anchor_size)
        .position(|window| window == placeholder)
        .ok_or_else(|| "stage anchor placeholder not found in composite flash image".to_string())?;
    image[offset..offset + anchor_size].copy_from_slice(anchor);
    Ok(())
}

fn policy_window(
    policy: fstart_core::FirmwareImagePolicy,
) -> Option<fstart_core::services::FirmwareImage> {
    match policy {
        fstart_core::FirmwareImagePolicy::MemoryMapped { cpu_base, size } => Some(
            fstart_core::services::FirmwareImage::single_window(cpu_base, size),
        ),
        fstart_core::FirmwareImagePolicy::Auto | fstart_core::FirmwareImagePolicy::None => None,
    }
}

fn create_full_flash_image(input: FullFlashInput<'_>) -> Result<(PathBuf, Placement), String> {
    let FullFlashInput {
        files,
        config,
        bootblock_elf,
        bootblock_bin,
        ffs_data,
        trust_bytes,
        ffs_anchor_offset,
        ffs_path,
        finalized_initial,
        fit,
    } = input;

    if let Some(FlashLayout::IntelIfd(layout)) = &config.memory.flash_layout {
        return create_intel_ifd_flash_image(input, layout);
    }

    if config.build.flash_image.is_some() {
        return create_xip_flash_image(
            files,
            config,
            bootblock_elf,
            bootblock_bin,
            ffs_data,
            trust_bytes,
            ffs_anchor_offset,
            ffs_path,
        );
    }

    let (flash_base, flash_size) = match &config.memory.flash_layout {
        Some(FlashLayout::X86Legacy(layout)) => (layout.base(), layout.size() as usize),
        Some(FlashLayout::IntelIfd(_)) => unreachable!("IFD layout handled above"),
        None => {
            let flash_image = firmware_image_from_policy(config)?.ok_or_else(|| {
                "full_flash_image requires a firmware image build policy".to_string()
            })?;
            let flash_window = flash_image.contiguous_window().ok_or_else(|| {
                "full_flash_image requires a contiguous firmware image window".to_string()
            })?;
            (flash_window.cpu_base, flash_image.size as usize)
        }
    };

    if ffs_data.len() > flash_size {
        return Err(format!(
            "FFS image ({} bytes) exceeds flash size ({} bytes)",
            ffs_data.len(),
            flash_size
        ));
    }

    let mut image = vec![0xffu8; flash_size];

    image[..ffs_data.len()].copy_from_slice(ffs_data);

    let elf_data = files.read(Path::new(bootblock_elf)).map_err(|e| {
        format!(
            "failed to read bootblock ELF {}: {e}",
            bootblock_elf.display()
        )
    })?;
    let load_segments = crate::elf::load_segments(&elf_data, bootblock_elf)?;

    let mut first_flash_load: Option<usize> = None;
    for segment in load_segments {
        if segment.filesz == 0 {
            continue;
        }
        let paddr = segment.paddr;
        if paddr < flash_base {
            continue;
        }
        let off = (paddr - flash_base) as usize;
        let size = segment.filesz as usize;
        if off + size > flash_size {
            return Err(format!(
                "bootblock segment paddr={paddr:#x} size={size:#x} outside flash image"
            ));
        }
        first_flash_load = Some(first_flash_load.map_or(off, |first| first.min(off)));
    }

    let bootblock_data = initial_bytes(files, bootblock_bin, trust_bytes, finalized_initial)?;
    if bootblock_data.len() > flash_size {
        return Err(format!(
            "bootblock flat binary is {} bytes, larger than flash size {}",
            bootblock_data.len(),
            flash_size
        ));
    }
    let xip_offset = flash_size - bootblock_data.len();
    if ffs_data.len() > xip_offset {
        return Err(format!(
            "FFS image ({} bytes) overlaps top-aligned bootblock at flash offset {xip_offset:#x}",
            ffs_data.len()
        ));
    }
    if let Some(first_flash_load) = first_flash_load
        && xip_offset != first_flash_load
    {
        return Err(format!(
            "top-aligned bootblock offset {xip_offset:#x} does not match first ELF load offset {first_flash_load:#x}"
        ));
    }
    image[xip_offset..xip_offset + bootblock_data.len()].copy_from_slice(&bootblock_data);

    if finalized_initial.is_none() {
        patch_xip_anchor(&mut image, ffs_data, ffs_anchor_offset, 0)?;
    }
    verify_sealed_initial(&image, finalized_initial, fit)?;

    let mib = flash_size / (1024 * 1024);
    let out_path = ffs_path.with_file_name(format!("{}-{}m.pflash", config.name, mib));
    files.write(&out_path, &image).map_err(|e| {
        format!(
            "failed to write full flash image {}: {e}",
            out_path.display()
        )
    })?;
    Ok((
        out_path,
        Placement {
            areas: vec![
                FlashArea::new("ffs", 0u64, ffs_data.len() as u64),
                FlashArea::new("bootblock", xip_offset as u64, bootblock_data.len() as u64),
            ],
            ffs_offset: 0,
        },
    ))
}

fn create_intel_ifd_flash_image(
    input: FullFlashInput<'_>,
    layout: &IntelIfdFlashLayout,
) -> Result<(PathBuf, Placement), String> {
    let FullFlashInput {
        files,
        config,
        bootblock_elf,
        bootblock_bin,
        ffs_data,
        trust_bytes,
        ffs_anchor_offset,
        ffs_path,
        finalized_initial,
        fit,
    } = input;
    let bios = layout
        .bios_region()
        .ok_or_else(|| "Intel IFD flash_layout requires a BIOS region".to_string())?;
    let bios_end = bios
        .offset
        .checked_add(bios.size)
        .ok_or_else(|| "Intel IFD BIOS region overflows u32".to_string())?;
    if bios_end > layout.size() {
        return Err(format!(
            "Intel IFD BIOS region [{:#x}..{:#x}) exceeds flash size {:#x}",
            bios.offset,
            bios_end,
            layout.size()
        ));
    }
    if ffs_data.len() > bios.size as usize {
        return Err(format!(
            "FFS image ({} bytes) exceeds Intel IFD BIOS region ({} bytes)",
            ffs_data.len(),
            bios.size
        ));
    }

    let mut image = vec![0xffu8; layout.size() as usize];

    let bios_start = bios.offset as usize;
    image[bios_start..bios_start + ffs_data.len()].copy_from_slice(ffs_data);

    let elf_data = files.read(Path::new(bootblock_elf)).map_err(|e| {
        format!(
            "failed to read bootblock ELF {}: {e}",
            bootblock_elf.display()
        )
    })?;
    let load_segments = crate::elf::load_segments(&elf_data, bootblock_elf)?;

    let mut first_flash_load: Option<usize> = None;
    for segment in load_segments {
        if segment.filesz == 0 {
            continue;
        }
        let paddr = segment.paddr;
        let bios_base = layout.end() - u64::from(bios.size);
        if paddr < bios_base || paddr >= layout.end() {
            continue;
        }
        let off = bios.offset as usize + (paddr - bios_base) as usize;
        let size = segment.filesz as usize;
        if off
            .checked_add(size)
            .is_none_or(|end| end > bios_end as usize)
        {
            return Err(format!(
                "bootblock segment paddr={paddr:#x} size={size:#x} outside Intel BIOS region"
            ));
        }
        first_flash_load = Some(first_flash_load.map_or(off, |first| first.min(off)));
    }

    let bootblock_data = initial_bytes(files, bootblock_bin, trust_bytes, finalized_initial)?;
    if bootblock_data.len() > bios.size as usize {
        return Err(format!(
            "bootblock flat binary is {} bytes, larger than BIOS region size {}",
            bootblock_data.len(),
            bios.size
        ));
    }
    let xip_offset = bios_end as usize - bootblock_data.len();
    let ffs_end = bios_start + ffs_data.len();
    if ffs_end > xip_offset {
        return Err(format!(
            "BIOS FFS image [{bios_start:#x}..{ffs_end:#x}) overlaps top-aligned bootblock at flash offset {xip_offset:#x}"
        ));
    }
    if let Some(first_flash_load) = first_flash_load
        && xip_offset != first_flash_load
    {
        return Err(format!(
            "top-aligned bootblock offset {xip_offset:#x} does not match first ELF load offset {first_flash_load:#x}"
        ));
    }
    image[xip_offset..xip_offset + bootblock_data.len()].copy_from_slice(&bootblock_data);

    if finalized_initial.is_none() {
        patch_xip_anchor(&mut image, ffs_data, ffs_anchor_offset, bios.offset)?;
    }
    verify_sealed_initial(
        &image[bios_start..bios_end as usize],
        finalized_initial,
        fit,
    )?;

    let mib = layout.size() as usize / (1024 * 1024);
    let out_path = ffs_path.with_file_name(format!("{}-{}m.pflash", config.name, mib));
    files.write(&out_path, &image).map_err(|e| {
        format!(
            "failed to write Intel IFD flash image {}: {e}",
            out_path.display()
        )
    })?;
    Ok((
        out_path,
        Placement {
            areas: layout
                .regions
                .as_slice()
                .iter()
                .filter(|region| region.size != 0)
                .map(|region| FlashArea::new(region.kind.as_str(), region.offset, region.size))
                .collect(),
            ffs_offset: bios.offset.into(),
        },
    ))
}

fn initial_bytes(
    files: &dyn Files,
    path: &Path,
    trust: &[u8; fstart_core::ffs::trust::TRUST_SIZE],
    sealed: Option<&FinalizedExternalFile>,
) -> Result<Vec<u8>, String> {
    if let Some(file) = sealed {
        return Ok(file.data.clone());
    }
    let mut data = files.read(path).map_err(|e| {
        format!(
            "failed to read bootblock flat binary {}: {e}",
            path.display()
        )
    })?;
    patch_initial_trust(&mut data, trust);
    Ok(data)
}

fn verify_sealed_initial(
    bios: &[u8],
    sealed: Option<&FinalizedExternalFile>,
    fit: Option<&crate::intel_fit::Resolved>,
) -> Result<(), String> {
    if let Some(file) = sealed {
        let start = file.offset as usize;
        let end = start
            .checked_add(file.data.len())
            .ok_or("sealed reset range overflow")?;
        if bios.get(start..end) != Some(file.data.as_slice()) {
            return Err("emitted reset bytes differ from sealed FFS file".into());
        }
    } else if fit.is_some() {
        return Err("FIT image lacks sealed reset bytes".into());
    }
    if let Some(fit) = fit {
        fit.verify(bios)?;
    }
    Ok(())
}

fn patch_xip_anchor(
    image: &mut [u8],
    ffs_data: &[u8],
    ffs_anchor_offset: usize,
    image_base_delta: u32,
) -> Result<(), String> {
    let anchor_size = fstart_core::ffs::LOCATOR_SIZE;
    let ffs_end = ffs_anchor_offset
        .checked_add(anchor_size)
        .ok_or("FFS anchor offset overflows")?;
    let ffs_bytes = ffs_data
        .get(ffs_anchor_offset..ffs_end)
        .ok_or_else(|| format!("FFS anchor offset {ffs_anchor_offset:#x} outside FFS image"))?;
    let mut placeholder = [0u8; fstart_core::ffs::LOCATOR_SIZE];
    fstart_core::ffs::LocatorBlock::placeholder().write_to(&mut placeholder);
    let xip_anchor = image
        .windows(anchor_size)
        .position(|window| window == placeholder)
        .ok_or_else(|| {
            "bootblock XIP anchor placeholder not found in full flash image".to_string()
        })?;
    let mut anchor = fstart_core::ffs::LocatorBlock::parse(ffs_bytes)
        .ok_or_else(|| "invalid FFS anchor in image".to_string())?;
    let offset = u32::try_from(xip_anchor)
        .ok()
        .and_then(|offset| offset.checked_sub(image_base_delta))
        .ok_or_else(|| "XIP anchor lies outside BIOS image".to_string())?;
    anchor.anchor_offset.set(offset);
    anchor.write_to(&mut image[xip_anchor..xip_anchor + anchor_size]);
    Ok(())
}

/// Concatenate `names`: blobs, or relative paths taken from `base`
/// ([`Files::read_named`]).
fn concat_files<'a>(
    files: &dyn Files,
    names: impl IntoIterator<Item = &'a str>,
    base: &Path,
    what: &str,
) -> Result<Vec<u8>, String> {
    names.into_iter().try_fold(Vec::new(), |mut blob, file| {
        let path = Path::new(file);
        let data = files
            .read_named(base, path)
            .map_err(|e| format!("failed to read {what} {}: {e}", path.display()))?;
        blob.extend_from_slice(&data);
        Ok(blob)
    })
}

/// The flat patches of `config`, its files in order.
pub(crate) fn amd_microcode(
    files: &dyn Files,
    config: &fstart_core::board::AmdMicrocodeConfig,
    workspace_root: &Path,
) -> Result<Vec<u8>, String> {
    let blob = concat_files(
        files,
        config.files.iter().map(|f| f.as_str()),
        workspace_root,
        "AMD microcode",
    )?;
    if let Some(Err(at)) = fstart_amdfw_format::microcode::patches(&blob).find(Result::is_err) {
        return Err(format!(
            "AMD microcode at {at:#x} is not a patch of a known CPU family"
        ));
    }
    Ok(blob)
}

/// The update records of `config`, its files in order, as the CPU driver
/// reads them.
fn intel_microcode(
    files: &dyn Files,
    config: &fstart_core::board::IntelMicrocodeConfig,
    board_dir: &Path,
) -> Result<Vec<u8>, String> {
    let blob = concat_files(
        files,
        config.files.iter().map(|f| f.as_str()),
        board_dir,
        "Intel microcode",
    )?;
    if let Some(error) = fstart_core::intel_microcode::records(&blob).find_map(Result::err) {
        return Err(format!("invalid Intel microcode: {error:?}"));
    }
    Ok(blob)
}

fn assemble_microcode(
    files: &dyn Files,
    microcode: &fstart_core::board::MicrocodeConfig,
    workspace_root: &Path,
    board_dir: &Path,
    ro_files: &mut Vec<InputFile>,
) -> Result<(), String> {
    // The FFS builder records `cpu_microcode_blob.bin` in the anchor for
    // Intel's pre-RAM BSP loader. AMD loads only in MP init and finds its
    // blob by file type in the verified FFS, so it is not anchored (it may
    // even be the first file, at offset 0, which the anchor cannot express).
    let (name, blob) = match microcode {
        fstart_core::board::MicrocodeConfig::Intel(config) => (
            "cpu_microcode_blob.bin",
            intel_microcode(files, config, board_dir)?,
        ),
        fstart_core::board::MicrocodeConfig::Amd(config) => (
            "cpu_microcode.bin",
            amd_microcode(files, config, workspace_root)?,
        ),
    };
    if blob.is_empty() {
        return Err("microcode config did not include any bytes".to_string());
    }
    ro_files.push(InputFile {
        name: name.to_string(),
        file_type: FileType::CpuMicrocode,
        segments: vec![InputSegment {
            name: ".microcode".to_string(),
            kind: SegmentKind::ReadOnlyData,
            data: blob,
            mem_size: None,
            load_addr: 0,
            compression: Compression::None,
            flags: SegmentFlags::RODATA,
        }],
    });

    Ok(())
}

fn stage_loaded_via_stage_load(stages: &[fstart_core::StageConfig], stage_name: &str) -> bool {
    stages.iter().any(|stage| {
        stage
            .build
            .load_next_stage
            .as_ref()
            .is_some_and(|next_stage| next_stage.as_str() == stage_name)
    })
}

fn assemble_fit_payload(
    files: &dyn Files,
    payload: &fstart_core::PayloadConfig,
    settings: &fstart_core::FitPayload,
    board_dir: &Path,
    kernel_override: Option<&str>,
    ro_files: &mut Vec<InputFile>,
) -> Result<(), String> {
    let fit_path = kernel_override
        .map(PathBuf::from)
        .or_else(|| settings.file.as_ref().map(|f| board_dir.join(f.as_str())))
        .ok_or("FIT payload needs an image (--fit or --kernel)")?;

    let fit_data = files
        .read(Path::new(&fit_path))
        .map_err(|e| format!("failed to read FIT image: {e}"))?;

    let fit = fstart_boot::fit::FitImage::parse(&fit_data)
        .map_err(|e| format!("failed to parse FIT image: {e:?}"))?;

    let config_name = settings.config.as_deref();

    match settings.parse {
        fstart_core::FitParseMode::Runtime => {
            ro_files.push(InputFile {
                name: "fit_image".to_string(),
                file_type: FileType::FitImage,
                segments: vec![InputSegment {
                    name: ".fit".to_string(),
                    kind: SegmentKind::ReadOnlyData,
                    data: fit_data,
                    mem_size: None,
                    load_addr: 0, // parsed in-place, not loaded to fixed address
                    compression: Compression::None,
                    flags: SegmentFlags::RODATA,
                }],
            });
        }
        fstart_core::FitParseMode::Buildtime => {
            let boot = fit
                .resolve_boot_images(config_name)
                .map_err(|e| format!("failed to resolve FIT config: {e:?}"))?;

            let kernel_data = boot
                .kernel
                .data()
                .map_err(|e| format!("failed to read kernel from FIT: {e:?}"))?;
            let kernel_load = boot
                .kernel
                .load_addr()
                .unwrap_or(settings.kernel_load_addr.unwrap_or(0));

            ro_files.push(InputFile {
                name: boot.kernel.name().to_string(),
                file_type: FileType::Payload,
                segments: vec![InputSegment {
                    name: ".text".to_string(),
                    kind: SegmentKind::Code,
                    data: kernel_data.to_vec(),
                    mem_size: None,
                    load_addr: kernel_load,
                    compression: payload.compression,
                    flags: SegmentFlags::CODE,
                }],
            });

            if let Some(ref rd) = boot.ramdisk
                && let Ok(rd_data) = rd.data()
            {
                let rd_load = rd.load_addr().unwrap_or(0);

                ro_files.push(InputFile {
                    name: rd.name().to_string(),
                    file_type: FileType::Data,
                    segments: vec![InputSegment {
                        name: ".data".to_string(),
                        kind: SegmentKind::ReadOnlyData,
                        data: rd_data.to_vec(),
                        mem_size: None,
                        load_addr: rd_load,
                        compression: payload.compression,
                        flags: SegmentFlags::RODATA,
                    }],
                });
            }

            if let Some(ref fdt_img) = boot.fdt
                && let Ok(fdt_data) = fdt_img.data()
            {
                let fdt_load = fdt_img.load_addr().unwrap_or(payload.dtb_addr.unwrap_or(0));

                ro_files.push(InputFile {
                    name: fdt_img.name().to_string(),
                    file_type: FileType::Fdt,
                    segments: vec![InputSegment {
                        name: ".fdt".to_string(),
                        kind: SegmentKind::ReadOnlyData,
                        data: fdt_data.to_vec(),
                        mem_size: None,
                        load_addr: fdt_load,
                        compression: Compression::None,
                        flags: SegmentFlags::RODATA,
                    }],
                });
            }
        }
    }

    add_firmware_blob(files, payload, board_dir, None, ro_files)?;

    Ok(())
}

fn assemble_linux_payload(
    files: &dyn Files,
    linux: &fstart_core::LinuxPayload,
    compression: Compression,
    kernel_file: Option<PathBuf>,
    ro_files: &mut Vec<InputFile>,
) -> Result<(), String> {
    if let Some(x86) = &linux.x86 {
        let manifest = fstart_core::payload_manifest::X86LinuxManifest::encode(
            linux.kernel_load_addr,
            x86.zero_page_addr,
            linux.bootargs.as_deref().unwrap_or(""),
            x86.print_mtrrs,
        )
        .map_err(str::to_owned)?;
        ro_files.push(InputFile {
            name: fstart_core::payload_manifest::X86_LINUX_MANIFEST_ASSET.to_string(),
            file_type: FileType::Data,
            segments: vec![InputSegment {
                name: ".data".to_string(),
                kind: SegmentKind::ReadOnlyData,
                data: manifest.into_iter().collect(),
                mem_size: None,
                load_addr: 0,
                compression: Compression::None,
                flags: SegmentFlags::RODATA,
            }],
        });
    }

    if let Some(ref k_path) = kernel_file {
        if files.exists(Path::new(&k_path)) {
            let kernel_data = files
                .read(Path::new(k_path))
                .map_err(|e| format!("failed to read kernel blob: {e}"))?;
            // Kernel blobs are stored verbatim and the platform jumps to the
            // configured kernel_addr, so an ELF (vmlinux) would have its ELF
            // header executed — a silent hang at boot. Require flat images.
            if kernel_data.starts_with(b"\x7fELF") {
                return Err(format!(
                    "kernel blob {} is an ELF (vmlinux); Linux payloads are loaded \
                     verbatim at kernel_addr, so pass a flat kernel image instead \
                     (Image / zImage / bzImage), or use a FIT payload",
                    k_path.display()
                ));
            }

            let kernel_name = linux
                .kernel_file
                .as_ref()
                .map(|kf| kf.to_string())
                .unwrap_or_else(|| "kernel".to_string());

            ro_files.push(InputFile {
                name: kernel_name,
                file_type: FileType::Payload,
                segments: vec![InputSegment {
                    name: ".text".to_string(),
                    kind: SegmentKind::Code,
                    data: kernel_data,
                    mem_size: None,
                    load_addr: linux.kernel_load_addr,
                    compression,
                    flags: SegmentFlags::CODE,
                }],
            });
        } else {
            return Err(format!("kernel blob not found: {}", k_path.display()));
        }
    }

    Ok(())
}

fn add_firmware_blob(
    files: &dyn Files,
    payload: &fstart_core::PayloadConfig,
    board_dir: &Path,
    firmware_path: Option<&str>,
    ro_files: &mut Vec<InputFile>,
) -> Result<(), String> {
    let fw_file = firmware_path.map(PathBuf::from).or_else(|| {
        payload
            .firmware
            .as_ref()
            .map(|fw| board_dir.join(fw.file.as_str()))
    });

    if let Some(ref fw_path) = fw_file {
        if files.exists(Path::new(&fw_path)) {
            let fw_data = files
                .read(Path::new(fw_path))
                .map_err(|e| format!("failed to read firmware blob: {e}"))?;
            let fw_load_addr = payload
                .firmware
                .as_ref()
                .map(|fw| fw.load_addr)
                .unwrap_or(0);
            let fw_name = payload
                .firmware
                .as_ref()
                .map(|fw| fw.file.to_string())
                .unwrap_or_else(|| "firmware".to_string());

            ro_files.push(InputFile {
                name: fw_name,
                file_type: FileType::Firmware,
                segments: vec![InputSegment {
                    name: ".text".to_string(),
                    kind: SegmentKind::Code,
                    data: fw_data,
                    mem_size: None,
                    load_addr: fw_load_addr,
                    compression: payload.compression,
                    flags: SegmentFlags::CODE,
                }],
            });
        } else {
            eprintln!(
                "[fstart] warning: firmware blob not found: {}",
                fw_path.display()
            );
        }
    }

    Ok(())
}

pub(crate) fn fresh_signing_key() -> p384::ecdsa::SigningKey {
    use rand_core::RngCore;
    // Rejection sampling: 48 random bytes are a valid secret unless
    // zero or >= n, which a uniform draw almost never hits.
    loop {
        let mut secret = [0; 48];
        rand_core::OsRng.fill_bytes(&mut secret);
        if let Ok(key) = p384::ecdsa::SigningKey::from_slice(&secret) {
            return key;
        }
    }
}

/// The signing key for this image: the ECDSA P-384 PKCS#8 key at `path` (PEM
/// or DER, e.g. from `openssl genpkey -algorithm EC -pkeyopt
/// ec_paramgen_curve:P-384`), or with no path a fresh in-memory key that is
/// never written anywhere. There are no default or per-board keys.
fn load_signing_key(
    files: &dyn Files,
    path: Option<&Path>,
    config: &BoardConfig,
) -> Result<(p384::ecdsa::SigningKey, VerificationKey), String> {
    use p384::ecdsa::SigningKey;
    use p384::pkcs8::DecodePrivateKey;

    // Exhaustive on purpose: a new algorithm must add its key loading here.
    match config.security.signing_algorithm {
        fstart_core::SignatureAlgorithm::EcdsaP384 => {}
    }
    let signing_key = match path {
        Some(path) => {
            let bytes = files
                .read(Path::new(path))
                .map_err(|e| format!("signing key {}: {e}", path.display()))?;
            match core::str::from_utf8(&bytes) {
                Ok(pem) if pem.trim_start().starts_with("-----BEGIN") => {
                    SigningKey::from_pkcs8_pem(pem).map_err(|e| e.to_string())
                }
                _ => SigningKey::from_pkcs8_der(&bytes).map_err(|e| e.to_string()),
            }
            .map_err(|e| {
                format!(
                    "signing key {}: not an ECDSA P-384 PKCS#8 private key ({e}); \
                     create one with `openssl genpkey -algorithm EC \
                     -pkeyopt ec_paramgen_curve:P-384 -out key.pem`",
                    path.display()
                )
            })?
        }
        None => {
            let key = fresh_signing_key();
            eprintln!(
                "[fstart] warning: no --signing-key; signed with an ephemeral P-384 key \
                 that is discarded after this build"
            );
            key
        }
    };
    let key = verification_key(&signing_key);
    eprintln!(
        "[fstart] signing public key: {}",
        key.key
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    Ok((signing_key, key))
}

/// The policy key for `signing_key`: its affine point `x || y`.
fn verification_key(signing_key: &p384::ecdsa::SigningKey) -> VerificationKey {
    let point = signing_key.verifying_key().to_sec1_point(false);
    let point = point.as_bytes()[1..]
        .try_into()
        .expect("uncompressed P-384 point");
    VerificationKey::ecdsa_p384(0, point)
}

/// Deterministic (RFC 6979) ECDSA P-384 over SHA-384, as `r || s`: the
/// native and WASM assemblers produce identical images.
fn sign_with_p384(
    signing_key: &p384::ecdsa::SigningKey,
    message: &[u8],
) -> Result<Signature, String> {
    use p384::ecdsa::signature::Signer;

    let signature: p384::ecdsa::Signature = signing_key.sign(message);
    Ok(Signature::ecdsa_p384(0, signature.to_bytes().into()))
}

#[cfg(test)]
mod trust_copy_tests {
    use super::*;
    use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};

    #[test]
    fn physical_reset_copy_uses_builder_policy_not_an_image_record() {
        let signer = p384::ecdsa::SigningKey::from_slice(&[0x22; 48]).unwrap();
        let key = verification_key(&signer);
        let mut initial = vec![0; 512];
        TrustBlock::placeholder().write_to(&mut initial[64..64 + TRUST_SIZE]);
        let config = FfsImageConfig {
            keys: vec![key],
            regions: vec![InputRegion::container(
                "ro",
                vec![InputFile {
                    name: "initial".into(),
                    file_type: FileType::StageCode,
                    segments: vec![InputSegment {
                        name: ".flat".into(),
                        kind: SegmentKind::Code,
                        data: initial.clone(),
                        mem_size: None,
                        load_addr: 0,
                        compression: Compression::None,
                        flags: SegmentFlags::CODE,
                    }],
                }],
            )],
        };
        let root = BootRootConfig {
            image_family: [0x33; 16],
            ..Default::default()
        };
        let mut built = fstart_ffs::builder::build_image_with_root(&config, &root, &|b| {
            sign_with_p384(&signer, b)
        })
        .unwrap();
        let policy = TrustBlock::parse(&built.trust_bytes).unwrap();
        assert_eq!(policy.image_family, root.image_family);
        assert_eq!(policy.valid_keys()[0].key, key.key);
        let mut decoy = policy;
        decoy.image_family = [0x99; 16];
        decoy.write_to(&mut built.image[..TRUST_SIZE]);
        assert_eq!(
            fstart_ffs::FfsReader::new(&built.image)
                .read_trust()
                .unwrap()
                .image_family,
            decoy.image_family
        );
        patch_initial_trust(&mut initial, &built.trust_bytes);
        assert_eq!(&initial[64..64 + TRUST_SIZE], &built.trust_bytes);
    }
}
#[cfg(test)]
mod intel_fit_tests;

#[cfg(test)]
mod reserved_region_tests {
    use super::*;
    use fstart_core::board::ReservedFlashRegion;

    fn region(name: &str, offset: u32, size: u32) -> ReservedFlashRegion {
        ReservedFlashRegion {
            name: fstart_core::hstr(name),
            offset,
            size,
        }
    }

    #[test]
    fn reserved_regions_follow_ro_at_their_offsets() {
        let regions = reserved_raw_regions(
            vec![],
            &[region("console", 0xfc_0000, 0x4_0000)],
            0x100_0000,
        )
        .unwrap();
        assert!(matches!(&regions[0], InputRegion::Container { name, .. } if name == "ro"));
        assert!(matches!(
            &regions[1],
            InputRegion::ExternalRaw { name, offset: 0xfc_0000, size: 0x4_0000, fill: 0xff }
                if name == "console"
        ));
    }

    #[test]
    fn reserved_regions_stay_inside_the_image_and_apart() {
        for reserved in [
            &[region("console", 0xfc_0000, 0x8_0000)][..],
            &[region("console", 0, 0)],
            &[region("ro", 0x10_0000, 0x1000)],
            &[
                region("a", 0x10_0000, 0x2000),
                region("b", 0x10_1000, 0x1000),
            ],
            &[
                region("a", 0x10_0000, 0x1000),
                region("A", 0x20_0000, 0x1000),
            ],
        ] {
            assert!(reserved_raw_regions(vec![], reserved, 0x100_0000).is_err());
        }
    }
}
