//! Trace parity for the client Huashan reset, Env and Late tasks.

use super::*;
use crate::cpu::Revision;
use crate::fch::huashan::{sata::Ports, usb::Usb3Ports};
use crate::fch::model::{Message, Smu, TestFch, fch};
use crate::fch::tasks::env::PowerFailState;
use crate::fch::{FchHw, lpc, spi};
use crate::window::Window;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Space {
    Ab,
    Acpi,
    Cmos,
    Intr,
    Io,
    Lpc,
    Mmio,
    RtcExt,
    Smbus,
    Smn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Reset,
    Env,
    Late,
}

type Byte = (Space, u32, u8);
type Seed = (Phase, Space, u32, u8);

include!("fixtures/cold_boot.rs");

fn observed(hw: &TestFch, space: Space, offset: u32) -> u8 {
    let byte = |v: u32| v.to_le_bytes()[(offset & 3) as usize];
    match space {
        Space::Ab => byte(hw.io.at(alink::DATA.into(), offset & !3)),
        Space::Acpi => hw.acpi.get(offset, 1) as u8,
        Space::Cmos => hw.io.at(0x71, offset) as u8,
        Space::Intr => hw.io.at(0xc01, offset) as u8,
        Space::Io => hw.io.read8(offset),
        Space::Lpc => hw.lpc().read8(offset),
        Space::Mmio => hw.mmio.read8(offset),
        Space::RtcExt => hw.acpi.at(0x35f, offset) as u8,
        Space::Smbus => hw.smbus().read8(offset),
        Space::Smn => byte(crate::fch::model::smn(&hw.pci, 0, offset & !3)),
    }
}

fn seed_phase(hw: &TestFch, phase: Phase, additional: &[Seed]) {
    for &(_, space, off, value) in COMMON_SEEDS
        .iter()
        .chain(additional)
        .filter(|s| s.0 == phase)
    {
        let set_byte = |dword: u32| {
            let mut bytes = dword.to_le_bytes();
            bytes[(off & 3) as usize] = value;
            u32::from_le_bytes(bytes)
        };
        match space {
            Space::Ab => {
                let index = off & !3;
                hw.io.set_at(
                    alink::DATA.into(),
                    index,
                    set_byte(hw.io.at(alink::DATA.into(), index)),
                );
            }
            Space::Acpi => hw.acpi.put(off, 1, value.into()),
            Space::Cmos => hw.io.set_at(0x71, off, value.into()),
            Space::Intr => hw.io.set_at(0xc01, off, value.into()),
            Space::Io => hw.io.put(off, 1, value.into()),
            Space::Lpc => hw.lpc().write8(off, value),
            Space::Mmio => hw.mmio.put(off, 1, value.into()),
            Space::RtcExt => hw.acpi.set_at(0x35f, off, value.into()),
            Space::Smbus => hw.smbus().write8(off, value),
            Space::Smn => {
                let key = (0, off & !3);
                let mut pci = hw.pci.0.borrow_mut();
                let old = pci.smn.get(&key).copied().unwrap_or(0);
                pci.smn.insert(key, set_byte(old));
            }
        }
    }
}

const POLICY: Policy<'_> = Policy {
    emmc_off_drive: Some(0x88),
    spi: SpiPolicy {
        spi100: true,
        normal_speed: Some(spi::Speed::Mhz33),
        fast_speed: None,
        write_buffer: false,
    },
    reset_acpi: ResetAcpiPolicy {
        wide_io0: Some(0x1640),
        pm47_bit3: true,
        ioapic_decode: true,
        smbus_clock_divider: Some(0xb0),
        asf_bit4: false,
        serial_irq: true,
    },
    lpc: LpcPolicy::Firmware {
        clock0: Clock::On,
        clock1: Clock::On,
        ports: LpcPorts::NONE,
        tpm_decode: true,
    },
    espi: EspiPower::Off,
    sata: sata::Policy {
        controllers: [Some(sata::Enabled {
            ports: Ports {
                keep_ports: 0,
                esp_ports: 0,
                sgpio: None,
            },
            when_empty: sata::EmptyController::PowerDown,
        }); sata::CONTROLLERS],
        ssid: 0x7b90_1462,
    },
    sata_activity_led: true,
    usb: Some(usb::Policy {
        disabled: usb::Ports::NONE,
        removable: usb::Ports::NONE,
        oc_map: (0x00ff_0000, 0),
        oc_polarity: usb::OverCurrentPolarity::ActiveHigh,
        force_gen1: Usb3Ports::ALL,
    }),
    clocks: ClockPolicy {
        spread_spectrum: false,
        shadow_sram: ShadowSram::Full,
    },
    env_acpi: EnvAcpiPolicy {
        power_fail: PowerFailState::Off,
        lpc_gating: false,
        native_pcie_wake: true,
        long_slp_s3: true,
        hpet: HpetPolicy::EnableMsi,
        sci_overrides: &[
            (0x48, 0x08),
            (0x78, 0x19),
            (0x79, 0x19),
            (0x58, 0x18),
            (0x59, 0x18),
            (0x5a, 0x18),
            (0x70, 0x01),
        ],
    },
    smbus_subsystem_id: 0x7b90_1462,
    lpc_xhci_subsystem_id: 0x7b90_1462,
    alink: alink::AbPolicy {
        reset_cpu_on_sync_flood: true,
    },
    late_acpi: LateAcpiPolicy {
        routes: &[
            (0xf4, 3),
            (0xf5, 4),
            (0xf8, 3),
            (0xf9, 4),
            (0xf0, 4),
            (0xf1, 0xb),
            (0xf2, 0xa),
            (0xf3, 6),
            (0xf6, 0xe),
            (0xf7, 0xf),
        ],
        msg_cstate: 0,
        uart_legacy_decode: 0,
    },
};

