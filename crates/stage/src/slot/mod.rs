// SPDX-License-Identifier: MIT OR Apache-2.0
//! The slots of RO/A and RO/A/B: RO's choice ([`ro`]) and what it hands on.

#[cfg(feature = "ffs-signature")]
use fstart_core::services::FlashRegion;
use fstart_ffs::root::AuthenticatedRoot;
pub use fstart_ffs::slot_state::{SECTOR_SIZE, Slot, SlotExtent, SlotLayout, UpdateContext};
use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

#[cfg(any(feature = "ffs-signature", kani))]
mod choice;
#[cfg(all(feature = "ffs-signature", target_arch = "x86_64", target_os = "none"))]
pub mod prolog;
#[cfg(feature = "ffs-signature")]
pub mod ro;
pub mod tries;

/// Authenticated RW slot selected by RO (never [`Slot::Recovery`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RwSlot {
    A,
    B,
}

impl RwSlot {
    pub const fn as_slot(self) -> Slot {
        match self {
            Self::A => Slot::A,
            Self::B => Slot::B,
        }
    }

    pub const fn from_slot(slot: Slot) -> Option<Self> {
        match slot {
            Slot::A => Some(Self::A),
            Slot::B => Some(Self::B),
            Slot::Recovery => None,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }

    pub const fn name(self) -> &'static str {
        self.as_slot().name()
    }
}

impl From<RwSlot> for Slot {
    fn from(slot: RwSlot) -> Self {
        slot.as_slot()
    }
}

/// Why RO runs itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryReason {
    InvalidLayout,
    /// This boot can't reach the slots.
    SlotsOutOfReach,
    /// No slot may start. An update goes to `replace`.
    NoValidRwSlot {
        replace: RwSlot,
    },
}

impl RecoveryReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidLayout => "invalid_layout",
            Self::SlotsOutOfReach => "slots_out_of_reach",
            Self::NoValidRwSlot { .. } => "no_valid_rw_slot",
        }
    }
}

/// Wire-safe handoff record carried from RO -> RW stages -> CrabEFI.
pub const HANDOFF_MAGIC: [u8; 4] = *b"FSSH";
pub const HANDOFF_VERSION: u8 = 1;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct ActiveSlotHandoff {
    pub magic: [u8; 4],
    pub version: u8,
    pub active_slot: u8,
    pub slot_count: u8,
    /// 1 for a slot that is not confirmed.
    pub trial_active: u8,
    /// Zero. It was for a TPM rollback floor that no board had.
    pub reserved_sync: u8,
    /// Zero, and ignored. Older RO images asked for a new journal here.
    pub journal_rebuild: u8,
    pub reserved: [u8; 2],
    pub state_sector_0: U32<LE>,
    pub state_sector_1: U32<LE>,
    pub slot_a_offset: U32<LE>,
    pub slot_a_size: U32<LE>,
    pub slot_b_offset: U32<LE>,
    pub slot_b_size: U32<LE>,
    pub fw_version: U32<LE>,
    pub last_attempt_ver: U32<LE>,
    pub last_attempt_status: U32<LE>,
    pub effective_floor: U64<LE>,
    pub sec_version: U64<LE>,
    pub root_digest: [u8; 32],
}

impl ActiveSlotHandoff {
    pub fn from_decision(
        layout: SlotLayout,
        effective_floor: u64,
        slot: RwSlot,
        root: &AuthenticatedRoot,
        root_digest: [u8; 32],
        trial_active: bool,
    ) -> Self {
        let (s0, s1) = layout.state_sectors();
        let (slot_a, slot_b, slot_count) = match layout {
            SlotLayout::RoA { slot_a, .. } => (slot_a, SlotExtent { offset: 0, size: 0 }, 1),
            SlotLayout::RoAB { slot_a, slot_b, .. } => (slot_a, slot_b, 2),
        };
        Self {
            magic: HANDOFF_MAGIC,
            version: HANDOFF_VERSION,
            active_slot: slot.as_slot() as u8,
            slot_count,
            trial_active: u8::from(trial_active),
            reserved_sync: 0,
            journal_rebuild: 0,
            reserved: [0; 2],
            state_sector_0: U32::new(s0),
            state_sector_1: U32::new(s1),
            slot_a_offset: U32::new(slot_a.offset),
            slot_a_size: U32::new(slot_a.size),
            slot_b_offset: U32::new(slot_b.offset),
            slot_b_size: U32::new(slot_b.size),
            fw_version: U32::new(root.root().fw_version),
            last_attempt_ver: U32::new(root.root().fw_version),
            last_attempt_status: U32::new(0),
            effective_floor: U64::new(effective_floor),
            sec_version: U64::new(root.root().security_version),
            root_digest,
        }
    }

