// SPDX-License-Identifier: MIT OR Apache-2.0
//! FSTU: the running firmware's update policy, exported to the OS over ACPI.
//! A checksum catches corruption, not substitution. Only consume this table
//! from the current boot, never from an update, a board file or a flash dump.

use crate::root::{BootstrapRole, MAX_BOOTSTRAP, SlotContract, StageContract, StageStart};
use crate::slot_state::{SECTOR_SIZE, Slot, SlotExtent, SlotLayout, UpdateContext};
use fstart_core::ffs::{
    Compression,
    trust::{TRUST_SIZE, TrustBlock},
};
use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
    little_endian::{U16, U32, U64},
};

#[derive(Clone, Copy, Debug)]
pub struct UpdateTable {
    pub boot: UpdateContext,
    pub contract: SlotContract,
    pub trust: TrustBlock,
    /// Size of the physical flash in bytes.
    pub chip_size: u32,
    /// Physical chip offset of byte zero of RO's slot layout.
    pub origin: u32,
    /// Offset of the protected RO boundary relative to `origin`.
    pub capacity: u32,
}

const SIGNATURE: [u8; 4] = *b"FSTU";
const REVISION: u8 = 1;
pub const SIZE: usize = size_of::<Wire>();

// The ACPI header is inline so firmware can emit this fixed table without
// pulling the ACPI builder or an allocator into the FFS reader.
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Wire {
    signature: [u8; 4],
    length: U32,
    revision: u8,
    checksum: u8,
    oem_id: [u8; 6],
    oem_table_id: [u8; 8],
    oem_revision: U32,
    creator_id: [u8; 4],
    creator_revision: U32,

    chip_size: U32,
    origin: U32,
    capacity: U32,
    running: u8,
    target: u8,
    trial: u8,
    slot_count: u8,
    a_offset: U32,
    a_size: U32,
    b_offset: U32,
    b_size: U32,
    fw_version: U32,
    security_version: U64,
    floor: U64,
    root_digest: [u8; 32],
    entry: Stage,
    later: [Stage; MAX_BOOTSTRAP - 1],
    trust: [u8; TRUST_SIZE],
}

#[derive(Default, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
#[repr(C)]
struct Stage {
    role: U16,
    start: U16,
    load_addr: U64,
    capacity: U64,
    workspace: U64,
}

impl Stage {
    fn encode(stage: StageContract) -> Self {
        let (start, workspace) = match stage.start {
            StageStart::Stored => (0, 0),
            StageStart::Loaded {
                compression,
                workspace,
            } => {
                let code = match compression {
                    Compression::None => 1,
                    Compression::Lz4 => 2,
                    Compression::Lzma => 3,
                    Compression::Misa77 => 4,
                };
                (code, workspace)
            }
        };
        Self {
            role: U16::new(stage.role as u16),
            start: U16::new(start),
            load_addr: stage.load_addr.into(),
            capacity: stage.capacity.into(),
            workspace: workspace.into(),
        }
    }

    fn decode(&self) -> Option<StageContract> {
        let role = match self.role.get() {
            1 => BootstrapRole::Postcar,
            2 => BootstrapRole::Mainstage,
            3 => BootstrapRole::First,
            _ => return None,
        };
        let workspace = self.workspace.get();
        let start = match self.start.get() {
            0 if workspace == 0 => StageStart::Stored,
            code => StageStart::Loaded {
                compression: match code {
                    1 => Compression::None,
                    2 => Compression::Lz4,
                    3 => Compression::Lzma,
                    4 => Compression::Misa77,
                    _ => return None,
                },
                workspace,
            },
        };
        Some(StageContract {
            role,
            start,
            load_addr: self.load_addr.get(),
            capacity: self.capacity.get(),
        })
    }
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, &byte| sum.wrapping_sub(byte))
}

