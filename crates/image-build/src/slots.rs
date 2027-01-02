//! Physical placement of complete recovery and writable firmware filesystems.
use crate::plan::Span;
use fstart_ffs::slot_state::SECTOR_SIZE;
pub use fstart_ffs::slot_state::{SlotExtent, SlotLayout};
use serde::{Deserialize, Serialize};
/// What this image can offer, not a claim about a particular machine's live locks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SlotSupport {
    Unavailable,
    /// No persistent trial storage or no confirmation writer. Ship marked copies only.
    FactoryOnly,
    ConfirmOnly,
    RequiresLock,
    Emulated,
}

impl SlotSupport {
    /// Whether RO can try an unmarked release. This does not imply a writer.
    pub fn can_update(self) -> bool {
        matches!(
            self,
            Self::ConfirmOnly | Self::RequiresLock | Self::Emulated
        )
    }

    /// The firmware consuming a capsule is the installed firmware. If its
    /// payload is unknown, let the operator explicitly choose delivery.
    pub fn offers_capsule(self, installed_payload: Option<&str>) -> bool {
        matches!(self, Self::RequiresLock | Self::Emulated)
            && matches!(installed_payload, None | Some("uefi" | "uefi-ui"))
    }
}

/// The layout selected at assembly, independently of the stage entry mechanism.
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

impl From<SlotLayout> for SlotLayoutKind {
    fn from(layout: SlotLayout) -> Self {
        match layout {
            SlotLayout::RoA { .. } => Self::RoA,
            SlotLayout::RoAB { .. } => Self::RoAB,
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
    /// A separate reset bank relocates an uncompressed stage from the FFS bank.
    Banked,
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
    pub slot_layout: Option<SlotLayout>,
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
        slot_layout: Some(layout),
        ro_offset,
        region_size,
    })
}

/// Apply one boot-test slot corruption to a copy of a slot-layout flash image.
///
/// Locate stage and directory bytes from the signed root, leaving the root
/// and confirmation mark intact for those tests.
pub fn apply_slot_damage(
    flash: &mut [u8],
    layout: SlotLayout,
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
    let extent = layout.extent(slot).ok_or_else(|| {
        format!(
            "layout {} has no slot {}",
            SlotLayoutKind::from(layout).name(),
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
    use crate::x86_flash::format_unfitting_layout_error;
    use fstart_ffs::slot_state::ERASED_BYTE;

    #[test]
    fn delivery_depends_on_the_consumer_not_the_replacement() {
        use SlotSupport::*;
        for support in [RequiresLock, Emulated] {
            assert!(support.offers_capsule(Some("uefi")));
            assert!(support.offers_capsule(Some("uefi-ui")));
            assert!(!support.offers_capsule(Some("uefi-basic")));
            assert!(!support.offers_capsule(Some("linux")));
            assert!(support.offers_capsule(None));
        }
        assert!(ConfirmOnly.can_update());
        assert!(!ConfirmOnly.offers_capsule(None));
        for support in [Unavailable, FactoryOnly] {
            assert!(!support.can_update());
            assert!(!support.offers_capsule(Some("uefi")));
        }
    }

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
        let SlotLayout::RoAB { slot_a, slot_b } = ab.slot_layout.unwrap() else {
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
