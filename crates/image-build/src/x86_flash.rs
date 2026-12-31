//! x86 flash image composition below 4 GiB:
//! - monolithic x86 flash (QEMU Q35): ELF `PT_LOAD` segments + FFS + patched
//!   `_fstart_anchor_early` and `TrustBlock`;
//! - split prolog+body x86 flash (QEMU Q35): top-of-4-GiB prolog + FFS
//!   (optionally with RO/A(/B) slots) + `_fstart_prolog_config`;
//! - Intel legacy and descriptor-mode (IFD) flash: FFS + optional FSP
//!   components + sealed top-aligned XIP bootblock + optional Intel FIT.
use crate::build_plan::BuildPlan;
use crate::plan::{FlashTransport, Span};
use crate::summary::{FlashArea, Placement};
use fstart_core::ffs::trust::TRUST_SIZE;
use fstart_core::memory::FlashLayout;
use fstart_core::prolog::{PROLOG_CONFIG_MAGIC, PROLOG_CONFIG_VERSION, PrologConfig};
use fstart_ffs::builder::FinalizedExternalFile;
use fstart_ffs::slot_state::{SECTOR_SIZE, SlotExtent, SlotLayout};
use serde::{Deserialize, Serialize};
use std::path::Path;
use zerocopy::IntoBytes;
use zerocopy::byteorder::{U32, U64};

/// User-selected flash slot layout for split prolog+body x86_64 images.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotLayoutKind {
    #[default]
    Plain,
    RoA,
    RoAB,
}

impl SlotLayoutKind {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::RoA => "ro-a",
            Self::RoAB => "ro-a-b",
        }
    }
}

/// Serializable extent mirroring [`SlotExtent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct X86SlotExtent {
    pub offset: u32,
    pub size: u32,
}

impl From<SlotExtent> for X86SlotExtent {
    fn from(ext: SlotExtent) -> Self {
        Self {
            offset: ext.offset,
            size: ext.size,
        }
    }
}

impl From<X86SlotExtent> for SlotExtent {
    fn from(ext: X86SlotExtent) -> Self {
        Self {
            offset: ext.offset,
            size: ext.size,
        }
    }
}

/// Serializable RO/A or RO/A/B layout mirroring [`SlotLayout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum X86SlotLayout {
    RoA {
        slot_a: X86SlotExtent,
    },
    RoAB {
        slot_a: X86SlotExtent,
        slot_b: X86SlotExtent,
    },
}

impl X86SlotLayout {
    #[must_use]
    pub const fn kind(self) -> SlotLayoutKind {
        match self {
            Self::RoA { .. } => SlotLayoutKind::RoA,
            Self::RoAB { .. } => SlotLayoutKind::RoAB,
        }
    }

    #[must_use]
    pub fn to_slot_layout(self) -> SlotLayout {
        match self {
            Self::RoA { slot_a } => SlotLayout::RoA {
                slot_a: slot_a.into(),
            },
            Self::RoAB { slot_a, slot_b } => SlotLayout::RoAB {
                slot_a: slot_a.into(),
                slot_b: slot_b.into(),
            },
        }
    }

    #[must_use]
    pub fn from_slot_layout(layout: SlotLayout) -> Self {
        match layout {
            SlotLayout::RoA { slot_a } => Self::RoA {
                slot_a: slot_a.into(),
            },
            SlotLayout::RoAB { slot_a, slot_b } => Self::RoAB {
                slot_a: slot_a.into(),
                slot_b: slot_b.into(),
            },
        }
    }
}

impl SlotLayoutKind {
    /// The `--option layout=` value; a build without one is plain.
    pub fn from_option(value: Option<&str>) -> Result<Self, String> {
        match value {
            None | Some("plain") => Ok(Self::Plain),
            Some("ro-a") => Ok(Self::RoA),
            Some("ro-a-b") => Ok(Self::RoAB),
            Some(other) => Err(format!(
                "unknown layout '{other}'; expected plain, ro-a or ro-a-b"
            )),
        }
    }
}

/// The decoded flash and the part available to the recovery filesystem and
/// its writable copies. These are CPU addresses, not offsets in the chip.
/// Recorded in the bundle so choosing a layout never needs another link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotPlan {
    pub flash: Span,
    pub area: Span,
    pub alignment: u64,
    pub boot: SlotBoot,
}

/// What RO needs in addition to the plain filesystem to start a slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SlotBoot {
    /// Reset code and alias tables. The firmware mapping ends at `end`,
    /// above the filesystem if it also covers fixed-address files.
    Prolog { prolog: Span, end: u64 },
    /// Copies of the executables normally supplied by the boot ROM.
    External(Vec<crate::build_plan::FfsStage>),
}

impl SlotPlan {
    pub fn split(&self, kind: SlotLayoutKind) -> Result<ComputedFlashLayout, String> {
        if !self.flash.contains(self.area.base, self.area.size) {
            return Err("firmware window outside decoded flash".into());
        }
        let prefix = u32::try_from(self.area.base - self.flash.base)
            .map_err(|_| "flash prefix exceeds u32")?;
        compute_slot_layout_aligned(
            self.flash.size,
            self.flash.end()? - self.area.end()?,
            prefix,
            kind,
            self.alignment,
        )
    }
}

/// Computed slot and RO FFS geometry for one flash size and layout kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputedFlashLayout {
    pub slot_layout: Option<X86SlotLayout>,
    pub ro_offset: u64,
    pub region_size: u64,
}

/// Put `ffs` into the slot at `extent` of a new flash image, marked.
pub(crate) fn place_slot(flash: &mut [u8], extent: SlotExtent, ffs: &[u8]) -> Result<(), String> {
    use fstart_ffs::mark;
    if !mark::place_is_erased(ffs) {
        return Err("the slot image has something in the place of its marks".into());
    }
    let slot = flash
        .get_mut(extent.offset as usize..)
        .and_then(|flash| flash.get_mut(..extent.size as usize))
        .ok_or("slot outside the flash image")?
        .get_mut(..ffs.len())
        .ok_or("the slot image is larger than its slot")?;
    slot.copy_from_slice(ffs);
    mark::mark_new_flash(slot);
    Ok(())
}

/// Compute equal 4 KiB-aligned regions for `kind` inside a `flash_size`-byte
/// flash whose top `prolog_size` bytes hold RO's reset code (and what else the
/// platform keeps up there).
///
/// Places `RW_A` (and `RW_B`) after the platform's reserved prefix, and RO's FFS
/// contiguously below the prolog so
/// `layout.validate(ro_offset)` excludes RO from all writable extents.
pub fn compute_slot_layout(
    flash_size: u64,
    prolog_size: u64,
    reserved_prefix: u32,
    kind: SlotLayoutKind,
) -> Result<ComputedFlashLayout, String> {
    compute_slot_layout_aligned(
        flash_size,
        prolog_size,
        reserved_prefix,
        kind,
        SECTOR_SIZE as u64,
    )
}

