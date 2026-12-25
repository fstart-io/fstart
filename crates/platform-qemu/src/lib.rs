//! QEMU platform flows and QEMU-only hardware blocks.

#![no_std]

#[cfg(any(feature = "host", feature = "stage"))]
extern crate alloc;
extern crate ufmt;

#[cfg(feature = "stage")]
mod boot;
#[cfg(any(
    test,
    all(
        feature = "stage",
        any(target_arch = "arm", target_arch = "aarch64", target_arch = "riscv64")
    )
))]
mod dtb_memory;

/// QEMU bochs-display init. Platform-owned like coreboot's
/// `drivers/emulation/qemu/bochs.c`: it programs this platform's exact
/// display device and advertises the mode via the common [`FramebufferInfo`]
/// handoff, it is not a generic display driver.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod display;

/// How the FFS stores what this platform's stages load. The host plan
/// compresses each image with its constant and the stage loading it passes
/// `codec` of the same constant, so a stage links only the decoders it uses.
pub mod compression {
    use fstart_core::Compression;
    /// The payload's files, loaded by the stage.
    pub const PAYLOAD: Compression = Compression::Lz4;
}

/// Lines the platform logs and its boot tests (`host::boot_tests`) look for.
pub mod messages {
    /// `<machine> ramstage: entered`, once the console is available.
    pub const RAMSTAGE_ENTERED: &str = "ramstage: entered";
    /// `<machine> ramstage: ready for payload`, just before the payload.
    pub const READY: &str = "ramstage: ready for payload";
    /// `<machine>: PCI root ready (N devices)`.
    pub const PCI_ROOT_READY: &str = "PCI root ready";
    /// Logged when q35 runs its monolithic stage under the above-4 GiB XIP alias.
    pub const XIP_ALIAS_SMM_SKIPPED: &str = "skipping SMM relocation under monolithic XIP alias";
    /// Region tags logged on q35 entry (`region=<label>`).
    pub const REGION_SLOT_A: &str = "region=slot A";
    pub const REGION_SLOT_B: &str = "region=slot B";
    pub const REGION_RO_RECOVERY: &str = "region=RO recovery";
    /// Prefix for the physical code address translated from the live XIP alias page tables.
    pub const XIP_ALIAS_CODE_PHYS: &str = "XIP alias code phys=";
}

pub mod facts;
#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "host")]
pub use host::Plan;

#[doc(hidden)]
pub use fstart_arch as arch_runtime;
#[cfg(feature = "stage")]
#[doc(hidden)]
pub use fstart_stage as stage_runtime;

#[cfg(all(feature = "stage", target_arch = "x86_64"))]
static ENTRY_HANDOFF: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(all(feature = "stage", target_arch = "x86_64"))]
#[doc(hidden)]
pub fn set_entry_handoff(handoff: usize) {
    ENTRY_HANDOFF.store(handoff, core::sync::atomic::Ordering::Relaxed);
}

/// The handoff pointer passed into `fstart_main` in `%rdi` (0 when entered
/// from the RO reset prolog).
#[cfg(all(feature = "stage", target_arch = "x86_64"))]
pub fn entry_handoff() -> usize {
    ENTRY_HANDOFF.load(core::sync::atomic::Ordering::Relaxed)
}

/// Declare a board's stage `main`: `fstart_platform_qemu::entry!(main);`.
/// RISC-V boards that can launch CrabEFI also name the function OpenSBI
/// returns to: `entry!(main, sbi_resume: resume);`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[cfg(target_arch = "x86_64")]
        $crate::stage_runtime::stage_bin!(main_handoff: __fstart_q35_entry);
        #[cfg(target_arch = "x86_64")]
        fn __fstart_q35_entry(handoff: usize) -> ! {
            $crate::set_entry_handoff(handoff);
            $main()
        }
        #[cfg(not(target_arch = "x86_64"))]
        $crate::stage_runtime::stage_bin!(main: $main);
        // q35 starts at the reset vector.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        $crate::arch_runtime::x86_reset_entry!();
    };
    ($main:path, sbi_resume: $resume:path) => {
        $crate::stage_runtime::stage_bin!(main: $main, sbi_resume: $resume);
    };
}

pub mod fw_cfg;
pub mod sbsa;
pub mod sifive_u;
pub mod virt;

pub use sbsa::QemuSbsaConfig;
pub use sifive_u::QemuSifiveUConfig;
pub use virt::qemu_virt_security_config;
pub use virt::{QemuPciRootConfig, QemuVirtConfig};
#[cfg(all(
    feature = "stage",
    any(
        all(feature = "aarch64", target_arch = "aarch64"),
        all(feature = "armv7", target_arch = "arm"),
        all(feature = "riscv64", target_arch = "riscv64")
    )
))]
mod virt_stage;
#[cfg(all(
    feature = "stage",
    any(
        all(feature = "aarch64", target_arch = "aarch64"),
        all(feature = "armv7", target_arch = "arm"),
        all(feature = "riscv64", target_arch = "riscv64")
    )
))]
pub use virt_stage::Virt;

#[cfg(all(feature = "stage", feature = "aarch64", target_arch = "aarch64"))]
pub use sbsa::QemuSbsaMainstage;
#[cfg(all(feature = "stage", feature = "riscv64", target_arch = "riscv64"))]
pub use sifive_u::QemuSifiveUMainstage;
#[cfg(all(feature = "bundle-q35", target_arch = "x86_64"))]
mod pflash;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod q35;
#[cfg(all(
    feature = "smm",
    any(feature = "stage", test),
    any(target_arch = "x86", target_arch = "x86_64")
))]
mod q35_smm;
/// SMM image ABI and handler binding for the q35 SMM flow.
///
/// Mirrors `fstart-platform-intel`'s `bundle-smm` re-export: board `smm.rs`
/// binds its handler through `fstart_platform_qemu::smm::smm_bin!`.
#[cfg(feature = "smm")]
pub use fstart_smm as smm;

