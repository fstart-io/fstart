// SPDX-License-Identifier: MIT OR Apache-2.0
//! Internal bridge children and wake targets, selected together from
//! Tacoma policy and the root ports that PCI actually discovered.
extern crate alloc;
use crate::acpi::prt::Bridge;
use crate::phoenix::{
    ECAM,
    fch::{XHCI_USB3_WAKE_GPE, XHCI_USB4_WAKE_GPE},
};
use alloc::{vec, vec::Vec};
use fstart_acpi::{
    Aml, AmlError, acpi_dsl,
    aml::{PackageBuilder, Path},
    aml_linker::{device_vec, scope_vec},
    gpe,
};
use fstart_driver_amd::fch::tacoma::usb::Policy;

/// ACPI Device Properties UUID (`daffd814-6eba-4d8c-8a91-bc9bbf4aa301`).
const DSD_UUID: [u8; 16] = [
    0x14, 0xd8, 0xff, 0xda, 0xba, 0x6e, 0x8c, 0x4d, 0x8a, 0x91, 0xbc, 0x9b, 0xbf, 0x4a, 0xa3, 0x01,
];

/// Deepest sleep state from which Phoenix USB/USB4 endpoints can wake (S4).
const WAKE_STATE: u8 = 4;

fn aml_name(id: &str, value: &dyn Aml) -> Vec<u8> {
    let mut bytes = Vec::new();
    fstart_acpi::aml::Name::new(id.into(), value).to_aml_bytes(&mut bytes);
    bytes
}

fn usb4_port_dsd(nhi_path: &str, port: u8) -> Vec<u8> {
    let mut link = PackageBuilder::new();
    link.add_element(&"usb4-host-interface");
    link.add_element(&Path::new(nhi_path));
    let mut num = PackageBuilder::new();
    num.add_element(&"usb4-port-number");
    num.add_element(&port);
    let mut props = PackageBuilder::new();
    props.add_element(&link);
    props.add_element(&num);
    let mut dsd = PackageBuilder::new();
    dsd.add_element(&fstart_acpi::aml::BufferData::new(DSD_UUID.to_vec()));
    dsd.add_element(&props);
    aml_name("_DSD", &dsd)
}

fn usb4_root_port_dsd(nhi_path: &str, port: u8, ext_uid: u8) -> Vec<u8> {
    const HOTPLUG_D3_UUID: [u8; 16] = [
        0xc0, 0xe2, 0x11, 0x62, 0xa3, 0x58, 0xf3, 0x4a, 0x90, 0xe1, 0x92, 0x7a, 0x4e, 0x0c, 0x55,
        0xa4,
    ];
    const EXT_PORT_UUID: [u8; 16] = [
        0xcc, 0x06, 0xcc, 0xef, 0xac, 0x73, 0xc3, 0x4b, 0xbf, 0xf0, 0x76, 0x14, 0x38, 0x07, 0xc3,
        0x89,
    ];
    let mut hp = PackageBuilder::new();
    hp.add_element(&"HotPlugSupportInD3");
    hp.add_element(&1u8);
    let mut hp_props = PackageBuilder::new();
    hp_props.add_element(&hp);

    let mut ext = PackageBuilder::new();
    ext.add_element(&"ExternalFacingPort");
    ext.add_element(&1u8);
    let mut uid = PackageBuilder::new();
    uid.add_element(&"UID");
    uid.add_element(&ext_uid);
    let mut ext_props = PackageBuilder::new();
    ext_props.add_element(&ext);
    ext_props.add_element(&uid);

    let mut link = PackageBuilder::new();
    link.add_element(&"usb4-host-interface");
    link.add_element(&Path::new(nhi_path));
    let mut num = PackageBuilder::new();
    num.add_element(&"usb4-port-number");
    num.add_element(&port);
    let mut usb4_props = PackageBuilder::new();
    usb4_props.add_element(&link);
    usb4_props.add_element(&num);

    let mut dsd = PackageBuilder::new();
    dsd.add_element(&fstart_acpi::aml::BufferData::new(HOTPLUG_D3_UUID.to_vec()));
    dsd.add_element(&hp_props);
    dsd.add_element(&fstart_acpi::aml::BufferData::new(EXT_PORT_UUID.to_vec()));
    dsd.add_element(&ext_props);
    dsd.add_element(&fstart_acpi::aml::BufferData::new(DSD_UUID.to_vec()));
    dsd.add_element(&usb4_props);
    aml_name("_DSD", &dsd)
}

/// Software-tracked D3cold power resource (`PWRS` + `_PR0`/`_PR3`), matching
/// vendor `INTGPP03`/`INTGPP01` so Linux can transition Phoenix internal
/// USB/HDA/USB4 functions and tunnel root ports to `D3cold` for S0i3.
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
    body.extend(aml_name("_PR0", &pr));
    body.extend(aml_name("_PR3", &pr));
    Ok(body)
}

