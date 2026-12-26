// SPDX-License-Identifier: MIT OR Apache-2.0
//! PCI Express settings that the two ends of a link, or a whole hierarchy,
//! have to agree on. [`PciEcam::configure_pcie`] programs them over the
//! enumerated devices, before the payload:
//!
//! - **Max Payload Size**: a Root Port and every function below it get the
//!   largest size all of them support. The endpoints can get a Max Read
//!   Request Size.
//! - **ARI**: forwarding is enabled on a port that supports it when function
//!   0 of the device below has the ARI extended capability.
//! - **ACS**: the isolation controls a port offers (Source Validation,
//!   Request and Completion Redirect, Upstream Forwarding) are enabled.
//! - **Common Clock**: both ends of a link get Common Clock Configuration
//!   when all of them report the slot's reference clock, and lose it
//!   otherwise. A link whose setting changes is retrained, and gets the
//!   setting it had if it does not train.
//! - **Link power**: each Root Port has a policy for its link and the links
//!   of a switch below it ([`LinkPower`]). What it asks for, a link gets:
//!   LTR when every function on it supports it and the ports above have
//!   it, the L1 PM Substates both ends support, with the L1.2 times the
//!   two ends report, and the ASPM states (L0s, L1) both ends support.
//! - **AER status**: what booting and training logged is cleared. Whether
//!   errors are reported stays with the OS (`_OSC`).
//!
//! The pass is for a fabric at rest: after enumeration, before a driver or
//! an option ROM has any function send requests. Max Payload Size is one per
//! Root Port, as with Linux's `pci=pcie_bus_safe`: requests from one
//! hierarchy to a peer in another with a smaller size are not provided for.

use fstart_core::services::{Timer, poll_until};
use heapless::Vec as HVec;
use tock_registers::RegisterLongName;
use tock_registers::fields::{Field, FieldValue};

use super::{MAX_PCI_DEVICES, PciEcam, faces_downstream};
use crate::ecam::{FUNCTION_CONFIG_BYTES, PcieFlags};
use crate::{
    EcamDevice, EcamReads, PCI_ACS, PCI_ACS_CAPABILITY, PCI_ACS_CONTROL,
    PCI_AER_CORRECTABLE_STATUS, PCI_AER_ROOT_ERROR_STATUS, PCI_AER_ROOT_STATUS,
    PCI_AER_UNCORRECTABLE_STATUS, PCI_EXP_DEVCAP, PCI_EXP_DEVCAP2, PCI_EXP_DEVCTL, PCI_EXP_DEVCTL2,
    PCI_EXP_LNKCAP, PCI_EXP_LNKCTL, PCI_EXP_LNKSTA, PCI_EXPRESS_CAPABILITIES as Flags,
    PCI_EXPRESS_DEVICE_CAPABILITIES as DevCap, PCI_EXPRESS_DEVICE_CAPABILITIES_2 as DevCap2,
    PCI_EXPRESS_DEVICE_CONTROL as DevCtl, PCI_EXPRESS_DEVICE_CONTROL_2 as DevCtl2,
    PCI_EXPRESS_LINK_CAPABILITIES as LinkCap, PCI_EXPRESS_LINK_CONTROL as LinkCtl,
    PCI_EXPRESS_LINK_STATUS as LinkStatus, PCI_EXT_CAP_ID_ACS, PCI_EXT_CAP_ID_AER,
    PCI_EXT_CAP_ID_ARI, PCI_EXT_CAP_ID_L1SS, PCI_EXT_CAP_ID_LTR, PCI_HEADER_TYPE_BRIDGE,
    PCI_L1SS_CAP, PCI_L1SS_CAPABILITIES as L1ssCap, PCI_L1SS_CONTROL_1 as L1ssCtl1,
    PCI_L1SS_CONTROL_2 as L1ssCtl2, PCI_L1SS_CTL1, PCI_L1SS_CTL2, PCI_LTR_MAX_LATENCIES as LtrMax,
    PCI_LTR_MAX_SNOOP, PciAddress,
};

pub use crate::PCI_EXPRESS_DEVICE_CONTROL::MAX_READ_REQUEST_SIZE::Value as MaxReadRequest;
/// ASPM states, as Link Control encodes them: bit 0 is L0s, bit 1 is L1.
pub use crate::PCI_EXPRESS_LINK_CONTROL::ASPM_CONTROL::Value as Aspm;