fn cold_boot(rev: Revision, final_bytes: &[Byte], seeds: &[Seed], extra_messages: &[Message]) {
    let die = Die::try_from(rev).unwrap();
    let hw = fch();
    hw.io.alias_pmio(&hw.acpi);
    hw.acpi.0.borrow_mut().pairs.insert(0x35f, 0x35e);
    // The donor's live eSPI AOAC state transitions to off on the first attempt.
    hw.acpi.0.borrow_mut().reads.insert(0x1e77, vec![3, 0]);
    let smu = Smu::default();

    seed_phase(&hw, Phase::Reset, seeds);
    before_console(&hw, &POLICY);
    die.reset(&hw, &smu, &POLICY, Wake::Normal).unwrap();

    seed_phase(&hw, Phase::Env, seeds);
    if die.has_aoac_shadow {
        // femu treats the odd bytes of AOACx90 as read-only AOAC status.
        // Replay the value the vendor actually reads before both RMWs.
        hw.acpi
            .0
            .borrow_mut()
            .reads
            .insert(0x1e90, vec![0x16, 0x16]);
    }
    let active = die.environment(&hw, &smu, &POLICY).unwrap();
    if die.has_aoac_shadow {
        let shadow: Vec<_> = hw
            .acpi
            .writes()
            .into_iter()
            .filter(|&(offset, _, _)| matches!(offset, 0x1e88 | 0x1e8c | 0x1e90 | 0x1e9c | 0x1110))
            .collect();
        assert_eq!(shadow, VMR_SHADOW_WRITES);
    }
    seed_phase(&hw, Phase::Late, seeds);
    assert!(late(&hw, &active, &POLICY));

    let differences: Vec<_> = COMMON_BYTES
        .iter()
        .chain(final_bytes)
        .filter_map(|&(space, offset, expected)| {
            let actual = observed(&hw, space, offset);
            (actual != expected)
                .then(|| std::format!("{space:?} {offset:08x}: {actual:02x} != {expected:02x}"))
        })
        .collect();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    let expected: Vec<_> = COMMON_MESSAGES
        .iter()
        .chain(extra_messages)
        .copied()
        .collect();
    assert_eq!(*smu.0.borrow(), expected);
}

#[test]
fn msi_7b90_reset_and_environment_decodes() {
    use acpimmio::{PM_DECODE, PM_LPC_GATING, PM_S_STATE_CONTROL, PM_VRT_T2};
    use lpc::{CLOCK_CONTROL, IO_MEM_DECODE, IO_PORT_DECODE, IoMemDecode, TPM_DECODE};

    let hw = fch();
    hw.acpi.write32(PM_DECODE.offset, 0x80);
    hw.acpi.write8(PM_LPC_GATING.offset, 0x04);
    hw.acpi.write16(PM_S_STATE_CONTROL.offset, 0x8008);
    hw.lpc().write32(TPM_DECODE.offset, 0x0000_0a80);
    hw.lpc().write32(CLOCK_CONTROL.offset, 0x083f_0086);
    let mut policy = POLICY;
    policy.lpc = LpcPolicy::Firmware {
        clock0: Clock::On,
        clock1: Clock::On,
        ports: LpcPorts::COM1.and(LpcPorts::LPT_378).and(LpcPorts::KBC),
        tpm_decode: true,
    };
    before_console(&hw, &policy);
    assert_eq!(hw.acpi.read32(PM_DECODE.offset), 0x0005_0b77);
    assert_eq!(hw.acpi.read8(PM_LPC_GATING.offset), 0x05);
    assert_eq!(hw.acpi.read8(PM_VRT_T2.offset), 0xff);
    assert_eq!(hw.acpi.read8(acpimmio::SMBUS + 0x0e), 0xb0);

    lpc::enable_port80(&hw);
    reset::lpc(&hw, policy.lpc);
    env::lpc_sd(&hw, policy.lpc_xhci_subsystem_id);
    env::hw_acpi(&hw, &policy.env_acpi, policy.smbus_subsystem_id);
    assert_ne!(
        hw.lpc().read32(IO_MEM_DECODE.offset) & IoMemDecode::PORT80::SET.value,
        0
    );
    assert_eq!(hw.lpc().read32(IO_PORT_DECODE.offset), 0x2003_c041);
    assert_eq!(hw.lpc().read32(TPM_DECODE.offset), 0x0000_0a85);
    assert_eq!(hw.lpc().read32(CLOCK_CONTROL.offset), 0x083f_6086);
    assert_eq!(hw.acpi.read16(PM_S_STATE_CONTROL.offset), 0x8009);
    assert_eq!(hw.acpi.read32(PM_DECODE.offset), 0x2005_0b77);
}

#[test]
fn msi_7b90_matisse_boot_1() {
    cold_boot(Revision::MtsB0, VMTS_BYTES, VMTS_SEEDS, &[]);
}

#[test]
fn msi_7b90_vermeer_boot_1() {
    cold_boot(Revision::VmrB0, VVMR_BYTES, VVMR_SEEDS, VMR_MESSAGES);
}

#[test]
fn msi_7b90_vermeer_5950x_boot_1() {
    cold_boot(Revision::VmrB0, VVMR_BYTES, VVMR_SEEDS, VMR_MESSAGES);
}