/// The erase and protection granularity can exceed the slot's first sector.
pub fn compute_slot_layout_aligned(
    flash_size: u64,
    prolog_size: u64,
    reserved_prefix: u32,
    kind: SlotLayoutKind,
    sector: u64,
) -> Result<ComputedFlashLayout, String> {
    if !sector.is_power_of_two()
        || sector < SECTOR_SIZE as u64
        || flash_size == 0
        || flash_size > (1u64 << 32)
        || !flash_size.is_multiple_of(sector)
        || prolog_size == 0
        || !prolog_size.is_multiple_of(sector)
        || prolog_size >= flash_size
    {
        return Err(format!(
            "invalid flash/prolog geometry ({flash_size:#x}/{prolog_size:#x})"
        ));
    }
    let usable = flash_size - prolog_size;
    if kind == SlotLayoutKind::Plain {
        return Ok(ComputedFlashLayout {
            slot_layout: None,
            ro_offset: 0,
            region_size: usable,
        });
    }
    if !u64::from(reserved_prefix).is_multiple_of(sector) {
        return Err("reserved flash prefix is not sector aligned".into());
    }
    let slot_start = u64::from(reserved_prefix);
    let copies: u64 = match kind {
        SlotLayoutKind::RoA => 2,
        SlotLayoutKind::RoAB => 3,
        SlotLayoutKind::Plain => unreachable!(),
    };
    let region_size = usable
        .checked_sub(slot_start)
        .map(|space| (space / copies) & !(sector - 1))
        .unwrap_or(0);
    if region_size == 0 {
        return Err(format!(
            "no room for {} slots after the reserved prefix",
            kind.name()
        ));
    }
    let slot_size = u32::try_from(region_size).map_err(|_| "slot size exceeds u32")?;
    let ro_offset = usable - region_size;
    let ro_offset_u32 = u32::try_from(ro_offset).map_err(|_| "RO offset exceeds u32")?;
    let slot_a = SlotExtent {
        offset: reserved_prefix,
        size: slot_size,
    };
    let layout = match kind {
        SlotLayoutKind::RoA => SlotLayout::RoA { slot_a },
        SlotLayoutKind::RoAB => SlotLayout::RoAB {
            slot_a,
            slot_b: SlotExtent {
                offset: slot_a.offset + slot_size,
                size: slot_size,
            },
        },
        SlotLayoutKind::Plain => unreachable!(),
    };
    layout
        .validate(ro_offset_u32)
        .map_err(|e| format!("computed {} slot layout invalid: {e:?}", kind.name()))?;
    Ok(ComputedFlashLayout {
        slot_layout: Some(X86SlotLayout::from_slot_layout(layout)),
        ro_offset,
        region_size,
    })
}

fn format_unfitting_layout_error(
    ffs_len: u64,
    flash_size: u64,
    prolog_size: u64,
    reserved_prefix: u32,
    requested: SlotLayoutKind,
    requested_region_size: u64,
) -> String {
    let alternatives: Vec<String> = [
        SlotLayoutKind::RoAB,
        SlotLayoutKind::RoA,
        SlotLayoutKind::Plain,
    ]
    .into_iter()
    .filter(|&candidate| candidate != requested)
    .filter_map(|candidate| {
        let computed =
            compute_slot_layout(flash_size, prolog_size, reserved_prefix, candidate).ok()?;
        (computed.region_size >= ffs_len).then(|| {
            format!(
                "{} (region size {:#x})",
                candidate.name(),
                computed.region_size
            )
        })
    })
    .collect();
    if alternatives.is_empty() {
        let plain_max = flash_size.saturating_sub(prolog_size);
        format!(
            "FFS image ({ffs_len:#x} bytes) does not fit in {} layout (region size {requested_region_size:#x}) or any other layout in {flash_size:#x}-byte flash (max plain region size {plain_max:#x})",
            requested.name(),
        )
    } else {
        format!(
            "FFS image ({ffs_len:#x} bytes) does not fit in {} layout (region size {requested_region_size:#x} in {flash_size:#x}-byte flash); fits in: {}",
            requested.name(),
            alternatives.join(", "),
        )
    }
}

/// Split prolog+body placement in an x86 flash image: the prolog sits at the
/// top of 4 GiB, the body is the FFS `stage` entry in place (already patched
/// and signed by the FFS builder), and `_fstart_prolog_config` in the prolog
/// records RO's FFS window, the body's offset within it, and any RO/A(/B) slot
/// layout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct X86PrologBodyFlash {
    /// Prolog window at the top of 4 GiB.
    pub prolog: Span,
    /// Reserved RAM/CAR span for the prolog's initial page tables, slot alias
    /// page tables, and RO-to-slot handoff data, taken from `X86PrologBody`.
    pub prolog_ram: Span,
    /// Virtual entry address of the body (DRAM address or XIP alias vaddr).
    pub body_entry: u64,
    /// Byte length of RO's FFS window in flash (nonzero, 4 KiB-aligned).
    pub region_size: u64,
    /// Optional RO/A or RO/A/B slot layout placed below RO's FFS region.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_layout: Option<X86SlotLayout>,
}

/// Layout and composition mode of an x86 flash image.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum X86FlashKind {
    /// Monolithic x86 stage overlaid at its ELF `PT_LOAD` addresses with
    /// `_fstart_anchor_early` and `TrustBlock` patched from the FFS.
    TopAligned {
        /// Flash size; the flash ends at 4 GiB.
        size: u64,
        /// Where the FFS sits in the flash.
        ffs_offset: u64,
    },
    /// Split prolog+body placement (load-and-jump or XIP-alias) with optional
    /// RO/A(/B) slots.
    PrologBody {
        /// Flash size; the flash ends at 4 GiB.
        size: u64,
        /// Where the RO FFS sits in the flash.
        ffs_offset: u64,
        #[serde(flatten)]
        config: X86PrologBodyFlash,
        /// Some machines also need the descriptor and silicon-fixed files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intel: Option<Box<FlashTransport>>,
    },
    /// Intel legacy or descriptor-mode (IFD) flash: top-aligned XIP bootblock
    /// sealed by the FFS builder, optional fixed-address FSP components, and
    /// optional Intel FIT verification.
    Intel(FlashTransport),
}

