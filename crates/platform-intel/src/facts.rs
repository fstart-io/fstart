//! Host-clean board facts and chipset identity shared by build and firmware.
use fstart_core::FlashLayout;
pub use fstart_ffs::slot_state::{SlotExtent, SlotLayout, TpmFloorPolicy, UpdatePolicy};
pub use fstart_pci::{PciAddress, PciHotplugPort, PciHotplugResources};

/// Default TPM 2.0 NV index for the fstart monotonic rollback floor counter.
///
/// Matches `fstart_ffs::slot_state::DEFAULT_ROLLBACK_NV_INDEX` (`0x0146_5301`,
/// ASCII `"FS\x01"`), chosen to avoid legacy Intel TXT / vTPM collisions at
/// `0x0140_0001`.
pub const DEFAULT_TPM_ROLLBACK_NV_INDEX: u32 = fstart_ffs::slot_state::DEFAULT_ROLLBACK_NV_INDEX;

/// Minimum usable RW slot size (512 KiB) for Intel XIP RO/A/B images.
pub const AB_MIN_SLOT_SIZE: u32 = 0x8_0000;

/// Board-level Intel XIP RO/A/B policy override.
///
/// Hardware invariants (64-bit long mode, `CAR_SIZE >= 64 KiB`, and a BIOS
/// region that fits [`BoardFacts::ab_layout_for`]) are always enforced
/// regardless of this policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbPolicy {
    /// Inherit [`IntelPlatform::AB_OPT_OUT`].
    Inherit,
    /// Opt this board out of Intel XIP RO/A/B with a human-readable reason.
    OptOut(&'static str),
    /// Override a platform-level policy opt-out on this board.
    Enable,
}