impl Aspm {
    /// Whether L1 is one of the states.
    pub const fn l1(self) -> bool {
        matches!(self, Self::L1 | Self::L0sL1)
    }

    /// The states that are in both.
    pub const fn intersection(self, other: Self) -> Self {
        match (self, other) {
            (Self::L0sL1, states) | (states, Self::L0sL1) => states,
            (Self::L0s, Self::L0s) => Self::L0s,
            (Self::L1, Self::L1) => Self::L1,
            _ => Self::Disabled,
        }
    }

    /// The states that are in either.
    pub const fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Disabled, states) | (states, Self::Disabled) => states,
            (Self::L0s, Self::L0s) => Self::L0s,
            (Self::L1, Self::L1) => Self::L1,
            _ => Self::L0sL1,
        }
    }
}

/// How long a link gets to train, in microseconds (Linux allows the same).
const LINK_TRAINING_US: u64 = 1_000_000;

/// What entering L1.2 and leaving it again takes on top of the times the
/// two ends report, in microseconds: 2 for TPOWER_OFF and 4 for TL1.2.
const L1_2_FIXED_US: u32 = 2 + 4;

/// A latency as LTR and LTR_L1.2_THRESHOLD encode it: a ten-bit value in
/// units of 32^scale ns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Latency {
    value: u32,
    scale: u32,
}

impl Latency {
    /// `ns` nanoseconds, if the encoding has exactly that. Nothing is
    /// rounded: a longer latency than asked for is one a device may not
    /// tolerate.
    pub const fn ns(mut ns: u64) -> Option<Self> {
        let mut scale = 0;
        while ns != 0 && scale < 5 && ns.is_multiple_of(32) {
            ns /= 32;
            scale += 1;
        }
        if ns > 1023 {
            return None;
        }
        Some(Self {
            value: ns as u32,
            scale,
        })
    }

    /// The shortest latency the encoding has that is no shorter than `ns`
    /// nanoseconds.
    fn at_least(ns: u32) -> Self {
        // Units of 32^5 ns hold any `u32`.
        let (mut unit, mut scale) = (1, 0);
        while ns.div_ceil(unit) > 1023 {
            unit *= 32;
            scale += 1;
        }
        Self {
            value: ns.div_ceil(unit),
            scale,
        }
    }
}

/// The power management of the link below a Root Port, and of the links
/// below a switch there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkPower {
    /// The ASPM states to enable where both ends of a link support them, on
    /// top of those it has. Nothing checks the exit latencies the endpoints
    /// accept.
    pub aspm: Aspm,
    /// Enable LTR on a link when every function on it supports it and the
    /// ports above have it enabled, with this as the longest latency the
    /// functions below may be told to tolerate, unless they have one.
    /// `None` leaves LTR as it is.
    pub max_latency: Option<Latency>,
    /// Enable the L1 PM Substates both ends of a link support: the PCI-PM
    /// ones, the ASPM ones where the link has ASPM L1, and of those L1.2
    /// where it has LTR as well. The times of L1.2 and LTR_L1.2_THRESHOLD
    /// are worked out from what the two ends report. `false` leaves the
    /// substates as they are.
    pub l1_substates: bool,
}

impl LinkPower {
    /// Leave the links as they are.
    pub const KEEP: Self = Self {
        aspm: Aspm::Disabled,
        max_latency: None,
        l1_substates: false,
    };
    /// L0s and L1, without LTR or L1 PM Substates.
    pub const ASPM: Self = Self {
        aspm: Aspm::L0sL1,
        ..Self::KEEP
    };
}

/// What [`PciEcam::configure_pcie`] programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FabricPolicy {
    /// Give a Root Port and every function below it the largest Max Payload
    /// Size all of them support.
    pub mps: bool,
    /// The Max Read Request Size of the endpoints below a Root Port. `None`
    /// leaves them as they are.
    pub mrrs: Option<MaxReadRequest>,
    /// Enable ARI Forwarding on the ports above ARI devices. Enumeration
    /// itself does not look for their functions above 7.
    pub ari: bool,
    /// Enable the ACS isolation controls the ports offer.
    pub acs: bool,
    /// Make Common Clock Configuration agree with the clocks of each link,
    /// and retrain the links where it did not.
    pub common_clock: bool,
    /// Clear the AER status the boot left.
    pub clear_aer_status: bool,
}

