//! Rome (SSP) and Milan (GN) NBIO: four quadrants per IOD, shared IP and
//! almost the same tables (NBIO_SMU §3.2–§3.5, §4).
//!
//! PEI order (`AmdNbioBaseInit` SSP `ffdf2242`, GN `ffd1e869`), all
//! sockets:
//! 1. [`sb_location`] on every NBIO;
//! 2. [`socket_table`] on the first NBIO of each socket;
//! 3. per NBIO [`base_init`] (NBIO table, IOAPIC features, bus number, NBIF
//!    bus numbers; Milan NBIF extras and the SDPMUX table), then
//!    [`Nbio::set_smu_bar`] with a 1 MiB non-PCI MMIO block of that NBIO;
//! 4. IOMMU PEI: Milan places the IOMMU BAR
//!    ([`super::iommu::Capability::place`], 512 KiB below 4 GiB), then per
//!    NBIO [`iommu_init`];
//! 5. memory-info PPI: [`Nbio::set_tom`] on every NBIO;
//! 6. PCI enumeration: IOAPIC BAR + ID (and Rome's IOMMU BAR); after it,
//!    [`Nbio::nbif_hw_init_lock`] and
//!    [`super::iommu::Capability::enable`].

#[rustfmt::skip]
pub mod tables;
pub mod am4;
pub mod ras;

use fstart_pci::ConfigRegionAccess;

use super::table::Entry;
use super::{Nbio, NbioPolicy};
use crate::cpu::Silicon;

struct Tables {
    socket: &'static [Entry],
    nbio: &'static [Entry],
    sdpmux: &'static [Entry],
    iommu: &'static [Entry],
}

/// The table set of an SP3 I/O die; [`am4`] runs its own.
fn tables(generation: Silicon) -> Tables {
    match generation {
        Silicon::Ssp => Tables {
            socket: tables::rome::SOCKET,
            nbio: tables::rome::NBIO,
            sdpmux: &[],
            iommu: tables::rome::IOMMU,
        },
        Silicon::Gn => Tables {
            socket: tables::milan::SOCKET,
            nbio: tables::milan::NBIO,
            sdpmux: tables::milan::SDPMUX,
            iommu: tables::milan::IOMMU,
        },
        // A handle of a generation this build does not support runs no
        // table (fail closed: callers identify the CPU first).
        _ => Tables {
            socket: &[],
            nbio: &[],
            sdpmux: &[],
            iommu: &[],
        },
    }
}

/// SB location (`ffdf22f5`): the FCH NBIO copies `IOHC::SB_LOCATION` to
/// its IOMMU L1 (IOAGR) and L2; every other NBIO clears it.
pub fn sb_location<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>) {
    use crate::nbio::{iohc::SB_LOCATION, iommu};
    use crate::smn::SmnAccess;
    use tock_registers::interfaces::{Readable, Writeable};
    let sb = nbio.reg(SB_LOCATION);
    if nbio.fch {
        // Fused off: nothing to copy.
        if nbio.fuses().allows(nbio.at(SB_LOCATION.address())) {
            let value = sb.get();
            nbio.reg(iommu::l1_sb_location(iommu::L1_SSP[3])).set(value);
            nbio.reg(iommu::L2_SB_LOCATION).set(value);
        }
    } else {
        sb.set(0);
    }
}

/// The socket table (NBIF function exposure, PCIe core 0 bridge hiding on
/// NBIO1–3, SDPMUX/SST/NBIF clock gating, Milan PME_TURNOFF), run through
/// any NBIO of the socket with quadrant 0. AM4's is [`am4::socket_table`].
pub fn socket_table<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    nbio.run_table(tables(nbio.generation).socket, 0, policy);
}

/// SP3 per-NBIO PEI init after the socket table, without the SMU BAR.
/// The AM4 sequence includes the IOAPIC BAR and lives at [`am4::base_init`].
pub fn base_init<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    let t = tables(nbio.generation);
    base_init_inner(nbio, policy, t.nbio, None);
    nbio.set_nbif_bus_numbers(policy);
    if nbio.generation == Silicon::Gn {
        milan_nbif_extras(nbio, policy);
    }
    nbio.run_table(t.sdpmux, nbio.index, policy);
}

