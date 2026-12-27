//! Bay Trail ACPI: the PCI host bridge and fixed resources, the processor
//! objects, MCFG, the south cluster namespace (`_PRT`, LPC, PCIe, USB,
//! SATA, SMBus, ACPI-mode LPSS/SCC/LPE) and the FADT/MADT facts (coreboot
//! `soc/intel/baytrail/acpi/*.asl`, `acpi.c` and `fadt.c`).

extern crate alloc;

use super::devices::{AcpiModeDevice, Function};
use super::north::{BaytrailNorth, NorthConfig};
use super::south::BaytrailSouth;
use super::*;
use crate::IntelSouthbridgeDriver;
use crate::namespace::SouthbridgeAcpi;
use crate::southbridge::acpi as fragments;
use crate::southbridge::smi::{APM_CNT, APM_CNT_ACPI_DISABLE, APM_CNT_ACPI_ENABLE};
use alloc::vec::Vec;
use fstart_acpi::AcpiPath;
use fstart_acpi::acpi_dsl;
use fstart_acpi::aml_linker::{device_vec, scope_vec};
use fstart_acpi::device::AcpiDevice;
use fstart_acpi::platform::x86::{
    HpetConfig, IoApicConfig, IsoConfig, X86Config, X86Fadt, X86PlatformProvider,
};
use fstart_pci::devfn;

const LAPIC_BASE: u64 = 0xfee0_0000;
const SCI_IRQ: u8 = 9;

#[cfg(not(target_os = "none"))]
impl BaytrailNorth {
    /// CPU count emitted by [`AcpiDevice::dsdt_aml`] on host builds; shared
    /// with the host ACPI baseline MADT so processor objects and LAPICs match.
    pub const HOST_CPUS: usize = 2;
}

impl AcpiDevice for BaytrailNorth {
    type Config = NorthConfig;

