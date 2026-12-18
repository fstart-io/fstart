//! [`PciEcam::configure_pcie`] on a RAM config space.

use core::sync::atomic::{AtomicBool, Ordering};

use super::alloc::vec::Vec;
use super::pcie::{FabricPolicy, LinkPower, MaxReadRequest};
use super::tests::{Clock, test_pci_with_buses};
use super::{PciEcam, PciHotplugPort};
use crate::PCI_EXPRESS_CAPABILITIES::DEVICE_PORT_TYPE::Value as Kind;
use crate::{
    EcamDevice, PCI_ACS_CAPABILITY, PCI_ACS_CONTROL, PCI_AER_CORRECTABLE_STATUS,
    PCI_AER_ROOT_STATUS, PCI_AER_UNCORRECTABLE_STATUS, PCI_CAP_ID_PCIE, PCI_CAPABILITIES_PTR,
    PCI_CLASS_REVISION, PCI_EXP_DEVCAP, PCI_EXP_DEVCAP2, PCI_EXP_DEVCTL, PCI_EXP_DEVCTL2,
    PCI_EXP_FLAGS, PCI_EXP_LNKCAP, PCI_EXP_LNKCTL, PCI_EXP_LNKSTA, PCI_EXP_SLTCAP,
    PCI_EXPRESS_CAPABILITIES as Flags, PCI_EXPRESS_DEVICE_CAPABILITIES_2 as DevCap2,
    PCI_EXPRESS_DEVICE_CONTROL as DevCtl, PCI_EXPRESS_DEVICE_CONTROL_2 as DevCtl2,
    PCI_EXPRESS_LINK_CAPABILITIES as LinkCap, PCI_EXPRESS_LINK_CONTROL as LinkCtl,
    PCI_EXPRESS_LINK_STATUS as LinkStatus, PCI_EXPRESS_SLOT_CAPABILITIES as SlotCap,
    PCI_EXT_CAP_ID_ACS, PCI_EXT_CAP_ID_AER, PCI_EXT_CAP_ID_ARI, PCI_HEADER_TYPE,
    PCI_HEADER_TYPE_MULTI_FUNC, PCI_STATUS, PCI_STATUS_BITS, PCI_VENDOR_ID, PciAddress,
};

/// Where [`function`] puts the PCI Express capability.
const CAP: u16 = 0x40;
/// The isolation controls of ACS: V, R, C and U.
const ISOLATION: u16 = 0b1_1101;

/// A clock on which nothing happens to the links.
fn idle() -> Clock<impl Fn(u64) + Send + Sync> {
    Clock::new(|_| ())
}

/// An ECAM of four buses with no function on them.
fn empty() -> (PciEcam, Vec<u32>) {
    let (pci, mut ram) = test_pci_with_buses(4);
    ram.fill(u32::MAX);
    (pci, ram)
}

/// A function of `kind`, a bridge unless an endpoint, with a version 2 PCI
/// Express capability: payloads up to `128 << mps` bytes, L0s and L1, and
/// the reference clock of the slot.
fn function(pci: &PciEcam, bus: u8, kind: Kind, mps: u32) -> EcamDevice {
    let dev = pci.device(PciAddress::new(0, bus, 0, 0)).unwrap();
    for reg in (0..0x1000).step_by(4) {
        dev.write32(reg, 0);
    }
    let bridge = kind != Kind::Endpoint;
    dev.write32(PCI_VENDOR_ID, 0x1533_8086);
    dev.write32(
        PCI_CLASS_REVISION,
        if bridge { 0x0604_0000 } else { 0x0200_0000 },
    );
    dev.write8(PCI_HEADER_TYPE, bridge.into());
    dev.write16(PCI_STATUS, PCI_STATUS_BITS::CAPABILITIES_LIST::SET.value);
    dev.write8(PCI_CAPABILITIES_PTR, CAP as u8);
    dev.write8(CAP, PCI_CAP_ID_PCIE);
    dev.write16(
        CAP + PCI_EXP_FLAGS,
        (Flags::VERSION.val(2) + Flags::DEVICE_PORT_TYPE.val(kind as u16)).value,
    );
    dev.write32(CAP + PCI_EXP_DEVCAP, mps);
    dev.write32(CAP + PCI_EXP_LNKCAP, LinkCap::ASPM_SUPPORT.val(0b11).value);
    dev.write16(CAP + PCI_EXP_LNKSTA, LinkStatus::SLOT_CLOCK::SET.value);
    dev
}

