// SPDX-License-Identifier: MIT OR Apache-2.0
//! Picasso interrupt routing, matching the native NBIO bridge table.
use crate::acpi::{S5_SLEEP_TYPE, SocAcpi, prt};
use crate::picasso::Picasso;
use alloc::{format, vec::Vec};
use fstart_acpi::AmlError;
use fstart_acpi::{
    fadt::{Flags, PmProfile},
    platform::{ResetReg, X86Fadt, x86::IAPC_LEGACY_DEVICES},
};
use fstart_driver_amd::fch::sandstone::legacy::Routes;

pub const ACPI: SocAcpi = SocAcpi {
    ports: fstart_driver_amd::fch::sandstone::ACPI_PORTS,
    fadt: X86Fadt {
        pm_profile: PmProfile::Mobile,
        iapc_boot_arch: IAPC_LEGACY_DEVICES,
        flags: Flags::Wbinvd as u32
            | Flags::ProcC1 as u32
            | Flags::SlpButton as u32
            | Flags::RtcS4 as u32
            | Flags::TmrValExt as u32
            | Flags::PciExpWak as u32
            | Flags::UsePlatformClock as u32
            | Flags::S4RtcStsValid as u32,
        p_lvl2_lat: 101,
        p_lvl3_lat: 1001,
        duty_offset: 0,
        duty_width: 0,
        pm2_cnt_offset: None,
        pm1_evt_word_access: false,
        gpe0_byte_access: false,
        low_power_s0: false,
        reset_reg: Some(ResetReg::CF9),
    },
    bridges: &prt::BRIDGES_RV,
    fch_intx_gsi: Some([16, 17, 18, 19]),
    root_complex_pin: None,
    rcec: None,
    wake: None,
    xhci: None,
    // Without ACPI resume there is no S3. No S1 either, as on coreboot's
    // Picasso: nothing is known to resume from it.
    sleep_states: &[(0, 0), (4, 4), (5, S5_SLEEP_TYPE)],
    // One die: no SLIT.
    socket_distance: 10,
};

/// NameSeg of FCH I2C controller `index`.
pub fn fch_i2c_name(index: u8) -> alloc::string::String {
    format!("I2C{index:X}")
}

/// The FCH GPIO controller, the console UART and the board's I2C
/// controllers with the devices behind them, for `\_SB`, on the FCH IRQs
/// `routes` gives them.
pub fn devices(
    console_uart: u8,
    buses: &[super::I2cBus],
    routes: &Routes,
    emmc_enabled: bool,
) -> Result<Vec<u8>, AmlError> {
    use fstart_acpi::descriptors::gpio::{GpioIntSharing, GpioIntTrigger};
    use fstart_acpi::devices::i2c::{self, DesignWareSpeed, GpioInterrupt, I2cDevice};
    use fstart_driver_amd::{
        fch::{self, i2c::Speed},
        soc::Soc,
    };
    let irq = |source| routes.irq(source).ok_or(AmlError::InvalidPath);
    // Picasso's four GPIO banks (coreboot's mmio.asl).
    let mut aml = fch::aml::gpio(irq(fch::irq::GPIO)?, 0x400)?;
    let uart = fch::irq::UART
        .get(usize::from(console_uart))
        .ok_or(AmlError::InvalidOperand)?;
    aml.extend(fch::aml::uart(console_uart, irq(*uart)?)?);
    if emmc_enabled {
        aml.extend(emmc_card()?);
    }
    for bus in buses {
        let index = bus.controller;
        let (Some(&base), Some(&source)) = (Picasso::I2C.get(index), fch::irq::I2C.get(index))
        else {
            return Err(AmlError::InvalidPath);
        };
        let index = index as u8;
        let path = format!("\\_SB.{}", fch_i2c_name(index));
        let timing = &bus.timing;
        let (speed, speed_hz) = match timing.speed {
            Speed::Standard => (DesignWareSpeed::Standard, 100_000),
            Speed::Fast => (DesignWareSpeed::Fast, 400_000),
        };
        let mut body = i2c::designware_timing_aml(
            speed,
            timing.scl_high,
            timing.scl_low,
            timing.sda_hold.unwrap_or(0),
        )?;
        for (n, device) in bus.devices.iter().enumerate() {
            let interrupt = device.interrupt.map(|interrupt| {
                let (pin, trigger) = match interrupt {
                    super::GpioInterrupt::Level {
                        pin,
                        active_low: false,
                    } => (pin, GpioIntTrigger::LevelHigh),
                    super::GpioInterrupt::Level {
                        pin,
                        active_low: true,
                    } => (pin, GpioIntTrigger::LevelLow),
                    super::GpioInterrupt::Edge {
                        pin,
                        falling: false,
                    } => (pin, GpioIntTrigger::EdgeRising),
                    super::GpioInterrupt::Edge { pin, falling: true } => {
                        (pin, GpioIntTrigger::EdgeFalling)
                    }
                };
                GpioInterrupt {
                    controller: fch::aml::GPIO_PATH,
                    pin: pin.into(),
                    trigger,
                    sharing: GpioIntSharing::Exclusive,
                }
            });
            body.extend(
                I2cDevice {
                    name: &format!("D{:02X}{n:X}", device.address),
                    ids: device.ids,
                    uid: n as u32,
                    bus: &path,
                    address: device.address.into(),
                    speed_hz,
                    interrupt,
                    hid_descriptor: device.hid_descriptor_register,
                }
                .dsdt_aml()?,
            );
        }
        aml.extend(fch::aml::i2c(
            &fch_i2c_name(index),
            index,
            base as u32,
            irq(source)?,
            &body,
        )?);
    }
    Ok(aml)
}