    /// Build a handoff for continuing in RO itself as a recovery boot.
    ///
    /// Uses [`Slot::Recovery`] in `active_slot` with `trial_active = 0` so
    /// downstream stages know this is a recovery boot and never confirm a
    /// trial.
    pub fn from_recovery(
        layout: SlotLayout,
        effective_floor: u64,
        ro_security_version: u64,
    ) -> Self {
        let (s0, s1) = layout.state_sectors();
        let (slot_a, slot_b, slot_count) = match layout {
            SlotLayout::RoA { slot_a, .. } => (slot_a, SlotExtent { offset: 0, size: 0 }, 1),
            SlotLayout::RoAB { slot_a, slot_b, .. } => (slot_a, slot_b, 2),
        };
        Self {
            magic: HANDOFF_MAGIC,
            version: HANDOFF_VERSION,
            active_slot: Slot::Recovery as u8,
            slot_count,
            trial_active: 0,
            reserved_sync: 0,
            journal_rebuild: 0,
            reserved: [0; 2],
            state_sector_0: U32::new(s0),
            state_sector_1: U32::new(s1),
            slot_a_offset: U32::new(slot_a.offset),
            slot_a_size: U32::new(slot_a.size),
            slot_b_offset: U32::new(slot_b.offset),
            slot_b_size: U32::new(slot_b.size),
            fw_version: U32::new(0),
            last_attempt_ver: U32::new(0),
            last_attempt_status: U32::new(0),
            effective_floor: U64::new(effective_floor),
            sec_version: U64::new(ro_security_version),
            root_digest: [0; 32],
        }
    }

    pub fn layout(&self) -> Option<SlotLayout> {
        if self.magic != HANDOFF_MAGIC || self.version != HANDOFF_VERSION {
            return None;
        }
        let slot_a = SlotExtent {
            offset: self.slot_a_offset.get(),
            size: self.slot_a_size.get(),
        };
        match self.slot_count {
            1 => Some(SlotLayout::RoA {
                state_sector_0: self.state_sector_0.get(),
                state_sector_1: self.state_sector_1.get(),
                slot_a,
            }),
            2 => Some(SlotLayout::RoAB {
                state_sector_0: self.state_sector_0.get(),
                state_sector_1: self.state_sector_1.get(),
                slot_a,
                slot_b: SlotExtent {
                    offset: self.slot_b_offset.get(),
                    size: self.slot_b_size.get(),
                },
            }),
            _ => None,
        }
    }

    pub fn slot(&self) -> Option<Slot> {
        Slot::from_u8(self.active_slot)
    }

    pub fn is_recovery(&self) -> bool {
        self.slot() == Some(Slot::Recovery)
    }

    /// What the running firmware needs to mark its slot and to install an
    /// update into `target`.
    fn update_context(&self, target: Slot) -> Option<UpdateContext> {
        Some(UpdateContext {
            layout: self.layout()?,
            running_slot: self.slot()?,
            target,
            running_fw_version: self.fw_version.get(),
            running_sec_version: self.sec_version.get(),
            running_root_digest: self.root_digest,
            effective_floor: self.effective_floor.get(),
            trial_active: self.trial_active != 0,
        })
    }

    /// Write the serialized handoff bytes to `addr` in reserved handoff RAM.
    ///
    /// # Safety
    /// `addr..addr + size_of::<ActiveSlotHandoff>()` must point to writable,
    /// mapped reserved RAM outside the target stage's image, BSS, and stack.
    pub unsafe fn write_to_addr(&self, addr: u64) {
        let dst = addr as *mut u8;
        for (i, &byte) in self.as_bytes().iter().enumerate() {
            // SAFETY: caller guarantees mapped writable reserved handoff memory.
            unsafe { fstart_core::mmio::write8(dst.add(i), byte) };
        }
    }

