//! QEMU q35 host bridge setup.

use fstart_core::services::ServiceError;
use fstart_core::services::memory_detect::{E820Entry, E820Kind};
use fstart_pci::{
    PCI_HEADER_TYPE, PCI_HEADER_TYPE_MULTI_FUNC, PCI_INTERRUPT_LINE, PCI_INTERRUPT_PIN, PciAddress,
    PciEcam, PciResource, PciRole::Window, PciRoot, PciRootInfo,
};

const MMIO32_LIMIT: u64 = 0xFE00_0000;
const PAM0: u16 = 0x90;
const Q35_IRQS: [u8; 8] = [10, 10, 11, 11, 10, 10, 11, 11];
const Q35_MCH_VID: u16 = 0x8086;
const Q35_MCH_DID: u16 = 0x29c0;
const PIO_BASE: u64 = 0x1000;
const PIO_SIZE: u64 = 0xf000;

const ICH9_LPC_DEV: u8 = 31;
const ICH9_LPC_FUNC: u8 = 0;
const ICH9_PMBASE_REG: u8 = 0x40;
const ICH9_ACPI_CNTL: u8 = 0x44;
pub(crate) const Q35_PMBASE: u16 = 0x0600;

#[derive(Debug, Clone, Copy)]
pub struct Q35HostBridgeConfig {
    pub ecam_base: u64,
    pub ecam_size: u64,
    pub bus_start: u8,
    pub bus_end: u8,
}

pub struct Q35HostBridge {
    config: Q35HostBridgeConfig,
    ecam: PciEcam,
    /// The base and size [`Self::locate_tseg`] found.
    #[cfg(all(feature = "smm", feature = "stage"))]
    tseg: Option<(u64, u32)>,
}

unsafe impl Send for Q35HostBridge {}
unsafe impl Sync for Q35HostBridge {}

impl Q35HostBridge {
    pub fn new(config: Q35HostBridgeConfig) -> Result<Self, ServiceError> {
        // No windows yet: they depend on the memory map. Configuration
        // access works from here on.
        let ecam = Self::allocator(&config, [])?;
        Ok(Self {
            config,
            ecam,
            #[cfg(all(feature = "smm", feature = "stage"))]
            tseg: None,
        })
    }

    /// The allocator of the one q35 root bridge with `windows`. The
    /// description is for the allocator only: QEMU supplies the tables, and
    /// its ECAM window is outside the windows it gives.
    fn allocator(
        config: &Q35HostBridgeConfig,
        windows: impl IntoIterator<Item = PciResource>,
    ) -> Result<PciEcam, ServiceError> {
        let root = PciRoot::new(
            PciRootInfo {
                segment: 0,
                ecam_base: config.ecam_base,
                bus_start: config.bus_start,
                bus_end: config.bus_end,
            },
            windows,
        )
        .map_err(|_| ServiceError::InvalidParam)?;
        PciEcam::new([root]).map_err(|_| ServiceError::InvalidParam)
    }

    pub fn init_with_e820(&mut self, entries: &[E820Entry]) -> Result<(), ServiceError> {
        self.enable_config_access()?;
        self.program_pam()?;
        self.setup_ich9_pm_io()?;
        self.setup_legacy_pc_timers();

        let (tolud, touud) = Self::ram_tops_from_e820(entries);
        let ecam_end = self.config.ecam_base + self.config.ecam_size;
        let mmio32_base = tolud.max(ecam_end);
        let mmio32_size = MMIO32_LIMIT.saturating_sub(mmio32_base);
        let mmio64_base = touud;
        // Stop below `QEMU_Q35_XIP_ALIAS_VADDR` (511 GiB) when below it so no
        // 64-bit PCI BAR can land in the PDPT slot reserved for the XIP alias.
        let mmio64_limit = if mmio64_base < crate::QEMU_Q35_XIP_ALIAS_VADDR {
            crate::QEMU_Q35_XIP_ALIAS_VADDR
        } else {
            0x0010_0000_0000_0000u64
        };
        let mmio64_size = mmio64_limit.saturating_sub(mmio64_base);

        fstart_log::info!("Q35: TOLUD={:#x} TOUUD={:#x}", tolud, touud);
        fstart_log::info!("Q35: MMIO32={:#x}..{:#x}", mmio32_base, MMIO32_LIMIT);
        fstart_log::info!(
            "Q35: MMIO64={:#x}..{:#x}",
            mmio64_base,
            mmio64_base + mmio64_size,
        );

        self.ecam = Self::allocator(
            &self.config,
            [
                Window.mmio(mmio32_base, mmio32_size),
                // The window above 4 GiB takes the prefetchable 64-bit BARs.
                Window.mmio(mmio64_base, mmio64_size),
                Window.io(PIO_BASE, PIO_SIZE),
            ],
        )
        .map_err(|_| ServiceError::HardwareError)?;
        // QEMU's functions never answer CRS: nothing to wait for.
        self.ecam
            .enumerate_and_allocate(None)
            .map_err(|_| ServiceError::HardwareError)?;
        self.assign_irqs()
    }

