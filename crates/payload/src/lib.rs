#![no_std]

// Only the launchers that allocate link alloc; both select the stage heap.
#[cfg(any(feature = "crabefi-basic", feature = "tcg"))]
extern crate alloc as heap;

// The launchers load through the stage crate's verified loaders; a build
// with only the halt launcher calls none of them.
use fstart_stage as _;

pub use fstart_core::description::{AcpiTables, Description, PciRootInfo, Range};

#[cfg(feature = "crabefi-basic")]
pub use fstart_boot::{crabefi, machine};
#[cfg(all(feature = "coreboot", any(target_arch = "x86", target_arch = "x86_64")))]
pub mod coreboot;
#[cfg(feature = "elf")]
pub mod elf;

#[derive(Clone, Copy, Default)]
pub struct Placement {
    /// Linux kernel load address (Arm, RISC-V).
    pub kernel: u64,
    /// Where the payload's device tree is prepared (Arm, RISC-V).
    pub device_tree: u64,
    /// SBI or BL31 firmware: its load address and the RAM it keeps.
    pub firmware: Range,
    /// Boot hart (RISC-V).
    pub hart_id: u64,
    pub bootargs: &'static str,
    /// RAM for coreboot payload files and tables (x86).
    #[cfg(feature = "coreboot")]
    pub coreboot_window: Option<crate::coreboot::Window>,
}

pub struct Handoff<'a> {
    pub description: Description<'a>,
    pub placement: Placement,
    #[cfg(feature = "crabefi-basic")]
    pub uefi: crate::crabefi::UefiServices<'a>,
}

impl<'a> Handoff<'a> {
    #[must_use]
    pub fn new(description: Description<'a>, placement: Placement) -> Self {
        Self {
            description,
            placement,
            #[cfg(feature = "crabefi-basic")]
            uefi: Default::default(),
        }
    }

    /// Attach persistent UEFI variable storage, an optional warm-reset
    /// deferred-write journal, and optional CFR settings (with an optional
    /// CMOS backing store) to the handoff.
    #[cfg(feature = "crabefi-basic")]
    pub fn attach_uefi_options<S>(
        &mut self,
        storage: Option<S>,
        deferred_buffer: Option<Range>,
        options: Option<(
            &fstart_options::Report,
            Option<fstart_options::cmos::Cmos<&'static (dyn fstart_options::cmos::Ram + Sync)>>,
        )>,
    ) where
        S: crate::crabefi::StorageBackend + 'static,
    {
        if let Some((report, cmos)) = options {
            self.uefi.settings = Some(crate::crabefi::settings::FirmwareSettings {
                cfr: fstart_options::cfr::encode(report),
                cmos,
            });
        }
        if let Some(storage) = storage {
            self.uefi.variable_storage =
                Some(heap::boxed::Box::leak(heap::boxed::Box::new(storage)));
            if let Some(deferred) = deferred_buffer {
                self.uefi.deferred_buffer = Some(deferred);
            }
        }
    }
}

pub struct HaltPayload;

impl HaltPayload {
    #[inline]
    pub fn boot(_: Handoff<'_>) -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
}

#[cfg(feature = "linux")]
pub struct LinuxPayload;

/// Verified Linux kernel, optional firmware, and prepared FDT ready to jump.
#[cfg(feature = "linux")]
pub struct LoadedLinux {
    params: fstart_core::services::BootLinuxParams<'static>,
}

#[cfg(feature = "linux")]
impl LoadedLinux {
    #[inline]
    pub fn boot(self) -> ! {
        launch_linux(&self.params)
    }
}

#[cfg(feature = "linux")]
impl LinuxPayload {
    #[inline]
    pub fn boot(handoff: Handoff<'_>) -> ! {
        Self::load(handoff).boot()
    }