impl FabricPolicy {
    /// A server: Max Payload Size, 512-byte read requests, Common Clock and
    /// clean AER status. ARI and ACS are left to the OS, which knows about
    /// the IOMMU.
    pub const SERVER: Self = Self {
        mps: true,
        mrrs: Some(MaxReadRequest::Bytes512),
        ari: false,
        acs: false,
        common_clock: true,
        clear_aer_status: true,
    };
}

/// What [`PciEcam::configure_pcie`] changed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FabricReport {
    /// Functions whose Max Payload Size or Max Read Request Size changed.
    pub mps_updated: u32,
    /// Ports that got ARI Forwarding.
    pub ari_enabled: u32,
    /// Ports that got ACS isolation controls.
    pub acs_enabled: u32,
    /// Links retrained with another Common Clock Configuration.
    pub links_retrained: u32,
    /// Links with ASPM states both ends support.
    pub aspm_configured: u32,
    /// Functions that had AER status to clear.
    pub aer_cleared: u32,
}

/// A function with a PCI Express capability.
#[derive(Clone, Copy)]
struct Function<R: EcamReads> {
    /// Its index in [`PciEcam::devices`].
    idx: usize,
    dev: EcamDevice<R>,
    /// Offset of the capability.
    cap: u16,
    flags: PcieFlags,
}

impl<R: EcamReads> Function<R> {
    /// Whether it has Device Capabilities 2 and Device Control 2.
    fn has_device_control_2(self) -> bool {
        self.flags.read(Flags::VERSION) >= 2 && self.cap + PCI_EXP_DEVCTL2 + 2 <= 0x100
    }

    /// Whether LTR is enabled.
    fn ltr(self) -> bool {
        self.has_device_control_2()
            && DevCtl2::LTR.is_set(self.dev.read16(self.cap + PCI_EXP_DEVCTL2))
    }

    /// The ASPM states it supports.
    fn aspm_support(self) -> Aspm {
        use LinkCap::ASPM_SUPPORT::Value;
        let capabilities = self.dev.read32(self.cap + PCI_EXP_LNKCAP);
        match LinkCap::ASPM_SUPPORT.read_as_enum(capabilities) {
            Some(Value::L0s) => Aspm::L0s,
            Some(Value::L1) => Aspm::L1,
            Some(Value::L0sL1) => Aspm::L0sL1,
            Some(Value::Neither) | None => Aspm::Disabled,
        }
    }

    /// The ASPM states that are enabled.
    fn aspm(self) -> Aspm {
        // The field has a state for each of its values.
        LinkCtl::ASPM_CONTROL
            .read_as_enum(self.dev.read16(self.cap + PCI_EXP_LNKCTL))
            .unwrap_or(Aspm::Disabled)
    }
}

/// The L1 PM Substates a link may get. Each includes the one before.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Substates {
    /// PCI-PM L1.1 and L1.2: they need neither ASPM L1 nor LTR.
    PciPm,
    /// And ASPM L1.1, on a link with ASPM L1.
    AspmL1_1,
    /// And ASPM L1.2, on such a link whose LTR path is enabled.
    AspmL1_2,
}

/// The L1 PM Substates capability of a function that has substates.
#[derive(Clone, Copy)]
struct L1Substates<R: EcamReads> {
    dev: EcamDevice<R>,
    /// Offset of the capability.
    cap: u16,
    /// Its Capabilities register.
    supported: u32,
}

impl<R: EcamReads> L1Substates<R> {
    fn of(dev: EcamDevice<R>) -> Option<Self> {
        let cap = dev
            .find_extended_capability(PCI_EXT_CAP_ID_L1SS)
            .filter(|&cap| usize::from(cap + PCI_L1SS_CTL2) + 4 <= FUNCTION_CONFIG_BYTES)?;
        let supported = dev.read32(cap + PCI_L1SS_CAP);
        L1ssCap::SUPPORTED.is_set(supported).then_some(Self {
            dev,
            cap,
            supported,
        })
    }

    /// The time the port needs to power on, in microseconds. With the
    /// reserved scale it states none.
    fn t_power_on_us(self) -> Option<u32> {
        use L1ssCap::T_POWER_ON_SCALE::Value;
        let unit = match L1ssCap::T_POWER_ON_SCALE.read_as_enum(self.supported)? {
            Value::Us2 => 2,
            Value::Us10 => 10,
            Value::Us100 => 100,
        };
        Some(unit * L1ssCap::T_POWER_ON_VALUE.read(self.supported))
    }
}

