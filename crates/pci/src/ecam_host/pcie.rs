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
//! - **ASPM**: the states (L0s, L1) both ends of a link support are enabled.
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
use tock_registers::fields::FieldValue;

use super::{MAX_PCI_DEVICES, PciEcam, faces_downstream};
use crate::ecam::{FUNCTION_CONFIG_BYTES, PcieFlags};
use crate::{
    EcamDevice, PCI_ACS, PCI_ACS_CAPABILITY, PCI_ACS_CONTROL, PCI_AER_CORRECTABLE_STATUS,
    PCI_AER_ROOT_ERROR_STATUS, PCI_AER_ROOT_STATUS, PCI_AER_UNCORRECTABLE_STATUS, PCI_EXP_DEVCAP,
    PCI_EXP_DEVCAP2, PCI_EXP_DEVCTL, PCI_EXP_DEVCTL2, PCI_EXP_LNKCAP, PCI_EXP_LNKCTL,
    PCI_EXP_LNKSTA, PCI_EXPRESS_CAPABILITIES as Flags, PCI_EXPRESS_DEVICE_CAPABILITIES as DevCap,
    PCI_EXPRESS_DEVICE_CAPABILITIES_2 as DevCap2, PCI_EXPRESS_DEVICE_CONTROL as DevCtl,
    PCI_EXPRESS_DEVICE_CONTROL_2 as DevCtl2, PCI_EXPRESS_LINK_CAPABILITIES as LinkCap,
    PCI_EXPRESS_LINK_CONTROL as LinkCtl, PCI_EXPRESS_LINK_STATUS as LinkStatus, PCI_EXT_CAP_ID_ACS,
    PCI_EXT_CAP_ID_AER, PCI_EXT_CAP_ID_ARI, PCI_HEADER_TYPE_BRIDGE,
};

pub use crate::PCI_EXPRESS_DEVICE_CONTROL::MAX_READ_REQUEST_SIZE::Value as MaxReadRequest;

/// How long a link gets to train, in microseconds (Linux allows the same).
const LINK_TRAINING_US: u64 = 1_000_000;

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
    /// Enable the ASPM states both ends of each link support, on top of
    /// those it has. Nothing checks the exit latencies the endpoints accept.
    pub aspm: bool,
    /// Clear the AER status the boot left.
    pub clear_aer_status: bool,
}

impl FabricPolicy {
    /// A server: Max Payload Size, 512-byte read requests, Common Clock and
    /// clean AER status. ARI, ACS and ASPM are left to the OS, which knows
    /// about the IOMMU and the latency the devices tolerate.
    pub const SERVER: Self = Self {
        mps: true,
        mrrs: Some(MaxReadRequest::Bytes512),
        ari: false,
        acs: false,
        common_clock: true,
        aspm: false,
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
struct Function {
    /// Its index in [`PciEcam::devices`].
    idx: usize,
    dev: EcamDevice,
    /// Offset of the capability.
    cap: u16,
    flags: PcieFlags,
}

/// The enumerated functions and their PCI Express capabilities, each found
/// once.
struct Fabric<'a> {
    pci: &'a PciEcam,
    /// By device index: the offset of the capability and its flags.
    caps: [Option<(u16, PcieFlags)>; MAX_PCI_DEVICES],
}

impl<'a> Fabric<'a> {
    fn new(pci: &'a PciEcam) -> Self {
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

    fn function(&self, idx: usize) -> Option<Function> {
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
    fn ports(&self) -> impl Iterator<Item = Function> + '_ {
        (0..self.pci.devices.len())
            .filter(|&idx| {
                let device = &self.pci.devices[idx];
                device.header_type == PCI_HEADER_TYPE_BRIDGE
                    && device.secondary_bus > device.addr.bus()
            })
            .filter_map(|idx| self.function(idx))
            .filter(|port| faces_downstream(port.flags))
    }

    /// `port` and the functions on any bus below it.
    fn hierarchy(&self, port: Function) -> impl Iterator<Item = Function> + '_ {
        core::iter::once(port.idx)
            .chain(self.pci.subtree(port.idx))
            .filter_map(|idx| self.function(idx))
    }

