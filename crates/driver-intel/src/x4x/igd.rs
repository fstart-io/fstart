//! Integrated graphics of the G41, G43, G45, Q43, Q45 and B43.

use super::IntelX4x;
use super::regs::{Deven, Ggc};
use crate::igd::{IgdDisplayPolicy, VbtSource};
use fstart_core::mmio::MmioWindow;
use fstart_pci::ecam::EcamDevice;
use fstart_pci::{PCI_CMD_BUS_MASTER, PCI_CMD_MEMORY, PCI_COMMAND};
use tock_registers::interfaces::Readable;

const IGD_DEV: u8 = 2;
const IGD_MSAC: u16 = 0x62;
/// GMBUS frequency, 9 bits: the DDC clock, from the display clock.
const IGD_GMBUSFREQ: u16 = 0xcc;
const IGD_GCFGC: u16 = 0xf0;
/// GTTMMADR: 512 KiB of display MMIO, and the 2 MiB GTT window at +2 MiB.
const GTTMMADR_SIZE: u32 = 4 << 20;
const GTT_OFFSET: u32 = 2 << 20;
const GTT_SIZE: u32 = 2 << 20;

#[derive(Debug, Clone, Copy)]
pub struct X4xIgdConfig {
    /// Whether the board uses the second display function (02.1).
    pub secondary: bool,
    pub vbt: VbtSource,
    pub display: Option<IgdDisplayPolicy>,
}

impl IntelX4x {
    fn igd(&self) -> EcamDevice {
        EcamDevice::new(0, IGD_DEV, 0)
    }

    pub(super) fn igd_enabled(&self) -> bool {
        self.config.igd.is_some()
            && self.hostbridge().deven.is_set(Deven::IGD)
            && self.igd().is_present()
    }

    pub(super) fn igd_init(&mut self) {
        if !self.igd_enabled() {
            return;
        }
        let igd = self.igd();
        self.igd_bars = crate::igd::assigned_bars(&igd, false);
        let Some(bars) = self.igd_bars else {
            fstart_log::error!("x4x: graphics windows unassigned, skipping graphics");
            return;
        };
        igd.or16(PCI_COMMAND, PCI_CMD_MEMORY | PCI_CMD_BUS_MASTER);
        let rest = igd.read16(IGD_GMBUSFREQ) & !0x1ff;
        igd.write16(IGD_GMBUSFREQ, rest | 0xbc);
        // SAFETY: enumeration assigned GTTMMADR, and memory decoding is on.
        let gtt_mmio = unsafe { MmioWindow::new(bars.gtt_mmio as usize, GTTMMADR_SIZE) };
        crate::igd::clear_gtt_table(gtt_mmio.subwindow(GTT_OFFSET, GTT_SIZE));
    }

    pub(super) fn igd_restore_opregion(&self, opregion: Option<u32>) {
        if self.igd_bars.is_none() {
            return;
        }
        match opregion {
            Some(address) => {
                crate::igd::register_opregion(&self.igd(), crate::igd::OpRegionSci::Swsci, address);
            }
            None => fstart_log::error!("x4x: no OpRegion to restore on resume"),
        }
    }

    pub(super) fn igd_publish_and_modeset(&mut self, opregion: crate::igd::OpRegionMemory<'_>) {
        let (Some(bars), Some(config)) = (self.igd_bars, self.config.igd.as_ref()) else {
            return;
        };
        let igd = self.igd();
        let sci = crate::igd::OpRegionSci::Swsci;
        let vbt = crate::igd::publish_opregion(&igd, sci, &config.vbt, opregion);
        let hb = self.hostbridge();
        if config.display.is_none() || hb.ggc.is_set(Ggc::IVD) {
            return;
        }
        let stolen_base = hb.gbsm.get();
        let addresses = crate::igd::IgdAddresses {
            pci_bdf: crate::gma::types::PciAddress::new(0, 0, IGD_DEV, 0),
            gtt_mmio_base: bars.gtt_mmio,
            gtt_mmio_size: GTTMMADR_SIZE,
            gtt_pte_base: None,
            gmadr_base: Some(bars.gmadr),
            gmadr_size: crate::igd::gmadr_size_from_msac(igd.read8(IGD_MSAC)),
            stolen_base: stolen_base.into(),
            stolen_size: self.low_memory_end().saturating_sub(stolen_base),
            gtt_size: GTT_SIZE,
            gcfgc: Some(igd.read16(IGD_GCFGC)),
        };
        self.display.initialize::<crate::gma::G45>(
            crate::gma::types::Cpu::G45,
            config.display.as_ref(),
            &addresses,
            vbt,
        );
    }
}