/// Give the port `dev` a hot-plug capable slot.
fn hotplug(dev: EcamDevice) {
    let flags = dev.read16(CAP + PCI_EXP_FLAGS);
    dev.write16(
        CAP + PCI_EXP_FLAGS,
        Flags::SLOT_IMPLEMENTED::SET.modify(flags),
    );
    dev.write32(CAP + PCI_EXP_SLTCAP, SlotCap::HOT_PLUG_CAPABLE::SET.value);
}

fn mps(dev: EcamDevice) -> u16 {
    DevCtl::MAX_PAYLOAD_SIZE.read(dev.read16(CAP + PCI_EXP_DEVCTL))
}

fn mrrs(dev: EcamDevice) -> u16 {
    DevCtl::MAX_READ_REQUEST_SIZE.read(dev.read16(CAP + PCI_EXP_DEVCTL))
}

fn common_clock(dev: EcamDevice) -> bool {
    LinkCtl::COMMON_CLOCK.is_set(dev.read16(CAP + PCI_EXP_LNKCTL))
}

fn aspm(dev: EcamDevice) -> u16 {
    LinkCtl::ASPM_CONTROL.read(dev.read16(CAP + PCI_EXP_LNKCTL))
}

#[test]
fn a_link_gets_its_payload_size_its_clock_and_what_the_policy_opts_into() {
    const AER: u16 = 0x100;
    const ACS: u16 = 0x150;
    let (mut pci, _ram) = empty();
    // 512-byte payloads above 256-byte ones.
    let port = function(&pci, 0, Kind::RootPort, 2);
    port.write32(CAP + PCI_EXP_DEVCAP2, DevCap2::ARI_FORWARDING::SET.value);
    port.write32(
        AER,
        u32::from(PCI_EXT_CAP_ID_AER) | 1 << 16 | u32::from(ACS) << 20,
    );
    port.write32(AER + PCI_AER_UNCORRECTABLE_STATUS, 0x10);
    port.write32(AER + PCI_AER_CORRECTABLE_STATUS, 0x40);
    port.write32(ACS, u32::from(PCI_EXT_CAP_ID_ACS) | 1 << 16);
    port.write16(ACS + PCI_ACS_CAPABILITY, ISOLATION);
    let endpoint = function(&pci, 1, Kind::Endpoint, 1);
    endpoint.write32(0x100, u32::from(PCI_EXT_CAP_ID_ARI) | 1 << 16);
    pci.enumerate_and_allocate(None).unwrap();

    let report = pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| None);

    assert_eq!((mps(port), mps(endpoint)), (1, 1));
    assert_eq!((mrrs(port), mrrs(endpoint)), (0, 2));
    assert_eq!(report.mps_updated, 2);
    assert!(common_clock(port) && common_clock(endpoint));
    assert_eq!(report.links_retrained, 1);
    assert_eq!(report.aer_cleared, 1);
    // The server policy leaves ARI, ACS and ASPM off.
    assert!(!DevCtl2::ARI_FORWARDING.is_set(port.read16(CAP + PCI_EXP_DEVCTL2)));
    assert_eq!(port.read16(ACS + PCI_ACS_CONTROL), 0);
    assert_eq!((aspm(port), aspm(endpoint)), (0, 0));
    assert_eq!(
        (
            report.ari_enabled,
            report.acs_enabled,
            report.aspm_configured
        ),
        (0, 0, 0)
    );

    // RAM does not clear the status written back to it; the port did.
    port.write32(AER + PCI_AER_UNCORRECTABLE_STATUS, 0);
    port.write32(AER + PCI_AER_CORRECTABLE_STATUS, 0);
    let opted_in = FabricPolicy {
        ari: true,
        acs: true,
        ..FabricPolicy::SERVER
    };
    let report = pci.configure_pcie(&opted_in, &idle(), |_| Some(LinkPower::ASPM));

    assert!(DevCtl2::ARI_FORWARDING.is_set(port.read16(CAP + PCI_EXP_DEVCTL2)));
    assert_eq!(port.read16(ACS + PCI_ACS_CONTROL), ISOLATION);
    assert_eq!((aspm(port), aspm(endpoint)), (0b11, 0b11));
    assert_eq!(
        (
            report.ari_enabled,
            report.acs_enabled,
            report.aspm_configured
        ),
        (1, 1, 1)
    );
    // The sizes and the clock were right already, and nothing was logged.
    assert_eq!(
        (
            report.mps_updated,
            report.links_retrained,
            report.aer_cleared
        ),
        (0, 0, 0)
    );
}