    /// Find TSEG, if the MCH has one, which QEMU lays over the top of low RAM
    /// (`mch_update_smram`) and leaves out of `etc/e820`. `entries` is that
    /// map, before anything there is reserved.
    #[cfg(all(feature = "smm", feature = "stage"))]
    pub(crate) fn locate_tseg(
        &mut self,
        entries: &[E820Entry],
    ) -> Result<Option<(u64, u32)>, ServiceError> {
        let size = crate::q35_smm::decode_tseg_size();
        if size != 0 {
            let (tolud, _) = Self::ram_tops_from_e820(entries);
            let base = tolud
                .checked_sub(size.into())
                .filter(|&base| base != 0)
                .ok_or(ServiceError::HardwareError)?;
            self.tseg = Some((base, size));
        }
        Ok(self.tseg)
    }

    pub fn device_count(&self) -> usize {
        self.ecam.device_count()
    }

    /// Config-space access for post-enumeration PCI children
    /// (e.g. the bochs-display probe after `init_with_e820`).
    pub fn ecam(&self) -> &PciEcam {
        &self.ecam
    }

    /// The base and size [`Self::locate_tseg`] found.
    #[cfg(all(feature = "smm", feature = "stage"))]
    pub(crate) fn located_tseg(&self) -> Option<(u64, u32)> {
        self.tseg
    }

    /// Make configuration space available before TSEG discovery or PCI setup.
    /// This does not allocate resources or change the memory map.
    pub fn enable_config_access(&self) -> Result<(), ServiceError> {
        self.verify_machine_type()?;
        self.enable_ecam();
        Ok(())
    }

    fn enable_ecam(&self) {
        const PCIEXBAR_LO: u8 = 0x60;
        const PCIEXBAR_HI: u8 = 0x64;
        let bus_count = self.config.bus_end as u32 - self.config.bus_start as u32 + 1;
        let length_bits = match bus_count {
            256 => 0 << 1,
            128 => 1 << 1,
            64 => 2 << 1,
            _ => 0 << 1,
        };
        let pciexbar = (self.config.ecam_base as u32) | length_bits | 1;
        // SAFETY: Q35 MCH is bus 0 device 0 function 0; CF8/CFC are x86 PCI config ports.
        unsafe {
            fstart_pci::cf8::write32(0, 0, 0, PCIEXBAR_HI, 0);
            fstart_pci::cf8::write32(0, 0, 0, PCIEXBAR_LO, pciexbar);
        }
        fstart_pci::ecam::init(self.config.ecam_base as usize);
        fstart_log::info!(
            "Q35: PCIEXBAR enabled at {:#x} ({} buses)",
            self.config.ecam_base,
            bus_count,
        );
    }

    fn program_pam(&self) -> Result<(), ServiceError> {
        let mch = self
            .ecam
            .device(PciAddress::new(0, 0, 0, 0))
            .ok_or(ServiceError::InvalidParam)?;
        mch.or8(PAM0, 0x30);
        for idx in 1u16..=6 {
            mch.write8(PAM0 + idx, 0x33);
        }
        fstart_log::info!("Q35: PAM0-6 programmed (legacy region -> DRAM)");
        Ok(())
    }

