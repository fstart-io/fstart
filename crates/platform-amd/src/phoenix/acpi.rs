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

pub mod storage;
mod usb;
use super::{Config, I2c, Sleep};
use crate::acpi::prt::Bridge;
use crate::acpi::{S5_SLEEP_TYPE, SocAcpi, dsdt};
use alloc::{format, vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{Method, MethodCall, Name, Package, PackageBuilder, Path},
    aml_linker::device_vec,
    fadt::Flags,
    platform::{ResetReg, X86Fadt, x86::IAPC_LEGACY_DEVICES},
};
use fstart_driver_amd::dxio::phx::{Engine, Port};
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
        let router = usb4.is_some_and(|usb4| usb4.router().is_some());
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
        .any(|usb4| usb4.router().is_some())
        .then(|| {
            fstart_acpi::osc::platform_osc_with_usb4(
                Usb4Control::USB_TUNNELING::SET
                    + Usb4Control::DISPLAYPORT_TUNNELING::SET
                    + Usb4Control::PCIE_TUNNELING::SET
                    + Usb4Control::INTER_DOMAIN::SET,
            )
        })
}

/// The Microsoft LPS0 functions the PEP implements: enumerate, display
/// off/on, entry/exit and Modern Standby entry/exit (the vendor's 0x1F9).
const LPS0_MICROSOFT: u16 = 0x1f9;

/// A wired port can only be referenced if the IOHC exposed its bridge.
pub fn routed(bridges: &[Bridge], port: Port) -> bool {
    bridges
        .iter()
        .any(|b| (b.device, b.function) == (port.device, port.function))
}

/// The same bridge name the root bus uses in its DSDT.
#[inline]
pub fn port_path(port: Port) -> Result<alloc::string::String, AmlError> {
    let name = crate::acpi::dsdt::bridge_name(port.device, port.function);
    let name = core::str::from_utf8(&name).map_err(|_| AmlError::InvalidPath)?;
    Ok(format!("\\_SB_.PCI0.{name}"))
}

/// Host ACPI describes the same package-to-PHY mapping as link training.
pub fn baseline_aml(
    fch: &FchAcpi,
    config: &Config,
    bridges: &[Bridge],
    ports: &[Port],
) -> Result<Vec<u8>, AmlError> {
    // The ports' PHY lanes: the same with or without a USB4 tunnel.
    let plan = fstart_driver_amd::dxio::phx::Plan::new(ports, [false; 2])
        .map_err(|_| AmlError::InvalidOperand)?;
    sb_aml(fch, config, bridges, plan.engines().iter().copied())
}

/// `\_SB` devices of the SoC: the FCH's UARTs and GPIO controller as `fch`
/// read them back, the I2C controllers the board describes
/// ([`I2c::Described`]) that it found running, with the devices on them,
/// AOAC `_PS0`/`_PS3` power methods, `\_SB.ALIB`, GPE `_L19`/`_L1A` wake
/// handlers, and the PEP of a board that sleeps in S0.
pub(super) fn sb_aml(
    fch: &FchAcpi,
    config: &Config,
    bridges: &[Bridge],
    engines: impl IntoIterator<Item = Engine>,
) -> Result<Vec<u8>, AmlError> {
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
    // ALIB takes a root port devfn, but MPIO 0x24 takes the lowest PHY lane.
    // Include only ports the IOHC still exposes after training.
    let mut lanes = vec![u8::MAX];
    for engine in engines {
        if routed(bridges, engine.port) {
            let index = usize::from(engine.devfn());
            if index >= lanes.len() {
                lanes.resize(index + 1, u8::MAX);
            }
            lanes[index] = engine.first();
        }
    }
    Name::new("LNUM".into(), &fstart_acpi::aml::BufferData::new(lanes)).to_aml_bytes(&mut aml);
    aml.extend(alib()?);
    let mut constraints = Vec::new();
    let present = |d, f| bridges.iter().any(|b| (b.device, b.function) == (d, f));
    if present(8, 1) {
        aml.extend(gpu_bridge(&config.fch.usb, &mut constraints)?);
    }
    if present(8, 3) {
        aml.extend(usb::usb4(&config.fch.usb, bridges, &mut constraints)?);
    }
    if let Sleep::S0Idle { standby_hook } = config.sleep {
        aml.extend(pep(standby_hook.as_str(), &constraints)?);
        // The root bus waits for the PEP.
        let mut target = PackageBuilder::new();
        target.add_element(&Path::new("\\_SB_.PEP_"));
        let mut dependency = Vec::new();
        Name::new("_DEP".into(), &target).to_aml_bytes(&mut dependency);
        aml.extend(scope_vec("\\_SB_.PCI0", &dependency)?);
    }
    Ok(aml)
}

