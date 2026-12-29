//! ICH7 ACPI tables and device namespace, derived from the driver's policy.

extern crate alloc;
use crate::IntelSouthbridgeDriver;
use crate::namespace::SouthbridgeAcpi;
use crate::southbridge::acpi as acpi_fragments;
use alloc::vec::Vec;
use fstart_acpi::AcpiPath;
use fstart_acpi::pci_root::adr;
use fstart_acpi::platform::{
    HpetConfig, IoApicConfig, IsoConfig, X86Config, X86Fadt, X86PlatformProvider,
};
use fstart_acpi_macros::acpi_dsl;

use super::*;

fn pci0_scope_aml(pci_root: &AcpiPath, children: &[u8]) -> Vec<u8> {
    fstart_acpi::aml_linker::scope_vec(pci_root.as_str(), children)
        .expect("ICH7 required PCI scope emission failed")
}

const LAPIC_BASE: u64 = 0xFEE0_0000;
const IOAPIC_BASE: u64 = 0xFEC0_0000;
const HPET_BASE: u64 = 0xFED0_0000;
/// HPET capabilities ID the tables have always advertised for the ICH.
const HPET_ID: u32 = 0x8086_A201;
const SCI_IRQ: u8 = 9;
const PMBASE: u16 = 0x0500;
/// APM command port firmware and OSPM use to switch ACPI mode.
const APM_CNT: u32 = crate::southbridge::smi::APM_CNT as u32;
use crate::southbridge::smi::{APM_CNT_ACPI_DISABLE, APM_CNT_ACPI_ENABLE};

static IOAPICS: [IoApicConfig; 1] = [IoApicConfig {
    id: 0,
    base: IOAPIC_BASE,
    gsi_base: 0,
}];

static ISOS: [IsoConfig; 2] = [
    // coreboot acpi_create_madt_ioapic_gsi0_default(): ISA IRQ0 -> GSI2,
    // edge-triggered, active-high.
    IsoConfig {
        bus: 0,
        source: 0,
        gsi: 2,
        flags: 0x0005,
    },
    // coreboot southbridge/intel/common/pmbase.c ioapic_get_sci_pin():
    // SCI IRQ9/GSI9, level-triggered, active-high.
    IsoConfig {
        bus: 0,
        source: SCI_IRQ,
        gsi: SCI_IRQ as u32,
        flags: 0x000D,
    },
];

impl X86PlatformProvider for IntelIch7 {
    fn x86_platform_config(&self, online_cpus: u32) -> X86Config {
        let _ = self;
        X86Config {
            apic_ids: (0..online_cpus).collect(),
            lapic_base: LAPIC_BASE,
            lapic_nmi_lint: None,
            ioapics: IOAPICS.to_vec(),
            isos: ISOS.to_vec(),
            hpet: Some(HpetConfig {
                base: HPET_BASE,
                timer_block_id: HPET_ID,
                min_tick: 0,
            }),
            legacy_devices: true,
            sci_irq: SCI_IRQ,
            pmbase: PMBASE,
            gpe0_offset: 0x28,
            gpe0_length: 8,
            // The SMM image handles the APM command port the way coreboot's
            // smihandler does: 0xe1 sets SCI_EN, 0x1e clears it.
            acpi_smi: Some(fstart_core::acpi::AcpiSmiConfig {
                smi_cmd: APM_CNT,
                acpi_enable: APM_CNT_ACPI_ENABLE,
                acpi_disable: APM_CNT_ACPI_DISABLE,
            }),
            fadt: X86Fadt::default(),
        }
    }
}