    fn verify_machine_type(&self) -> Result<(), ServiceError> {
        // SAFETY: CF8/CFC are standard x86 PCI config I/O ports.
        let id = unsafe { fstart_pci::cf8::read32(0, 0, 0, 0) };
        let vendor = (id & 0xffff) as u16;
        let device = ((id >> 16) & 0xffff) as u16;
        if vendor != Q35_MCH_VID || device != Q35_MCH_DID {
            fstart_log::error!(
                "Q35: unexpected MCH at 00:00.0: {:#06x}:{:#06x}",
                vendor,
                device,
            );
            return Err(ServiceError::HardwareError);
        }
        fstart_log::info!("Q35: MCH verified ({:#06x}:{:#06x})", vendor, device);
        Ok(())
    }

    fn ram_tops_from_e820(entries: &[E820Entry]) -> (u64, u64) {
        let mut tolud = 0u64;
        let mut touud = 0x1_0000_0000u64;
        for entry in entries {
            let kind = entry.kind;
            if kind != E820Kind::Ram as u32 {
                continue;
            }
            let top = entry.addr.saturating_add(entry.size);
            if top <= 0x1_0000_0000 && top > tolud {
                tolud = top;
            }
            if top > touud {
                touud = top;
            }
        }
        (tolud, touud)
    }

    fn assign_irqs(&self) -> Result<(), ServiceError> {
        let bus = self.ecam.bus_start();
        for slot in 0u8..32 {
            let addr = PciAddress::new(0, bus, slot, 0);
            let device = self.ecam.device(addr).ok_or(ServiceError::InvalidParam)?;
            if !device.is_present() {
                continue;
            }
            let offset = if slot < 25 { slot as usize % 4 } else { 0 };
            let max_func = if device.read8(PCI_HEADER_TYPE) & PCI_HEADER_TYPE_MULTI_FUNC != 0 {
                8
            } else {
                1
            };
            for func in 0..max_func {
                let faddr = PciAddress::new(0, bus, slot, func);
                let function = self.ecam.device(faddr).ok_or(ServiceError::InvalidParam)?;
                if func > 0 && !function.is_present() {
                    continue;
                }
                let pin = function.read8(PCI_INTERRUPT_PIN);
                if !(1..=4).contains(&pin) {
                    continue;
                }
                let irq = Q35_IRQS[(offset + pin as usize - 1) % Q35_IRQS.len()];
                function.write8(PCI_INTERRUPT_LINE, irq);
            }
        }
        fstart_log::info!("Q35: PCI IRQ routing assigned");
        Ok(())
    }

    /// Program the ICH9 ACPI I/O base. QEMU builds the FADT from it when
    /// the ACPI tables are first read, so this precedes the table loader.
    pub fn setup_ich9_pm_io(&self) -> Result<(), ServiceError> {
        let lpc = self
            .ecam
            .device(PciAddress::new(0, 0, ICH9_LPC_DEV, ICH9_LPC_FUNC))
            .ok_or(ServiceError::InvalidParam)?;
        lpc.write32(ICH9_PMBASE_REG as u16, Q35_PMBASE as u32 | 1);
        lpc.write8(ICH9_ACPI_CNTL as u16, 0x80);
        // SAFETY: Q35 PM timer lives at PMBASE+8 after programming above.
        let pmt = unsafe { fstart_core::pio::inl(Q35_PMBASE + 8) };
        fstart_log::info!("Q35: ICH9 PMBASE programmed");
        fstart_log::info!("Q35: ACPI PM timer initial value={:#x}", pmt);
        Ok(())
    }

    fn setup_legacy_pc_timers(&self) {
        fstart_arch::x86::legacy_pc::setup_i8259();
        // SAFETY: standard PC-compatible PIT/CMOS ports on Q35.
        unsafe {
            fstart_core::pio::outb(0x43, 0x36);
            fstart_core::pio::outb(0x40, 0x00);
            fstart_core::pio::outb(0x40, 0x00);
            fstart_core::pio::outb(0x43, 0x56);
            fstart_core::pio::outb(0x41, 0x12);

            let port61 = (fstart_core::pio::inb(0x61) & 0x0f) & !0x08 | 0x04;
            fstart_core::pio::outb(0x61, port61);
            let nmi = fstart_core::pio::inb(0x70) | 0x80;
            fstart_core::pio::outb(0x70, nmi);
        }
        fstart_log::info!("Q35: legacy 8259 PIC and 8254 PIT initialized");
    }
}
