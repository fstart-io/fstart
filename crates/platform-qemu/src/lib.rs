//! QEMU platform flows and QEMU-only hardware blocks.

#![no_std]

#[cfg(any(feature = "host", feature = "stage"))]
extern crate alloc;
extern crate ufmt;

#[cfg(all(
    feature = "stage",
    any(
        feature = "bundle-q35",
        not(any(target_arch = "x86", target_arch = "x86_64"))
    )
))]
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
/// Declare a board's stage `main`: `fstart_platform_qemu::entry!(main);`.
/// RISC-V boards that can launch CrabEFI also name the function OpenSBI
/// returns to: `entry!(main, sbi_resume: resume);`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        $crate::stage_runtime::stage_bin!(main: $main);
        // q35 starts at the reset vector.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        $crate::arch_runtime::x86_reset_entry!();
    };
    ($main:path, sbi_resume: $resume:path) => {
        $crate::stage_runtime::stage_bin!(main: $main, sbi_resume: $resume);
    };
}

/// Declare a DRAM-loaded x86_64 RW stage `main` (entered at `_start_ram`
/// after RO loads the stage via `load_bootstrap`).
#[macro_export]
macro_rules! ab_ram_entry {
    ($main:path) => {
        $crate::stage_runtime::stage_bin!(main: $main);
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
        all(feature = "virt-aarch64", target_arch = "aarch64"),
        all(feature = "armv7", target_arch = "arm"),
        all(feature = "virt-riscv64", target_arch = "riscv64")
    )
))]
mod virt_stage;
#[cfg(all(
    feature = "stage",
    any(
        all(feature = "virt-aarch64", target_arch = "aarch64"),
        all(feature = "armv7", target_arch = "arm"),
        all(feature = "virt-riscv64", target_arch = "riscv64")
    )
))]
pub use virt_stage::Virt;

#[cfg(all(feature = "bundle-sbsa", target_arch = "aarch64"))]
pub use sbsa::QemuSbsaMainstage;
#[cfg(all(feature = "stage", feature = "riscv64", target_arch = "riscv64"))]
pub use sifive_u::QemuSifiveUMainstage;
#[cfg(all(
    any(feature = "q35-ab-ro", feature = "q35-ab-ramstage"),
    target_arch = "x86_64"
))]
pub mod pflash;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod q35;
#[cfg(any(feature = "host", target_arch = "x86", target_arch = "x86_64"))]
pub mod q35_ab;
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

