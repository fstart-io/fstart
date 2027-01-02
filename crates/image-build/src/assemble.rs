use crate::build_plan::{BootImageFormat, BuildPlan, FfsAssembly, FfsStage};
use crate::deployment::{self, Contract};
use crate::files::Files;
use crate::image_steps::{ImageContext, ImageError};
use fstart_core::ffs::{
    Compression, FileType, ImageManifest, SegmentFlags, SegmentKind, Signature, VerificationKey,
    trust::TRUST_SIZE,
};
use fstart_core::memory::FlashLayout;
use fstart_core::{FdtSource, PayloadKind};
use fstart_ffs::builder::{
    BootRootConfig, ExternalInputFile, FfsImage, FfsImageConfig, FileAlignment,
    FinalizedExternalFile, InputFile, InputRegion, InputSegment, build_image_with_root_and_fixups,
    finalize_initial_stage,
};
use std::path::{Path, PathBuf};

use crate::StageBinary;

/// Per-slot FFS images for factory flash placement.
pub(crate) enum SlotImages {
    /// One slot-independent FFS copied into RO, Slot A, and Slot B.
    Shared,
    /// Slot-specific FFS images (e.g., Intel FSP-M/FSP-S rebased per slot base).
    PerSlot {
        slot_a: Vec<u8>,
        slot_b: Option<Vec<u8>>,
    },
}

impl SlotImages {
    pub(crate) fn for_slot<'a>(
        &'a self,
        slot: fstart_ffs::slot_state::Slot,
        shared: &'a [u8],
    ) -> Result<&'a [u8], String> {
        match self {
            Self::Shared => Ok(shared),
            Self::PerSlot { slot_a, slot_b } => match slot {
                fstart_ffs::slot_state::Slot::A => Ok(slot_a),
                fstart_ffs::slot_state::Slot::B => slot_b
                    .as_deref()
                    .ok_or_else(|| "missing rebased Slot B FFS".into()),
                fstart_ffs::slot_state::Slot::Recovery => {
                    Err("RO uses the primary FFS image, not SlotImages::for_slot".into())
                }
            },
        }
    }
}

/// How FFS destinations are rebased across flash regions.
enum FspPlacement {
    /// No per-destination FSP rebasing; RO and RW slots share identical bytes.
    Shared,
    /// Split Intel FSP: each destination (`RO`, `Slot A`, `Slot B`) rebases
    /// `fsp-m` and `fsp-s` to its physical flash address.
    PerDestination {
        flash_base: u64,
        ro_offset: u64,
        slot_layout: Option<fstart_ffs::slot_state::SlotLayout>,
    },
}

/// Nothing is written until the caller chooses which artifacts to publish.
pub(crate) struct PackedFfs {
    ffs: FfsImage,
    manifest: ImageManifest,
    fit: Option<crate::intel_fit::Resolved>,
    pub slot_images: SlotImages,
    pub deployment: Option<DeploymentFiles>,
}

pub(crate) struct DeploymentFiles {
    pub manifest: Vec<u8>,
    pub update: Option<SlotUpdate>,
}

pub(crate) struct SlotUpdate {
    pub slot: Vec<u8>,
    pub capsule: Option<Vec<u8>>,
}

/// The written FFS and metadata for downstream flash steps.
pub(crate) struct FfsOutput {
    pub path: PathBuf,
    pub ffs_size: u64,
    pub anchor_offset: usize,
    pub trust_bytes: [u8; TRUST_SIZE],
    pub external_files: Vec<FinalizedExternalFile>,
    pub fit: Option<crate::intel_fit::Resolved>,
    pub manifest: ImageManifest,
    pub slot_images: SlotImages,
    pub deployment: Option<DeploymentFiles>,
}

