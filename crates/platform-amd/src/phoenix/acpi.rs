// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's ACPI: what its tables differ in ([`soc`]) and its `\_SB`
//! devices ([`sb_aml`]): the FCH controllers fstart left running with the
//! board's I2C devices, and the power engine plug-in (`PEP`) of a board
//! that sleeps in S0.
//!
//! What the machine is to the OS's power management and how it sleeps
//! are the board's ([`Config::pm_profile`], [`Sleep`]). No board has S3:
//! the flow has no resume path for it. With [`Sleep::S0Idle`] the FADT
//! has LOW_POWER_S0_IDLE; the OS finds the LPS0 device (`PNP0D80`) and
//! calls its `_DSM`, and a driver that binds the same device by
//! `AMDI0009` puts the SoC into S0i3. The GPIO controller (`AMDI0030`) is
//! always visible: the vendor's DSDT hides it from OSes that don't claim
//! a Windows `_OSI`, but the I2C HID interrupts and the wake pins need it.
extern crate alloc;

use super::{Config, I2c, Sleep};
use crate::acpi::prt::Bridge;
use crate::acpi::{S5_SLEEP_TYPE, SocAcpi};
use alloc::{format, vec::Vec};
use fstart_acpi::{
    AmlError,
    fadt::Flags,
    platform::{ResetReg, X86Fadt, x86::IAPC_LEGACY_DEVICES},
};
use fstart_driver_amd::dxio::phx::Port;
use fstart_driver_amd::fch::aml::{self as fch_aml, FchAcpi};

/// The die's own internal bridges, 8.1 and 8.3.
const INTERNAL_BRIDGES: [(u8, u8); 2] = [(8, 1), (8, 3)];

/// The root bus's bridges for a host baseline, which has no IOHC to read
/// them from: those of `fitted`, the ports of the lane plan `plan` with a
/// device on the unit the baseline describes, then the die's own: the
/// PCIe tunnel bridge (3.1, 4.1) of each USB4 port whose router `config`
/// has, and the internal ones. A bridge's route here is a placeholder,
/// its place in the plan as the interrupt group; the stage's `_PRT` has
/// what the IOHC holds.
pub fn baseline_bridges(config: &Config, plan: &[Port], fitted: &[Port]) -> Vec<Bridge> {
    use fstart_driver_amd::dxio::phx::pcie::USB4_BRIDGES;
    let ports = plan
        .iter()
        .map(|port| ((port.device, port.function), fitted.contains(port)));
    let tunnels = (USB4_BRIDGES.into_iter().zip(config.fch.usb.usb4)).map(|(devfn, usb4)| {
        let router = usb4.is_some_and(|usb4| usb4.router.is_some());
        (fstart_pci::devfn_parts(devfn), router)
    });
    let internal = INTERNAL_BRIDGES.into_iter().map(|at| (at, true));
    ports
        .chain(tunnels)
        .chain(internal)
        .enumerate()
        .filter(|&(_, (_, present))| present)
        .map(|(group, ((device, function), _))| Bridge {
            device,
            function,
            internal: device == 8,
            route: fstart_driver_amd::nbio::ioapic::Route {
                group: group as u8,
                swizzle: 0,
                map: 0,
            },
        })
        .collect()
}

/// FCH INTA-D of the root bus's functions, GSI 16-19, as in the vendor's
/// `_PRT`: what the FCH's routing is programmed with and `_PRT` states.
pub(super) const FCH_INTX_GSI: [u8; 4] = [16, 17, 18, 19];

