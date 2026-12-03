// SPDX-License-Identifier: MIT OR Apache-2.0
//! QEMU Q35 RO/A/B firmware update constants, policy, and RO stage.
//!
//! Two-stage x86_64 flow over an 8 MiB `pflash_cfi01` chip (QEMU's x86
//! combined firmware ceiling), enabled on `qemu-q35` via `--option ab=true`:
//!
//! 1. **RO stage (`run_q35_ab_ro`)**: XIP at top of flash (`0xffe8_0000..4 GiB`)
//!    with its own small DRAM scratch (`0x0080_0000..0x00c0_0000`). Runs
//!    [`fstart_stage::slot::ro::run`], writes [`ActiveSlotHandoff`] directly to
//!    [`Q35_AB_HANDOFF_ADDR`], loads the authenticated RW `ramstage` to fixed
//!    DRAM (`0x0100_0000`), and jumps to `_start_ram`.
//! 2. **RW ramstage (`run_q35_ab_ramstage` in `crate::stage`)**: runs the exact
//!    same `QemuQ35Mainstage` as monolithic `qemu-q35`, backed by
//!    [`fstart_stage::slot::rw::RwSession`] and [`fstart_payload::ab::boot`].

/// 8 MiB combined firmware window below 4 GiB:
/// - `system.flash1` (`0xff80_0000..0xffe8_0000`, 6.5 MiB): writable RW pflash
/// - `system.flash0` (`0xffe8_0000..0x1_0000_0000`, 1.5 MiB): QEMU-enforced `readonly=on` RO pflash
pub const Q35_AB_FLASH_BASE: u64 = 0xff80_0000;
/// 8 MiB combined firmware capacity (QEMU x86 `pc_system_flash` maximum).
pub const Q35_AB_FLASH_SIZE: u64 = 0x0080_0000;

/// 256 KiB EFI NVRAM variable store at flash offset 0.
pub const Q35_AB_NVRAM_OFFSET: u32 = 0x0000_0000;
pub const Q35_AB_NVRAM_SIZE: u32 = 0x0004_0000;

/// Two 4 KiB ping-pong `SLOT_STATE` journal sectors.
pub const Q35_AB_STATE_SECTOR_0: u32 = 0x0004_0000;
pub const Q35_AB_STATE_SECTOR_1: u32 = 0x0004_1000;

/// 3 MiB RW slot A (`Root` at slot offset 0, LZ4 `ramstage`).
pub const Q35_AB_RW_A_OFFSET: u32 = 0x0008_0000;
pub const Q35_AB_RW_A_SIZE: u32 = 0x0030_0000;

/// 3 MiB RW slot B (`Root` at slot offset 0, LZ4 `ramstage`).
pub const Q35_AB_RW_B_OFFSET: u32 = 0x0038_0000;
pub const Q35_AB_RW_B_SIZE: u32 = 0x0030_0000;

/// 1.5 MiB top-aligned XIP RO region (`0xffe8_0000..0x1_0000_0000`, `readonly=on` pflash0).
pub const Q35_AB_RO_BASE: u64 = 0xffe8_0000;
pub const Q35_AB_RO_SIZE: u64 = 0x0018_0000;

/// 6.5 MiB writable RW bank (`0xff80_0000..0xffe8_0000`, pflash1).
pub const Q35_AB_RW_SIZE: u32 = (Q35_AB_FLASH_SIZE - Q35_AB_RO_SIZE) as u32;

/// RO stage DRAM workspace (`0x0080_0000..0x00c0_0000`, disjoint from ramstage).
pub const Q35_AB_RO_RAM_BASE: u64 = 0x0080_0000;
pub const Q35_AB_RO_RAM_SIZE: u64 = 0x0040_0000;
pub const Q35_AB_RO_STACK_SIZE: u64 = 0x0004_0000;
pub const Q35_AB_RO_HEAP_SIZE: u64 = 0x0004_0000;

/// Dedicated 4 KiB DRAM handoff page between RO and RW ramstage.
pub const Q35_AB_HANDOFF_ADDR: u64 = 0x00ff_0000;

/// Fixed DRAM load address for RW `ramstage`.
pub const Q35_AB_RAMSTAGE_LOAD_ADDR: u64 = 0x0100_0000;
/// Maximum flat binary size of RW `ramstage` (code + rodata + initialized data).
pub const Q35_AB_RAMSTAGE_IMAGE_SIZE: u64 = 0x0080_0000;
/// Top of low RAM below the 16 MiB TSEG reservation (`0x3f00_0000..0x4000_0000`).
pub const Q35_AB_RAMSTAGE_RAM_END: u64 = 0x3f00_0000;
pub const Q35_AB_RAMSTAGE_STACK_SIZE: u64 = 0x0040_0000;
pub const Q35_AB_RAMSTAGE_HEAP_SIZE: u64 = 0x0020_0000;

