//! Intel format projection, never a source of compiler policy.
use crate::{
    build_plan::{BootImageFormat, BootstrapRole, ImageOperation, ImageStep},
    intel_plan::IntelStage,
    linker::X86PrologBody,
    plan::IntelPlan,
    x86_flash::{SlotLayoutKind, X86FlashAssembly, compute_slot_layout},
};
use fstart_core::board::{IntelMicrocodeConfig, MicrocodeConfig};
use fstart_core::*;

impl IntelPlan {
    /// Compatibility projection for image assembly only; never a compiler plan.
    pub fn assembly(&self) -> Result<crate::build_plan::FfsAssembly, String> {
        let prolog = self.prolog_body()?;
        let mut stages = hvec([]);
        for row in &self.stages {
            let reservation = self.reservations.stage(row.role);
            let ram = row.role == IntelStage::Ramstage;
            let boot = row.role == IntelStage::Bootblock;
            stages
                .push(StageConfig {
                    name: hstr(row.role.name()),
                    build: StageBuildConfig {
                        firmware_image: (boot || ram).then_some(FirmwareImageConfig {
                            temp_ram_buffer: None,
                        }),
                        verify_firmware: boot || ram,
                        load_next_stage: match row.role {
                            IntelStage::Bootblock => Some(hstr("postcar")),
                            IntelStage::Postcar => Some(hstr("ramstage")),
                            IntelStage::Ramstage => None,
                        },
                        payload: ram,
                        pci: ram,
                        acpi: ram,
                        smbios: ram,
                        mp: ram.then_some(MpBuildConfig {
                            max_cpus: self.max_cpus,
                            smm: true,
                        }),
                        ..Default::default()
                    },
                    load_addr: match &prolog {
                        Some(prolog) if boot => prolog.body_entry(),
                        _ => reservation.image.base,
                    },
                    data_addr: Some(reservation.writable.base),
                    stack_size: reservation
                        .stack
                        .try_into()
                        .map_err(|_| "stack too large")?,
                    heap_size: (reservation.heap != 0)
                        .then(|| u32::try_from(reservation.heap))
                        .transpose()
                        .map_err(|_| "heap too large")?,
                    runs_from: if boot { RunsFrom::Rom } else { RunsFrom::Ram },
                    compression: row.compression,
                })
                .map_err(|_| "too many stages")?;
        }
        let mut microcode = hvec([]);
        for path in &self.microcode {
            microcode
                .push(
                    path.as_str()
                        .try_into()
                        .map_err(|_| "microcode path too long")?,
                )
                .map_err(|_| "too many microcode files")?;
        }
        let mut bootstrap = vec![
            ("postcar".into(), BootstrapRole::Postcar),
            ("ramstage".into(), BootstrapRole::Mainstage),
        ];
        let mut file_alignments = vec![];
        if prolog.is_some() {
            bootstrap.insert(0, ("bootblock".into(), BootstrapRole::First));
            file_alignments.push(crate::build_plan::FileAlignment {
                file: "bootblock".into(),
                alignment: 4096,
            });
        }
        // Behind a prolog the FFS is all code: the mutable regions are below
        // it, in no slot.
        let whole_bios = prolog.is_none();
        Ok(crate::build_plan::FfsAssembly {
            platform: self.platform,
            memory: vec![MemoryRegion {
                name: hstr("bootstrap-ram"),
                base: self.reservations.bootstrap_ram.base,
                size: self.reservations.bootstrap_ram.size,
                kind: RegionKind::Ram,
            }],
            flash: whole_bios.then(|| self.flash.clone()),
            bootstrap,
            stages: StageLayout::MultiStage(stages),
            security: self.security.clone(),
            payload: self.payload_config.clone(),
            microcode: Some(MicrocodeConfig::Intel(IntelMicrocodeConfig {
                files: microcode,
                early: !self.intel_fit,
                mp: true,
                fit: self.intel_fit,
            })),
            data_assets: self.data_assets.clone(),
            file_assets: vec![],
            stage_compression: None,
            slot_stages: vec![],
            file_alignments,
            smm: Some(crate::build_plan::SmmFfsImage {
                unit: "smm".into(),
                amd_tseg_check: None,
            }),
            full_flash_image: whole_bios,
            boot_image_format: BootImageFormat::None,
            boot_hart_id: 0,
            build: BoardBuildPolicy {
                mutable_regions: if whole_bios {
                    self.mutable_regions.clone()
                } else {
                    Default::default()
                },
                firmware_image: FirmwareImagePolicy::memory_mapped(
                    self.reservations.firmware.base,
                    self.reservations.firmware.size,
                ),
                ..Default::default()
            },
        })
    }

    /// The bootblock of a chipset that has one as a prolog and a body.
    pub fn prolog_body(&self) -> Result<Option<X86PrologBody>, String> {
        self.slots
            .map(|_| {
                self.reservations
                    .prolog_body(!self.intel_fit, self.intel_fit)
            })
            .transpose()
    }

    /// The FFS, and the flash around it if RO has a prolog.
    pub fn images(&self) -> Result<Vec<ImageStep>, String> {
        let mut images = vec![self.assembly()?.into()];
        if let (Some(kind), Some(prolog)) = (self.slots, self.prolog_body()?) {
            let (flash, bios) = (self.reservations.flash, self.reservations.firmware);
            let bios = u32::try_from(bios.base - flash.base).map_err(|_| "BIOS offset")?;
            let below = bios + board::mutable_prefix_size(&self.mutable_regions, bios)?;
            let layout = compute_slot_layout(flash.size, prolog.prolog.size, below, kind, None)?;
            let (ffs_offset, region_size) = match kind {
                SlotLayoutKind::Plain => (
                    below.into(),
                    layout.region_size.saturating_sub(below.into()),
                ),
                SlotLayoutKind::RoA | SlotLayoutKind::RoAB => {
                    (layout.ro_offset, layout.region_size)
                }
            };
            images.push(ImageStep::new(
                "flash",
                ImageOperation::X86Flash(Box::new(X86FlashAssembly {
                    ffs: ImageStep::FFS.into(),
                    stage_unit: IntelStage::Bootblock.name().into(),
                    size: flash.size,
                    ffs_offset,
                    prolog_body: Some(prolog.flash_config(region_size, layout.slot_layout)?),
                })),
            ));
        }
        Ok(images)
    }
}