impl PackedFfs {
    pub fn write_factory(self, ctx: &ImageContext<'_>) -> Result<FfsOutput, ImageError> {
        let image_path = ctx.output_dir.join(format!("{}.ffs", ctx.board_name));
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let identities = self.ffs.patched_inputs.iter().map(|input| format!(
            "region={:?} file={:?} segment={} patched_input_sha256={} constant_trust_sha256={}\n",
            input.region, input.file, input.segment, hex(&input.sha256), hex(&input.trust_sha256),
        )).collect::<String>();
        ctx.files
            .write(
                &ctx.output_dir
                    .join(format!("{}.inputs.txt", ctx.board_name)),
                identities.as_bytes(),
            )
            .map_err(|e| format!("write patched artifact identities: {e}"))?;
        ctx.files
            .write(&image_path, &self.ffs.image)
            .map_err(|e| format!("failed to write FFS image: {e}"))?;
        Ok(FfsOutput {
            path: image_path,
            ffs_size: self.ffs.image.len() as u64,
            anchor_offset: self.ffs.anchor_offset,
            trust_bytes: self.ffs.trust_bytes,
            external_files: self.ffs.external_files,
            fit: self.fit,
            manifest: self.manifest,
            slot_images: self.slot_images,
            deployment: self.deployment,
        })
    }
}

/// One FFS image step.
pub(crate) struct FfsStep<'a> {
    pub ctx: &'a ImageContext<'a>,
    pub image: &'a FfsAssembly,
    /// Physical flash layout from a downstream `X86Flash` step, if any.
    pub flash_layout: Option<&'a FlashLayout>,
    /// The SMM image the plan's unit produced.
    pub smm_image: Option<&'a [u8]>,
    /// The signed root opens the image, where an x86 prolog looks for it.
    pub root_at_start: bool,
    /// The installed flash and stage entry contract comes from the same plan.
    pub plan: &'a BuildPlan,
}

/// Who can start or install this image: the same board, and with slots, the
/// same [`HANDOFF_VERSION`](fstart_ffs::slot_state::HANDOFF_VERSION).
fn image_family(board: &str, slots: bool) -> [u8; 16] {
    let mut name = board.to_owned();
    if slots {
        name += &format!("\0slots {}", fstart_ffs::slot_state::HANDOFF_VERSION);
    }
    let digest = fstart_crypto::digest::hash_sha256(name.as_bytes());
    digest[..16].try_into().expect("half of a SHA-256")
}

