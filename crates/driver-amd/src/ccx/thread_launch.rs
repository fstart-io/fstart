// SPDX-License-Identifier: MIT OR Apache-2.0
//! Logical AP launch slots shared by the server CCX generations. The
//! register address remains the IP version's responsibility.
use crate::{
    apob::topology::CoreMap,
    smn::{SmnAccess, SmnReg},
};
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// The per-CCD 32-bit SMN thread-enable word (offset varies by IP).
    pub ThreadEnable [
        THREADS OFFSET(0) NUMBITS(32) []
    ]
];

/// One AP: its physical CCD selects the register, its logical slots the bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Launch {
    pub ccd: u8,
    pub bit: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchError {
    Bsp,
    Threads,
    Capacity,
}

pub(super) fn order<const N: usize, const D: usize, const X: usize, const C: usize>(
    map: &CoreMap<D, X, C>,
    ccx_stride: u8,
) -> Result<heapless::Vec<Launch, N>, LaunchError> {
    order_socket(map, ccx_stride, true)
}

pub(super) fn order_socket<const N: usize, const D: usize, const X: usize, const C: usize>(
    map: &CoreMap<D, X, C>,
    ccx_stride: u8,
    skip_bsp: bool,
) -> Result<heapless::Vec<Launch, N>, LaunchError> {
    let (ccd, ccx, core) = map.cores().next().ok_or(LaunchError::Bsp)?;
    if (ccd.logical, ccx.logical, core.logical) != (0, 0, 0) || !core.threads[0] {
        return Err(LaunchError::Bsp);
    }
    let per_core = 1 + u8::from(core.threads[1]);
    let mut order = heapless::Vec::new();
    for (ccd, ccx, core) in map.cores() {
        if core.threads[1] && (!core.threads[0] || per_core == 1) {
            return Err(LaunchError::Threads);
        }
        let first = u16::from(ccx.logical) * u16::from(ccx_stride)
            + u16::from(core.logical) * u16::from(per_core);
        for thread in (0..per_core).filter(|&t| core.threads[usize::from(t)]) {
            let bit = first + u16::from(thread);
            if bit >= 32 {
                return Err(LaunchError::Threads);
            }
            if !skip_bsp || (ccd.logical, bit) != (0, 0) {
                order
                    .push(Launch {
                        ccd: ccd.id,
                        bit: bit as u8,
                    })
                    .map_err(|_| LaunchError::Capacity)?;
            }
        }
    }
    Ok(order)
}

/// Enable one previously stopped AP; reject all-ones or an already-set bit.
pub(super) fn release(
    smn: &impl SmnAccess,
    address: SmnReg<ThreadEnable::Register>,
    bit: u8,
) -> bool {
    let Some(mask) = 1u32.checked_shl(bit.into()) else {
        return false;
    };
    let reg = smn.reg(address);
    let before = reg.get();
    if before == u32::MAX || before & mask != 0 {
        return false;
    }
    reg.write(ThreadEnable::THREADS.val(before | mask));
    true
}