/// The GPU: function 0 behind the internal bridge 8.1.
pub const GPU: &str = "\\_SB_.PCI0.RP81.VGA_";

/// What is behind the internal bridge 8.1: the GPU, its HD Audio function
/// and the xHCIs `usb` has there, with the handler of the xHCIs' wake
/// event. The GPU and the xHCIs are added to the PEP's `constraints`.
#[inline]
fn gpu_bridge(
    usb: &fstart_driver_amd::fch::tacoma::usb::Policy,
    constraints: &mut Vec<&'static str>,
) -> Result<Vec<u8>, AmlError> {
    use fstart_acpi::{aml_linker::scope_vec, gpe};
    use fstart_driver_amd::fch::tacoma::late::XHCI_USB3_WAKE_GPE;
    const BRIDGE: &str = "\\_SB_.PCI0.RP81";
    constraints.push(GPU);
    let mut body = device_vec("VGA_", &dsdt::name("_ADR", &0u32))?;
    body.extend(device_vec(
        "HDAU",
        &[dsdt::name("_ADR", &1u32), d3cold_power_resource()?].concat(),
    )?);
    let mut targets = vec![BRIDGE];
    body.extend(usb::xhci(usb, &mut targets, constraints)?);
    let mut aml = scope_vec(BRIDGE, &body)?;
    aml.extend(gpe::notify_wake(XHCI_USB3_WAKE_GPE, false, &targets));
    Ok(aml)
}

/// Software-tracked D3cold power resource (`PWRS` + `_PR0`/`_PR3`), as the
/// vendor's tables have it, so the OS can put the die's internal
/// USB/HDA/USB4 functions and tunnel root ports in `D3cold` for S0i3.
#[inline]
fn d3cold_power_resource() -> Result<Vec<u8>, AmlError> {
    let mut body = Vec::new();
    acpi_dsl! {
        Name("PW3S", 0u8);
        PowerResource("PWRS", 0u8, 0u16) {
            Method("_STA", 0, NotSerialized) { Return(PW3S); }
            Method("_ON", 0, Serialized) {
                If (PW3S == 0u8) { PW3S = 1u8; }
            }
            Method("_OFF", 0, Serialized) {
                If (PW3S == 1u8) { PW3S = 0u8; }
            }
        }
    }
    .emit(&mut body, &[])?;
    let mut pr = PackageBuilder::new();
    pr.add_element(&Path::new("PWRS"));
    body.extend(dsdt::name("_PR0", &pr));
    body.extend(dsdt::name("_PR3", &pr));
    Ok(body)
}