    /// Read and structurally parse a handoff record from `addr`.
    ///
    /// # Safety
    /// `addr..addr + size_of::<ActiveSlotHandoff>()` must point to readable,
    /// mapped memory containing a written handoff record.
    #[must_use]
    pub unsafe fn read_from_addr(addr: u64) -> Option<Self> {
        let mut bytes = [0u8; core::mem::size_of::<Self>()];
        let src = addr as *const u8;
        for (i, dst) in bytes.iter_mut().enumerate() {
            // SAFETY: caller guarantees mapped readable handoff memory.
            *dst = unsafe { fstart_core::mmio::read8(src.add(i)) };
        }
        Self::read_from_bytes(&bytes).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootMode {
    Plain,
    RwSlot {
        slot: RwSlot,
        handoff: ActiveSlotHandoff,
    },
    RoRecovery {
        handoff: ActiveSlotHandoff,
        reason: RecoveryReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootRegion {
    pub ffs: fstart_core::description::Range,
    pub mode: BootMode,
}

impl BootRegion {
    #[must_use]
    pub const fn plain(ffs: fstart_core::description::Range) -> Self {
        Self {
            ffs,
            mode: BootMode::Plain,
        }
    }

    #[must_use]
    pub const fn recovery(
        ffs: fstart_core::description::Range,
        handoff: ActiveSlotHandoff,
        reason: RecoveryReason,
    ) -> Self {
        Self {
            ffs,
            mode: BootMode::RoRecovery { handoff, reason },
        }
    }

    /// Validate an RW slot handoff received from RO against RO's authoritative
    /// `expected_layout`, `flash_base`, and `flash_capacity` (RO excluded).
    ///
    /// Rejects malformed headers, reserved-field tampering, layout mismatches,
    /// out-of-bounds extents, and [`Slot::Recovery`] (RO recovery continues in
    /// place and never enters a slot via handoff).
    #[must_use]
    pub fn from_rw_handoff(
        handoff: ActiveSlotHandoff,
        expected_layout: SlotLayout,
        flash_base: u64,
        flash_capacity: u32,
    ) -> Option<Self> {
        if handoff.reserved != [0; 2] || handoff.reserved_sync != 0 || handoff.trial_active > 1 {
            return None;
        }
        let layout = handoff.layout()?;
        if layout != expected_layout || layout.validate(flash_capacity).is_err() {
            return None;
        }
        let slot = RwSlot::from_slot(handoff.slot()?)?;
        let extent = layout.extent(slot.as_slot())?;
        let base = flash_base.checked_add(u64::from(extent.offset))?;
        let size = u64::from(extent.size);
        base.checked_add(size)?;
        Some(Self {
            ffs: fstart_core::description::Range::new(base, size),
            mode: BootMode::RwSlot { slot, handoff },
        })
    }

    #[must_use]
    pub const fn handoff(&self) -> Option<&ActiveSlotHandoff> {
        match &self.mode {
            BootMode::Plain => None,
            BootMode::RwSlot { handoff, .. } | BootMode::RoRecovery { handoff, .. } => {
                Some(handoff)
            }
        }
    }

    /// For marking the running slot and installing an update. From RO only if
    /// no slot may start.
    pub fn update_context(&self) -> Option<UpdateContext> {
        match &self.mode {
            BootMode::RwSlot { handoff, slot } => {
                handoff.update_context(slot.as_slot().other_rw()?)
            }
            BootMode::RoRecovery {
                handoff,
                reason: RecoveryReason::NoValidRwSlot { replace },
            } => handoff.update_context(replace.as_slot()),
            BootMode::Plain | BootMode::RoRecovery { .. } => None,
        }
    }

    /// Mark the slot this boot runs from as one that has booted well, if it is
    /// not marked yet. A platform calls it when the payload is loaded, just
    /// before it starts, unless the payload confirms the slot. `flash` counts
    /// as RO's layout. A failure is logged; the boot goes on.
    #[cfg(feature = "ffs-signature")]
    pub fn confirm(&self, flash: &mut (impl FlashRegion + ?Sized)) {
        let Some(boot) = self.update_context() else {
            return;
        };
        match boot.mark(flash) {
            Ok(()) => fstart_log::info!("{}: confirmed", self.label()),
            Err(error) => {
                fstart_log::warn!("{}: could not be marked: {:?}", self.label(), error);
            }
        }
    }

    #[must_use]
    pub const fn recovery_reason(&self) -> Option<RecoveryReason> {
        match self.mode {
            BootMode::RoRecovery { reason, .. } => Some(reason),
            BootMode::Plain | BootMode::RwSlot { .. } => None,
        }
    }

    #[must_use]
    pub const fn rw_slot(&self) -> Option<RwSlot> {
        match self.mode {
            BootMode::RwSlot { slot, .. } => Some(slot),
            BootMode::Plain | BootMode::RoRecovery { .. } => None,
        }
    }

    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self.mode {
            BootMode::RwSlot {
                slot: RwSlot::A, ..
            } => "slot A",
            BootMode::RwSlot {
                slot: RwSlot::B, ..
            } => "slot B",
            BootMode::RoRecovery { .. } => "RO recovery",
            BootMode::Plain => "RO",
        }
    }
}

#[cfg(all(test, feature = "ffs-signature"))]
mod tests;
