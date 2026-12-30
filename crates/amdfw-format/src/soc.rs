// SPDX-License-Identifier: MIT OR Apache-2.0
//! Canonical AMD SoC firmware identities: boot-ROM profile, BIOS directory
//! source, and APCB v3 layout. Shared by host tools, `fstart-image-build`,
//! and `fstart-platform-amd`.

use crate::{BiosSource, ImageSlots, Profile, apcb::build::V3Layout, efs::BiosDirectorySlot};

/// Named AMD SoC generations recognized by the firmware format layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Soc {
    Picasso,
    Zeppelin,
    Naples,
    Rome,
    Milan,
    Siena,
    Genoa,
    Turin,
    Phoenix,
    Matisse,
    Vermeer,
}

impl Soc {
    /// Phoenix / Hawk Point image-slot PSP ID.
    pub const PHOENIX_SLOTS: ImageSlots = ImageSlots {
        psp_id: 0xbc0d_0400,
    };

    /// All named SoCs in canonical order.
    pub const ALL: &'static [Self] = &[
        Self::Picasso,
        Self::Zeppelin,
        Self::Naples,
        Self::Rome,
        Self::Milan,
        Self::Siena,
        Self::Genoa,
        Self::Turin,
        Self::Phoenix,
        Self::Matisse,
        Self::Vermeer,
    ];

    /// Lowercase canonical name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Picasso => "picasso",
            Self::Zeppelin => "zeppelin",
            Self::Naples => "naples",
            Self::Rome => "rome",
            Self::Milan => "milan",
            Self::Siena => "siena",
            Self::Genoa => "genoa",
            Self::Turin => "turin",
            Self::Phoenix => "phoenix",
            Self::Matisse => "matisse",
            Self::Vermeer => "vermeer",
        }
    }

    /// Look up a SoC by its lowercase canonical name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|soc| soc.name() == name)
    }

    /// Where this SoC's PSP finds its BIOS directory.
    pub const fn bios_source(self) -> BiosSource {
        match self {
            Self::Picasso => BiosSource::Efs(BiosDirectorySlot::Family17hModel10),
            Self::Zeppelin | Self::Naples => BiosSource::Efs(BiosDirectorySlot::Family17hModel00),
            Self::Rome | Self::Matisse | Self::Vermeer => {
                BiosSource::Efs(BiosDirectorySlot::Family17hModel30)
            }
            Self::Milan | Self::Siena | Self::Genoa | Self::Turin => {
                BiosSource::Efs(BiosDirectorySlot::Family19h)
            }
            Self::Phoenix => BiosSource::ImageSlots(Self::PHOENIX_SLOTS),
        }
    }

    /// EFS BIOS directory slot for SoCs that do not boot through image slots.
    pub const fn bios_slot(self) -> Option<BiosDirectorySlot> {
        match self.bios_source() {
            BiosSource::Efs(slot) => Some(slot),
            BiosSource::ImageSlots(_) => None,
        }
    }

    /// The boot-ROM profile for this SoC.
    pub const fn profile(self) -> Profile {
        match self {
            Self::Siena => Profile::SIENA,
            Self::Genoa => Profile::GENOA,
            Self::Turin => Profile::TURIN,
            Self::Matisse | Self::Vermeer => Profile {
                psp_id: Some(0xbc0b_0500),
                ..Profile::for_slot(BiosDirectorySlot::Family17hModel30)
            },
            _ => Profile::for_source(self.bios_source()),
        }
    }

    /// APCB v3 synthesis layout for SoCs whose override and event-store APCBs
    /// can be built from scratch.
    pub const fn apcb_v3_layout(self) -> Option<V3Layout> {
        match self {
            Self::Rome | Self::Milan => Some(V3Layout::SP3),
            Self::Genoa => Some(V3Layout::GENOA),
            Self::Siena => Some(V3Layout::SIENA),
            Self::Picasso
            | Self::Zeppelin
            | Self::Naples
            | Self::Turin
            | Self::Phoenix
            | Self::Matisse
            | Self::Vermeer => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_profiles_match() {
        for &soc in Soc::ALL {
            assert_eq!(Soc::from_name(soc.name()), Some(soc));
        }
        assert_eq!(Soc::from_name("unknown"), None);
        assert_eq!(Soc::Siena.profile(), Profile::SIENA);
        assert_eq!(Soc::Genoa.profile(), Profile::GENOA);
        assert_eq!(Soc::Turin.profile(), Profile::TURIN);
        assert_eq!(Soc::Turin.bios_slot(), Some(BiosDirectorySlot::Family19h));
        assert_eq!(Soc::Phoenix.bios_slot(), None);
        assert_eq!(Soc::Phoenix.profile().psp_id, Some(0xbc0d_0400));
    }
}