/// Whether `dev` advertises L1 PM Substates with L1.2 support (PCI-PM or ASPM).
pub fn supports_l1_2(dev: EcamDevice) -> bool {
    L1Substates::of(dev).is_some_and(|l1| {
        L1ssCap::PCIPM_L1_2.is_set(l1.supported) || L1ssCap::ASPM_L1_2.is_set(l1.supported)
    })
}

/// The enumerated functions and their PCI Express capabilities, each found
/// once.
struct Fabric<'a, R: EcamReads> {
    pci: &'a PciEcam<R>,
    /// By device index: the offset of the capability and its flags.
    caps: [Option<(u16, PcieFlags)>; MAX_PCI_DEVICES],
}

impl<'a, R: EcamReads> Fabric<'a, R> {
    fn new(pci: &'a PciEcam<R>) -> Self {
        let mut caps = [None; MAX_PCI_DEVICES];
        for (cap, device) in caps.iter_mut().zip(&pci.devices) {
            *cap = pci
                .device(device.addr)
                .and_then(|dev| dev.pcie_capability())
                // Through Link Status, as a function with a link has it.
                .filter(|(cap, _)| cap + PCI_EXP_LNKSTA + 2 <= 0x100);
        }
        Self { pci, caps }
    }

    fn function(&self, idx: usize) -> Option<Function<R>> {
        let (cap, flags) = self.caps[idx]?;
        let dev = self.pci.device(self.pci.devices[idx].addr)?;
        Some(Function {
            idx,
            dev,
            cap,
            flags,
        })
    }