impl FfsStep<'_> {
    /// Pack and sign once. Both the factory flash and the update use these bytes.
    pub(crate) fn assemble(&self) -> Result<PackedFfs, ImageError> {
        let ctx = self.ctx;
        let image = self.image;
        let (signing_key, verification_key) =
            load_signing_key(ctx.files, ctx.signing_key, &image.security)?;

        let mut ro_files = self.stage_files()?;
        self.add_data_files(&mut ro_files)?;
        self.add_payload(&mut ro_files)?;
        let fit_enabled = matches!(&image.microcode, Some(fstart_core::board::MicrocodeConfig::Intel(mc)) if mc.fit);
        let fit_plan = if fit_enabled {
            if !image.platform.is_x86() || self.flash_layout.is_none() {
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
        let split_intel = self.root_at_start && self.flash_layout.is_some();
        if split_intel && fit_enabled {
            // Keep the reset body first at its linked alias. Place the FIT
            // and its microcode before variable-size successors and payloads:
            // an oversized FFS must not push the FIT past the CPU mapping
            // before the signed copy can be measured.
            ro_files[1..].sort_by_key(|file| {
                !matches!(
                    file.name.as_str(),
                    crate::intel_fit::MICROCODE | crate::intel_fit::NAME
                )
            });
        }
        let mut image_config = FfsImageConfig {
            keys: vec![verification_key],
            regions: if split_intel {
                // The descriptor, mutable prefix and fixed silicon files are
                // outside the slot. Its offsets all start at the signed Root.
                vec![InputRegion::container("ro", ro_files)]
            } else {
                ffs_input_regions(image, self.flash_layout, ro_files)?
            },
        };
        let mut alignments: Vec<FileAlignment> = (image.file_alignments.iter())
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
        let mut fixed = vec![];
        let fsp_placement = if let Some(fsp) = &image.fsp {
            if !split_intel {
                return Err("Intel FSP requires a split Intel PrologBody image".into());
            }
            let fd = ctx
                .files
                .read_named(ctx.workspace_root, Path::new(&fsp.path))?;
            fixed = crate::fsp::stage_split(
                &mut image_config.regions,
                &mut alignments,
                fsp,
                &fd,
                firmware_window_size_u32(image)?,
            )?;
            self.plan
                .images
                .iter()
                .find_map(|step| match &step.operation {
                    crate::build_plan::ImageOperation::X86Flash(op) => match &op.kind {
                        crate::x86_flash::X86FlashKind::PrologBody {
                            size,
                            ffs_offset,
                            config,
                            ..
                        } => Some(FspPlacement::PerDestination {
                            flash_base: (1u64 << 32) - *size,
                            ro_offset: *ffs_offset,
                            slot_layout: config.slot_layout,
                        }),
                        _ => None,
                    },
                    _ => None,
                })
                .ok_or("split Intel FSP requires a PrologBody flash step")?
        } else {
            FspPlacement::Shared
        };

        let slots = self.plan.slot_layout().is_some();
        let family = image_family(ctx.board_name, slots);
        let release = ctx.mode.release();
        let deployment = if slots {
            let contract =
                Contract::new(self.plan, ctx.board_name, family, &verification_key, &fixed)?;
            let (contract, bytes) = contract.prepare(ctx.mode, &signing_key, &verification_key)?;
            let [InputRegion::Container { files, .. }] = image_config.regions.as_mut_slice() else {
                return Err("a slot must be a single self-contained FFS region".into());
            };
            if files.iter().any(|file| file.name == deployment::FILE) {
                return Err("deployment.json is reserved for the installed RO contract".into());
            }
            files.push(data_file(deployment::FILE.into(), bytes.clone()));
            Some((contract, bytes))
        } else {
            None
        };
        let root_config = BootRootConfig {
            image_family: family,
            security_version: release.map_or(0, |v| v.security),
            fw_version: release.map_or(0, |v| v.firmware.get()),
            bootstrap: (image.bootstrap.iter())
                .map(|(name, role)| (name.clone(), role.wire()))
                .collect(),
            root_at_start: self.root_at_start,
        };
        eprintln!(
            "[fstart] firmware version {}, security version {}",
            root_config.fw_version, root_config.security_version
        );
        let sign = |manifest_bytes: &[u8]| sign_with_p384(&signing_key, manifest_bytes);
        let pack_at = |dest_base: Option<u64>,
                       resolved_fit: &mut Option<crate::intel_fit::Resolved>|
         -> Result<FfsImage, String> {
            build_image_with_root_and_fixups(
                &image_config,
                &root_config,
                &alignments,
                |files| {
                    let mut patches = Vec::new();
                    if let Some(plan) = &fit_plan {
                        let firmware = policy_window(image.build.firmware_image)
                            .ok_or("FIT requires a firmware mapping")?;
                        let (fit_patches, resolved) =
                            plan.resolve(files, firmware, &ctx.stages[0].name)?;
                        *resolved_fit = Some(resolved);
                        patches.extend(fit_patches);
                    }
                    if let Some(base) = dest_base {
                        patches.extend(crate::fsp::rebase_in_ffs(files, base)?);
                    }
                    Ok(patches)
                },
                &sign,
            )
        };

        let mut resolved_fit = None;
        let ro_dest_base = match fsp_placement {
            FspPlacement::PerDestination {
                flash_base,
                ro_offset,
                ..
            } => Some(flash_base + ro_offset),
            FspPlacement::Shared => None,
        };
        let mut ffs_image = pack_at(ro_dest_base, &mut resolved_fit)?;

        if image.boot_image_format == BootImageFormat::AllwinnerEgon {
            finalize_egon(&mut ffs_image, ctx.stages, &sign)?;
        }
        ffs_image.external_files.extend(fixed);
        if fit_enabled
            && !split_intel
            && ffs_image
                .external_files
                .iter()
                .filter(|file| file.file == ctx.stages[0].name)
                .count()
                != 1
        {
            return Err("FIT requires exactly one sealed external reset image".into());
        }
        let image_bytes = &ffs_image.image;
        if let Some(region) = image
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
            )
            .into());
        }

        let reader = fstart_ffs::FfsReader::new(image_bytes);
        let anchor = reader
            .read_anchor(ffs_image.anchor_offset)
            .map_err(|e| format!("failed to re-read FFS anchor: {e:?}"))?;
        let manifest = reader
            .read_manifest(&anchor)
            .map_err(|e| format!("failed to re-read FFS manifest: {e:?}"))?;

        let mut slot_images = SlotImages::Shared;
        let deployment = if let Some((contract, manifest)) = deployment {
            contract.check_slot(image_bytes)?;
            let update = match fsp_placement {
                FspPlacement::PerDestination {
                    flash_base,
                    slot_layout,
                    ..
                } => {
                    use fstart_ffs::capsule::{SLOT_A, SLOT_B};
                    use fstart_ffs::slot_state::{ERASED_BYTE, Slot};
                    let layout = slot_layout.ok_or("split Intel FSP slot layout missing")?;
                    let a_extent = layout.extent(Slot::A).ok_or("slot layout missing Slot A")?;
                    let mut discard_fit = None;
                    let slot_a = pack_at(
                        Some(flash_base + u64::from(a_extent.offset)),
                        &mut discard_fit,
                    )?
                    .image;
                    contract.check_slot(&slot_a)?;
                    let slot_b = match layout.extent(Slot::B) {
                        Some(b_extent) => {
                            let b = pack_at(
                                Some(flash_base + u64::from(b_extent.offset)),
                                &mut discard_fit,
                            )?
                            .image;
                            contract.check_slot(&b)?;
                            Some(b)
                        }
                        None => None,
                    };
                    let update = if let Some(release) = release
                        && self.plan.slot_support().can_update()
                    {
                        let mut pad_a = slot_a.clone();
                        pad_a.resize(contract.slot_size(), ERASED_BYTE);
                        if let Some(b) = &slot_b {
                            let mut pad_b = b.clone();
                            pad_b.resize(contract.slot_size(), ERASED_BYTE);
                            let targets = [(SLOT_A, pad_a.as_slice()), (SLOT_B, pad_b.as_slice())];
                            let slot = crate::capsule::pack_rmap(&targets)?;
                            let capsule = release
                                .capsule
                                .then(|| crate::capsule::sign_targets(&targets, &signing_key))
                                .transpose()?;
                            Some(SlotUpdate { slot, capsule })
                        } else {
                            let capsule = release
                                .capsule
                                .then(|| {
                                    crate::capsule::sign_targets(
                                        &[(SLOT_A, pad_a.as_slice())],
                                        &signing_key,
                                    )
                                })
                                .transpose()?;
                            Some(SlotUpdate {
                                slot: pad_a,
                                capsule,
                            })
                        }
                    } else {
                        None
                    };
                    slot_images = SlotImages::PerSlot { slot_a, slot_b };
                    update
                }
                FspPlacement::Shared => {
                    if let Some(release) = release
                        && self.plan.slot_support().can_update()
                    {
                        let mut slot = image_bytes.to_vec();
                        slot.resize(contract.slot_size(), fstart_ffs::slot_state::ERASED_BYTE);
                        let capsule = release
                            .capsule
                            .then(|| crate::capsule::sign(&slot, &signing_key))
                            .transpose()?;
                        Some(SlotUpdate { slot, capsule })
                    } else {
                        None
                    }
                }
            };
            Some(DeploymentFiles { manifest, update })
        } else {
            None
        };
        Ok(PackedFfs {
            ffs: ffs_image,
            manifest,
            fit: resolved_fit,
            slot_images,
            deployment,
        })
    }

    /// The linked stages. An external one is only in the image's container.
    fn stage_files(&self) -> Result<Vec<InputFile>, String> {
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
        if let [mono] = self.image.stages.as_slice() {
            if mono.external {
                return Ok(vec![]);
            }
            // A single-generation donor need not retain the first linked unit.
            let data = read(crate::image_steps::stage(ctx.stages, &mono.name)?)?;
            return Ok(vec![file(
                &mono.name,
                data,
                mono.load_addr,
                mono.compression,
            )]);
        }
        let mut ro_files = Vec::new();
        for (i, stage) in ctx.stages.iter().enumerate() {
            // An RO loader can enter any of the SoCs' bootstrap images. They
            // aren't necessarily consecutive links of a stage-load chain.
            let slot_bootstrap = self.plan.slot_layout().is_some()
                && self
                    .image
                    .bootstrap
                    .iter()
                    .any(|(name, _)| *name == stage.name);
            let mut compression = Compression::None;
            if i != 0 || slot_bootstrap {
                compression = self
                    .image
                    .stages
                    .iter()
                    .find(|spec| spec.name == stage.name)
                    .ok_or_else(|| format!("stage '{}' missing from FFS assembly", stage.name))?
                    .compression;
                if compression != Compression::None
                    && !slot_bootstrap
                    && !stage_loaded_via_stage_load(&self.image.stages, &stage.name)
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

    /// Microcode, the board's data files and the SMM image.
    fn add_data_files(&self, ro_files: &mut Vec<InputFile>) -> Result<(), String> {
        let ctx = self.ctx;
        if let Some(ref microcode) = self.image.microcode {
            assemble_microcode(
                ctx.files,
                microcode,
                ctx.workspace_root,
                ctx.board_dir,
                ro_files,
            )?;
        }

        let mut add = |name, data| ro_files.push(data_file(name, data));
        // Board-shipped files and files from the image configuration use the
        // same authenticated data-file path.
        for name in &self.image.data_assets {
            let path = ctx.board_dir.join(name.as_str());
            let data = ctx
                .files
                .read(Path::new(&path))
                .map_err(|e| format!("failed to read data asset {name}: {e}"))?;
            add(name.clone(), data);
        }
        for asset in &self.image.file_assets {
            let path = Path::new(asset.path.as_str());
            let data = ctx
                .files
                .read_named(ctx.workspace_root, path)
                .map_err(|e| format!("failed to read data asset {}: {e}", path.display()))?;
            add(asset.name.as_str().to_string(), data);
        }
        if let Some(bytes) = self.smm_image {
            add(
                fstart_core::ffs::SMM_IMAGE_ASSET.to_string(),
                bytes.to_vec(),
            );
        }
        Ok(())
    }

    /// The payload with its firmware and device tree.
    fn add_payload(&self, ro_files: &mut Vec<InputFile>) -> Result<(), String> {
        let ctx = self.ctx;
        let kernel = ctx.input(FfsAssembly::KERNEL)?;
        let firmware = ctx.input(FfsAssembly::FIRMWARE)?;
        let fit = ctx.input(FfsAssembly::FIT)?;
        let dtb = ctx.input(FfsAssembly::DTB)?;
        if !ctx.payload_files.is_empty()
            && !matches!(
                self.image.payload.as_ref().map(|p| &p.kind),
                Some(PayloadKind::Coreboot { .. })
            )
        {
            return Err("--payload-file is only for coreboot payloads".into());
        }
        if let Some(ref payload) = self.image.payload {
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
                } else if dtb.is_some() {
                    return Err(format!("DTB not found: {}", dtb_path.display()));
                } else {
                    // The board's own, which a build without assets lacks.
                    eprintln!("[fstart] warning: DTB not found: {}", dtb_path.display());
                }
            }
        }
        Ok(())
    }
}

