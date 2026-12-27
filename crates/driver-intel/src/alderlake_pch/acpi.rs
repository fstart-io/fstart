// SPDX-License-Identifier: MIT OR Apache-2.0
//! ACPI tables for Alder Lake / Raptor Lake PCH (`LPCB`, FADT, MADT IOAPIC,
//! and HPET).
//!
//! PCI `_PRT` is deliberately omitted for this bring-up phase: FSP-S leaves
//! `DevIntConfigPtr` null and `INTERRUPT_LINE=0` on bus 0, so legacy INTx
//! routing is unsupported until dynamic IRQ assignment is wired.

use super::{ACPI_BASE, AlderLakePch, IOAPIC_ID, PM_BLOCK, SCI_IRQ, TCO_BLOCK};
use crate::{
    IntelSouthbridgeDriver,
    namespace::SouthbridgeAcpi,
    southbridge::{
        acpi::{LegacyLdrc, legacy_devices},
        smi::{APM_CNT, APM_CNT_ACPI_DISABLE, APM_CNT_ACPI_ENABLE},
    },
    sunrise_point::irq,
};
use alloc::vec::Vec;
use fstart_acpi::{
    AcpiPath,
    aml_linker::{device_vec, scope_vec},
    fadt::{Flags, PmProfile},
    platform::x86::{
        HpetConfig, IAPC_LEGACY_DEVICES, IoApicConfig, IsoConfig, ResetReg, X86Config, X86Fadt,
        X86PlatformProvider,
    },
};
use fstart_acpi_macros::acpi_dsl;
use fstart_core::{acpi::AcpiSmiConfig, mmio::MmioRegister};
use tock_registers::interfaces::Readable;

const HPET_BASE: usize = 0xfed0_0000;

impl<const PCR_BASE: u32> X86PlatformProvider for AlderLakePch<PCR_BASE> {
    fn x86_platform_config(&self, online_cpus: u32) -> X86Config {
        #[cfg(not(target_os = "none"))]
        let (apic_ids, lapic_base, timer_block_id) = if self.host_baseline {
            ((0..online_cpus).collect(), 0xfee0_0000, 0x8086_a701)
        } else {
            (
                Vec::new(),
                fstart_arch::x86::lapic::Lapic::from_msr().base() as u64,
                // SAFETY: P2SB decodes HPET at 0xfed0_0000.
                unsafe { MmioRegister::<u32>::new(HPET_BASE) }.get(),
            )
        };
        #[cfg(target_os = "none")]
        let (apic_ids, lapic_base, timer_block_id) = {
            let _ = online_cpus;
            (
                Vec::new(),
                fstart_arch::x86::lapic::Lapic::from_msr().base() as u64,
                // SAFETY: P2SB decodes HPET at 0xfed0_0000.
                unsafe { MmioRegister::<u32>::new(HPET_BASE) }.get(),
            )
        };
        let pm_profile = if PCR_BASE == super::PCR_BASE_P {
            PmProfile::Mobile
        } else {
            PmProfile::Desktop
        };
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
                id: IOAPIC_ID,
                base: irq::IOAPIC_BASE as u64,
                gsi_base: 0,
            }],
            isos: alloc::vec![iso(0, 2, 5), iso(SCI_IRQ, u32::from(SCI_IRQ), 0xd)],
            hpet: Some(HpetConfig {
                base: HPET_BASE as u64,
                timer_block_id,
                min_tick: 0,
            }),
            legacy_devices: true,
            sci_irq: SCI_IRQ,
            pmbase: ACPI_BASE,
            gpe0_offset: 0x60,
            gpe0_length: 32,
            acpi_smi: Some(AcpiSmiConfig {
                smi_cmd: APM_CNT as u32,
                acpi_enable: APM_CNT_ACPI_ENABLE,
                acpi_disable: APM_CNT_ACPI_DISABLE,
            }),
            fadt: X86Fadt {
                pm_profile,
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

impl<const PCR_BASE: u32> SouthbridgeAcpi for AlderLakePch<PCR_BASE> {
    fn dsdt_aml(&self, _config: &super::Config, pci_root: &AcpiPath) -> Vec<u8> {
        let mut aml: Vec<u8> = acpi_dsl! { Scope("\\") {
            Name("PICM", 0u32);
            Method("_PIC", 1, NotSerialized) { PICM = Arg0; }
            Name("_S0_", Package(0u32, 0u32, 0u32, 0u32));
            Name("_S5_", Package(7u32, 0u32, 0u32, 0u32));
        } }
        .into();
        let mut lpc: Vec<u8> = acpi_dsl! { Name("_ADR", 0x001f_0000u32); }.into();
        lpc.extend(legacy_devices(
            LegacyLdrc::LynxPoint {
                pm: PM_BLOCK,
                gpio: Some(TCO_BLOCK),
            },
            self.lpc_windows(),
        ));
        let root = device_vec(Self::ACPI_LPC_NAME, &lpc).expect("LPC AML");
        aml.extend(scope_vec(pci_root.as_str(), &root).expect("PCH AML"));
        aml
    }
}