/// Where a hierarchy has a hot-plug slot.
enum Slot {
    Nowhere,
    /// At this function, which reports it.
    Reported(usize),
    /// At the Root Port, as the board declares.
    Declared,
}

#[test]
fn a_hot_plug_slot_keeps_the_payload_size_of_its_hierarchy() {
    // A Root Port, a switch (its Upstream Port and a Downstream Port) and
    // an endpoint, all good for 512 bytes.
    let hierarchy = |slot: Slot| {
        let (mut pci, ram) = empty();
        let functions = [
            function(&pci, 0, Kind::RootPort, 2),
            function(&pci, 1, Kind::UpstreamPort, 2),
            function(&pci, 2, Kind::DownstreamPort, 2),
            function(&pci, 3, Kind::Endpoint, 2),
        ];
        match slot {
            Slot::Nowhere => {}
            Slot::Reported(port) => hotplug(functions[port]),
            Slot::Declared => pci
                .add_hotplug_ports(&[PciHotplugPort::new(functions[0].address())])
                .unwrap(),
        }
        pci.enumerate_and_allocate(None).unwrap();
        let policy = FabricPolicy {
            mrrs: None,
            ..FabricPolicy::SERVER
        };
        let report = pci.configure_pcie(&policy, &idle(), |root| {
            // The downstream link must inherit the slot's restrictions.
            assert_eq!(root, functions[0].address());
            Some(LinkPower {
                aspm: super::pcie::Aspm::L0s,
                ..LinkPower::ASPM
            })
        });
        assert_eq!(functions.map(aspm), [1; 4]);
        (functions.map(mps), report.mps_updated, ram)
    };

    let (sizes, updated, _ram) = hierarchy(Slot::Nowhere);
    assert_eq!((sizes, updated), ([2; 4], 4));
    // The slot of the Root Port, then that of the switch below it.
    for slot in [Slot::Reported(0), Slot::Reported(2), Slot::Declared] {
        let (sizes, updated, _ram) = hierarchy(slot);
        assert_eq!((sizes, updated), ([0; 4], 0));
    }
}

#[test]
fn no_read_request_size_leaves_the_endpoints_theirs() {
    let (mut pci, _ram) = empty();
    function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    endpoint.write16(
        CAP + PCI_EXP_DEVCTL,
        DevCtl::MAX_READ_REQUEST_SIZE::Bytes256.value,
    );
    pci.enumerate_and_allocate(None).unwrap();

    let policy = FabricPolicy {
        mrrs: None,
        ..FabricPolicy::SERVER
    };
    let report = pci.configure_pcie(&policy, &idle(), |_| None);

    assert_eq!(mrrs(endpoint), MaxReadRequest::Bytes256 as u16);
    assert_eq!(report.mps_updated, 0);
}

/// A Root Port and an endpoint, both on the reference clock of the slot,
/// neither with Common Clock Configuration, and the link training.
fn training() -> (PciEcam, Vec<u32>, EcamDevice, EcamDevice) {
    let (mut pci, ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    let status = port.read16(CAP + PCI_EXP_LNKSTA);
    port.write16(
        CAP + PCI_EXP_LNKSTA,
        LinkStatus::TRAINING::SET.modify(status),
    );
    pci.enumerate_and_allocate(None).unwrap();
    (pci, ram, port, endpoint)
}

#[test]
fn a_link_finishes_training_before_it_is_retrained() {
    let (pci, _ram, port, endpoint) = training();
    // Training ends after 200 ms. Retraining may not be asked for sooner.
    let early = AtomicBool::new(false);
    let clock = Clock::new(|now| {
        let status = port.read16(CAP + PCI_EXP_LNKSTA);
        if LinkCtl::RETRAIN_LINK.is_set(port.read16(CAP + PCI_EXP_LNKCTL))
            && LinkStatus::TRAINING.is_set(status)
        {
            early.store(true, Ordering::Relaxed);
        }
        if now >= 200_000 {
            port.write16(
                CAP + PCI_EXP_LNKSTA,
                LinkStatus::TRAINING::CLEAR.modify(status),
            );
        }
    });

    let report = pci.configure_pcie(&FabricPolicy::SERVER, &clock, |_| None);

    assert!(!early.load(Ordering::Relaxed));
    assert!(LinkCtl::RETRAIN_LINK.is_set(port.read16(CAP + PCI_EXP_LNKCTL)));
    assert_eq!(report.links_retrained, 1);
    assert!(common_clock(port) && common_clock(endpoint));
}

#[test]
fn a_link_that_stays_in_training_keeps_its_clock_configuration() {
    let (pci, _ram, port, endpoint) = training();

    let report = pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| None);

    assert_eq!(report.links_retrained, 0);
    assert!(!common_clock(port) && !common_clock(endpoint));
    assert!(!LinkCtl::RETRAIN_LINK.is_set(port.read16(CAP + PCI_EXP_LNKCTL)));
}

