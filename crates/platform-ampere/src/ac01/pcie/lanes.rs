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

/// The size of a set of lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lanes {
    X8 = 8,
    X16 = 16,
}

/// A set of lanes as the board splits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub split: Split,
    /// Lanes of each port, 0 for one that has none.
    pub widths: [u8; PORTS],
}

impl Group {
    /// Decode a lane setting: a byte per port with the log2 of its width, 1
    /// to 4. `None` if no port has lanes.
    pub fn decode(lanes: Lanes, setting: u32) -> Option<Self> {
        let wanted = setting.to_le_bytes().map(|log2| match log2 {
            1..=4 => 1u8 << log2,
            _ => 0,
        });
        if wanted == [0; PORTS] {
            return None;
        }
        let split = match wanted.map(|width| width != 0) {
            [true, true, true, true] => Split::Quarters,
            [true, _, true, true] => Split::HalfAndQuarters,
            [true, _, true, _] => Split::Halves,
            _ => Split::Whole,
        };
        let all = lanes as u8;
        let limits = match split {
            Split::Whole => [all, 0, 0, 0],
            Split::Halves => [all / 2, 0, all / 2, 0],
            Split::HalfAndQuarters => [all / 2, 0, all / 4, all / 4],
            Split::Quarters => [all / 4; PORTS],
        };
        let mut widths = limits;
        for (width, wanted) in widths.iter_mut().zip(wanted) {
            if wanted != 0 {
                *width = wanted.min(*width);
            }
        }
        Some(Self { split, widths })
    }

    /// Whether early Altra steppings only run port `port` at Gen1.
    pub fn limited_by_erratum(&self, lanes: Lanes, port: usize) -> bool {
        lanes == Lanes::X8
            || match self.split {
                Split::Whole | Split::Halves => false,
                Split::HalfAndQuarters => port >= 2,
                Split::Quarters => true,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings of the ADLINK board (`ComHpcAltBoardSetting.cfg`).
    #[test]
    fn the_adlink_board_settings_decode_to_its_slots() {
        let decode = |lanes, setting| Group::decode(lanes, setting).map(|g| (g.split, g.widths));
        assert_eq!(
            decode(Lanes::X16, 0x0000_0004),
            Some((Split::Whole, [16, 0, 0, 0]))
        );
        assert_eq!(decode(Lanes::X16, 0), None);
        assert_eq!(
            decode(Lanes::X8, 0x0000_0003),
            Some((Split::Whole, [8, 0, 0, 0]))
        );
        assert_eq!(
            decode(Lanes::X8, 0x0002_0002),
            Some((Split::Halves, [4, 0, 4, 0]))
        );
        assert_eq!(
            decode(Lanes::X8, 0x0000_0002),
            Some((Split::Whole, [4, 0, 0, 0]))
        );
    }

    #[test]
    fn a_port_gets_no_more_lanes_than_its_split_leaves() {
        let group = Group::decode(Lanes::X16, 0x0202_0004).unwrap();
        assert_eq!(group.split, Split::HalfAndQuarters);
        assert_eq!(group.widths, [8, 0, 4, 4]);
        assert!(!group.limited_by_erratum(Lanes::X16, 0));
        assert!(group.limited_by_erratum(Lanes::X16, 2));
    }
}
