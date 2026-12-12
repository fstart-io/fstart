// SPDX-License-Identifier: MIT OR Apache-2.0
//! The register writes of the Zeppelin flow, in the order the flow runs its
//! phases, against the host model of the dies. The board hooks write
//! markers, so their places in the sequence are pinned too. MP init is
//! stood in by the SMU's AP release.
extern crate std;
use super::{Config, DxioConfig, FchConfig};
use crate::zeppelin::{
    Die, NONPCI_MMIO_SIZE,
    silicon::{self, Identity, SmuPages, SmuPolicy, State},
};
use crate::{
    acpi::{self, Board},
    noncar::acpi::{cpus, root_bridge},
};
use fstart_arch::x86::cpu::msr::testing::MsrSpace;
use fstart_core::description::PciRootInfo;
use fstart_driver_amd::cpu::{Package, Revision};
use fstart_driver_amd::{
    apob::{self, Apob},
    df::{
        self,
        root::{Root, planned},
    },
    dxio::{self, Descriptor, SataChannel},
    fch::{
        self, FchHw, irq,
        testing::{Space, Spaces},
    },
    smu::{
        self,
        threads::{self, Policy},
        v9,
    },
    testing::{Hw, low},
};
use fstart_pci::{PCI_BAR0, PCI_PRIMARY_BUS, PciAddress, PciEcam, PciWindow, PciWindowKind};
use std::vec::Vec;

const fn pcie(start: u8, end: u8, device: u8, function: u8) -> Descriptor {
    Descriptor {
        turn_off_unused_lanes: true,
        ..Descriptor::pcie(start, end, device, function)
    }
}

/// The MJ11-EC1 engines.
const EC1: &[Descriptor] = &[
    Descriptor {
        turn_off_unused_lanes: true,
        ..Descriptor::sata(0, 3, SataChannel::Other)
    },
    pcie(4, 7, 1, 2),
    pcie(8, 11, 1, 3),
    pcie(12, 13, 1, 4),
    pcie(14, 14, 1, 5),
    pcie(15, 15, 1, 1),
    pcie(31, 24, 3, 1),
    pcie(23, 16, 3, 3),
];

const ROUTES: &[irq::Route] = &[
    irq::Route {
        source: irq::A,
        pic: irq::NC,
        apic: 16,
    },
    irq::Route {
        source: irq::SCI,
        pic: 9,
        apic: 9,
    },
];

/// An APOB with the populated channels of every die and the PIE power flag.
fn apob(dies: u32) -> Vec<u8> {
    let entry = |kind: u32, instance: u32, size: usize, bytes: &[(usize, u8)]| {
        let mut entry = std::vec![0; 48 + size];
        for (i, word) in [apob::group::MEMORY, kind, instance, (48 + size) as u32]
            .into_iter()
            .enumerate()
        {
            entry[4 * i..4 * i + 4].copy_from_slice(&word.to_le_bytes());
        }
        for &(offset, byte) in bytes {
            entry[offset] = byte;
        }
        entry
    };
    let entries: Vec<u8> = (0..dies)
        .flat_map(|die| {
            // 1/2: the memory configuration.
            entry(2, die, 0x10, &[(0x38, 1), (0x39, 1)])
        })
        // 1/0xf: the PIE power settings.
        .chain(entry(0xf, 0, 0x110, &[(0x130, 1)]))
        .collect();
    let size = (16 + entries.len()) as u32;
    [0x424f_5041, 9, size, 16]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .chain(entries)
        .collect()
}

/// A board hook's marker in the log.
fn marker(hw: &Hw, code: u8) {
    Spaces::write(hw, Space::Io, 0xe0, 1, code.into());
}