    #[inline]
    pub fn load(handoff: Handoff<'_>) -> LoadedLinux {
        use fstart_stage::fixed_helpers::PayloadBoot;

        let (description, placement) = (handoff.description, handoff.placement);
        let Some(ram) = description.ram() else {
            fstart_log::error!("Linux payload: no RAM described");
            halt_linux();
        };
        let mut boot = PayloadBoot::new(description.device_tree.unwrap_or(0));
        let loaded = if placement.firmware.base == 0 {
            boot.load_kernel()
        } else {
            boot.load_firmware_and_kernel()
        };
        if loaded.is_err()
            // Without a device tree from the boot ROM or emulator, the FFS
            // carries the board's.
            || (description.device_tree.is_none() && boot.load_fdt(placement.device_tree).is_err())
            || boot
                .prepare_fdt(placement.device_tree, placement.bootargs, ram.base, ram.size)
                .is_err()
        {
            fstart_log::error!("Linux payload: FFS payload load failed");
            halt_linux();
        }

        let Ok(params) = boot.checked_boot_params(
            placement.kernel,
            placement.firmware.base,
            placement.hart_id,
            placement.bootargs,
        ) else {
            fstart_log::error!("Linux payload: configured entry was not verified");
            halt_linux();
        };
        LoadedLinux { params }
    }
}

#[cfg(feature = "linux")]
fn halt_linux() -> ! {
    #[cfg(target_arch = "riscv64")]
    fstart_arch::riscv64::halt();
    #[cfg(target_arch = "aarch64")]
    fstart_arch::aarch64::halt();
    #[cfg(target_arch = "arm")]
    fstart_arch::halt();
    #[cfg(not(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "arm")))]
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(feature = "linux")]
fn launch_linux(params: &fstart_core::services::BootLinuxParams<'_>) -> ! {
    #[cfg(target_arch = "riscv64")]
    fstart_arch::riscv64::boot_linux(params);
    #[cfg(target_arch = "aarch64")]
    fstart_arch::aarch64::boot_linux(params);
    #[cfg(target_arch = "arm")]
    fstart_arch::armv7::boot_linux(params);
    #[cfg(not(any(target_arch = "riscv64", target_arch = "aarch64", target_arch = "arm")))]
    {
        let _ = params;
        halt_linux()
    }
}

#[cfg(all(feature = "crabefi-basic", target_arch = "aarch64"))]
pub struct Aarch64UefiPayload;

/// Verified BL31 image, FDT, and pre-collected static regions ready for BL31.
#[cfg(all(feature = "crabefi-basic", target_arch = "aarch64"))]
pub struct LoadedAarch64Uefi<'a> {
    boot: fstart_stage::fixed_helpers::PayloadBoot,
    entry: u64,
    description: Description<'a>,
    services: crate::crabefi::UefiServices<'a>,
    static_entries: heap::vec::Vec<crate::crabefi::MemoryRegion>,
}

/// Post-BL31 EL2 state ready for optional platform device setup and CrabEFI.
#[cfg(all(feature = "crabefi-basic", target_arch = "aarch64"))]
pub struct El2Aarch64Uefi<'a> {
    boot: fstart_stage::fixed_helpers::PayloadBoot,
    description: Description<'a>,
    services: crate::crabefi::UefiServices<'a>,
    static_entries: heap::vec::Vec<crate::crabefi::MemoryRegion>,
}

#[cfg(all(feature = "crabefi-basic", target_arch = "aarch64"))]
impl<'a> LoadedAarch64Uefi<'a> {
    /// Run BL31 and return at EL2. Does not allocate or log so platforms that
    /// disable their EL3 MMU before calling this can install their EL2 map
    /// immediately on return.
    #[inline(always)]
    pub fn enter_el2(self) -> El2Aarch64Uefi<'a> {
        fstart_arch::aarch64::boot_bl31_and_resume(self.entry, self.boot.fdt_addr());
        El2Aarch64Uefi {
            boot: self.boot,
            description: self.description,
            services: self.services,
            static_entries: self.static_entries,
        }
    }
}

#[cfg(all(feature = "crabefi-basic", target_arch = "aarch64"))]
impl<'a> El2Aarch64Uefi<'a> {
    #[must_use]
    pub const fn fdt_addr(&self) -> u64 {
        self.boot.fdt_addr()
    }