/// Native Phoenix `\_SB.ALIB` over PCI `00:00.0` SMN (`0xE000_00B8`/`0xBC`):
/// - `ALIB(0x00, buf)`: capability query
/// - `ALIB(0x01, buf)`: AC/DC report (`SMU 0x11` AC / `0x12` DC)
/// - `ALIB(0x0C, buf)`: DPTC/STT parameter table (`SMU` thermal/power limits)
/// - `ALIB(0x12/0x13, devfn)`: MPIO `0x24` PCIe link hold/release
/// - `ALIB(0x14, idx)`: USB4 D3 notification (`SMU 0x61`)
/// - `ALIB(0x15, idx)`: USB4 router reset (`SMU 0x65`)
#[inline]
fn alib() -> Result<Vec<u8>, AmlError> {
    use fstart_driver_amd::{dxio::mpio::mailbox as mpio, smu::v13_0_4::MAILBOX as SMU};
    const LINK_POLICY: u32 = mpio::Control::REQUEST
        .val(mpio::msg::S0I3_LINK_POLICY as u32)
        .value;
    let smn_base = super::ECAM + u64::from(fstart_driver_amd::smn::SMN_INDEX);
    let pmet_base = (super::ECAM as u32) + 0x84;
    Ok(acpi_dsl! {
        OperationRegion("SMNR", SystemMemory, #{dword smn_base}, 0x08u32);
        Field("SMNR", DWordAcc, Lock, Preserve) {
            SMNI, 32,
            SMND, 32,
        }
        // Field Lock protects one access, not an index/data pair. Share the
        // mutex with the NVMe link controls, never across a poll or sleep.
        Mutex("SMLK", 0u8);
        Method("SMRD", 1, NotSerialized) {
            Acquire(SMLK, 0xffffu16);
            SMNI = Arg0;
            Local0 = SMND;
            Release(SMLK);
            Return(Local0);
        }
        Method("SMWR", 2, NotSerialized) {
            Acquire(SMLK, 0xffffu16);
            SMNI = Arg0;
            SMND = Arg1;
            Release(SMLK);
        }
        Method("SMRM", 3, NotSerialized) {
            Acquire(SMLK, 0xffffu16);
            SMNI = Arg0;
            SMND = (SMND & ~Arg1) | Arg2;
            Release(SMLK);
        }
        OperationRegion("PMET", SystemMemory, #{dword pmet_base}, 0x04u32);
        Field("PMET", DWordAcc, NoLock, Preserve) {
            PMTR, 32,
        }
        Method("PTO_", 2, Serialized) {
            If ((SMRD(Arg1) & 0x3fu32) == 0u32) { Return(0u32); }
            Local1 = (PMTR & 0xff00_fcffu32) | (Arg0 << 19u32) | 0x0001_0000u32;
            PMTR = Local1 | 0x0100u32;
            PMTR = Local1 | 0x0300u32;
            Local0 = 0u32;
            While ((Local0 < 2000u32) && ((PMTR & 0x0400u32) != 0x0400u32)) {
                Stall(99u8);
                Local0 = Local0 + 1u32;
            }
            Local0 = 0u32;
            While ((Local0 < 2000u32) && ((SMRD(Arg1) & 0x3fu32) != 0x1fu32)) {
                Stall(99u8);
                Local0 = Local0 + 1u32;
            }
            PMTR = Local1 | 0x0100u32;
            Return(0u32);
        }
        Method("SMU0", 2, Serialized) {
            Local0 = 0u32;
            While (Local0 < 1000u32) {
                If (SMRD(#{const dword SMU.response.address()}) != 0u32) { Break; }
                Stall(10u8);
                Local0 = Local0 + 1u32;
            }
            If (Local0 == 1000u32) { Return(0u32); }
            SMWR(#{const dword SMU.response.address()}, 0u32);
            SMWR(#{const dword SMU.argument(0).address()}, Arg1);
            SMWR(#{const dword SMU.argument(1).address()}, 0u32);
            SMWR(#{const dword SMU.argument(2).address()}, 0u32);
            SMWR(#{const dword SMU.argument(3).address()}, 0u32);
            SMWR(#{const dword SMU.argument(4).address()}, 0u32);
            SMWR(#{const dword SMU.argument(5).address()}, 0u32);
            SMWR(#{const dword SMU.message.address()}, Arg0);
            Local0 = 0u32;
            While (Local0 < 1000u32) {
                Local1 = SMRD(#{const dword SMU.response.address()});
                If (Local1 != 0u32) { Return(Local1); }
                Stall(10u8);
                Local0 = Local0 + 1u32;
            }
            Return(0u32);
        }
        Method("MPI0", 2, Serialized) {
            Local0 = 0u32;
            While (Local0 < 1000u32) {
                Local1 = SMRD(#{const dword mpio::CONTROL.address()});
                If ((Local1 & #{const dword mpio::Control::READY::SET.value}) != 0u32) { Break; }
                Stall(10u8);
                Local0 = Local0 + 1u32;
            }
            If (Local0 == 1000u32) { Return(0u32); }
            SMWR(#{const dword mpio::ARGUMENTS.address()}, Arg0);
            SMWR(#{const dword mpio::ARGUMENTS.offset(4).address()}, Arg1);
            SMWR(#{const dword mpio::ARGUMENTS.offset(8).address()}, 0u32);
            SMWR(#{const dword mpio::ARGUMENTS.offset(12).address()}, 0u32);
            SMWR(#{const dword mpio::ARGUMENTS.offset(16).address()}, 0u32);
            SMWR(#{const dword mpio::ARGUMENTS.offset(20).address()}, 0u32);
            SMWR(#{const dword mpio::CONTROL.address()}, #{const dword LINK_POLICY});
            SMWR(#{const dword mpio::DOORBELL.address()}, 0xffff_ffffu32);
            Local0 = 0u32;
            While (Local0 < 1000u32) {
                Local1 = SMRD(#{const dword mpio::CONTROL.address()});
                If ((Local1 & #{const dword mpio::Control::READY::SET.value}) != 0u32) {
                    Return(Local1 & #{const dword mpio::Control::STATUS.mask});
                }
                Stall(10u8);
                Local0 = Local0 + 1u32;
            }
            Return(0u32);
        }
        // ALIB(0x0C): SMU message by DPTC/STT parameter ID. Zero means unsupported.
        Name("DMSG", Buffer(
            /* 00 */ 0u8, 0x18u8, 0u8, 0x19u8, 0u8, 0x14u8, 0x15u8, 0x16u8,
            /* 08 */ 0x17u8, 0x1fu8, 0u8, 0x1au8, 0x1cu8, 0x1eu8, 0x1bu8, 0u8,
            /* 10 */ 0u8, 0x1du8, 0x54u8, 0x23u8, 0u8, 0u8, 0u8, 0u8,
            /* 18 */ 0u8, 0u8, 0u8, 0u8, 0u8, 0u8, 0u8, 0u8,
            /* 20 */ 0x31u8, 0x32u8, 0x33u8, 0x34u8, 0x35u8, 0x36u8, 0x37u8, 0x38u8,
            /* 28 */ 0x39u8, 0x3au8, 0x3bu8, 0x3cu8, 0x3du8, 0x3eu8, 0x4au8, 0u8,
            /* 30 */ 0u8, 0x56u8, 0x20u8
        ));
        Method("DPTC", 2, NotSerialized) {
            If (Arg0 < SizeOf(DMSG)) {
                Local0 = DeRefOf(Index(DMSG, Arg0));
                If (Local0 != 0u8) { SMU0(Local0, Arg1); }
            }
        }
        Method("ALIB", 2, Serialized) {
            If (Arg0 == 0x00u32) {
                Return(Buffer(0x08u8, 0x00u8, 0x01u8, 0x00u8, 0x0fu8, 0x00u8, 0x00u8, 0x00u8));
            }
            If (Arg0 == 0x01u32) {
                If (DeRefOf(Index(Arg1, 2u32)) == 0u8) {
                    SMU0(0x11u32, 0u32);
                } Else {
                    SMU0(0x12u32, 0u32);
                }
                Return(Buffer(0x03u8, 0x00u8, 0x00u8));
            }
            If (Arg0 == 0x0cu32) {
                Local0 = DeRefOf(Index(Arg1, 0u32)) | (DeRefOf(Index(Arg1, 1u32)) << 8u32);
                Local1 = 2u32;
                While ((Local1 + 5u32) <= Local0) {
                    Local2 = DeRefOf(Index(Arg1, Local1));
                    Local3 = DeRefOf(Index(Arg1, Local1 + 1u32))
                        | (DeRefOf(Index(Arg1, Local1 + 2u32)) << 8u32)
                        | (DeRefOf(Index(Arg1, Local1 + 3u32)) << 16u32)
                        | (DeRefOf(Index(Arg1, Local1 + 4u32)) << 24u32);
                    DPTC(Local2, Local3);
                    Local1 = Local1 + 5u32;
                }
                Return(0u32);
            }
            If ((Arg0 == 0x12u32) || (Arg0 == 0x13u32)) {
                If (Arg1 >= SizeOf(LNUM)) { Return(0u32); }
                Local0 = DeRefOf(Index(LNUM, Arg1));
                If (Local0 == 0xffu8) { Return(0u32); }
                If (Arg0 == 0x12u32) { Return(MPI0(Local0, 2u32)); }
                Return(MPI0(Local0, 1u32));
            }
            If (Arg0 == 0x14u32) {
                Return(SMU0(0x61u32, Arg1));
            }
            If (Arg0 == 0x15u32) {
                Return(SMU0(0x65u32, Arg1));
            }
            Return(0u32);
        }
    }
    .into())
}

/// The power engine plug-in `\_SB.PEP` (`AMDI0009`, `PNP0D80`), the
/// vendor's `UPEP`: the AMD `_DSM` with Phoenix internal device D3
/// constraints (`DEVL`), and the Microsoft `_DSM` with Modern Standby
/// entry and exit calling the board's `hook` with 1 and with 0.
#[inline]
fn pep(hook: &str, constraints: &[&str]) -> Result<Vec<u8>, AmlError> {
    let mut body = Vec::new();
    for (name, argument) in [("MSEN", 1u8), ("MSEX", 0u8)] {
        let call = MethodCall::new(Path::new(hook), vec![&argument]);
        Method::new(name.into(), 0, true, vec![&call]).to_aml_bytes(&mut body);
    }
    let mut list = PackageBuilder::new();
    for path in constraints {
        // DEVL carries ASL strings, not padded AML NameSegs.
        let name = path.replacen("\\_SB_.", "\\_SB.", 1);
        list.add_element(&Package::new(vec![&1u8, &name, &0u8, &3u8]));
    }
    let count = constraints.len() as u8;
    Name::new("DEVL".into(), &Package::new(vec![&0u8, &count, &list])).to_aml_bytes(&mut body);
    let [low, high] = LPS0_MICROSOFT.to_le_bytes().map(u64::from);
    acpi_dsl! {
        Name("_HID", "AMDI0009");
        Name("_CID", EisaId("PNP0D80"));
        Name("_UID", 1u8);
        Method("_STA", 0, NotSerialized) { Return(0x0Fu8); }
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
