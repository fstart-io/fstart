// SPDX-License-Identifier: MIT OR Apache-2.0
//! The USB controllers behind the internal bridges and their wake
//! targets, selected together from Tacoma policy and the root ports that
//! PCI actually discovered.
extern crate alloc;
use super::d3cold_power_resource;
use crate::acpi::{dsdt, prt::Bridge};
use crate::phoenix::ECAM;
use alloc::{vec, vec::Vec};
use fstart_acpi::{
    AcpiPath, Aml, AmlError, acpi_dsl,
    aml::Path,
    aml_linker::{device_vec, scope_vec},
    dsd::{self, Property, Section, Uuid, Value},
    gpe,
};
use fstart_driver_amd::dxio::phx::pcie::USB4_LC_STATE0;
use fstart_driver_amd::fch::tacoma::{
    late::{XHCI_USB3_WAKE_GPE, XHCI_USB4_WAKE_GPE},
    usb::Policy,
};

/// Deepest sleep state from which Phoenix USB/USB4 endpoints can wake (S4).
const WAKE_STATE: u8 = 4;

/// The host interfaces of the two USB4 routers.
const NHI: [AcpiPath; 2] = {
    let port = AcpiPath::SB.child("PCI0").child("RP83");
    [port.child("NHI0"), port.child("NHI1")]
};
/// [`NHI`] as the wake targets and the PEP's constraints name them.
const NHI_PATHS: [&str; 2] = [NHI[0].as_str(), NHI[1].as_str()];

/// What ties a USB3 port or a PCIe tunnel to the USB4 port it shares a
/// connector with: the router's host interface and the port's number.
#[inline]
fn usb4_port(nhi: AcpiPath, port: u8) -> [Property<'static>; 2] {
    [
        Property {
            key: "usb4-host-interface",
            value: Value::Reference(nhi),
        },
        Property {
            key: "usb4-port-number",
            value: Value::Integer(port.into()),
        },
    ]
}

fn usb4_port_dsd(nhi: AcpiPath, port: u8) -> Result<Vec<u8>, AmlError> {
    dsd::aml(&[Section {
        uuid: Uuid::DEVICE_PROPERTIES,
        properties: &usb4_port(nhi, port),
    }])
}

#[inline]
fn usb4_root_port_dsd(nhi: AcpiPath, port: u8, ext_uid: u8) -> Result<Vec<u8>, AmlError> {
    /// Hot plug is supported while the port is in D3.
    const HOTPLUG_IN_D3: Uuid = Uuid::new("6211e2c0-58a3-4af3-90e1-927a4e0c55a4");
    /// The port faces a connector the user reaches.
    const EXTERNAL_PORT: Uuid = Uuid::new("efcc06cc-73ac-4bc3-bff0-76143807c389");
    dsd::aml(&[
        Section {
            uuid: HOTPLUG_IN_D3,
            properties: &[Property {
                key: "HotPlugSupportInD3",
                value: Value::Integer(1),
            }],
        },
        Section {
            uuid: EXTERNAL_PORT,
            properties: &[
                Property {
                    key: "ExternalFacingPort",
                    value: Value::Integer(1),
                },
                Property {
                    key: "UID",
                    value: Value::Integer(ext_uid.into()),
                },
            ],
        },
        Section {
            uuid: Uuid::DEVICE_PROPERTIES,
            properties: &usb4_port(nhi, port),
        },
    ])
}

