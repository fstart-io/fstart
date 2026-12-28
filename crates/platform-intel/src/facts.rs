//! Host-clean board facts and chipset identity shared by build and firmware.
use fstart_core::{Compression, FlashLayout};
pub use fstart_pci::{PciAddress, PciHotplugPort, PciHotplugResources};

/// Physical base addresses of the DRAM stage and firmware-store windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageWindows {
    pub postcar: u64,
    pub ramstage: u64,
    pub store: u64,
}

impl StageWindows {
    /// Default layout in 64..96 MiB for legacy platforms with small RAM
    /// ceilings. `[16 MiB, 64 MiB)` stays RAM: `INT 15h AX=E801h` only
    /// reports what is contiguous from 16 MiB.
    pub const LEGACY: Self = Self {
        postcar: 0x400_0000,
        ramstage: 0x420_0000,
        store: 0x520_0000,
    };

    /// High layout at 128 MiB so `[16 MiB, 128 MiB)` stays contiguous
    /// conventional RAM for bootloaders loading Linux bzImages at `0x1000000`.
    pub const ABOVE_128M: Self = Self {
        postcar: 0x800_0000,
        ramstage: 0x840_0000,
        store: 0x940_0000,
    };
}

/// Where FSP-T is and the cache-as-RAM it sets up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempRamFacts {
    pub base: u32,
    /// The build FSP-T's configuration layout is for.
    pub build: fstart_fsp::Identity,
    /// Base and size. The bootblock's [`IntelPlatform::CAR_BASE`] and size are
    /// its part of it.
    pub car: (u32, u32),
}

/// The Intel FSP a platform runs on, and the addresses its build was linked
/// to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FspFacts {
    /// Name of the combined image in the build's blob directory.
    pub image: &'static str,
    /// `None` where fstart sets up cache-as-RAM itself.
    pub temp_ram: Option<TempRamFacts>,
    pub memory_base: u32,
    /// The build FSP-M's configuration layout is for.
    pub memory_build: fstart_fsp::Identity,
    /// The build FSP-S's configuration layout is for.
    pub silicon_build: fstart_fsp::Identity,
}

/// A supported hardware binding, selected once in board Rust. Legacy chipset
/// markers carry an independent CPU-package parameter; integrated platforms
/// can own CPU policy directly. Both supply host and runtime associations.
pub trait IntelPlatform: 'static {
    type Config: IntelPlatformConfig + 'static;
    const NAME: &'static str;
    const CAR_BASE: u64;
    const CAR_SIZE: u64;
    /// Bootblock stack in CAR. Chipsets whose raminit keeps more on the
    /// stack (the training cache record, deep call chains) raise it.
    const BOOTBLOCK_STACK: u64 = 0x4000;
    /// The CPU loads microcode from an Intel FIT before the reset vector,
    /// instead of the bootblock's pre-CAR loader.
    const FIT: bool = false;
    /// DRAM addresses for postcar, ramstage, and the firmware store.
    const STAGE_WINDOWS: StageWindows = StageWindows::LEGACY;
    /// Whether this platform retains DRAM and locked SMRAM across a CPU-only
    /// `CF9 0x04` warm reset (`X86_CF9_INIT`) for deferred UEFI variable commits.
    const RETAINING_WARM_RESET: bool = false;
    /// Default ramstage compression when neither a board override nor the
    /// small-BIOS size rule applies.
    const RAMSTAGE_COMPRESSION: Compression = Compression::Lz4;
    const MICROCODE_SIGNATURES: &'static [&'static str];
    /// The FSP that sets up memory and silicon, if the platform uses one.
    const FSP: Option<FspFacts> = None;
}

/// The options of a northbridge and southbridge pair with the board's values,
/// for [`IntelPlatformConfig::describe_options`].
pub(crate) fn describe_chipset<N, S>(
    northbridge: &N::Config,
    southbridge: &S::Config,
    each: &mut dyn FnMut(fstart_options::Entry),
) where
    N: fstart_driver_intel::IntelNorthbridgeDriver,
    S: fstart_driver_intel::IntelSouthbridgeDriver,
{
    fstart_options::describe(N::KNOBS, &N::board_options(northbridge), each);
    fstart_options::describe(S::KNOBS, &S::board_options(southbridge), each);
}