    pub fn description_mut(&mut self) -> &mut Description<'a> {
        &mut self.description
    }

    pub fn services_mut(&mut self) -> &mut crate::crabefi::UefiServices<'a> {
        &mut self.services
    }

    pub fn push_region(&mut self, region: crate::crabefi::MemoryRegion) {
        self.static_entries.push(region);
    }

    #[inline]
    pub fn launch(mut self) -> ! {
        use crate::crabefi::{MemoryType, UefiLaunchConfig};

        fstart_log::info!("aarch64 uefi: BL31 returned, launching CrabEFI");

        // SAFETY: QEMU or FFS supplied this FDT and any EL2 patches are
        // complete; it remains valid through CrabEFI.
        let fdt = unsafe { self.boot.fdt_bytes() };
        // SAFETY: FDT header lives at the same stable address.
        if let Some((base, size)) = unsafe { self.boot.fdt_reservation() } {
            self.static_entries.push(machine::region(
                Range::new(base, size),
                MemoryType::Reserved,
            ));
        }

        let ecam = machine::ecam_regions(&self.description);
        crate::crabefi::launch_uefi(
            UefiLaunchConfig {
                acpi_s5: self.description.acpi_s5,
                acpi_devices: &[],
                console: self.description.console,
                framebuffer: self.description.framebuffer,
                acpi_rsdp: None,
                acpi_log: None,
                smbios: None,
                fdt,
                ecam_regions: &ecam,
                services: self.services,
            },
            self.description.memory,
            &self.static_entries,
        )
    }
}

#[cfg(all(feature = "crabefi-basic", target_arch = "aarch64"))]
impl Aarch64UefiPayload {
    #[inline]
    pub fn boot(handoff: Handoff<'_>) -> ! {
        Self::load(handoff).enter_el2().launch()
    }

    #[inline]
    pub fn load(handoff: Handoff<'_>) -> LoadedAarch64Uefi<'_> {
        use fstart_stage::fixed_helpers::PayloadBoot;

        let (description, placement, services) =
            (handoff.description, handoff.placement, handoff.uefi);
        let Some(ram) = description.ram() else {
            fstart_log::error!("AArch64 UEFI payload: no RAM described");
            fstart_arch::aarch64::halt();
        };
        let mut boot = PayloadBoot::new(description.device_tree.unwrap_or(0));
        if boot.load_firmware().is_err()
            || (description.device_tree.is_none()
                && placement.device_tree != 0
                && (boot.load_fdt(placement.device_tree).is_err()
                    || boot
                        .prepare_fdt(
                            placement.device_tree,
                            placement.bootargs,
                            ram.base,
                            ram.size,
                        )
                        .is_err()))
        {
            fstart_log::error!("AArch64 UEFI payload: FFS payload load failed");
            fstart_arch::aarch64::halt();
        }

        let Ok(entry) = boot.checked_firmware_entry(placement.firmware.base) else {
            fstart_log::error!("AArch64 UEFI payload: configured BL31 entry was not verified");
            fstart_arch::aarch64::halt();
        };
        // Collect static regions while the MMU is still on.
        let static_entries = static_regions(&description);
        LoadedAarch64Uefi {
            boot,
            entry,
            description,
            services,
            static_entries,
        }
    }
}

#[cfg(all(
    feature = "crabefi-basic",
    any(target_arch = "aarch64", target_arch = "riscv64")
))]
fn static_regions(description: &Description<'_>) -> heap::vec::Vec<crate::crabefi::MemoryRegion> {
    use machine::{MemoryType, region};
    description
        .reserved
        .iter()
        .map(|&range| region(range, MemoryType::Reserved))
        .chain(
            description
                .mmio
                .iter()
                .map(|&range| region(range, MemoryType::Mmio)),
        )
        .collect()
}

#[cfg(all(feature = "crabefi-basic", target_arch = "riscv64"))]
pub struct Riscv64UefiPayload;

