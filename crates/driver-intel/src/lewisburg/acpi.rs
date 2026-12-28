// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PCH in ACPI: its interrupts, power management registers and legacy
//! devices.

use super::{ACPI_BASE, Config, INTERRUPTS, Lewisburg, PM_BLOCK};
use crate::{
    IntelSouthbridgeDriver,
    namespace::SouthbridgeAcpi,
    southbridge::{
        acpi::{LegacyLdrc, legacy_devices, pci_irq_links, reserved_ports},
        pirq::{GSI_BASE, PciPin},
        smi::{APM_CNT, APM_CNT_ACPI_DISABLE, APM_CNT_ACPI_ENABLE},
    },
    sunrise_point::{irq, tco},
    xeon_sp::PCH_IO_APIC_ID,
};
use alloc::vec::Vec;
use fstart_acpi::{
    AcpiPath,
    aml_linker::{device_vec, scope_vec},
    fadt::{Flags, PmProfile},
    pirq::prt_modes_aml,
    platform::x86::{
        HpetConfig, IAPC_LEGACY_DEVICES, IoApicConfig, IsoConfig, ResetReg, X86Config, X86Fadt,
        X86PlatformProvider,
    },
};
use fstart_acpi_macros::acpi_dsl;
use fstart_core::{acpi::AcpiSmiConfig, mmio::MmioRegister};
use fstart_pci::{PCI_INTERRUPT_PIN, PciEcam};
use tock_registers::interfaces::Readable;

const HPET_BASE: usize = 0xfed0_0000;

/// A PCIe root port on bus 0 whose downstream INTx pins need swizzled routing.
struct RootPort {
    slot: u8,
    function: u8,
    pin: Option<u8>,
}

/// The interrupt routes on bus 0 and the PCH root ports behind it.
pub(super) struct Interrupts {
    routes: Vec<(u8, u8, u8)>,
    root_ports: Vec<RootPort>,
}

impl Interrupts {
    pub(super) const fn new() -> Self {
        Self {
            routes: Vec::new(),
            root_ports: Vec::new(),
        }
    }

    fn push_route(&mut self, route: (u8, u8, u8)) {
        if !self.routes.contains(&route) {
            self.routes.push(route);
        }
    }

    /// Of the functions `pci` found. Those below slot 0x10 are the processor's,
    /// with GSIs from `processor_gsi`; the FSP leaves pins A to D of the PCH's on
    /// PIRQs A to D. PCH root ports forward all four INTx pins downstream.
    pub(super) fn capture(pci: &PciEcam, processor_gsi: impl Fn(u8, PciPin) -> Option<u8>) -> Self {
        let mut found = Self::new();
        for address in pci.devices().filter(|address| address.bus() == 0) {
            let slot = address.device();
            let Some(device) = pci.device(address) else {
                continue;
            };
            let pin = PciPin::from_config(device.read8(PCI_INTERRUPT_PIN));
            if matches!(slot, 0x1b..=0x1d) && device.header_type() & 0x7f == 1 {
                for p in 0..4 {
                    found.push_route((slot, p, GSI_BASE + p));
                }
                found.root_ports.push(RootPort {
                    slot,
                    function: address.function(),
                    pin: pin.map(PciPin::index),
                });
            }
            if let Some(pin) = pin
                && let Some(gsi) = match slot {
                    0x10.. => Some(GSI_BASE + pin.index()),
                    _ => processor_gsi(slot, pin),
                }
            {
                found.push_route((slot, pin.index(), gsi));
            }
        }
        found
    }

    /// Of the USB controller and the first root port.
    #[cfg(not(target_os = "none"))]
    pub(super) fn baseline() -> Self {
        let mut found = Self::new();
        found.push_route((0x14, 0, GSI_BASE));
        for p in 0..4 {
            found.push_route((0x1c, p, GSI_BASE + p));
        }
        found.root_ports.push(RootPort {
            slot: 0x1c,
            function: 0,
            pin: Some(0),
        });
        found
    }
}

/// The processors, the local APIC's address and the HPET's ID register.
struct Hardware {
    /// The ramstage adds those that started.
    apic_ids: Vec<u32>,
    lapic_base: u64,
    timer_block_id: u32,
}

impl Lewisburg {
    #[cfg_attr(target_os = "none", expect(unused_variables))]
    fn hardware(&self, online_cpus: u32) -> Hardware {
        #[cfg(not(target_os = "none"))]
        if self.host_baseline {
            return Hardware {
                apic_ids: (0..online_cpus).collect(),
                lapic_base: 0xfee0_0000,
                timer_block_id: 0x8086_a701,
            };
        }
        Hardware {
            apic_ids: Vec::new(),
            lapic_base: fstart_arch::x86::lapic::Lapic::from_msr().base() as u64,
            // SAFETY: the HPET's ID register; the sideband bridge decodes it.
            timer_block_id: unsafe { MmioRegister::<u32>::new(HPET_BASE) }.get(),
        }
    }
}

