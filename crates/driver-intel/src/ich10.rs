//! Intel ICH10 southbridge: the ICH9 driver with the settings of this chip.

use crate::ich9::ich9::{SATA_DEV, SATA_FUNC};
use crate::ich9::regs::{CIR_01B0_REG, CIR6_REG, DMC, GCS_REG};
use crate::ich9::{Generation, IntelIch, ich9};
use crate::southbridge::ich;
use fstart_acpi::fadt::Flags;
use fstart_core::mmio::MmioWindow;
use fstart_core::services::ServiceError;
use fstart_pci::ecam::EcamDevice;
use fstart_pci::{PCI_BAR0, PCI_CMD_MEMORY, PCI_COMMAND};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

pub use crate::ich9::IntelIch9Config as IntelIch10Config;

/// The defaults for a desktop: no deep C-states, no root ports, and IRQ 11
/// for every PIRQ. No legacy device uses it.
#[must_use]
pub const fn config() -> IntelIch10Config {
    let mut config = IntelIch10Config::new();
    config.c4_on_c3 = false;
    config.pcie_ports = [false; 6];
    config.pirq_routing = [11; 8];
    config
}

pub struct Ich10;

pub type IntelIch10 = IntelIch<Ich10>;

/// The two ICH10 families, which want different DMI and SATA clock settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    /// ICH10 and ICH10R.
    Consumer,
    /// ICH10D and ICH10DO.
    Corporate,
}

impl Family {
    const fn from_lpc_device_id(id: u16) -> Self {
        match id {
            0x3a10 | 0x3a14 | 0x3a1a => Self::Corporate,
            _ => Self::Consumer,
        }
    }
}

impl IntelIch10 {
    fn family(&self) -> Family {
        Family::from_lpc_device_id(self.lpc_regs().device_id.get())
    }
}

impl Generation for Ich10 {
    const NAME: &'static str = "intel-ich10";
    const HDA_EHCI_STATIC_GATING: bool = true;
    const EHCI_FCREG: (u32, u32) = (0xffff_f3fb, 0x2002_0308);
    const FADT_FLAGS: u32 = Flags::PLvl2Up as u32;

    /// Memory training can outlast the watchdog, so it must not run at all.
    fn stop_watchdog(ich: &IntelIch10) {
        ich.rcba().regs().gcs.modify(GCS_REG::NO_REBOOT::SET);
        ich.pm().tco().halt_and_clear_timeouts();
    }

    fn setup_link(ich: &IntelIch10) {
        let rcba = ich.rcba();
        let regs = rcba.regs();
        regs.cir1.set(0x0010_9000);
        match ich.family() {
            Family::Consumer => {
                regs.cir_01b0.modify(CIR_01B0_REG::BIT0::SET);
                regs.cir2.set(0x8600_0040);
                regs.cir3.set(0x060b);
            }
            Family::Corporate => {
                regs.cir_01b0
                    .modify(CIR_01B0_REG::BIT0::SET + CIR_01B0_REG::BIT6::CLEAR);
                regs.cir2.set(0x8600_0000);
                regs.cir_01b0.modify(CIR_01B0_REG::BIT22::SET);
                regs.cir3.set(0x0e0b);
            }
        }
        regs.bcr.set(0x45);
        regs.cir6.modify(CIR6_REG::BIT7::CLEAR);
        // Upstream link: target port 1, component 1, at the northbridge's DMIBAR.
        regs.uld[2].set(1);
        regs.uld[3].set(1);
        regs.ulba.set(ich.config.dmibar as u32 & 0xffff_f000);
        regs.dmc.modify(DMC::MOBILE_POWER_SAVINGS::SET);
    }

    // `setup_link` did this chip's part.
    fn setup_dmi(_: &IntelIch10) {}

    fn finish_dmi(ich: &IntelIch10) -> Result<(), ServiceError> {
        // SAFETY: pre_console_init enabled the root complex window.
        unsafe { ich::accept_dmi_channels(ich.config.rcba as usize) }
    }

    fn sata_clock(ich: &IntelIch10) -> u32 {
        match ich.family() {
            Family::Consumer => 0x193,
            Family::Corporate => 0x183,
        }
    }

    fn sata_before_ports(_: &IntelIch10) {
        ich::sata_program_indexed_ich10(EcamDevice::new(0, SATA_DEV, SATA_FUNC));
    }

    fn sata_after_ports(_: &IntelIch10) {
        ich::sata_finish_indexed_ich10(EcamDevice::new(0, SATA_DEV, SATA_FUNC));
    }

    fn init_lan(ich: &IntelIch10) {
        /// LAN Device Initialization 1, 32-bit.
        const LDR1: u32 = 0x3024;
        const LDR1_INIT: u32 = 1 << 16;

        let lan = EcamDevice::new(0, ich9::LAN_DEV, ich9::LAN_FUNC);
        if ich.config.disable_lan || !lan.is_present() {
            return;
        }
        let Some(base) = lan.memory_bar(PCI_BAR0) else {
            return;
        };
        let command = lan.read16(PCI_COMMAND);
        lan.write16(PCI_COMMAND, command | PCI_CMD_MEMORY);
        // SAFETY: BAR0 as PCI enumeration assigned it, 128 KiB on this device,
        // with memory decode enabled above.
        unsafe { MmioWindow::new(base as usize, LDR1 + 4) }.setbits32(LDR1, LDR1_INIT);
        lan.write16(PCI_COMMAND, command);
    }
}