/// The x86 flash image operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct X86FlashAssembly {
    /// The FFS image step whose artefact the flash carries.
    pub ffs: String,
    /// The stage unit whose linked ELF supplies the flash segments.
    pub stage_unit: String,
    pub kind: X86FlashKind,
}

impl X86FlashAssembly {
    /// Split prolog+body configuration, if this is a prolog+body flash.
    #[must_use]
    pub fn prolog_body(&self) -> Option<&X86PrologBodyFlash> {
        match &self.kind {
            X86FlashKind::PrologBody { config, .. } => Some(config),
            _ => None,
        }
    }

    /// Physical flash layout, if this is an Intel legacy or IFD flash.
    #[must_use]
    pub fn intel_layout(&self) -> Option<&FlashTransport> {
        match &self.kind {
            X86FlashKind::Intel(transport) => Some(transport),
            X86FlashKind::PrologBody { intel, .. } => intel.as_deref(),
            _ => None,
        }
    }

    pub fn validate(&self, plan: &BuildPlan) -> Result<(), String> {
        if !plan.platform.is_x86() {
            return Err("an x86 flash image needs an x86 plan".into());
        }
        if !plan.stages.contains(&self.stage_unit) {
            return Err(format!(
                "x86 flash stage unit {} is no image stage",
                self.stage_unit
            ));
        }
        match &self.kind {
            X86FlashKind::Intel(transport) => {
                let _ = transport.decode()?;
                Ok(())
            }
            X86FlashKind::TopAligned { size, ffs_offset } => {
                if *size == 0 || *size > 1 << 32 || *ffs_offset >= *size {
                    return Err("x86 flash size or FFS offset out of range".into());
                }
                Ok(())
            }
            X86FlashKind::PrologBody {
                size,
                ffs_offset,
                config: cfg,
                intel,
            } => {
                if let Some(transport) = intel {
                    let (flash, bios) = transport.windows()?;
                    if flash.size != *size
                        || *ffs_offset < bios.base - flash.base
                        || bios.end()? != 1u64 << 32
                    {
                        return Err("prolog image outside BIOS region".into());
                    }
                }
                if *size == 0 || *size > 1 << 32 || *ffs_offset >= *size {
                    return Err("x86 flash size or FFS offset out of range".into());
                }
                let flash_base = (1u64 << 32) - *size;
                let prolog_end = cfg.prolog.end()?;
                let prolog_ram_end = cfg.prolog_ram.end()?;
                let region_base = flash_base
                    .checked_add(*ffs_offset)
                    .ok_or("x86 prolog+body FFS base overflow")?;
                let region_end = region_base
                    .checked_add(cfg.region_size)
                    .ok_or("x86 prolog+body FFS window overflow")?;
                if prolog_end != 1u64 << 32
                    || cfg.prolog.base < flash_base
                    || !cfg.prolog.base.is_multiple_of(4096)
                    || !ffs_offset.is_multiple_of(4096)
                    || cfg.region_size == 0
                    || !cfg.region_size.is_multiple_of(4096)
                    || region_end > cfg.prolog.base
                    || !cfg.prolog_ram.base.is_multiple_of(4096)
                    || if intel.is_some() {
                        cfg.prolog_ram.size != fstart_core::prolog::CAR_HANDOFF_SIZE
                    } else {
                        !cfg.prolog_ram.size.is_multiple_of(4096)
                            || cfg.prolog_ram.size < fstart_core::prolog::PROLOG_RAM_MIN_SIZE
                    }
                    || prolog_ram_end > 1u64 << 32
                    || cfg.prolog_ram.overlaps(cfg.prolog)
                {
                    return Err("x86 prolog+body flash parameters out of range".into());
                }
                if let Some(slot_layout) = cfg.slot_layout {
                    let ro_off = u32::try_from(*ffs_offset).map_err(|_| "RO offset exceeds u32")?;
                    slot_layout
                        .to_slot_layout()
                        .validate(ro_off)
                        .map_err(|e| format!("x86 prolog+body slot layout invalid: {e:?}"))?;
                }
                Ok(())
            }
        }
    }

    /// The flash image of `ffs` and the linked `stage_elf` for QEMU Q35
    /// (`TopAligned` or `PrologBody`). Returns the image and what was patched
    /// where.
    pub fn compose(
        &self,
        ffs: &[u8],
        stage_elf: &[u8],
        stage_path: &Path,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        let (flash_size, ffs_off) = match &self.kind {
            X86FlashKind::TopAligned { size, ffs_offset } => (*size, *ffs_offset),
            X86FlashKind::PrologBody {
                size,
                ffs_offset,
                config,
                ..
            } => {
                return self.compose_prolog_body(
                    *size,
                    *ffs_offset,
                    config,
                    ffs,
                    stage_elf,
                    stage_path,
                );
            }
            X86FlashKind::Intel(_) => {
                return Err("Intel flash images must be composed via compose_intel".into());
            }
        };
        let size = usize::try_from(flash_size).map_err(|_| "x86 flash size exceeds memory")?;
        let flash_base = (1u64 << 32) - flash_size;
        let mut flash = vec![0xffu8; size];
        let mut notes = Vec::new();
        overlay_elf_segments(stage_elf, stage_path, &mut flash, flash_base)?;
        notes.push(format!(
            "x86 flash: overlaid flash PT_LOAD segments from {}",
            stage_path.display()
        ));

        let ffs_offset = ffs_off as usize;
        let ffs_end = ffs_offset
            .checked_add(ffs.len())
            .ok_or("FFS range overflows the x86 flash")?;
        let bootblock_start = size.saturating_sub(0x1000); // last 4K
        if ffs_end > bootblock_start {
            return Err(format!(
                "FFS image ({} bytes) at offset {ffs_offset:#x} overlaps boot block at {bootblock_start:#x}",
                ffs.len(),
            ));
        }
        flash[ffs_offset..ffs_end].copy_from_slice(ffs);

        let ffs_anchor = crate::patch::find_ffs_anchor_offset(ffs)
            .ok_or("failed to locate the patched FSTART anchor in the FFS image")?;
        let stage_anchor =
            elf_symbol_flash_offset(stage_elf, "_fstart_anchor_early", flash_base, flash_size)?
                .ok_or_else(|| {
                    format!(
                        "missing _fstart_anchor_early in {} while building the x86 flash",
                        stage_path.display()
                    )
                })?;
        let anchor_size = fstart_core::ffs::LOCATOR_SIZE;
        if ffs_anchor + anchor_size > ffs.len() || stage_anchor + anchor_size > flash.len() {
            return Err(format!(
                "x86 anchor patch out of bounds: FFS offset {ffs_anchor:#x}, flash offset {stage_anchor:#x}"
            ));
        }
        flash[stage_anchor..stage_anchor + anchor_size]
            .copy_from_slice(&ffs[ffs_anchor..ffs_anchor + anchor_size]);
        notes.push(format!(
            "x86 flash: patched anchor at flash offset {stage_anchor:#x} (from FFS offset {ffs_anchor:#x})"
        ));
        // The trust search must see final bytes, and the patched site must
        // not overlap the FFS window it was just copied beside.
        let trust = crate::patch::patch_trust_from_ffs(&mut flash, ffs)?;
        if trust < ffs_end && trust + TRUST_SIZE > ffs_offset {
            return Err(format!(
                "stage trust at flash offset {trust:#x} overlaps the FFS window \
                 [{ffs_offset:#x}..{ffs_end:#x})",
            ));
        }
        notes.push(format!(
            "x86 flash: patched trust at flash offset {trust:#x}"
        ));
        Ok((flash, notes))
    }

