// SPDX-License-Identifier: MIT OR Apache-2.0
//! What an OS learns from ACPI about the processors: the root bridges, how
//! memory and devices belong to sockets, and the VT-d units.

use super::{Generation, IioStack, XeonSp, ioapic};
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
    processor::PowerState,
};
use fstart_acpi_macros::acpi_dsl;
use fstart_arch::x86::{cpu::intel::skylake::package_of, mp::online_apic_ids};
use fstart_core::{description::PciRootInfo, mmio::MmioRegister};
use fstart_pci::{PCI_INTERRUPT_PIN, ecam::EcamDevice};
use tock_registers::{interfaces::Readable, register_bitfields};

/// In the order of `XeonSp::pci_roots`.
pub(super) const ROOT_NAMES: [&str; 12] = [
    "PC00", "PC01", "PC02", "PC03", "PC04", "PC05", "PC06", "PC07", "PC08", "PC09", "PC0A", "PC0B",
];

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

/// What is on a stack's first bus.
struct Functions {
    bridges: Vec<Bdf>,
    endpoints: Vec<Bdf>,
    /// The slots, pins and GSIs of those that raise INTx, each once.
    interrupts: Vec<(u8, u8, u8)>,
    /// The ID of the stack's I/O APIC.
    io_apic: Option<u8>,
    /// Its VT-d unit serves device TLBs.
    device_tlb: bool,
}

impl Functions {
    fn probe(stack: &IioStack, io_apic: Option<u8>) -> Self {
        let bus = stack.first_bus;
        let (bridges, endpoints): (Vec<Bdf>, Vec<Bdf>) = (0..32)
            .flat_map(|device| (0..8).map(move |function| (bus, device, function)))
            .filter(|&(bus, device, function)| EcamDevice::new(bus, device, function).is_present())
            .partition(|&(bus, device, function)| {
                EcamDevice::new(bus, device, function).header_type() & 0x7f == 1
            });
        let mut interrupts: Vec<(u8, u8, u8)> = (bridges.iter().chain(&endpoints))
            .filter_map(|&(bus, device, function)| {
                let pin = EcamDevice::new(bus, device, function).read8(PCI_INTERRUPT_PIN);
                let pin = PciPin::from_config(pin)?.index();
                let gsi = ioapic::gsi(ioapic::first_gsi(stack), device, pin)?;
                Some((device, pin, gsi))
            })
            .collect();
        interrupts.sort_unstable();
        interrupts.dedup();
        let device_tlb = stack.vtd.is_some_and(|base| {
            // SAFETY: the registers of an enabled VT-d unit.
            unsafe { MmioRegister::<u64, ExtendedCapability::Register>::new(base as usize + 0x10) }
                .is_set(ExtendedCapability::DEVICE_TLB)
        });
        Self {
            bridges,
            endpoints,
            interrupts,
            io_apic,
            device_tlb,
        }
    }
}

/// What the tables say that only the hardware knows.
pub(super) struct Hardware {
    /// The threads' APIC IDs with their sockets.
    processors: Vec<(u32, u32)>,
    limits: skylake_aml::Limits,
    address_bits: u32,
    /// In the order of the stacks.
    functions: Vec<Functions>,
}

impl Hardware {
    fn probe(stacks: &[IioStack]) -> Self {
        Self {
            processors: online_apic_ids().map(|id| (id, package_of(id))).collect(),
            limits: skylake_aml::Limits::current(),
            address_bits: fstart_arch::x86::physical_address_bits(),
            functions: (stacks.iter())
                .map(|stack| {
                    let io_apic = ioapic::ids(stacks)
                        .find(|(owner, _)| *owner == stack)
                        .map(|(_, id)| id);
                    Functions::probe(stack, io_apic)
                })
                .collect(),
        }
    }

    /// One thread in each socket and a root port in each stack.
    #[cfg(not(target_os = "none"))]
    fn baseline(stacks: &[IioStack]) -> Self {
        Self {
            processors: alloc::vec![(0, 0), (1, 1)],
            limits: skylake_aml::Limits {
                min: 10,
                max: 20,
                turbo: Some(37),
                tdp_mw: 125_000,
                hwp: true,
                eist: true,
            },
            address_bits: 46,
            functions: (1..)
                .zip(stacks)
                .map(|(id, stack)| Functions {
                    bridges: alloc::vec![(stack.first_bus, 0, 0)],
                    endpoints: alloc::vec![(stack.first_bus, 5, 0)],
                    interrupts: (ioapic::gsi(ioapic::first_gsi(stack), 0, 0).into_iter())
                        .map(|gsi| (0, 0, gsi))
                        .collect(),
                    io_apic: Some(id),
                    device_tlb: true,
                })
                .collect(),
        }
    }
}