/// The register writes from the FCH pre-init to the ReadyToBoot of the
/// silicon, in the flow's order. `dma` is a free 2 MiB-aligned address
/// below 4 GiB.
fn flow(
    hw: &Hw,
    config: &Config,
    identity: Identity,
    top: (u64, Option<u64>),
    dma: usize,
) -> State {
    let dies: Vec<Die<&Hw>> = unsafe { df::dies(hw) }.collect();
    let fch = hw.fch();
    let msr = MsrSpace::new([]);
    let mut clock = hw.clock();
    let apob = apob(dies.len() as u32);
    let apob = Apob::new(&apob, fstart_driver_amd::psp::Variant::Zp).unwrap();

    // Entry
    fch::post(&fch, 0x30);
    silicon::fch_pre_init(&fch).unwrap();
    marker(hw, 1); // early_init
    fch::post(&fch, 0x31);
    silicon::fch_early_init(&fch, config);
    fch::post(&fch, 0x32);

    // Silicon init
    let config = &{ *config };
    let nonpci = silicon::pre_mp_reset(&dies, &fch, identity, top, Some(&apob), &clock).unwrap();
    marker(hw, 2); // the board's FCH-reset work
    let trained = fstart_core::task::block_on(silicon::pre_mp_dxio(
        &dies,
        &fch,
        &msr,
        config,
        identity,
        top,
        nonpci,
        low(dma + 0x2_0000, dxio::zp::Buffers::new()),
        &clock,
    ))
    .unwrap();
    marker(hw, 3); // the board's link-trained work
    let state = silicon::pre_mp_finish(
        &dies,
        &fch,
        config,
        identity,
        Some(&apob),
        trained,
        low(dma, SmuPages([[0; 4096]; 4])),
        low(dma + 0x1_0000, SmuPolicy([0; 0x80])),
        &clock,
    );
    assert_eq!(state.ioapics[0], state.nonpci[0] + (7 << 20));
    let threads = threads::thread_count(&dies, Policy::DEFAULT).unwrap();
    unsafe { threads::launch(&dies, Policy::DEFAULT, threads - 1, &mut clock) }.unwrap();
    silicon::cpus_up(&dies, &mut clock);
    fch::post(&fch, 0x42);
    silicon::route_interrupts(&fch, config).unwrap();
    // The legacy VGA ranges, to the display's die (die 0's).
    df::zp::route_vga(&dies, dies[0].ioms_fabric_id().into());

    // After resource allocation
    silicon::after_resources(&fch);
    marker(hw, 4); // mainboard_final
    fch::acpimmio::enable_hpet_ioapic(fch.acpi());

    // Ready to boot
    let sata = PciAddress::new(0, 1, 0, 0);
    silicon::ready_to_boot(&dies, &fch, Some(sata));
    marker(hw, 5); // the board's ready-to-boot work
    silicon::end_of_post(&dies);
    fch::post(&fch, 0x43);
    fch::post(&fch, 0x44);
    state
}

/// The model's SMU, DF and topology registers of `dies` dies.
fn model(dies: u8) -> Hw {
    let buses: Vec<u8> = (0..dies).map(|die| die * 0x40).collect();
    let hw = Hw::new(
        &buses,
        v9::MAILBOX.arguments.address(),
        v9::msg::DXIO,
        &[(v9::msg::GET_VERSION, 7)],
    );
    let df = |node: u8, function| PciAddress::new(0, 0, 0x18 + node, function);
    hw.set_config(df(0, 1), 0x204, dies.into());
    for (node, &bus) in buses.iter().enumerate() {
        hw.set_config(df(node as u8, 0), 0x84, bus.into());
    }
    hw.set_smn(0, smu::THREAD_CONFIG, 0x013);
    hw.set_smn(0, smu::THREAD_ENABLE, 1);
    if dies > 1 {
        hw.set_smn(1, smu::THREAD_CONFIG, 0x103);
        hw.set_smn(1, smu::THREAD_ENABLE, 0);
    }
    hw.set_smn(0, 0x13f0_0040_u32, 0x1964_000f);
    // The FCH LPC bridge.
    hw.set_fch(Space::Lpc, 0, 4, 0x790e_1022);
    hw
}