    /// The two ends of the link below `port`: the port, then the functions
    /// of the device there.
    fn link(&self, port: Function) -> impl Iterator<Item = Function> + '_ {
        core::iter::once(port.idx)
            .chain(self.pci.children(port.idx))
            .filter_map(|idx| self.function(idx))
    }

    /// Whether the link below `port` has a device, every function of which
    /// has the capability. A link with one that has not is left alone: its
    /// ends could not be made to agree.
    fn whole(&self, port: Function) -> bool {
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
            let hotplug = |f: Function| {
                PciEcam::hotplug_slot(f.dev, f.cap, f.flags)
                    || self.pci.hotplug_port_resources(f.dev.address()).is_some()
            };
            let settled =
                self.hierarchy(root).nth(1).is_some() && !self.hierarchy(root).any(hotplug);
            // Sizes 6 and 7 are reserved. With one of those anywhere there
            // is nothing to go by: `None`, the least of all.
            let supported = |f: Function| {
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
    fn ari(&self, port: Function) -> bool {
        let Function {
            dev, cap, flags, ..
        } = port;
        flags.read(Flags::VERSION) >= 2
            && cap + PCI_EXP_DEVCTL2 + 2 <= 0x100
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
    fn common_clock(&self, port: Function, timer: &dyn Timer) -> bool {
        // The functions below, then the port: the order Linux has.
        let ends = || self.link(port).skip(1).chain(core::iter::once(port));
        let common =
            ends().all(|f| LinkStatus::SLOT_CLOCK.is_set(f.dev.read16(f.cap + PCI_EXP_LNKSTA)));
        let set = |f: &Function, on: bool| {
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
        let changed: HVec<Function, MAX_PCI_DEVICES> = ends().filter(|f| set(f, common)).collect();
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

    /// Enable the ASPM states both ends of the link below `port` support,
    /// on top of those it has: taking L1 away has another order. Returns
    /// whether there are any.
    fn aspm(&self, port: Function) -> bool {
        let states = self.link(port).fold(0b11, |states, f| {
            states & LinkCap::ASPM_SUPPORT.read(f.dev.read32(f.cap + PCI_EXP_LNKCAP))
        });
        if states == 0 {
            return false;
        }
        // The port first: L1 is enabled upstream before downstream.
        for f in self.link(port) {
            let control = f.cap + PCI_EXP_LNKCTL;
            let enabled = LinkCtl::ASPM_CONTROL.read(f.dev.read16(control));
            modify16(
                f.dev,
                control,
                LinkCtl::ASPM_CONTROL.val(enabled | states as u16),
            );
        }
        true
    }
}

/// Set `fields` in the word at `reg`. Returns whether that changed it.
fn modify16<R: RegisterLongName>(dev: EcamDevice, reg: u16, fields: FieldValue<u16, R>) -> bool {
    let old = dev.read16(reg);
    let new = fields.modify(old);
    if new != old {
        dev.write16(reg, new);
    }
    new != old
}

/// Enable the ACS isolation controls `port` offers. Returns whether that
/// changed the port.
fn isolate(port: EcamDevice) -> bool {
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
fn link_status(port: Function, timer: &dyn Timer, settled: impl Fn(u16) -> bool) -> bool {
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
fn retrain(port: Function, timer: &dyn Timer) -> bool {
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
fn clear_aer_status(function: Function) -> bool {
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

impl PciEcam {
    /// Program what `policy` asks for across the PCI Express hierarchies
    /// enumeration found. `timer` bounds the wait for a retrained link.
    pub fn configure_pcie(&self, policy: &FabricPolicy, timer: &dyn Timer) -> FabricReport {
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
            report.aspm_configured += u32::from(policy.aspm && fabric.aspm(port));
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
