//! Memory map types.

use core::fmt;

use heapless::String as HString;

use crate::const_vec::ConstVec;

#[derive(Debug, Clone)]
#[cfg_attr(feature = "host", derive(serde::Serialize))]
pub struct MemoryMap {
    /// Named memory regions (ROM, RAM, Reserved; not per-device MMIO).
    pub regions: heapless::Vec<MemoryRegion, 16>,
    #[cfg_attr(feature = "host", serde(default))]
    pub flash_layout: Option<FlashLayout>,
    /// Cache-as-RAM region for pre-DRAM x86 XIP stages.
    #[cfg_attr(feature = "host", serde(default))]
    pub car: Option<CarConfig>,
}

impl MemoryMap {
    /// Return the firmware aperture declared by the memory map.
    ///
    /// Boot media does not consume this directly; firmware-image mappings come
    /// from Rust providers. Linker/setup code still uses the ROM aperture for
    /// placement and x86 cache/MTRR setup.
    pub fn firmware_window(&self) -> Option<(u64, u64)> {
        match &self.flash_layout {
            Some(FlashLayout::IntelIfd(layout)) => {
                let bios = layout.bios_region()?;
                Some((layout.bios_base()?, u64::from(bios.size)))
            }
            Some(FlashLayout::X86Legacy(layout)) => Some((layout.base(), u64::from(layout.size()))),
            None => self.contiguous_rom_window(),
        }
    }

    /// Derive redundant firmware-image facts.
    ///
    /// A declared flash layout provides the linker-visible firmware window;
    /// this helper ensures the corresponding ROM region exists.
    pub fn normalize_derived_flash(&mut self) -> Result<(), MemoryMapError> {
        if let Some((base, size)) = self.ifd_bios_window()? {
            return self.ensure_rom_region(base, size);
        }

        Ok(())
    }

    fn ifd_bios_window(&self) -> Result<Option<(u64, u64)>, MemoryMapError> {
        let Some(layout) = &self.flash_layout else {
            return Ok(None);
        };
        match layout {
            FlashLayout::IntelIfd(layout) => {
                let bios = layout
                    .bios_region()
                    .ok_or(MemoryMapError::MissingBiosRegion)?;
                Ok(Some((
                    layout
                        .bios_base()
                        .ok_or(MemoryMapError::MissingBiosRegion)?,
                    u64::from(bios.size),
                )))
            }
            FlashLayout::X86Legacy(layout) => Ok(Some((layout.base(), u64::from(layout.size())))),
        }
    }

    fn contiguous_rom_window(&self) -> Option<(u64, u64)> {
        let mut count = 0usize;
        let mut base = u64::MAX;
        let mut end = 0u64;
        let mut total_size = 0u64;

        for region in self
            .regions
            .iter()
            .filter(|region| region.kind == RegionKind::Rom)
        {
            let region_end = region.base.checked_add(region.size)?;
            count += 1;
            base = base.min(region.base);
            end = end.max(region_end);
            total_size = total_size.checked_add(region.size)?;
        }

        if count == 0 || end.checked_sub(base)? != total_size {
            return None;
        }

        Some((base, total_size))
    }

