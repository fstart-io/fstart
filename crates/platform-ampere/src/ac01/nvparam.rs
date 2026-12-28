// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! Board settings (NVPARAM), read through TF-A's management mode (MM). From
//! edk2-platforms AmpereAltraPkg `NVParamLib`.

use super::{
    mm::{Error, Mm, Request},
    pcie::{RootComplex, RootKind},
};
use uguid::{Guid, guid};
use zerocopy::little_endian::{U32, U64};
use zerocopy::{Immutable, IntoBytes};

#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct Read {
    id: U64,
    /// The permission the reader claims to have.
    permission: U64,
}

const ANY_PERMISSION: u64 = 0xffff;

// SAFETY: `MM_NVPARAM_FUNC_READ` accesses no memory.
unsafe impl Request for Read {
    const SERVICE: Guid = guid!("e4ac5024-29be-4adc-9336-87b5a076232d");
    const FUNCTION: u64 = 1;
    /// A setting is the low half of the word the service answers.
    type Reply = U32;
}

/// Where the board's part of NVPARAM starts, and the bytes of an entry.
const BOARD_START: u64 = 0xc000;
const ENTRY_SIZE: u64 = 8;

/// Index of `NV_SI_RO_BOARD_S0_RCA0_CFG`.
const S0_RCA0_CFG: u32 = 17;

/// A group of lanes of a root complex. An RCA only has the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneGroup {
    First = 0,
    Second = 1,
}

/// A setting of the board, by its index in the board's part of NVPARAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardSetting(u32);

impl BoardSetting {
    /// How `group` of the lanes of `root` is split. The settings are in this
    /// order: one for each RCA, then two for each RCB.
    pub fn lanes(root: RootComplex, group: LaneGroup) -> Self {
        let entry = match root.kind() {
            RootKind::A => root.index(),
            RootKind::B => 2 * root.index() - 4 + group as u8,
        };
        Self(S0_RCA0_CFG + u32::from(entry))
    }

    const fn id(self) -> u64 {
        BOARD_START + self.0 as u64 * ENTRY_SIZE
    }
}

/// The value of `setting`, or `None` if the board does not set it.
pub fn read(mm: &mut Mm, setting: BoardSetting) -> Result<Option<u32>, Error> {
    let request = Read {
        id: setting.id().into(),
        permission: ANY_PERMISSION.into(),
    };
    match mm.call(request) {
        Ok(value) => Ok(Some(value.get())),
        Err(Error::NotSet) => Ok(None),
        Err(error) => Err(error),
    }
}