#[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
pub use stage::run_q35_ab_ramstage;
#[cfg(all(
    feature = "bundle-q35",
    any(target_arch = "x86", target_arch = "x86_64")
))]
pub use stage::{QemuQ35Mainstage, run_q35};

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_PLATFORM_NODE: &str = "q35";
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_FLASH_BASE: u64 = 0xff00_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_FLASH_SIZE: u64 = 0x0100_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_FFS_BASE: u64 = 0xff10_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_FFS_SIZE: u64 = 0x00ef_f000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_RAM_BASE: u64 = 0x0010_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_RAM_SIZE: u64 = 0x3ff0_0000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const QEMU_Q35_DATA_ADDR: u64 = 0x0100_0000;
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
    pub firmware_base: u64,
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
            firmware_base: QEMU_Q35_FFS_BASE,
            firmware_size: QEMU_Q35_FFS_SIZE,
        }
    }

    #[must_use]
    pub const fn build(self) -> Self {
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

    /// The board's verified `FSMM` handler image (`smm.bin`) from FFS, when
    /// present. `None` without an SMM image; MP setup then skips SMM
    /// relocation and SMRAM stays unlocked.
    fn smm_image() -> Option<&'static [u8]> {
        fstart_core::services::ffs_context::read_verified_asset(fstart_core::ffs::SMM_IMAGE_ASSET)
    }

    // The table loader's ALLOCATE alignments (64 for the tables blob, 16 for
    // the RSDP) are applied to offsets in this buffer, so the buffer itself
    // must be at least as aligned as any request.
    #[repr(C, align(4096))]
    struct AcpiBuffer([u8; QEMU_Q35_ACPI_BUFFER_SIZE]);
    static mut ACPI_BUFFER: AcpiBuffer = AcpiBuffer([0; QEMU_Q35_ACPI_BUFFER_SIZE]);

    #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
    struct Q35AbRuntime {
        session: fstart_stage::slot::rw::RwSession,
        policy: fstart_ffs::slot_state::UpdatePolicy<'static>,
    }

    pub struct QemuQ35Mainstage {
        config: &'static QemuQ35Config,
        console: Ns16550,
        fw_cfg: QemuFwCfg,
        hostbridge: Q35HostBridge,
        e820: E820State,
        acpi_rsdp: Option<u64>,
        framebuffer: Option<fstart_core::services::FramebufferInfo>,
        #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
        ab: Option<Q35AbRuntime>,
    }

    impl QemuQ35Mainstage {
        fn new(
            config: &'static QemuQ35Config,
            console: Ns16550Config,
            #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))] ab: Option<
                Q35AbRuntime,
            >,
        ) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                console: Ns16550::new(console).map_err(|_| ServiceError::HardwareError)?,
                fw_cfg: QemuFwCfg::new(config.fw_cfg),
                hostbridge: Q35HostBridge::new(config.hostbridge)?,
                e820: E820State::new(),
                acpi_rsdp: None,
                framebuffer: None,
                #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
                ab,
            })
        }

        fn init_console(&mut self) -> Result<(), ServiceError> {
            self.console
                .init()
                .map_err(|_| ServiceError::HardwareError)?;
            // SAFETY: the mainstage owns the console until payload handoff.
            unsafe { fstart_log::init(&self.console) };
            #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
            if let Some(ab) = &self.ab {
                let h = ab.session.handoff();
                fstart_log::info!(
                    "qemu-q35-ab {} (slot={} fw={} sec={} floor={} trial={} sync={} last_ver={} last_status={})",
                    crate::messages::RAMSTAGE_ENTERED,
                    ab.session.running_slot().name(),
                    h.fw_version.get(),
                    h.sec_version.get(),
                    h.effective_floor.get(),
                    h.trial_active,
                    h.sync_pending,
                    h.last_attempt_ver.get(),
                    h.last_attempt_status.get(),
                );
                fstart_log::info!(
                    "qemu-q35-ab ramstage: slot={} fw={} sec={} floor={} trial={} sync={} last_ver={} last_status={}",
                    ab.session.running_slot().name(),
                    h.fw_version.get(),
                    h.sec_version.get(),
                    h.effective_floor.get(),
                    h.trial_active,
                    h.sync_pending,
                    h.last_attempt_ver.get(),
                    h.last_attempt_status.get(),
                );
                return Ok(());
            }
            fstart_log::info!(
                "qemu-q35 {} (monolithic)",
                crate::messages::RAMSTAGE_ENTERED
            );
            Ok(())
        }

        fn detect_memory_and_tables(&mut self) -> Result<(), ServiceError> {
            self.fw_cfg.init()?;
            let count = self.fw_cfg.detect_memory(self.e820.entries_mut())?;
            let total = self.fw_cfg.total_ram_bytes()?;
            self.e820.set_detected(count, total)?;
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
            let tables =
                unsafe { fstart_arch::x86::boot::paging::IdentityTables::build(ram.chain(bars))? };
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
            let mp = fstart_arch::x86::mp::mp_init(&fstart_arch::x86::mp::MpConfig {
                cpu_drivers: &drivers,
                num_cpus,
                max_cpus,
            })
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
            static mut TIS: Option<Tis<fstart_arch::x86::Udelay>> = None;
            // SAFETY: QEMU decodes the TIS window when it describes a TPM,
            // and nothing else drives it.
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
            // SAFETY: single-threaded init; the slot is written once.
            let tis = unsafe { (*core::ptr::addr_of_mut!(TIS)).insert(tis) };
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
                Ok(_) => {
                    #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
                    if let Some(ab) = &self.ab {
                        fstart_tcg::measure_crtm_version(fstart_stage::tcg::CRTM_VERSION);
                        // SAFETY: RO flash (`system.flash0`, readonly=on) is mapped at Q35_AB_RO_BASE.
                        let ro_flash = unsafe {
                            core::slice::from_raw_parts(
                                crate::q35_ab::Q35_AB_RO_BASE as *const u8,
                                crate::q35_ab::Q35_AB_RO_SIZE as usize,
                            )
                        };
                        fstart_tcg::measure_blob(
                            0,
                            fstart_tcg::event::EV_S_CRTM_CONTENTS,
                            "ro-flash",
                            crate::q35_ab::Q35_AB_RO_BASE,
                            ro_flash,
                        );
                        ab.session.measure_tpm(crate::q35_ab::Q35_AB_HANDOFF_ADDR);
                        return Ok(());
                    }
                    fstart_stage::tcg::measure_srtm(fstart_stage::tcg::CRTM_VERSION, "stage");
                }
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
            #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
            if self.ab.is_none() {
                fstart_arch::x86::boot::enable_boot_media_rom_cache();
            }
            #[cfg(not(all(feature = "q35-ab-ramstage", target_arch = "x86_64")))]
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
            #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
            if let Some(ab) = &self.ab {
                use fstart_core::services::boot_media::MemoryMapped;
                let extent = ab
                    .session
                    .layout()
                    .extent(ab.session.running_slot())
                    .ok_or(ServiceError::InvalidParam)?;
                let slot_base = crate::q35_ab::Q35_AB_FLASH_BASE + u64::from(extent.offset);
                let slot_size = extent.size as usize;
                let policy = fstart_stage::boot::MemoryPolicy {
                    writable: &writable,
                    reserved: &reserved,
                    entry_alignment: 1,
                };
                let codec = const { fstart_stage::boot::codec(crate::compression::PAYLOAD) };
                // SAFETY: BSP-only, before payload loading; e820 windows cover all RAM.
                unsafe { fstart_stage::directory::set_load_policy(&policy, codec) }
                    .map_err(|_| ServiceError::InvalidParam)?;
                // SAFETY: active RW slot inside Q35 pflash1 window (Read Array mode).
                let media = unsafe { MemoryMapped::from_raw_addr(slot_base, slot_size) };
                let auth = ab
                    .session
                    .authenticate_slot_media(&media, u64::from(extent.size))
                    .map_err(|_| ServiceError::InvalidParam)?;
                // SAFETY: DRAM heap is initialized and `auth` was just verified against RO's TrustBlock.
                unsafe {
                    fstart_stage::directory::install_directory_context(&media, *auth.directory())
                }
                .map_err(|_| ServiceError::InvalidParam)?;
                static AB_MARKER: [u8; 4] = *b"Q3AB";
                fstart_core::services::ffs_context::set_memory_mapped(
                    &AB_MARKER,
                    slot_base,
                    u64::from(extent.size),
                );
                return Ok(());
            }
            // The FFS image sits at the firmware base with the locator
            // bounding its packed size; the window's erased tail stays out
            // of the authenticated view.
            crate::boot::install_packed(
                &writable,
                &reserved,
                self.config.firmware_base,
                self.config.firmware_size,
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
            let mut description = Description::new(
                self.e820.entries(),
                Range::new(self.config.firmware_base, self.config.firmware_size),
            );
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
            #[allow(unused_mut)]
            let mut placement = Placement::default();
            // SAFETY: fstart programs PAM0-6 to DRAM during PCI init and keeps
            // nothing in the legacy shadow; the window is a firmware static
            // that only the launcher touches.
            #[cfg(feature = "payload-coreboot")]
            {
                placement.coreboot_window = Some(unsafe {
                    fstart_payload::coreboot::Window::new(
                        core::ptr::addr_of!(COREBOOT_WINDOW) as u64,
                        COREBOOT_WINDOW_SIZE,
                    )
                });
            }
            #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
            if let Some(ab) = &self.ab {
                use crate::pflash::{Pflash, SharedPflash};
                use crate::q35_ab::{
                    BUILD_CAPSULE_TRUST_CERT, Q35_AB_FLASH_BASE, Q35_AB_NVRAM_OFFSET,
                    Q35_AB_NVRAM_SIZE, Q35_AB_RW_SIZE,
                };
                use fstart_payload::ab::AbLaunchConfig;

                #[cfg(feature = "fail-trial")]
                if ab.session.trial().trial_active {
                    fstart_log::warn!(
                        "qemu-q35-ab ramstage: simulating broken trial before confirmation -> cold reset"
                    );
                    fstart_log::flush();
                    fstart_arch::x86::boot::full_reset();
                }

                // SAFETY: Q35 maps writable RW pflash1 uncached at Q35_AB_FLASH_BASE..+Q35_AB_RW_SIZE.
                let full_pflash =
                    unsafe { Pflash::new(Q35_AB_FLASH_BASE as usize, Q35_AB_RW_SIZE) };
                let (nvram_region, ab_pflash) = full_pflash
                    .split_low_sub_region(Q35_AB_NVRAM_OFFSET + Q35_AB_NVRAM_SIZE)
                    .unwrap_or_else(|_| {
                        fstart_log::error!("qemu-q35-ab ramstage: invalid NVRAM subregion");
                        fstart_arch::x86::boot::halt();
                    });
                let rw_pflash = spin::Mutex::new(ab_pflash);

                #[cfg(feature = "tpm")]
                self.ensure_ab_tpm_platform_locked(
                    ab.session.handoff().tpm_present != 0,
                    cfg!(feature = "payload-uefi"),
                );

                let trust_certs: alloc::vec::Vec<&[u8]> = ab
                    .policy
                    .capsule_trust_certs
                    .iter()
                    .copied()
                    .chain(BUILD_CAPSULE_TRUST_CERT)
                    .collect();

                #[allow(unused_mut)]
                let mut handoff = Handoff::new(description, placement);

                #[cfg(feature = "payload-uefi")]
                let mut varstore = fstart_payload::crabefi::settings::FlashStorage::new(
                    nvram_region,
                    Q35_AB_NVRAM_SIZE,
                    crate::pflash::PFLASH_SECTOR_SIZE,
                    true,
                );
                #[cfg(not(feature = "payload-uefi"))]
                let _ = nvram_region;
                #[cfg(feature = "payload-uefi")]
                {
                    handoff.variable_storage = Some(&mut varstore);
                }

                fstart_log::info!("qemu-q35-ab {}", crate::messages::READY);
                fstart_payload::ab::boot(
                    &ab.session,
                    handoff,
                    AbLaunchConfig {
                        label: "qemu-q35-ab ramstage",
                        flash_capacity: Q35_AB_RW_SIZE,
                        ab_flash_base: 0,
                        firmware_guid: ab.policy.firmware_guid,
                        lowest_supported_version: ab.policy.lowest_supported_version,
                        trust_certs: &trust_certs,
                        make_flash: || Ok(SharedPflash(&rw_pflash)),
                        lock_ab: || {
                            fstart_log::info!("qemu-q35-ab ramstage: A/B flash write-locked");
                            Ok(())
                        },
                        lock_all: || Ok(()),
                        _flash: core::marker::PhantomData,
                    },
                )
            }

            fstart_log::info!("qemu-q35 {}", crate::messages::READY);
            fstart_payload::boot(Handoff::new(description, placement), ())
        }

        #[cfg(all(feature = "q35-ab-ramstage", feature = "tpm", target_arch = "x86_64"))]
        fn ensure_ab_tpm_platform_locked(&self, tpm_present: bool, uefi_payload: bool) {
            if !tpm_present {
                return;
            }
            if fstart_tcg::log().is_some() {
                if !uefi_payload && fstart_tcg::handoff(fstart_tcg::Handoff::Final).is_err() {
                    fstart_log::error!(
                        "qemu-q35-ab ramstage: failed to finalize/lock TPM before payload"
                    );
                    fstart_arch::x86::boot::halt();
                }
                return;
            }
            use fstart_driver_tpm::tis::{self, Tis};
            // SAFETY: QEMU decodes TIS at 0xfed4_0000 when a TPM is present.
            let mut tis = unsafe { Tis::new(tis::BASE, fstart_arch::x86::Udelay) };
            if tis.probe().is_none() || tis.is_crb() {
                fstart_log::error!("qemu-q35-ab ramstage: TPM disappeared before platform lock");
                fstart_arch::x86::boot::halt();
            }
            if fstart_driver_tpm::tpm20::lock_platform_hierarchy(&mut tis).is_err() {
                fstart_log::error!("qemu-q35-ab ramstage: TPM platform hierarchy lock failed");
                fstart_arch::x86::boot::halt();
            }
        }
    }

    fn run_q35_inner(mut mainstage: QemuQ35Mainstage) -> ! {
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
        mainstage.hand_off()
    }

    /// The QEMU q35 stage: console, memory map and ACPI from fw_cfg, boot
    /// media, PCI, display, MP and SMM, then the payload. QEMU boards have
    /// no board work; their `main` calls this.
    pub fn run_q35(config: &'static QemuQ35Config, console: Ns16550Config) -> ! {
        fstart_stage::anchor::initial_stage();
        let Ok(mainstage) = QemuQ35Mainstage::new(
            config,
            console,
            #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
            None,
        ) else {
            fstart_arch::x86::boot::halt();
        };
        run_q35_inner(mainstage)
    }

    /// The QEMU q35 A/B RW ramstage: runs the same [`QemuQ35Mainstage`] flow
    /// as monolithic `qemu-q35`, backed by RO's [`ActiveSlotHandoff`].
    #[cfg(all(feature = "q35-ab-ramstage", target_arch = "x86_64"))]
    pub fn run_q35_ab_ramstage(
        config: &'static QemuQ35Config,
        policy: fstart_ffs::slot_state::UpdatePolicy<'static>,
        console: Ns16550Config,
    ) -> ! {
        // SAFETY: RO wrote ActiveSlotHandoff at Q35_AB_HANDOFF_ADDR before jumping.
        let Some(handoff) = (unsafe {
            fstart_stage::slot::ActiveSlotHandoff::read_from_addr(
                crate::q35_ab::Q35_AB_HANDOFF_ADDR,
            )
        }) else {
            fstart_arch::x86::boot::halt();
        };
        let Some(session) = fstart_stage::slot::rw::RwSession::from_handoff(handoff) else {
            fstart_arch::x86::boot::halt();
        };
        let Ok(mainstage) =
            QemuQ35Mainstage::new(config, console, Some(Q35AbRuntime { session, policy }))
        else {
            fstart_arch::x86::boot::halt();
        };
        run_q35_inner(mainstage)
    }
}