/// Hardware population needed by both host planning and runtime bring-up.
pub trait IntelPlatformConfig {
    /// The chipset's options with the board's values: its drivers' knobs
    /// over what they start from on this configuration.
    fn describe_options(&self, each: &mut dyn FnMut(fstart_options::Entry));
    fn max_cpus(&self) -> u16;
    /// Board subsystem IDs for bus-0 functions (coreboot devicetree
    /// `subsystemid`), programmed before device init.
    fn pci_subsystem_ids(&self) -> &'static [PciSubsystemId] {
        &[]
    }
    /// The chipset's enabled EHCI debug controller, if supported. The Intel
    /// flow reserves its BAR only when `fbuild --debug ehci` selects it.
    fn ehci_debug(&self) -> Option<fstart_driver_usbdebug::Config> {
        None
    }
    /// What the board attaches to the southbridge's PCIe root ports, port
    /// `n` being 00:1c.n: the slots and onboard devices of the SMBIOS
    /// tables.
    fn pcie_attached(&self) -> &[Option<&'static fstart_core::smbios::Attached<'static>>] {
        &[]
    }
    /// The board's names of the memory slots, in the order of the chipset's
    /// inventory.
    fn memory_slots(&self) -> &'static [&'static str] {
        &[]
    }
    /// PCIe bridges declared hotplug-capable with their bus, MMIO, prefetchable
    /// MMIO, and I/O reservations.
    fn pci_hotplug_ports(&self) -> &'static [PciHotplugPort] {
        &[]
    }
}

/// Subsystem ID for one bus-0 function: vendor in the low half, device in
/// the high half, as the PCI subsystem dword stores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciSubsystemId {
    pub device: u8,
    pub function: u8,
    pub id: u32,
}

impl PciSubsystemId {
    #[must_use]
    pub const fn new(device: u8, function: u8, vendor: u16, subsystem: u16) -> Self {
        Self {
            device,
            function,
            id: (subsystem as u32) << 16 | vendor as u32,
        }
    }
}

/// The SPI flash console region (`fbuild --debug flash-console`, coreboot
/// `CONSOLE_SPI_FLASH`), after the memory cache and variable store: whole
/// 64-KiB erase blocks.
pub const FLASH_CONSOLE_SIZE: u32 = 0x40000;

/// The persistent UEFI variable store region (`"varstore"`), placed after the
/// optional memory cache at the beginning of the BIOS mapping: 256 KiB of
/// 64-KiB-aligned flash.
pub const VARSTORE_SIZE: u32 = 0x40000;

/// Size of the warm-reset-preserved CrabEFI deferred variable buffer (128 KiB),
/// placed immediately after the firmware store window so it is disjoint from
/// postcar, ramstage, the recreated store, and early memtest.
pub const DEFERRED_BUFFER_SIZE: u64 = 0x2_0000;

/// Board-owned physical flash and attached-device assets, not build policy.
#[derive(Debug, Clone, Copy)]
pub struct BoardFacts {
    pub flash: FlashLayout,
    /// Physical chip capacity, not inferred from populated partitions.
    pub flash_size: u32,
    /// Board-owned files packaged into the FFS as verified data assets.
    pub data_assets: &'static [&'static str],
    /// Reserve two 64-KiB erase banks at the beginning of the BIOS mapping.
    /// Training payloads and flash writes are owned by the shared Intel flow.
    pub memory_cache: bool,
    /// Reserve a 256-KiB mutable `"varstore"` region at the beginning of the
    /// BIOS mapping (after any memory cache) and a 128-KiB warm-reset-preserved
    /// deferred variable buffer for CrabEFI runtime variable persistence.
    pub variable_storage: bool,
    /// Build every stage for 32-bit protected mode instead of long mode, for
    /// CPUs without AMD64 (Core Duo and older). No paging, no UEFI payload.
    pub protected_mode: bool,
    /// Defer CrabEFI USB controller bring-up until an internal boot option
    /// cannot be started or the firmware boot menu is entered. Appropriate
    /// for boards with an internal non-USB keyboard (e.g. PS/2 laptops).
    pub uefi_usb_on_demand: bool,
    /// Optional ramstage compression override; when `None`, 64-bit boards
    /// with a BIOS region at most `0x18_0000` bytes use LZMA and all other
    /// boards use [`IntelPlatform::RAMSTAGE_COMPRESSION`].
    pub ramstage_compression: Option<Compression>,
}