/// A remapping unit with what is behind it.
struct Unit<'a> {
    stack: &'a IioStack,
    base: u64,
    functions: &'a Functions,
}

impl Unit<'_> {
    /// The unit of the stack with the PCH takes what no other unit claims.
    fn includes_all(&self) -> bool {
        self.stack.first_bus == 0
    }
}

fn remapping(stacks: &[IioStack], hardware: &Hardware) -> Option<Vec<u8>> {
    let mut units: Vec<Unit> = (stacks.iter().zip(&hardware.functions))
        .filter_map(|(stack, functions)| {
            Some(Unit {
                stack,
                base: stack.vtd?.into(),
                functions,
            })
        })
        .collect();
    // The unit that takes the rest comes last.
    units.sort_by_key(Unit::includes_all);
    let pch = units.last().filter(|unit| unit.includes_all())?;

    let mut interrupts = alloc::vec![
        InterruptScope {
            unit_base: pch.base,
            source: InterruptSource::IoApic(crate::lewisburg::IOAPIC_ID),
            bdf: requester(pcr::IOAPIC_REQUESTER_ID),
        },
        InterruptScope {
            unit_base: pch.base,
            source: InterruptSource::Hpet(0),
            bdf: requester(pcr::HPET_REQUESTER_ID),
        },
    ];
    interrupts.extend(
        (stacks.iter().zip(&hardware.functions)).filter_map(|(stack, functions)| {
            let (device, function) = ioapic::FUNCTION;
            Some(InterruptScope {
                unit_base: stack.vtd?.into(),
                source: InterruptSource::IoApic(functions.io_apic?),
                bdf: (stack.first_bus, device, function),
            })
        }),
    );
    let scopes: Vec<Drhd> = (units.iter())
        .map(|unit| {
            let all = unit.includes_all();
            Drhd {
                include_pci_all: all,
                segment: 0,
                base: unit.base,
                endpoints: if all { &[] } else { &unit.functions.endpoints },
                bridges: if all { &[] } else { &unit.functions.bridges },
            }
        })
        .collect();
    let ports: Vec<Bdf> = (units.iter())
        // The PCH's ports do not take part.
        .filter(|unit| unit.functions.device_tlb && !unit.includes_all())
        .flat_map(|unit| unit.functions.bridges.iter().copied())
        .collect();
    let ats = (!ports.is_empty()).then_some(Ats {
        segment: 0,
        bridges: &ports,
    });
    let affinity: Vec<Affinity> = (units.iter())
        .map(|unit| Affinity {
            base: unit.base,
            domain: unit.stack.socket.into(),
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

/// The root bridge device of a stack, without the resources, which the
/// platform adds from its allocator.
fn root_bridge(name: &str, uid: usize, stack: &IioStack, functions: &Functions) -> Vec<u8> {
    let (uid, bus, domain) = (
        uid as u32,
        u32::from(stack.first_bus),
        u32::from(stack.socket),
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
    if stack.first_bus != 0 {
        body.extend(prt_name_aml(functions.interrupts.iter().copied()));
    }
    device_vec(name, &body).expect("root bridge AML")
}

impl<G: Generation> XeonSp<G> {
    fn hardware(&self) -> Hardware {
        #[cfg(not(target_os = "none"))]
        if self.host_baseline {
            return Hardware::baseline(self.stacks());
        }
        Hardware::probe(self.stacks())
    }
}

impl<G: Generation> AcpiDevice for XeonSp<G> {
    type Config = G::Config;

    fn dsdt_aml(&self, _config: &G::Config) -> Vec<u8> {
        let hardware = self.hardware();
        let mut aml = osc::platform_osc().to_vec();
        let stacks = self.stacks().iter().zip(&hardware.functions);
        for (uid, (name, (stack, functions))) in ROOT_NAMES.iter().zip(stacks).enumerate() {
            aml.extend(root_bridge(name, uid, stack, functions));
        }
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
        tables.extend(remapping(self.stacks(), &hardware));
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
