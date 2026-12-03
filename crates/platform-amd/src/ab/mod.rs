// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared AMD RO/A/B firmware update primitives.
//!
//! Per-SoC flash/DRAM layouts and RO entrypoints live in each SoC module
//! (`sp3::ab`, `rs::ab`, `zeppelin::ab`) per `docs/amd-structure.md`.
//! This module owns only what every AMD A/B SoC shares:
//! - common offsets within the lower 16 MiB flash half and 16 MiB early DRAM window,
//! - [`AmdTail`], the 28-byte platform tail embedded in [`ActiveSlotHandoff`],
//! - [`BootSource`], passed as data through the boot flow (replacing runtime
//!   address sniffing),
//! - [`ro`] (shared RO selector core) and [`rw`] (shared AMD RW SPI lockdown
//!   and payload launch over `fstart_payload::ab::boot`).

use zerocopy::byteorder::{LE, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

#[cfg(all(feature = "ab-ro", target_os = "none"))]
pub mod ro;
#[cfg(all(feature = "ab-rw", target_os = "none"))]
pub mod rw;

/// Size of the immutable RO selector stage (PSP BIOS directory entry `0x62`): 512 KiB.
pub const AB_RO_SIZE: u32 = 0x08_0000;
/// Flash offset of RO at the top of the 16 MiB half (`0xf8_0000..0x100_0000`).
pub const AB_RO_FLASH_OFFSET: u32 = 0x100_0000 - AB_RO_SIZE;

/// Shared EFI NVRAM / option store just below RO (256 KiB, 64 KiB aligned).
pub const AB_NVRAM_SIZE: u32 = 0x04_0000;
pub const AB_NVRAM_OFFSET: u32 = AB_RO_FLASH_OFFSET - AB_NVRAM_SIZE;

/// Offsets inside a SoC's 16 MiB early DRAM window (`early_base`).
pub const AB_HANDOFF_OFFSET: u64 = 0xaf_0000;
pub const AB_RW_IMAGE_OFFSET: u64 = 0xc8_0000;
pub const AB_RW_IMAGE_SIZE: u64 = 0x30_0000;
pub const AB_RO_DRAM_OFFSET: u64 = 0x100_0000 - AB_RO_SIZE as u64;

/// ROM3 discovery mode passed from RO to RW in [`AmdTail::rom3_mode`].
pub const ROM3_ABSENT: u8 = 0;
pub const ROM3_LINEAR: u8 = 1;
pub const ROM3_PAGED: u8 = 2;

/// Platform-private tail stored inside [`fstart_stage::slot::ActiveSlotHandoff::platform_tail`].
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned,
)]
#[repr(C)]
pub struct AmdTail {
    /// Booted SP3 ROM2 page (`SPIx5C`, 0 or 1; always 0 on Siena/Zeppelin).
    pub rom_page: u8,
    /// Discovered ROM3 mapping mode ([`ROM3_ABSENT`], [`ROM3_LINEAR`], [`ROM3_PAGED`]).
    pub rom3_mode: u8,
    pub reserved: [u8; 2],
    /// Total SPI flash size in bytes (16 MiB or 32 MiB).
    pub flash_size: U32<LE>,
    /// BSP BIST captured by RO's `amd_psp_reset.S`.
    pub bsp_bist: U32<LE>,
    /// Physical address of RO's `_sp3_ap_route` word in `.amd.entry16`.
    pub ap_route_addr: U64<LE>,
    /// CPU physical base of the lower 16 MiB flash window (`0xff00_0000` or `0xfd_0000_0000`).
    pub rom_window_base: U64<LE>,
}

const _: () = assert!(core::mem::size_of::<AmdTail>() <= 64);

/// Compile-time invariants shared across every AMD A/B SoC.
const _: () = {
    assert!(AB_RO_FLASH_OFFSET + AB_RO_SIZE == 0x100_0000);
    assert!(AB_NVRAM_OFFSET + AB_NVRAM_SIZE == AB_RO_FLASH_OFFSET);
    assert!(AB_NVRAM_OFFSET.is_multiple_of(0x1_0000));
    assert!(AB_RO_FLASH_OFFSET.is_multiple_of(0x1_0000));
    assert!(AB_HANDOFF_OFFSET + 0x1000 <= AB_RW_IMAGE_OFFSET);
    assert!(AB_RW_IMAGE_OFFSET + AB_RW_IMAGE_SIZE == AB_RO_DRAM_OFFSET);
};

