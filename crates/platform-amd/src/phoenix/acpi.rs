// SPDX-License-Identifier: MIT OR Apache-2.0
//! Phoenix's ACPI: what its tables differ in ([`ACPI`]) and its `\_SB`
//! devices ([`sb_aml`]): the FCH controllers fstart left running with the
//! board's I2C devices, and the power engine plug-in (`PEP`) s2idle needs.
//!
//! Phoenix laptops sleep in s2idle only (Modern Standby): the FADT has
//! LOW_POWER_S0_IDLE and there is no `\_S3`. The OS finds the LPS0
//! device (`PNP0D80`) and calls its `_DSM`; Linux's `amd_pmc` binds the
//! same device by `AMDI0009` and puts the SoC into S0i3 itself. The GPIO
//! controller (`AMDI0030`) is always visible: the vendor's DSDT hides it
//! from OSes that don't claim a Windows `_OSI`, but Linux needs it for the
//! I2C HID interrupts and its wake pins.
extern crate alloc;

use super::I2cBus;
use crate::acpi::{S5_SLEEP_TYPE, SocAcpi};
use alloc::{format, vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{If, Method, MethodCall, Path},
    aml_linker::device_vec,
    devices::i2c::{GpioInterrupt, I2cDevice},
    ext::cond_ref_of::CondRefOf,
    fadt::{Flags, PmProfile},
    platform::{ResetReg, X86Fadt, x86::IAPC_LEGACY_DEVICES},
};
use fstart_driver_amd::fch::aml::{self as fch_aml, FchAcpi};

/// The tables of Phoenix. The INTx routes of the bridges are read back at
/// ready to boot (`late::ready_to_boot`) and given to the root bridge; the
/// FCH's root-bus functions interrupt on FCH INTA-D, GSI 16-19, as in the
/// vendor's `_PRT`.
pub const ACPI: SocAcpi = SocAcpi {
    ports: super::late::ACPI_PORTS,
    fadt: X86Fadt {
        pm_profile: PmProfile::Mobile,
        // No 8042: the lotus keyboard and touchpad are USB and I2C; a
        // board with one adds it (`acpi::Board::i8042`).
        iapc_boot_arch: IAPC_LEGACY_DEVICES,
        flags: Flags::Wbinvd as u32
            | Flags::ProcC1 as u32
            | Flags::SlpButton as u32
            | Flags::RtcS4 as u32
            | Flags::TmrValExt as u32
            | Flags::PciExpWak as u32
            | Flags::UsePlatformClock as u32,
        low_power_s0: true,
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
    fch_intx_gsi: Some([16, 17, 18, 19]),
    root_complex_pin: None,
    rcec: None,
    wake: None,
    xhci: None,
    // s2idle; S4 and S5 go through the SMU (`fch::sx::Version::Tacoma`).
    sleep_states: &[(0, 0), (4, 4), (5, S5_SLEEP_TYPE)],
    socket_distance: 10,
};

/// The Microsoft LPS0 functions the PEP implements: enumerate, display
/// off/on, entry/exit and Modern Standby entry/exit (the vendor's 0x1F9).
const LPS0_MICROSOFT: u16 = 0x1f9;

/// `\_SB` devices of the SoC: the FCH's UARTs and GPIO controller as `fch`
/// read them back, the I2C controllers of `i2c` it found running with the
/// devices on them, and the PEP.
pub fn sb_aml(fch: &FchAcpi, i2c: &[I2cBus]) -> Result<Vec<u8>, AmlError> {
    let mut aml = FchAcpi {
        i2c: Default::default(),
        ..fch.clone()
    }
    .sb_aml()?;
    for bus in i2c {
        let Some(controller) = fch.i2c.iter().find(|c| c.index == bus.controller) else {
            fstart_log::error!(
                "phoenix: I2C{} is not running, its devices are not described",
                bus.controller
            );
            continue;
        };
        let base = *fstart_driver_amd::fch::tacoma::I2C
            .get(usize::from(bus.controller))
            .ok_or(AmlError::InvalidOperand)?;
        let name = format!("I2C{}", char::from(b'A' + bus.controller));
        let path = format!("\\_SB.{name}");
        let mut body = Vec::new();
        for (uid, device) in bus.devices.iter().enumerate() {
            body.extend(
                I2cDevice {
                    name: device.name,
                    ids: device.ids,
                    uid: uid as u32,
                    bus: &path,
                    address: device.address,
                    speed_hz: device.speed_hz,
                    interrupt: device.interrupt.map(|(pin, active_low)| GpioInterrupt {
                        controller: fch_aml::GPIO_PATH,
                        pin,
                        edge: false,
                        active_low,
                    }),
                    hid_descriptor: device.hid_descriptor,
                }
                .dsdt_aml()?,
            );
        }
        aml.extend(fch_aml::i2c(
            &name,
            bus.controller,
            base as u32,
            controller.irq,
            &body,
        )?);
    }
    aml.extend(pep()?);
    Ok(aml)
}

/// The power engine plug-in `\_SB.PEP` (`AMDI0009`, `PNP0D80`), the
/// vendor's `UPEP` as far as an OS uses it: the AMD `_DSM` with one
/// disabled device constraint (Windows wants at least one; coreboot's
/// `upep.asl`), the Microsoft one with Modern Standby entry and exit
/// calling the board's `\_SB.MS0X(1)` and `\_SB.MS0X(0)` if it has one.
fn pep() -> Result<Vec<u8>, AmlError> {
    let hook = Path::new("\\_SB_.MS0X");
    let present = CondRefOf::new(&hook, &fstart_acpi::NullTarget);
    let mut body = Vec::new();
    for (name, argument) in [("MSEN", 1u8), ("MSEX", 0u8)] {
        let call = MethodCall::new(Path::new("\\_SB_.MS0X"), vec![&argument]);
        let guarded = If::new(&present, vec![&call]);
        Method::new(name.into(), 0, true, vec![&guarded]).to_aml_bytes(&mut body);
    }
    let [low, high] = LPS0_MICROSOFT.to_le_bytes().map(u64::from);
    acpi_dsl! {
        Name("_HID", "AMDI0009");
        Name("_CID", EisaId("PNP0D80"));
        Name("_UID", 1u8);
        Method("_STA", 0, NotSerialized) { Return(0x0Fu8); }
        Name("DEVL", Package(0u8, 1u8, Package(Package(0u8, "\\DUMY", 0u8, 0u8))));
        Method("_DSM", 4, Serialized) {
            If (Arg0 == ToUUID("e3f32452-febc-43ce-9039-932122d37721")) {
                If (Arg2 == 0u8) { Return(Buffer(0x03u8)); }
                If (Arg2 == 1u8) { Return(DEVL); }
                Return(Buffer(0x00u8));
            }
            If (Arg0 == ToUUID("11e00d56-ce64-47ce-837b-1f898f9aa461")) {
                If (Arg2 == 0u8) { Return(Buffer(#{byte low}, #{byte high})); }
                If (Arg2 == 7u8) { MSEN(); }
                If (Arg2 == 8u8) { MSEX(); }
                Return(Buffer(0x00u8));
            }
            Return(Buffer(0x00u8));
        }
    }
    .emit(&mut body)?;
    device_vec("PEP", &body)
}
