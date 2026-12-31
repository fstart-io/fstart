use fstart_core::layout::{Layout, RegionKind};
use fstart_core::services::ConsoleDevice;
use fstart_core::services::memory_detect::{E820Entry, E820Kind};
use fstart_log::StaticConsole;
use fstart_payload::{Description, Handoff, Placement, Range};
use fstart_stage::{fail, step};

use crate::virt::{QemuVirtConfig, enumerate_pci};

#[cfg(target_arch = "aarch64")]
mod slots;

pub struct Virt<C: 'static> {
    config: &'static QemuVirtConfig,
    layout: Layout<'static>,
    /// The mapped FFS this boot takes its files from.
    firmware: Range,
    console: &'static C,
    dtb: u64,
    hart: u64,
}

impl<C: ConsoleDevice + 'static> Virt<C> {
    pub fn enter(
        config: &'static QemuVirtConfig,
        slot: &'static StaticConsole<C>,
        console: C::Config,
    ) -> Self {
        fstart_stage::anchor::initial_stage();
        let Ok(layout) = fstart_stage::layout::current() else {
            fstart_arch::halt()
        };
        let console = Self::start_console(slot, console);
        let dtb = source_dtb(config);
        // RO of a slot image does not come back from this if a slot starts.
        #[cfg(target_arch = "aarch64")]
        let firmware = slots::resolve(config.name, &layout, config.ram_base, dtb)
            .unwrap_or_else(|error| {
                fstart_log::error!("{}: {}", config.name, error);
                fstart_arch::halt()
            })
            .ffs;
        #[cfg(not(target_arch = "aarch64"))]
        let firmware = range(&layout, RegionKind::Firmware);
        fstart_log::info!(
            "{} {} ({} console ready)",
            config.name,
            crate::messages::RAMSTAGE_ENTERED,
            C::NAME
        );
        let virt = Self {
            config,
            layout,
            firmware,
            console,
            dtb,
            #[cfg(target_arch = "riscv64")]
            hart: fstart_arch::riscv64::boot_hart_id(),
            #[cfg(not(target_arch = "riscv64"))]
            hart: 0,
        };
        fstart_log::info!(
            "resolved layout: stack={} heap={} firmware={}",
            virt.region(RegionKind::Stack).size,
            virt.region(RegionKind::Heap).size,
            virt.region(RegionKind::Firmware).size
        );
        virt
    }

    fn start_console(slot: &'static StaticConsole<C>, config: C::Config) -> &'static C {
        let Ok(mut console) = C::new(config) else {
            fstart_arch::halt()
        };
        if console.init().is_err() {
            fstart_arch::halt()
        }
        slot.install(console)
    }

    pub fn boot_media(self) -> Self {
        step("boot media", || {
            crate::boot::from_dtb_with_layout(
                self.dtb,
                self.layout.region(RegionKind::DeviceTree).map(|r| r.base),
                self.config.ram_base,
                self.firmware.base,
                self.firmware.size,
                Some(self.layout),
            )
        });
        self
    }

    pub fn scan_pci(self) -> Self {
        let config = self.config.pci.as_ref().unwrap_or_else(|| fail("PCI"));
        let pci = step("PCI", || enumerate_pci(config));
        fstart_log::info!(
            "{}: {} ({} devices)",
            self.config.name,
            crate::messages::PCI_ROOT_READY,
            pci.device_count()
        );
        self
    }

    pub fn boot(self) -> ! {
        // AArch64 CrabEFI patches its device tree in the workspace.
        #[cfg(all(feature = "payload-uefi", target_arch = "aarch64"))]
        step("device tree", || {
            fstart_stage::copy_fdt_to_workspace(self.dtb, self.region(RegionKind::DeviceTree).base)
        });
        fstart_log::info!("{} {}", self.config.name, crate::messages::READY);
        self.hand_off(|handoff| fstart_payload::boot(handoff))
    }

    fn region(&self, kind: RegionKind) -> fstart_core::layout::Region {
        self.layout
            .region(kind)
            .unwrap_or_else(|| fail("stage layout"))
    }

    fn range(&self, kind: RegionKind) -> Range {
        range(&self.layout, kind)
    }

    fn hand_off(&self, boot: impl FnOnce(Handoff<'_>) -> !) -> ! {
        let config = self.config;
        let ram = fstart_stage::directory::writable_memory()
            .and_then(|windows| windows.iter().find(|w| w.start == config.ram_base))
            .map_or(0, |window| window.size);
        let memory = [E820Entry::new(config.ram_base, ram, E820Kind::Ram)];
        let image = fstart_stage::ffs::mounted()
            .and_then(|ffs| ffs.media().map(0, ffs.media().size()))
            .unwrap_or_else(|| fail("boot media"));
        let mut description = Description::new(
            &memory,
            Range::new(image.as_ptr() as u64, image.len() as u64),
        );
        description.console = Some(self.console);
        description.device_tree = Some(self.dtb);
        // The AArch64 stage relocates from flash into RAM, so its UEFI payload
        // keeps the flash out of its allocations. Other machines execute from
        // flash or keep their image in DRAM.
        #[cfg(target_arch = "aarch64")]
        let reserved = [self.range(RegionKind::Flash)];
        #[cfg(target_arch = "aarch64")]
        {
            description.reserved = &reserved;
        }
        description.mmio = config.mmio;
        let pci_roots = config.pci.map(|pci| [pci.root_info()]);
        if let Some(roots) = &pci_roots {
            description.pci_roots = roots;
        }
        let placement = Placement {
            kernel: self.range(RegionKind::Payload).base,
            device_tree: self.range(RegionKind::DeviceTree).base,
            firmware: self.range(RegionKind::PayloadFirmware),
            hart_id: self.hart,
            bootargs: config.bootargs,
            ..Default::default()
        };
        boot(Handoff::new(description, placement))
    }
}

fn range(layout: &Layout<'_>, kind: RegionKind) -> Range {
    layout
        .region(kind)
        .map_or(Range::default(), |r| Range::new(r.base, r.size))
}

/// The device tree QEMU passed: the boot register, else where QEMU leaves it
/// for firmware boots.
fn source_dtb(config: &QemuVirtConfig) -> u64 {
    #[cfg(target_arch = "aarch64")]
    let boot = fstart_arch::aarch64::boot_dtb_addr();
    #[cfg(target_arch = "riscv64")]
    let boot = fstart_arch::riscv64::boot_dtb_addr();
    #[cfg(not(any(target_arch = "aarch64", target_arch = "riscv64")))]
    let boot = 0;
    if boot != 0 { boot } else { config.dtb_fallback }
}

#[cfg(all(target_arch = "riscv64", feature = "payload-uefi"))]
impl<C: ConsoleDevice + 'static> Virt<C> {
    pub fn resume_sbi(
        config: &'static QemuVirtConfig,
        slot: &'static StaticConsole<C>,
        console: C::Config,
        hart_id: u64,
        dtb_addr: u64,
    ) -> ! {
        let Ok(layout) = fstart_stage::layout::current() else {
            fstart_arch::halt()
        };
        let console = match slot.get() {
            Some(console) => console,
            None => Self::start_console(slot, console),
        };
        // SAFETY: the console is a static.
        unsafe { fstart_log::replace_console(console) };
        fstart_log::info!("riscv64 uefi: OpenSBI returned, launching CrabEFI");
        // S-mode cannot read the M-mode CSRs the boot values were kept in;
        // OpenSBI passes both.
        Self {
            config,
            layout,
            firmware: range(&layout, RegionKind::Firmware),
            console,
            dtb: dtb_addr,
            hart: hart_id,
        }
        .hand_off(|handoff| {
            fstart_payload::Riscv64UefiPayload::resume_sbi(handoff, hart_id, dtb_addr)
        })
    }
}

#[cfg(all(target_arch = "riscv64", not(feature = "payload-uefi")))]
impl<C: ConsoleDevice + 'static> Virt<C> {
    pub fn resume_sbi(
        _: &'static QemuVirtConfig,
        _: &'static StaticConsole<C>,
        _: C::Config,
        _: u64,
        _: u64,
    ) -> ! {
        fstart_arch::halt()
    }
}