#[cfg(all(
    feature = "bundle-q35",
    any(target_arch = "x86", target_arch = "x86_64")
))]
pub use stage::{QemuQ35Mainstage, run_q35};

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_PLATFORM_NODE: &str = "q35";
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_FLASH_BASE: u64 = 0xff00_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_FLASH_SIZE: u64 = 0x0100_0000;
/// Legacy 32-bit q35 compile-time FFS window (`qemu-q35-i686` only; 64-bit
/// split prolog+body q35 learns its active region from `PrologConfig`).
#[cfg(target_arch = "x86")]
pub const QEMU_Q35_FFS_BASE: u64 = 0xff10_0000;
#[cfg(target_arch = "x86")]
pub const QEMU_Q35_FFS_SIZE: u64 = 0x00ef_f000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_RAM_BASE: u64 = 0x0010_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_RAM_SIZE: u64 = 0x3ff0_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_DATA_ADDR: u64 = 0x0100_0000;
/// Top-of-4-GiB RO prolog window for x86_64 q35 split prolog+body images.
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_PROLOG_BASE: u64 = 0xffff_8000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_PROLOG_SIZE: u64 = 0x0000_8000;
/// XIP alias virtual base (`PDPT[511]`, 511 GiB): high inside `PML4[0]` so
/// q35's 64-bit PCI MMIO window (`MMIO64_LIMIT = QEMU_Q35_XIP_ALIAS_VADDR`)
/// cannot allocate a BAR here.
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_XIP_ALIAS_VADDR: u64 = 0x0000_007f_c000_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_XIP_ALIAS_SIZE: u64 = 0x0020_0000;
/// Reserved DRAM range below `QEMU_Q35_DATA_ADDR` holding the prolog's
/// initial page tables, slot XIP-alias page tables, and RO-to-slot handoff
/// page, disjoint from the body image, BSS, heap, and stack.
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_PROLOG_RAM_BASE: u64 = 0x00fe_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_PROLOG_RAM_SIZE: u64 = 0x0001_0000;
/// Maximum combined firmware size QEMU x86 `pc_system_flash` allows for
/// `-drive if=pflash` (8 MiB, mapped at `0xff80_0000..4 GiB`).
#[cfg(any(target_arch = "x86", target_arch = "x86_64", feature = "host"))]
pub const QEMU_Q35_PFLASH_SIZE: u64 = 0x0080_0000;
/// On slot images the low end of pflash holds EFI variables, before both state sectors.
#[cfg(any(
    feature = "host",
    all(
        feature = "bundle-q35",
        target_arch = "x86_64",
        feature = "payload-uefi"
    )
))]
pub const QEMU_Q35_VARSTORE_SIZE: u32 = 0x4_0000;
/// Warm-reset journal immediately below the prolog's scratch RAM.
#[cfg(all(
    feature = "bundle-q35",
    target_arch = "x86_64",
    feature = "payload-uefi"
))]
const DEFERRED: fstart_core::description::Range =
    fstart_core::description::Range::new(QEMU_Q35_PROLOG_RAM_BASE - 0x2_0000, 0x2_0000);
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_STACK_SIZE: u32 = 0x0040_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_HEAP_SIZE: u32 = 0x0020_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_ACPI_BUFFER_SIZE: usize = 512 * 1024;

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_UART_NODE: &str = "uart0";
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_UART_PIO_BASE: u64 = 0x3f8;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_UART_CLOCK_FREQ: u32 = 1_843_200;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_UART_BAUD_RATE: u32 = 115_200;

/// Closed QEMU q35 platform facts consumed by the handwritten QEMU flow.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[derive(Debug, Clone, Copy)]
pub struct QemuQ35Config {
    pub fw_cfg: fw_cfg::QemuFwCfgConfig,
    pub hostbridge: q35::Q35HostBridgeConfig,
    #[cfg(target_arch = "x86")]
    pub firmware_base: u64,
    #[cfg(target_arch = "x86")]
    pub firmware_size: u64,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl QemuQ35Config {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            fw_cfg: fw_cfg::QemuFwCfgConfig::new(),
            hostbridge: q35::Q35HostBridgeConfig {
                ecam_base: 0xb000_0000,
                ecam_size: 0x1000_0000,
                bus_start: 0,
                bus_end: 255,
            },
            #[cfg(target_arch = "x86")]
            firmware_base: QEMU_Q35_FFS_BASE,
            #[cfg(target_arch = "x86")]
            firmware_size: QEMU_Q35_FFS_SIZE,
        }
    }

    #[must_use]
    pub const fn build(self) -> Self {
        #[cfg(target_arch = "x86")]
        if self.firmware_size == 0 {
            panic!("QEMU q35 firmware window must not be empty");
        }
        self
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl Default for QemuQ35Config {
    fn default() -> Self {
        Self::new()
    }
}

/// QEMU q35 uses one monolithic XIP stage: QEMU RAM is usable at reset, so a
/// bootblock/ramstage split would only add CI latency.
#[cfg(all(
    feature = "bundle-q35",
    any(target_arch = "x86", target_arch = "x86_64")
))]
mod stage {
    use crate::display::{BochsDisplay, BochsDisplayConfig};
    use fstart_core::services::ServiceError;
    use fstart_core::services::memory_detect::E820State;
    use fstart_driver_uart::ns16550::{Ns16550, Ns16550Config};

