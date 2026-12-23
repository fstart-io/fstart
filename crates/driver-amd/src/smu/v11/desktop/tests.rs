use super::*;
use crate::apob::ccx::{Ccd, Ccx as ApobCcx, Core, CoreMap};
use crate::ccx::{
    brand, errata, init, mca, pm, release, table::TablePolicy, topology::Thread, x2apic,
};
use crate::cpu::{Identity, Silicon};
use crate::smu::{
    ARGUMENT_COUNT, Smu,
    model::{FastTimer, SmuModel},
    response,
};
use fstart_arch::x86::cpu::msr::testing::MsrSpace;
use std::vec::Vec;
use zerocopy::{FromBytes, IntoBytes};

use super::super::desktop_pptable::{Common, FanCurve, FanSku, Telemetry};

// vmts / v5950, cold boot (boot 1) of the vendor firmware under femu. The
// SMU fixtures retain all six outbound arguments, excluding USB config,
// USB-done and DXIO. The MSR fixtures keep the CCX call sites, excluding
// APIC, cache-routing and microcode (separate platform/loader paths).
struct Trace {
    pptable: &'static [u8],
    messages: &'static str,
    msrs: &'static str,
    signature: u32,
    power_reply: u32,
    l1d_eax: u32,
}

const VMTS: Trace = Trace {
    pptable: include_bytes!("vmts.pptable"),
    messages: include_str!("vmts.smu"),
    msrs: include_str!("vmts.msr"),
    signature: 0x0087_0f10,
    power_reply: 0x41005f,
    l1d_eax: 0,
};
const V5950: Trace = Trace {
    pptable: include_bytes!("v5950.pptable"),
    messages: include_str!("v5950.smu"),
    msrs: include_str!("v5950.msr"),
    signature: 0x00a2_0f10,
    power_reply: 0x69005a,
    l1d_eax: 1 << 14,
};

struct Replies<'a> {
    mailbox: &'a Smu<SmuModel, FastTimer>,
    power: u32,
    name: brand::Name,
}

impl SmuMessages for Replies<'_> {
    async fn send_async(&self, id: u32, args: &mut [u32; ARGUMENT_COUNT]) -> Result<(), SmuError> {
        let requested = args[0];
        self.mailbox.send_async(id, args).await?;
        match id {
            msg::GET_BRAND_STRING => {
                args[0] = u32::from_le_bytes(self.name.as_chunks::<4>().0[requested as usize])
            }
            0x23 => args[0] = self.power,
            _ => {}
        }
        Ok(())
    }
}

fn power_policy(interface: Interface, answer: u32) -> Common {
    let vmr = interface == Interface::Vmr;
    let mut common = Common::default();
    if vmr {
        common.platform.tdp = 1000.into();
    } else {
        common.limits.tdp = 1000.into();
    }
    common.platform.ppt = 1000.into();
    common.platform.tdc = 114.into();
    common.platform.edc = 168.into();
    common.telemetry = Telemetry {
        cpu_full_scale_current: 220.into(),
        soc_full_scale_current: 96.into(),
        ..Default::default()
    };
    common.temp_curve_filter_enable = u8::from(!vmr);
    // SKU rows from SmuV11Dxe 0x75b0 and SmuV11DxeVMR 0x73b0.
    let curve = |power_and_thermal_limit, wire: [u8; 11]| FanSku {
        power_and_thermal_limit,
        curve: FanCurve::read_from_bytes(&wire).unwrap(),
    };
    if vmr {
        common.select_fan(
            answer,
            &[
                curve(0x41005f, [1, 5, 0, 0x32, 0x51, 0x64, 0, 0, 0x32, 0, 1]),
                curve(
                    0x69005a,
                    [1, 5, 0x32, 0x33, 0x4b, 0x64, 0, 0x23, 0x46, 0, 1],
                ),
            ],
        );
    } else {
        common.select_fan(
            answer,
            &[curve(
                0x41005f,
                [1, 5, 0, 0x32, 0x50, 0x64, 0, 0, 0x3c, 0, 1],
            )],
        );
    }
    common
}