#[cfg(all(feature = "crabefi-basic", target_arch = "riscv64"))]
impl Riscv64UefiPayload {
    #[inline]
    pub fn boot(handoff: Handoff<'_>, confirm: impl FnOnce()) -> ! {
        use fstart_stage::fixed_helpers::PayloadBoot;

        let placement = handoff.placement;
        let dtb_addr = fstart_arch::riscv64::boot_dtb_addr();
        let mut boot = PayloadBoot::new(dtb_addr);
        if boot.load_firmware().is_err() {
            fstart_log::error!("RISC-V UEFI payload: OpenSBI load failed");
            fstart_arch::riscv64::halt();
        }

        let info = fstart_arch::riscv64::FwDynamicInfo::new(
            fstart_arch::riscv64::sbi_resume_trampoline(),
            fstart_arch::riscv64::boot_hart_id(),
        );
        let Ok(entry) = boot.checked_firmware_entry(placement.firmware.base) else {
            fstart_log::error!("RISC-V UEFI payload: configured OpenSBI entry was not verified");
            fstart_arch::riscv64::halt();
        };
        // OpenSBI adds DTB properties/reservations. Give it the dedicated
        // writable workspace, not QEMU's exactly bounded source blob. On
        // return, copy_fdt_to_workspace accepts growth only within that same
        // registered capacity; do not relax the original source bound.
        let Ok(used) = fstart_stage::copy_fdt_to_workspace(boot.fdt_addr(), placement.device_tree)
        else {
            fstart_log::error!("RISC-V UEFI payload: bounded FDT preparation failed");
            fstart_arch::riscv64::halt();
        };
        let capacity = fstart_stage::fdt_workspace_capacity();
        // Keep working room for the supported OpenSBI image's DTB fixups.
        if (used as u64)
            .checked_add(8192)
            .is_none_or(|end| end > capacity)
        {
            fstart_log::error!("RISC-V UEFI payload: insufficient FDT workspace slack");
            fstart_arch::riscv64::halt();
        }
        confirm();
        fstart_arch::riscv64::boot_sbi(
            entry,
            fstart_arch::riscv64::boot_hart_id(),
            placement.device_tree,
            &info,
        )
    }

    pub fn resume_sbi(handoff: Handoff<'_>, hart_id: u64, dtb_addr: u64) -> ! {
        use crate::crabefi::{MemoryType, UefiLaunchConfig};

        let (description, placement) = (handoff.description, handoff.placement);
        if description.ram().is_none() {
            fstart_log::error!("RISC-V UEFI payload: no RAM described");
            fstart_arch::riscv64::halt();
        }
        let Ok(fdt_size) = fstart_stage::copy_fdt_to_workspace(dtb_addr, placement.device_tree)
        else {
            fstart_log::error!("RISC-V UEFI payload: bounded FDT copy failed");
            fstart_arch::riscv64::halt();
        };
        // SAFETY: bounded copy validated and initialized the dedicated workspace;
        // this flow makes no further mutations before passing it to CrabEFI.
        let fdt =
            unsafe { core::slice::from_raw_parts(placement.device_tree as *const u8, fdt_size) };
        crate::crabefi::set_riscv_boot_hartid(hart_id);

        let ecam = machine::ecam_regions(&description);
        // OpenSBI stays resident in the RAM it was loaded to.
        let mut static_entries = static_regions(&description);
        static_entries.push(machine::region(placement.firmware, MemoryType::Reserved));
        let aligned_size = (fdt.len() as u64 + 0xfff) & !0xfff;
        static_entries.push(machine::region(
            Range::new(placement.device_tree, aligned_size),
            MemoryType::Reserved,
        ));
        crate::crabefi::launch_uefi(
            UefiLaunchConfig {
                acpi_s5: description.acpi_s5,
                acpi_devices: &[],
                console: description.console,
                framebuffer: description.framebuffer,
                acpi_rsdp: None,
                acpi_log: None,
                smbios: None,
                fdt: Some(fdt),
                ecam_regions: &ecam,
                services: handoff.uefi,
            },
            description.memory,
            &static_entries,
        )
    }
}

#[cfg(all(feature = "linux", any(target_arch = "x86", target_arch = "x86_64")))]
pub struct X86LinuxPayload;

