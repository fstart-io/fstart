// SPDX-License-Identifier: MIT OR Apache-2.0
//! What an OS learns from ACPI about the processors: the root bridges, how
//! memory and devices belong to sockets, and the VT-d units.

use super::{Bridge, Generation, XeonSp, topology::ROOT_NAMES};
use crate::cpu::skylake_aml;
use crate::southbridge::pirq::PciPin;
use crate::sunrise_point::pcr;
use alloc::vec::Vec;
use fstart_acpi::{
    aml_linker::{device_vec, scope_vec},
    device::AcpiDevice,
    dmar::{self, Affinity, Ats, Dmar, Drhd, InterruptScope, InterruptSource},
    numa::{self, CpuAffinity, MemoryAffinity},
    osc::{self, PciControl},
    pirq::prt_name_aml,
    platform::x86::IoApicConfig,
    processor::PowerState,
};
use fstart_acpi_macros::acpi_dsl;
use fstart_arch::x86::mp::{online_apic_ids, package_of};
use fstart_core::{description::PciRootInfo, mmio::MmioRegister};
use fstart_pci::{PCI_INTERRUPT_PIN, ecam::EcamDevice};
use tock_registers::{interfaces::Readable, register_bitfields};

/// SLIT distance between the sockets; 10 is a socket's own memory.
const REMOTE: u8 = 21;

register_bitfields![u64,
    /// VT-d extended capabilities, offset 0x10 (64-bit).
    ExtendedCapability [ DEVICE_TLB OFFSET(2) NUMBITS(1) [] ]
];

type Bdf = (u8, u8, u8);

/// The bus, device and function in a requester ID.
fn requester(id: u16) -> Bdf {
    let [low, bus] = id.to_le_bytes();
    (bus, low >> 3, low & 7)
}

/// The PCH's I/O APIC comes first. It can have more pins than these.
pub(crate) const PCH_IO_APIC_ID: u8 = 0;
pub(crate) const PCH_IO_APIC_PINS: u8 = 24;

/// The I/O APIC in a stack, for the generations that have them.
#[derive(Debug, Clone, Copy)]
pub struct StackIoApic {
    pub config: IoApicConfig,
    /// Its PCI device and function on the stack's first bus.
    pub function: (u8, u8),
}

/// A root bridge with what is on its first bus.
struct Root<'a> {
    bridge: Bridge<'a>,
    ports: Vec<Bdf>,
    endpoints: Vec<Bdf>,
    /// The slots, pins and GSIs of those that raise INTx, each once.
    interrupts: Vec<(u8, u8, u8)>,
    io_apic: Option<StackIoApic>,
    /// Its VT-d unit serves device TLBs.
    device_tlb: bool,
}

impl<'a> Root<'a> {
    fn probe<G: Generation>(bridge: Bridge<'a>, io_apic: Option<StackIoApic>) -> Self {
        let bus = bridge.stack.first_bus;
        let (ports, endpoints): (Vec<Bdf>, Vec<Bdf>) = (0..32)
            .flat_map(|device| (0..8).map(move |function| (bus, device, function)))
            .filter(|&(bus, device, function)| EcamDevice::new(bus, device, function).is_present())
            .partition(|&(bus, device, function)| {
                EcamDevice::new(bus, device, function).header_type() & 0x7f == 1
            });
        let mut interrupts: Vec<(u8, u8, u8)> = (ports.iter().chain(&endpoints))
            .filter_map(|&(bus, device, function)| {
                let pin = EcamDevice::new(bus, device, function).read8(PCI_INTERRUPT_PIN);
                let pin = PciPin::from_config(pin)?;
                Some((device, pin.index(), G::gsi(&bridge, device, pin)?))
            })
            .collect();
        interrupts.sort_unstable();
        interrupts.dedup();
        let device_tlb = bridge.stack.vtd.is_some_and(|base| {
            // SAFETY: the registers of an enabled VT-d unit.
            unsafe { MmioRegister::<u64, ExtendedCapability::Register>::new(base as usize + 0x10) }
                .is_set(ExtendedCapability::DEVICE_TLB)
        });
        Self {
            bridge,
            ports,
            endpoints,
            interrupts,
            io_apic,
            device_tlb,
        }
    }