/// Authenticated AMD A/B context constructed once at RW stage entry from RO's
/// [`ActiveSlotHandoff`](fstart_stage::slot::ActiveSlotHandoff).
#[cfg(all(feature = "ab-rw", target_os = "none"))]
pub struct AmdAbContext {
    pub session: fstart_stage::slot::rw::RwSession,
    pub handoff_addr: u64,
    pub tail: AmdTail,
}

/// How the running AMD stage was entered — passed as data through the boot flow.
pub enum BootSource {
    /// Monolithic PSP reset image entered directly by the PSP.
    Reset,
    /// Authenticated A/B RW stage loaded to DRAM by RO.
    #[cfg(all(feature = "ab-rw", target_os = "none"))]
    Ab(AmdAbContext),
}

impl BootSource {
    /// Construct the stage's [`BootSource`] once at entry.
    ///
    /// Monolithic `bundle` builds always return [`Self::Reset`]; `ab-rw` builds
    /// read and validate RO's [`ActiveSlotHandoff`](fstart_stage::slot::ActiveSlotHandoff)
    /// and [`AmdTail`] from `early_base + AB_HANDOFF_OFFSET`.
    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    pub fn from_entry() -> Self {
        #[cfg(feature = "ab-rw")]
        {
            let early_base = ((Self::from_entry as *const () as usize) as u64) & !0xff_ffff;
            let handoff_addr = early_base + AB_HANDOFF_OFFSET;
            // SAFETY: RO wrote ActiveSlotHandoff at `early_base + AB_HANDOFF_OFFSET`
            // inside the reserved 16 MiB early DRAM window before jumping to RW.
            let Some(handoff) =
                (unsafe { fstart_stage::slot::ActiveSlotHandoff::read_from_addr(handoff_addr) })
            else {
                fstart_log::error!("amd-ab: missing or invalid RO handoff");
                fstart_log::flush();
                fstart_arch::x86::boot::halt();
            };
            let Some(tail) = handoff.tail::<AmdTail>() else {
                fstart_log::error!("amd-ab: invalid AMD handoff tail");
                fstart_log::flush();
                fstart_arch::x86::boot::halt();
            };
            let Some(session) = fstart_stage::slot::rw::RwSession::from_handoff(handoff) else {
                fstart_log::error!("amd-ab: invalid RW session in RO handoff");
                fstart_log::flush();
                fstart_arch::x86::boot::halt();
            };
            Self::Ab(AmdAbContext {
                session,
                handoff_addr,
                tail,
            })
        }
        #[cfg(not(feature = "ab-rw"))]
        {
            Self::Reset
        }
    }

    /// Whether this boot is a monolithic reset image.
    pub const fn is_reset(&self) -> bool {
        matches!(self, Self::Reset)
    }

    /// Physical address of RO's `_sp3_ap_route` word when booted via A/B RO.
    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    pub fn ap_route_addr(&self) -> Option<u64> {
        match self {
            Self::Reset => None,
            #[cfg(feature = "ab-rw")]
            Self::Ab(ab) => Some(ab.tail.ap_route_addr.get()),
        }
    }

    /// BSP BIST captured by the reset entry (PSP reset or RO handoff).
    #[cfg(all(feature = "stage-runtime", target_os = "none"))]
    pub fn bsp_bist(&self) -> u32 {
        match self {
            Self::Reset => {
                #[cfg(feature = "bundle")]
                {
                    fstart_arch::x86::psp_reset::bsp_bist()
                }
                #[cfg(not(feature = "bundle"))]
                {
                    0
                }
            }
            #[cfg(feature = "ab-rw")]
            Self::Ab(ab) => ab.tail.bsp_bist.get(),
        }
    }
}

