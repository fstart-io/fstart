//! Host-clean board facts and chipset identity shared by build and firmware.
use fstart_core::FlashLayout;
pub use fstart_pci::{PciAddress, PciHotplugPort, PciHotplugResources};

/// Physical base addresses of the DRAM stage and firmware-store windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageWindows {
    pub postcar: u64,
    pub ramstage: u64,
    pub store: u64,
}

impl StageWindows {
    /// Default layout below 96 MiB for legacy platforms with small RAM ceilings.
    pub const LEGACY: Self = Self {
        postcar: 0x100_0000,
        ramstage: 0x400_0000,
        store: 0x500_0000,
    };

    /// High layout at 128 MiB so `[16 MiB, 128 MiB)` stays contiguous
    /// conventional RAM for bootloaders loading Linux bzImages at `0x1000000`.
    pub const ABOVE_128M: Self = Self {
        postcar: 0x800_0000,
        ramstage: 0x840_0000,
        store: 0x940_0000,
    };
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
    const BOOTBLOCK_STACK: u64 = 0x2000;
    /// The CPU loads microcode from an Intel FIT before the reset vector,
    /// instead of the bootblock's pre-CAR loader.
    const FIT: bool = false;
    /// DRAM addresses for postcar, ramstage, and the firmware store.
    const STAGE_WINDOWS: StageWindows = StageWindows::LEGACY;
    /// Whether this platform retains DRAM and locked SMRAM across a CPU-only
    /// `CF9 0x04` warm reset (`X86_CF9_INIT`) for deferred UEFI variable commits.
    const RETAINING_WARM_RESET: bool = false;
    /// Fixed 2 MiB-aligned virtual address window (strictly above 4 GiB,
    /// within +/-2 GiB of `CAR_BASE` for small-model PIC) at which Intel XIP
    /// A/B `romstage` is linked and aliased by `ro`. Placing it at 4 GiB
    /// guarantees zero overlap with 16 MiB+ SPI, CAR, PCIe ECAM, LAPIC/IOAPIC,
    /// HPET, or any 32-bit BAR, and automatically unmaps it when `postcar`
    /// restores `ro_cr3`.
    const XIP_ALIAS_VADDR: u64 = 0x1_0000_0000;
    const MICROCODE_SIGNATURES: &'static [&'static str];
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

/// Host-clean Intel XIP RO/A/B layout and policy, shared between host build
/// planning and firmware (`ro`, `romstage`, `ramstage`). All flash offsets are
/// relative to the start of the BIOS region (`firmware.base` in CPU MMIO).
#[derive(Debug, Clone, Copy)]
pub struct AbConfig {
    /// Size of the top-aligned immutable RO bank (`firmware.size - ro_size` to
    /// `firmware.size`), must be a multiple of 4 KiB.
    pub ro_size: u32,
    /// First 4 KiB ping-pong `SLOT_STATE` journal sector (BIOS-relative).
    pub state_sector_0: u32,
    /// Second 4 KiB ping-pong `SLOT_STATE` journal sector (BIOS-relative).
    pub state_sector_1: u32,
    /// RW slot A offset (BIOS-relative, 4 KiB aligned).
    pub slot_a_offset: u32,
    /// RW slot A size in bytes (4 KiB aligned).
    pub slot_a_size: u32,
    /// RW slot B offset (BIOS-relative, 4 KiB aligned).
    pub slot_b_offset: u32,
    /// RW slot B size in bytes (must equal `slot_a_size`).
    pub slot_b_size: u32,
    /// Optional EFI NVRAM / settings store `(bios_offset, size)`.
    pub nvram: Option<(u32, u32)>,
    /// ESRT / FMP firmware class GUID.
    pub firmware_guid: [u8; 16],
    /// Minimum security version enforced for capsules / ESRT.
    pub lowest_supported_version: u32,
    /// Require an initialized `SLOT_STATE` journal in RO (fail closed on blank).
    pub provisioned: bool,
    /// Require a hardware TPM 2.0 in RO (false on boards without a TPM, e.g. MinnowMax).
    pub require_tpm: bool,
    /// Fault-injection hook for automated rollback testing (resets before trial confirm).
    pub fail_trial_before_confirm: bool,
}

/// Default immutable RO bank size for Intel XIP A/B boards (192 KiB).
pub const DEFAULT_AB_RO_SIZE: u32 = 0x03_0000;

/// Erase-block alignment (64 KiB) used by [`AbConfig::auto`] for `SLOT_STATE`
/// isolation and RW slot boundaries.
const AB_AUTO_ALIGN: u32 = 0x01_0000;