#[test]
fn a_link_that_does_not_retrain_gets_its_clock_configuration_back() {
    let (mut pci, _ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    // A port that had the setting already is not what gets it taken away.
    port.write16(CAP + PCI_EXP_LNKCTL, LinkCtl::COMMON_CLOCK::SET.value);
    pci.enumerate_and_allocate(None).unwrap();

    // Told to retrain, the link trains forever.
    let clock = Clock::new(|_| {
        if LinkCtl::RETRAIN_LINK.is_set(port.read16(CAP + PCI_EXP_LNKCTL)) {
            let status = port.read16(CAP + PCI_EXP_LNKSTA);
            port.write16(
                CAP + PCI_EXP_LNKSTA,
                LinkStatus::TRAINING::SET.modify(status),
            );
        }
    });
    let report = pci.configure_pcie(&FabricPolicy::SERVER, &clock, |_| None);

    assert!(LinkCtl::RETRAIN_LINK.is_set(port.read16(CAP + PCI_EXP_LNKCTL)));
    assert_eq!(report.links_retrained, 0);
    assert!(common_clock(port) && !common_clock(endpoint));
}

#[test]
fn a_link_that_is_not_active_again_gets_its_clock_configuration_back() {
    let (mut pci, _ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    // The port reports whether its link is active, and it is not.
    let capabilities = port.read32(CAP + PCI_EXP_LNKCAP);
    port.write32(
        CAP + PCI_EXP_LNKCAP,
        LinkCap::DLL_ACTIVE_REPORTING::SET.modify(capabilities),
    );
    pci.enumerate_and_allocate(None).unwrap();

    let report = pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| None);

    assert!(LinkCtl::RETRAIN_LINK.is_set(port.read16(CAP + PCI_EXP_LNKCTL)));
    assert_eq!(report.links_retrained, 0);
    assert!(!common_clock(port) && !common_clock(endpoint));

    // Once it is, the retrained link keeps the configuration.
    let status = port.read16(CAP + PCI_EXP_LNKSTA);
    port.write16(
        CAP + PCI_EXP_LNKSTA,
        LinkStatus::DLL_ACTIVE::SET.modify(status),
    );
    let report = pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| None);

    assert_eq!(report.links_retrained, 1);
    assert!(common_clock(port) && common_clock(endpoint));
}

#[test]
fn a_link_to_a_function_without_the_capability_is_left_alone() {
    let (mut pci, _ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    endpoint.write8(PCI_HEADER_TYPE, PCI_HEADER_TYPE_MULTI_FUNC);
    // Its second function has no capability list.
    let plain = pci.device(PciAddress::new(0, 1, 0, 1)).unwrap();
    for reg in (0..0x1000).step_by(4) {
        plain.write32(reg, 0);
    }
    plain.write32(PCI_VENDOR_ID, 0x1533_8086);
    plain.write32(PCI_CLASS_REVISION, 0x0200_0000);
    pci.enumerate_and_allocate(None).unwrap();
    assert_eq!(pci.device_count(), 3);

    let policy = FabricPolicy::SERVER;
    let report = pci.configure_pcie(&policy, &idle(), |_| Some(LinkPower::ASPM));

    assert_eq!((report.links_retrained, report.aspm_configured), (0, 0));
    assert!(!common_clock(port) && !common_clock(endpoint));
    assert_eq!((aspm(port), aspm(endpoint)), (0, 0));
}

#[test]
fn reserved_payload_sizes_are_not_programmed() {
    let (mut pci, _ram) = empty();
    // One of the two is good for 512 bytes.
    let port = function(&pci, 0, Kind::RootPort, 2);
    let endpoint = function(&pci, 1, Kind::Endpoint, 7);
    pci.enumerate_and_allocate(None).unwrap();

    let policy = FabricPolicy {
        mrrs: None,
        ..FabricPolicy::SERVER
    };
    let report = pci.configure_pcie(&policy, &idle(), |_| None);

    assert_eq!((mps(port), mps(endpoint), report.mps_updated), (0, 0, 0));
}

#[test]
fn switch_ltr_requires_the_complete_upstream_path() {
    use super::pcie::Latency;
    for root_supports_ltr in [false, true] {
        let (mut pci, _ram) = empty();
        let root = function(&pci, 0, Kind::RootPort, 2);
        let upstream = function(&pci, 1, Kind::UpstreamPort, 2);
        let downstream = function(&pci, 2, Kind::DownstreamPort, 2);
        let endpoint = function(&pci, 3, Kind::Endpoint, 2);
        if root_supports_ltr {
            root.write32(CAP + PCI_EXP_DEVCAP2, DevCap2::LTR::SET.value);
        }
        for dev in [upstream, downstream, endpoint] {
            dev.write32(CAP + PCI_EXP_DEVCAP2, DevCap2::LTR::SET.value);
        }
        pci.enumerate_and_allocate(None).unwrap();
        pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| {
            Some(LinkPower {
                max_latency: Latency::ns(1_048_576),
                ..LinkPower::ASPM
            })
        });
        for dev in [root, upstream, downstream, endpoint] {
            assert_eq!(
                DevCtl2::LTR.is_set(dev.read16(CAP + PCI_EXP_DEVCTL2)),
                root_supports_ltr,
                "{:?}",
                dev.address()
            );
        }
    }
}