/// Default ESRT / FMP firmware class GUID for QEMU Q35 A/B test builds:
/// `7c3a9f10-4b2e-4d8a-9c5e-1f2a3b4c5d6e`.
pub const Q35_AB_FIRMWARE_GUID: [u8; 16] = [
    0x10, 0x9f, 0x3a, 0x7c, 0x2e, 0x4b, 0x8a, 0x4d, 0x9c, 0x5e, 0x1f, 0x2a, 0x3b, 0x4c, 0x5d, 0x6e,
];

/// Production capsule trust certificate (X.509 DER) supplied to the RW stage
/// build (`fbuild --compiler-input FSTART_CAPSULE_TRUST_CERT=cert.der`).
#[cfg(all(feature = "q35-ab-ramstage", fstart_qemu_capsule_trust_cert))]
pub const BUILD_CAPSULE_TRUST_CERT: Option<&[u8]> =
    Some(include_bytes!(env!("FSTART_CAPSULE_TRUST_CERT")));
#[cfg(all(feature = "q35-ab-ramstage", not(fstart_qemu_capsule_trust_cert)))]
pub const BUILD_CAPSULE_TRUST_CERT: Option<&[u8]> = None;

/// Standard RO/A/B slot layout for QEMU Q35 (`--option ab=true`).
#[cfg(any(feature = "host", feature = "q35-ab-ro", feature = "q35-ab-ramstage"))]
pub const fn q35_ab_layout() -> fstart_ffs::slot_state::SlotLayout {
    use fstart_ffs::slot_state::{SlotExtent, SlotLayout};
    SlotLayout::RoAB {
        state_sector_0: Q35_AB_STATE_SECTOR_0,
        state_sector_1: Q35_AB_STATE_SECTOR_1,
        slot_a: SlotExtent {
            offset: Q35_AB_RW_A_OFFSET,
            size: Q35_AB_RW_A_SIZE,
        },
        slot_b: SlotExtent {
            offset: Q35_AB_RW_B_OFFSET,
            size: Q35_AB_RW_B_SIZE,
        },
    }
}

/// Unified QEMU Q35 A/B update policy shared across RO, RW, and host build plan.
#[cfg(any(feature = "host", feature = "q35-ab-ro", feature = "q35-ab-ramstage"))]
pub use fstart_ffs::slot_state::UpdatePolicy;

#[cfg(any(feature = "host", feature = "q35-ab-ro", feature = "q35-ab-ramstage"))]
pub const fn q35_ab_policy(capsule_trust_certs: &'static [&'static [u8]]) -> UpdatePolicy<'static> {
    use fstart_ffs::slot_state::{DEFAULT_ROLLBACK_NV_INDEX, TpmFloorPolicy, UpdatePolicy};
    UpdatePolicy {
        layout: q35_ab_layout(),
        firmware_guid: Q35_AB_FIRMWARE_GUID,
        lowest_supported_version: 1,
        tpm: TpmFloorPolicy::Required { provision: true },
        rollback_nv_index: DEFAULT_ROLLBACK_NV_INDEX,
        provisioned: true,
        capsule_trust_certs,
    }
}