fn base_init_inner<P: ConfigRegionAccess + Clone>(
    nbio: &Nbio<P>,
    policy: &NbioPolicy,
    table: &[Entry],
    ioapic_base: Option<u64>,
) {
    nbio.run_table(table, nbio.index, policy);
    if let Some(base) = ioapic_base {
        nbio.set_ioapic_bar(base);
    }
    nbio.ioapic_features();
    nbio.set_bus_number();
}

/// Milan `ffd1e0b0` after the bus numbers. The package-class-0x80 branch
/// (hide NBIF0/1 F2) is not SP3 and omitted.
fn milan_nbif_extras<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    let field = |v: u8| (v as u32) << 2;
    if let Some(v) = policy.milan.nbif_mgcg {
        (0..3).for_each(|k| {
            nbio.modify32(
                nbio.nbif(k) + super::nbif::MGCG_CTL_LCLK,
                0xFF << 2,
                field(v),
            )
        });
    }
    if let Some(v) = policy.milan.nbif_alt_mgcg {
        [0x0141_0020, 0x0181_0020, 0x0140_3BA8, 0x0180_3BA8]
            .iter()
            .for_each(|&a| nbio.modify32(nbio.at(a), 0xFF << 2, field(v)));
    }
    if policy.milan.pcd_0x70 {
        // Not quadrant-relative in the decompile (INF).
        nbio.modify32(0x0400_0200, 0, 1 << 16);
    }
}

/// IOMMU PEI per NBIO: the IOMMU table, then the EFR/SNP/enable steps.
/// AM4's is [`am4::iommu_init`].
pub fn iommu_init<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>, policy: &NbioPolicy) {
    nbio.run_table(tables(nbio.generation).iommu, nbio.index, policy);
    nbio.iommu_post_table(policy);
}

