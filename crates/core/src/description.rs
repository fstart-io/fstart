//! Machine description passed from platform init to payload launchers and table exporters.

use crate::acpi::AcpiGenericDevice;
use crate::services::memory_detect::E820Entry;
use crate::services::{Console, FramebufferInfo, UartPort};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Range {
    pub base: u64,
    pub size: u64,
}

impl Range {
    pub const fn new(base: u64, size: u64) -> Self {
        Self { base, size }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciRootInfo {
    pub segment: u16,
    /// ECAM base of bus 0 (`ecam_base + (bus << 20)`).
    pub ecam_base: u64,
    pub bus_start: u8,
    /// Inclusive.
    pub bus_end: u8,
}

impl PciRootInfo {
    #[must_use]
    pub const fn ecam_size(&self) -> u64 {
        if self.bus_end < self.bus_start {
            return 0;
        }
        (self.bus_end as u64 - self.bus_start as u64 + 1) * 1024 * 1024
    }
}

/// A platform-owned PM1 control block and its `_S5` sleep-type value.
/// An absent block is omitted, not represented by a guessed I/O port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiSleepControl {
    port: u16,
    sleep_type: u8,
}

impl AcpiSleepControl {
    #[must_use]
    pub const fn new(port: u16, sleep_type: u8) -> Self {
        assert!(port != 0 && port & 1 == 0 && sleep_type <= 7);
        Self { port, sleep_type }
    }

    pub const fn port(self) -> u16 {
        self.port
    }
    pub const fn sleep_type(self) -> u8 {
        self.sleep_type
    }
}

/// The ACPI tables the firmware built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiTables {
    /// RSDP physical address.
    pub rsdp: u64,
    /// The memory holding the tables and what they point to (the TCG event
    /// log, ...); reserved from the payload as ACPI NVS.
    pub region: Range,
    /// Optional pre-reserved `FLOG` ACPI table (`base` = SDT address, `size` =
    /// total reserved bytes including the 36-byte header) to patch with the
    /// final in-memory firmware log before OS handoff.
    pub log: Option<Range>,
}

impl AcpiTables {
    /// Tables in the 64 KiB from the RSDP's page.
    #[must_use]
    pub const fn at(rsdp: u64) -> Self {
        Self {
            rsdp,
            region: Range::new(rsdp & !0xfff, 0x10000),
            log: None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Description<'a> {
    pub memory: &'a [E820Entry],
    pub firmware: Range,
    pub reserved: &'a [Range],
    pub mmio: &'a [Range],
    pub console: Option<&'a dyn Console>,
    pub pci_roots: &'a [PciRootInfo],
    pub framebuffer: Option<FramebufferInfo>,
    pub acpi: Option<AcpiTables>,
    pub acpi_s5: &'a [AcpiSleepControl],
    pub smbios: Option<u64>,
    pub device_tree: Option<u64>,
    pub acpi_devices: &'a [AcpiGenericDevice],
    /// `(vendor, part_name)`.
    pub mainboard: (&'a str, &'a str),
    pub tables: &'a [Range],
}

impl<'a> Description<'a> {
    #[must_use]
    pub const fn new(memory: &'a [E820Entry], firmware: Range) -> Self {
        Self {
            memory,
            firmware,
            reserved: &[],
            mmio: &[],
            console: None,
            pci_roots: &[],
            framebuffer: None,
            acpi: None,
            acpi_s5: &[],
            smbios: None,
            device_tree: None,
            acpi_devices: &[],
            mainboard: ("", ""),
            tables: &[],
        }
    }

    /// The console UART, for payloads that drive it themselves and for the
    /// tables that describe it.
    #[must_use]
    pub fn uart(&self) -> Option<UartPort> {
        self.console?.uart_port()
    }

    /// The first RAM range: the RAM of single-bank Arm and RISC-V machines.
    #[must_use]
    pub fn ram(&self) -> Option<Range> {
        use crate::services::memory_detect::E820Kind;
        self.memory
            .iter()
            .find(|entry| entry.kind == E820Kind::Ram as u32)
            .map(|entry| Range::new(entry.addr, entry.size))
    }
}