#[cfg(all(feature = "linux", any(target_arch = "x86", target_arch = "x86_64")))]
impl X86LinuxPayload {
    #[inline]
    pub fn boot(handoff: Handoff<'_>, confirm: impl FnOnce()) -> ! {
        let description = handoff.description;
        use fstart_stage::fixed_helpers::PayloadBoot;

        let Some(manifest_bytes) = fstart_core::services::ffs_context::read_verified_asset(
            fstart_core::payload_manifest::X86_LINUX_MANIFEST_ASSET,
        ) else {
            halt_x86_linux("no verified x86 Linux payload manifest");
        };
        let Some(config) = fstart_core::payload_manifest::X86LinuxManifest::decode(manifest_bytes)
        else {
            halt_x86_linux("invalid x86 Linux payload manifest");
        };
        let mut boot = PayloadBoot::new(0);
        // fstart boots Linux itself: it ends the pre-OS phase (separators,
        // TPM locked) and then measures the kernel into PCR 4 as it loads
        // it, like a boot manager.
        #[cfg(feature = "tcg")]
        fstart_stage::tcg::handoff(fstart_stage::tcg::Handoff::Final);
        let kernel = fstart_stage::boot::Measurement {
            log: fstart_stage::boot::measurement_log(),
            event: fstart_stage::boot::Event {
                pcr: 4,
                kind: fstart_core::services::measure::kind::EV_EFI_PLATFORM_FIRMWARE_BLOB2,
                description: "",
                base: 0,
            },
        };
        if boot.load_kernel_measured(&kernel).is_err() {
            halt_x86_linux("kernel payload load failed");
        }
        fstart_log::info!(
            "x86 Linux payload: kernel loaded at {:#x}",
            boot.kernel_addr()
        );
        // An absent RSDP is passed as zero: the kernel then finds no ACPI
        // tables, which is better than handing it a wrong address.
        let rsdp = description.acpi.map_or(0, |acpi| acpi.rsdp);
        let Ok(params) = boot.x86_boot_params(
            config.kernel_load_addr,
            config.zero_page_addr,
            rsdp,
            description.memory,
            config.bootargs,
            config.print_x86_mtrrs,
        ) else {
            halt_x86_linux("configured entry was not verified");
        };
        #[cfg(feature = "tcg")]
        measure_x86_linux_cmdline(config.bootargs);
        fstart_stage::timestamps::handoff();
        fstart_arch::x86::boot::boot_linux_with_handoff(&params, || {
            confirm();
            #[cfg(feature = "acpi-log")]
            if let Some(log) = description.acpi.and_then(|acpi| acpi.log) {
                // SAFETY: platform reserved this identity-mapped FLOG ACPI table
                // inside the sealed ACPI store entry; this runs right before
                // entering Linux after all firmware diagnostics have been logged.
                unsafe {
                    fstart_acpi::flog::refresh(log, fstart_acpi::flog::Snapshot::Final);
                }
            }
        })
    }
}

/// After the kernel, the command line, as Linux's EFI stub measures its
/// load options: a tagged event in PCR 9 over the UCS-2 string with its
/// terminating NUL, so a verifier recomputes it the same way for both.
#[cfg(all(
    feature = "tcg",
    feature = "linux",
    any(target_arch = "x86", target_arch = "x86_64")
))]
fn measure_x86_linux_cmdline(bootargs: &str) {
    use fstart_stage::tcg::event::{EV_EVENT_TAG, EventData};
    /// `LOAD_OPTIONS_EVENT_TAG_ID` of the Linux EFI stub.
    const LOAD_OPTIONS_TAG: u32 = 0x8F3B_22ED;
    let load_options: heap::vec::Vec<u8> = bootargs
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    fstart_tcg::measure(
        9,
        EV_EVENT_TAG,
        &load_options,
        EventData::tagged(LOAD_OPTIONS_TAG, b"LOADED_IMAGE::LoadOptions\0").as_bytes(),
    );
    fstart_stage::tcg::check();
}

#[cfg(all(feature = "linux", any(target_arch = "x86", target_arch = "x86_64")))]
fn halt_x86_linux(reason: &str) -> ! {
    fstart_log::error!("x86 Linux payload: {}", reason);
    fstart_arch::x86::boot::halt()
}

/// The payload `--payload` selected. fbuild enables at most one launcher
/// feature per stage; with none, the stage halts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected {
    Halt,
    Linux,
    Uefi,
    Bios,
    Coreboot,
    Elf,
}

const LAUNCHERS: u8 = cfg!(feature = "linux") as u8
    + cfg!(feature = "crabefi-basic") as u8
    + cfg!(feature = "crabios") as u8
    + cfg!(feature = "coreboot") as u8
    + cfg!(feature = "elf") as u8;
const _: () = assert!(LAUNCHERS < 2, "enable one payload launcher per stage");
const _: () = assert!(
    !cfg!(feature = "crabios") || cfg!(any(target_arch = "x86", target_arch = "x86_64")),
    "crabios is an x86 BIOS"
);

pub const SELECTED: Selected = if cfg!(feature = "crabefi-basic") {
    Selected::Uefi
} else if cfg!(feature = "linux") {
    Selected::Linux
} else if cfg!(feature = "crabios") {
    Selected::Bios
} else if cfg!(feature = "coreboot") {
    Selected::Coreboot
} else if cfg!(feature = "elf") {
    Selected::Elf
} else {
    Selected::Halt
};

