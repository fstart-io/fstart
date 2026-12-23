//! SSP and AM4 Data Fabric init (AmdFabricSspPei).
//!
//! Order: clock gating → CS → CCM (F4xC8) → PIE RAS → scrubber.

use fstart_pci::ConfigRegionAccess;
use tock_registers::interfaces::{ReadWriteable, Writeable};

mod am4;

use super::Fabric;
use super::topology::Topology;
use super::v3::{self, CCM_F4XC8, ChannelCtl, RasFields, SCRUB_BASE, SCRUB_LIMIT, SocketMemory};
use crate::cpu::{Revision, Silicon};

/// The NBIO SMN window selected for the single-root AM4 I/O die.
pub const AM4_NBIO_INDEX: u8 = 3;
pub(super) const AM4_IOMS: u8 = 4;
/// DF instance holding the AM4 DRAM map and MMIO hole.
pub const AM4_PIE: u8 = 5;

/// SSP/AM4 fabric policy; `Default` keeps the donor boot defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// F0x3F8 fields: PCD 0xC3 (keep), 0xC4 (0xFF → 6); bit 3 cleared.
    pub ras: RasFields,
    /// Scrub period in hours, 0 = off (PCD 0x25: 0xFF → 24 h).
    pub scrub_hours: u8,
    /// F6xB8 controls (PCD 0xC0, 0xC1 TRUE; 0xC2 0xFF → mode 0).
    pub scrub_channel: ChannelCtl,
    /// Rome PCD 0xC5 (TRUE): rate index capped at 3, F2x228 rate field 0.
    /// AM4 PCD 0x121: use the sequential scrub mode as the rate if enabled.
    pub scrub_rate_cap: bool,
    /// AM4 PCD 0x3CD: F6x4C[31:28], capped at 15 (including Auto/0xFF).
    pub num_seq_scrubs_cstate_exit: u8,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            ras: RasFields::default(),
            scrub_hours: 24,
            scrub_channel: ChannelCtl {
                ctl0: true,
                ctl1: true,
                mode: ChannelCtl::mode_from_option(0xFF),
            },
            scrub_rate_cap: true,
            num_seq_scrubs_cstate_exit: 15,
        }
    }
}

/// PEI fabric init on every socket. `memory[socket]` from the APOB.
pub fn init<P: ConfigRegionAccess + Clone>(
    df: &Fabric<P>,
    topology: &Topology,
    revision: Revision,
    policy: &Policy,
    memory: &[SocketMemory],
) {
    let sockets = topology.sockets;
    let am4 = matches!(topology.generation, Silicon::Mts | Silicon::Vmr);
    // IDS hook 0x20000005 has no handler: the value stays 1.
    v3::clock_gating(df, sockets, 1);
    v3::cs_init_instances(df, sockets, !am4);
    for s in 0..sockets {
        // SAFETY: F4xC8 of an existing node.
        unsafe { df.node(s, CCM_F4XC8) }.set(0x0702_0000);
    }
    if am4 {
        am4::ras_and_scrub(df, policy, memory.first());
    } else {
        v3::pie_ras(df, sockets, policy.ras, true);
        for (s, mem) in (0..sockets).zip(memory) {
            scrub(df, s, revision, policy, mem);
        }
    }
}

/// Scrubber of one socket (`ffdc9eec`).
fn scrub<P: ConfigRegionAccess + Clone>(
    df: &Fabric<P>,
    socket: u8,
    revision: Revision,
    policy: &Policy,
    mem: &SocketMemory,
) {
    let size = v3::rome_scrub_bytes(df, socket);
    if size == 0 || mem.present == 0 {
        return;
    }
    let ctl = policy.scrub_channel;
    if ctl.ctl0 || ctl.ctl1 {
        v3::scrub_channels(df, socket, mem.channels, mem.present, ctl);
    }
    if policy.scrub_hours == 0 {
        return;
    }
    let rate = v3::scrub_rate(policy.scrub_hours, size, 6);
    let rate = if policy.scrub_rate_cap {
        rate.min(3)
    } else {
        rate
    };
    // SAFETY: scrubber registers of an existing node; rate before enable.
    unsafe {
        df.node(socket, v3::SCRUB_LIMIT)
            .modify(SCRUB_LIMIT::RATE.val(u32::from(rate)));
        df.node(socket, v3::SCRUB_BASE)
            .modify(SCRUB_BASE::EN::SET + SCRUB_BASE::REGION_EN::SET);
    }
    if revision == Revision::SspB0 {
        v3::cs_f2x228(df, socket, mem.channels, rate, policy.scrub_rate_cap);
    }
}

