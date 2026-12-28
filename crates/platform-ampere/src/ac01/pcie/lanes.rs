// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! How a root complex splits its lanes over its ports, from edk2-platforms
//! AmpereAltraPkg `PcieInitPei/RootComplexNVParam.c`.

/// The ports that share one set of lanes.
pub const PORTS: usize = 4;

/// Where a root complex's lanes go: the device map its host bridge takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Split {
    /// One port.
    Whole = 0,
    /// Ports 0 and 2.
    Halves = 1,
    /// Port 0 with half the lanes, 2 and 3 with a quarter each.
    HalfAndQuarters = 2,
    /// All four ports.
    Quarters = 3,
}

/// A width a root port can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum LinkWidth {
    X2 = 2,
    X4 = 4,
    X8 = 8,
    X16 = 16,
}

impl LinkWidth {
    pub const fn lanes(self) -> u8 {
        self as u8
    }

    const fn from_log2(log2: u8) -> Option<Self> {
        match log2 {
            1 => Some(Self::X2),
            2 => Some(Self::X4),
            3 => Some(Self::X8),
            4 => Some(Self::X16),
            _ => None,
        }
    }
}

/// The size of a set of lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lanes {
    X8,
    X16,
}

impl Lanes {
    const fn limits(self, split: Split) -> [Option<LinkWidth>; PORTS] {
        use LinkWidth::{X2, X4, X8, X16};
        match (self, split) {
            (Self::X16, Split::Whole) => [Some(X16), None, None, None],
            (Self::X16, Split::Halves) => [Some(X8), None, Some(X8), None],
            (Self::X16, Split::HalfAndQuarters) => [Some(X8), None, Some(X4), Some(X4)],
            (Self::X16, Split::Quarters) => [Some(X4); PORTS],
            (Self::X8, Split::Whole) => [Some(X8), None, None, None],
            (Self::X8, Split::Halves) => [Some(X4), None, Some(X4), None],
            (Self::X8, Split::HalfAndQuarters) => [Some(X4), None, Some(X2), Some(X2)],
            (Self::X8, Split::Quarters) => [Some(X2); PORTS],
        }
    }
}

/// A set of lanes as the board splits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    lanes: Lanes,
    pub split: Split,
    /// Of each port, `None` for one without lanes.
    widths: [Option<LinkWidth>; PORTS],
}

impl Group {
    /// Decode a lane setting: a byte per port with the log2 of its width, 1
    /// to 4. `None` if no port has lanes.
    pub fn decode(lanes: Lanes, setting: u32) -> Option<Self> {
        let wanted = setting.to_le_bytes().map(LinkWidth::from_log2);
        if wanted.iter().all(Option::is_none) {
            return None;
        }
        let split = match wanted.map(|width| width.is_some()) {
            [true, true, true, true] => Split::Quarters,
            [true, _, true, true] => Split::HalfAndQuarters,
            [true, _, true, _] => Split::Halves,
            _ => Split::Whole,
        };
        let limits = lanes.limits(split);
        // A port the split leaves lanes but the board sets none for gets all.
        let widths = core::array::from_fn(|port| {
            limits[port].map(|limit| wanted[port].map_or(limit, |wanted| wanted.min(limit)))
        });
        Some(Self {
            lanes,
            split,
            widths,
        })
    }

    /// The ports that have lanes.
    pub fn ports(self) -> impl Iterator<Item = (u8, LinkWidth)> {
        (0..)
            .zip(self.widths)
            .filter_map(|(port, width)| Some((port, width?)))
    }

    /// Whether early Altra steppings only run port `port` at Gen1.
    pub fn limited_by_erratum(&self, port: u8) -> bool {
        self.lanes == Lanes::X8
            || match self.split {
                Split::Whole | Split::Halves => false,
                Split::HalfAndQuarters => port >= 2,
                Split::Quarters => true,
            }
    }
}
