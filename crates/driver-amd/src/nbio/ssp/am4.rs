//! The SSP NBIO on the single-quadrant AM4 I/O die.

use super::{Nbio, NbioPolicy, tables};
use crate::cpu::Silicon;
use fstart_pci::ConfigRegionAccess;
mod hda;
pub use hda::{HDA_APERTURE, VerbStream, initialize_hda};

/// AM4-only base and NBIF straps. The defaults are those of the AM4 stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Enables PCIe core 0x70[31:29] and 0x74[31:14] settings (PCD 0x259).
    pub pcie_core_feature_a: bool,
    /// Enables PCIe core 0x70[23:20] and 0x74[23:13] settings (PCD 0x10).
    pub pcie_core_feature_b: bool,
    /// Enables the NBIF TPH straps (PCD 0x1d9).
    pub nbif_tph: bool,
    /// Sets bit 16 of SMN 0x04000200 in the NBIO window (PCD 0x3da).
    pub sdpmux_bit16: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            pcie_core_feature_a: true,
            pcie_core_feature_b: true,
            nbif_tph: true,
            sdpmux_bit16: false,
        }
    }
}

/// The socket table, on the die's only NBIO.
pub fn socket_table<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    nbio.run_table(tables::am4::SOCKET, nbio.index, policy);
}

/// The IOMMU table, then the EFR and enable steps.
pub fn iommu_init<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    nbio.run_table(tables::am4::IOMMU, nbio.index, policy);
    nbio.iommu_post_table(policy);
}

/// AM4 PEI per-root NBIO init. The platform supplies the IOAPIC BAR;
/// the vendor places it between the main table and the IOAPIC features.
/// Call after [`super::sb_location`] and [`socket_table`], before setting SMU BAR.
/// `nbio` is the AM4 root bridge's NBIO.
pub fn base_init<P: ConfigRegionAccess + Clone>(
    nbio: &Nbio<P>,
    policy: &NbioPolicy,
    ioapic_base: u64,
) {
    super::base_init_inner(nbio, policy, tables::am4::NBIO, Some(ioapic_base));
    nbif_init(nbio, policy);
}

/// Initial NBIF setup and the refresh following DXIO reconfiguration on AM4.
/// The vendor reapplies the bus straps and the scope-4 table on both passes.
pub fn nbif_init<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    nbio.set_nbif_bus_numbers(policy);
    // AmdNbioBaseSspPei 0x09e195c2 / 0x09e19997: SYSHUB bit 9 (not the SP3
    // DXE bit 11), on Vermeer only.
    if nbio.generation == Silicon::Vmr {
        nbio.modify32(nbio.at(0x0181_1000), 1 << 9, 1 << 9);
    }
    if policy.am4.sdpmux_bit16 {
        nbio.modify32(nbio.at(0x0400_0200), 1 << 16, 1 << 16);
    }
    nbio.run_table(tables::am4::SDPMUX, nbio.index, policy);
}

/// MSI AmdNbioPciePei 21be6180-733a-443b-df46-41c008047687, 0x09e482c9.
/// The platform supplies the subsystem ID (device << 16 | vendor).
/// HD Audio can use a separate ID and latches its write with a different value.
pub fn subsystem_ids<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, subsystem: u32, hd_audio: u32) {
    use crate::nbio::iohc::NB_ADAPTER_ID_W;
    if subsystem != 0 {
        nbio.write32(nbio.at(NB_ADAPTER_ID_W.address()), subsystem);
        nbio.write32(nbio.at(0x13f0_0078), subsystem);
        for (nbif, reg) in [
            (1, 0x4_104c),
            (1, 0x4_204c),
            (0, 0x4_004c),
            (1, 0x4_004c),
            (2, 0x4_004c),
            (0, 0x3_1004),
            (1, 0x3_1004),
            (1, 0x3_1204),
            (1, 0x3_1404),
            (2, 0x3_1004),
            (0, 0x4_104c),
            (2, 0x4_104c),
        ] {
            nbio.write32(nbio.nbif(nbif) + reg, subsystem);
        }
    }
    if hd_audio != 0 {
        // NBIF1 device 0, function 4, subsystem ID override register.
        nbio.write32(nbio.nbif(1) + 0x4_404c, hd_audio);
    }
}
