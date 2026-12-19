// SPDX-License-Identifier: MIT OR Apache-2.0
//! The RS I/O die's side of MPIO ([`super::mpio`]): where the board's
//! lanes are on the die, where its trained ports appear in PCI and how its
//! straps are numbered.
//!
//! A board lane belongs to one PCIe wrapper of one IOS: [`translate`] finds
//! it among the present IOS by their physical index, which a fused-off IOS
//! does not renumber, and [`build`] makes the port's ASK. [`ports`] places
//! the trained ports in PCI (device remap, logical bridges) and [`strap`]
//! numbers the cores' straps.
use super::mpio::ask::{Ask, Error, Mapping, Port, encode};

pub mod ports;
pub mod strap;

const START: [[u8; 2]; 4] = [[0, 96], [32, 64], [48, 112], [16, 80]];
const REVERSED: [[bool; 2]; 4] = [[false, true], [false, true], [true, false], [true, false]];

/// Unlike the donor, require BOTH endpoints inside the selected wrapper,
/// validate indices, and never silently drop an unrouteable port.
pub fn translate(roots: &[u8], start: u8, end: u8) -> Result<Mapping, Error> {
    let mut seen = 0u8;
    for &root in roots {
        if root >= 4 {
            return Err(Error::RootIndex(root));
        }
        if seen & (1 << root) != 0 {
            return Err(Error::DuplicateRoot(root));
        }
        seen |= 1 << root;
    }
    for &root in roots {
        for wrapper in 0..3u8 {
            let (base, width, reverse) = if wrapper < 2 {
                (
                    START[root as usize][wrapper as usize],
                    16,
                    REVERSED[root as usize][wrapper as usize],
                )
            } else if root.is_multiple_of(2) {
                (if root == 0 { 132 } else { 128 }, 4, false)
            } else {
                continue;
            };
            let last = base + width - 1;
            if !(base..=last).contains(&start) {
                continue;
            }
            if !(base..=last).contains(&end) {
                return Err(Error::CrossesWindow);
            }
            let mirror = |lane| if reverse { last - lane + base } else { lane };
            let (a, b) = (mirror(start), mirror(end));
            return Ok(Mapping {
                root_index: root,
                wrapper,
                start: a.min(b),
                end: a.max(b),
                reversed: reverse ^ (start > end),
            });
        }
    }
    Err(Error::NoLaneWindow)
}

/// Build one ASK entry. Ancillary indices are explicitly supplied by the
/// eventual ancillary-buffer owner; no virtual address is cast to firmware.
pub fn build(roots: &[u8], port: &Port, ancillary_index: u16) -> Result<(Mapping, Ask), Error> {
    let mapping = translate(roots, port.start, port.end)?;
    Ok((mapping, encode(mapping, port, ancillary_index)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lane_windows_are_explicit_not_assumed_from_root_count() {
        assert_eq!(
            translate(&[3], 16, 31).unwrap(),
            Mapping {
                root_index: 3,
                wrapper: 0,
                start: 16,
                end: 31,
                reversed: true
            }
        );
        assert_eq!(translate(&[0], 16, 31), Err(Error::NoLaneWindow));
        assert_eq!(translate(&[4], 0, 3), Err(Error::RootIndex(4)));
        assert_eq!(translate(&[0, 0], 0, 3), Err(Error::DuplicateRoot(0)));
        assert_eq!(translate(&[3], 80, 96), Err(Error::CrossesWindow));
        assert_eq!(translate(&[0], 131, 134), Err(Error::NoLaneWindow));
    }
    #[test]
    fn partial_and_descending_reversed_lanes() {
        let m = translate(&[0], 96, 99).unwrap();
        assert_eq!((m.start, m.end, m.reversed), (108, 111, true));
        let m = translate(&[0], 99, 96).unwrap();
        assert_eq!((m.start, m.end, m.reversed), (108, 111, false));
        assert!(translate(&[0], 132, 132).is_ok());
        assert!(translate(&[2], 128, 131).is_ok());
    }
}
