// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Zen 4 cores of the Phoenix die (Phoenix, Phoenix2, Hawk Point):
//! which silicon the CPUID signature names (openSIL
//! `SocPhxLogicalRevisionTable`).

/// A Family 19h Models 70h-7Fh silicon revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Silicon {
    PhoenixA0,
    PhoenixA1,
    PhoenixA2,
    Phoenix2A0,
    HawkPointA2,
    HawkPoint2A0,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub signature: u32,
    pub silicon: Silicon,
}
impl Identity {
    /// The silicon of CPUID(1).EAX `signature`, `None` outside Family 19h
    /// Models 70h-7Fh or for a base model openSIL doesn't know.
    pub const fn from_cpuid(signature: u32) -> Option<Self> {
        let family = (signature >> 8 & 0xf) + (signature >> 20 & 0xff);
        let (extended_model, model, stepping) =
            (signature >> 16 & 0xf, signature >> 4 & 0xf, signature & 0xf);
        if family != 0x19 || extended_model != 7 {
            return None;
        }
        let silicon = match (model, stepping) {
            (5, 2..) => Silicon::HawkPointA2,
            (0xc, _) => Silicon::HawkPoint2A0,
            (8, _) => Silicon::Phoenix2A0,
            (4, 2..) => Silicon::PhoenixA2,
            (4, 1) => Silicon::PhoenixA1,
            (4 | 0, _) => Silicon::PhoenixA0,
            _ => return None,
        };
        Some(Self { signature, silicon })
    }
    pub const fn name(&self) -> &'static str {
        match self.silicon {
            Silicon::PhoenixA0 => "Phoenix A0",
            Silicon::PhoenixA1 => "Phoenix A1",
            Silicon::PhoenixA2 => "Phoenix A2",
            Silicon::Phoenix2A0 => "Phoenix2 A0",
            Silicon::HawkPointA2 => "Hawk Point A2",
            Silicon::HawkPoint2A0 => "Hawk Point2 A0",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures() {
        // The GMKtec K11's Ryzen 9 8945HS.
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f52).map(|i| i.silicon),
            Some(Silicon::HawkPointA2)
        );
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f41).map(|i| i.silicon),
            Some(Silicon::PhoenixA1)
        );
        assert_eq!(
            Identity::from_cpuid(0x00a7_0f80).map(|i| i.silicon),
            Some(Silicon::Phoenix2A0)
        );
        // Picasso, Genoa.
        assert_eq!(Identity::from_cpuid(0x0081_0f81), None);
        assert_eq!(Identity::from_cpuid(0x00a1_0f11), None);
    }
}