    /// `\_SB.PCI0` with its identity and the graphics device, `TOLM` and the
    /// processors. What the root forwards and decodes is the root bridge's
    /// description, which the platform emits inside this device.
    fn dsdt_aml(&self, _config: &Self::Config) -> Vec<u8> {
        // Live bounds on the target; a fixed 2 GiB map in host tests.
        #[cfg(target_os = "none")]
        let tolm = self.tolm();
        #[cfg(not(target_os = "none"))]
        let tolm = 0x8000_0000u32;
        let pci0: Vec<u8> = acpi_dsl! {
            Name("_HID", EisaId("PNP0A08"));
            Name("_CID", EisaId("PNP0A03"));
            Name("_BBN", 0u32);
            Method("_OSC", 4, NotSerialized) {
                Return(Arg3);
            }
            Device("GFX0") {
                Name("_ADR", 0x00020000u32);
            }
        }
        .into();
        let mut aml = device_vec("PCI0", &pci0).expect("Bay Trail PCI0 emission");
        aml.extend(Vec::<u8>::from(acpi_dsl! {
            Name("TOLM", #{dword tolm});
        }));
        #[cfg(target_os = "none")]
        let (cpus, facts) = (
            usize::from(fstart_arch::x86::mp::online_cpus().max(1)),
            crate::cpu::silvermont_aml::CpuFacts::read(),
        );
        #[cfg(not(target_os = "none"))]
        let (cpus, facts) = (
            Self::HOST_CPUS,
            // Representative Bay Trail E3845 facts for host ACPI validation.
            crate::cpu::silvermont_aml::CpuFacts {
                ratio_min: 6,
                ratio_max: 23,
                ratio_turbo: 23,
                vid_min: 0x22,
                vid_max: 0x3c,
                vid_turbo: 0x3c,
                bclk_khz: 83_333,
                tdp_mw: 10_000,
                turbo: false,
            },
        );
        aml.extend(crate::cpu::silvermont_aml::cpu_devices_aml(cpus, &facts));
        aml
    }

    /// The ECAM window the root bridge decodes, as the MCFG describes it.
    fn extra_tables(&self, _config: &Self::Config) -> Vec<Vec<u8>> {
        alloc::vec![fstart_acpi::build_mcfg(&[self.root_info()])]
    }
}

/// An ACPI-mode function's device node: name, `_HID`, `_UID`, its
/// interrupts and both BARs. PCI no longer sees the hidden function, so
/// `_CRS` is what keeps the OS off BAR1 (the PCI config shadow) too.
fn acpi_mode_node(device: &AcpiModeDevice) -> Option<Vec<u8>> {
    let (bar0, bar1) = (device.bar0, device.bar1);
    let (name, body): (&str, Vec<u8>) = match device.function {
        Function::SioDma1 | Function::SioDma2 => {
            let (uid, int) = if device.function == Function::SioDma1 {
                (1u32, 42u32)
            } else {
                (2, 43)
            };
            let name = if uid == 1 { "SDM1" } else { "SDM2" };
            (
                name,
                acpi_dsl! {
                    Name("_HID", "INTL9C60");
                    Name("_UID", #{dword uid});
                    Name("_CRS", ResourceTemplate {
                        Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                        Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, #{dword int});
                    });
                }
                .into(),
            )
        }
        Function::I2c(n) => {
            const NAMES: [&str; 7] = ["I2C1", "I2C2", "I2C3", "I2C4", "I2C5", "I2C6", "I2C7"];
            let uid = u32::from(n);
            let int = 31 + uid;
            (
                NAMES[usize::from(n - 1)],
                acpi_dsl! {
                    Name("_HID", "80860F41");
                    Name("_UID", #{dword uid});
                    Name("SSCN", Package(0x200u32, 0x200u32, 0x6u32));
                    Name("FMCN", Package(0x55u32, 0x99u32, 0x6u32));
                    Name("_CRS", ResourceTemplate {
                        Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                        Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, #{dword int});
                    });
                }
                .into(),
            )
        }
        Function::Spi => (
            "SPI1",
            acpi_dsl! {
                Name("_HID", "80860F0E");
                Name("_UID", 1u32);
                Name("_CRS", ResourceTemplate {
                    Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                    Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                    Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 41u32);
                });
            }
            .into(),
        ),
        Function::Pwm1 | Function::Pwm2 => {
            let uid = if device.function == Function::Pwm1 {
                1u32
            } else {
                2
            };
            (
                if uid == 1 { "PWM1" } else { "PWM2" },
                acpi_dsl! {
                    Name("_HID", "80860F09");
                    Name("_UID", #{dword uid});
                    Name("_CRS", ResourceTemplate {
                        Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                        Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                    });
                }
                .into(),
            )
        }
        Function::Hsuart1 | Function::Hsuart2 => {
            let (uid, int) = if device.function == Function::Hsuart1 {
                (1u32, 39u32)
            } else {
                (2, 40)
            };
            (
                if uid == 1 { "UAR1" } else { "UAR2" },
                acpi_dsl! {
                    Name("_HID", "80860F0A");
                    Name("_UID", #{dword uid});
                    Name("_CRS", ResourceTemplate {
                        Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                        Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, #{dword int});
                    });
                }
                .into(),
            )
        }
        Function::Mmc45 | Function::Mmc => (
            "EMMC",
            acpi_dsl! {
                Name("_HID", "80860F14");
                Name("_CID", "PNP0D40");
                Name("_UID", 1u32);
                Name("_CRS", ResourceTemplate {
                    Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                    Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                    Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 44u32);
                });
            }
            .into(),
        ),
        Function::Sdio => (
            "SDIO",
            acpi_dsl! {
                Name("_HID", "INT33BB");
                Name("_CID", "PNP0D40");
                Name("_UID", 2u32);
                Name("_CRS", ResourceTemplate {
                    Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                    Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                    Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 46u32);
                });
            }
            .into(),
        ),
        Function::Sd => (
            "SDCD",
            acpi_dsl! {
                Name("_HID", "80860F16");
                Name("_CID", "PNP0D40");
                Name("_UID", 3u32);
                Name("_CRS", ResourceTemplate {
                    Memory32Fixed(ReadWrite, #{dword bar0}, 0x1000u32);
                    Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                    Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 47u32);
                });
            }
            .into(),
        ),
        Function::Lpe => {
            let fw = device.extra;
            (
                "LPEA",
                acpi_dsl! {
                    Name("_HID", "80860F28");
                    Name("_CID", "80860F28");
                    Name("_UID", 1u32);
                    Name("_CRS", ResourceTemplate {
                        Memory32Fixed(ReadWrite, #{dword bar0}, 0x200000u32);
                        Memory32Fixed(ReadWrite, #{dword bar1}, 0x1000u32);
                        Memory32Fixed(ReadWrite, #{dword fw}, 0x100000u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 24u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 25u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 26u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 27u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 28u32);
                        Interrupt(ResourceConsumer, Level, ActiveLow, Exclusive, 29u32);
                    });
                }
                .into(),
            )
        }
        _ => return None,
    };
    device_vec(name, &body).ok()
}

/// The three GPIO communities (coreboot `acpi/gpio.asl`): Linux binds the
/// Bay Trail pinctrl driver to them.
fn gpio_nodes() -> Vec<u8> {
    let mut aml = Vec::new();
    for (name, uid, offset, gsi) in [
        ("GPSC", 1u32, 0x0000u32, 49u32),
        ("GPNC", 2, 0x1000, 48),
        ("GPSS", 3, 0x2000, 50),
    ] {
        let base = IO_BASE + offset;
        let body: Vec<u8> = acpi_dsl! {
            Name("_HID", "INT33FC");
            Name("_CID", "INT33FC");
            Name("_UID", #{dword uid});
            Name("_HRV", 6u32);
            Name("_CRS", ResourceTemplate {
                Memory32Fixed(ReadWrite, #{dword base}, 0x1000u32);
                Interrupt(ResourceConsumer, Level, ActiveLow, Shared, #{dword gsi});
            });
        }
        .into();
        aml.extend(device_vec(name, &body).expect("Bay Trail GPIO device emission"));
    }
    aml
}

impl SouthbridgeAcpi for BaytrailSouth {
    /// The south cluster's devices in the northbridge's root, and the GPIO
    /// communities at `\_SB`.
    fn dsdt_aml(&self, config: &Self::Config, pci_root: &AcpiPath) -> Vec<u8> {
        let mut body = fstart_acpi::pirq::prt_name_aml(
            config
                .pirq
                .root_bus_routes()
                .map(|(slot, pin, gsi)| (slot, pin.index(), gsi)),
        );
        // LPC: legacy devices and the PIRQ links. The links report the PIC
        // routes; an unrouted PIRQ reads as disabled (bit 7 on ICH).
        let mut lpcb: Vec<u8> = acpi_dsl! { Name("_ADR", 0x001f0000u32); }.into();
        lpcb.extend(fragments::legacy_isa_children(
            self.io_blocks(),
            self.lpc_windows(),
        ));
        let links = config
            .pic_routes
            .map(|irq| if irq == 0 { 0x80 } else { irq });
        lpcb.extend(fragments::pci_irq_links(&links));
        body.extend(device_vec("LPCB", &lpcb).expect("Bay Trail LPCB emission"));
        body.extend(fragments::sata_node(devfn(dev::SATA, 0)));
        body.extend(fragments::smbus_node(devfn(dev::PCU, 3)));
        body.extend(Vec::<u8>::from(acpi_dsl! {
            Device("XHCI") {
                Name("_ADR", 0x00140000u32);
                Name("_PRW", Package(0x0du32, 3u32));
                Name("_S3D", 3u32);
            }
        }));
        body.extend(fragments::ehci_node("EHC1", devfn(dev::EHCI, 0), 0x0d, 4));
        for port in 1..=4u8 {
            let name = alloc::format!("RP0{port}");
            body.extend(fragments::pcie_root_port(
                &name,
                devfn(dev::PCIE, port - 1),
                port,
                false,
            ));
        }
        for device in self.acpi_devices() {
            if let Some(node) = acpi_mode_node(device) {
                body.extend(node);
            }
        }
        let mut aml: Vec<u8> = acpi_dsl! {
            Scope("\\") {
                Name("_S0_", Package(0u32, 0u32, 0u32, 0u32));
                Name("_S4_", Package(6u32, 4u32, 0u32, 0u32));
                Name("_S5_", Package(7u32, 0u32, 0u32, 0u32));
            }
        }
        .into();
        if self.s3_enabled() {
            aml.extend_from_slice(&acpi_dsl! {
                Scope("\\") { Name("_S3_", Package(5u32, 0u32, 0u32, 0u32)); }
            });
        }
        aml.extend(scope_vec(pci_root.as_str(), &body).expect("Bay Trail PCI0 scope emission"));
        aml.extend(scope_vec("\\_SB_", &gpio_nodes()).expect("Bay Trail GPIO scope emission"));
        aml
    }
}

impl X86PlatformProvider for BaytrailSouth {
    fn x86_platform_config(&self, online_cpus: u32) -> X86Config {
        let apic_ids = (0..online_cpus).collect();
        X86Config {
            apic_ids,
            lapic_base: LAPIC_BASE,
            lapic_nmi_lint: None,
            ioapics: alloc::vec![IoApicConfig {
                id: IOAPIC_ID,
                base: u64::from(IOAPIC_BASE),
                gsi_base: 0,
            }],
            isos: alloc::vec![
                // ISA IRQ0 on GSI2, edge, active high.
                IsoConfig {
                    bus: 0,
                    source: 0,
                    gsi: 2,
                    flags: 0x0005,
                },
                // SCI on IRQ9, level, active high.
                IsoConfig {
                    bus: 0,
                    source: SCI_IRQ,
                    gsi: u32::from(SCI_IRQ),
                    flags: 0x000d,
                },
            ],
            hpet: Some(HpetConfig {
                base: u64::from(HPET_BASE),
                timer_block_id: 0x8086_a201,
                min_tick: 0,
            }),
            legacy_devices: true,
            sci_irq: SCI_IRQ,
            pmbase: ACPI_BASE,
            gpe0_offset: pmc::GPE0_STS,
            gpe0_length: 16,
            acpi_smi: Some(fstart_core::acpi::AcpiSmiConfig {
                smi_cmd: u32::from(APM_CNT),
                acpi_enable: APM_CNT_ACPI_ENABLE,
                acpi_disable: APM_CNT_ACPI_DISABLE,
            }),
            fadt: X86Fadt {
                pm2_cnt_offset: Some(pmc::PM2A_CNT_BLK),
                ..X86Fadt::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IntelSouthbridgeDriver;
    use crate::steps::SouthbridgeSteps;

    #[test]
    fn dsdt_gates_s3_on_s3_enabled_and_fadt_exposes_pm2_cnt() {
        static CONFIG: SouthConfig = SouthConfig::new();
        let root = AcpiPath::SB.child("PCI0");
        let mut south = BaytrailSouth::new_from_config(&CONFIG).unwrap();

        let without_s3 = south.dsdt_aml(&CONFIG, &root);
        assert!(without_s3.windows(4).any(|w| w == b"_S0_"));
        assert!(without_s3.windows(4).any(|w| w == b"_S4_"));
        assert!(without_s3.windows(4).any(|w| w == b"_S5_"));
        assert!(!without_s3.windows(4).any(|w| w == b"_S3_"));

        south.set_s3_enabled(true);
        let with_s3 = south.dsdt_aml(&CONFIG, &root);
        assert!(with_s3.windows(4).any(|w| w == b"_S3_"));

        let cfg = south.x86_platform_config(2);
        assert_eq!(cfg.fadt.pm2_cnt_offset, Some(pmc::PM2A_CNT_BLK));
    }
}