    /// Compose an Intel legacy or descriptor-mode (IFD) flash image with a
    /// sealed top-aligned XIP bootblock, optional FSP components, and optional
    /// FIT verification.
    pub(crate) fn compose_intel(
        &self,
        ffs: &[u8],
        stage_elf: &[u8],
        stage_elf_path: &Path,
        sealed: &FinalizedExternalFile,
        placed: &[&FinalizedExternalFile],
        fit: Option<&crate::intel_fit::Resolved>,
    ) -> Result<(Vec<u8>, Placement), String> {
        let transport = self
            .intel_layout()
            .ok_or("Intel flash composition requires an Intel flash layout")?;
        let (flash_win, bios_win) = transport.windows()?;
        let flash_size = usize::try_from(flash_win.size).map_err(|_| "flash size exceeds usize")?;
        let bios_size = usize::try_from(bios_win.size).map_err(|_| "BIOS size exceeds usize")?;
        let bios_base = bios_win.base;
        let (bios_offset, ifd_areas) = match transport.decode()? {
            FlashLayout::IntelIfd(ifd) => {
                let bios = ifd
                    .bios_region()
                    .ok_or("Intel IFD flash_layout requires a BIOS region")?;
                let bios_end = bios
                    .offset
                    .checked_add(bios.size)
                    .ok_or("Intel IFD BIOS region overflows u32")?;
                if bios_end > ifd.size() {
                    return Err(format!(
                        "Intel IFD BIOS region [{:#x}..{:#x}) exceeds flash size {:#x}",
                        bios.offset,
                        bios_end,
                        ifd.size()
                    ));
                }
                let areas: Vec<FlashArea> = ifd
                    .regions
                    .as_slice()
                    .iter()
                    .filter(|region| region.size != 0)
                    .map(|region| FlashArea::new(region.kind.as_str(), region.offset, region.size))
                    .collect();
                (bios.offset, Some(areas))
            }
            FlashLayout::X86Legacy(_) => (0, None),
        };

        if !placed.is_empty() && ifd_areas.is_none() {
            return Err("files at fixed addresses need an Intel descriptor flash layout".into());
        }
        if ffs.len() > bios_size {
            return Err(format!(
                "FFS image ({} bytes) exceeds BIOS region ({bios_size} bytes)",
                ffs.len()
            ));
        }

        let mut image = vec![0xffu8; flash_size];
        let bios_start = bios_offset as usize;
        let bios_end = bios_start + bios_size;
        image[bios_start..bios_start + ffs.len()].copy_from_slice(ffs);

        // The FFS builder checked these against the FFS and each other.
        for file in placed {
            let start = bios_start + file.offset as usize;
            let end = start
                .checked_add(file.data.len())
                .filter(|&end| end <= bios_end)
                .ok_or_else(|| format!("'{}' lies outside the BIOS region", file.file))?;
            image[start..end].copy_from_slice(&file.data);
        }

        let bios_cpu_end = bios_base + bios_size as u64;
        let mut first_flash_load: Option<usize> = None;
        for segment in crate::elf::load_segments(stage_elf, stage_elf_path)? {
            if segment.filesz == 0 || segment.paddr < bios_base || segment.paddr >= bios_cpu_end {
                continue;
            }
            let off = bios_start + (segment.paddr - bios_base) as usize;
            let seg_size = segment.filesz as usize;
            if off.checked_add(seg_size).is_none_or(|end| end > bios_end) {
                return Err(format!(
                    "bootblock segment paddr={:#x} size={seg_size:#x} outside BIOS region",
                    segment.paddr
                ));
            }
            first_flash_load = Some(first_flash_load.map_or(off, |first| first.min(off)));
        }

        let bootblock_data = &sealed.data;
        if bootblock_data.len() > bios_size {
            return Err(format!(
                "bootblock flat binary is {} bytes, larger than BIOS region size {bios_size}",
                bootblock_data.len()
            ));
        }
        let xip_offset = bios_end - bootblock_data.len();
        let ffs_end = bios_start + ffs.len();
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
        image[xip_offset..xip_offset + bootblock_data.len()].copy_from_slice(bootblock_data);

        let bios_slice = &image[bios_start..bios_end];
        let start = sealed.offset as usize;
        let end = start
            .checked_add(sealed.data.len())
            .ok_or("sealed reset range overflow")?;
        if bios_slice.get(start..end) != Some(sealed.data.as_slice()) {
            return Err("emitted reset bytes differ from sealed FFS file".into());
        }
        // Require a patched locator inside the sealed reset image so a
        // missing placeholder cannot silently produce an unbootable ROM.
        let has_locator = sealed
            .data
            .windows(fstart_core::ffs::LOCATOR_SIZE)
            .enumerate()
            .any(|(off, window)| {
                fstart_core::ffs::LocatorBlock::parse(window).is_some_and(|loc| {
                    loc.anchor_offset.get() as usize == start + off && loc.root_size.get() != 0
                })
            });
        if !has_locator {
            return Err("sealed reset image contains no patched FFS locator".into());
        }
        if let Some(fit) = fit {
            fit.verify(bios_slice)?;
        }

        let areas = ifd_areas.unwrap_or_else(|| {
            vec![
                FlashArea::new("ffs", 0u64, ffs.len() as u64),
                FlashArea::new("bootblock", xip_offset as u64, bootblock_data.len() as u64),
            ]
        });
        Ok((
            image,
            Placement {
                areas,
                ffs_offset: u64::from(bios_offset),
            },
        ))
    }