impl X86PlatformProvider for Lewisburg {
    fn x86_platform_config(&self, online_cpus: u32) -> X86Config {
        let Hardware {
            apic_ids,
            lapic_base,
            timer_block_id,
        } = self.hardware(online_cpus);
        let sci = INTERRUPTS.sci_irq;
        let iso = |source, gsi, flags| IsoConfig {
            bus: 0,
            source,
            gsi,
            flags,
        };
        X86Config {
            apic_ids,
            lapic_base,
            lapic_nmi_lint: Some(1),
            ioapics: alloc::vec![IoApicConfig {
                id: PCH_IO_APIC_ID,
                base: irq::IOAPIC_BASE as u64,
                gsi_base: 0,
            }],
            // The timer is on pin 2; the SCI is active high and level.
            isos: alloc::vec![iso(0, 2, 5), iso(sci, sci.into(), 0xd)],
            hpet: Some(HpetConfig {
                base: HPET_BASE as u64,
                timer_block_id,
                min_tick: 0,
            }),
            legacy_devices: true,
            sci_irq: sci,
            pmbase: ACPI_BASE,
            gpe0_offset: 0x80,
            gpe0_length: 32,
            acpi_smi: Some(AcpiSmiConfig {
                smi_cmd: APM_CNT as u32,
                acpi_enable: APM_CNT_ACPI_ENABLE,
                acpi_disable: APM_CNT_ACPI_DISABLE,
            }),
            fadt: X86Fadt {
                pm_profile: PmProfile::EnterpriseServer,
                iapc_boot_arch: IAPC_LEGACY_DEVICES,
                flags: Flags::Wbinvd as u32
                    | Flags::ProcC1 as u32
                    | Flags::SlpButton as u32
                    | Flags::RtcS4 as u32
                    | Flags::UsePlatformClock as u32,
                p_lvl2_lat: u16::MAX,
                p_lvl3_lat: u16::MAX,
                duty_offset: 0,
                duty_width: 0,
                pm2_cnt_offset: Some(0x50),
                pm1_evt_word_access: true,
                gpe0_byte_access: true,
                low_power_s0: false,
                reset_reg: Some(ResetReg::CF9),
            },
        }
    }
}

impl SouthbridgeAcpi for Lewisburg {
    fn dsdt_aml(&self, _config: &Config, pci_root: &AcpiPath) -> Vec<u8> {
        let mut aml: Vec<u8> = acpi_dsl! { Scope("\\") {
            Name("PICM", 0u32);
            Method("_PIC", 1, NotSerialized) { PICM = Arg0; }
            Name("_S0_", Package(0u32, 0u32, 0u32, 0u32));
            Name("_S5_", Package(7u32, 0u32, 0u32, 0u32));
        } }
        .into();
        let mut root = prt_modes_aml(self.interrupts.routes.iter().copied(), pci_root);
        for port in &self.interrupts.root_ports {
            let adr = (u32::from(port.slot) << 16) | u32::from(port.function);
            let mut rp: Vec<u8> = acpi_dsl! { Name("_ADR", #{dword adr}); }.into();
            if let Some(pin) = port.pin {
                rp.extend(prt_modes_aml(
                    (0..4).map(|p| (0, p, GSI_BASE + (pin + p) % 4)),
                    pci_root,
                ));
            }
            let name = alloc::format!("R{:02X}{:X}", port.slot, port.function);
            root.extend(device_vec(&name, &rp).expect("root port AML"));
        }
        root.extend(pci_irq_links(&INTERRUPTS.pic_routes));
        // Linux looks for a _DSM of the USB controller and reports an error if
        // the device itself is missing.
        root.extend_from_slice(&acpi_dsl! {
            Device("XHCI") { Name("_ADR", 0x0014_0000u32); }
        });
        let mut lpc: Vec<u8> = acpi_dsl! { Name("_ADR", 0x001f_0000u32); }.into();
        lpc.extend(legacy_devices(
            LegacyLdrc::LynxPoint {
                pm: PM_BLOCK,
                gpio: None,
            },
            // The boards' devices behind LPC claim their ports, and Linux
            // refuses a reservation around those.
            &[],
        ));
        lpc.extend(reserved_ports("TCO_", 3, [(tco::BASE, 0x20)]));
        root.extend(device_vec(Self::ACPI_LPC_NAME, &lpc).expect("LPC AML"));
        aml.extend(scope_vec(pci_root.as_str(), &root).expect("PCH AML"));
        aml
    }
}