/// Optional production capsule trust certificate (X.509 DER) supplied to the
/// RW stage build (`fbuild --compiler-input FSTART_CAPSULE_TRUST_CERT=cert.der`).
#[cfg(all(feature = "ab-rw", fstart_amd_capsule_trust_cert))]
pub const BUILD_CAPSULE_TRUST_CERT: Option<&[u8]> =
    Some(include_bytes!(env!("FSTART_CAPSULE_TRUST_CERT")));
#[cfg(all(feature = "ab-rw", not(fstart_amd_capsule_trust_cert)))]
pub const BUILD_CAPSULE_TRUST_CERT: Option<&[u8]> = None;

/// Select a 64-byte lower-half probe offset and expected bytes for SPI100
/// `Flash::new` address-mode verification.
#[cfg(all(any(feature = "ab-ro", feature = "ab-rw"), target_os = "none"))]
pub(crate) fn lower_half_probe(
    layout: fstart_ffs::slot_state::SlotLayout,
    rom_window_base: u64,
) -> (u32, [u8; 64]) {
    use fstart_core::services::BootMedia;
    use fstart_core::services::boot_media::MemoryMapped;
    use fstart_ffs::slot_state::Slot;

    const EFS_OFFSET: u32 = 0x02_0000;
    const LOWER_HALF_SIZE: usize = 0x100_0000;

    // SAFETY: lower 16 MiB ROM window is identity-mapped read-only flash.
    let window = unsafe { MemoryMapped::from_raw_addr(rom_window_base, LOWER_HALF_SIZE) };
    let candidates = [
        layout.extent(Slot::A).map(|e| e.offset),
        layout.extent(Slot::B).map(|e| e.offset),
        Some(EFS_OFFSET),
    ];
    let mut fallback = [0u8; 64];
    for offset in candidates.into_iter().flatten() {
        let mut buf = [0u8; 64];
        if window.read_at(offset as usize, &mut buf).is_ok() {
            if !buf.iter().all(|&b| b == 0xff) && !buf.iter().all(|&b| b == 0x00) {
                return (offset, buf);
            }
            if offset == EFS_OFFSET {
                fallback = buf;
            }
        }
    }
    (EFS_OFFSET, fallback)
}

#[cfg(feature = "host")]
pub mod host {
    extern crate std;
    use super::{AB_RW_IMAGE_OFFSET, AB_RW_IMAGE_SIZE};
    use crate::layout::{Layout, Region};
    use fstart_core::layout::RegionKind;
    use fstart_image_build::{
        amd::reset::RwLayout, elf::Expectations, layout::EncodedLayout, plan::Span,
    };
    use std::string::String;

    const fn span(r: Region) -> Span {
        Span {
            base: r.base,
            size: r.size,
        }
    }

    /// Build the [`RwLayout`] link contract for an AMD RW stage derived from
    /// its SoC's base [`Layout`].
    pub const fn rw_link_layout(base: &Layout) -> RwLayout {
        let rw_base = base.early.base + AB_RW_IMAGE_OFFSET;
        RwLayout {
            image: Span {
                base: rw_base,
                size: AB_RW_IMAGE_SIZE,
            },
            early: Span {
                base: base.early.base,
                size: AB_RW_IMAGE_OFFSET,
            },
            pages: span(base.pages()),
            data: span(base.data),
            heap: span(base.heap),
            stack: span(base.stack),
        }
    }

    pub fn rw_descriptor(base: &Layout) -> Result<EncodedLayout, String> {
        let extra: std::vec::Vec<_> = [
            Some(span(base.flash).region(RegionKind::Flash)),
            base.store
                .map(|store| span(store).region(RegionKind::FirmwareStore)),
        ]
        .into_iter()
        .flatten()
        .collect();
        rw_link_layout(base).descriptor(&extra)
    }

    pub fn rw_linker_script(base: &Layout) -> Result<String, String> {
        rw_link_layout(base).linker_script(&rw_descriptor(base)?)
    }

    pub fn rw_expectations(base: &Layout) -> Result<Expectations, String> {
        rw_link_layout(base).expectations(&rw_descriptor(base)?)
    }
}
