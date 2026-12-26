//! Handwritten QEMU SBSA-ref flow.

use crate::virt::QemuPciRootConfig;

pub const QEMU_SBSA_FLASH_BASE: u64 = 0x1000_0000;
pub const QEMU_SBSA_FLASH_SIZE: u64 = 0x1000_0000;
pub const QEMU_SBSA_RAM_BASE: u64 = 0x100_0000_0000;
pub const QEMU_SBSA_RAM_SIZE: u64 = 0x4000_0000;
pub const QEMU_SBSA_STAGE_LOAD_ADDR: u64 = 0x100_0010_0000;
pub const QEMU_SBSA_UART_BASE: u64 = 0x6000_0000;
/// The FFS follows the stage, which is linked at the start of the flash.
pub const QEMU_SBSA_FFS_OFFSET: u64 = 0x40_0000;

/// Closed SBSA-ref facts consumed by the fixed flow.
#[derive(Debug, Clone, Copy)]
pub struct QemuSbsaConfig {
    pub ram_base: u64,
    pub ram_size: u64,
    pub uart_base: u64,
    pub pci: QemuPciRootConfig,
}

impl QemuSbsaConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            ram_base: QEMU_SBSA_RAM_BASE,
            ram_size: QEMU_SBSA_RAM_SIZE,
            uart_base: QEMU_SBSA_UART_BASE,
            pci: QemuPciRootConfig::new(
                0xf000_0000,
                0xff,
                0x8000_0000,
                0x7000_0000,
                0x0000_0001_0000_0000,
                0x0000_00ff_0000_0000,
            ),
        }
    }

    #[must_use]
    pub const fn build(self) -> Self {
        if self.ram_size == 0 {
            panic!("SBSA RAM must not be empty");
        }
        let _ = self.pci.build();
        self
    }
}

impl Default for QemuSbsaConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(feature = "stage", feature = "aarch64", target_arch = "aarch64"))]
mod stage {
    use super::QemuSbsaConfig;
    use crate::virt::enumerate_pci;
    use fstart_core::services::ServiceError;
    use fstart_driver_uart::pl011::{Pl011, Pl011Config};

    pub struct QemuSbsaMainstage {
        config: &'static QemuSbsaConfig,
        console: Pl011,
        pci: Option<fstart_pci::PciEcam>,
    }

    impl QemuSbsaMainstage {
        fn new(config: &'static QemuSbsaConfig) -> Result<Self, ServiceError> {
            Ok(Self {
                config,
                console: Pl011::new(Pl011Config {
                    base_addr: config.uart_base,
                    clock_freq: 1_843_200,
                    baud_rate: 115_200,
                })?,
                pci: None,
            })
        }
    }

    impl QemuSbsaMainstage {
        fn init_pci(&mut self) -> Result<(), ServiceError> {
            let pci = enumerate_pci(&self.config.pci)?;
            fstart_log::info!(
                "qemu-sbsa: {} ({} devices)",
                crate::messages::PCI_ROOT_READY,
                pci.device_count(),
            );
            self.pci = Some(pci);
            Ok(())
        }
    }

    #[cfg(feature = "payload-uefi")]
    impl QemuSbsaMainstage {
        /// Launch CrabEFI. TF-A already runs at EL3 and passes no device
        /// tree, so RAM, PCI and its coherent DMA come from here.
        fn boot_uefi(&self) -> ! {
            use fstart_core::services::memory_detect::{E820Entry, E820Kind};
            use fstart_payload::crabefi::{
                COHERENT_IDENTITY_DMA, EcamReadWidth, MemoryRegion, MemoryType, PciDmaDomain,
                PciEcamRegion, UefiLaunchConfig, UefiServices, launch_aarch64_uefi,
            };
            let root = self.config.pci.root_info();
            let ecam = [PciEcamRegion {
                base: root.ecam_base,
                segment: root.segment,
                bus_start: root.bus_start,
                bus_end: root.bus_end,
                read_width: EcamReadWidth::Native,
            }];
            let services = UefiServices {
                pci_dma_domains: alloc::vec![PciDmaDomain {
                    segment: root.segment,
                    domain: COHERENT_IDENTITY_DMA,
                }],
                ..Default::default()
            };
            let mmio = |base, size| MemoryRegion {
                base,
                size,
                region_type: MemoryType::Mmio,
            };
            launch_aarch64_uefi(
                UefiLaunchConfig {
                    services,
                    acpi_s5: &[],
                    acpi_devices: &[],
                    console: Some(&self.console),
                    block_devices: &mut [],
                    framebuffer: None,
                    acpi_rsdp: None,
                    acpi_log: None,
                    smbios: None,
                    fdt: None,
                    ecam_regions: &ecam,
                },
                &[E820Entry::new(
                    self.config.ram_base,
                    self.config.ram_size,
                    E820Kind::Ram,
                )],
                &[
                    mmio(self.config.uart_base, 0x1000),
                    mmio(self.config.pci.mmio32_base, self.config.pci.mmio32_size),
                    mmio(root.ecam_base, root.ecam_size()),
                ],
            )
        }
    }

    /// The QEMU SBSA stage: console, boot media, PCI, then the payload.
    /// QEMU boards have no board work; their `main` calls this.
    pub fn run(config: &'static QemuSbsaConfig) -> ! {
        fstart_stage::anchor::initial_stage();
        let Ok(mut mainstage) = QemuSbsaMainstage::new(config) else {
            fstart_arch::aarch64::halt()
        };
        if mainstage.console.init().is_err() {
            fstart_arch::aarch64::halt()
        }
        unsafe { fstart_log::init(&mainstage.console) };
        fstart_log::info!(
            "qemu-sbsa {} (pl011 console ready)",
            crate::messages::RAMSTAGE_ENTERED
        );
        // TF-A hands BL33 x0 == 0 (no DTB crosses the secure boundary),
        // so RAM comes from the closed board config, not DTB discovery.
        let dtb_addr = fstart_arch::aarch64::boot_dtb_addr();
        let boot = if dtb_addr == 0 {
            crate::boot::from_static_ram(
                config.ram_base,
                config.ram_size,
                super::QEMU_SBSA_FLASH_BASE + super::QEMU_SBSA_FFS_OFFSET,
                super::QEMU_SBSA_FLASH_SIZE - super::QEMU_SBSA_FFS_OFFSET,
            )
        } else {
            crate::boot::from_dtb(
                dtb_addr,
                None,
                config.ram_base,
                super::QEMU_SBSA_FLASH_BASE + super::QEMU_SBSA_FFS_OFFSET,
                super::QEMU_SBSA_FLASH_SIZE - super::QEMU_SBSA_FFS_OFFSET,
            )
        };
        if boot.is_err() {
            fstart_log::error!("qemu-sbsa: boot integrity setup failed");
            fstart_arch::halt();
        }
        if mainstage.init_pci().is_err() {
            fstart_log::error!("qemu-sbsa ramstage: bus_scan failed");
            fstart_arch::aarch64::halt()
        }
        fstart_log::info!("qemu-sbsa {}", crate::messages::READY);
        #[cfg(feature = "payload-uefi")]
        mainstage.boot_uefi();
        #[cfg(not(feature = "payload-uefi"))]
        fstart_payload::boot(fstart_payload::Handoff::new(
            fstart_payload::Description::new(&[], Default::default()),
            Default::default(),
        ))
    }
}

#[cfg(all(feature = "stage", feature = "aarch64", target_arch = "aarch64"))]
pub use stage::{QemuSbsaMainstage, run};