/// Boot the [`SELECTED`] payload.
#[inline]
pub fn boot(handoff: Handoff<'_>) -> ! {
    boot_and_confirm(handoff, || ())
}

/// [`boot`], with `confirm` run when the payload is loaded and verified, right
/// before the jump to it. A damaged payload halts before that. Inlined like the
/// launchers: each stage has one, and its handoff need not be built in memory.
#[inline]
pub fn boot_and_confirm(handoff: Handoff<'_>, confirm: impl FnOnce()) -> ! {
    cfg_select! {
        all(feature = "crabefi-basic", target_arch = "aarch64") => {
            let loaded = Aarch64UefiPayload::load(handoff);
            confirm();
            loaded.enter_el2().launch()
        }
        all(feature = "crabefi-basic", target_arch = "riscv64") => {
            Riscv64UefiPayload::boot(handoff, confirm)
        }
        all(feature = "crabefi-basic", target_arch = "x86_64") => {
            X86UefiPayload::boot(handoff, confirm)
        }
        all(feature = "linux", any(target_arch = "x86", target_arch = "x86_64")) => {
            X86LinuxPayload::boot(handoff, confirm)
        }
        feature = "linux" => {
            let loaded = LinuxPayload::load(handoff);
            confirm();
            loaded.boot()
        }
        all(feature = "crabios", any(target_arch = "x86", target_arch = "x86_64")) => {
            X86BiosPayload::boot(handoff, confirm)
        }
        all(feature = "coreboot", any(target_arch = "x86", target_arch = "x86_64")) => {
            crate::coreboot::X86CorebootPayload::boot(handoff, confirm)
        }
        feature = "elf" => crate::elf::ElfPayload::boot(handoff, confirm),
        _ => {
            confirm();
            HaltPayload::boot(handoff)
        }
    }
}

/// Slot writes on the way to a payload. Authority comes from the platform,
/// not the CPU architecture or the selected payload.
#[cfg(any(
    feature = "crabefi",
    all(target_pointer_width = "64", target_os = "none")
))]
pub mod slots {
    use super::{Handoff, boot};
    use fstart_core::services::{FlashRegion, ProtectionLayout, ServiceError};
    use fstart_stage::slot::{BootRegion, UpdateTable, ro::SlotContract, tries};

    pub struct Writer<F> {
        /// The flash from offset zero, as RO's slot layout counts.
        pub flash: F,
        /// Retire this writer before external code runs.
        pub lock: fn(&mut F) -> Result<(), ServiceError>,
    }

    struct Geometry {
        layout: ProtectionLayout,
        origin: u32,
        capacity: u32,
        contract: SlotContract,
    }

    /// ACPI and payload delivery share the selected region and the verified writer.
    pub struct Authority<F> {
        region: BootRegion,
        access: Access<F>,
    }

    // Keep the writer and its proof together: even a mutable borrow of an
    // Authority must not let a caller substitute another flash device.
    enum Access<F> {
        Unavailable(ServiceError),
        ConfirmOnly(Writer<F>, ServiceError),
        Protected(Writer<F>, Geometry),
    }

    impl<F: FlashRegion + 'static> Authority<F> {
        pub fn unavailable(region: BootRegion, reason: ServiceError) -> Self {
            Self {
                region,
                access: Access::Unavailable(reason),
            }
        }

        pub fn confirm_only(writer: Writer<F>, region: BootRegion, reason: ServiceError) -> Self {
            Self {
                region,
                access: Access::ConfirmOnly(writer, reason),
            }
        }

        /// Only the driver that opened this writer can supply its lock proof.
        /// `origin` is the physical chip offset of byte zero of the slot layout.
        pub fn from_writer(
            writer: Writer<F>,
            region: BootRegion,
            origin: u32,
            expected: ProtectionLayout,
            contract: SlotContract,
        ) -> Self {
            let Some(proof) = writer.flash.verified_protection() else {
                return Self::confirm_only(writer, region, ServiceError::NotSupported);
            };
            // A lock elsewhere on the chip says nothing about the recovery
            // image. Match the entire split derived from the boot layout.
            if !proof.covers(&expected) {
                return Self::unavailable(region, ServiceError::InvalidParam);
            }
            let writable = expected.writable();
            let (Some(capacity), Some(boot)) =
                (writable.end.checked_sub(origin), region.update_context())
            else {
                return Self::unavailable(region, ServiceError::InvalidParam);
            };
            if boot.layout.validate(capacity).is_err()
                || origin + boot.layout.start() < writable.start
            {
                return Self::unavailable(region, ServiceError::InvalidParam);
            }
            Self {
                region,
                access: Access::Protected(
                    writer,
                    Geometry {
                        layout: expected,
                        origin,
                        capacity,
                        contract,
                    },
                ),
            }
        }

