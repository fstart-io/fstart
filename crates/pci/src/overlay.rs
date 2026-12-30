//! Tock-registers overlays for standard PCI configuration headers.
//!
//! These overlays are intentionally conservative. Discovery, BAR sizing,
//! capability traversal, write-1-to-clear status handling, and exact-write
//! errata sequences should continue to use raw config access helpers.

use fstart_core::mmio::MmioBus;
use tock_registers::{Read, Write, register_map};

use crate::config::{
    PCI_BRIDGE_CONTROL_BITS, PCI_BRIDGE_MEMORY_BOUND, PCI_COMMAND_BITS, PCI_STATUS_BITS,
};

register_map! {
    #![bus(MmioBus)]
    /// Type 0 PCI configuration header. Device-specific registers follow it as
    /// `0x00 => header: type0_header, 0x40 => ...`.
    ///
    /// Do not use read-modify-write on `status_raw` (W1C) or to size BARs.
    pub type0_header {
        0x00 => vendor_id: u16 { Read },
        0x02 => device_id: u16 { Read },
        0x04 => command: PCI_COMMAND_BITS::Register { Read, Write },
        0x06 => status_raw: PCI_STATUS_BITS::Register { Read, Write },
        0x08 => revision_id: u8 { Read },
        0x09 => prog_if: u8 { Read },
        0x0a => subclass: u8 { Read },
        0x0b => class_code: u8 { Read },
        0x0c => cache_line_size: u8 { Read, Write },
        0x0d => latency_timer: u8 { Read, Write },
        0x0e => header_type: u8 { Read },
        0x0f => bist: u8 { Read, Write },
        0x10 => bar: [u32; 6] { Read, Write },
        0x28 => cardbus_cis_pointer: u32 { Read },
        0x2c => subsystem_vendor_id: u16 { Read },
        0x2e => subsystem_id: u16 { Read },
        0x30 => expansion_rom_base_raw: u32 { Read, Write },
        0x34 => capabilities_ptr: u8 { Read },
        0x35 => _,
        0x3c => interrupt_line: u8 { Read, Write },
        0x3d => interrupt_pin: u8 { Read },
        0x3e => min_grant: u8 { Read },
        0x3f => max_latency: u8 { Read },
    },
    /// Type 1 (PCI-to-PCI bridge) configuration header.
    pub type1_header {
        0x00 => vendor_id: u16 { Read },
        0x02 => device_id: u16 { Read },
        0x04 => command: PCI_COMMAND_BITS::Register { Read, Write },
        0x06 => status_raw: PCI_STATUS_BITS::Register { Read, Write },
        0x08 => revision_id: u8 { Read },
        0x09 => prog_if: u8 { Read },
        0x0a => subclass: u8 { Read },
        0x0b => class_code: u8 { Read },
        0x0c => cache_line_size: u8 { Read, Write },
        0x0d => latency_timer: u8 { Read, Write },
        0x0e => header_type: u8 { Read },
        0x0f => bist: u8 { Read, Write },
        0x10 => bar: [u32; 2] { Read, Write },
        0x18 => primary_bus: u8 { Read, Write },
        0x19 => secondary_bus: u8 { Read, Write },
        0x1a => subordinate_bus: u8 { Read, Write },
        0x1b => secondary_latency_timer: u8 { Read, Write },
        0x1c => io_base: u8 { Read, Write },
        0x1d => io_limit: u8 { Read, Write },
        0x1e => secondary_status_raw: PCI_STATUS_BITS::Register { Read, Write },
        0x20 => memory_base: PCI_BRIDGE_MEMORY_BOUND::Register { Read, Write },
        0x22 => memory_limit: PCI_BRIDGE_MEMORY_BOUND::Register { Read, Write },
        0x24 => prefetchable_memory_base: u16 { Read, Write },
        0x26 => prefetchable_memory_limit: u16 { Read, Write },
        0x28 => prefetchable_base_upper32: u32 { Read, Write },
        0x2c => prefetchable_limit_upper32: u32 { Read, Write },
        0x30 => io_base_upper16: u16 { Read, Write },
        0x32 => io_limit_upper16: u16 { Read, Write },
        0x34 => capabilities_ptr: u8 { Read },
        0x35 => _,
        0x38 => expansion_rom_base_raw: u32 { Read, Write },
        0x3c => interrupt_line: u8 { Read, Write },
        0x3d => interrupt_pin: u8 { Read },
        0x3e => bridge_control: PCI_BRIDGE_CONTROL_BITS::Register { Read, Write },
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use type1_header::Interface as _;

    #[test]
    fn memory_limit_extension_preserves_base_reserved_bits_and_neighbors() {
        #[repr(C, align(4))]
        struct Image([u8; 64]);
        let mut image = Image([0; 64]);
        image.0[6..8].copy_from_slice(&0xa55au16.to_le_bytes());
        // SAFETY: 64 aligned bytes, written only through the registers below.
        let registers = unsafe {
            type1_header::Real::new(MmioBus::new(core::ptr::NonNull::from(&mut image).cast()))
        };
        registers.memory_base().set(0xb001);
        registers.memory_limit().set(0xb00a);
        registers.prefetchable_memory_base().set(0x1234);
        registers
            .memory_limit()
            .modify(PCI_BRIDGE_MEMORY_BOUND::ADDRESS.val(0xb0f));
        assert_eq!(registers.memory_base().get(), 0xb001);
        assert_eq!(registers.memory_limit().get(), 0xb0fa);
        assert_eq!(registers.prefetchable_memory_base().get(), 0x1234);
        assert_eq!(registers.status_raw().get(), 0xa55a);
    }
}
