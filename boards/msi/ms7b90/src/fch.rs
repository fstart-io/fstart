// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH as the vendor firmware (E7B90AMS.1G0) has it at its Setup
//! defaults: no eMMC, SPI at 33 MHz, both SATA controllers on until no
//! drive answers, all four USB ports.
use fstart_driver_amd::fch::{
    alink::AbPolicy,
    huashan::client::{
        Clock, ClockPolicy, EnvAcpiPolicy, EspiPower, HpetPolicy, LateAcpiPolicy, LpcPolicy,
        LpcPorts, Policy, ResetAcpiPolicy, ShadowSram, SpiPolicy, sata, usb,
    },
    huashan::{sata::Ports, usb::Usb3Ports},
    spi,
    tasks::env::PowerFailState,
};

/// `device << 16 | vendor` of the board's functions.
pub const SUBSYSTEM: u32 = 0x7b90_1462;

/// The board has no eSATA and no enclosure: a controller without a drive
/// is powered down.
const SATA: Option<sata::Enabled> = Some(sata::Enabled {
    ports: Ports {
        esp_ports: 0,
        keep_ports: 0,
        sgpio: None,
    },
    when_empty: sata::EmptyController::PowerDown,
});

pub const FCH: Policy<'static> = Policy {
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
        // The Super I/O's console, PS/2 and parallel port.
        ports: LpcPorts::COM1.and(LpcPorts::KBC).and(LpcPorts::LPT_378),
        tpm_decode: true,
    },
    espi: EspiPower::Off,
    sata: sata::Policy {
        controllers: [SATA; sata::CONTROLLERS],
        ssid: SUBSYSTEM,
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
        // Off whatever the option for AC loss says, as in the vendor firmware:
        // the Super I/O turns the board on.
        power_fail: PowerFailState::Off,
        lpc_gating: false,
        native_pcie_wake: true,
        long_slp_s3: true,
        hpet: HpetPolicy::EnableMsi,
        sci_overrides: crate::gpio::SCI_OVERRIDES,
    },
    smbus_subsystem_id: SUBSYSTEM,
    lpc_xhci_subsystem_id: SUBSYSTEM,
    alink: AbPolicy {
        reset_cpu_on_sync_flood: true,
    },
    late_acpi: LateAcpiPolicy {
        routes: crate::gpio::PCI_INTR_LATE,
        msg_cstate: 0,
        uart_legacy_decode: 0,
    },
};
