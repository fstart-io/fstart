// SPDX-License-Identifier: MIT OR Apache-2.0
//! MPIO lane-training protocol shared by RS and Brh I/O dies.
pub mod ancillary;
pub mod ask;
pub mod mailbox;
pub mod session;

pub use ask::{Kind, LinkSpeed, Port};

impl super::DmaBuffer {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }
}