fn data_file(name: String, data: Vec<u8>) -> InputFile {
    InputFile {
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

fn firmware_window_size_u32(image: &FfsAssembly) -> Result<u32, String> {
    let flash_image = policy_window(image.build.firmware_image)
        .ok_or_else(|| "flash image requires a firmware image build policy".to_string())?;
    u32::try_from(flash_image.size)
        .map_err(|_| format!("flash size {:#x} exceeds FFS u32 limits", flash_image.size))
}

fn ffs_input_regions(
    image: &FfsAssembly,
    flash_layout: Option<&FlashLayout>,
    ro_files: Vec<InputFile>,
) -> Result<Vec<InputRegion>, String> {
    let has_mutable = !image.build.mutable_regions.is_empty();
    let reserved = &image.build.reserved_regions;
    if !reserved.is_empty() && (has_mutable || flash_layout.is_some()) {
        return Err(
            "reserved flash regions need a flash image without a flash layout or mutable prefix"
                .into(),
        );
    }
    let Some(FlashLayout::IntelIfd(layout)) = flash_layout else {
        if has_mutable {
            let flash_size_u32 = firmware_window_size_u32(image)?;
            return cached_ro_regions(image, flash_layout, ro_files, flash_size_u32, 0);
        }
        if !reserved.is_empty() {
            let flash_size_u32 = firmware_window_size_u32(image)?;
            if image.platform.is_x86() && image.stages.first().is_some_and(|stage| stage.xip) {
                return Err("reserved flash regions need a bottom-aligned bootblock".into());
            }
            return reserved_raw_regions(ro_files, reserved, flash_size_u32);
        }
        if image.platform.is_x86() && image.stages.first().is_some_and(|stage| stage.xip) {
            let flash_size_u32 = firmware_window_size_u32(image)?;
            let (files, external_files) =
                externalize_xip_bootblock(image, flash_layout, ro_files, flash_size_u32)?;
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
        regions.extend(cached_ro_regions(
            image,
            flash_layout,
            ro_files,
            bios.size,
            bios.offset,
        )?);
        if regions.len() > fstart_core::ffs::MAX_IMAGE_REGIONS {
            return Err("mutable flash regions exceed FFS region capacity".into());
        }
        return Ok(regions);
    }
    let (files, external_files) =
        externalize_xip_bootblock(image, flash_layout, ro_files, bios.size)?;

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
    image: &FfsAssembly,
    flash_layout: Option<&FlashLayout>,
    files: Vec<InputFile>,
    bios_size: u32,
    physical_offset: u32,
) -> Result<Vec<InputRegion>, String> {
    let mutable = &image.build.mutable_regions;
    let prefix = fstart_core::board::mutable_prefix_size(mutable, physical_offset)?;
    if mutable.len() >= fstart_core::ffs::MAX_IMAGE_REGIONS {
        return Err("mutable flash regions leave no FFS region for RO".into());
    }
    let ro_size = bios_size
        .checked_sub(prefix)
        .filter(|&n| n > 4096)
        .ok_or("mutable flash regions leave no RO/reset capacity")?;
    let (files, mut external_files) =
        externalize_xip_bootblock(image, flash_layout, files, bios_size)?;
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
    image: &FfsAssembly,
    flash_layout: Option<&FlashLayout>,
    mut files: Vec<InputFile>,
    container_size: u32,
) -> Result<(Vec<InputFile>, Vec<ExternalInputFile>), String> {
    let first_stage_is_xip = image.stages.first().is_some_and(|stage| stage.xip);
    if !image.platform.is_x86() || !first_stage_is_xip || files.is_empty() {
        return Ok((files, Vec::new()));
    }

    let image_base = if let Some(FlashLayout::IntelIfd(layout)) = flash_layout {
        layout
            .bios_base()
            .ok_or_else(|| "Intel IFD flash_layout requires a BIOS region".to_string())?
    } else {
        policy_window(image.build.firmware_image)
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

fn stage_loaded_via_stage_load(stages: &[FfsStage], stage_name: &str) -> bool {
    stages
        .iter()
        .any(|stage| stage.load_next_stage.as_deref() == Some(stage_name))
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

            if let Some(ref rd) = boot.ramdisk {
                let rd_data = rd
                    .data()
                    .map_err(|e| format!("failed to read ramdisk from FIT: {e:?}"))?;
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

            if let Some(ref fdt_img) = boot.fdt {
                let fdt_data = fdt_img
                    .data()
                    .map_err(|e| format!("failed to read device tree from FIT: {e:?}"))?;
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
        } else if firmware_path.is_some() {
            return Err(format!("firmware blob not found: {}", fw_path.display()));
        } else {
            // The board's own, which a build without assets lacks.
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

/// The PKCS#8 private key in the file `path`, PEM or DER.
pub(crate) fn read_private_key<K: p384::pkcs8::DecodePrivateKey>(
    files: &dyn Files,
    path: &Path,
) -> Result<K, String> {
    let bytes = files
        .read(path)
        .map_err(|e| format!("signing key {}: {e}", path.display()))?;
    match core::str::from_utf8(&bytes) {
        Ok(pem) if pem.trim_start().starts_with("-----BEGIN") => K::from_pkcs8_pem(pem),
        _ => K::from_pkcs8_der(&bytes),
    }
    .map_err(|e| format!("signing key {}: {e}", path.display()))
}

/// The signing key for this image: the ECDSA P-384 PKCS#8 key at `path` (PEM
/// or DER, e.g. from `openssl genpkey -algorithm EC -pkeyopt
/// ec_paramgen_curve:P-384`), or with no path a fresh in-memory key that is
/// never written anywhere. There are no default or per-board keys.
fn load_signing_key(
    files: &dyn Files,
    path: Option<&Path>,
    security: &fstart_core::SecurityConfig,
) -> Result<(p384::ecdsa::SigningKey, VerificationKey), String> {
    // Exhaustive on purpose: a new algorithm must add its key loading here.
    match security.signing_algorithm {
        fstart_core::SignatureAlgorithm::EcdsaP384 => {}
    }
    let signing_key = match path {
        Some(path) => read_private_key(files, path).map_err(|e| {
            format!(
                "{e}; an ECDSA P-384 one is needed: `openssl genpkey -algorithm EC \
                 -pkeyopt ec_paramgen_curve:P-384 -out key.pem`"
            )
        })?,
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

    /// Boards without slots keep the family they always had.
    #[test]
    fn images_with_slots_have_a_family_of_their_own() {
        let old = fstart_crypto::digest::hash_sha256(b"qemu-q35");
        assert_eq!(image_family("qemu-q35", false), old[..16]);
        let slots = image_family("qemu-q35", true);
        assert_ne!(slots, old[..16]);
        assert_ne!(slots, image_family("qemu-q36", true));
    }

    #[test]
    fn signed_slot_families_reject_the_other_handoff_in_both_directions() {
        use fstart_ffs::root::{
            DirectoryRef, Root, RootError, RootPolicy, SIGNED_SIZE, authenticate_root,
        };
        use p384::ecdsa::signature::Signer;

        // The root encoding and key did not change for PSP images, but the
        // handoff moved. Check admission, not just the two family hashes.
        let signer = fresh_signing_key();
        let keys = [verification_key(&signer)];
        let old = fstart_crypto::digest::hash_sha256(b"tyan-s8030\0slots 2");
        let families = [
            old[..16].try_into().unwrap(),
            image_family("tyan-s8030", true),
        ];
        for (index, family) in families.into_iter().enumerate() {
            let mut root = Root {
                image_family: family,
                fw_version: 1,
                security_version: 0,
                key_id: 0,
                descriptors: [None; 3],
                directory: DirectoryRef {
                    offset: 4096,
                    size: 32,
                    digest: [0; 32],
                },
                signature: [0; 96],
            };
            let signature: p384::ecdsa::Signature = signer.sign(&root.encode()[..SIGNED_SIZE]);
            root.signature = signature.to_bytes().into();
            let mut policy = RootPolicy {
                image_family: family,
                minimum_security_version: 0,
                image_size: 8192,
                max_directory_size: 4096,
                keys: &keys,
            };
            let bytes = root.encode();
            authenticate_root(&policy, &bytes).unwrap();
            policy.image_family = families[1 - index];
            assert_eq!(
                authenticate_root(&policy, &bytes).unwrap_err(),
                RootError::PolicyRejected
            );
        }
    }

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
        crate::patch::patch_trust(&mut initial, &built.trust_bytes).unwrap();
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
