//! Ampere Altra (AC01), socket 0, from the hand-off of its TF-A on.
//!
//! The management processors and TF-A bring up the clocks and the DRAM. TF-A
//! then loads BL33 from a signed FIP, leaves a HOB list that describes the
//! machine at [`HOB`], arms the watchdog and enters BL33 at EL2.

#[cfg(feature = "acpi")]
pub mod acpi;
#[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
mod flash;
pub mod hob;
pub mod memory;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod mm;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod nvparam;
pub mod pcie;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod smpro;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod stage;
pub mod topology;
#[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
mod uefi;
#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
mod watchdog;

#[cfg(all(feature = "bundle-bl33", target_arch = "aarch64"))]
pub use stage::run;

use fstart_core::description::Range;
pub use fstart_driver_uart::pl011::Pl011Config;

/// The HOB list TF-A leaves for BL33.
pub const HOB: Range = Range::new(0x9000_0000, 0x8_0000);
/// Where TF-A loads BL33, up to the variable store of the vendor's BL33. The
/// stage's image, heap, stack and page tables all stay inside it.
pub const BL33: Range = Range::new(0x9200_0000, 0x74_0000);
/// UART0, the console.
pub const UART0_BASE: u64 = 0x1000_0260_0000;

/// What a board with an Altra decides.
pub trait Ac01Board {
    const NAME: &'static str;
    const CONSOLE: Pl011Config;
    /// PCI segment of each root complex, RCA0-3 then RCB0-3.
    const PCI_SEGMENTS: [u16; pcie::ROOT_COUNT];
    /// The fastest PCIe generation the board's links run at.
    const PCI_MAX_GENERATION: pcie::LinkSpeed;
}

/// Lines of the stage a boot test or a person at the console looks for.
pub mod messages {
    pub const ENTERED: &str = "BL33 entered at EL2";
    pub const HANDOFF_VALID: &str = "TF-A hand-off valid";
    pub const HALT: &str = "halting, this build has no payload";
}