#[test]
fn pci_pm_and_latency_do_not_require_aspm() {
    use super::pcie::{Aspm, Latency};
    use crate::{
        PCI_EXT_CAP_ID_L1SS, PCI_EXT_CAP_ID_LTR, PCI_L1SS_CAP, PCI_L1SS_CAPABILITIES as Cap,
        PCI_L1SS_CTL1, PCI_LTR_MAX_SNOOP,
    };
    let (mut pci, _ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 2);
    let ep = function(&pci, 1, Kind::Endpoint, 2);
    for dev in [port, ep] {
        dev.write32(CAP + PCI_EXP_DEVCAP2, DevCap2::LTR::SET.value);
        dev.write32(0x100, u32::from(PCI_EXT_CAP_ID_LTR) | 0x1101_0000);
        dev.write32(0x110, u32::from(PCI_EXT_CAP_ID_L1SS) | 0x0001_0000);
        dev.write32(0x110 + PCI_L1SS_CAP, Cap::SUPPORTED::SET.value | 0xf);
    }
    pci.enumerate_and_allocate(None).unwrap();
    pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| {
        Some(LinkPower {
            aspm: Aspm::Disabled,
            max_latency: Latency::ns(1_048_576),
            l1ss_threshold: Latency::ns(1_016_832),
        })
    });
    assert_eq!(ep.read32(0x100 + PCI_LTR_MAX_SNOOP), 0x1001_1001);
    for dev in [port, ep] {
        assert_eq!(aspm(dev), 0);
        assert_eq!(dev.read32(0x110 + PCI_L1SS_CTL1) & 0xf, 3);
    }
}

#[test]
fn aspm_adds_to_the_states_a_link_has() {
    let (mut pci, _ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    // L0s is on at the port; the endpoint supports L1 only.
    port.write16(CAP + PCI_EXP_LNKCTL, LinkCtl::ASPM_CONTROL.val(0b01).value);
    endpoint.write32(CAP + PCI_EXP_LNKCAP, LinkCap::ASPM_SUPPORT.val(0b10).value);
    pci.enumerate_and_allocate(None).unwrap();

    let policy = FabricPolicy {
        common_clock: false,
        ..FabricPolicy::SERVER
    };
    let report = pci.configure_pcie(&policy, &idle(), |_| Some(LinkPower::ASPM));

    assert_eq!(report.aspm_configured, 1);
    assert_eq!((aspm(port), aspm(endpoint)), (0b11, 0b10));
}

#[test]
fn the_errors_reported_to_a_root_port_are_aer_status_too() {
    const AER: u16 = 0x100;
    let (mut pci, _ram) = empty();
    let port = function(&pci, 0, Kind::RootPort, 0);
    let endpoint = function(&pci, 1, Kind::Endpoint, 0);
    // Both have something at the offset of Root Error Status only; an
    // endpoint has no such register.
    for dev in [port, endpoint] {
        dev.write32(AER, u32::from(PCI_EXT_CAP_ID_AER) | 1 << 16);
        dev.write32(AER + PCI_AER_ROOT_STATUS, 1);
    }
    pci.enumerate_and_allocate(None).unwrap();

    let report = pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| None);

    assert_eq!(report.aer_cleared, 1);

    // The number of its interrupt message is not an error.
    port.write32(AER + PCI_AER_ROOT_STATUS, 5 << 27);
    let report = pci.configure_pcie(&FabricPolicy::SERVER, &idle(), |_| None);

    assert_eq!(report.aer_cleared, 0);
}
