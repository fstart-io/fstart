//! What the firmware found and set up, in one place.
//!
//! The platform phases fill a [`Description`]; the payload launchers and the
//! table exporters (the e820 map and zero page, coreboot tables, the device
//! tree, the UEFI configuration) read it instead of asking the platform for
//! the same facts through one interface per payload.

use crate::acpi::AcpiGenericDevice;
use crate::services::memory_detect::E820Entry;
use crate::services::{Console, FramebufferInfo, UartPort};

/// A physical address range.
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

/// Fixed identity and config-space topology of one PCI root bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciRootInfo {
    /// PCI segment / domain number.
    pub segment: u16,
    /// ECAM base address of the segment (bus 0), as in the MCFG: the root's
    /// buses are at `ecam_base + (bus << 20)`.
    pub ecam_base: u64,
    /// First bus number owned by this root bridge.
    pub bus_start: u8,
    /// Last bus number owned by this root bridge (inclusive).
    pub bus_end: u8,
}

impl PciRootInfo {
    /// ECAM region size derived from the inclusive bus range.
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

/// A reset of the machine a payload asks for (UEFI `ResetSystem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetRequest {
    /// Everything reset, power-good signals included where the platform
    /// can (`EfiResetCold`).
    Cold,
    /// The processors and the chipset reset, power kept (`EfiResetWarm`).
    Warm,
}

/// How the payload's run-time services (after the OS took the machine)
/// reset it: register-level, as they run without the firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuntimeReset {
    /// CF9h 06h for both (x86).
    Cf9,
    /// An AMD FCH, whose ACPI-MMIO block at `acpi_mmio` says which reset
    /// CF9h 06h makes: PMx10 ToggleAllPwrGood set for a cold one, clear
    /// (and the full-reset status cleared) for a warm one.
    AmdFch { acpi_mmio: u64 },
}

/// A platform's own resets, when they are not the architecture's.
#[derive(Debug, Clone, Copy)]
pub struct SystemReset {
    /// While the payload runs on the firmware's code (boot services).
    pub reset: fn(ResetRequest) -> !,
    /// What the payload's run-time services do.
    pub runtime: RuntimeReset,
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

/// The firmware's view of the machine at payload handoff.
#[derive(Clone, Copy)]
pub struct Description<'a> {
    /// The memory map after every firmware reservation.
    pub memory: &'a [E820Entry],
    /// The mounted firmware image the payload is loaded from; kept out of
    /// payload allocations.
    pub firmware: Range,
    /// More ranges the payload must not allocate (flash, firmware copies).
    pub reserved: &'a [Range],
    /// Device MMIO the payload maps (UEFI on platforms without ACPI).
    pub mmio: &'a [Range],
    /// The firmware console, for payloads that keep using it.
    pub console: Option<&'a dyn Console>,
    /// The console UART, for tables (coreboot, device tree, SPCR).
    pub uart: Option<UartPort>,
    pub pci_root: Option<PciRootInfo>,
    /// Every PCI segment's ECAM when there are several (the first is
    /// [`Self::pci_root`]'s); empty for a single segment.
    pub pci_segments: &'a [PciRootInfo],
    pub framebuffer: Option<FramebufferInfo>,
    pub acpi: Option<AcpiTables>,
    /// Legacy ACPI shutdown controls, matching this platform's FADT and `_S5`.
    pub acpi_s5: &'a [AcpiSleepControl],
    /// SMBIOS entry point physical address.
    pub smbios: Option<u64>,
    /// The device tree the platform got (from QEMU, the boot ROM or the FFS).
    pub device_tree: Option<u64>,
    /// Enabled fixed-address devices, matching the platform's ACPI tables.
    pub acpi_devices: &'a [AcpiGenericDevice],
    /// Mainboard vendor and part name.
    pub mainboard: (&'a str, &'a str),
    /// Firmware tables payloads scan (ACPI, SMBIOS, ...), reported to
    /// coreboot payloads as table memory.
    pub tables: &'a [Range],
    /// The platform's resets for a payload's reset service (UEFI
    /// `ResetSystem`); `None`, the payload's own (x86: CF9h).
    pub reset: Option<SystemReset>,
}

impl<'a> Description<'a> {
    /// A description of `memory` with the payload loaded from `firmware`;
    /// the platform sets the rest it knows.
    #[must_use]
    pub const fn new(memory: &'a [E820Entry], firmware: Range) -> Self {
        Self {
            memory,
            firmware,
            reserved: &[],
            mmio: &[],
            console: None,
            uart: None,
            pci_root: None,
            pci_segments: &[],
            framebuffer: None,
            acpi: None,
            acpi_s5: &[],
            smbios: None,
            device_tree: None,
            acpi_devices: &[],
            mainboard: ("", ""),
            tables: &[],
            reset: None,
        }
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