#[cfg(test)]
mod tests {
    use super::super::topology::{discover, tests::df3_system};
    use super::*;
    use crate::cpu::Silicon;

    #[test]
    fn am4_plans_the_cold_boot_root() {
        use crate::df::{model::DfModel, plan, program};

        let m = DfModel::default();
        let df = Fabric::new(m.clone());
        // v5950 boot 1, topology and the ABL bus map before DXE enumeration.
        m.set(0, None, 1, 0x204, 0x0001_0001);
        m.set(0, None, 0, 0xA0, 0x7F00_0043);
        m.set(0, None, 0, 0x40, 0x20);
        let t = discover(&df, Silicon::Vmr).unwrap();
        let rb = t.primary();
        assert_eq!(
            (
                t.node_count(),
                rb.index,
                rb.fabric_id,
                rb.bus_base,
                rb.bus_limit
            ),
            (1, 3, 4, 0, 127)
        );
        let p = plan::plan(
            &plan::Input {
                tom: 0x8000_0000,
                tom2: 0,
                ecam_base: 0xF000_0000,
                ecam_size: 128 << 20,
                phys_addr_bits: 48,
                root_bridges: &t.root_bridges,
                mmio_pairs: 16,
            },
            &plan::Policy::am4(),
        )
        .unwrap();
        // SAFETY: the discovered node is backed by the test model.
        let nodes = unsafe { df.each(&t.nodes) };
        program::mmio::<v3::Df3, _>(&nodes, &p.mmio);
        program::io::<v3::Df3, _>(&nodes, &p.io);
        for (off, value) in [
            (0x200, 0xf800),
            (0x204, 0xfebf),
            (0x208, 0x43),
            (0x210, 0x1000000),
            (0x214, 0xfffcffff),
            (0x218, 0x43),
            (0x220, 0x8000),
            (0x224, 0xefff),
            (0x228, 0x43),
            (0x240, 0xfed0),
            (0x244, 0xfed0),
            (0x248, 0x43),
            (0xc0, 3),
            (0xc4, 0x01fff004),
        ] {
            assert_eq!(m.get(0, None, 0, off), value, "F0x{off:03x}");
        }
        init(&df, &t, Revision::VmrB2, &Policy::default(), &[]);
        assert_eq!(m.get(0, None, 4, 0xc8), 0x0702_0000);
        assert_eq!(m.get(0, Some(7), 0, 0x3f8), 0x66600);
        assert!(
            !m.log()
                .iter()
                .any(|&((_, i, _, _), _)| i.is_some_and(|i| i > 7))
        );
    }

    #[test]
    fn init_rome_1p() {
        let m = df3_system(1, 0b1111);
        let df = Fabric::new(m.clone());
        let t = discover(&df, Silicon::Ssp).unwrap();
        // 256 GiB behind the scrubber, no hole rule.
        m.set(0, None, 6, 0x44, ((256 << 10) - 1) << 4);
        m.set(0, Some(3), 6, 0xB8, 0xF);
        m.set(0, Some(1), 2, 0x228, 0xFFFF_FFFF);
        let mem = SocketMemory {
            channels: 8,
            present: 0b0000_0101,
        };
        init(&df, &t, Revision::SspB0, &Policy::default(), &[mem]);
        assert_eq!(m.get(0, None, 0, 0x3F0), 1);
        assert_eq!(m.get(0, None, 4, 0xC8), 0x0702_0000);
        // Rate 5 for 256 GiB, capped to 3; enable after the rate.
        assert_eq!(m.get(0, None, 6, 0x44) & 0xF, 3);
        assert_eq!(m.get(0, None, 6, 0x40), 3);
        // Channel 0 present: controls on, mode 0; channel 3 absent: bits 1:0
        // cleared, mode kept.
        assert_eq!(m.get(0, Some(0), 6, 0xB8), 0x3);
        assert_eq!(m.get(0, Some(3), 6, 0xB8), 0xC);
        // SSP-B0 F2x228 on every channel: rate field 0 (capped), bit 24 set.
        assert_eq!(m.get(0, Some(1), 2, 0x228), 0xC1FF_FFFF);
        assert_eq!(m.get(0, Some(7), 2, 0x228), 0x0100_0000);
    }
}