    /// The Root Ports and switch Downstream Ports that lead to a bus.
    fn ports(&self) -> impl DoubleEndedIterator<Item = Function<R>> + '_ {
        (0..self.pci.devices.len())
            .filter(|&idx| {
                let device = &self.pci.devices[idx];
                device.header_type == PCI_HEADER_TYPE_BRIDGE
                    && device.secondary_bus > device.addr.bus()
            })
            .filter_map(|idx| self.function(idx))
            .filter(|port| faces_downstream(port.flags))
    }

    /// The bridges above `port`, the nearest first.
    fn above(&self, port: Function<R>) -> impl Iterator<Item = usize> + '_ {
        let parent = |idx: usize| self.pci.devices[idx].parent;
        core::iter::successors(parent(port.idx), move |&idx| parent(idx))
    }

    /// The Root Port `port` is, or is below.
    fn root_port(&self, port: Function<R>) -> PciAddress {
        let root = self.above(port).last().unwrap_or(port.idx);
        self.pci.devices[root].addr
    }

    /// `port` and the functions on any bus below it.
    fn hierarchy(&self, port: Function<R>) -> impl Iterator<Item = Function<R>> + '_ {
        core::iter::once(port.idx)
            .chain(self.pci.subtree(port.idx))
            .filter_map(|idx| self.function(idx))
    }

    /// The two ends of the link below `port`: the port, then the functions
    /// of the device there.
    fn link(&self, port: Function<R>) -> impl Iterator<Item = Function<R>> + '_ {
        core::iter::once(port.idx)
            .chain(self.pci.children(port.idx))
            .filter_map(|idx| self.function(idx))
    }

    /// Whether the link below `port` has a device, every function of which
    /// has the capability. A link with one that has not is left alone: its
    /// ends could not be made to agree.
    fn whole(&self, port: Function<R>) -> bool {
        let mut below = self.pci.children(port.idx).peekable();
        below.peek().is_some() && below.all(|idx| self.caps[idx].is_some())
    }

    /// Max Payload Size, one below each Root Port, and the Max Read Request
    /// Size of the endpoints there. Returns how many functions changed.
    fn payload_sizes(&self, policy: &FabricPolicy) -> u32 {
        if !policy.mps && policy.mrrs.is_none() {
            return 0;
        }
        let mut updated = 0;
        for root in self
            .ports()
            .filter(|port| port.flags.matches_all(Flags::DEVICE_PORT_TYPE::RootPort))
        {
            // A device plugged in later may support no more than 128
            // bytes: a hierarchy with a hot-plug slot, one the port reports
            // or one the board declared, keeps the sizes it has, as does an
            // empty one.
            let hotplug = |f: Function<R>| {
                PciEcam::hotplug_slot(f.dev, f.cap, f.flags)
                    || self.pci.hotplug_port_resources(f.dev.address()).is_some()
            };
            let settled =
                self.hierarchy(root).nth(1).is_some() && !self.hierarchy(root).any(hotplug);
            // Sizes 6 and 7 are reserved. With one of those anywhere there
            // is nothing to go by: `None`, the least of all.
            let supported = |f: Function<R>| {
                Some(DevCap::MAX_PAYLOAD_SIZE.read(f.dev.read32(f.cap + PCI_EXP_DEVCAP)))
                    .filter(|&mps| mps <= 5)
            };
            let mps = if policy.mps && settled {
                self.hierarchy(root).map(supported).min().flatten()
            } else {
                None
            };
            for f in self.hierarchy(root) {
                let mut sizes = FieldValue::none();
                if let Some(mps) = mps {
                    sizes += DevCtl::MAX_PAYLOAD_SIZE.val(mps as u16);
                }
                if let Some(mrrs) = policy.mrrs
                    && self.pci.devices[f.idx].header_type != PCI_HEADER_TYPE_BRIDGE
                {
                    sizes += mrrs.into();
                }
                updated += u32::from(modify16(f.dev, f.cap + PCI_EXP_DEVCTL, sizes));
            }
        }
        updated
    }

    /// Enable ARI Forwarding on `port` if it can and the device below is an
    /// ARI device. Returns whether that changed the port.
    fn ari(&self, port: Function<R>) -> bool {
        let Function { dev, cap, .. } = port;
        port.has_device_control_2()
            && DevCap2::ARI_FORWARDING.is_set(dev.read32(cap + PCI_EXP_DEVCAP2))
            && self.link(port).skip(1).any(|f| {
                f.dev.address().function() == 0
                    && f.dev.find_extended_capability(PCI_EXT_CAP_ID_ARI).is_some()
            })
            && modify16(dev, cap + PCI_EXP_DEVCTL2, DevCtl2::ARI_FORWARDING::SET)
    }

    /// Make Common Clock Configuration what the clocks of the link below
    /// `port` are, at both ends, and retrain the link. A link that does
    /// not come up again gets back what it had. Returns whether the link
    /// was retrained.
    fn common_clock(&self, port: Function<R>, timer: &dyn Timer) -> bool {
        // The functions below, then the port: the order Linux has.
        let ends = || self.link(port).skip(1).chain(core::iter::once(port));
        let common =
            ends().all(|f| LinkStatus::SLOT_CLOCK.is_set(f.dev.read16(f.cap + PCI_EXP_LNKSTA)));
        let set = |f: &Function<R>, on: bool| {
            modify16(
                f.dev,
                f.cap + PCI_EXP_LNKCTL,
                LinkCtl::COMMON_CLOCK.val(on.into()),
            )
        };
        let agrees = ends()
            .all(|f| LinkCtl::COMMON_CLOCK.is_set(f.dev.read16(f.cap + PCI_EXP_LNKCTL)) == common);
        if agrees {
            return false;
        }
        let changed: HVec<Function<R>, MAX_PCI_DEVICES> =
            ends().filter(|f| set(f, common)).collect();
        if retrain(port, timer) {
            return true;
        }
        for f in &changed {
            set(f, !common);
        }
        let address = port.dev.address();
        fstart_log::warn!(
            "pci: the link below {:04x}:{:02x}:{:02x}.{} did not retrain for its clocks",
            address.segment(),
            address.bus(),
            address.device(),
            address.function()
        );
        false
    }

    /// Whether every port above `port` has LTR enabled: the path an LTR
    /// message from below `port` takes to the Root Port.
    fn ltr_above(&self, port: Function<R>) -> bool {
        self.above(port)
            .all(|idx| self.function(idx).is_some_and(Function::ltr))
    }

    /// Enable LTR at both ends of the link below `port`, the port first, if
    /// every function on the link supports it and every port above has it
    /// enabled: a port without it takes a message from below for an error.
    /// The end below is `below`, function 0 of the device there, which has
    /// the enable and the LTR capability of its device. It gets `max` as
    /// the longest latency it may be told to tolerate, unless it has one.
    fn ltr(&self, port: Function<R>, below: Function<R>, max: Latency) {
        let supports = |f: Function<R>| {
            f.has_device_control_2() && DevCap2::LTR.is_set(f.dev.read32(f.cap + PCI_EXP_DEVCAP2))
        };
        if !self.ltr_above(port) || !self.link(port).all(supports) {
            return;
        }
        let max = LtrMax::SNOOP_VALUE.val(max.value)
            + LtrMax::SNOOP_SCALE.val(max.scale)
            + LtrMax::NO_SNOOP_VALUE.val(max.value)
            + LtrMax::NO_SNOOP_SCALE.val(max.scale);
        if let Some(latencies) = below
            .dev
            .find_extended_capability(PCI_EXT_CAP_ID_LTR)
            .map(|ltr| ltr + PCI_LTR_MAX_SNOOP)
            .filter(|&latencies| usize::from(latencies) + 4 <= FUNCTION_CONFIG_BYTES)
            && below.dev.read32(latencies) == 0
        {
            below.dev.write32(latencies, max.value);
        }
        for f in [port, below] {
            modify16(f.dev, f.cap + PCI_EXP_DEVCTL2, DevCtl2::LTR::SET);
        }
    }

    /// Enable the L1 PM Substates `allowed` names that both ends of the link
    /// below `port` offer, and no other. The end below is `below`, function
    /// 0 of the device there, which has the capability of its device. A
    /// link whose enables change loses ASPM L1 at every function, for the
    /// caller to give back.
    fn l1_substates(&self, port: Function<R>, below: Function<R>, allowed: Substates) {
        let (Some(upper), Some(lower)) = (L1Substates::of(port.dev), L1Substates::of(below.dev))
        else {
            return;
        };
        let both = |substate: Field<u32, L1ssCap::Register>| {
            substate.is_set(upper.supported) && substate.is_set(lower.supported)
        };
        // L1.2 has times to program first. A link an end of which states
        // no time to power on gets neither L1.2.
        let power_on = upper.t_power_on_us().zip(lower.t_power_on_us());
        let pcipm_l1_1 = both(L1ssCap::PCIPM_L1_1);
        let pcipm_l1_2 = power_on.is_some() && both(L1ssCap::PCIPM_L1_2);
        let aspm_l1_1 = allowed != Substates::PciPm && both(L1ssCap::ASPM_L1_1);
        let aspm_l1_2 =
            allowed == Substates::AspmL1_2 && power_on.is_some() && both(L1ssCap::ASPM_L1_2);
        if !(pcipm_l1_1 || pcipm_l1_2 || aspm_l1_1 || aspm_l1_2) {
            return;
        }
        let enables = L1ssCtl1::PCIPM_L1_1.val(pcipm_l1_1.into())
            + L1ssCtl1::PCIPM_L1_2.val(pcipm_l1_2.into())
            + L1ssCtl1::ASPM_L1_1.val(aspm_l1_1.into())
            + L1ssCtl1::ASPM_L1_2.val(aspm_l1_2.into());
        // ASPM L1 is off at both ends while the enables of its substates
        // change. It goes off below the link first.
        for f in self.link(port).skip(1).chain(core::iter::once(port)) {
            modify16(
                f.dev,
                f.cap + PCI_EXP_LNKCTL,
                f.aspm().intersection(Aspm::L0s).into(),
            );
        }
        // The enables go off below the link first and on at the port
        // first, and the times of L1.2 change while it is off.
        for end in [lower, upper] {
            modify32(end.dev, end.cap + PCI_L1SS_CTL1, L1ssCtl1::ENABLES.val(0));
        }
        if let Some((upper_us, lower_us)) = power_on
            && (pcipm_l1_2 || aspm_l1_2)
        {
            // Each time is that of the slower end. Only the port has a
            // Common Mode Restore Time to program.
            let restore = |end: L1Substates<R>| L1ssCap::CM_RESTORE_TIME.read(end.supported);
            let restore_us = restore(upper).max(restore(lower));
            modify32(
                upper.dev,
                upper.cap + PCI_L1SS_CTL1,
                L1ssCtl1::CM_RESTORE_TIME.val(restore_us),
            );
            let slower = if upper_us >= lower_us {
                upper.supported
            } else {
                lower.supported
            };
            let t_power_on = L1ssCtl2::T_POWER_ON_SCALE.val(L1ssCap::T_POWER_ON_SCALE.read(slower))
                + L1ssCtl2::T_POWER_ON_VALUE.val(L1ssCap::T_POWER_ON_VALUE.read(slower));
            for end in [upper, lower] {
                modify32(end.dev, end.cap + PCI_L1SS_CTL2, t_power_on);
            }
            // Only ASPM L1.2 goes by LTR_L1.2_THRESHOLD: the link enters
            // it when the latency a device reports is at least what L1.2
            // takes to enter and leave.
            if aspm_l1_2 {
                let us = L1_2_FIXED_US + restore_us + upper_us.max(lower_us);
                let threshold = Latency::at_least(us * 1000);
                for end in [upper, lower] {
                    modify32(
                        end.dev,
                        end.cap + PCI_L1SS_CTL1,
                        L1ssCtl1::LTR_L1_2_THRESHOLD_VALUE.val(threshold.value)
                            + L1ssCtl1::LTR_L1_2_THRESHOLD_SCALE.val(threshold.scale),
                    );
                }
            }
        }
        for end in [upper, lower] {
            modify32(end.dev, end.cap + PCI_L1SS_CTL1, enables);
        }
    }

    /// Program `power` on the link below `port`: LTR, then the L1 PM
    /// Substates, which change while ASPM L1 is off, then the ASPM states
    /// both ends support, on top of those the link had. Returns whether
    /// there are such states.
    fn link_power(&self, port: Function<R>, power: LinkPower) -> bool {
        if power == LinkPower::KEEP {
            return false;
        }
        let wanted = self.link(port).fold(power.aspm, |states, f| {
            states.intersection(f.aspm_support())
        });
        // Function 0 has what a device has one of: the LTR enable and
        // capability, and the L1 PM Substates.
        let below = self
            .link(port)
            .skip(1)
            .find(|f| f.dev.address().function() == 0);
        if let (Some(max), Some(below)) = (power.max_latency, below) {
            self.ltr(port, below, max);
        }
        // What each function is to have, the port first: the substates
        // take L1 away.
        let states: HVec<Aspm, MAX_PCI_DEVICES> =
            self.link(port).map(|f| f.aspm().union(wanted)).collect();
        if power.l1_substates
            && let Some(below) = below
        {
            // The ASPM substates are for a link with ASPM L1, and of
            // those L1.2 for one with LTR.
            let allowed = if !states.iter().all(|states| states.l1()) {
                Substates::PciPm
            } else if port.ltr() && below.ltr() && self.ltr_above(port) {
                Substates::AspmL1_2
            } else {
                Substates::AspmL1_1
            };
            self.l1_substates(port, below, allowed);
        }
        // The port first: L1 is enabled upstream before downstream.
        for (f, &states) in self.link(port).zip(&states) {
            modify16(f.dev, f.cap + PCI_EXP_LNKCTL, states.into());
        }
        wanted != Aspm::Disabled
    }
}