#[cfg(all(feature = "q35-ab-ro", target_arch = "x86_64"))]
mod ro {
    use super::{
        Q35_AB_FLASH_BASE, Q35_AB_HANDOFF_ADDR, Q35_AB_RAMSTAGE_IMAGE_SIZE,
        Q35_AB_RAMSTAGE_LOAD_ADDR, Q35_AB_RAMSTAGE_RAM_END, Q35_AB_RW_SIZE,
    };
    use crate::fw_cfg::{QemuFwCfg, QemuFwCfgIoConfig};
    use crate::pflash::{Pflash, PflashReader};
    use fstart_core::ffs::trust::{TRUST_SIZE, TrustBlock};
    use fstart_core::services::memory_detect::{E820Entry, E820Kind};
    use fstart_driver_tpm::tis::{self, Tis};
    use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};
    use fstart_ffs::root::BootstrapDescriptor;
    use fstart_ffs::slot_state::UpdatePolicy;
    use fstart_stage::boot::{Measurement, MemoryPolicy, MemoryWindow};
    use fstart_stage::root::SliceBootMedia;
    use fstart_stage::slot::ro::{self, RoPolicy};

    const LABEL: &str = "qemu-q35-ab ro";

    fn e820_covers_ram(entries: &[E820Entry], start: u64, end: u64) -> bool {
        entries.iter().any(|e| {
            e.kind == E820Kind::Ram as u32
                && e.addr <= start
                && e.addr.saturating_add(e.size) >= end
        })
    }

    /// Execute the QEMU Q35 A/B RO bootblock selector and jump to RW ramstage.
    pub fn run_q35_ab_ro(policy: &UpdatePolicy<'_>, console_cfg: Ns16550Config) -> ! {
        let Ok(mut console) = Ns16550::new(console_cfg) else {
            fstart_arch::x86::boot::halt();
        };
        if console.init().is_err() {
            fstart_arch::x86::boot::halt();
        }
        // SAFETY: RO owns the console exclusively until jumping to ramstage.
        unsafe { fstart_log::init(&console) };
        fstart_log::info!("{}: entered", LABEL);

        let mut fw_cfg = QemuFwCfg::new(QemuFwCfgIoConfig::new());
        if fw_cfg.init().is_err() {
            fstart_log::error!("{}: fw_cfg init failed", LABEL);
            fstart_arch::x86::boot::halt();
        }
        let mut e820_entries = [E820Entry {
            addr: 0,
            size: 0,
            kind: 0,
        }; 32];
        let Ok(e820_count) = fw_cfg.detect_memory(&mut e820_entries) else {
            fstart_log::error!("{}: fw_cfg E820 detection failed", LABEL);
            fstart_arch::x86::boot::halt();
        };
        let e820 = &e820_entries[..e820_count];
        if !e820_covers_ram(e820, Q35_AB_HANDOFF_ADDR, Q35_AB_HANDOFF_ADDR + 4096)
            || !e820_covers_ram(e820, Q35_AB_RAMSTAGE_LOAD_ADDR, Q35_AB_RAMSTAGE_RAM_END)
        {
            fstart_log::error!(
                "{}: insufficient guest RAM (need >= 1 GiB covering handoff + ramstage)",
                LABEL
            );
            fstart_arch::x86::boot::halt();
        }

        // Read build-patched TrustBlock from RO flash via volatile byte reads.
        let mut trust_bytes = [0u8; TRUST_SIZE];
        let trust_raw = fstart_stage::fstart_trust_bytes();
        for (dst, src) in trust_bytes.iter_mut().zip(trust_raw.iter()) {
            // SAFETY: immutable build-patched static in ROM; mmio::read8 stops
            // the compiler from folding the link-time placeholder bytes.
            *dst = unsafe { fstart_core::mmio::read8(src as *const u8) };
        }
        let Some(trust) = TrustBlock::parse(&trust_bytes).filter(|t| t.key_count.get() > 0) else {
            fstart_log::error!("{}: missing or invalid TrustBlock", LABEL);
            fstart_arch::x86::boot::halt();
        };

        // SAFETY: Q35 maps writable RW pflash1 uncached at Q35_AB_FLASH_BASE..+Q35_AB_RW_SIZE.
        let mut pflash = unsafe { Pflash::new(Q35_AB_FLASH_BASE as usize, Q35_AB_RW_SIZE) };
        let pflash_reader = pflash.reader();

        // SAFETY: Q35 decodes the TIS window at 0xfed4_0000 when a TPM is attached.
        let mut tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
        let tpm = match tis.probe() {
            Some(id) if !tis.is_crb() => {
                fstart_log::info!(
                    "{}: TPM {:#x}:{:#x} rev {}",
                    LABEL,
                    id.vendor,
                    id.device,
                    id.revision,
                );
                Some(&mut tis)
            }
            _ => None,
        };

        let ro_policy = RoPolicy {
            flash_capacity: Q35_AB_RW_SIZE,
            provisioned: policy.provisioned,
            tpm: policy.tpm,
            rollback_nv_index: policy.rollback_nv_index,
            stage_role: fstart_ffs::root::BootstrapRole::Mainstage,
            stage_window: MemoryWindow {
                start: Q35_AB_RAMSTAGE_LOAD_ADDR,
                size: Q35_AB_RAMSTAGE_IMAGE_SIZE,
            },
        };
        let codec = const { fstart_stage::boot::codec(crate::compression::PAYLOAD) };
        let mut load = |slice: &SliceBootMedia<'_, PflashReader>,
                        descriptor: &BootstrapDescriptor,
                        memory: &MemoryPolicy<'_>| {
            // SAFETY: the memory policy covers exclusively the ramstage image
            // window (0x0100_0000..0x0180_0000), verified against QEMU's E820
            // RAM map and disjoint from RO's RAM, the handoff page, and pflash.
            unsafe {
                fstart_stage::boot::load_bootstrap(
                    slice,
                    descriptor,
                    memory,
                    codec,
                    &Measurement::NONE,
                )
            }
        };
        let Ok(boot) = ro::run(
            LABEL,
            policy.layout,
            &trust,
            &ro_policy,
            &mut pflash,
            &pflash_reader,
            tpm,
            &mut load,
        ) else {
            fstart_arch::x86::boot::halt();
        };

        let handoff = boot.handoff(policy.layout, trust_bytes, 0);
        // SAFETY: Q35_AB_HANDOFF_ADDR is a dedicated 4 KiB DRAM page verified
        // against QEMU's E820 RAM map and disjoint from RO and ramstage.
        unsafe { handoff.write_to_addr(Q35_AB_HANDOFF_ADDR) };

        fstart_log::info!(
            "{}: jumping to ramstage at {:#x} (slot size {} bytes)",
            LABEL,
            boot.stage.entry(),
            boot.extent.size,
        );
        fstart_arch::x86::boot::jump_to(boot.stage.entry())
    }
}

#[cfg(all(feature = "q35-ab-ro", target_arch = "x86_64"))]
pub use ro::run_q35_ab_ro;