    fn ensure_rom_region(
        &mut self,
        expected_base: u64,
        expected_size: u64,
    ) -> Result<(), MemoryMapError> {
        let expected_end = expected_base.saturating_add(expected_size);
        for region in &self.regions {
            if region.kind != RegionKind::Rom {
                continue;
            }
            if region.base == expected_base && region.size == expected_size {
                return Ok(());
            }
            let region_end = region.base.saturating_add(region.size);
            if region.base < expected_end && expected_base < region_end {
                return Err(MemoryMapError::RomRegionOverlap {
                    expected_base,
                    expected_size,
                    actual_base: region.base,
                    actual_size: region.size,
                });
            }
        }

        self.regions
            .push(MemoryRegion {
                name: HString::try_from("flash").map_err(|_| MemoryMapError::RegionsFull)?,
                base: expected_base,
                size: expected_size,
                kind: RegionKind::Rom,
            })
            .map_err(|_| MemoryMapError::RegionsFull)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryMapError {
    MissingBiosRegion,
    RomRegionOverlap {
        expected_base: u64,
        expected_size: u64,
        actual_base: u64,
        actual_size: u64,
    },
    RegionsFull,
}

impl fmt::Display for MemoryMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::MissingBiosRegion => {
                f.write_str("descriptor flash_layout requires a BIOS region")
            }
            Self::RomRegionOverlap {
                expected_base,
                expected_size,
                actual_base,
                actual_size,
            } => write!(
                f,
                "ROM memory region overlaps the firmware image region but does not match it: \
                 expected base={expected_base:#x} size={expected_size:#x}, got base={actual_base:#x} size={actual_size:#x}"
            ),
            Self::RegionsFull => {
                f.write_str("memory.regions is full; cannot add derived firmware ROM region")
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
pub struct CarConfig {
    pub base: u64,
    pub size: u64,
}

#[derive(Debug, Clone)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
pub struct MemoryRegion {
    pub name: HString<32>,
    pub base: u64,
    pub size: u64,
    pub kind: RegionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
pub enum RegionKind {
    Rom,
    Ram,
    Reserved,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "host", derive(serde::Serialize))]
#[expect(
    clippy::large_enum_variant,
    reason = "board constants must be Copy and available before there is a heap"
)]
pub enum FlashLayout {
    IntelIfd(IntelIfdFlashLayout),
    X86Legacy(X86LegacyFlashLayout),
}

impl FlashLayout {
    pub const fn validate(&self) {
        match self {
            FlashLayout::IntelIfd(layout) => layout.validate(),
            FlashLayout::X86Legacy(_) => {}
        }
    }
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
pub struct X86LegacyFlashLayout {
    pub size: u32,
}

impl X86LegacyFlashLayout {
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.size
    }

    #[must_use]
    pub const fn base(&self) -> u64 {
        0x1_0000_0000u64 - self.size as u64
    }
}

/// Descriptor encoding selected by chipset, like ifdtool's platform argument.
/// FLMAP0 alone does not reliably distinguish all generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
pub enum IfdVersion {
    V1,
    /// Wellsburg: extended density fields, legacy region addresses.
    V1_5,
    V2,
}

/// Intel Firmware Descriptor flash layout.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "host", derive(serde::Serialize))]
pub struct IntelIfdFlashLayout {
    /// Regions described by the descriptor.
    pub regions: ConstVec<IntelIfdRegionConfig, 16>,
    pub version: IfdVersion,
    /// Zero in legacy plans where the last region defines the flash size.
    pub capacity: u32,
}

impl IntelIfdFlashLayout {
    /// Build a validated descriptor layout.
    ///
    /// Panics (a compile error when evaluated in a `const` context) unless:
    /// - exactly one BIOS and one descriptor region are declared,
    /// - active regions have nonzero, page-aligned sizes and offsets,
    /// - every region lies within the derived total flash size,
    /// - no two regions overlap or repeat a region kind.
    #[must_use]
    pub const fn new(regions: ConstVec<IntelIfdRegionConfig, 16>) -> Self {
        Self::with_geometry(IfdVersion::V1, 0, regions)
    }

    pub const fn with_geometry(
        version: IfdVersion,
        capacity: u32,
        regions: ConstVec<IntelIfdRegionConfig, 16>,
    ) -> Self {
        let layout = Self {
            version,
            capacity,
            regions,
        };
        layout.validate();
        layout
    }

    /// Check layout invariants; panics on violation.
    ///
    /// Call sites should prefer [`Self::new`], which runs this implicitly;
    /// this is public so existing layout values can be checked in a `const`
    /// assertion (`const _: () = LAYOUT.validate();`).
    pub const fn validate(&self) {
        if let Err(error) = self.check() {
            panic!("{}", error);
        }
    }