/// The tables of Phoenix on a board. The bridges and their INTx routes
/// are read back at ready to boot (`late::ready_to_boot`) and given to the
/// root bridge; a host baseline takes the board's
/// (`crate::board::Board::acpi_bridges`).
pub fn soc(config: &Config) -> SocAcpi {
    let usb = &config.fch.usb;
    let s0_idle = matches!(config.sleep, Sleep::S0Idle { .. });
    SocAcpi {
        ports: config.fch.acpi.ports,
        fadt: X86Fadt {
            pm_profile: config.pm_profile,
            // No 8042: neither board has one; a board with one adds it
            // (`acpi::Board::i8042`).
            iapc_boot_arch: IAPC_LEGACY_DEVICES,
            flags: Flags::Wbinvd as u32
                | Flags::ProcC1 as u32
                | Flags::SlpButton as u32
                | Flags::RtcS4 as u32
                | Flags::TmrValExt as u32
                | Flags::PciExpWak as u32,
            low_power_s0: s0_idle,
            reset_reg: Some(ResetReg::CF9),
            // The vendor's FACP; C-states come from `_CST`.
            p_lvl2_lat: 101,
            p_lvl3_lat: 1001,
            duty_offset: 0,
            duty_width: 0,
            pm2_cnt_offset: None,
            pm1_evt_word_access: false,
            gpe0_byte_access: false,
        },
        bridges: &[],
        fch_intx_gsi: Some(FCH_INTX_GSI),
        root_complex_pin: None,
        rcec: None,
        // Without a USB4 router's host interface or xHCI, only the USB3
        // controllers' bridge wakes.
        wake: Some(crate::acpi::Wake {
            gpe: 31,
            bridges: if usb.usb4.iter().any(Option::is_some) {
                &[(8, 1), (8, 3)]
            } else {
                &[(8, 1)]
            },
        }),
        xhci: None,
        // S4 and S5 go through the SMU (`fch::sx::Version::Tacoma`).
        sleep_states: &[(0, 0), (4, 4), (5, S5_SLEEP_TYPE)],
        socket_distance: 10,
    }
}

/// `\_SB._OSC` of a board with a USB4 router whose host interface the OS
/// has: its connection manager runs the routers, with every tunnel it asks
/// for and links to another host. `None` without one, for the method
/// every platform has.
pub fn sb_osc(config: &Config) -> Option<Vec<u8>> {
    use fstart_acpi::osc::Usb4Control;
    let routers = &config.fch.usb.usb4;
    (routers.iter().flatten())
        .any(|usb4| usb4.router.is_some())
        .then(|| {
            fstart_acpi::osc::platform_osc_with_usb4(
                Usb4Control::USB_TUNNELING::SET
                    + Usb4Control::DISPLAYPORT_TUNNELING::SET
                    + Usb4Control::PCIE_TUNNELING::SET
                    + Usb4Control::INTER_DOMAIN::SET,
            )
        })
}

/// `\_SB` devices of the SoC: the FCH's UARTs and GPIO controller as `fch`
/// read them back, the I2C controllers the board describes
/// ([`I2c::Described`]) that it found running, with the devices on them,
/// AOAC `_PS0`/`_PS3` power methods, `\_SB.ALIB`, GPE `_L19`/`_L1A` wake
/// handlers, and the PEP of a board that sleeps in S0.
pub fn sb_aml(fch: &FchAcpi, config: &Config) -> Result<Vec<u8>, AmlError> {
    use fstart_acpi::aml_linker::scope_vec;

    use crate::acpi::i2c::{Controller, powered_controller_aml};
    use fstart_driver_amd::fch::tacoma::UARTS;
    use fstart_driver_amd::fch::tacoma::aoac;
    // The names of I2C0..3 in `\_SB`, as the vendor's tables have them.
    const I2C_NAMES: [&str; 4] = ["I2CA", "I2CB", "I2CC", "I2CD"];

    let mut aml = FchAcpi {
        i2c: Default::default(),
        ..fch.clone()
    }
    .sb_aml()?;
    for u in &fch.uarts {
        if let Some(uart) = UARTS.get(usize::from(u.index)) {
            let name = format!("FUR{}", u.index);
            aml.extend(scope_vec(&name, &fch_aml::aoac_power(uart.aoac))?);
        }
    }
    // The controllers the board describes, not every one that runs: the
    // FCH's own nodes for them are left out above.
    let described =
        (0u8..)
            .zip(config.fch.i2c.iter().flatten())
            .filter_map(|(index, controller)| match controller {
                I2c::Described(bus) => Some((index, bus)),
                I2c::Off | I2c::Powered => None,
            });
    for (index, bus) in described {
        let Some(running) = fch.i2c.iter().find(|c| c.index == index) else {
            fstart_log::error!(
                "phoenix: I2C{} is not running, its devices are not described",
                index
            );
            continue;
        };
        let slot = usize::from(index);
        let (Some(&name), Some(&base), Some(&aoac)) = (
            I2C_NAMES.get(slot),
            fstart_driver_amd::fch::tacoma::I2C.get(slot),
            aoac::I2C.get(slot),
        ) else {
            return Err(AmlError::InvalidOperand);
        };
        let controller = Controller {
            name,
            index,
            base: base as u32,
            irq: running.irq,
        };
        aml.extend(powered_controller_aml(
            controller,
            &fch_aml::aoac_power(aoac),
            bus,
        )?);
    }
    Ok(aml)
}
