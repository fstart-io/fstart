//! Milan SMN fuse filter (NBIO_SMU §3.1, 0x0005_D148 / 0x0005_D14C).

use fstart_pci::ConfigRegionAccess;

use crate::smn::{Smn, SmnAddr};

/// First fuse word (SMN).
pub const FUSE0: SmnAddr = 0x0005_D148;
/// Second fuse word (SMN).
pub const FUSE1: SmnAddr = 0x0005_D14C;

/// The two Milan fuse words; zero means "nothing fused off".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fuses {
    pub word: [u32; 2],
}

impl Fuses {
    /// No filtering (Naples, Rome, or a Milan part with nothing fused).
    pub const NONE: Self = Self { word: [0; 2] };

    /// Read the fuse words.
    ///
    /// AGESA reads them once through bus 0 (socket 0) and applies them to
    /// every NBIO; read them per socket through that socket's SMN.
    pub fn read<P: ConfigRegionAccess>(smn: &Smn<P>) -> Self {
        Self {
            word: [smn.read32(FUSE0), smn.read32(FUSE1)],
        }
    }

    /// Whether IOMS / NBIO quadrant `quadrant` exists (word 0 bit 11 + n
    /// clear).
    pub const fn quadrant_present(&self, quadrant: u8) -> bool {
        quadrant < 4 && self.word[0] & (0x800 << quadrant) == 0
    }

    /// Milan's reduced-I/O signature (AmdNbioBaseGnPei `0xffd30161`).
    /// Vendor PCD 0xb6 becomes 1 only when all these fuse bits are set.
    pub const fn limited_io(&self) -> bool {
        self.word[1] & 0x5380 == 0x5380
    }

    pub fn allows(&self, addr: SmnAddr) -> bool {
        if self.word == [0; 2] {
            return true;
        }
        let aperture = addr & 0xFFF0_0000;
        !super::ssp::tables::milan::FUSE_APERTURES
            .iter()
            .any(|&(w, mask, a)| a == aperture && self.word[w as usize] & mask != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_io_requires_the_complete_signature() {
        assert!(!Fuses::NONE.limited_io());
        assert!(Fuses { word: [0, 0x5380] }.limited_io());
        assert!(!Fuses { word: [0, 0x5300] }.limited_io());
    }

    #[test]
    fn filter() {
        // NBIF2 of quadrant 1 (0x10A) and IOMS 3 fused off.
        let f = Fuses {
            word: [0x1000_0000 | 0x4000, 0],
        };
        assert!(!f.allows(0x10a3_101c));
        assert!(f.allows(0x1093_101c));
        assert!(f.quadrant_present(2) && !f.quadrant_present(3));
        assert!(Fuses::NONE.allows(0x10a3_101c));
        // Word 1: IOMMU L1 0x147 (PCIE0 of quadrant 0).
        assert!(!Fuses { word: [0, 0x80] }.allows(0x1470_00c8));
    }
}