    /// Checked form for imported layouts and host plan transport.
    pub const fn check(&self) -> Result<(), &'static str> {
        let size = self.size();
        if !matches!(self.version, IfdVersion::V1) && self.capacity == 0 {
            return Err("extended IFD layout needs explicit flash capacity");
        }
        if size == 0 {
            return Err("Intel IFD flash_layout declares no sized regions");
        }
        let mut bios_count = 0usize;
        let mut descriptor_count = 0usize;
        let mut i = 0;
        while i < self.regions.len() {
            let region = self.regions.get_ref(i);
            if matches!(region.kind, IntelIfdRegion::Bios) {
                bios_count += 1;
            }
            if matches!(region.kind, IntelIfdRegion::Descriptor) {
                descriptor_count += 1;
            }
            if region.size == 0
                || !region.offset.is_multiple_of(4096)
                || !region.size.is_multiple_of(4096)
            {
                return Err("Intel IFD active regions must be nonzero and page-aligned");
            }
            let region_end = match region.offset.checked_add(region.size) {
                Some(end) => end,
                None => return Err("Intel IFD region exceeds declared flash size"),
            };
            if region_end > size {
                return Err("Intel IFD region exceeds declared flash size");
            }
            let mut j = 0;
            while j < i {
                let other = self.regions.get_ref(j);
                if region.kind as u8 == other.kind as u8 {
                    return Err("Intel IFD declares duplicate region kinds");
                }
                let other_end = other.offset + other.size;
                if region.offset < other_end && other.offset < region_end {
                    return Err("Intel IFD regions overlap");
                }
                j += 1;
            }
            i += 1;
        }
        if size > 128 << 20 || !size.is_multiple_of(4096) {
            return Err("unsupported IFD flash capacity");
        }
        if bios_count != 1 {
            return Err("Intel IFD flash_layout requires exactly one BIOS region");
        }
        if descriptor_count != 1 {
            return Err("Intel IFD flash_layout requires exactly one descriptor region");
        }
        Ok(())
    }

    /// Return the configured BIOS region.
    #[must_use]
    pub const fn bios_region(&self) -> Option<&IntelIfdRegionConfig> {
        let mut i = 0;
        while i < self.regions.len() {
            let region = self.regions.get_ref(i);
            if matches!(region.kind, IntelIfdRegion::Bios) {
                return Some(region);
            }
            i += 1;
        }
        None
    }

    /// Memory-mapped BIOS base address.
    #[must_use]
    pub const fn bios_base(&self) -> Option<u64> {
        match self.bios_region() {
            Some(region) => Some(self.end() - region.size as u64),
            None => None,
        }
    }

    /// Physical flash capacity, inferred from the last active region only in legacy plans.
    #[must_use]
    pub const fn size(&self) -> u32 {
        if self.capacity != 0 {
            return self.capacity;
        }
        let mut max = 0u32;
        let mut i = 0;
        while i < self.regions.len() {
            let region = self.regions.get_ref(i);
            let end = region.offset.saturating_add(region.size);
            if end > max {
                max = end;
            }
            i += 1;
        }
        max
    }

    /// Physical base of the top-of-4-GiB SPI flash mapping.
    #[must_use]
    pub const fn base(&self) -> u64 {
        0x1_0000_0000u64 - self.size() as u64
    }

    /// Memory-mapped end of the whole flash aperture.
    #[must_use]
    pub const fn end(&self) -> u64 {
        self.base() + self.size() as u64
    }
}

/// One Intel IFD flash region declared in board metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize))]
#[cfg_attr(feature = "host", serde(deny_unknown_fields))]
pub struct IntelIfdRegionConfig {
    /// Descriptor region kind.
    pub kind: IntelIfdRegion,
    /// Offset from the start of the physical flash image.
    pub offset: u32,
    /// Region size in bytes.  Zero means the region is unused.
    pub size: u32,
}

/// Intel IFD region identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
pub enum IntelIfdRegion {
    /// Flash descriptor.
    Descriptor,
    /// Host-visible BIOS region.
    Bios,
    /// Intel Management Engine region.
    Me,
    /// Intel GbE region.
    Gbe,
    /// Platform data region.
    Pdr,
    DevExp,
    Bios2,
    Reserved7,
    Ec,
    DevExp2,
    Ie,
    Gbe10_0,
    Gbe10_1,
    Reserved13,
    Reserved14,
    Ptt,
    /// Unnumbered, not a descriptor register.
    Reserved,
}

