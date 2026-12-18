// SPDX-License-Identifier: MIT OR Apache-2.0
//! Brh's lane geometry for the shared ASK serializer. The caller supplies
//! **observed** wrapper inventory, after template selection and harvest;
//! the DF ordinal or a PCI bus number is not a substitute for the PCI RB
//! index. S4056 V241 AmdNbioPei 75d041e2, 75d16918/75d16920.
use super::mpio::ask::{self, Ask, Mapping, Port};

pub mod ports;

const START: [u8; 8] = [0, 96, 48, 112, 64, 32, 80, 16];
const REVERSE: [bool; 8] = [false, true, true, false, true, false, false, true];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wrapper {
    pub rb: u8,
    pub id: u8,
    /// For the supplemental wrappers the geometry callback leaves the
    /// strap's reversal bit unchanged. For wrapper zero it uses the table.
    pub reversed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Wrapper,
    Ambiguous,
    Lanes(ask::Error),
}

/// V241 selects its template from the package selector and root D0F0x70.
/// For RB < 4, a set IOHC harvest bit removes wrapper zero only.
pub fn wrappers(rb: u8, large_package: bool, harvested: bool) -> Option<heapless::Vec<Wrapper, 3>> {
    if rb >= 8 {
        return None;
    }
    let ids: &[u8] = match (large_package, rb) {
        (true, 1) => &[0, 1, 2],
        (true, 3) => &[0, 2],
        (false, 1) => &[0, 1],
        _ => &[0],
    };
    Some(
        ids.iter()
            .copied()
            .filter(|&id| !(rb < 4 && harvested && id == 0))
            .map(|id| Wrapper {
                rb,
                id,
                reversed: false,
            })
            .collect(),
    )
}

impl Wrapper {
    fn geometry(self) -> Result<(u8, u8, bool), Error> {
        let rb = usize::from(self.rb);
        if rb >= START.len() {
            return Err(Error::Wrapper);
        }
        match self.id {
            0 => Ok((START[rb], START[rb] + 15, REVERSE[rb])),
            1 => Ok((128, 135, self.reversed)),
            2 if rb == 1 => Ok((200, 203, self.reversed)),
            2 => Ok((204, 206, self.reversed)),
            _ => Err(Error::Wrapper),
        }
    }
}

/// Require exactly one live wrapper containing the complete lane span.
/// Do not silently pick the first matching peer as vendor code does.
pub fn build(
    wrappers: &[Wrapper],
    port: &Port,
    ancillary_index: u16,
) -> Result<(Mapping, Ask), Error> {
    let mut mapping = None;
    for &wrapper in wrappers {
        let (first, last, reversed) = wrapper.geometry()?;
        let in_range = |lane| (first..=last).contains(&lane);
        if !in_range(port.start) {
            continue;
        }
        if !in_range(port.end) {
            return Err(Error::Lanes(ask::Error::CrossesWindow));
        }
        let lane = |number| {
            if reversed {
                last - number + first
            } else {
                number
            }
        };
        let (a, b) = (lane(port.start), lane(port.end));
        let mapped = Mapping {
            root_index: wrapper.rb,
            wrapper: wrapper.id,
            start: a.min(b),
            end: a.max(b),
            reversed: reversed ^ (port.start > port.end),
        };
        if mapping.replace(mapped).is_some() {
            return Err(Error::Ambiguous);
        }
    }
    let mapping = mapping.ok_or(Error::Lanes(ask::Error::NoLaneWindow))?;
    let ask = ask::encode(mapping, port, ancillary_index).map_err(Error::Lanes)?;
    Ok((mapping, ask))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_rb1_replays_the_v241_ubm_fixture_geometry() {
        let rb1 = Wrapper {
            rb: 1,
            id: 0,
            reversed: false,
        };
        // RB1's wrapper 0 runs lanes 111 down to 96.
        for (lane, wire) in [(96, 111), (104, 103)] {
            let (map, _) = build(&[rb1], &Port::pcie(lane, lane), 0).unwrap();
            assert_eq!(
                (
                    map.root_index,
                    map.wrapper,
                    map.start,
                    map.end,
                    map.reversed
                ),
                (1, 0, wire, wire, true)
            );
        }
    }

    #[test]
    fn a_port_requires_a_unique_complete_window_on_a_live_wrapper() {
        let m2 = Port::pcie(128, 129);
        let rb1 = Wrapper {
            rb: 1,
            id: 1,
            reversed: false,
        };
        let rb2 = Wrapper { rb: 2, ..rb1 };
        assert!(matches!(
            build(&[], &m2, 0),
            Err(Error::Lanes(ask::Error::NoLaneWindow))
        ));
        assert!(matches!(build(&[rb1, rb2], &m2, 0), Err(Error::Ambiguous)));
        assert!(matches!(
            build(&[rb1], &Port::pcie(135, 136), 0),
            Err(Error::Lanes(ask::Error::CrossesWindow))
        ));
        let (map, _) = build(&[rb1], &m2, 0).unwrap();
        assert_eq!((map.start, map.end, map.reversed), (128, 129, false));
    }
}