impl AbConfig {
    /// Compute a standard Intel XIP RO/A/B layout automatically from the
    /// available BIOS region size:
    ///
    /// - `[0x00_0000 .. 0x00_2000)`: `SLOT_STATE` ping-pong journal sectors
    ///   (isolated in the first 64 KiB erase block)
    /// - `[0x01_0000 .. 0x01_0000 + slot_size)`: `RW_A` (64 KiB aligned)
    /// - `[0x01_0000 + slot_size .. 0x01_0000 + 2 * slot_size)`: `RW_B`
    /// - `[bios_size - ro_size .. bios_size)`: immutable top-aligned `RO`
    pub const fn auto(bios_size: u32, firmware_guid: [u8; 16]) -> Self {
        Self::auto_with_sizes(bios_size, DEFAULT_AB_RO_SIZE, 0, firmware_guid)
    }

    const fn auto_with_sizes(
        bios_size: u32,
        ro_size: u32,
        nvram_size: u32,
        firmware_guid: [u8; 16],
    ) -> Self {
        assert!(
            ro_size >= 0x1000 && ro_size.is_multiple_of(0x1000),
            "RO size must be a non-zero multiple of 4 KiB"
        );
        assert!(
            nvram_size.is_multiple_of(0x1000),
            "NVRAM size must be a multiple of 4 KiB"
        );
        let state_sector_0 = 0x00_0000;
        let state_sector_1 = 0x00_1000;
        let slots_start = AB_AUTO_ALIGN;
        let reserved_top = ro_size + nvram_size;
        assert!(
            bios_size > slots_start + reserved_top,
            "BIOS region too small for Intel XIP A/B layout"
        );
        let ro_offset = bios_size - ro_size;
        let nvram = if nvram_size > 0 {
            Some((ro_offset - nvram_size, nvram_size))
        } else {
            None
        };
        let available = ro_offset - nvram_size - slots_start;
        let slot_size = (available / 2) & !(AB_AUTO_ALIGN - 1);
        assert!(
            slot_size >= AB_AUTO_ALIGN,
            "BIOS region leaves less than 64 KiB per RW slot"
        );
        Self {
            ro_size,
            state_sector_0,
            state_sector_1,
            slot_a_offset: slots_start,
            slot_a_size: slot_size,
            slot_b_offset: slots_start + slot_size,
            slot_b_size: slot_size,
            nvram,
            firmware_guid,
            lowest_supported_version: 1,
            provisioned: true,
            require_tpm: false,
            fail_trial_before_confirm: false,
        }
    }

    /// Recompute the automatic layout with a custom immutable RO bank size.
    #[must_use]
    pub const fn with_ro_size(self, bios_size: u32, ro_size: u32) -> Self {
        let nvram_size = match self.nvram {
            Some((_, sz)) => sz,
            None => 0,
        };
        let mut next = Self::auto_with_sizes(bios_size, ro_size, nvram_size, self.firmware_guid);
        next.lowest_supported_version = self.lowest_supported_version;
        next.provisioned = self.provisioned;
        next.require_tpm = self.require_tpm;
        next.fail_trial_before_confirm = self.fail_trial_before_confirm;
        next
    }

    /// Recompute the automatic layout reserving `nvram_size` bytes immediately
    /// below the immutable RO bank.
    #[must_use]
    pub const fn with_nvram_size(self, bios_size: u32, nvram_size: u32) -> Self {
        let mut next =
            Self::auto_with_sizes(bios_size, self.ro_size, nvram_size, self.firmware_guid);
        next.lowest_supported_version = self.lowest_supported_version;
        next.provisioned = self.provisioned;
        next.require_tpm = self.require_tpm;
        next.fail_trial_before_confirm = self.fail_trial_before_confirm;
        next
    }

    #[must_use]
    pub const fn with_lowest_supported_version(mut self, version: u32) -> Self {
        self.lowest_supported_version = version;
        self
    }

    #[must_use]
    pub const fn with_provisioned(mut self, provisioned: bool) -> Self {
        self.provisioned = provisioned;
        self
    }

    #[must_use]
    pub const fn with_require_tpm(mut self, require_tpm: bool) -> Self {
        self.require_tpm = require_tpm;
        self
    }

    #[must_use]
    pub const fn with_fail_trial_before_confirm(mut self, fail: bool) -> Self {
        self.fail_trial_before_confirm = fail;
        self
    }

    /// BIOS-relative offset where the immutable RO bank starts.
    pub const fn ro_offset(&self, bios_size: u32) -> u32 {
        bios_size - self.ro_size
    }
}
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
    /// Optional Intel XIP RO/A/B firmware update layout.
    pub ab: Option<AbConfig>,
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
            ab: None,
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

    /// Opt in to Intel XIP RO/A/B firmware updates (`ro -> romstage -> postcar -> ramstage`).
    #[must_use]
    pub const fn with_ab(mut self, ab: AbConfig) -> Self {
        self.ab = Some(ab);
        self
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
