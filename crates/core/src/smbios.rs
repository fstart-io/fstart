//! SMBIOS hardware description types shared across crates.
//!
//! The table generation lives in `fstart-acpi::smbios`.

use zerocopy::{Immutable, IntoBytes, KnownLayout, TryFromBytes};

/// Physical system-slot description (SMBIOS Type 9), independent of chipset
/// and of whether a card happened to be present during boot.
///
/// Numeric fields use SMBIOS encodings, not PCI encodings. In particular,
/// `data_bus_width = 0x08` means x1, not eight bits. PCI association and
/// occupancy are runtime facts, not part of this physical description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemSlot<'a> {
    pub designation: &'a str,
    pub slot_type: u8,
    pub data_bus_width: u8,
    pub length: u8,
    pub id: u16,
    /// SMBIOS slot characteristics bytes 1 and 2 (voltage, PME, hot-plug, ...).
    pub characteristics: [u8; 2],
}

impl<'a> SystemSlot<'a> {
    /// An otherwise unknown physical slot; platforms can fill in known facts.
    pub const fn new(designation: &'a str) -> Self {
        Self {
            designation,
            slot_type: 0x02,
            data_bus_width: 0x02,
            length: 0x02,
            id: 0,
            characteristics: [1, 0],
        }
    }
    /// The lanes of [`Self::data_bus_width`]'s serial widths (DSP0134
    /// Table 46: 08h x1 to 0Eh x32), 0 for the others.
    pub const fn lanes(&self) -> u8 {
        match self.data_bus_width {
            0x08 => 1,
            0x09 => 2,
            0x0a => 4,
            0x0b => 8,
            0x0c => 12,
            0x0d => 16,
            0x0e => 32,
            _ => 0,
        }
    }
}

/// What a board attaches to a PCIe port: the fact a port's existing
/// description (a DXIO engine, a root port of the chipset) carries for the
/// tables that describe the board. The platform knows the port's bridge
/// and lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attached<'a> {
    /// A physical slot, a connector a card or a cable goes into (SMBIOS
    /// Type 9): PCIe, M.2 and Mini PCIe sockets, U.2, OCP. Several ports
    /// with the same slot are its links when it is split (bifurcated).
    Slot(SystemSlot<'a>),
    /// A device soldered to the board (SMBIOS Type 41).
    Onboard(OnboardDevice<'a>),
}

/// A device soldered to the board, as SMBIOS Type 41 names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardDevice<'a> {
    /// The board's reference designation, e.g. its silkscreen label.
    pub designation: &'a str,
    pub kind: OnboardType,
}

/// SMBIOS onboard device types (DSP0134 7.42.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OnboardType {
    Other = 0x01,
    Unknown = 0x02,
    Video = 0x03,
    ScsiController = 0x04,
    Ethernet = 0x05,
    TokenRing = 0x06,
    Sound = 0x07,
    PataController = 0x08,
    SataController = 0x09,
    SasController = 0x0a,
    WirelessLan = 0x0b,
    Bluetooth = 0x0c,
    Wwan = 0x0d,
    Emmc = 0x0e,
    NvmeController = 0x0f,
    UfsController = 0x10,
}

/// Boot-time slot usage (SMBIOS Type 9). A present root port alone does not
/// mean that its physical slot is occupied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotUsage {
    Other = 0x01,
    Unknown = 0x02,
    Available = 0x03,
    InUse = 0x04,
    Unavailable = 0x05,
}

/// System enclosure or chassis type, the byte of SMBIOS Type 3 and of an IPMI
/// FRU chassis area (DSP0134 7.4.1).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, TryFromBytes, IntoBytes, Immutable, KnownLayout,
)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
#[repr(u8)]
pub enum ChassisType {
    Other = 0x01,
    #[default]
    Unknown = 0x02,
    Desktop = 0x03,
    LowProfileDesktop = 0x04,
    PizzaBox = 0x05,
    MiniTower = 0x06,
    Tower = 0x07,
    Portable = 0x08,
    Laptop = 0x09,
    Notebook = 0x0a,
    HandHeld = 0x0b,
    DockingStation = 0x0c,
    AllInOne = 0x0d,
    SubNotebook = 0x0e,
    SpaceSaving = 0x0f,
    LunchBox = 0x10,
    MainServerChassis = 0x11,
    ExpansionChassis = 0x12,
    SubChassis = 0x13,
    BusExpansionChassis = 0x14,
    PeripheralChassis = 0x15,
    RaidChassis = 0x16,
    RackMount = 0x17,
    SealedCasePc = 0x18,
    MultiSystemChassis = 0x19,
    CompactPci = 0x1a,
    AdvancedTca = 0x1b,
    Blade = 0x1c,
    BladeEnclosure = 0x1d,
    Tablet = 0x1e,
    Convertible = 0x1f,
    Detachable = 0x20,
    IotGateway = 0x21,
    EmbeddedPc = 0x22,
    MiniPc = 0x23,
    StickPc = 0x24,
}

/// Cache associativity for SMBIOS Type 7.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "host", derive(serde::Serialize, serde::Deserialize))]
pub enum CacheAssociativity {
    /// Unknown associativity.
    #[default]
    Unknown,
    /// Direct mapped.
    DirectMapped,
    /// 2-way set-associative.
    Way2,
    /// 4-way set-associative.
    Way4,
    /// 8-way set-associative.
    Way8,
    /// 16-way set-associative.
    Way16,
    Way12,
    Way20,
    Way24,
    Way32,
    Way48,
    Way64,
    /// Fully associative.
    FullyAssociative,
}

impl CacheAssociativity {
    /// Deterministic CPUID geometry to the SMBIOS enumeration.
    pub const fn from_ways(ways: u16, fully_associative: bool) -> Self {
        if fully_associative {
            return Self::FullyAssociative;
        }
        match ways {
            1 => Self::DirectMapped,
            2 => Self::Way2,
            4 => Self::Way4,
            8 => Self::Way8,
            12 => Self::Way12,
            16 => Self::Way16,
            20 => Self::Way20,
            24 => Self::Way24,
            32 => Self::Way32,
            48 => Self::Way48,
            64 => Self::Way64,
            _ => Self::Unknown,
        }
    }
    /// Convert to the SMBIOS Type 7 associativity byte value.
    pub fn to_smbios_byte(self) -> u8 {
        match self {
            Self::Unknown => 0x02,
            Self::DirectMapped => 0x03,
            Self::Way2 => 0x04,
            Self::Way4 => 0x05,
            Self::Way8 => 0x07,
            Self::Way16 => 0x08,
            Self::Way12 => 0x09,
            Self::Way24 => 0x0a,
            Self::Way32 => 0x0b,
            Self::Way48 => 0x0c,
            Self::Way64 => 0x0d,
            Self::Way20 => 0x0e,
            Self::FullyAssociative => 0x06,
        }
    }
}