/// Board-level override for [`UpdatePolicy`] fields that do not depend on
/// platform-derived flash layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateOverride {
    pub firmware_guid: [u8; 16],
    pub lowest_supported_version: u32,
    pub tpm: TpmFloorPolicy,
    pub rollback_nv_index: u32,
}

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
    /// Whether this platform's southbridge has hardware SPIBAR range protection
    /// (`PR0..4`) and deferred SPI lockdown (`IntelSouthbridgeDriver::SUPPORTS_AB_SPI`).
    /// Cannot be overridden by [`AbPolicy::Enable`].
    const AB_SUPPORTED_HW: bool = true;
    /// Platform-level policy opt-out from Intel XIP RO/A/B firmware updates
    /// (e.g. tight CAR budget). Unlike [`Self::AB_SUPPORTED_HW`], a board may
    /// override a policy opt-out with [`AbPolicy::Enable`].
    const AB_OPT_OUT: Option<&'static str> = None;
    /// Immutable RO flash bank size for Intel XIP RO/A/B images.
    ///
    /// Intel FIT lives exclusively in immutable RO (the CPU reads the pointer
    /// at `0xffff_ffc0` out of reset), so FIT platforms reserve 1 MiB to hold
    /// the RO stage plus multi-stepping baseline microcode; non-FIT platforms
    /// reserve 256 KiB.
    const AB_RO_SIZE: u32 = if Self::FIT { 0x10_0000 } else { 0x4_0000 };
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
    /// Optional RO/A/B firmware update policy override (ESRT GUID, lowest
    /// supported version, TPM rollback policy). When `Some`, overrides the
    /// platform-derived defaults in [`Self::resolve_update`].
    pub update: Option<UpdateOverride>,
    /// Require a provisioned `SLOT_STATE` journal (applies to both explicit
    /// `.with_update(...)` overrides and derived defaults).
    pub provisioned_update: bool,
    /// Board-level override for Intel XIP RO/A/B opt-out policy.
    pub ab_policy: AbPolicy,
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
            update: None,
            provisioned_update: false,
            ab_policy: AbPolicy::Inherit,
        }
    }

    /// Override platform-level Intel XIP RO/A/B opt-out policy for this board.
    #[must_use]
    pub const fn with_ab_policy(mut self, policy: AbPolicy) -> Self {
        self.ab_policy = policy;
        self
    }

    /// Returns `None` when this board + platform `P` can build and boot an
    /// Intel XIP RO/A/B image, or `Some(reason)` explaining why it is opted out
    /// or hardware-ineligible.
    pub const fn ab_opt_out_reason<P: IntelPlatform>(&self) -> Option<&'static str> {
        if !P::AB_SUPPORTED_HW {
            return Some(match P::AB_OPT_OUT {
                Some(reason) => reason,
                None => "platform southbridge lacks SPIBAR range protection / deferred SPI lock",
            });
        }
        if self.protected_mode {
            return Some("Intel XIP RO/A/B requires 64-bit long mode");
        }
        if P::CAR_SIZE < 0x1_0000 {
            return Some("platform CAR size is smaller than the 64 KiB Intel XIP RO/A/B minimum");
        }
        if self.ab_layout_for::<P>().is_none() {
            return Some("BIOS flash region cannot fit Intel XIP RO/A/B slot layout");
        }
        match self.ab_policy {
            AbPolicy::Inherit => P::AB_OPT_OUT,
            AbPolicy::OptOut(reason) => Some(reason),
            AbPolicy::Enable => None,
        }
    }

    /// Override Intel XIP RO/A/B firmware update policy fields (ESRT GUID,
    /// lowest supported version, TPM rollback policy). Slot geometry is always
    /// resolved from the final board facts and platform `AB_RO_SIZE` in
    /// [`Self::resolve_update`].
    #[must_use]
    pub const fn with_update(
        mut self,
        firmware_guid: [u8; 16],
        lowest_supported_version: u32,
        tpm: TpmFloorPolicy,
    ) -> Self {
        self.update = Some(UpdateOverride {
            firmware_guid,
            lowest_supported_version,
            tpm,
            rollback_nv_index: DEFAULT_TPM_ROLLBACK_NV_INDEX,
        });
        self
    }

    /// Resolve the effective [`UpdatePolicy`] for board `B`, using any explicit
    /// `.with_update(...)` override or deriving deterministic platform defaults
    /// from the board's flash geometry and type identity. Slot geometry is
    /// always computed from the final [`BoardFacts`].
    #[cfg(any(feature = "host", feature = "ab-ro", feature = "ramstage"))]
    #[must_use]
    pub fn resolve_update<B: IntelBoardFacts>(&self) -> Option<UpdatePolicy> {
        let (layout, _) = self.ab_layout_for::<B::Platform>()?;
        if let Some(ov) = self.update {
            return Some(UpdatePolicy {
                layout,
                firmware_guid: ov.firmware_guid,
                lowest_supported_version: ov.lowest_supported_version,
                tpm: ov.tpm,
                rollback_nv_index: ov.rollback_nv_index,
                provisioned: self.provisioned_update,
            });
        }
        Some(UpdatePolicy {
            layout,
            firmware_guid: fstart_ffs::slot_state::derive_firmware_guid(core::any::type_name::<B>()),
            lowest_supported_version: 1,
            tpm: TpmFloorPolicy::OptionalHeader {
                provision: true,
                halt_on_removal: true,
            },
            rollback_nv_index: DEFAULT_TPM_ROLLBACK_NV_INDEX,
            provisioned: self.provisioned_update,
        })
    }

    /// Require a provisioned `SLOT_STATE` journal (production boards that must
    /// reject blank-journal factory boots).
    #[must_use]
    pub const fn with_provisioned_update(mut self, provisioned: bool) -> Self {
        self.provisioned_update = provisioned;
        self
    }

    /// Compute the physical SPI flash `(SlotLayout, ro_extent)` for this board's
    /// BIOS region using platform `P`'s [`IntelPlatform::AB_RO_SIZE`].
    pub const fn ab_layout_for<P: IntelPlatform>(&self) -> Option<(SlotLayout, SlotExtent)> {
        self.ab_layout_with_ro(P::AB_RO_SIZE)
    }

    /// Compute the physical SPI flash `(SlotLayout, ro_extent)` for this board's
    /// BIOS region: `[mutable_prefix | state_0 | state_1 | Slot A | Slot B | RO]`.
    ///
    /// Slot geometry depends solely on board facts (`memory_cache`,
    /// `variable_storage`) and `ro_size`, and never shifts with debug options.
    pub const fn ab_layout_with_ro(&self, ro_size: u32) -> Option<(SlotLayout, SlotExtent)> {
        if self.protected_mode || ro_size == 0 || !ro_size.is_multiple_of(0x1_0000) {
            return None;
        }
        let (bios_offset, bios_size) = match self.flash {
            FlashLayout::IntelIfd(ifd) => {
                let Some(bios) = ifd.bios_region() else {
                    return None;
                };
                (bios.offset, bios.size)
            }
            FlashLayout::X86Legacy(legacy) => (0, legacy.size),
        };
        let prefix = self.mutable_prefix(false);
        let journal_size = 2 * fstart_ffs::slot_state::SECTOR_SIZE as u32;
        let Some(bios_end) = bios_offset.checked_add(bios_size) else {
            return None;
        };
        // `rom_phys_addr` maps the top-aligned BIOS flash below 4 GiB (up to 16 MiB).
        if bios_end != self.flash_size || self.flash_size > 16 * 1024 * 1024 {
            return None;
        }
        if bios_size <= ro_size {
            return None;
        }
        let ro_offset = bios_end - ro_size;
        // `CacheSpi` requires the protected A/B extent (`[state_sector_0..ro_offset)`)
        // to be 64 KiB aligned in both base and size.
        const SPI_BLOCK: u32 = 0x1_0000;
        if prefix > 0 && !bios_offset.is_multiple_of(SPI_BLOCK) {
            return None;
        }
        let Some(raw_ab_base) = bios_offset.checked_add(prefix) else {
            return None;
        };
        let Some(state_sector_0) = raw_ab_base.checked_next_multiple_of(SPI_BLOCK) else {
            return None;
        };
        if !ro_offset.is_multiple_of(SPI_BLOCK) || state_sector_0 >= ro_offset {
            return None;
        }
        let ab_span = ro_offset - state_sector_0;
        if ab_span <= journal_size {
            return None;
        }
        let available = ab_span - journal_size;
        // Split evenly into two 4 KiB-aligned slots.
        let slot_size = (available / 2) & !0xfff;
        if slot_size < AB_MIN_SLOT_SIZE {
            return None;
        }
        let state_sector_1 = state_sector_0 + fstart_ffs::slot_state::SECTOR_SIZE as u32;
        let slot_a_offset = state_sector_1 + fstart_ffs::slot_state::SECTOR_SIZE as u32;
        let slot_b_offset = slot_a_offset + slot_size;
        if slot_b_offset + slot_size > ro_offset {
            return None;
        }
        Some((
            SlotLayout::RoAB {
                state_sector_0,
                state_sector_1,
                slot_a: SlotExtent {
                    offset: slot_a_offset,
                    size: slot_size,
                },
                slot_b: SlotExtent {
                    offset: slot_b_offset,
                    size: slot_size,
                },
            },
            SlotExtent {
                offset: ro_offset,
                size: ro_size,
            },
        ))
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