#[inline]
fn usb4_nhi_device(
    dev_name: &str,
    adr: u32,
    reset_arg: u32,
    ps3_arg: u32,
    tunnel: Option<(u8, u32)>,
) -> Result<Vec<u8>, AmlError> {
    let mut body = [
        dsdt::name("_ADR", &adr),
        fstart_acpi::gpe::prw(XHCI_USB4_WAKE_GPE, WAKE_STATE),
        dsdt::name("_S0W", &4u32),
    ]
    .concat();
    let rst_call = fstart_acpi::aml::MethodCall::new(
        Path::new("\\_SB_.ALIB"),
        alloc::vec![&0x15u32, &reset_arg],
    );
    fstart_acpi::aml::Method::new("_RST".into(), 0, true, alloc::vec![&rst_call])
        .to_aml_bytes(&mut body);
    let alib_d3 = fstart_acpi::aml::MethodCall::new(
        Path::new("\\_SB_.ALIB"),
        alloc::vec![&0x14u32, &ps3_arg],
    );
    fstart_acpi::aml::Method::new("D3CB".into(), 0, false, alloc::vec![&alib_d3])
        .to_aml_bytes(&mut body);
    if let Some((device, lc_smn)) = tunnel {
        let address = fstart_pci::PciAddress::new(0, 0, device, 1);
        let trpc_base = ECAM + fstart_pci::ecam::function_offset(address) as u64 + 0x54;
        let rp_dev = u32::from(device);
        let pto_call =
            fstart_acpi::aml::MethodCall::new(Path::new("\\_SB_.PTO_"), vec![&rp_dev, &lc_smn]);
        fstart_acpi::aml::Method::new("PTOC".into(), 0, false, vec![&pto_call])
            .to_aml_bytes(&mut body);
        acpi_dsl! {
            OperationRegion("TRPC", SystemMemory, #{dword trpc_base}, 0x20u32);
            Field("TRPC", WordAcc, NoLock, Preserve) {
                PMCS, 16,
            }
            Field("TRPC", ByteAcc, NoLock, Preserve) {
                Offset(0x1e),
                SLTS, 8,
            }
            Method("_PS0", 0, Serialized) {}
            Method("_PS3", 0, Serialized) {
                If ((SLTS & 0xc0u8) == 0x40u8) {
                    Local0 = PMCS;
                    If ((Local0 & 0x03u16) == 0u16) {
                        PMCS = (Local0 | 0x03u16) & 0x7fffu16;
                    }
                    PTOC();
                }
                D3CB();
            }
        }
        .emit(&mut body)?;
    } else {
        body.extend_from_slice(&acpi_dsl! {
            Method("_PS0", 0, Serialized) {}
            Method("_PS3", 0, Serialized) { D3CB(); }
        });
    }
    body.extend(d3cold_power_resource()?);
    device_vec(dev_name, &body)
}

#[inline]
fn usb4_xhci_device(
    dev_name: &str,
    adr: u32,
    nhi: Option<AcpiPath>,
    port: u8,
) -> Result<Vec<u8>, AmlError> {
    let mut ss = dsdt::name("_ADR", &2u32);
    if let Some(nhi) = nhi {
        ss.extend(usb4_port_dsd(nhi, port)?);
    }
    let prt2 = device_vec("PRT2", &ss)?;
    let rhub = device_vec("RHUB", &[dsdt::name("_ADR", &0u32), prt2].concat())?;
    device_vec(
        dev_name,
        &[
            dsdt::name("_ADR", &adr),
            dsdt::name("_S0W", &4u8),
            fstart_acpi::gpe::prw(XHCI_USB4_WAKE_GPE, WAKE_STATE),
            d3cold_power_resource()?,
            rhub,
        ]
        .concat(),
    )
}

/// The xHCIs `usb` has behind the internal bridge 8.1, XHC0 and XHC1
/// (functions 3 and 4), for the bridge's scope. Each is added to the
/// `targets` of its wake event ([`XHCI_USB3_WAKE_GPE`]) and to the PEP's
/// `constraints`.
#[inline]
pub(super) fn xhci(
    usb: &Policy,
    targets: &mut Vec<&'static str>,
    constraints: &mut Vec<&'static str>,
) -> Result<Vec<u8>, AmlError> {
    let mut body = Vec::new();
    for (i, (name, path)) in [
        ("XHC0", "\\_SB_.PCI0.RP81.XHC0"),
        ("XHC1", "\\_SB_.PCI0.RP81.XHC1"),
    ]
    .into_iter()
    .enumerate()
    {
        if ![usb.xhci0.is_some(), usb.xhci1.is_some()][i] {
            continue;
        }
        targets.push(path);
        constraints.push(path);
        body.extend(device_vec(
            name,
            &[
                dsdt::name("_ADR", &(i as u32 + 3)),
                dsdt::name("_S0W", &4u8),
                gpe::prw(XHCI_USB3_WAKE_GPE, WAKE_STATE),
                d3cold_power_resource()?,
            ]
            .concat(),
        )?);
    }
    Ok(body)
}

/// What `usb` has behind the internal bridge 8.3: the xHCI of each USB4
/// port (XHC3, XHC4) and, with its router, its host interface (NHI0, NHI1)
/// and its PCIe tunnel bridge (3.1, 4.1) if `bridges` has it; then the
/// handler of their wake event ([`XHCI_USB4_WAKE_GPE`]). Each device is
/// added to the PEP's `constraints`.
#[inline]
pub(super) fn usb4(
    usb: &Policy,
    bridges: &[Bridge],
    constraints: &mut Vec<&'static str>,
) -> Result<Vec<u8>, AmlError> {
    let present = |d, f| bridges.iter().any(|b| (b.device, b.function) == (d, f));
    let mut out = Vec::new();
    let mut targets = vec!["\\_SB_.PCI0.RP83"];
    let mut body = Vec::new();
    let mut tunnels = Vec::new();
    for (i, usb4) in usb.usb4.iter().enumerate() {
        let Some(usb4) = usb4 else { continue };
        let id = i as u8;
        let nhi = NHI[i];
        let path = ["\\_SB_.PCI0.RP83.XHC3", "\\_SB_.PCI0.RP83.XHC4"][i];
        targets.push(path);
        constraints.push(path);
        body.extend(usb4_xhci_device(
            ["XHC3", "XHC4"][i],
            3 + i as u32,
            usb4.router().is_some().then_some(nhi),
            id + 1,
        )?);
        if usb4.router().is_none() {
            continue;
        }
        targets.push(NHI_PATHS[i]);
        constraints.push(NHI_PATHS[i]);
        let tunnel = present(3 + id, 1);
        body.extend(usb4_nhi_device(
            ["NHI0", "NHI1"][i],
            5 + i as u32,
            i as u32,
            i as u32 + 1,
            tunnel.then_some((3 + id, USB4_LC_STATE0[i].address())),
        )?);
        if tunnel {
            let path = ["\\_SB_.PCI0.RP31", "\\_SB_.PCI0.RP41"][i];
            targets.push(path);
            tunnels.extend(scope_vec(
                path,
                &[
                    dsdt::name("_S0W", &4u8),
                    gpe::prw(XHCI_USB4_WAKE_GPE, WAKE_STATE),
                    d3cold_power_resource()?,
                    usb4_root_port_dsd(nhi, id + 1, id)?,
                ]
                .concat(),
            )?);
        }
    }
    if !body.is_empty() {
        out.extend(scope_vec(targets[0], &body)?);
        out.extend(tunnels);
        out.extend(gpe::notify_wake(XHCI_USB4_WAKE_GPE, false, &targets));
    }
    Ok(out)
}