fn matches_trace(trace: &Trace, interface: Interface) {
    let vmr = interface == Interface::Vmr;
    let identity = Identity::from_signature(trace.signature).unwrap();
    let die = identity.silicon();
    let apic = x2apic::decide(die, x2apic::ApicModePolicy::Auto, 4).mode;
    let ccx = init::Ccx::new(identity, apic, TablePolicy::default()).unwrap();
    let expected_msrs = trace
        .msrs
        .lines()
        .map(|line| {
            let mut words = line.split_whitespace();
            let cpu = words.next().unwrap().parse::<usize>().unwrap();
            let index = u32::from_str_radix(words.next().unwrap(), 16).unwrap();
            let value = u64::from_str_radix(words.next().unwrap(), 16).unwrap();
            (cpu, (index, value))
        })
        .collect::<Vec<_>>();
    let trace_msrs = |cpu| {
        expected_msrs
            .iter()
            .filter_map(move |&(c, pair)| (c == cpu).then_some(pair))
    };
    let trace_p0 = trace_msrs(0).find(|&(i, _)| i == 0xc001_0064).unwrap().1;
    let name: brand::Name = trace_msrs(0)
        .filter(|&(i, _)| (0xc001_0030..=0xc001_0035).contains(&i))
        .flat_map(|(_, value)| value.to_le_bytes())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();

    let model = SmuModel::new(super::super::MAILBOX, response::OK);
    let mailbox = model.smu(super::super::id_limit(die));
    let smu = Replies {
        mailbox: &mailbox,
        power: trace.power_reply,
        name,
    };
    let smn = mailbox.smn();
    let bsp = Thread::new(die, 0, true, true);
    let cpu = || {
        MsrSpace::new([
            (0x179, 23),
            (0xc001_0015, 0x0100_0000),
            (0xc001_0064, trace_p0),
        ])
    };
    let bsp_cpu = cpu();
    let policy = init::Policy {
        cstates: pm::CstatePolicy {
            io_base: 0x413,
            ..Default::default()
        },
        ..Default::default()
    };
    let wdt = pm::wdt_setting(die, pm::Wdt::DEFAULT, 0);

    enable_sata_activity_led(&smu).unwrap();
    ccx.run_tables(&bsp_cpu, &bsp);
    brand::write(&bsp_cpu, &brand::read(&smu, brand::message(die)));
    oc_capabilities(&smu, 0).unwrap();
    let answer = power_and_thermal_limit(&smu).unwrap();
    if vmr {
        // Effective MSI build PCD 549h is 3, but the trace reads the
        // package fuse clear. A nonzero policy must not send 52h by itself.
        vmr_package_override(&smu, smn, 3).unwrap();
    }
    let common = power_policy(interface, answer);
    let ids = [0, 1, 2, 3]; // initial IDs of the four emulated CPUs
    let table = 0x7dc3_2118;
    let dma = if vmr {
        assert_eq!(VmrPpTable::new(common, &ids).as_bytes(), trace.pptable);
        PowerTableDma::Vmr { table }
    } else {
        assert_eq!(MtsPpTable::new(common, &ids).as_bytes(), trace.pptable);
        PowerTableDma::Mts {
            table,
            lane_map: 0x7dc3_2c98,
        }
    };
    assert_eq!(
        publish_power(&smu, dma, 0x7b67_e000).unwrap(),
        trace.power_reply
    );
    let weights = pm::read_cac_weights(die, &smu).unwrap();
    // The enabled CCDs and cores as evidenced by the trace's THREAD_ENABLE
    // writes. The femu IDs are compact even on VMR with two CCDs.
    let ccd = |id, cores| Ccd {
        id,
        ccxs: [ApobCcx {
            id: 0,
            cores: (0..cores)
                .map(|id| Core {
                    id,
                    threads: [true, true],
                })
                .collect(),
        }]
        .into_iter()
        .collect(),
    };
    let map = CoreMap {
        ccds: if vmr {
            [ccd(0, 1), ccd(1, 1)].into_iter().collect()
        } else {
            [ccd(0, 2)].into_iter().collect()
        },
    };
    if !vmr {
        errata::am4_early(&bsp_cpu, &bsp, &ccx.ids, trace.l1d_eax);
        pm::init_wdt(&bsp_cpu, wdt, None);
    }
    smn.write32(release::SmuPwr::ccd(0).thread_enable, 1);
    for link in release::am4_order(&map).unwrap() {
        release::launch(smn, &smu, &link, die).unwrap();
    }
    assert_eq!(
        smn.read32(release::SmuPwr::ccd(0).thread_enable),
        if vmr { 3 } else { 15 }
    );
    if vmr {
        assert_eq!(smn.read32(release::SmuPwr::ccd(1).thread_enable), 3);
    }
    mca::init(&bsp_cpu, &bsp);
    pm::write_cac_weights(&bsp_cpu, &weights);
    ccx_done(
        &smu,
        interface,
        &CcxDonePolicy {
            feature_mask: interface.feature_mask(),
            dc_btc: Some([if vmr { 0x77 } else { 0x80 }, 0]),
            fll_btc: vmr,
            vdd_off_vid: None,
        },
    )
    .unwrap();
    configure_lclk(&smu, interface, None, &[]).unwrap();
    ccx.all_threads(&bsp_cpu, &bsp, &policy, wdt);
    let sync = errata::Am4MsrSync::capture(&bsp_cpu, die);
    assert_eq!(
        bsp_cpu
            .into_inner()
            .writes
            .iter()
            .copied()
            .filter(not_apic)
            .collect::<Vec<_>>(),
        trace_msrs(0).collect::<Vec<_>>(),
        "BSP"
    );
    for apic_id in 1..4 {
        let thread = Thread::new(die, apic_id, true, false);
        let cpu = cpu();
        errata::am4_early(&cpu, &thread, &ccx.ids, trace.l1d_eax);
        // SAFETY: no microcode buffer in this trace check.
        unsafe {
            ccx.ap_init(
                &cpu,
                &thread,
                &init::ApInputs {
                    microcode: None,
                    wdt,
                    wdt_severity: None,
                    cac_weights: &weights,
                    rmp: None,
                },
            )
        }
        .unwrap();
        ccx.all_threads(
            &cpu,
            &thread,
            &policy,
            if vmr { Some(pm::Wdt::DEFAULT) } else { wdt },
        );
        sync.apply(&cpu);
        assert_eq!(
            cpu.into_inner()
                .writes
                .iter()
                .copied()
                .filter(not_apic)
                .collect::<Vec<_>>(),
            trace_msrs(apic_id as usize).collect::<Vec<_>>(),
            "AP {apic_id}"
        );
    }
    oc_capabilities(&smu, 0xfefe_fefe).unwrap();
    if vmr {
        // The FCH's SATA task: neither controller has a drive.
        send1(&smu, 0x46, 0x101).unwrap();
    }
    assert!(!super::super::cppc_info(&smu).unwrap().enabled());
    assert!(!super::super::cppc_info(&smu).unwrap().enabled());
    firmware_version(&smu).unwrap();
    let expected_messages = trace
        .messages
        .lines()
        .map(|line| {
            let mut words = line
                .split_whitespace()
                .map(|word| u32::from_str_radix(word, 16).unwrap());
            (
                words.next().unwrap(),
                core::array::from_fn(|_| words.next().unwrap()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(*model.sent.borrow(), expected_messages);

    // Not sent by the cold donor because femu answers 0 to CPPC INFO.
    // On the real PCC path these must still use the desktop ID pair and
    // nominal-first order. Neither desktop should send a reset-on-flood ID.
    model.sent.borrow_mut().clear();
    assert!(super::super::reset_cpu_on_sync_flood(&smu, die, true).is_err());
    assert!(send1(&smu, 0x54, 0).is_err());
    super::super::cppc_frequencies(&smu, die).unwrap();
    let nominal_id = if vmr { 0x39 } else { 0x3f };
    assert_eq!(
        *model.sent.borrow(),
        [(nominal_id, [0; 6]), (nominal_id + 1, [0; 6])]
    );
}

fn not_apic((msr, _): &(u32, u64)) -> bool {
    *msr != 0x1b
}

#[test]
fn vmts_vendor_boot() {
    matches_trace(&VMTS, Interface::Mts);
}

#[test]
fn v5950_vendor_boot() {
    matches_trace(&V5950, Interface::Vmr);
    // The other Vermeer trace returns a different SKU from the same SMU
    // query. It must not get either the 5950X curve or Matisse's 65 W one.
    let other_sku = VmrPpTable::new(power_policy(Interface::Vmr, 0x41005f), &[0, 1, 2, 3]);
    assert_eq!(other_sku.as_bytes(), include_bytes!("vvmr.pptable"));
    // Unlike the compact IDs in the femu trace, CCD1 on silicon starts at
    // 0x10 and must receive the complex-scoped table just like CCD0.
    let ccd1 = Thread::new(Silicon::Vmr, 0x10, true, false);
    assert_eq!(ccd1.location().die, 1);
    let ccx = init::Ccx::new(
        Identity::from_signature(V5950.signature).unwrap(),
        x2apic::ApicMode::XApic,
        TablePolicy::default(),
    )
    .unwrap();
    let cpu = MsrSpace::new([]);
    ccx.run_tables(&cpu, &ccd1);
    assert_eq!(cpu.into_inner().get(0xc001_1093), 0x501680);
    // vvmr is stepping B2: the second write to DE_CFG at 09dad751
    // uses core revision 40h even though the CPU revision is 20h.
    let ccx_b2 = init::Ccx::new(
        Identity::from_signature(0x00a2_0f12).unwrap(),
        ccx.apic,
        TablePolicy::default(),
    )
    .unwrap();
    let cpu = MsrSpace::new([]);
    ccx_b2.run_tables(&cpu, &Thread::new(Silicon::Vmr, 0, true, true));
    assert_eq!(cpu.into_inner().get(0xc001_1029), 0x0001_0003_1000_0000);
}
