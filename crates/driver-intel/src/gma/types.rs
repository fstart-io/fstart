#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generation {
    I945,
    G45,
    Ironlake,
    Haswell,
    Broxton,
    Skylake,
    Tigerlake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cpu {
    I945G,
    I945GM,
    Gm965,
    G45,
    Gm45,
    Pineview,
    PineviewM,
    Ironlake,
    Sandybridge,
    Ivybridge,
    Haswell,
    HaswellUlt,
    HaswellUlx,
    Broadwell,
    BroadwellUlt,
    BroadwellUlx,
    Broxton,
    Skylake,
    Kabylake,
    Tigerlake,
    Alderlake,
}

impl Cpu {
    /// Classify an Intel IGD PCI device ID for the Haswell family
    /// (Traditional/Desktop/Mobile, ULT/U-series, and ULX/Y-series), matching
    /// libgfxinit `Is_Haswell` / `Is_Haswell_U` / `Is_Haswell_Y`.
    #[must_use]
    pub const fn from_haswell_pci_id(device_id: u16) -> Option<Self> {
        if (device_id & 0xffef) == 0x0a0e {
            Some(Self::HaswellUlx)
        } else if (device_id & 0xffc3) == 0x0a02 || (device_id & 0xffcf) == 0x0a0b {
            Some(Self::HaswellUlt)
        } else if (device_id & 0xffc3) == 0x0402
            || (device_id & 0xffcf) == 0x040b
            || (device_id & 0xffc3) == 0x0c02
            || (device_id & 0xffcf) == 0x0c0b
            || (device_id & 0xffc3) == 0x0d02
            || (device_id & 0xffcf) == 0x0d0b
        {
            Some(Self::Haswell)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn is_haswell(self) -> bool {
        matches!(self, Self::Haswell | Self::HaswellUlt | Self::HaswellUlx)
    }

    #[must_use]
    pub const fn is_broadwell(self) -> bool {
        matches!(
            self,
            Self::Broadwell | Self::BroadwellUlt | Self::BroadwellUlx
        )
    }

    #[must_use]
    pub const fn is_haswell_family(self) -> bool {
        self.is_haswell() || self.is_broadwell()
    }

    /// Return `true` for Haswell/Broadwell low-power SKUs (ULT or ULX, paired
    /// with Lynx Point-LP or Wildcat Point-LP).
    #[must_use]
    pub const fn is_haswell_lp(self) -> bool {
        matches!(
            self,
            Self::HaswellUlt | Self::HaswellUlx | Self::BroadwellUlt | Self::BroadwellUlx
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Port {
    Lvds,
    Edp,
    Vga,
    HdmiA,
    HdmiB,
    HdmiC,
    HdmiD,
    DpA,
    DpB,
    DpC,
    DpD,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pipe {
    A,
    B,
    C,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    PrimaryA,
    PrimaryB,
    PrimaryC,
}

pub use fstart_pci::PciAddress;
