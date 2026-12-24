//! SSP's fabric RAS and scrubber on the single-node AM4 I/O die.

use fstart_pci::ConfigRegionAccess;
use tock_registers::fields::FieldValue;
use tock_registers::interfaces::{ReadWriteable, Readable};

use super::{AM4_IOMS, AM4_PIE, Fabric, Policy, SCRUB_BASE, SCRUB_LIMIT, SocketMemory, v3};
use crate::df::{Target, dram, gn};

/// AmdFabricSspPei fe72846d-6c19-4237-9052-9c693cf409e3, AM4 component
/// table at MSI VA 0x09dc024c. Type 7 has instance IDs but no fabric IDs.
const AM4_COMPONENTS: &[(u8, &[u8])] = &[
    (6, &[0, 1]),
    (0, &[2, 3]),
    (5, &[AM4_IOMS]),
    (4, &[AM4_PIE]),
    (7, &[6, 7]),
];
const AM4_GLOBAL_CTRL: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7];

pub(super) fn ras_and_scrub<P: ConfigRegionAccess + Clone>(
    df: &Fabric<P>,
    policy: &Policy,
    mem: Option<&SocketMemory>,
) {
    v3::pie_ras_node(df, 0, policy.ras, Some(AM4_COMPONENTS), AM4_GLOBAL_CTRL);
    if let Some(mem) = mem {
        scrub(df, policy, mem);
    }
}

/// The AM4 I/O die has one scrub region (MSI 0x09dbf8b8); it starts from
/// the ABL DRAM rules on PIE 5, not the SP3 PIE 0x1e.
fn scrub<P: ConfigRegionAccess + Clone>(df: &Fabric<P>, policy: &Policy, mem: &SocketMemory) {
    let map = dram::read::<v3::Df3, _>(df, 0, Target::Instance(AM4_PIE));
    // SAFETY: scrubber of node 0. A zero limit leaves scrubbing disabled.
    if unsafe { df.node(0, v3::SCRUB_LIMIT) }.get() == 0 || mem.present & 0b11 == 0 {
        return;
    }
    let channels = mem.channels.min(2);
    let ctl = policy.scrub_channel;
    if ctl.ctl0 || ctl.ctl1 {
        v3::scrub_channels(df, 0, channels, mem.present, ctl);
    }
    if policy.scrub_hours == 0 {
        return;
    }
    // AmdFabricSspPei uses component type 6 when there is no type 9
    // (0x09dbd67b), so only the two CS fabric IDs feed the scrubber.
    let dram: heapless::Vec<_, 8> = map
        .rules
        .iter()
        .filter(|r| r.dst < 2)
        .take(8)
        .copied()
        .collect();
    let regions = gn::scrub_regions(&dram, 0, map.hole_base, Some(1));
    let [region] = regions.as_slice() else { return };
    let bytes = map
        .ranges()
        .filter(|&(_, _, dst)| dst < 2)
        .map(|(base, end, _)| end.saturating_sub(base))
        .sum::<u64>();
    if bytes == 0 {
        return;
    }
    let seq = gn::seq_scrub_mode(gn::interleave_mode(&regions));
    let rate = v3::sequence_scrub_rate(policy.scrub_hours, bytes, seq, policy.scrub_rate_cap);
    v3::set_scrub_region(df, 0, 0, region, FieldValue::none());
    // SAFETY: scrubber 0 of the AM4 node.
    unsafe {
        // In the AM4 program only bits 25:24 of the shared four-bit
        // sequence field are changed; bits 27:26 are preserved.
        let hi = df.node(0, v3::SCRUB_ADDR_HI);
        let live_seq = hi.read(v3::SCRUB_ADDR_HI::SEQ_SCRUB_MODE);
        hi.modify(
            v3::SCRUB_ADDR_HI::SEQ_SCRUB_MODE.val(live_seq & 0b1100 | u32::from(seq))
                + v3::SCRUB_ADDR_HI::NUM_SEQ_SCRUBS_CSTATE_EXIT
                    .val(u32::from(policy.num_seq_scrubs_cstate_exit.min(15))),
        );
        df.node(0, v3::SCRUB_LIMIT)
            .modify(SCRUB_LIMIT::RATE.val(u32::from(rate)));
        df.node(0, v3::SCRUB_BASE)
            .modify(SCRUB_BASE::EN::SET + SCRUB_BASE::REGION_EN::SET);
    }
}
