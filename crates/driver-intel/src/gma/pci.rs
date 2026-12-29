use fstart_core::typed::{Mmio32, MmioAddr};

use crate::gma::types::PciAddress;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GmaResources {
    pub pci_bdf: PciAddress,
    pub gtt_mmio_base: MmioAddr<Mmio32>,
    pub gtt_mmio_size: u32,
    /// Optional MMIO-visible GTT PTE table base. Older i9xx/Pineview expose
    /// this through a separate BAR; GM965/G45 use the upper part of GTTMMADR.
    pub gtt_pte_base: Option<MmioAddr<Mmio32>>,
    /// CPU-visible graphics aperture base, if programmed. This is a physical
    /// scanout address, not an MMIO window.
    pub gmadr_base: Option<u64>,
    pub gmadr_size: u32,
    pub stolen_base: u64,
    pub stolen_size: u32,
    pub gtt_size: u32,
    /// Optional PCI GCFGC value captured by the chipset/northbridge driver.
    ///
    /// Legacy GMCH CDClk selection lives in PCI config space rather than the
    /// display MMIO BAR. When this is unavailable the shared GMA layer falls
    /// back to conservative libgfxinit defaults.
    pub gcfgc: Option<u16>,
}

impl GmaResources {
    pub fn validate(&self) -> Result<(), crate::gma::error::GmaError> {
        let base = self.gtt_mmio_base.raw();
        if base == 0
            || self
                .gtt_mmio_size
                .checked_sub(1)
                .and_then(|last| base.checked_add(u64::from(last)))
                .and_then(|last| usize::try_from(last).ok())
                .is_none()
        {
            return Err(crate::gma::error::GmaError::MmioUnavailable);
        }
        if self.gmadr_size == 0 || self.stolen_size == 0 || self.gtt_size == 0 {
            return Err(crate::gma::error::GmaError::GttSetupFailed);
        }
        Ok(())
    }
}