/// SMU-DXE SP3 workaround on every NBIO of the socket: NBIF ALT
/// `0x01811000` bit 11 (`smu.syshub_bit11`).
pub fn smu_syshub_bit11<P: ConfigRegionAccess + Clone>(nbio: &Nbio<P>) {
    nbio.modify32(nbio.at(0x0181_1000), 0, 1 << 11);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbio::nbio_tests::nbio;

    #[test]
    fn am4_nbio_matches_the_vendor_init_phases() {
        use crate::df::ssp::AM4_NBIO_INDEX;
        use crate::nbio::iohc::DramTops;
        use crate::nbio::iommu::{Base, Capability};

        let (m, n) = nbio(Silicon::Vmr, AM4_NBIO_INDEX, 0);
        let policy = NbioPolicy::am4();
        let trace = include_str!("fixtures/v5950-nbio-init.txt");
        let mut final_values = std::collections::BTreeMap::new();
        let mut phase = |name: &str| {
            let expected: std::vec::Vec<_> = trace
                .lines()
                .skip_while(|line| *line != name)
                .skip(1)
                .take_while(|line| !line.starts_with('['))
                .map(|line| {
                    let (a, v) = line.split_once(' ').unwrap();
                    (
                        0,
                        u32::from_str_radix(a, 16).unwrap(),
                        u32::from_str_radix(v, 16).unwrap(),
                    )
                })
                .collect();
            assert!(!expected.is_empty(), "missing fixture phase {name}");
            let writes = core::mem::take(&mut m.0.borrow_mut().log);
            for (i, (actual, expected)) in writes.iter().zip(&expected).enumerate() {
                assert_eq!(actual, expected, "{name} write {i}");
            }
            assert_eq!(writes.len(), expected.len(), "write count for {name}");
            final_values.extend(expected.into_iter().map(|(bus, a, v)| ((bus, a), v)));
        };
        sb_location(&n);
        am4::socket_table(&n, &policy);
        am4::base_init(&n, &policy, 0xfec0_1000);
        assert!(n.set_smu_bar(0xfd00_0000));
        phase("[base]");
        assert!(n.set_psp_bar(0xfd20_0000));
        phase("[psp-bar]");
        n.set_tom(DramTops {
            tom: 0x8000_0000,
            tom2: None,
        });
        phase("[tom]");
        am4::nbif_init(&n, &policy);
        phase("[nbif-refresh]");
        am4::subsystem_ids(&n, 0x7b90_1462, 0xeb90_1462);
        phase("[pcie-ids]");
        // PEI places the BAR without enabling it. Check the DXE enable
        // separately, and start with XT/GA set so we exercise their clear.
        let efr = (0, 0, 2, 0x80);
        m.0.borrow_mut().config.insert(efr, 0x0000_4084);
        // SAFETY: this is D0F2 backed by the NBIO test model.
        let capability = unsafe { Capability::on_bus(n.pci_ref(), 0, 0) };
        capability.place(Base::new(0xfd50_0000).unwrap());
        am4::iommu_init(&n, &policy);
        phase("[iommu]");
        assert_eq!(m.0.borrow().config[&efr], 0x0000_4000);
        assert!(capability.enable());
        assert_eq!(m.0.borrow().config[&(0, 0, 2, 0x44)], 0xfd50_0001);
        n.nbif_hw_init_lock();
        phase("[locks]");
        assert_eq!(m.0.borrow().smn, final_values);
    }

    #[test]
    fn sb_location_fch_and_others() {
        let (m, fch) = nbio(Silicon::Ssp, 0, 0);
        m.0.borrow_mut()
            .smn
            .insert((0, crate::nbio::iohc::SB_LOCATION.address()), 0x0003_0004);
        sb_location(&fch);
        let (m2, other) = nbio(Silicon::Ssp, 2, 0x40);
        m2.0.borrow_mut().smn.insert((0x40, 0x13D1_007C), 5);
        sb_location(&other);
        assert_eq!(m.0.borrow().smn[&(0, 0x1530_0024)], 0x0003_0004);
        assert_eq!(m.0.borrow().smn[&(0, 0x13F0_112C)], 0x0003_0004);
        assert_eq!(m2.0.borrow().smn[&(0x40, 0x13D1_007C)], 0);
    }

    #[test]
    fn rome_socket_table_exposure() {
        let (m, n) = nbio(Silicon::Ssp, 0, 0);
        socket_table(&n, &NbioPolicy::default());
        let s = m.0.borrow();
        let exist = |a: u32| s.smn.get(&(0, a)).copied().unwrap_or(0) & (1 << 28) != 0;
        // SATA on NBIO1/2, CCP on NBIO2, PTDMA everywhere, NTB/HDA off.
        assert!(exist(0x1063_5000) && exist(0x1073_6000));
        assert!(!exist(0x1053_5000) && !exist(0x1083_5000));
        assert!(exist(0x1073_4200) && !exist(0x1053_4200));
        assert!(exist(0x1013_4400) && exist(0x1083_4400));
        assert!(!exist(0x1093_4200) && !exist(0x1073_4800));
    }

    #[test]
    fn milan_base_init_respects_fuses() {
        use crate::df::topology::RootBridge;
        use crate::nbio::Fuses;
        use crate::smn::model::Model;
        let model = Model::default();
        let rb = RootBridge {
            socket: 0,
            segment: 0,
            index: 1,
            fabric_id: 0,
            bus_base: 0x20,
            bus_limit: 0x3f,
            primary: false,
        };
        // NBIF2 of quadrant 1 (aperture 0x10A) fused off.
        let fuses = Fuses {
            word: [0x1000_0000, 0],
        };
        // SAFETY: model.
        let n = unsafe { Nbio::new(model.clone(), Silicon::Gn, &rb, fuses) };
        base_init(&n, &NbioPolicy::default());
        let s = model.0.borrow();
        assert!(s.log.iter().all(|&(_, a, _)| a >> 20 != 0x10A));
        assert!(s.smn.contains_key(&(0x20, 0x1063_101C)), "NBIF1 bus strap");
        assert!(
            s.smn.contains_key(&(0x20, 0x04E0_0400)),
            "SDPMUX of quadrant 1"
        );
    }
}