    fn compose_prolog_body(
        &self,
        flash_size: u64,
        ffs_off: u64,
        cfg: &X86PrologBodyFlash,
        ffs: &[u8],
        stage_elf: &[u8],
        stage_path: &Path,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        use fstart_core::ffs::{Compression, EntryContent, FileType};
        use fstart_ffs::FfsReader;

        let size = usize::try_from(flash_size).map_err(|_| "x86 flash size exceeds memory")?;
        let flash_base = (1u64 << 32) - flash_size;
        let prolog_end = cfg.prolog.end()?;
        let mut flash = vec![0xffu8; size];
        let mut notes = Vec::new();

        let prolog_off = cfg
            .prolog
            .base
            .checked_sub(flash_base)
            .ok_or("x86 prolog lies below the flash")? as usize;

        // 1. Overlay only the identity-mapped prolog PT_LOAD segments at top of 4 GiB.
        overlay_elf_segments_range(
            stage_elf,
            stage_path,
            &mut flash,
            flash_base,
            cfg.prolog.base,
            prolog_end,
        )?;
        notes.push(format!(
            "x86 prolog+body flash: overlaid prolog PT_LOAD segments from {}",
            stage_path.display()
        ));

        // 2. Check flash layout non-overlap and place the signed FFS image.
        let region_base = flash_base
            .checked_add(ffs_off)
            .ok_or("FFS region base overflow")?;
        let region_end = region_base
            .checked_add(cfg.region_size)
            .ok_or("FFS region end overflow")?;
        if region_end > cfg.prolog.base {
            return Err(format!(
                "x86 prolog+body RO region [{region_base:#x}..{region_end:#x}) overlaps prolog at {:#x}",
                cfg.prolog.base
            ));
        }
        if ffs.len() as u64 > cfg.region_size {
            let requested = cfg
                .slot_layout
                .map_or(SlotLayoutKind::Plain, X86SlotLayout::kind);
            return Err(format_unfitting_layout_error(
                ffs.len() as u64,
                flash_size,
                cfg.prolog.size,
                cfg.slot_layout
                    .map_or(0, |layout| layout.to_slot_layout().start()),
                requested,
                cfg.region_size,
            ));
        }
        let ffs_offset = ffs_off as usize;
        let ffs_end = ffs_offset
            .checked_add(ffs.len())
            .ok_or("FFS range overflows the x86 flash")?;
        if ffs_end > prolog_off {
            return Err(format!(
                "x86 prolog+body flash regions overlap (ffs=[{ffs_offset:#x}..{ffs_end:#x}), prolog={prolog_off:#x})"
            ));
        }
        flash[ffs_offset..ffs_end].copy_from_slice(ffs);
        if let Some(slot_layout) = cfg.slot_layout {
            let layout = slot_layout.to_slot_layout();
            let ro_off_u32 = u32::try_from(ffs_off).map_err(|_| "RO offset exceeds u32")?;
            layout
                .validate(ro_off_u32)
                .map_err(|e| format!("x86 slot layout invalid: {e:?}"))?;
            for slot in [
                fstart_ffs::slot_state::Slot::A,
                fstart_ffs::slot_state::Slot::B,
            ] {
                let Some(extent) = layout.extent(slot) else {
                    continue;
                };
                if ffs.len() as u64 > u64::from(extent.size) {
                    return Err(format_unfitting_layout_error(
                        ffs.len() as u64,
                        flash_size,
                        cfg.prolog.size,
                        layout.start(),
                        slot_layout.kind(),
                        u64::from(extent.size),
                    ));
                }
                place_slot(&mut flash, extent, ffs)?;
            }
        }

        // 3. Locate and verify the body inside the FFS `stage` entry.
        let reader = FfsReader::new(ffs);
        let ffs_anchor = crate::patch::find_ffs_anchor_offset(ffs)
            .ok_or("failed to locate the patched FSTART anchor in the FFS image")?;
        let anchor = reader
            .read_anchor(ffs_anchor)
            .map_err(|e| format!("failed to read FFS anchor: {e:?}"))?;
        let manifest = reader
            .read_manifest(&anchor)
            .map_err(|e| format!("failed to verify FFS manifest: {e:?}"))?;
        let ro = FfsReader::find_region(&manifest, "ro")
            .map_err(|e| format!("FFS missing 'ro' region: {e:?}"))?;
        let entry = FfsReader::find_entry(ro, &self.stage_unit)
            .map_err(|e| format!("FFS 'ro' region missing '{}' entry: {e:?}", self.stage_unit))?;
        let EntryContent::File {
            file_type: FileType::StageCode,
            segments,
            ..
        } = &entry.content
        else {
            return Err(format!("FFS entry '{}' is not StageCode", self.stage_unit));
        };
        let [seg] = segments.as_slice() else {
            return Err(format!(
                "FFS stage '{}' must be a single flat segment",
                self.stage_unit
            ));
        };
        if seg.compression != Compression::None || seg.stored_size == 0 {
            return Err(format!(
                "FFS stage '{}' must be non-empty and uncompressed",
                self.stage_unit
            ));
        }
        reader
            .verify_entry_digests(entry, ro)
            .map_err(|e| format!("FFS stage '{}' digest mismatch: {e:?}", self.stage_unit))?;

        let entry_ffs_off = u64::from(ro.offset)
            .checked_add(u64::from(entry.offset))
            .and_then(|off| off.checked_add(u64::from(seg.offset)))
            .ok_or("FFS stage offset overflow")?;
        let body_len = u64::from(seg.stored_size);
        if !entry_ffs_off.is_multiple_of(4096) {
            return Err(format!(
                "FFS stage '{}' region offset {entry_ffs_off:#x} is not 4 KiB-aligned",
                self.stage_unit
            ));
        }
        if entry_ffs_off
            .checked_add(body_len)
            .is_none_or(|end| end > cfg.region_size)
        {
            return Err(format!(
                "FFS stage '{}' exceeds RO region size {:#x}",
                self.stage_unit, cfg.region_size
            ));
        }
        let body_flash_off = ffs_off
            .checked_add(entry_ffs_off)
            .ok_or("body flash offset overflow")?;
        let body_phys = region_base
            .checked_add(entry_ffs_off)
            .ok_or("body physical address overflow")?;
        if !body_phys.is_multiple_of(4096) {
            return Err(format!(
                "FFS stage '{}' flash address {body_phys:#x} is not 4 KiB-aligned",
                self.stage_unit
            ));
        }
        // The prolog builds its tables inside `prolog_ram` after copying a
        // load-and-jump body: they must not land on it.
        if cfg.body_entry < (1u64 << 32)
            && cfg.prolog_ram.overlaps(Span {
                base: cfg.body_entry,
                size: body_len,
            })
        {
            return Err(format!(
                "prolog RAM at {:#x}+{:#x} overlaps the body at {:#x}+{:#x}",
                cfg.prolog_ram.base, cfg.prolog_ram.size, cfg.body_entry, body_len
            ));
        }
        const XIP_ALIAS_WINDOW_MAX: u64 = 2 * 1024 * 1024;
        if cfg.body_entry >= (1u64 << 32) && body_len > XIP_ALIAS_WINDOW_MAX {
            return Err(format!(
                "XIP-aliased body ({body_len:#x} bytes) exceeds 2 MiB alias window"
            ));
        }

        // Verify the FFS builder patched the body's anchor and trust block in place.
        let body_anchor =
            elf_symbol_flash_offset(stage_elf, "_fstart_body_anchor", cfg.body_entry, body_len)?
                .ok_or("missing _fstart_body_anchor in split body")?;
        let expected_ffs_anchor = usize::try_from(entry_ffs_off)
            .ok()
            .and_then(|off| off.checked_add(body_anchor))
            .ok_or("body anchor offset overflow")?;
        if ffs_anchor != expected_ffs_anchor {
            return Err(format!(
                "FFS anchor at {ffs_anchor:#x} does not match stage '{}' _fstart_body_anchor at {expected_ffs_anchor:#x}",
                self.stage_unit,
            ));
        }
        let stage_bytes = reader.read_segment_data(seg, ro, entry).map_err(|e| {
            format!(
                "failed to read FFS stage '{}' bytes: {e:?}",
                self.stage_unit
            )
        })?;
        let trust_placeholder = crate::patch::trust_placeholder();
        if stage_bytes.len() >= TRUST_SIZE
            && (0..=stage_bytes.len() - TRUST_SIZE)
                .step_by(8)
                .any(|off| stage_bytes[off..off + TRUST_SIZE] == trust_placeholder)
        {
            return Err(format!(
                "unpatched trust placeholder found in FFS stage '{}'",
                self.stage_unit,
            ));
        }
        if cfg.slot_layout.is_some() {
            use fstart_ffs::root::{BootstrapRole, ROOT_SIZE, Root};
            if anchor.root_offset.get() != 0 {
                return Err(format!(
                    "slot layout requires FFS Root at offset 0 (found {:#x})",
                    anchor.root_offset.get()
                ));
            }
            let root = ffs
                .get(..ROOT_SIZE)
                .ok_or_else(|| "FFS smaller than Root".to_string())
                .and_then(|bytes| {
                    Root::parse(bytes).map_err(|e| format!("invalid Root at offset 0: {e:?}"))
                })?;
            let desc = root
                .descriptors
                .iter()
                .flatten()
                .find(|d| {
                    d.role
                        == if self.intel_layout().is_some() {
                            BootstrapRole::First
                        } else {
                            BootstrapRole::Mainstage
                        }
                })
                .ok_or("slot FFS Root missing entry descriptor")?;
            if desc.offset != entry_ffs_off
                || (desc.role == BootstrapRole::First && desc.offset != SECTOR_SIZE as u64)
                || desc.stored_size != body_len
                || desc.loaded_size != body_len
                || desc.load_addr != cfg.body_entry
                || desc.entry_offset != 0
                || desc.compression != Compression::None
            {
                return Err(format!(
                    "slot FFS Root entry descriptor does not match stage '{}' (offset={:#x}/{entry_ffs_off:#x}, size={:#x}/{body_len:#x}, load={:#x}/{:#x})",
                    self.stage_unit, desc.offset, desc.stored_size, desc.load_addr, cfg.body_entry
                ));
            }
        }

        // 4. Patch the PrologConfig wire struct in the prolog.
        let cfg_off = elf_symbol_flash_offset(
            stage_elf,
            "_fstart_prolog_config",
            cfg.prolog.base,
            cfg.prolog.size,
        )?
        .ok_or("missing _fstart_prolog_config in prolog")?;
        let cfg_flash_off = prolog_off + cfg_off;
        let prolog_ram_size =
            u32::try_from(cfg.prolog_ram.size).map_err(|_| "prolog RAM size exceeds u32")?;
        let in_prolog =
            |symbol| elf_symbol_flash_offset(stage_elf, symbol, cfg.prolog.base, cfg.prolog.size);
        let rom_tables = if let Some(tables) = in_prolog("_prolog_tables")? {
            // RO executes in place. Each slot maps the same offset, but can
            // grow past the end of the factory body on later releases.
            let mut map = |name, base: u64, length: u64| -> Result<(), String> {
                let offset = in_prolog(name)?.ok_or_else(|| format!("missing {name} in prolog"))?;
                let pt = flash
                    .get_mut(prolog_off + offset..)
                    .and_then(|b| b.get_mut(..4096))
                    .ok_or("alias page table outside flash")?;
                if !offset.is_multiple_of(4096) || !base.is_multiple_of(4096) {
                    return Err("unaligned alias page table or mapping".into());
                }
                pt.fill(0);
                // P, US and A. A must already be set: page walks cannot write ROM.
                const READ_ONLY: u64 = 0x25;
                for (page, leaf) in (0..length.div_ceil(4096)).zip(pt.as_chunks_mut::<8>().0) {
                    *leaf = ((base + page * 4096) | READ_ONLY).to_le_bytes();
                }
                Ok(())
            };
            map("_prolog_alias_pt", body_phys, body_len)?;
            if let Some(layout) = cfg.slot_layout {
                use fstart_ffs::slot_state::Slot;
                for (slot, symbol) in [
                    (Slot::A, "_prolog_alias_pt_a"),
                    (Slot::B, "_prolog_alias_pt_b"),
                ] {
                    if let Some(extent) = layout.to_slot_layout().extent(slot) {
                        let base = flash_base + u64::from(extent.offset) + entry_ffs_off;
                        let len = u64::from(extent.size)
                            .checked_sub(entry_ffs_off)
                            .ok_or("body outside slot")?;
                        map(symbol, base, len)?;
                    }
                }
            }
            u32::try_from(cfg.prolog.base + tables as u64).map_err(|_| "prolog table address")?
        } else {
            0
        };
        if let Some(early) = in_prolog("_fstart_anchor_early")? {
            use fstart_core::ffs::{LOCATOR_SIZE, LocatorBlock};
            use zerocopy::FromBytes;
            let mut locator = LocatorBlock::read_from_bytes(&ffs[ffs_anchor..][..LOCATOR_SIZE])
                .map_err(|_| "FFS locator")?;
            // Before Rust, the microcode loader subtracts this distance to
            // find RO's FFS without knowing the installed layout.
            locator.anchor_offset = u32::try_from(cfg.prolog.base + early as u64 - region_base)
                .map_err(|_| "early locator offset")?
                .into();
            flash
                .get_mut(prolog_off + early..)
                .and_then(|b| b.get_mut(..LOCATOR_SIZE))
                .ok_or("early locator outside flash")?
                .copy_from_slice(locator.as_bytes());
        }
        let mut prolog_cfg = PrologConfig {
            magic: PROLOG_CONFIG_MAGIC,
            version: U32::new(PROLOG_CONFIG_VERSION),
            rom_tables: U32::new(rom_tables),
            region_base: U64::new(region_base),
            region_size: U64::new(cfg.region_size),
            body_offset: U64::new(entry_ffs_off),
            body_size: U64::new(body_len),
            body_entry: U64::new(cfg.body_entry),
            tables_base: U64::new(cfg.prolog_ram.base),
            flash_base: U64::new(flash_base),
            flash_size: U64::new(flash_size),
            slot_count: U32::new(0),
            slot_a_offset: U32::new(0),
            slot_a_size: U32::new(0),
            slot_b_offset: U32::new(0),
            slot_b_size: U32::new(0),
            prolog_ram_size: U32::new(prolog_ram_size),
        };
        SlotLayout::encode_into_prolog(
            cfg.slot_layout.map(X86SlotLayout::to_slot_layout),
            &mut prolog_cfg,
        );
        if !prolog_cfg.is_valid() {
            return Err("assembled PrologConfig failed validation".into());
        }
        let cfg_bytes = prolog_cfg.as_bytes();
        let cfg_end = cfg_flash_off
            .checked_add(cfg_bytes.len())
            .filter(|&end| end <= flash.len())
            .ok_or("prolog config patch exceeds flash bounds")?;
        flash[cfg_flash_off..cfg_end].copy_from_slice(cfg_bytes);

        notes.push(format!(
            "x86 prolog+body flash: layout={}, region={region_base:#x}+{:#x}, body={body_len:#x} bytes at FFS entry '{}' (region+{entry_ffs_off:#x}, phys={body_phys:#x}, flash+{body_flash_off:#x}), entry={:#x}, prolog_ram={:#x}+{:#x}, prolog_cfg={:#x}",
            cfg.slot_layout
                .map_or(SlotLayoutKind::Plain, X86SlotLayout::kind)
                .name(),
            cfg.region_size,
            self.stage_unit,
            cfg.body_entry,
            cfg.prolog_ram.base,
            cfg.prolog_ram.size,
            flash_base + cfg_flash_off as u64,
        ));
        Ok((flash, notes))
    }
}