/// MJ11-EC1: an EPYC 3151 (SP4r2, one die) with the board's engines,
/// interrupt routes and SMI. `dma` as [`flow`]'s, one per test.
fn mj11_ec1_flow_on(hw: &Hw, dma: usize) -> State {
    let config = Config {
        subsystem_id: 0x1000_1458,
        ccx: super::CcxConfig::DEFAULT,
        fch: FchConfig {
            irq_routes: ROUTES,
            smi_gevents: 1 << 11,
            ..FchConfig::DEFAULT
        },
        dxio: DxioConfig {
            descriptors: [EC1, &[]],
        },
    };
    let identity = Identity {
        revision: Revision::ZpB2,
        package: Package::Sp4r2,
    };
    flow(
        hw,
        &config,
        identity,
        (0x8000_0000, Some(0x4_8000_0000)),
        dma,
    )
}

#[test]
fn mj11_ec1_flow() {
    let hw = model(1);
    mj11_ec1_flow_on(&hw, 0x5000_0000);
    assert_eq!(hw.fingerprint(), (9689, 0xf6bc_0b82_ca14_c101));
    assert_eq!(hw.state(), 0x5c2e_24e4_5e76_5a85);
}

/// The ECAM segment of the tests: 128 buses at `base`.
fn segment(base: u64) -> PciRootInfo {
    PciRootInfo {
        segment: 0,
        ecam_base: base,
        bus_start: 0,
        bus_end: 127,
    }
}

/// The single die's PCI root from the DF plan: the whole ECAM with the DF's
/// windows below 4 GiB, without the ECAM and the non-PCI pool.
#[test]
fn mj11_ec1_pci_root() {
    let hw = model(1);
    // The PSP's bus map: every bus to die 0.
    hw.set_config(PciAddress::new(0, 0, 0x18, 0), 0xa0, 0xff00_0043);
    let state = mj11_ec1_flow_on(&hw, 0x6800_0000);
    let root = planned(&state.bridges[0], &segment(0xf000_0000)).unwrap();
    assert_eq!(root.buses(), 0..=127);
    // `_CRS`: what the DF routes to the die, without what the die decodes
    // itself: the ECAM window and the non-PCI pool.
    assert!(root.io().eq(core::iter::once(0..=0xffff)));
    assert_eq!(
        root.mmio().collect::<Vec<_>>(),
        [
            0xf800_0000..=0xfe3f_ffff,
            0x8000_0000..=0xefff_ffff,
            // Above 4 GiB: from 1 TiB to the fabric's reserved top 12 GiB.
            0x100_0000_0000..=0xfffc_ffff_ffff
        ]
    );
    let spans = |ranges: &[PciWindow]| -> Vec<_> {
        ranges.iter().map(|r| (r.kind, r.base, r.end())).collect()
    };
    use PciWindowKind::{Io, Mmio};
    // The allocator: the plan's pools and its second window, the leftover
    // below the ECAM, without the legacy ports.
    assert_eq!(
        spans(root.allocatable()),
        [
            (Io, 0x1000, 0x1_0000),
            (Mmio, 0xf800_0000, 0xfe40_0000),
            (Mmio, 0x8000_0000, 0xf000_0000),
            (Mmio, 0x100_0000_0000, 0xfffd_0000_0000),
        ]
    );
    // The motherboard device: the pool and the ECAM window.
    assert_eq!(
        spans(root.motherboard()),
        [
            (Mmio, 0xfe40_0000, 0xfec0_0000),
            (Mmio, 0xf000_0000, 0xf800_0000)
        ]
    );
}

const DIE1: &[Descriptor] = &[pcie(0, 7, 1, 1), pcie(16, 31, 3, 1)];

