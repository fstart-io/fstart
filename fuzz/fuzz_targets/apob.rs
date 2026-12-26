//! The APOB, which the PSP's boot loader leaves in DRAM: reading what the
//! platforms take from it never panics, and what it says is there makes a
//! memory map without overlaps and an order of all threads but the first.
#![no_main]

use fstart_driver_amd::apob::{Apob, ccx, event, mem, nps, smbios, sysmap};
use fstart_driver_amd::ccx::release;
use fstart_driver_amd::psp::Variant;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (u8, &[u8])| {
    let (variant, data) = input;
    let variant = match variant % 5 {
        0 => Variant::Client,
        1 => Variant::Ssp,
        2 => Variant::Gn,
        3 => Variant::Zp,
        _ => Variant::Rv,
    };
    let Ok(apob) = Apob::new(data, variant) else {
        return;
    };
    assert!(apob.bytes().len() <= data.len());
    for entry in apob.entries().flatten() {
        assert!(entry.bytes().len() >= entry.hmac().len());
    }

    if let Ok(map) = sysmap::first_system_memory_map(&apob)
        && let Ok(map) = map.sorted()
    {
        let _ = map.low_top_above(1 << 30);
        if let Ok(regions) = sysmap::memory_map(variant, map.top, map.holes().iter().copied()) {
            for pair in regions.windows(2) {
                assert!(pair[0].end() <= pair[1].base, "{regions:?}");
            }
        }
    }

    if let Ok(map) = ccx::am4_core_map(&apob)
        && let Ok(order) = release::am4_order(&map)
    {
        // The order takes the first core's threads for all; a map that differs
        // names more or fewer, and the platform refuses it.
        let threads = map.cores().next().map(|(_, _, core)| core.threads);
        if map
            .cores()
            .all(|(_, _, core)| Some(core.threads) == threads)
        {
            assert_eq!(order.len() + 1, map.threads());
        }
        // A thread named twice is refused when it is released again.
        assert!(order.iter().all(|launch| launch.bit < 16));
    }
    for socket in 0..2 {
        if let Ok(map) = ccx::core_map(&apob, socket) {
            let _ = release::sp3_order(&[map]);
        }
        let _ = mem::mem_config(&apob, socket, 0).map(|config| {
            let _ = config.memclk();
            for channel in 0..8 {
                let _ = config.channel_byte(channel);
            }
        });
        if let Ok(spd) = mem::spd(&apob, socket, 0) {
            let _ = spd.dimms_per_channel();
            spd.dimms().for_each(|(_, _, record)| {
                let _ = record.jedec_spd();
            });
        }
    }
    let _ = mem::apcb_boot_info(&apob).map(|info| (info.recovery(), info.dimm_config_updated()));
    let _ = nps::nps(&apob);
    if let Ok(domains) = nps::extra_domains(&apob) {
        domains.for_each(drop);
    }
    event::all_events(&apob).for_each(drop);
    for channels in [2, 8] {
        let _ = smbios::dimms(&apob, channels, |_, _| true);
    }
});