fn elf_symbol_flash_offset(
    elf: &[u8],
    symbol: &str,
    flash_base: u64,
    flash_size: u64,
) -> Result<Option<usize>, String> {
    use object::{Object, ObjectSymbol};
    let file = object::File::parse(elf).map_err(|e| format!("failed to parse stage ELF: {e}"))?;
    Ok(file.symbols().find_map(|sym| {
        let address = sym.address();
        (sym.name() == Ok(symbol) && (flash_base..flash_base + flash_size).contains(&address))
            .then(|| (address - flash_base) as usize)
    }))
}

/// Overlay the file-backed `PT_LOAD` segments of `elf` that lie in the
/// flash at their physical addresses. A zero overlay means a mis-linked
/// ELF or a wrong base and would silently produce a flash without reset
/// vector, so it is an error.
fn overlay_elf_segments(
    elf: &[u8],
    path: &Path,
    flash: &mut [u8],
    flash_base: u64,
) -> Result<(), String> {
    let flash_end = flash_base + flash.len() as u64;
    overlay_elf_segments_range(elf, path, flash, flash_base, flash_base, flash_end)
}

fn overlay_elf_segments_range(
    elf: &[u8],
    path: &Path,
    flash: &mut [u8],
    flash_base: u64,
    range_start: u64,
    range_end: u64,
) -> Result<(), String> {
    let mut overlaid = 0u32;
    for segment in crate::elf::load_segments(elf, path)? {
        if segment.filesz == 0 {
            continue;
        }
        let end = segment
            .paddr
            .checked_add(segment.filesz)
            .ok_or("stage ELF segment address overflow")?;
        if end <= range_start || segment.paddr >= range_end {
            continue;
        }
        if segment.paddr < range_start || end > range_end {
            return Err(format!(
                "stage ELF segment [{:#x}..{end:#x}) straddles [{range_start:#x}..{range_end:#x}) in {}",
                segment.paddr,
                path.display()
            ));
        }
        let source = usize::try_from(segment.offset)
            .ok()
            .zip(usize::try_from(segment.filesz).ok())
            .and_then(|(start, size)| elf.get(start..start.checked_add(size)?))
            .ok_or_else(|| {
                format!(
                    "stage ELF segment exceeds file size: offset {:#x}, size {:#x}",
                    segment.offset, segment.filesz
                )
            })?;
        let destination = (segment.paddr - flash_base) as usize;
        flash[destination..destination + source.len()].copy_from_slice(source);
        overlaid += 1;
    }
    if overlaid == 0 {
        return Err(format!(
            "no flash PT_LOAD segments overlaid in [{range_start:#x}..{range_end:#x}) from {}",
            path.display()
        ));
    }
    Ok(())
}