impl IntelIfdRegion {
    /// Numeric FLREG index used by Intel descriptors.
    pub const fn flreg_index(self) -> Option<usize> {
        match self {
            Self::Reserved => None,
            _ => Some(self as usize),
        }
    }

    /// FLREG0..15 in on-flash order (including numbered reserved slots).
    pub const REGISTERS: [Self; 16] = [
        Self::Descriptor,
        Self::Bios,
        Self::Me,
        Self::Gbe,
        Self::Pdr,
        Self::DevExp,
        Self::Bios2,
        Self::Reserved7,
        Self::Ec,
        Self::DevExp2,
        Self::Ie,
        Self::Gbe10_0,
        Self::Gbe10_1,
        Self::Reserved13,
        Self::Reserved14,
        Self::Ptt,
    ];

    /// Conventional lower-case region name.
    pub fn as_str(self) -> &'static str {
        match self {
            IntelIfdRegion::Descriptor => "descriptor",
            IntelIfdRegion::Bios => "bios",
            IntelIfdRegion::Me => "me",
            IntelIfdRegion::Gbe => "gbe",
            IntelIfdRegion::Pdr => "pdr",
            Self::DevExp => "devexp",
            Self::Bios2 => "bios2",
            Self::Reserved7 => "res7",
            Self::Ec => "ec",
            Self::DevExp2 => "devexp2",
            Self::Ie => "ie",
            Self::Gbe10_0 => "10gbe_0",
            Self::Gbe10_1 => "10gbe_1",
            Self::Reserved13 => "res13",
            Self::Reserved14 => "res14",
            Self::Ptt => "ptt",
            IntelIfdRegion::Reserved => "reserved",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn region(kind: IntelIfdRegion, offset: u32, size: u32) -> IntelIfdRegionConfig {
        IntelIfdRegionConfig { kind, offset, size }
    }

    #[test]
    fn valid_layout_passes_const_validation() {
        const LAYOUT: IntelIfdFlashLayout = IntelIfdFlashLayout::new(
            ConstVec::new(region(IntelIfdRegion::Descriptor, 0, 0))
                .push(region(IntelIfdRegion::Descriptor, 0x0, 0x1000))
                .push(region(IntelIfdRegion::Bios, 0x280000, 0x180000)),
        );
        assert_eq!(LAYOUT.size(), 0x400000);
        assert_eq!(LAYOUT.base(), 0xFFC0_0000);
        assert_eq!(LAYOUT.bios_region().unwrap().offset, 0x280000);
        assert_eq!(LAYOUT.bios_base(), Some(0xFFE8_0000));
        assert_eq!(LAYOUT.end(), 0x1_0000_0000);
    }

    #[test]
    #[should_panic(expected = "Intel IFD regions overlap")]
    fn overlapping_regions_rejected() {
        let _ = IntelIfdFlashLayout::new(
            ConstVec::new(region(IntelIfdRegion::Descriptor, 0, 0))
                .push(region(IntelIfdRegion::Bios, 0x0, 0x2000))
                .push(region(IntelIfdRegion::Me, 0x1000, 0x1000)),
        );
    }

    #[test]
    #[should_panic(expected = "exceeds declared flash size")]
    fn region_past_end_rejected() {
        // A region whose end overflows u32 cannot fit any derived flash size.
        let _ = IntelIfdFlashLayout::new(
            ConstVec::new(region(IntelIfdRegion::Descriptor, 0, 0)).push(region(
                IntelIfdRegion::Bios,
                0xffff_f000,
                0x2_0000,
            )),
        );
    }

    #[test]
    #[should_panic(expected = "exactly one BIOS region")]
    fn missing_bios_region_rejected() {
        let _ = IntelIfdFlashLayout::new(
            ConstVec::new(region(IntelIfdRegion::Descriptor, 0, 0)).push(region(
                IntelIfdRegion::Me,
                0x1000,
                0x1000,
            )),
        );
    }
}
