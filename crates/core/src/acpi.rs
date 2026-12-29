//! ACPI device resource and SMI types shared across crates.

use heapless::String as HString;

/// A hardware resource for ACPI `_CRS` generation.
///
/// Follows coreboot's resource model: each device can have multiple
/// MMIO regions and/or Port I/O ranges, each described separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiResource {
    /// Memory-mapped I/O region.
    ///
    /// Addresses above 4 GiB automatically use a QWordMemory descriptor;
    /// addresses below 4 GiB use a compact Memory32Fixed descriptor.
    Mmio {
        /// Physical base address of the MMIO region.
        base: u64,
        /// Region size in bytes.
        size: u64,
    },
    /// Port I/O range.
    ///
    /// Uses the ACPI I/O Port Descriptor (16-bit address space).
    Pio {
        /// Base I/O port address.
        base: u16,
        /// Number of I/O ports.
        size: u16,
    },
}

/// Electrical attributes of an ACPI extended interrupt resource.
///
/// The default preserves the generic device's level-high, exclusive IRQ.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AcpiInterruptFlags {
    pub edge_triggered: bool,
    pub active_low: bool,
    pub shared: bool,
}

/// A generic device for ACPI — multiple MMIO/PIO regions + optional interrupt.
#[derive(Debug, Clone)]
pub struct AcpiGenericDevice {
    /// ACPI namespace name (e.g., "DEV0").
    pub name: HString<8>,
    /// ACPI `_HID` value (e.g., "ACPI0007").
    pub hid: HString<16>,
    /// Hardware resources (MMIO regions, Port I/O ranges).
    pub resources: heapless::Vec<AcpiResource, 8>,
    /// Interrupt GSIV (optional).
    pub gsiv: Option<u32>,
    /// Electrical attributes of `gsiv`; ignored when no IRQ is present.
    pub interrupt_flags: AcpiInterruptFlags,
}

// ---------------------------------------------------------------------------
// x86 platform ACPI types
// ---------------------------------------------------------------------------

/// SMI command values for ACPI mode switching.
#[derive(Debug, Clone, Copy)]
pub struct AcpiSmiConfig {
    /// SMI command port, normally APM_CNT 0xb2 on PC chipsets.
    pub smi_cmd: u32,
    /// ACPI enable command value.
    pub acpi_enable: u8,
    /// ACPI disable command value.
    pub acpi_disable: u8,
}