/// Apply one boot-test slot corruption to a copy of a slot-layout flash image.
///
/// Locate stage and directory bytes from the signed root, leaving the root
/// and confirmation mark intact for those tests.
pub fn apply_slot_damage(
    flash: &mut [u8],
    layout: X86SlotLayout,
    target: crate::boot_test::TargetSlot,
    damage: crate::boot_test::SlotDamage,
) -> Result<(), String> {
    use crate::boot_test::{SlotDamage, TargetSlot};
    use fstart_core::ffs::{EntryContent, FileType, RegionContent};
    use fstart_ffs::FfsReader;
    use fstart_ffs::root::{BootstrapRole, ROOT_SIZE, Root};
    use fstart_ffs::slot_state::Slot;

    let slot = match target {
        TargetSlot::A => Slot::A,
        TargetSlot::B => Slot::B,
    };
    let extent = layout.to_slot_layout().extent(slot).ok_or_else(|| {
        format!(
            "layout {} has no slot {}",
            layout.kind().name(),
            slot.name()
        )
    })?;
    let base = extent.offset as usize;
    let end = base
        .checked_add(extent.size as usize)
        .filter(|&e| e <= flash.len())
        .ok_or_else(|| format!("slot {} extent exceeds flash image", slot.name()))?;
    match damage {
        SlotDamage::Unconfirmed => {
            use fstart_ffs::slot_state::{ERASED_BYTE, MARKS_OFFSET, MARKS_SIZE};
            flash[base + MARKS_OFFSET..][..MARKS_SIZE].fill(ERASED_BYTE);
        }
        SlotDamage::CorruptRoot => {
            if extent.size < ROOT_SIZE as u32 {
                return Err(format!("slot {} smaller than Root", slot.name()));
            }
            // Flip a byte inside the signed Root body (offset 64).
            flash[base + 64] ^= 0xff;
        }
        SlotDamage::CorruptStage | SlotDamage::CorruptPostcar | SlotDamage::CorruptDirectory => {
            let bytes = &mut flash[base..end];
            let root = Root::parse(bytes.get(..ROOT_SIZE).ok_or("truncated slot root")?)
                .map_err(|e| format!("slot {} Root parse failed: {e:?}", slot.name()))?;
            let mut flip = |offset: u64, size: u64| -> Result<(), String> {
                let byte = offset
                    .checked_add(size / 2)
                    .and_then(|at| usize::try_from(at).ok())
                    .and_then(|at| bytes.get_mut(at))
                    .ok_or_else(|| format!("slot {} {damage:?} out of bounds", slot.name()))?;
                *byte ^= 0xff;
                Ok(())
            };
            if damage == SlotDamage::CorruptDirectory {
                return flip(root.directory.offset, root.directory.size);
            }
            let role = if damage == SlotDamage::CorruptPostcar {
                BootstrapRole::Postcar
            } else {
                BootstrapRole::Mainstage
            };
            // A shared filesystem can carry an alternative main stage per
            // CPU generation. The first descriptor is not always the one run.
            let mut found = false;
            for stage in root.descriptors.iter().flatten().filter(|d| d.role == role) {
                flip(stage.offset, stage.stored_size)?;
                found = true;
            }
            if !found {
                return Err(format!("slot {} has no {role:?}", slot.name()));
            }
        }
        SlotDamage::CorruptPayload => {
            let ffs = &flash[base..end];
            let reader = FfsReader::new(ffs);
            let manifest = reader
                .scan_for_anchor()
                .and_then(|at| reader.read_manifest(&reader.read_anchor(at)?))
                .map_err(|e| format!("slot {} FFS: {e:?}", slot.name()))?;
            let ro = FfsReader::find_region(&manifest, "ro")
                .map_err(|e| format!("slot {} FFS: {e:?}", slot.name()))?;
            let RegionContent::Container { children } = &ro.content else {
                return Err(format!("slot {} has no files", slot.name()));
            };
            let at = children.iter().find_map(|entry| match &entry.content {
                EntryContent::File {
                    file_type: FileType::Payload,
                    segments,
                    ..
                } => {
                    let segment = segments.first()?;
                    [entry.offset, segment.offset, segment.stored_size / 2]
                        .into_iter()
                        .try_fold(ro.offset, u32::checked_add)
                }
                _ => None,
            });
            let at = at.ok_or_else(|| format!("slot {} has no payload file", slot.name()))?;
            let byte = flash[base..end].get_mut(at as usize);
            *byte.ok_or_else(|| format!("slot {} payload is out of bounds", slot.name()))? ^= 0xff;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fstart_ffs::slot_state::ERASED_BYTE;

    #[test]
    fn a_slot_of_a_new_flash_image_is_marked() {
        use fstart_ffs::mark;
        let extent = SlotExtent {
            offset: 0x3000,
            size: 0x4000,
        };
        let mut ffs = vec![0x5a; 0x2000];
        ffs[mark::MARKS_OFFSET..][..mark::MARKS_SIZE].fill(ERASED_BYTE);
        let mut flash = vec![ERASED_BYTE; 0x8000];
        place_slot(&mut flash, extent, &ffs).unwrap();
        let digest = fstart_crypto::digest::hash_sha256(&ffs[..fstart_ffs::root::ROOT_SIZE]);
        let marks = 0x3000 + mark::MARKS_OFFSET;
        let place = flash[marks..][..mark::MARKS_SIZE].try_into().unwrap();
        assert_eq!(mark::counter(place, &digest), Some(1));
        // Nothing else differs from the slot image, or lies beside it.
        flash[marks..][..mark::MARK_SIZE].fill(ERASED_BYTE);
        assert_eq!(flash[0x3000..0x5000], ffs);
        flash[0x3000..0x5000].fill(ERASED_BYTE);
        assert!(flash.iter().all(|&byte| byte == ERASED_BYTE));

        let small = SlotExtent {
            size: 0x1000,
            ..extent
        };
        assert!(place_slot(&mut flash, small, &ffs).is_err());
        ffs[mark::MARKS_OFFSET + mark::MARKS_SIZE - 1] = 0;
        assert!(place_slot(&mut flash, extent, &ffs).is_err());
        assert!(flash.iter().all(|&byte| byte == ERASED_BYTE));
    }

    #[test]
    fn compute_slot_layout_places_slots_and_ro_below_prolog() {
        let flash = 8 * 1024 * 1024;
        let prolog = 32 * 1024;
        let prefix = 0x40000;
        let ab = compute_slot_layout(flash, prolog, prefix, SlotLayoutKind::RoAB).unwrap();
        assert_eq!(ab.ro_offset + ab.region_size, flash - prolog);
        let SlotLayout::RoAB { slot_a, slot_b } = ab.slot_layout.unwrap().to_slot_layout() else {
            panic!("expected RoAB");
        };
        assert_eq!(slot_a.offset, prefix);
        assert_eq!(slot_a.size, slot_b.size);
        assert_eq!(u64::from(slot_a.size), ab.region_size);
        assert!(u64::from(slot_b.offset + slot_b.size) <= ab.ro_offset);

        let a = compute_slot_layout(flash, prolog, prefix, SlotLayoutKind::RoA).unwrap();
        assert_eq!(a.ro_offset + a.region_size, flash - prolog);
        assert!(a.region_size > ab.region_size);

        // Oversized for ro-a-b names ro-a and plain; oversized for ro-a names plain.
        let err_ab = format_unfitting_layout_error(
            ab.region_size + 4096,
            flash,
            prolog,
            prefix,
            SlotLayoutKind::RoAB,
            ab.region_size,
        );
        assert!(
            err_ab.contains("ro-a-b") && err_ab.contains("ro-a") && err_ab.contains("plain"),
            "{err_ab}"
        );
        let err_a = format_unfitting_layout_error(
            a.region_size + 4096,
            flash,
            prolog,
            prefix,
            SlotLayoutKind::RoA,
            a.region_size,
        );
        assert!(err_a.contains("ro-a") && err_a.contains("plain"), "{err_a}");
        assert!(!err_a.contains("ro-a-b"), "{err_a}");
    }
}