impl SouthbridgeAcpi for IntelIch7 {
    fn dsdt_aml(&self, config: &Self::Config, pci_root: &AcpiPath) -> Vec<u8> {
        // PM/GPIO SystemIO OpRegions are intentionally omitted until an
        // emitted AML method actually consumes them. Declaring unused
        // regions makes ACPI claim the native lpc_ich driver resources.
        let mut aml = Vec::new();

        aml.extend_from_slice(&pci0_scope_aml(
            pci_root,
            &acpi_dsl! {
                    OperationRegion("RCRB", SystemMemory, 0xFED1C000u32, 0x4000u32);
                    Field("RCRB", DWordAcc, Lock, Preserve) {
                        Offset(0x3404),
                        HPAS, 2,
                        , 5,
                        HPTE, 1,
                        Offset(0x3418),
                        , 1,
                        PATD, 1,
                        SATD, 1,
                        SMBD, 1,
                        HDAD, 1,
                        A97D, 1,
                        M97D, 1,
                        ILND, 1,
                        US1D, 1,
                        US2D, 1,
                        US3D, 1,
                        US4D, 1,
                        , 2,
                        LPBD, 1,
                        EHCD, 1,
                        RP1D, 1,
                        RP2D, 1,
                        RP3D, 1,
                        RP4D, 1,
                        RP5D, 1,
                        RP6D, 1,
                    }
            },
        ));

        let mut pci0_aml = Vec::new();
        let mut lpcb: Vec<u8> = acpi_dsl! {

                Name("_ADR", #{dword adr(ich7::LPC)});

                OperationRegion("LPC0", PciConfig, 0x00u32, 0x100u32);
                Field("LPC0", AnyAcc, NoLock, Preserve) {
                    Offset(0x60),
                    PRTA, 8,
                    PRTB, 8,
                    PRTC, 8,
                    PRTD, 8,
                    Offset(0x68),
                    PRTE, 8,
                    PRTF, 8,
                    PRTG, 8,
                    PRTH, 8,
                }
        }
        .into();
        lpcb.extend_from_slice(&acpi_fragments::legacy_isa_children(
            self.io_blocks(),
            self.lpc_windows(),
        ));
        lpcb.extend_from_slice(&acpi_fragments::pci_irq_links(&config.pirq_routing));
        pci0_aml.extend_from_slice(
            &fstart_acpi::aml_linker::device_vec(Self::ACPI_LPC_NAME, &lpcb)
                .expect("LPCB device emission"),
        );

        // PS/2 keyboard and mouse nodes come from the concrete SuperIO
        // driver when the board enables those LDNs, not from the reusable
        // LPC bridge.

        // Root-bus PCI interrupt routing, generated from the same data the
        // router registers are programmed with: each pin delivers on the
        // PIRQ line it is wired to, and PIRQs map to GSIs from 16 on.
        // The root ports and the PCI bridge carry their own `_PRT` for the
        // buses behind them.
        let routes = config
            .pirq
            .root_bus_routes()
            .map(|(slot, pin, gsi)| (slot, pin.index(), gsi));
        pci0_aml.extend_from_slice(&fstart_acpi::pirq::prt_name_aml(routes));

        pci0_aml.extend_from_slice(&acpi_fragments::hda_node(ich7::HDA));

        for (function, name) in [
            ich7::USB1,
            ich7::USB2,
            ich7::USB3,
            fstart_pci::devfn(0x1d, 3),
        ]
        .into_iter()
        .zip(["USB1", "USB2", "USB3", "USB4"])
        {
            pci0_aml.extend_from_slice(&acpi_fragments::uhci_node(name, function, 3));
        }

        pci0_aml.extend_from_slice(&acpi_fragments::ehci_node("EHC1", ich7::EHCI, 13, 6));

        for port in 1..=6u8 {
            pci0_aml.extend_from_slice(&acpi_fragments::pcie_root_port(
                &alloc::format!("RP0{port}"),
                ich7::root_port(port),
                port,
                true,
            ));
        }

        pci0_aml.extend_from_slice(&acpi_fragments::pci_bridge_node(
            fstart_pci::devfn(0x1e, 0),
            &config.pirq,
        ));

        let (audio_adr, modem_adr) = (
            adr(fstart_pci::devfn(0x1e, 2)),
            adr(fstart_pci::devfn(0x1e, 3)),
        );
        pci0_aml.extend(Vec::<u8>::from(acpi_dsl! {
            Device("AUD0") {
                Name("_ADR", #{dword audio_adr});
            }
        }));
        pci0_aml.extend(Vec::<u8>::from(acpi_dsl! {
            Device("MODM") {
                Name("_ADR", #{dword modem_adr});
                Name("_PRW", Package(5u32, 4u32));
            }
        }));

        pci0_aml.extend_from_slice(&acpi_fragments::sata_node(ich7::SATA));

        let pata_adr = adr(fstart_pci::devfn(0x1f, 1));
        pci0_aml.extend(Vec::<u8>::from(acpi_dsl! {
            Device("PATA") {
                Name("_ADR", #{dword pata_adr});
                Device("PRID") {
                    Name("_ADR", 0u32);
                    Device("DSK0") { Name("_ADR", 0u32); }
                    Device("DSK1") { Name("_ADR", 1u32); }
                }
            }
        }));

        pci0_aml.extend_from_slice(&acpi_fragments::smbus_node(ich7::SMBUS));

        aml.extend_from_slice(&pci0_scope_aml(pci_root, &pci0_aml));

        aml.extend_from_slice(&acpi_dsl! {
            Scope("\\") {
                Name("PICM", 0u32);
                Method("_PIC", 1, NotSerialized) {
                    Store(Arg0, PICM);
                }
            }
        });

        aml.extend_from_slice(&acpi_dsl! {
            Scope("\\") {
                Name("_S0_", Package(0u32, 0u32, 0u32, 0u32));
                Name("_S4_", Package(6u32, 4u32, 0u32, 0u32));
                Name("_S5_", Package(7u32, 0u32, 0u32, 0u32));
            }
        });

        if self.s3_enabled {
            aml.extend_from_slice(&acpi_dsl! { Scope("\\") {
                Name("_S3_", Package(5u32, 0u32, 0u32, 0u32));
            } });
        }
        aml
    }

    fn extra_tables(&self, _config: &Self::Config) -> Vec<Vec<u8>> {
        Vec::new()
    }
}