/// The same fixed-address host inventory is consumed by ACPI and CrabEFI.
/// Its IRQ is level-low, unlike the generic device's level-high default.
/// Losing this inventory when fixing AML would also lose UEFI eMMC boot.
pub fn emmc(routes: &Routes) -> Result<fstart_core::acpi::AcpiGenericDevice, AmlError> {
    use fstart_core::acpi::{AcpiGenericDevice, AcpiInterruptFlags, AcpiResource};
    Ok(AcpiGenericDevice {
        name: fstart_core::hstr("MMC0"),
        hid: fstart_core::hstr("AMDI0040"),
        resources: [AcpiResource::Mmio {
            base: 0xfedd_5000,
            size: 0x1000,
        }]
        .into_iter()
        .collect(),
        gsiv: Some(
            routes
                .irq(fstart_driver_amd::fch::irq::EMMC)
                .ok_or(AmlError::InvalidPath)?
                .into(),
        ),
        interrupt_flags: AcpiInterruptFlags {
            active_low: true,
            ..Default::default()
        },
    })
}

/// The eMMC controller's IOMMU requester: not a PCI function, it gets the
/// reference's synthetic ID 00:13.1 and passes the legacy interrupts.
pub fn emmc_requester() -> fstart_acpi::ivrs::DeviceEntry {
    use fstart_acpi::ivrs::{AcpiUid, DeviceEntry, Dte};
    DeviceEntry::AcpiHid {
        device: fstart_pci::bdf(0, 0x13, 1),
        hid: *b"AMDI0040",
        dte: (Dte::INIT_PASS::SET
            + Dte::EXT_INT_PASS::SET
            + Dte::NMI_PASS::SET
            + Dte::SYS_MGT::Translate
            + Dte::LINT0_PASS::SET
            + Dte::LINT1_PASS::SET)
            .value,
        uid: AcpiUid::None,
    }
}

fn emmc_card() -> Result<Vec<u8>, AmlError> {
    use fstart_acpi::aml_linker::scope_vec;
    use fstart_acpi_macros::acpi_dsl;
    let body = acpi_dsl! {
        Device("CARD") {
            Name("_ADR", 8u32);
            Method("_RMV", 0, NotSerialized) { Return(0u32); }
        }
    };
    scope_vec("\\_SB.MMC0", &Vec::<u8>::from(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes() -> Routes {
        Routes::new([0], [2, 3]).unwrap()
    }

    #[test]
    fn the_console_uart_is_described_on_its_own_irq() {
        let aml = devices(0, &[], &routes(), false).unwrap();
        assert!(aml.windows(4).any(|w| w == b"FUR0"));
        assert!(aml.windows(8).any(|w| w == b"AMDI0020"));
        // Extended Interrupt: consumer, edge, active-high, exclusive, IRQ 4.
        assert!(aml.windows(9).any(|w| w == [0x89, 6, 0, 3, 1, 4, 0, 0, 0]));
    }

    #[test]
    fn emmc_has_the_routed_level_low_irq_and_a_nonremovable_card() {
        let device = emmc(&routes()).unwrap();
        let mut aml = fstart_acpi::devices::GenericAcpi {
            name: device.name.as_str(),
            hid: device.hid.as_str(),
            resources: &device.resources,
            gsiv: device.gsiv,
            interrupt_flags: device.interrupt_flags,
        }
        .dsdt_aml();
        aml.extend(emmc_card().unwrap());
        // Extended Interrupt: consumer, level, active-low, exclusive, GSI 5.
        assert!(aml.windows(9).any(|w| w == [0x89, 6, 0, 5, 1, 5, 0, 0, 0]));
        assert!(aml.windows(8).any(|w| w == b"AMDI0040"));
        assert!(aml.windows(4).any(|w| w == b"CARD"));
        assert!(aml.windows(4).any(|w| w == b"_RMV"));
    }

    #[test]
    fn emmc_requester_is_the_references() {
        assert_eq!(
            emmc_requester(),
            fstart_acpi::ivrs::DeviceEntry::AcpiHid {
                device: 0x0099,
                hid: *b"AMDI0040",
                dte: 0xf7,
                uid: fstart_acpi::ivrs::AcpiUid::None,
            }
        );
    }

    #[test]
    fn disabled_emmc_is_not_described() {
        let disabled = devices(0, &[], &routes(), false).unwrap();
        let enabled = devices(0, &[], &routes(), true).unwrap();
        assert!(!disabled.windows(4).any(|w| w == b"MMC0"));
        assert!(enabled.windows(4).any(|w| w == b"MMC0"));
    }
}
