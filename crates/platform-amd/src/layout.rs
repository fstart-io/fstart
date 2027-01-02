// SPDX-License-Identifier: MIT OR Apache-2.0

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub base: u64,
    pub size: u64,
}

impl Region {
    pub const fn new(base: u64, size: u64) -> Self {
        Self { base, size }
    }

    pub const fn end(&self) -> u64 {
        self.base + self.size
    }

    pub const fn contains(&self, other: &Region) -> bool {
        other.base >= self.base && other.end() <= self.end()
    }

    pub const fn overlaps(&self, other: &Region) -> bool {
        self.base < other.end() && other.base < self.end()
    }

    /// View this region as a read-only static byte slice.
    ///
    /// # Safety
    /// The caller must ensure `self` is identity-mapped, readable for
    /// `'static`, and not concurrently mutated.
    pub unsafe fn as_slice(&self) -> &'static [u8] {
        // SAFETY: caller's contract.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.size as usize) }
    }
}

impl From<Region> for fstart_core::description::Range {
    fn from(region: Region) -> Self {
        Self::new(region.base, region.size)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub early: Region,
    pub page_tables: u64,
    /// Count of 1-GiB-page PDPTs (512 GiB each) built after the PML4.
    pub pdpts: u64,
    pub data: Region,
    pub heap: Region,
    pub stack: Region,
    pub store: Option<Region>,
    /// PSP-loaded image; its last 4 KiB hold the 16-bit reset entry.
    pub image: Region,
    pub flash: Region,
    pub ffs: Option<Region>,
}

impl Layout {
    pub const fn reset_vector(&self) -> u64 {
        self.image.end() - 0x10
    }

    pub const fn pages(&self) -> Region {
        Region::new(self.page_tables, (self.pdpts + 1) * 0x1000)
    }

    /// Before the first allocation RO can decode a stage and keep its
    /// compressed input between the end of BSS and the top of the heap.
    pub const fn workspace(&self) -> Region {
        Region::new(self.data.end(), self.heap.end() - self.data.end())
    }

    pub const fn below_image(&self) -> Region {
        Region::new(self.early.base, self.image.base - self.early.base)
    }

    /// Smallest naturally aligned power-of-two WB MTRR window covering `early`.
    pub const fn cache_window(&self) -> Region {
        let mut size = 0x1000;
        loop {
            let base = self.early.base & !(size - 1);
            if base + size >= self.early.end() {
                return Region::new(base, size);
            }
            size <<= 1;
        }
    }

    pub const fn check(self) -> Self {
        let tables = self.pages();
        assert!(tables.base.is_multiple_of(0x1000) && self.pdpts >= 1);
        // The handoff and copy trampoline occupy two pages after the PDPTs.
        assert!(self.early.contains(&tables) && tables.end() + 0x2000 <= self.data.base);
        assert!(self.data.end() <= self.heap.base && self.heap.end() <= self.stack.base);
        assert!(self.stack.end() <= self.image.base && self.early.contains(&self.image));
        assert!(self.early.contains(&self.data) && self.early.contains(&self.stack));
        assert!(self.image.end().is_multiple_of(0x1_0000) && self.image.end() <= 1 << 32);
        assert!(self.image.size >= 0x1000);
        if let Some(store) = self.store {
            assert!(self.below_image().contains(&store) && !store.overlaps(&self.stack));
            assert!(!store.overlaps(&self.heap) && !store.overlaps(&self.data));
        }
        if let Some(ffs) = self.ffs {
            assert!(self.flash.contains(&ffs));
            // RO/A gives a slot more space than RO/A/B. Even the largest
            // stored input must fit beside the uncompressed reset image.
            assert!(self.workspace().size >= self.image.size + ffs.size / 2);
        }
        self
    }
}

#[cfg(feature = "host")]
mod host {
    extern crate std;
    use super::{Layout, Region};
    use fstart_core::layout::RegionKind;
    use fstart_image_build::{amd::reset, elf::Expectations, layout::EncodedLayout, plan::Span};
    use std::string::String;

    pub fn span(region: Region) -> Span {
        Span {
            base: region.base,
            size: region.size,
        }
    }

    impl Layout {
        pub fn reset(&self) -> reset::Layout {
            reset::Layout {
                image: span(self.image),
                early: span(self.below_image()),
                pages: span(self.pages()),
                data: span(self.data),
                heap: span(self.heap),
                stack: span(self.stack),
                cache: span(self.cache_window()),
            }
        }

        pub fn descriptor(&self) -> Result<EncodedLayout, String> {
            let media: std::vec::Vec<_> = [
                Some(span(self.flash).region(RegionKind::Flash)),
                self.ffs.map(|ffs| span(ffs).region(RegionKind::Firmware)),
                self.store
                    .map(|store| span(store).region(RegionKind::FirmwareStore)),
            ]
            .into_iter()
            .flatten()
            .collect();
            self.reset().descriptor(&media)
        }

        pub fn linker_script(&self) -> Result<String, String> {
            self.reset().linker_script(&self.descriptor()?)
        }

        pub fn expectations(&self) -> Result<Expectations, String> {
            self.reset().expectations(&self.descriptor()?)
        }
    }
}
#[cfg(feature = "host")]
pub use host::span;

#[cfg(test)]
mod tests {
    #[test]
    fn cache_windows_cover_the_early_regions() {
        let picasso = crate::picasso::LAYOUT.cache_window();
        assert_eq!((picasso.base, picasso.size), (0x0200_0000, 0x200_0000));
        let zeppelin = crate::zeppelin::layout::LAYOUT.cache_window();
        assert_eq!((zeppelin.base, zeppelin.size), (0x7600_0000, 0x100_0000));
        let sp3 = crate::sp3::layout::LAYOUT.cache_window();
        assert_eq!((sp3.base, sp3.size), (0x7500_0000, 0x100_0000));
    }
}