    use crate::fw_cfg::QemuFwCfg;
    use crate::q35::Q35HostBridge;
    use crate::{QEMU_Q35_ACPI_BUFFER_SIZE, QEMU_Q35_PLATFORM_NODE, QemuQ35Config};

    /// Whether this stage was linked and entered at the above-4 GiB XIP alias.
    #[cfg(target_arch = "x86_64")]
    fn running_at_alias() -> bool {
        (run_q35 as *const () as u64) >= crate::QEMU_Q35_XIP_ALIAS_VADDR
    }

    /// The board's verified `FSMM` handler image (`smm.bin`) from FFS, when
    /// present. `None` without an SMM image; MP setup then skips SMM
    /// relocation and SMRAM stays unlocked.
    fn smm_image() -> Option<&'static [u8]> {
        #[cfg(target_arch = "x86_64")]
        if running_at_alias() {
            // q35 is one monolithic stage, so under the XIP alias the whole
            // stage runs above 4 GiB and the SMM relocation callback address
            // is rejected (it must sit below 4 GiB). Real Intel boards do not
            // hit this because only their pre-RAM bootblock runs at the alias.
            fstart_log::info!("qemu-q35: {}", crate::messages::XIP_ALIAS_SMM_SKIPPED);
            return None;
        }
        fstart_core::services::ffs_context::read_verified_asset(fstart_core::ffs::SMM_IMAGE_ASSET)
    }

    // The table loader's ALLOCATE alignments (64 for the tables blob, 16 for
    // the RSDP) are applied to offsets in this buffer, so the buffer itself
    // must be at least as aligned as any request.
    #[repr(C, align(4096))]
    struct AcpiBuffer([u8; QEMU_Q35_ACPI_BUFFER_SIZE]);
    static mut ACPI_BUFFER: AcpiBuffer = AcpiBuffer([0; QEMU_Q35_ACPI_BUFFER_SIZE]);

    pub struct QemuQ35Mainstage {
        config: &'static QemuQ35Config,
        /// Which region (RO, RO recovery, or RW slot A/B) this boot runs from
        /// and where its FFS sits in flash.
        region: fstart_stage::slot::BootRegion,
        console: Ns16550,
        fw_cfg: QemuFwCfg,
        hostbridge: Q35HostBridge,
        e820: E820State,
        acpi_rsdp: Option<u64>,
        framebuffer: Option<fstart_core::services::FramebufferInfo>,
    }

    impl QemuQ35Mainstage {
        fn new(
            config: &'static QemuQ35Config,
            console: Ns16550Config,
            region: fstart_stage::slot::BootRegion,
        ) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                region,
                console: Ns16550::new(console).map_err(|_| ServiceError::HardwareError)?,
                fw_cfg: QemuFwCfg::new(config.fw_cfg),
                hostbridge: Q35HostBridge::new(config.hostbridge)?,
                e820: E820State::new(),
                acpi_rsdp: None,
                framebuffer: None,
            })
        }

        fn init_console(&mut self) -> Result<(), ServiceError> {
            self.console
                .init()
                .map_err(|_| ServiceError::HardwareError)?;
            // SAFETY: the mainstage owns the console until payload handoff.
            unsafe { fstart_log::init(&self.console) };
            if let Some(reason) = self.region.recovery_reason() {
                fstart_log::warn!(
                    "qemu-q35 {} (region={}, reason={}, FFS {:#x}+{:#x})",
                    crate::messages::RAMSTAGE_ENTERED,
                    self.region.label(),
                    reason.as_str(),
                    self.region.ffs.base,
                    self.region.ffs.size,
                );
            } else {
                fstart_log::info!(
                    "qemu-q35 {} (region={}, FFS {:#x}+{:#x})",
                    crate::messages::RAMSTAGE_ENTERED,
                    self.region.label(),
                    self.region.ffs.base,
                    self.region.ffs.size,
                );
            }
            #[cfg(target_arch = "x86_64")]
            if running_at_alias() {
                let code_vaddr = run_q35 as *const () as u64;
                // SAFETY: live entry or slot XIP-alias page tables are identity mapped.
                let Some(code_phys) = (unsafe {
                    fstart_arch::x86::boot::paging::translate_vaddr(
                        fstart_arch::x86::boot::paging::read_cr3(),
                        code_vaddr,
                    )
                }) else {
                    return Err(ServiceError::HardwareError);
                };
                let ffs_end = self
                    .region
                    .ffs
                    .base
                    .checked_add(self.region.ffs.size)
                    .ok_or(ServiceError::InvalidParam)?;
                if !(self.region.ffs.base..ffs_end).contains(&code_phys) {
                    fstart_log::error!(
                        "qemu-q35: XIP alias code phys {:#x} outside region {} ({:#x}..{:#x})",
                        code_phys,
                        self.region.label(),
                        self.region.ffs.base,
                        ffs_end,
                    );
                    return Err(ServiceError::HardwareError);
                }
                fstart_log::info!(
                    "qemu-q35: {}{:#x} (vaddr={:#x})",
                    crate::messages::XIP_ALIAS_CODE_PHYS,
                    code_phys,
                    code_vaddr,
                );
            }
            Ok(())
        }

        fn detect_memory_and_tables(&mut self) -> Result<(), ServiceError> {
            self.fw_cfg.init()?;
            let count = self.fw_cfg.detect_memory(self.e820.entries_mut())?;
            let total = self.fw_cfg.total_ram_bytes()?;
            self.e820.set_detected(count, total)?;
            #[cfg(target_arch = "x86_64")]
            if running_at_alias() || self.region.handoff().is_some() {
                // Keep the prolog RAM span reserved: XIP alias retains the
                // alias page-table subtree there, and slot boots keep the
                // handoff page there.
                self.e820.reserve_range(
                    crate::QEMU_Q35_PROLOG_RAM_BASE,
                    crate::QEMU_Q35_PROLOG_RAM_SIZE,
                )?;
            }
            #[cfg(all(target_arch = "x86_64", feature = "payload-uefi"))]
            if self.region.handoff().is_some() {
                self.e820
                    .reserve_range(crate::DEFERRED.base, crate::DEFERRED.size)?;
            }
            self.reserve_tseg()?;
            fstart_log::info!(
                "Detected {} MiB RAM, {} e820 entries from {}",
                self.e820.total_ram() >> 20,
                self.e820.count(),
                QEMU_Q35_PLATFORM_NODE,
            );

            // QEMU fills the FADT PM blocks from PMBASE when it builds the
            // tables on this first read.
            self.hostbridge.setup_ich9_pm_io()?;
            // SAFETY: firmware init is single-threaded; this buffer is written once.
            let acpi = unsafe { &mut (*core::ptr::addr_of_mut!(ACPI_BUFFER)).0 };
            self.acpi_rsdp = Some(self.fw_cfg.load_acpi_tables(acpi)?);
            Ok(())
        }

        fn init_pci(&mut self) -> Result<(), ServiceError> {
            self.hostbridge.init_with_e820(self.e820.entries())?;
            fstart_log::info!(
                "qemu-q35: {} ({} devices)",
                crate::messages::PCI_ROOT_READY,
                self.hostbridge.device_count(),
            );
            Ok(())
        }

        fn init_display(&mut self) -> Result<(), ServiceError> {
            // fbuild always passes `-device bochs-display`; program it
            // at 1024x768 when present, ignore when absent (e.g. a
            // custom QEMU command line without the device).
            let info = BochsDisplay::probe_and_init(
                self.hostbridge.ecam(),
                BochsDisplayConfig {
                    width: 1024,
                    height: 768,
                },
            )
            .map_err(|_| ServiceError::HardwareError)?;
            if let Some(info) = info {
                fstart_log::info!(
                    "qemu-q35: display {}x{} fb={:#x}",
                    info.width,
                    info.height,
                    info.base_addr,
                );
                self.framebuffer = Some(info);
            } else {
                fstart_log::info!("qemu-q35: no bochs-display, continuing headless");
            }
            Ok(())
        }

        /// Plan-time reservation at the top of low RAM for TSEG. Must cover
        /// any TSEG QEMU may report; see the `ram` span in `host.rs`.
        const TSEG_RESERVE: u64 = 0x0100_0000;

        /// Carve the TSEG window out of the firmware memory map before any
        /// consumer (boot-media mount, PCI MMIO windows, payload e820)
        /// treats it as usable DRAM. QEMU's `etc/e820` does not describe
        /// TSEG: it overlays the top of low RAM, so without this the
        /// overlay would be handed out as ordinary memory.
        fn reserve_tseg(&mut self) -> Result<(), ServiceError> {
            // Geometry discovery precedes PCI allocation; enable the shared
            // config accessor here instead of keeping an early CF8 copy.
            self.hostbridge.enable_config_access()?;
            let size = crate::q35_smm::decode_tseg_size() as u64;
            if size == 0 {
                return Ok(());
            }
            let base = crate::q35_smm::tseg_base_from_e820(self.e820.entries(), size as usize);
            if base == 0 {
                fstart_log::error!("Q35: unable to locate TSEG");
                return Err(ServiceError::HardwareError);
            }
            self.e820.reserve_range(base, size)?;
            let total = self.e820.total_ram().saturating_sub(size);
            let count = self.e820.count();
            self.e820.set_detected(count, total)?;
            fstart_log::info!("Q35: TSEG reserved base={:#x} size={:#x}", base, size);
            Ok(())
        }

        /// Bring up APs and, when an SMM image is embedded, relocate SMBASE,
        /// install the permanent TSEG handler, and lock SMRAM.
        ///
        /// Runs after PCI init: TSEG geometry is captured there and ICH9
        /// PMBASE is programmed, both required by the SMM flow.
        /// Identity map RAM above 4 GiB and the assigned PCI BARs: the entry
        /// tables cover only 4 GiB without 1 GiB pages. Before AP startup,
        /// which inherits this CR3.
        #[cfg(target_arch = "x86_64")]
        fn map_memory(&self) -> Result<(), ServiceError> {
            use fstart_core::services::memory_detect::E820Kind;
            let ram = self
                .e820
                .entries()
                .iter()
                .filter(|entry| entry.kind == E820Kind::Ram as u32)
                .map(|entry| (entry.addr, entry.size));
            let bars = self
                .hostbridge
                .ecam()
                .assigned_memory_windows()
                .map(|window| (window.base, window.size));
            // SAFETY: BSP only, before APs and the payload; the frames come
            // from the firmware heap, identity mapped by the entry tables.
            let mut tables =
                unsafe { fstart_arch::x86::boot::paging::IdentityTables::build(ram.chain(bars))? };
            if running_at_alias() {
                // SAFETY: current CR3 holds the live XIP alias subtree in the
                // reserved prolog-tables range; keep it mapped across CR3 swap.
                unsafe {
                    tables.preserve_xip_alias(
                        fstart_arch::x86::boot::paging::read_cr3(),
                        crate::QEMU_Q35_XIP_ALIAS_VADDR,
                    )?;
                }
            }
            let base = unsafe { tables.install() };
            fstart_log::info!("qemu-q35: identity tables at {:#x}", base);
            Ok(())
        }

        fn init_mp_smm(&self) -> Result<(), ServiceError> {
            let cpu = fstart_arch::x86::mp::GenericX86CpuDriver;
            let drivers: [&dyn fstart_arch::x86::mp::CpuDriver; 1] = [&cpu];
            let smm_image = smm_image();
            if smm_image.is_some() {
                // Locking SMM hides TSEG from non-SMM access. Firmware
                // statics live below the plan-time reservation by
                // construction; halt loudly instead of corrupting the
                // stack if a larger TSEG is ever decoded.
                let size = crate::q35_smm::decode_tseg_size() as u64;
                let base = self.hostbridge.tseg_base();
                unsafe extern "C" {
                    static _stack_top: u8;
                }
                // SAFETY: `_stack_top` is defined by the platform linker
                // script; only its address is taken.
                let stack_top = unsafe { &_stack_top as *const u8 as u64 };
                if size == 0 || base == 0 || size > Self::TSEG_RESERVE || base < stack_top {
                    fstart_log::error!(
                        "qemu-q35: TSEG {:#x}+{:#x} exceeds reservation (stack top {:#x})",
                        base,
                        size,
                        stack_top,
                    );
                    return Err(ServiceError::InvalidParam);
                }
            }
            // Only an SMM image constrains MP bring-up by its entry
            // count. Do not impose an SMM-specific limit on non-SMM builds.
            let num_cpus = self.fw_cfg.cpu_count();
            let max_cpus = if let Some(image) = smm_image {
                let header = fstart_smm::header::SmmImageHeader::parse(image)
                    .map_err(|_| ServiceError::InvalidParam)?;
                header.entry_count
            } else {
                num_cpus
            };
            fstart_log::info!("qemu-q35: MP init with {} CPUs", num_cpus);
            let mp = fstart_arch::x86::mp::mp_init(
                &fstart_arch::x86::mp::MpConfig {
                    cpu_drivers: &drivers,
                    num_cpus,
                    max_cpus,
                },
                true,
            )
            .map_err(|_| ServiceError::HardwareError)?;
            if let Some(image) = smm_image {
                #[cfg(feature = "tpm")]
                fstart_tcg::measure_blob(
                    0,
                    fstart_tcg::event::EV_POST_CODE2,
                    fstart_tcg::event::post_code::SMM_CODE,
                    image.as_ptr() as u64,
                    image,
                );
                let smi = crate::q35_smm::ich9_smi();
                let smm = fstart_arch::x86::cpu::intel::smm::IntelSmm::new(
                    "Q35",
                    &self.hostbridge,
                    &smi,
                    &crate::q35_smm::QemuSmmCpu,
                    false,
                );
                if let Err(error) = smm.install(&mp, image) {
                    fstart_log::error!("Q35 SMM installation failed: {}", error.name());
                    return Err(ServiceError::HardwareError);
                }
            }
            Ok(())
        }

        /// Start measured boot when QEMU has a TPM: its TPM2 or TCPA table
        /// then points at the `etc/tpm/log` area loaded into the ACPI
        /// buffer, which becomes the event log. The TPM must speak the FIFO
        /// interface (`tpm-tis`).
        #[cfg(feature = "tpm")]
        fn init_tpm(&mut self) -> Result<(), ServiceError> {
            use fstart_driver_tpm::tis::{self, Tis};
            let Some((offset, size)) = crate::fw_cfg::acpi_allocation("etc/tpm/log") else {
                fstart_log::info!("qemu-q35: no TPM");
                return Ok(());
            };
            use spin::mutex::{SpinMutex, SpinMutexGuard};
            /// Taken for good by the TPM measured boot starts on.
            static TIS: SpinMutex<Option<Tis<fstart_arch::x86::Udelay>>> = SpinMutex::new(None);
            let Some(slot) = TIS.try_lock().map(SpinMutexGuard::leak) else {
                fstart_log::warn!("qemu-q35: TPM already started");
                return Ok(());
            };
            // SAFETY: QEMU decodes the TIS window when it describes a TPM,
            // and the slot taken for good above makes this its only driver.
            let tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
            let Some(id) = tis.probe() else {
                fstart_log::warn!("qemu-q35: TPM tables, but no FIFO TPM at {:#x}", tis::BASE);
                return Ok(());
            };
            if tis.is_crb() {
                fstart_log::warn!("qemu-q35: CRB TPMs are not supported (use tpm-tis)");
                return Ok(());
            }
            fstart_log::info!(
                "qemu-q35: TPM {:#x}:{:#x} revision {}",
                id.vendor,
                id.device,
                id.revision
            );
            let tis = slot.insert(tis);
            // SAFETY: the table loader placed the log area inside
            // ACPI_BUFFER, a firmware static reserved from the OS; nothing
            // else references it.
            let log = unsafe {
                core::slice::from_raw_parts_mut(
                    (core::ptr::addr_of_mut!(ACPI_BUFFER) as *mut u8).add(offset),
                    size,
                )
            };
            let uefi = cfg!(feature = "payload-uefi");
            match fstart_tcg::start(tis, log, fstart_tcg::PlatformClass::Client, uefi) {
                Ok(_) => fstart_stage::tcg::measure_srtm(fstart_stage::tcg::CRTM_VERSION, "stage"),
                Err(error) => {
                    error.report();
                    if error.remedy() == fstart_tcg::Remedy::Halt {
                        return Err(ServiceError::HardwareError);
                    }
                    // QEMU's own ACPI describes the TPM: it cannot be hidden.
                    fstart_log::warn!("qemu-q35: measured boot off");
                }
            }
            Ok(())
        }

        fn mount_boot_media(&self) -> Result<(), ServiceError> {
            fstart_arch::x86::boot::enable_boot_media_rom_cache();
            use fstart_core::services::memory_detect::E820Kind;
            use fstart_stage::boot::MemoryWindow;
            let mut writable = heapless::Vec::<MemoryWindow, 32>::new();
            let mut reserved = heapless::Vec::<MemoryWindow, 32>::new();
            for entry in self.e820.entries() {
                let window = MemoryWindow {
                    start: entry.addr,
                    size: entry.size,
                };
                if entry.kind == E820Kind::Ram as u32 {
                    writable
                        .push(window)
                        .map_err(|_| ServiceError::InvalidParam)?;
                } else {
                    reserved
                        .push(window)
                        .map_err(|_| ServiceError::InvalidParam)?;
                }
            }
            // The FFS image sits at the active region's base with the locator
            // bounding its packed size; the window's erased tail stays out
            // of the authenticated view.
            crate::boot::install_packed(
                &writable,
                &reserved,
                self.region.ffs.base,
                self.region.ffs.size,
            )
        }
    }

    /// RAM for the coreboot table and the files handed to the payload.
    #[cfg(feature = "payload-coreboot")]
    const COREBOOT_WINDOW_SIZE: usize = 0x4_0000;
    #[cfg(feature = "payload-coreboot")]
    #[repr(C, align(4096))]
    struct CorebootWindow([u8; COREBOOT_WINDOW_SIZE]);
    #[cfg(feature = "payload-coreboot")]
    static mut COREBOOT_WINDOW: CorebootWindow = CorebootWindow([0; COREBOOT_WINDOW_SIZE]);

    impl QemuQ35Mainstage {
        /// Describe the machine to the build's payload launcher and boot it.
        fn hand_off(&self) -> ! {
            use fstart_core::services::ConsoleDevice;
            use fstart_payload::{AcpiTables, Description, Handoff, PciRootInfo, Placement, Range};
            let acpi_buffer = Range::new(
                core::ptr::addr_of!(ACPI_BUFFER) as u64,
                QEMU_Q35_ACPI_BUFFER_SIZE as u64,
            );
            let tables = [acpi_buffer];
            let config = self.config.hostbridge;
            let mut description = Description::new(self.e820.entries(), self.region.ffs);
            description.console = Some(&self.console);
            description.uart = self.console.uart_port();
            description.pci_root = Some(PciRootInfo {
                ecam_base: config.ecam_base,
                segment: 0,
                bus_start: config.bus_start,
                bus_end: config.bus_end,
            });
            description.framebuffer = self.framebuffer;
            description.acpi = self.acpi_rsdp.map(|rsdp| AcpiTables {
                rsdp,
                region: acpi_buffer,
                log: None,
            });
            // Q35's fw_cfg `_S5` uses type 0; PMBASE is programmed by q35.rs.
            let acpi_s5 = [fstart_core::description::AcpiSleepControl::new(
                crate::q35::Q35_PMBASE + 4,
                0,
            )];
            description.acpi_s5 = &acpi_s5;
            description.mainboard = ("QEMU", "Q35");
            description.tables = &tables;
            let placement = Placement {
                // SAFETY: fstart programs PAM0-6 to DRAM during PCI init and
                // keeps nothing in the legacy shadow; the window is a firmware
                // static that only the launcher touches.
                #[cfg(feature = "payload-coreboot")]
                coreboot_window: Some(unsafe {
                    fstart_payload::coreboot::Window::new(
                        core::ptr::addr_of!(COREBOOT_WINDOW) as u64,
                        COREBOOT_WINDOW_SIZE,
                    )
                }),
                ..Placement::default()
            };
            let handoff = Handoff::new(description, placement);
            #[cfg(all(target_arch = "x86_64", feature = "payload-uefi"))]
            if let Some(layout) = self.region.handoff().and_then(|handoff| handoff.layout())
                // Older RO images put the journal at zero, where this image
                // keeps the variables. Leave their flash alone.
                && layout.state_sectors().0 == crate::QEMU_Q35_VARSTORE_SIZE
            {
                let (mut store, slots) = slot_flash();
                let mut updater = slots.updater(self.region.update_context(None));
                let mut handoff = handoff;
                handoff.uefi.variable_storage = Some(&mut store);
                handoff.uefi.deferred_buffer = Some(crate::DEFERRED);
                handoff.uefi.capsule_backend = Some(&mut updater);
                fstart_payload::boot(handoff)
            }
            fstart_payload::boot(handoff)
        }
    }

    /// The stage this link shape runs: the body RO itself was linked as.
    #[cfg(target_arch = "x86_64")]
    fn stage_contract(
        prolog: &fstart_arch::x86::boot::prolog::PrologConfig,
    ) -> Option<fstart_stage::slot::ro::StageContract> {
        let (load_addr, capacity) = if running_at_alias() {
            (
                crate::QEMU_Q35_XIP_ALIAS_VADDR,
                crate::QEMU_Q35_XIP_ALIAS_SIZE,
            )
        } else {
            unsafe extern "C" {
                static _FSTART_HEAP: u8;
            }
            // SAFETY: `_FSTART_HEAP` is defined by the platform linker script;
            // only its address is taken.
            let heap_base = (&raw const _FSTART_HEAP) as u64;
            let body_entry = prolog.body_entry.get();
            (body_entry, heap_base.checked_sub(body_entry)?)
        };
        Some(fstart_stage::slot::ro::StageContract {
            load_addr,
            capacity,
            start: fstart_stage::slot::ro::StageStart::Stored,
        })
    }

    #[cfg(all(target_arch = "x86_64", feature = "payload-uefi"))]
    type PflashLock =
        fn(&mut crate::pflash::Pflash) -> Result<(), fstart_core::services::ServiceError>;

    /// The variable store and the slots on pflash, for the UEFI payload.
    #[cfg(all(target_arch = "x86_64", feature = "payload-uefi"))]
    fn slot_flash() -> (
        fstart_payload::crabefi::settings::FlashStorage<crate::pflash::Pflash>,
        fstart_payload::SlotFlash<crate::pflash::Pflash, PflashLock>,
    ) {
        use crate::QEMU_Q35_VARSTORE_SIZE as VARSTORE_SIZE;
        use crate::pflash::{PFLASH_SECTOR_SIZE, Pflash};

        let Some((base, capacity, stage)) =
            fstart_arch::x86::boot::prolog::read().and_then(|prolog| {
                Some((
                    prolog.flash_base.get() as usize,
                    prolog.ro_flash_offset()?,
                    stage_contract(&prolog)?,
                ))
            })
        else {
            fstart_arch::x86::boot::halt();
        };
        fstart_arch::x86::boot::disable_boot_media_rom_cache_for_handoff();
        // SAFETY: slot boots use the identity-mapped CFI chip, uncached now,
        // and RO is done with it. CrabEFI uses the store and the writer one
        // at a time, and the store ends where the journal starts.
        let (store, flash) = unsafe {
            (
                Pflash::new(base, VARSTORE_SIZE),
                Pflash::new(base, capacity),
            )
        };
        (
            fstart_payload::crabefi::settings::FlashStorage::new(
                store,
                VARSTORE_SIZE,
                PFLASH_SECTOR_SIZE,
                true,
            ),
            fstart_payload::SlotFlash {
                flash,
                capacity,
                stage,
                // The emulated chip has no write protection to set. This only
                // takes the writer away from the firmware.
                lock: |flash| {
                    flash.close();
                    Ok(())
                },
            },
        )
    }

    /// Resolve which region this x86_64 q35 boot runs from:
    /// - Non-null handoff: validate it against the RO prolog's layout and
    ///   continue in that slot (halting on any malformed or mismatched handoff).
    /// - Null handoff in a plain image: continue directly in RO.
    /// - Null handoff in an RO/A or RO/A/B image: run `slot::ro::run`, either
    ///   entering the selected RW slot via the prolog trampoline or continuing
    ///   in RO as a recovery boot.
    #[cfg(target_arch = "x86_64")]
    fn resolve_boot_region(
        _: &QemuQ35Config,
        early_console: &mut Ns16550,
    ) -> fstart_stage::slot::BootRegion {
        use fstart_arch::x86::boot::prolog::{load_and_jump, xip_alias_switch_and_jump};
        use fstart_stage::slot::ro::{RoBelowFloorPolicy, RoBoot, RoPolicy, TpmFloorPolicy};
        use fstart_stage::slot::{ActiveSlotHandoff, BootRegion, SlotLayout};

        let Some(prolog) = fstart_arch::x86::boot::prolog::read() else {
            fstart_arch::x86::boot::halt();
        };
        let flash_base = prolog.flash_base.get();
        let body_entry = prolog.body_entry.get();
        let ro_ffs = fstart_core::description::Range::new(
            prolog.region_base.get(),
            prolog.region_size.get(),
        );
        let slot_layout = SlotLayout::from_prolog(&prolog);
        let handoff_ptr = crate::entry_handoff() as u64;

        let init_early_log = |console: &mut Ns16550| {
            if console.init().is_ok() {
                // SAFETY: `early_console` lives on `run_q35`'s stack frame for
                // the rest of the boot and is replaced by `QemuQ35Mainstage::init_console`.
                unsafe { fstart_log::init(console) };
            }
        };

        if handoff_ptr != 0 {
            let valid = slot_layout.and_then(|expected_layout| {
                let ro_offset = prolog.ro_flash_offset()?;
                if !prolog.contains_handoff(
                    handoff_ptr,
                    core::mem::size_of::<ActiveSlotHandoff>() as u64,
                ) {
                    return None;
                }
                // SAFETY: `contains_handoff` confirmed `handoff_ptr` lies inside
                // the reserved, identity-mapped prolog handoff page.
                let handoff = unsafe { ActiveSlotHandoff::read_from_addr(handoff_ptr) }?;
                BootRegion::from_rw_handoff(handoff, expected_layout, flash_base, ro_offset)
            });
            if let Some(region) = valid {
                return region;
            }
            init_early_log(early_console);
            fstart_log::error!("qemu-q35: invalid slot handoff at {:#x}", handoff_ptr);
            fstart_arch::x86::boot::halt();
        }

        let Some(layout) = slot_layout else {
            return BootRegion::plain(ro_ffs);
        };

        init_early_log(early_console);
        let Some(ro_offset) = prolog.ro_flash_offset() else {
            fstart_log::error!("qemu-q35 ro: invalid RO flash offset");
            fstart_arch::x86::boot::halt();
        };
        let Some(stage) = stage_contract(&prolog) else {
            fstart_log::error!("qemu-q35 ro: invalid stage window");
            fstart_arch::x86::boot::halt();
        };

        let Some(trust) = fstart_stage::anchor::trust() else {
            fstart_log::error!("qemu-q35 ro: missing or invalid TrustBlock");
            fstart_arch::x86::boot::halt();
        };

        // SAFETY: writable pflash below RO (`flash_base..region_base`) is
        // identity-mapped uncached MMIO (ROM WP caching is only enabled later
        // in `mount_boot_media`).
        let mut pflash = unsafe { crate::pflash::Pflash::new(flash_base as usize, ro_offset) };
        let media = pflash.reader();
        let ro_policy = RoPolicy {
            flash_capacity: ro_offset,
            provisioned: false,
            tpm: TpmFloorPolicy::Disabled,
            rollback_nv_index: 0,
            stage,
            ro_below_floor: RoBelowFloorPolicy::default(),
        };
        let tpm: Option<&mut fstart_driver_tpm::tis::Tis<fstart_arch::x86::Udelay>> = None;
        let outcome = match fstart_stage::slot::ro::run(
            "qemu-q35 ro",
            layout,
            &trust,
            trust.minimum_security_version.get(),
            &ro_policy,
            &mut pflash,
            &media,
            tpm,
            &mut fstart_stage::slot::ro::verify_stored_stage,
        ) {
            Ok(outcome) => outcome,
            Err(halt) => {
                fstart_log::error!("qemu-q35 ro: halted ({})", halt.reason());
                fstart_arch::x86::boot::halt();
            }
        };

        match outcome {
            RoBoot::Ro(recovery) => {
                BootRegion::recovery(ro_ffs, recovery.handoff(layout), recovery.reason)
            }
            RoBoot::Rw(rw) => {
                let Some(slot_phys) = flash_base.checked_add(u64::from(rw.extent.offset)) else {
                    fstart_arch::x86::boot::halt();
                };
                let Some(stage_phys) = slot_phys.checked_add(rw.stage.offset) else {
                    fstart_arch::x86::boot::halt();
                };
                let stage_size = rw.stage.stored_size;
                let handoff_addr = prolog.handoff_addr();
                let handoff = rw.handoff(layout);
                // SAFETY: `handoff_addr` sits in the reserved prolog RAM span,
                // disjoint from the body image, BSS, heap, and stack.
                unsafe { handoff.write_to_addr(handoff_addr) };

                if running_at_alias() {
                    let tables_ptr = prolog.slot_alias_tables_addr()
                        as *mut fstart_arch::x86::boot::paging::XipAliasTables;
                    // SAFETY: `slot_alias_tables_addr` is a 4-page, 4 KiB-aligned
                    // buffer in reserved prolog RAM, disjoint from RO's live
                    // initial tables and from the body's writable RAM.
                    let build_res = unsafe {
                        (*tables_ptr).build_from_cr3(
                            fstart_arch::x86::boot::paging::read_cr3(),
                            crate::QEMU_Q35_XIP_ALIAS_VADDR,
                            stage_phys,
                            stage_size,
                        )
                    };
                    let Ok(new_cr3) = build_res else {
                        fstart_log::error!("qemu-q35 ro: failed to build slot XIP alias tables");
                        fstart_arch::x86::boot::halt();
                    };
                    fstart_log::info!(
                        "qemu-q35 ro: entering slot {} via XIP alias (phys={:#x} vaddr={:#x} size={:#x})",
                        rw.slot.name(),
                        stage_phys,
                        body_entry,
                        stage_size,
                    );
                    // SAFETY: the trampoline in PROLOG is identity mapped in
                    // both old and new CR3; `new_cr3` maps `body_entry` read-only
                    // to the verified slot stage; `handoff_addr` is outside BSS/stack.
                    unsafe { xip_alias_switch_and_jump(body_entry, handoff_addr, new_cr3) }
                } else {
                    fstart_log::info!(
                        "qemu-q35 ro: entering slot {} via load-and-jump (src={:#x} dst={:#x} size={:#x})",
                        rw.slot.name(),
                        stage_phys,
                        body_entry,
                        stage_size,
                    );
                    // SAFETY: the trampoline in PROLOG sits outside the DRAM
                    // body, `stage_phys..+stage_size` is verified flash outside
                    // DRAM, and `handoff_addr` is outside the body, BSS, and stack.
                    unsafe { load_and_jump(body_entry, stage_phys, stage_size, handoff_addr) }
                }
            }
        }
    }

    #[cfg(target_arch = "x86")]
    fn resolve_boot_region(
        config: &QemuQ35Config,
        _: &mut Ns16550,
    ) -> fstart_stage::slot::BootRegion {
        fstart_stage::slot::BootRegion::plain(fstart_core::description::Range::new(
            config.firmware_base,
            config.firmware_size,
        ))
    }

    /// The QEMU q35 stage: optional RO slot selection, console, memory map and
    /// ACPI from fw_cfg, boot media, PCI, display, MP and SMM, then the payload.
    /// QEMU boards have no board work; their `main` calls this.
    pub fn run_q35(config: &'static QemuQ35Config, console: Ns16550Config) -> ! {
        fstart_stage::anchor::initial_stage();
        let Ok(mut early_console) = Ns16550::new(console) else {
            fstart_arch::x86::boot::halt();
        };
        let region = resolve_boot_region(config, &mut early_console);
        let Ok(mut mainstage) = QemuQ35Mainstage::new(config, console, region) else {
            fstart_arch::x86::boot::halt();
        };
        use fstart_stage::step;
        step("console", || mainstage.init_console());
        step("memory_detect", || mainstage.detect_memory_and_tables());
        step("mount_boot_media", || mainstage.mount_boot_media());
        #[cfg(feature = "tpm")]
        step("tpm", || mainstage.init_tpm());
        step("bus_scan", || mainstage.init_pci());
        step("display", || mainstage.init_display());
        #[cfg(target_arch = "x86_64")]
        step("page_tables", || mainstage.map_memory());
        step("mp_smm", || mainstage.init_mp_smm());
        fstart_log::info!("qemu-q35 {}", crate::messages::READY);
        mainstage.hand_off()
    }
}