/// Set `fields` in the word at `reg`. Returns whether that changed it.
fn modify16<R: RegisterLongName>(
    dev: EcamDevice<impl EcamReads>,
    reg: u16,
    fields: FieldValue<u16, R>,
) -> bool {
    let old = dev.read16(reg);
    let new = fields.modify(old);
    if new != old {
        dev.write16(reg, new);
    }
    new != old
}

/// Set `fields` in the dword at `reg`.
fn modify32<R: RegisterLongName>(
    dev: EcamDevice<impl EcamReads>,
    reg: u16,
    fields: FieldValue<u32, R>,
) {
    let old = dev.read32(reg);
    let new = fields.modify(old);
    if new != old {
        dev.write32(reg, new);
    }
}

/// Enable the ACS isolation controls `port` offers. Returns whether that
/// changed the port.
fn isolate(port: EcamDevice<impl EcamReads>) -> bool {
    let isolation = PCI_ACS::SOURCE_VALIDATION::SET
        + PCI_ACS::P2P_REQUEST_REDIRECT::SET
        + PCI_ACS::P2P_COMPLETION_REDIRECT::SET
        + PCI_ACS::UPSTREAM_FORWARDING::SET;
    port.find_extended_capability(PCI_EXT_CAP_ID_ACS)
        .filter(|&acs| usize::from(acs + PCI_ACS_CONTROL) + 2 <= FUNCTION_CONFIG_BYTES)
        .is_some_and(|acs| {
            let offered = port.read16(acs + PCI_ACS_CAPABILITY) & isolation.mask();
            modify16(
                port,
                acs + PCI_ACS_CONTROL,
                FieldValue::<u16, PCI_ACS::Register>::new(offered, 0, offered),
            )
        })
}

