//! Versions of the FCH used on SP3. CPU identification converts once at the
//! platform boundary; the FCH programs never select client policy by CPUID.

use crate::cpu::Silicon;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sp3 {
    Zp,
    Huashan(Huashan),
}

/// The two SP3 Huashan revisions. Taishan has different SATA and USB blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Huashan {
    Ssp,
    Gn,
}

impl From<Huashan> for Sp3 {
    fn from(version: Huashan) -> Self {
        Self::Huashan(version)
    }
}

impl TryFrom<Silicon> for Sp3 {
    type Error = Silicon;

    fn try_from(silicon: Silicon) -> Result<Self, Self::Error> {
        match silicon {
            Silicon::Zp => Ok(Self::Zp),
            _ => Huashan::try_from(silicon).map(Self::Huashan),
        }
    }
}

impl TryFrom<Silicon> for Huashan {
    type Error = Silicon;

    fn try_from(silicon: Silicon) -> Result<Self, Self::Error> {
        match silicon {
            Silicon::Ssp => Ok(Self::Ssp),
            Silicon::Gn => Ok(Self::Gn),
            other => Err(other),
        }
    }
}