impl UpdateTable {
    /// Complete ACPI table, including its standard header and checksum.
    pub fn encode(&self) -> [u8; SIZE] {
        let boot = self.boot;
        let (a, b, slot_count) = match boot.layout {
            SlotLayout::RoA { slot_a } => (slot_a, SlotExtent { offset: 0, size: 0 }, 1),
            SlotLayout::RoAB { slot_a, slot_b } => (slot_a, slot_b, 2),
        };
        let mut wire = Wire {
            signature: SIGNATURE,
            length: U32::new(SIZE as u32),
            revision: REVISION,
            checksum: 0,
            oem_id: *b"FSTART",
            oem_table_id: *b"FSTARTFW",
            oem_revision: U32::new(1),
            creator_id: *b"FSTR",
            creator_revision: U32::new(1),
            chip_size: self.chip_size.into(),
            origin: self.origin.into(),
            capacity: self.capacity.into(),
            running: boot.running_slot as u8,
            target: boot.target as u8,
            trial: u8::from(boot.trial_active),
            slot_count,
            a_offset: a.offset.into(),
            a_size: a.size.into(),
            b_offset: b.offset.into(),
            b_size: b.size.into(),
            fw_version: boot.running_fw_version.into(),
            security_version: boot.running_sec_version.into(),
            floor: boot.effective_floor.into(),
            root_digest: boot.running_root_digest,
            entry: Stage::encode(*self.contract.entry()),
            later: match self.contract {
                SlotContract::Single(_) => Default::default(),
                SlotContract::Chain([_, postcar, main]) => [postcar, main].map(Stage::encode),
            },
            trust: [0; TRUST_SIZE],
        };
        self.trust.write_to(&mut wire.trust);
        wire.checksum = checksum(wire.as_bytes());
        let mut bytes = [0; SIZE];
        bytes.copy_from_slice(wire.as_bytes());
        bytes
    }

    /// Check the wire revision and all offsets before translating an access
    /// from RO's layout into physical chip coordinates.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let w = Wire::ref_from_bytes(bytes).ok()?;
        if w.signature != SIGNATURE
            || w.revision != REVISION
            || w.length.get() != SIZE as u32
            || checksum(bytes) != 0
            || w.trial > 1
        {
            return None;
        }
        let chip_size = w.chip_size.get();
        let origin = w.origin.get();
        let capacity = w.capacity.get();
        if !origin.is_multiple_of(SECTOR_SIZE as u32)
            || !capacity.is_multiple_of(SECTOR_SIZE as u32)
            || origin.checked_add(capacity)? >= chip_size
        {
            return None;
        }
        let slot_a = SlotExtent {
            offset: w.a_offset.get(),
            size: w.a_size.get(),
        };
        let slot_b = SlotExtent {
            offset: w.b_offset.get(),
            size: w.b_size.get(),
        };
        let layout = match w.slot_count {
            1 if slot_b.offset == 0 && slot_b.size == 0 => SlotLayout::RoA { slot_a },
            2 => SlotLayout::RoAB { slot_a, slot_b },
            _ => return None,
        };
        layout.validate(capacity).ok()?;
        let boot = UpdateContext {
            layout,
            running_slot: Slot::from_u8(w.running)?,
            target: Slot::from_u8(w.target)?,
            running_fw_version: w.fw_version.get(),
            running_sec_version: w.security_version.get(),
            running_root_digest: w.root_digest,
            effective_floor: w.floor.get(),
            trial_active: w.trial != 0,
        };
        let entry = w.entry.decode()?;
        let contract = if w.later.as_bytes().iter().all(|&b| b == 0) {
            SlotContract::Single(entry)
        } else {
            SlotContract::Chain([entry, w.later[0].decode()?, w.later[1].decode()?])
        };
        let trust = TrustBlock::parse(&w.trust)?;
        Some(Self {
            boot,
            contract,
            trust,
            chip_size,
            origin,
            capacity,
        })
    }
}