fn usb4_nhi_device(
    dev_name: &str,
    adr: u32,
    reset_arg: u32,
    ps3_arg: u32,
    tunnel: Option<(u8, u32)>,
) -> Result<Vec<u8>, AmlError> {
    let mut body = [
        aml_name("_ADR", &adr),
        fstart_acpi::gpe::prw(XHCI_USB4_WAKE_GPE, WAKE_STATE),
        aml_name("_S0W", &4u32),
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
            Field("TRPC", AnyAcc, NoLock, Preserve) {
                PMCS, 16,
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

fn usb4_xhci_device(
    dev_name: &str,
    adr: u32,
    nhi_path: Option<&str>,
    port: u8,
) -> Result<Vec<u8>, AmlError> {
    let mut ss = aml_name("_ADR", &2u32);
    if let Some(path) = nhi_path {
        ss.extend(usb4_port_dsd(path, port));
    }
    let prt2 = device_vec("PRT2", &ss)?;
    let rhub = device_vec("RHUB", &[aml_name("_ADR", &0u32), prt2].concat())?;
    device_vec(
        dev_name,
        &[
            aml_name("_ADR", &adr),
            aml_name("_S0W", &4u8),
            fstart_acpi::gpe::prw(XHCI_USB4_WAKE_GPE, WAKE_STATE),
            d3cold_power_resource()?,
            rhub,
        ]
        .concat(),
    )
}

pub(super) fn devices(
    usb: &Policy,
    bridges: &[Bridge],
    constraints: &mut Vec<&'static str>,
) -> Result<Vec<u8>, AmlError> {
    let present = |d, f| bridges.iter().any(|b| (b.device, b.function) == (d, f));
    let mut out = Vec::new();
    if present(8, 1) {
        constraints.push("\\_SB_.PCI0.RP81.VGA_");
        let mut body = device_vec("VGA_", &aml_name("_ADR", &0u32))?;
        body.extend(device_vec(
            "HDAU",
            &[aml_name("_ADR", &1u32), d3cold_power_resource()?].concat(),
        )?);
        let mut targets = vec!["\\_SB_.PCI0.RP81"];
        for (i, (name, path)) in [
            ("XHC0", "\\_SB_.PCI0.RP81.XHC0"),
            ("XHC1", "\\_SB_.PCI0.RP81.XHC1"),
        ]
        .into_iter()
        .enumerate()
        {
            if !usb.xhci[i] {
                continue;
            }
            targets.push(path);
            constraints.push(path);
            body.extend(device_vec(
                name,
                &[
                    aml_name("_ADR", &(i as u32 + 3)),
                    aml_name("_S0W", &4u8),
                    gpe::prw(XHCI_USB3_WAKE_GPE, WAKE_STATE),
                    d3cold_power_resource()?,
                ]
                .concat(),
            )?);
        }
        out.extend(scope_vec(targets[0], &body)?);
        out.extend(gpe::notify_wake(XHCI_USB3_WAKE_GPE, false, &targets));
    }
    if !present(8, 3) {
        return Ok(out);
    }
    let mut targets = vec!["\\_SB_.PCI0.RP83"];
    let mut body = Vec::new();
    let mut tunnels = Vec::new();
    for (i, router) in usb.usb4.iter().enumerate() {
        if !router.enable {
            continue;
        }
        let id = i as u8;
        let nhi = ["\\_SB_.PCI0.RP83.NHI0", "\\_SB_.PCI0.RP83.NHI1"][i];
        if router.xhci {
            let path = ["\\_SB_.PCI0.RP83.XHC3", "\\_SB_.PCI0.RP83.XHC4"][i];
            targets.push(path);
            constraints.push(path);
            body.extend(usb4_xhci_device(
                ["XHC3", "XHC4"][i],
                3 + i as u32,
                router.nhi().then_some(nhi),
                id + 1,
            )?);
        }
        if !router.nhi() {
            continue;
        }
        targets.push(nhi);
        constraints.push(nhi);
        let tunnel = router.pcie() && present(3 + id, 1);
        body.extend(usb4_nhi_device(
            ["NHI0", "NHI1"][i],
            5 + i as u32,
            i as u32,
            i as u32 + 1,
            tunnel.then_some((3 + id, [0x1134_0294, 0x1144_0294][i])),
        )?);
        if tunnel {
            let path = ["\\_SB_.PCI0.RP31", "\\_SB_.PCI0.RP41"][i];
            targets.push(path);
            tunnels.extend(scope_vec(
                path,
                &[
                    aml_name("_S0W", &4u8),
                    gpe::prw(XHCI_USB4_WAKE_GPE, WAKE_STATE),
                    d3cold_power_resource()?,
                    usb4_root_port_dsd(nhi, id + 1, id),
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