    /// With one root port.
    #[cfg(not(target_os = "none"))]
    fn baseline<G: Generation>(bridge: Bridge<'a>, io_apic: Option<StackIoApic>) -> Self {
        let bus = bridge.stack.first_bus;
        Self {
            bridge,
            ports: alloc::vec![(bus, 0, 0)],
            endpoints: alloc::vec![(bus, 5, 0)],
            interrupts: (G::gsi(&bridge, 0, PciPin::A).into_iter())
                .map(|gsi| (0, 0, gsi))
                .collect(),
            io_apic,
            device_tlb: true,
        }
    }
}

/// What the tables say that only the hardware knows.
struct Hardware<'a> {
    /// The threads' APIC IDs with their NUMA nodes.
    processors: Vec<(u32, u32)>,
    limits: skylake_aml::Limits,
    address_bits: u32,
    roots: Vec<Root<'a>>,
}

/// A remapping unit with what is behind it.
struct Unit<'a> {
    base: u64,
    root: &'a Root<'a>,
}

impl Unit<'_> {
    /// The unit of the stack with the PCH takes what no other unit claims.
    fn includes_all(&self) -> bool {
        self.root.bridge.stack.has_pch()
    }
}

fn remapping(hardware: &Hardware<'_>) -> Option<Vec<u8>> {
    let mut units: Vec<Unit> = (hardware.roots.iter())
        .filter_map(|root| {
            Some(Unit {
                base: root.bridge.stack.vtd?.into(),
                root,
            })
        })
        .collect();
    let stack_io_apics = (units.iter()).filter_map(|unit| {
        let io_apic = unit.root.io_apic?;
        let (device, function) = io_apic.function;
        Some(InterruptScope {
            unit_base: unit.base,
            source: InterruptSource::IoApic(io_apic.config.id),
            bdf: (unit.root.bridge.stack.first_bus, device, function),
        })
    });
    let pch = units.iter().find(|unit| unit.includes_all())?;
    let interrupts: Vec<InterruptScope> = [
        InterruptScope {
            unit_base: pch.base,
            source: InterruptSource::IoApic(PCH_IO_APIC_ID),
            bdf: requester(pcr::IOAPIC_REQUESTER_ID),
        },
        InterruptScope {
            unit_base: pch.base,
            source: InterruptSource::Hpet(0),
            bdf: requester(pcr::HPET_REQUESTER_ID),
        },
    ]
    .into_iter()
    .chain(stack_io_apics)
    .collect();
    // The unit that takes the rest comes last.
    units.sort_by_key(Unit::includes_all);
    let scopes: Vec<Drhd> = (units.iter())
        .map(|unit| {
            let all = unit.includes_all();
            Drhd {
                include_pci_all: all,
                segment: 0,
                base: unit.base,
                endpoints: if all { &[] } else { &unit.root.endpoints },
                bridges: if all { &[] } else { &unit.root.ports },
            }
        })
        .collect();
    let ports: Vec<Bdf> = (units.iter())
        // The PCH's ports do not take part.
        .filter(|unit| unit.root.device_tlb && !unit.includes_all())
        .flat_map(|unit| unit.root.ports.iter().copied())
        .collect();
    let ats = (!ports.is_empty()).then_some(Ats {
        segment: 0,
        bridges: &ports,
    });
    let affinity: Vec<Affinity> = (units.iter())
        .map(|unit| Affinity {
            base: unit.base,
            domain: unit.root.bridge.socket.into(),
        })
        .collect();
    Some(dmar::build(&Dmar {
        host_address_width: (hardware.address_bits - 1) as u8,
        units: &scopes,
        interrupts: &interrupts,
        reserved: &[],
        ats: ats.as_slice(),
        affinity: &affinity,
    }))
}