        pub fn update_table(&self) -> Option<UpdateTable> {
            let Access::Protected(_, g) = &self.access else {
                return None;
            };
            // FSTU v1 describes a protected suffix. Other splits can still
            // use the capsule writer without misrepresenting the OS policy.
            let layout = &g.layout;
            let ro = layout.immutable();
            if ro.end != layout.chip_size() {
                return None;
            }
            self.region.update_table(
                g.contract,
                layout.chip_size(),
                g.origin,
                ro.start.checked_sub(g.origin)?,
            )
        }

        pub fn boot(self, handoff: Handoff<'_>, storage: impl tries::Persistent + 'static) -> ! {
            let region = &self.region;
            if region.handoff().is_some() {
                fstart_log::info!("boot: region={}", region.label());
            }
            match self.access {
                Access::Unavailable(reason) => {
                    if region.handoff().is_some() {
                        fstart_log::warn!("slot writer unavailable: {:?}", reason);
                    }
                    boot(handoff)
                }
                Access::ConfirmOnly(writer, reason) => {
                    fstart_log::info!("slot confirmation only: RO protection {:?}", reason);
                    writer.confirm(handoff, region)
                }
                Access::Protected(writer, g) => {
                    let flash_base = (1u64 << 32)
                        .checked_sub(u64::from(g.layout.chip_size()))
                        .and_then(|base| base.checked_add(u64::from(g.origin)));
                    writer
                        .with_capsules(handoff, region, g.capacity, flash_base, g.contract, storage)
                }
            }
        }
    }

    /// Emulators can exercise capsule delivery without claiming a hardware
    /// lock. An emulated writer has no physical geometry to publish over ACPI.
    pub trait EmulatedFlash: FlashRegion {}

    impl<F: FlashRegion + 'static> Writer<F> {
        pub fn boot_emulated(
            self,
            handoff: Handoff<'_>,
            region: &BootRegion,
            capacity: u32,
            contract: SlotContract,
            storage: impl tries::Persistent + 'static,
        ) -> !
        where
            F: EmulatedFlash,
        {
            fstart_log::info!("boot: region={}", region.label());
            fstart_log::info!("emulated flash: no hardware RO protection");
            self.with_capsules(handoff, region, capacity, None, contract, storage)
        }

        fn with_capsules(
            self,
            handoff: Handoff<'_>,
            region: &BootRegion,
            capacity: u32,
            flash_base: Option<u64>,
            contract: SlotContract,
            storage: impl tries::Persistent + 'static,
        ) -> ! {
            #[cfg(feature = "crabefi")]
            {
                use super::crabefi::capsule::SlotUpdate;
                use fstart_stage::slot::RwSlot;
                let update = fstart_stage::anchor::trust().and_then(|trust| {
                    SlotUpdate::new(
                        self.flash,
                        capacity,
                        flash_base,
                        region.update_context(),
                        trust,
                        contract,
                        self.lock,
                        move |slot, digest: &[u8; 32]| {
                            RwSlot::from_slot(slot)
                                .is_some_and(|slot| tries::renew(&storage, slot, digest))
                        },
                    )
                    .ok()
                });
                let Some(update) = update else {
                    fstart_log::error!("slot update: invalid policy or layout");
                    fstart_arch::halt()
                };
                boot_uefi(handoff, update)
            }
            #[cfg(not(feature = "crabefi"))]
            {
                let _ = (capacity, flash_base, contract, storage);
                self.confirm(handoff, region)
            }
        }

        /// Full CrabEFI confirms after storage is ready. Other payloads
        /// confirm after the last verified load, before entry.
        fn confirm(self, handoff: Handoff<'_>, region: &BootRegion) -> ! {
            #[cfg(feature = "crabefi")]
            {
                use super::crabefi::capsule::SlotConfirmation;
                boot_uefi(
                    handoff,
                    SlotConfirmation::new(self.flash, region.update_context(), self.lock),
                )
            }
            #[cfg(not(feature = "crabefi"))]
            super::boot_and_confirm(handoff, || {
                let mut flash = self.flash;
                region.confirm(&mut flash);
                if (self.lock)(&mut flash).is_err() {
                    fstart_log::error!("could not finish firmware writes");
                    fstart_arch::halt()
                }
            })
        }
    }

    #[cfg(feature = "crabefi")]
    fn boot_uefi(
        mut handoff: Handoff<'_>,
        backend: impl super::crabefi::CapsuleBackend + 'static,
    ) -> ! {
        use heap::boxed::Box;
        handoff.uefi.capsule_backend = Some(Box::leak(Box::new(backend)));
        boot(handoff)
    }
}