/// Wait for the Link Status of `port` to be `settled`. Returns whether it
/// was in [`LINK_TRAINING_US`].
fn link_status<R: EcamReads>(
    port: Function<R>,
    timer: &dyn Timer,
    settled: impl Fn(u16) -> bool,
) -> bool {
    poll_until(timer, LINK_TRAINING_US, || {
        settled(port.dev.read16(port.cap + PCI_EXP_LNKSTA)).then_some(())
    })
    .is_some()
}

/// Retrain the link below `port` for what Link Control now says, as Linux's
/// `pcie_retrain_link()` does: training that began before Link Control
/// changed need not use it (PCIe r6.1 sec. 7.5.3.7), so that ends first.
/// Returns whether the link is up again: done training, and active if the
/// port reports that.
fn retrain<R: EcamReads>(port: Function<R>, timer: &dyn Timer) -> bool {
    let training = |status| LinkStatus::TRAINING.is_set(status);
    if !link_status(port, timer, |status| !training(status)) {
        return false;
    }
    let control = port.cap + PCI_EXP_LNKCTL;
    port.dev.write16(
        control,
        LinkCtl::RETRAIN_LINK::SET.modify(port.dev.read16(control)),
    );
    let reports = LinkCap::DLL_ACTIVE_REPORTING.is_set(port.dev.read32(port.cap + PCI_EXP_LNKCAP));
    link_status(port, timer, |status| {
        !training(status) && (!reports || LinkStatus::DLL_ACTIVE.is_set(status))
    })
}