/// The device of a root bridge, without the resources, which the platform adds
/// from its allocator.
fn root_bridge(root: &Root<'_>) -> Vec<u8> {
    let Bridge {
        ordinal,
        socket,
        stack,
    } = root.bridge;
    let (uid, bus, domain) = (
        u32::from(ordinal),
        u32::from(stack.first_bus),
        u32::from(socket),
    );
    let mut body: Vec<u8> = acpi_dsl! {
        Name("_HID", EisaId("PNP0A08"));
        Name("_CID", EisaId("PNP0A03"));
        Name("_UID", #{dword uid});
        Name("_SEG", 0u32);
        Name("_BBN", #{dword bus});
        Name("_PXM", #{dword domain});
    }
    .into();
    body.extend(osc::pci_host_osc(
        PciControl::NATIVE_HOT_PLUG::SET
            + PciControl::PME::SET
            + PciControl::AER::SET
            + PciControl::CAPABILITY::SET
            + PciControl::LTR::SET,
    ));
    // The PCH's driver describes the interrupts on its own bus.
    if !stack.has_pch() {
        body.extend(prt_name_aml(root.interrupts.iter().copied()));
    }
    device_vec(ROOT_NAMES[usize::from(ordinal)], &body).expect("root bridge AML")
}

impl<G: Generation> XeonSp<G> {
    fn hardware(&self) -> Hardware<'_> {
        let bridges = self.topology().bridges();
        #[cfg(not(target_os = "none"))]
        if self.host_baseline {
            return Hardware {
                // One thread in each socket.
                processors: (self.topology().sockets())
                    .map(|socket| (socket.id.into(), socket.id.into()))
                    .collect(),
                limits: skylake_aml::Limits {
                    min: 10,
                    max: 20,
                    turbo: Some(37),
                    tdp_mw: 125_000,
                    hwp: true,
                    eist: true,
                },
                address_bits: 46,
                roots: bridges
                    .map(|bridge| Root::baseline::<G>(bridge, self.io_apic(&bridge)))
                    .collect(),
            };
        }
        Hardware {
            processors: online_apic_ids().map(|id| (id, package_of(id))).collect(),
            limits: skylake_aml::Limits::current(),
            address_bits: fstart_arch::x86::physical_address_bits(),
            roots: bridges
                .map(|bridge| Root::probe::<G>(bridge, self.io_apic(&bridge)))
                .collect(),
        }
    }
}

impl<G: Generation> AcpiDevice for XeonSp<G> {
    type Config = G::Config;

    fn dsdt_aml(&self, _config: &G::Config) -> Vec<u8> {
        let hardware = self.hardware();
        let mut aml = osc::platform_osc().to_vec();
        aml.extend(hardware.roots.iter().flat_map(root_bridge));
        let cpus = skylake_aml::cpu_devices_aml(
            hardware.processors.len(),
            &hardware.limits,
            &power_states(G::C_STATES),
        );
        aml.extend(scope_vec("\\", &cpus).expect("processor AML"));
        aml
    }

    fn extra_tables(&self, config: &G::Config) -> Vec<Vec<u8>> {
        let hardware = self.hardware();
        let mut tables = alloc::vec![fstart_acpi::build_mcfg(&[PciRootInfo {
            segment: 0,
            ecam_base: G::ecam_base(config).into(),
            bus_start: 0,
            bus_end: 0xff,
        }])];
        let memory: Vec<MemoryAffinity> = (self.memory.iter())
            .flat_map(|memory| &memory.installed)
            .map(|range| MemoryAffinity {
                base: range.base,
                end: range.base + range.size,
                domain: range.socket.into(),
            })
            .collect();
        tables.extend(numa::tables(
            self.sockets().into(),
            &memory,
            (hardware.processors.iter()).map(|&(apic_id, domain)| CpuAffinity { apic_id, domain }),
            hardware.address_bits as u8,
            |_, _| REMOTE,
        ));
        tables.extend(remapping(&hardware));
        tables
    }
}

/// `MWAIT` C-states: the hint, the worst-case exit latency in microseconds
/// and the power in milliwatts of each.
pub type CStates = &'static [(u8, u16, u32)];

/// The `_CST` entries of `states`.
fn power_states(states: CStates) -> Vec<PowerState> {
    (1..)
        .zip(states)
        .map(|(kind, &(hint, latency_us, milliwatts))| {
            skylake_aml::mwait_state(kind, hint, latency_us, milliwatts)
        })
        .collect()
}
