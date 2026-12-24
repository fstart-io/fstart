//! MTS link status table, uploaded with message 0x11. SmuV11Dxe
//! 871349b8-c7e6-443a-b9ed-91a41afffc82, `PcieLinkStatusCallback` at
//! 0x1d18: first the speed rows, then width rows at +0x40. Each row
//! contains up to eight links from one (root bridge, wrapper).

use crate::dxio::lanes::Speed;
use zerocopy::{Immutable, IntoBytes};

#[derive(Debug, Clone, Copy, Default, IntoBytes, Immutable)]
#[repr(C)]
pub struct MtsLaneMap {
    speeds: [[[u8; 8]; 2]; 4],
    widths: [[[u8; 8]; 2]; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneMapError {
    Location,
    Width,
    Full,
}

impl MtsLaneMap {
    /// Append a link, in bridge order: a trained one at its live speed, or a
    /// hotplug slot at the board's.
    pub fn push(
        &mut self,
        root_bridge: u8,
        wrapper: u8,
        width: u8,
        speed: Speed,
    ) -> Result<(), LaneMapError> {
        if !(1..=16).contains(&width) {
            return Err(LaneMapError::Width);
        }
        let root_bridge = usize::from(root_bridge);
        let wrapper = usize::from(wrapper);
        let widths = self
            .widths
            .get_mut(root_bridge)
            .and_then(|row| row.get_mut(wrapper))
            .ok_or(LaneMapError::Location)?;
        let port = widths
            .iter()
            .position(|&w| w == 0)
            .ok_or(LaneMapError::Full)?;
        widths[port] = width;
        self.speeds[root_bridge][wrapper][port] = match speed {
            Speed::Auto => Speed::Gen3 as u8,
            configured => configured as u8,
        };
        Ok(())
    }
}
