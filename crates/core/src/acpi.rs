//! ACPI device resource and SMI types shared across crates.

use heapless::String as HString;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiResource {
    Mmio { base: u64, size: u64 },
    Pio { base: u16, size: u16 },
}

/// Default is level-high, exclusive IRQ.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AcpiInterruptFlags {
    pub edge_triggered: bool,
    pub active_low: bool,
    pub shared: bool,
}

#[derive(Debug, Clone)]
pub struct AcpiGenericDevice {
    pub name: HString<8>,
    pub hid: HString<16>,
    pub resources: heapless::Vec<AcpiResource, 8>,
    pub gsiv: Option<u32>,
    pub interrupt_flags: AcpiInterruptFlags,
}

#[derive(Debug, Clone, Copy)]
pub struct AcpiSmiConfig {
    /// Normally APM_CNT `0xb2`.
    pub smi_cmd: u32,
    pub acpi_enable: u8,
    pub acpi_disable: u8,
}