#[cfg(all(feature = "crabefi-basic", target_arch = "x86_64"))]
pub struct X86UefiPayload;

#[cfg(all(feature = "crabefi-basic", target_arch = "x86_64"))]
impl X86UefiPayload {
    #[inline]
    pub fn boot(handoff: Handoff<'_>, confirm: impl FnOnce()) -> ! {
        use crate::crabefi::{MemoryType, UefiLaunchConfig};

        let description = handoff.description;
        let mut platform_entries = machine::platform_regions(&description);
        // Without ACPI tables the first 64 KiB stay out of the payload's RAM,
        // in the entry the tables would have.
        if description.acpi.is_none() {
            let _ =
                platform_entries.push(machine::region(Range::new(0, 0x10000), MemoryType::AcpiNvs));
        }
        // CrabEFI continues the measured boot: fstart locks the TPM, CrabEFI
        // measures the boot and extends the separators.
        #[cfg(feature = "tcg")]
        fstart_stage::tcg::handoff(fstart_stage::tcg::Handoff::Locked);

        let ecam = machine::ecam_regions(&description);
        confirm();
        fstart_stage::timestamps::handoff();
        crate::crabefi::launch_uefi(
            UefiLaunchConfig {
                acpi_s5: description.acpi_s5,
                console: description.console,
                acpi_devices: description.acpi_devices,
                framebuffer: description.framebuffer,
                acpi_rsdp: description.acpi.map(|acpi| acpi.rsdp),
                acpi_log: description.acpi.and_then(|acpi| acpi.log),
                smbios: description.smbios,
                fdt: None,
                ecam_regions: &ecam,
                services: handoff.uefi,
            },
            description.memory,
            &platform_entries,
        )
    }
}

/// PC BIOS launcher: crabios, for legacy boot loaders. Unlike CrabEFI it also
/// runs in 32-bit stages, on CPUs without long mode.
#[cfg(all(feature = "crabios", any(target_arch = "x86", target_arch = "x86_64")))]
pub struct X86BiosPayload;

#[cfg(all(feature = "crabios", any(target_arch = "x86", target_arch = "x86_64")))]
impl X86BiosPayload {
    #[inline]
    pub fn boot(handoff: Handoff<'_>, confirm: impl FnOnce()) -> ! {
        // crabios does not measure what it boots: end the pre-OS phase here,
        // so nothing after it can pass for firmware.
        #[cfg(feature = "tcg")]
        fstart_stage::tcg::handoff(fstart_stage::tcg::Handoff::Final);
        fstart_arch::x86::boot::disable_boot_media_rom_cache_for_handoff();
        confirm();
        fstart_stage::timestamps::handoff();
        // The log in the ACPI table ends here: crabios only logs to the
        // console, also while the OS runs.
        #[cfg(feature = "acpi-log")]
        if let Some(log) = handoff.description.acpi.and_then(|acpi| acpi.log) {
            // SAFETY: the platform reserved this identity-mapped FLOG table
            // inside the sealed ACPI store entry.
            unsafe { fstart_acpi::flog::refresh(log, fstart_acpi::flog::Snapshot::Final) };
        }
        // SAFETY: x86 mainstages identity map the low 4 GiB and are done with
        // the first MiB. The BIOS area is RAM: Intel's platforms have opened
        // the PAM shadow, AMD's routed the fixed MTRRs to DRAM, and crabios
        // opens a Q35's itself.
        unsafe { fstart_boot::crabios::launch(&handoff.description) }
    }
}
