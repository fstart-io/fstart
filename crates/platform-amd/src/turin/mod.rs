// SPDX-License-Identifier: MIT OR Apache-2.0
//! AMD Turin (EPYC 9005, Family 1Ah) in the SP5 socket: the Breithorn I/O
//! die (`brh`) with Zen 5 CCDs on the shared boot flow ([`crate::flow`]).
//!
//! Uses DF4 (`df::brh` + `df::v4`), two-bank NBIO (`nbio::brh`), MPIO
//! (`dxio::brh` + `dxio::mpio`), Brh SMU (`smu::brh`), Songshan/Kunlun FCH
//! (`fch::songshan`), and Zen 5 MP (`ccx::brh`).
//!
//! Turin uses either the board's paired SP5 flash placement
//! ([`crate::board::Board::SP5_HALVES`]) or [`SINGLE_HALF`] for a
//! standalone 16 MiB lower-half image.

#[cfg(all(feature = "bundle", target_os = "none"))]
mod init;
#[cfg(any(test, all(feature = "bundle", target_os = "none")))]
mod numa;
#[cfg(all(feature = "bundle", target_os = "none"))]
mod pcie;
#[cfg(all(feature = "bundle", target_os = "none"))]
mod tables;

#[cfg(all(feature = "bundle", target_os = "none"))]
pub use init::Hw;

use core::marker::PhantomData;

use fstart_driver_amd::{ccx, fch::gpio::Perst};

/// The SP5 package type (CPUID Fn8000_0001_EBX\[31:28\]).
pub const PACKAGE_SP5: u8 = 4;

/// A Turin part: Family 1Ah models 00h–1Fh (the Breithorn I/O die with
/// Zen 5 or Zen 5c CCDs), CPUID(1).EAX `signature`, in the SP5 package
/// (CPUID Fn8000_0001_EBX\[31:28\] `package`).
pub const fn is_turin(signature: u32, package: u8) -> bool {
    let family = ((signature >> 8) & 0xf) + ((signature >> 20) & 0xff);
    let model = ((signature >> 12) & 0xf0) | ((signature >> 4) & 0xf);
    family == 0x1a && model <= 0x1f && package == PACKAGE_SP5
}

/// The ECAM the ABL sets up above 4 GiB by default (256 buses, segment 0).
/// Boards whose APCB places `MMIO_CFG_BASE` elsewhere (such as `0xe000_0000`)
/// keep that aligned live decode instead.
pub const ECAM_BASE: u64 = 0x3ffb_0000_0000;
pub const ECAM_BUSES: u16 = 256;

/// The lower-16 MiB layout of a standalone Turin image (one PSP half,
/// mapped by ROM2 at `0xff00_0000`).
pub const SINGLE_HALF: crate::sp5::Half = {
    use crate::{
        board::SocId,
        layout::{Layout, Region},
        sp5::Half,
    };
    const EARLY: u64 = 0x7500_0000;
    const END: u64 = 0x7600_0000;
    const APOB: u64 = 0x75bc_0000;
    const RESET: u64 = 0x75cc_0000;
    let layout = Layout {
        early: Region::new(EARLY, END - EARLY),
        page_tables: EARLY,
        pdpts: 128,
        data: Region::new(0x7510_0000, 0x30_0000),
        heap: Region::new(0x7540_0000, 0x60_0000),
        stack: Region::new(0x75a0_0000, 0x10_0000),
        store: None,
        slots: Some(crate::sp5::SLOT_RAM),
        image: Region::new(RESET, END - RESET),
        flash: Region::new(0xff00_0000, 0x100_0000),
        ffs: Some(Region::new(0xff80_0000, 0x4a_0000)),
    }
    .check();
    assert!(layout.stack.end() <= APOB && APOB < RESET);
    Half {
        soc: SocId::Turin,
        offset: 0,
        layout,
        apob: Region::new(APOB, RESET - APOB),
    }
};

/// TSEG: 256 MiB, as the vendors' SMM Access2 reserves it.
pub const TSEG_SIZE: u32 = 256 << 20;

/// The most threads of a 1P or 2P Turin system (up to 2 sockets × twelve 16-core CCDs, SMT).
pub const MAX_THREADS: usize = 768;

/// What the Turin flow takes as a type. Its one implementation is
/// [`Parts`]; being generic, the flow's code (and its strings) is linked
/// into the image of a board that runs it only (docs/amd-structure.md).
pub trait Variant: Send + Sync + 'static {
    /// The log prefix.
    const NAME: &'static str;
    /// CPUID(1).EAX of its models, stepping masked off.
    const SIGNATURES: &'static [u32];
    /// The SMBIOS socket designation.
    const SOCKET: &'static str;
}

/// The Turin parts in SP5.
pub enum Parts {}

impl Variant for Parts {
    const NAME: &'static str = "turin";
    /// Models 02h (Zen 5) and 11h (Zen 5c), the steppings of the vendors'
    /// patches.
    const SIGNATURES: &'static [u32] = &[0x00b0_0f20, 0x00b1_0f10];
    const SOCKET: &'static str = "SP5 Socket0";
}

/// A SoC of the Breithorn I/O die.
pub struct Brh<V>(PhantomData<V>);

/// The Turin SoC.
pub type Turin = Brh<Parts>;

impl<V: Variant> ccx::microcode::Family for Brh<V> {
    const SIGNATURES: &'static [u32] = V::SIGNATURES;
    /// A paired SP5 FFS holds the patches of both SoCs.
    const MAX_PATCHES: usize = 8;
}

/// A board's configuration of Turin.
#[derive(Clone)]
pub struct Config {
    /// PCIe slot resets, released between MPIO PERST and training.
    pub perst: &'static [Perst],
    /// PCIe strap instances with links already trained by the ABL.
    pub early_cores: &'static [u8],
    /// Fixed PCIe ports on socket 1 (`2P` systems). Empty leaves socket 1
    /// untrained and hides its inactive root-port bridges.
    pub peer_ports: &'static [fstart_driver_amd::dxio::mpio::session::Config<'static>],
    /// Optional per-root-bridge I/O sizes keyed by `(socket, df_ios_index, size)`
    /// (excluding the primary's legacy `0..0x1000`). Works across both 1P and 2P
    /// topologies; empty uses the equal split.
    pub io_sizes: &'static [(u8, u8, u32)],
    /// The Kunlun xHCI controllers the board's APCB enables: the flow
    /// completes their retained bring-up.
    pub usb: [bool; 2],
    /// Request reset on a sync flood. `false` leaves the SMU default.
    pub reset_on_sync_flood: bool,
    /// Forward sync-flood events to APML (`SMC_MSG_SetSyncFloodToApml`, 0x42).
    pub sync_flood_to_apml: bool,
    /// The largest DIMM a slot takes, MiB.
    pub max_dimm_mib: u32,
    /// Publish the PSP's ACPI EINJ service.
    pub einj: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn turin_is_family_1ah_models_0_to_1f_in_sp5() {
        use super::is_turin;
        assert!(is_turin(0x00b0_0f21, 4));
        assert!(is_turin(0x00b1_0f10, 4));
        // Genoa, Bergamo/Siena, a later Family 1Ah model, another package.
        assert!(!is_turin(0x00a1_0f12, 4));
        assert!(!is_turin(0x00aa_0f02, 4));
        assert!(!is_turin(0x00b2_0f00, 4));
        assert!(!is_turin(0x00b0_0f21, 7));
    }
}