/// Clear the AER status of `function`, which is write-1-to-clear: its own
/// errors and, at a Root Port or an Event Collector, those reported to it.
/// Returns whether there was any.
fn clear_aer_status<R: EcamReads>(function: Function<R>) -> bool {
    use Flags::DEVICE_PORT_TYPE::Value;
    let Function { dev, flags, .. } = function;
    let Some(aer) = dev.find_extended_capability(PCI_EXT_CAP_ID_AER) else {
        return false;
    };
    let root = matches!(
        flags.read_as_enum(Flags::DEVICE_PORT_TYPE),
        Some(Value::RootPort | Value::EventCollector)
    );
    // Root Error Status has the interrupt message number as well.
    let received = PCI_AER_ROOT_ERROR_STATUS::RECEIVED;
    let mut cleared = false;
    for (status, errors) in [
        Some((PCI_AER_UNCORRECTABLE_STATUS, u32::MAX)),
        Some((PCI_AER_CORRECTABLE_STATUS, u32::MAX)),
        root.then_some((PCI_AER_ROOT_STATUS, received.mask << received.shift)),
    ]
    .into_iter()
    .flatten()
    .filter(|&(status, _)| usize::from(aer + status) + 4 <= FUNCTION_CONFIG_BYTES)
    {
        let logged = dev.read32(aer + status) & errors;
        if logged != 0 {
            dev.write32(aer + status, logged);
            cleared = true;
        }
    }
    cleared
}

impl<R: EcamReads> PciEcam<R> {
    /// Program what `policy` asks for across the PCI Express hierarchies
    /// enumeration found. `timer` bounds the wait for a retrained link.
    /// `power` is the link power policy of a Root Port, for its link and
    /// those of a switch below it.
    pub fn configure_pcie(
        &self,
        policy: &FabricPolicy,
        timer: &dyn Timer,
        power: impl Fn(PciAddress) -> LinkPower,
    ) -> FabricReport {
        let fabric = Fabric::new(self);
        let mut report = FabricReport {
            mps_updated: fabric.payload_sizes(policy),
            ..FabricReport::default()
        };
        for port in fabric.ports() {
            report.acs_enabled += u32::from(policy.acs && isolate(port.dev));
            if !fabric.whole(port) {
                continue;
            }
            report.ari_enabled += u32::from(policy.ari && fabric.ari(port));
            report.links_retrained +=
                u32::from(policy.common_clock && fabric.common_clock(port, timer));
        }
        // Link power once no link retrains any more, from the Root Ports
        // down, as LTR is enabled: enumeration lists a bridge after the
        // functions behind it.
        for port in fabric.ports().rev().filter(|&port| fabric.whole(port)) {
            let configured = fabric.link_power(port, power(fabric.root_port(port)));
            report.aspm_configured += u32::from(configured);
        }
        // Last, for what retraining the links logged.
        if policy.clear_aer_status {
            for idx in 0..self.devices.len() {
                let cleared = fabric.function(idx).is_some_and(clear_aer_status);
                report.aer_cleared += u32::from(cleared);
            }
        }
        report
    }
}