/// SP4: two dies, the second one with engines and its own FCH. `dma` as
/// [`flow`]'s, one per test.
fn sp4_flow_on(hw: &Hw, dma: usize) -> State {
    hw.set_config(PciAddress::new(0, 0x40, 8, 1), 0, 0x1452_1022);
    let config = Config {
        subsystem_id: 0x1000_1458,
        ccx: super::CcxConfig::DEFAULT,
        fch: FchConfig {
            irq_routes: ROUTES,
            ..FchConfig::DEFAULT
        },
        dxio: DxioConfig {
            descriptors: [EC1, DIE1],
        },
    };
    let identity = Identity {
        revision: Revision::ZpB2,
        package: Package::Sp4,
    };
    flow(
        hw,
        &config,
        identity,
        (0xe000_0000, Some(0x4_2000_0000)),
        dma,
    )
}

#[test]
fn sp4_flow() {
    let hw = model(2);
    sp4_flow_on(&hw, 0x5800_0000);
    assert_eq!(hw.fingerprint(), (17246, 0xc55f_5ab2_972b_440f));
    assert_eq!(hw.state(), 0xa33c_1be2_3099_17bb);
}

/// The address space descriptors (type, min, max) in `aml`: buses (2), I/O
/// (1) and memory (0).
fn address_spaces(aml: &[u8]) -> Vec<(u8, u64, u64)> {
    let field = |bytes: &[u8]| {
        let mut word = [0; 8];
        word[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(word)
    };
    (0..aml.len().saturating_sub(5))
        .filter_map(|at| {
            let width = match aml[at..at + 3] {
                [0x88, 0x0d, 0] => 2,
                [0x87, 0x17, 0] => 4,
                _ => return None,
            };
            let min = at + 6 + width;
            let max = min + width;
            (aml[at + 4] == 0x0c).then(|| {
                let (min, max) = (field(&aml[min..max]), field(&aml[max..max + width]));
                (aml[at + 3], min, max)
            })
        })
        .collect()
}

/// SP4 enumerates and allocates below each die from what the DF routes to
/// it, and has an ACPI host bridge per die with those buses and windows.
#[test]
fn sp4_pci_roots_and_host_bridges() {
    let hw = model(2);
    // The PSP's bus maps, the last one up to bus 0xff.
    for node in 0..2 {
        let df = PciAddress::new(0, 0, 0x18 + node, 0);
        hw.set_config(df, 0xa0, 0x3f00_0043);
        hw.set_config(df, 0xa4, 0xff40_0243);
    }
    let state = sp4_flow_on(&hw, 0x6000_0000);
    let dies: Vec<Die<&Hw>> = unsafe { df::dies(&hw) }.collect();

    // Test RAM for the 128-bus ECAM: the GPP bridge 1.1 on each root bus
    // with an NVMe drive behind; every BAR sizes as 16 bytes of 32-bit memory.
    let mut ecam = std::vec![0u32; 128 << 18];
    let config = |bus: usize, devfn: usize, offset: usize| (bus << 18) + (devfn << 10) + offset / 4;
    for bus in [0, 1, 0x40, 0x41] {
        (0..32).for_each(|device| ecam[config(bus, device << 3, 0)] = u32::MAX);
    }
    for root in [0, 0x40] {
        // (bus, devfn, header type, class)
        for (bus, devfn, header, class) in [
            (root, 0x08, 0x80, 0x0600),
            (root, 0x09, 1, 0x0604),
            (root + 1, 0, 0, 0x0108),
        ] {
            ecam[config(bus, devfn, 0)] = 0x1453_1022;
            ecam[config(bus, devfn, 8)] = class << 16;
            ecam[config(bus, devfn, 0xc)] = header << 16;
        }
    }
    // The test RAM is above 4 GiB; the real ECAM is between the dies' windows.
    let ecam_region = (ecam.as_mut_ptr() as u64, 128 << 20);
    let roots: Vec<Root> = dies
        .iter()
        .map(|die| {
            planned(
                &state.bridges[usize::from(die.index())],
                &segment(ecam_region.0),
            )
            .unwrap()
        })
        .collect();
    let mut pci = PciEcam::new(roots).unwrap();
    pci.enumerate_and_allocate(None).unwrap();
    // The legacy VGA display is on die 0.
    pci.forward_legacy_vga_memory(0).unwrap();
    let roots = pci.roots().to_vec();
    let read = |address, offset| pci.device(address).unwrap().read32(offset);

    let buses = |bus| read(PciAddress::new(0, bus, 1, 1), PCI_PRIMARY_BUS) & 0xff_ffff;
    assert_eq!((buses(0), buses(0x40)), (0x01_0100, 0x41_4140));
    for (root, endpoint) in roots.iter().zip([1, 0x41]) {
        let bar = u64::from(read(PciAddress::new(0, endpoint, 0, 0), PCI_BAR0) & !0xf);
        assert!(root.mmio().any(|window| window.contains(&bar)), "{bar:#x}");
    }

    let dies: Vec<_> = roots
        .iter()
        .zip(0..)
        .map(|(root, die)| root_bridge(die, root, state.ioapics[usize::from(die)], None, false))
        .collect();
    let (cpus, board) = (cpus(&[0, 1, 8, 9], false), Board::default());
    let tables = acpi::build(&acpi::tests::inputs(
        &super::acpi::ACPI,
        &cpus,
        &dies,
        &board,
    ))
    .unwrap();
    let aml = &tables.dsdt;
    // The device, after the paths that name it.
    let pci1 = aml.windows(4).rposition(|name| name == b"PCI1").unwrap();
    let vga = (0, 0xa_0000, 0xb_ffff);
    assert_eq!(
        address_spaces(&aml[..pci1]),
        [
            (2, 0, 0x3f),
            // The I/O the DF routes to die 0, around the configuration ports.
            (1, 0, 0xcf7),
            (1, 0xd00, 0x7fff),
            (0, 0xe800_0000, 0xef7f_ffff),
            (0, 0xf800_0000, 0xfebf_ffff),
            vga,
        ]
    );
    assert_eq!(
        address_spaces(&aml[pci1..]),
        [
            (2, 0x40, 0x7f),
            (1, 0x8000, 0xffff),
            (0, 0xe000_0000, 0xe77f_ffff)
        ]
    );
    // Next to each root bridge, the motherboard device of its die: the
    // non-PCI pool but the NBIO IOAPIC page the MADT describes, and on die
    // 0 the ECAM window.
    for (die, pool) in [(0, 0xef80_0000u32), (1, 0xe780_0000)] {
        let name = std::format!("MBR{die}");
        let device = aml.windows(4).position(|n| n == name.as_bytes()).unwrap();
        let fixed = |base: u32, size: u32| {
            let mut fixed = std::vec![0x86, 9, 0, 1]; // Memory32Fixed, ReadWrite
            fixed.extend_from_slice(&base.to_le_bytes());
            fixed.extend_from_slice(&size.to_le_bytes());
            aml[device..]
                .windows(fixed.len())
                .position(|bytes| bytes == fixed)
        };
        let ioapic = state.ioapics[die];
        assert_eq!(ioapic, pool + (7 << 20));
        assert!(fixed(pool, 7 << 20).is_some_and(|at| at < 64));
        let after = NONPCI_MMIO_SIZE - (7 << 20) - 0x1000;
        assert!(fixed(ioapic + 0x1000, after).is_some_and(|at| at < 64));
        assert!(fixed(pool, NONPCI_MMIO_SIZE).is_none());
        // (The test's ECAM is test RAM above 4 GiB: not a 32-bit descriptor.)
        let owns_ecam = roots[die]
            .motherboard()
            .iter()
            .any(|range| (range.base, range.size) == ecam_region);
        assert_eq!(owns_ecam, die == 0);
    }
}