impl BoardFacts {
    pub const fn new(flash: FlashLayout, flash_size: u32) -> Self {
        flash.validate();
        // A descriptor can cover two differently sized flash components.
        if matches!(flash, FlashLayout::X86Legacy(_)) {
            assert!(
                flash_size.is_power_of_two(),
                "legacy flash capacity must be a power of two"
            );
        }
        let layout_size = match flash {
            FlashLayout::IntelIfd(ifd) => ifd.size(),
            FlashLayout::X86Legacy(legacy) => legacy.size,
        };
        assert!(
            layout_size == flash_size,
            "layout must cover declared chip capacity"
        );
        Self {
            flash,
            flash_size,
            data_assets: &[],
            memory_cache: false,
            variable_storage: false,
            protected_mode: false,
            uefi_usb_on_demand: false,
            ramstage_compression: None,
        }
    }

    #[must_use]
    pub const fn with_memory_cache(mut self) -> Self {
        self.memory_cache = true;
        self
    }

    /// Opt in to a persistent UEFI variable store (`"varstore"`) and deferred
    /// runtime variable buffer for CrabEFI.
    #[must_use]
    pub const fn with_variable_storage(mut self) -> Self {
        self.variable_storage = true;
        self
    }

    /// Defer CrabEFI USB bring-up until needed (menu or non-internal boot).
    #[must_use]
    pub const fn with_uefi_usb_on_demand(mut self) -> Self {
        self.uefi_usb_on_demand = true;
        self
    }

    /// Offset of the `"varstore"` mutable flash region relative to the start
    /// of the BIOS mapping, if enabled.
    pub const fn varstore_offset(&self) -> Option<u32> {
        if self.variable_storage {
            Some(if self.memory_cache {
                crate::memory_cache::EXTENT_SIZE
            } else {
                0
            })
        } else {
            None
        }
    }

    /// Bytes of mutable flash (memory cache, variable store, then the flash
    /// console when the build selects it) before the read-only image at the
    /// beginning of the BIOS mapping.
    pub const fn mutable_prefix(&self, flash_console: bool) -> u32 {
        (if self.memory_cache {
            crate::memory_cache::EXTENT_SIZE
        } else {
            0
        }) + (if self.variable_storage {
            VARSTORE_SIZE
        } else {
            0
        }) + if flash_console { FLASH_CONSOLE_SIZE } else { 0 }
    }

    /// Opt in to 32-bit protected-mode stages (see [`Self::protected_mode`]).
    #[must_use]
    pub const fn with_protected_mode(mut self) -> Self {
        self.protected_mode = true;
        self
    }

    #[must_use]
    pub const fn with_data_assets(mut self, assets: &'static [&'static str]) -> Self {
        self.data_assets = assets;
        self
    }

    /// Override the ramstage compression (see [`Self::ramstage_compression`]).
    #[must_use]
    pub const fn with_ramstage_compression(mut self, compression: Compression) -> Self {
        self.ramstage_compression = Some(compression);
        self
    }

    /// Size of the BIOS region in bytes.
    #[must_use]
    pub const fn bios_size(&self) -> u32 {
        match self.flash {
            FlashLayout::IntelIfd(ifd) => match ifd.bios_region() {
                Some(region) => region.size,
                None => 0,
            },
            FlashLayout::X86Legacy(legacy) => legacy.size,
        }
    }

    /// Resolve the ramstage compression for a board on `P`: board override,
    /// then the small-BIOS rule (64-bit boards with a BIOS region of at most
    /// `0x18_0000` bytes use LZMA), then `P::RAMSTAGE_COMPRESSION`.
    #[must_use]
    pub const fn ramstage_compression<P: IntelPlatform>(&self) -> Compression {
        if let Some(compression) = self.ramstage_compression {
            return compression;
        }
        if !self.protected_mode && self.bios_size() <= 0x18_0000 {
            return Compression::Lzma;
        }
        P::RAMSTAGE_COMPRESSION
    }
}

/// Unconditional original-source binding, consumed by host and firmware alike.
pub trait IntelBoardFacts {
    type Platform: IntelPlatform;
    /// Config lives in `.rodata`, never reconstructed on the CAR stack.
    const CONFIG: &'static <Self::Platform as IntelPlatform>::Config;
    const FACTS: BoardFacts;
    /// The option sets the board offers on top of the chipset's (a
    /// ThinkPad's EC options): each the `fstart_options::OptionSet` its
    /// ramstage resolves.
    const OPTIONS: &'static [&'static dyn fstart_options::Describe] = &[];
}

/// The CMOS bytes the options keep, after the clock and its
/// century/alarm bytes; the last two hold the checksum.
pub const OPTION_WINDOW: fstart_options::cmos::Window = fstart_options::cmos::Window {
    first: 0x40,
    last: 0x7f,
};
const _: () = assert!(OPTION_WINDOW.check());
