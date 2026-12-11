// SPDX-License-Identifier: MIT OR Apache-2.0
//! DSDT body (placed in `\_SB` by the fstart assembler; root objects use
//! absolute names): root bridges, interrupt routing, FCH devices, processor
//! objects, `_PIC`, the sleep states and what the SoC and the board add
//! (ACPI_SMM §3.4, §3.7).
//!
//! Only facts are taken from the vendors' ASL (HIDs, port lists, `_PRT`
//! values, `_S5` = 5); the structure is fstart's own:
//!
//! * one `PNP0A08` per root bridge (die, Rome/Milan NBIO, SP7 IOS), `_UID`
//!   in bus order and named by it ([`root_bridge_name`]: `PCI0`..`PCI9`,
//!   then `PC0A`, `PC0B`, ... up to [`MAX_ROOT_BRIDGES`]; the SP3 donors
//!   also number by bus, which is why their `_UID`s run opposite to the GSI
//!   windows on Rome/Milan);
//! * `_OSC` grants the OS the native PCIe controls it asks for (OS-first) or,
//!   with firmware-first error handling (`Inputs::apei`'s), all but AER and DPC
//!   (the vendors' `CTRL &= ~0x88`); the Hardware Error Device and its
//!   GPE method then come with it (`apei::firmware_first_aml`);
//! * APIC-mode `_PRT` only, from [`super::prt`] and the MADT GSI windows;
//! * `_PIC(1)` clears `IOAPIC::FEATURES_ENABLE.FCH` on every NBIO through
//!   that NBIO's own SMN pair (the donor `NAPE` reaches all NBIOs of
//!   socket 0 through bus 0 instead).

extern crate alloc;

use alloc::vec::Vec;

use fstart_acpi::aml::{
    AddressSpace, AddressSpaceCacheable, EISAName, IO, Memory32Fixed, Name, PackageBuilder, Path,
    ResourceTemplate,
};
use fstart_acpi::aml_linker::{device_vec, scope_vec};
use fstart_acpi::osc::{PciControl, pci_host_osc};
use fstart_acpi::processor::{ProcessorName, processor_device};
use fstart_acpi::{Aml, AmlError, RawAml, gpe};
use fstart_driver_amd::ccx::power::PowerAml;
use fstart_driver_amd::fch::aml as fch_aml;
use fstart_driver_amd::nbio::ioapic::acpi as ioapic_acpi;
use fstart_driver_amd::nbio::iommu;
use fstart_pci::PciWindowKind;

use super::fixed::{GsiWindow, LAPIC_BASE};
use super::{Inputs, RootBridgeAcpi, SocAcpi, Wake, prt};

fn serialize(aml: &dyn Aml) -> Vec<u8> {
    let mut v = Vec::new();
    aml.to_aml_bytes(&mut v);
    v
}

fn name(path: &str, value: &dyn Aml) -> Vec<u8> {
    serialize(&Name::new(Path::new(path), value))
}

/// Root bridges in bus order (segment, then bus), which numbers their
/// `PCIn` names, with their index in [`Inputs::root_bridges`].
fn ordered<'a>(bridges: &'a [RootBridgeAcpi<'a>]) -> Vec<(usize, &'a RootBridgeAcpi<'a>)> {
    let mut v: Vec<_> = bridges.iter().enumerate().collect();
    v.sort_unstable_by_key(|(_, r)| (r.root.info().segment, *r.root.buses().start()));
    v
}

/// The most root bridges a DSDT describes: what one PCI allocator owns.
pub const MAX_ROOT_BRIDGES: usize = fstart_pci::MAX_PCI_ROOTS;

/// The name of the root bridge with `_UID` `uid`: `PCI0`..`PCI9` as every
/// board with up to ten has it, `PC0A`..`PCFF` after (two hex digits, which
/// cannot collide with `PCIn`). `None` past `0xFF`.
pub fn root_bridge_name(uid: usize) -> Option<[u8; 4]> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    match uid {
        0..=15 => Some([b'P', b'C', b'I', HEX[uid]]),
        16..=0xff => Some([b'P', b'C', HEX[uid >> 4], HEX[uid & 0xf]]),
        _ => None,
    }
}

/// [`root_bridge_name`] of a `uid` [`build`] checked.
fn pci_name(uid: usize) -> [u8; 4] {
    root_bridge_name(uid).unwrap_or(*b"PCI0")
}

fn as_str(n: &[u8; 4]) -> &str {
    core::str::from_utf8(n).unwrap_or("PCI0")
}

/// `Name(_PRT, Package { {addr, pin, 0, gsi} ... })`.
fn prt_aml(entries: impl Iterator<Item = (u8, u8, u32)>) -> Vec<u8> {
    let mut prt = PackageBuilder::new();
    entries.for_each(|(device, pin, gsi)| {
        let mut e = PackageBuilder::new();
        e.add_element(&(u32::from(device) << 16 | 0xFFFF));
        e.add_element(&pin);
        e.add_element(&0u8);
        e.add_element(&gsi);
        prt.add_element(&e);
    });
    name("_PRT", &prt)
}

/// The deepest sleep state a bridge's PME wakes the system from: S4.
const WAKE_STATE: u8 = 4;

/// The device object of the bridge at `device.function` of a root bus:
/// `RPdf`.
pub(super) fn bridge_name(device: u8, function: u8) -> [u8; 4] {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    [
        b'R',
        b'P',
        HEX[usize::from(device & 0xf)],
        HEX[usize::from(function & 7)],
    ]
}

/// The FCH's devices on its root bus that interrupt through FCH INTA-D:
/// the root complex with the IOMMU (device 0) and the FCH's own functions
/// (device 0x14).
const FCH_INTX_DEVICES: [u8; 2] = [0x00, 0x14];

/// The root bus `_PRT` and one device per active bridge with its own.
///
/// Unset `(0, 0)` bridge entries are omitted; remaining entries must have
/// valid `(device < 16, function < 8)` coordinates and unique DevFns / AML
/// `RPxx` names within this root bus.
fn routing(
    soc: &SocAcpi,
    bridges: &[prt::Bridge],
    fch_intx_gsi: Option<[u8; 4]>,
    gsi_base: Option<u32>,
) -> Result<Vec<u8>, AmlError> {
    let mut active: Vec<prt::Bridge> = Vec::new();
    let mut names: Vec<[u8; 4]> = Vec::new();
    for &b in bridges {
        if b.device == 0 && b.function == 0 {
            continue;
        }
        if b.device >= 16 || b.function >= 8 {
            return Err(AmlError::InvalidOperand);
        }
        let devfn = (b.device, b.function);
        let aml_name = bridge_name(b.device, b.function);
        if active.iter().any(|o| (o.device, o.function) == devfn) || names.contains(&aml_name) {
            return Err(AmlError::InvalidOperand);
        }
        active.push(b);
        names.push(aml_name);
    }

    let fch = fch_intx_gsi.into_iter().flat_map(|gsi| {
        FCH_INTX_DEVICES.into_iter().flat_map(move |device| {
            (0..4).map(move |pin| (device, pin, gsi[usize::from(pin)].into()))
        })
    });
    let nbio = gsi_base.into_iter().flat_map(|gsi_base| {
        (soc.root_complex_pin.map(|pin| (0, 0, pin)).into_iter())
            .chain(prt::root_entries(&active))
            .map(move |(d, p, pin)| (d, p, gsi_base + u32::from(pin)))
    });
    let mut root = fch.chain(nbio).peekable();
    if root.peek().is_none() {
        return Ok(Vec::new());
    }
    let root = prt_aml(root);
    // Without its NBIO IOAPIC (BAR not placed) the bridges have no APIC
    // routing to describe.
    let Some(gsi_base) = gsi_base else {
        return Ok(root);
    };
    active.iter().try_fold(root, |mut out, b| {
        let at = (b.device, b.function);
        let mut body = [
            name("_ADR", &(u32::from(b.device) << 16 | u32::from(b.function))),
            prt_aml((0..4).map(|x| (0, x, gsi_base + u32::from(b.secondary_pin(x))))),
        ]
        .concat();
        if let Some(wake) = soc.wake.filter(|wake| wake.bridges.contains(&at)) {
            body.extend(gpe::prw(wake.gpe, WAKE_STATE));
        }
        if let Some((_, adr)) = soc.xhci.filter(|(bridge, _)| *bridge == at) {
            body.extend(device_vec("XHC0", &name("_ADR", &adr))?);
        }
        out.extend(device_vec(
            as_str(&bridge_name(b.device, b.function)),
            &body,
        )?);
        Ok(out)
    })
}

/// `\_GPE._Lxx` of the wake GPE: notify the wake bridges of every root
/// bridge in `uids` (those with bridge devices).
fn wake_gpe(wake: Option<Wake>, uids: impl Iterator<Item = usize>) -> Vec<u8> {
    let Some(wake) = wake else {
        return Vec::new();
    };
    let paths: Vec<alloc::string::String> = uids
        .flat_map(|uid| {
            wake.bridges.iter().map(move |&(d, f)| {
                alloc::format!(
                    "\\_SB_.{}.{}",
                    as_str(&pci_name(uid)),
                    as_str(&bridge_name(d, f))
                )
            })
        })
        .collect();
    let targets: Vec<&str> = paths.iter().map(|p| p.as_str()).collect();
    gpe::notify_wake(wake.gpe, false, &targets)
}

/// `_OSC` for PCI host bridges: the OS gets native hot plug, PME, AER, the
/// PCIe capability structure, LTR and DPC when it asks for them (OS-first),
/// and no control beyond those.
fn osc() -> Vec<u8> {
    pci_host_osc(
        PciControl::NATIVE_HOT_PLUG::SET
            + PciControl::SHPC_HOT_PLUG::SET
            + PciControl::PME::SET
            + PciControl::AER::SET
            + PciControl::CAPABILITY::SET
            + PciControl::LTR::SET
            + PciControl::DPC::SET,
    )
}

/// Whether PCIe errors are handled firmware-first.
fn firmware_first(inputs: &Inputs) -> bool {
    inputs
        .apei
        .and_then(|apei| apei.firmware_first)
        .is_some_and(|ff| ff.enabled())
}

/// The LPC bridge (00:14.3): the FCH's ISA devices and the board's.
fn lpc(board_aml: &[u8]) -> Result<Vec<u8>, AmlError> {
    let adr = name("_ADR", &0x0014_0003u32);
    device_vec(
        "LPCB",
        &[adr.as_slice(), &fch_aml::lpc(), board_aml].concat(),
    )
}

/// Motherboard resources of the FCH and the CPUs inside what the root
/// bridge with the FCH forwards: FCH/LAPIC/IOAPIC MMIO and FCH I/O. What
/// the root bridges decode themselves (the ECAM window, the NBIO IOAPICs
/// and IOMMUs in the non-PCI pools) is in the motherboard device of each
/// root bridge.
fn system_resources(soc: &SocAcpi, peripheral_io: &[(u16, u16)]) -> Result<Vec<u8>, AmlError> {
    let mut d = Vec::new();
    // Not the FCH IOAPIC: the MADT describes it and Linux claims it from
    // there, so a claim here only fails ("Could not reserve").
    [(LAPIC_BASE, 0x1000)]
        .iter()
        .copied()
        .chain(
            fch_aml::SYSTEM_MMIO
                .iter()
                .map(|&(b, l)| (u64::from(b), u64::from(l))),
        )
        .for_each(|(b, l)| Memory32Fixed::new(true, b as u32, l as u32).to_aml_bytes(&mut d));
    // The FCH's legacy and index ports (the SMI command port is in
    // 0xA2..0xBF) and the ACPI PM blocks.
    let peripheral = |&&(port, len): &&(u16, u8)| {
        let (start, end) = (u32::from(port), u32::from(port) + u32::from(len));
        peripheral_io.iter().any(|&(base, length)| {
            start < u32::from(base) + u32::from(length) && u32::from(base) < end
        })
    };
    fch_aml::SYSTEM_IO
        .iter()
        .filter(|range| !peripheral(range))
        .chain(&[(soc.ports.event, 0x30)])
        .for_each(|&(port, len)| IO::new(port, port, 1, len).to_aml_bytes(&mut d));
    let body = [
        name("_HID", &EISAName::new("PNP0C02")),
        name("_UID", &0x5359u32),
        name("_CRS", &ResourceTemplate::new(alloc::vec![&RawAml(&d)])),
    ]
    .concat();
    device_vec("SYSR", &body)
}

fn root_bridge(
    inputs: &Inputs,
    gsi_base: Option<u32>,
    uid: usize,
    rb: &RootBridgeAcpi,
    lpc_aml: &[u8],
) -> Result<Vec<u8>, AmlError> {
    let soc = inputs.soc;
    let bus = *rb.root.buses().start();
    let ids = if rb.cxl.is_some() {
        fstart_acpi::cedt::host_bridge_ids()
    } else {
        [
            name("_HID", &EISAName::new("PNP0A08")),
            name("_CID", &EISAName::new("PNP0A03")),
        ]
        .concat()
    };
    let mut body = [
        ids,
        name("_UID", &(uid as u32)),
        // A byte as before for segment 0; the segment of the root bridge's
        // buses otherwise (2P_COMPLETE §2.5).
        match u8::try_from(rb.root.info().segment) {
            Ok(segment) => name("_SEG", &segment),
            Err(_) => name("_SEG", &u32::from(rb.root.info().segment)),
        },
        name("_BBN", &bus),
        rb.domain.map(|d| name("_PXM", &d)).unwrap_or_default(),
        fstart_acpi::pci_root::crs(rb.root),
        match (rb.cxl, firmware_first(inputs)) {
            (Some(cxl), _) => cxl.osc(),
            (None, true) => pci_host_osc(
                PciControl::NATIVE_HOT_PLUG::SET
                    + PciControl::SHPC_HOT_PLUG::SET
                    + PciControl::PME::SET
                    + PciControl::CAPABILITY::SET
                    + PciControl::LTR::SET,
            ),
            (None, false) => osc(),
        },
        ioapic_acpi::nbio_aml(rb.ioapic_features)?,
        routing(
            soc,
            rb.bridges.or(rb.routes).unwrap_or(soc.bridges),
            soc.fch_intx_gsi.filter(|_| rb.fch),
            gsi_base,
        )?,
    ]
    .concat();
    if rb.fch {
        body.extend(lpc(lpc_aml)?);
        body.extend(system_resources(soc, &inputs.board.peripheral_io)?);
    }
    // Next to the bridge: what it decodes itself, which `_CRS` leaves out,
    // but its NBIO IOAPIC and IOMMU, which the MADT and the IVRS describe
    // (`PciRoot::unclaim`).
    let mut aml = device_vec(as_str(&pci_name(uid)), &body)?;
    let mut root = rb.root.clone();
    let described = (rb.ioapic.map(|ioapic| (ioapic.base, 0x1000)).into_iter())
        .chain(rb.iommu.map(|iommu| (iommu.base, iommu::MMIO_SIZE)));
    for (base, size) in described {
        root.unclaim(fstart_pci::PciWindow::mmio(base, size))
            .map_err(|_| AmlError::InvalidOperand)?;
    }
    // `MBR0`..`MBRF`: [`build`] takes at most [`MAX_ROOT_BRIDGES`] (16).
    // Carve out sub-ranges already claimed by MADT (`IOAPIC`) or dedicated
    // ACPI devices (such as `AMDI0097` HSMP) when the SoC lists them in
    // `claimed_mmio`, so Linux `pnp_system` reserves the surrounding non-PCI
    // pool (IOMMU, PSP BAR, secondary FCH, CXL RCRB) instead of rejecting the
    // entire overlapping `_CRS` entry.
    aml.extend(motherboard_excluding(
        &alloc::format!("MBR{uid:X}"),
        &root,
        inputs.claimed_mmio,
    )?);
    Ok(aml)
}

fn subtract_mmio(base: u64, size: u64, exclude: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut spans = alloc::vec![(base, base.saturating_add(size))];
    for &(ex_base, ex_size) in exclude {
        if ex_size == 0 {
            continue;
        }
        let ex_end = ex_base.saturating_add(ex_size);
        let mut next = Vec::with_capacity(spans.len() + 1);
        for (s, e) in spans {
            if ex_end <= s || ex_base >= e {
                next.push((s, e));
            } else {
                if s < ex_base {
                    next.push((s, ex_base));
                }
                if ex_end < e {
                    next.push((ex_end, e));
                }
            }
        }
        spans = next;
    }
    spans.into_iter().map(|(s, e)| (s, e - s)).collect()
}

fn motherboard_excluding(
    name: &str,
    root: &fstart_pci::PciRoot,
    exclude: &[(u64, u64)],
) -> Result<Vec<u8>, AmlError> {
    let overlaps = root.motherboard().iter().any(|range| {
        range.kind == PciWindowKind::Mmio
            && exclude.iter().any(|&(ex_base, ex_size)| {
                ex_size > 0 && ex_base < range.end() && range.base < ex_base.saturating_add(ex_size)
            })
    });
    if !overlaps {
        return fstart_acpi::pci_root::motherboard(name, root);
    }

    let mut resources = Vec::new();
    let narrow = |value: u64| value.try_into().map_err(|_| AmlError::InvalidOperand);
    for range in root.motherboard() {
        match range.kind {
            PciWindowKind::Io => match u8::try_from(range.size) {
                Ok(ports) => {
                    let base = narrow(range.base)?;
                    IO::new(base, base, 1, ports).to_aml_bytes(&mut resources);
                }
                Err(_) => {
                    let (base, last) = (narrow(range.base)?, narrow(range.end() - 1)?);
                    AddressSpace::<u16>::new_io(base, last, None).to_aml_bytes(&mut resources);
                }
            },
            PciWindowKind::Mmio => {
                for (sub_base, sub_size) in subtract_mmio(range.base, range.size, exclude) {
                    let sub_end = sub_base + sub_size;
                    match (u32::try_from(sub_base), u32::try_from(sub_size)) {
                        (Ok(base), Ok(size)) if sub_end <= (1u64 << 32) => {
                            Memory32Fixed::new(true, base, size).to_aml_bytes(&mut resources);
                        }
                        _ => {
                            let cacheable = AddressSpaceCacheable::NotCacheable;
                            let last = sub_end - 1;
                            match u32::try_from(last) {
                                Ok(end) => AddressSpace::<u32>::new_memory(
                                    cacheable,
                                    true,
                                    sub_base as u32,
                                    end,
                                    None,
                                )
                                .to_aml_bytes(&mut resources),
                                Err(_) => AddressSpace::<u64>::new_memory(
                                    cacheable, true, sub_base, last, None,
                                )
                                .to_aml_bytes(&mut resources),
                            }
                        }
                    }
                }
            }
            _ => return Err(AmlError::InvalidOperand),
        }
    }
    if resources.is_empty() {
        return Ok(Vec::new());
    }
    let mut body = Vec::new();
    Name::new(Path::new("_HID"), &EISAName::new("PNP0C02")).to_aml_bytes(&mut body);
    Name::new(
        Path::new("_CRS"),
        &ResourceTemplate::new(alloc::vec![&RawAml(&resources)]),
    )
    .to_aml_bytes(&mut body);
    device_vec(name, &body)
}

/// `\PICM`, `\_PIC` and the sleep states.
fn root_objects(soc: &SocAcpi, uids: usize) -> Result<Vec<u8>, AmlError> {
    let nbios: Vec<alloc::string::String> = (0..uids)
        .map(|uid| alloc::format!("\\_SB_.{}.NBIO", as_str(&pci_name(uid))))
        .collect();
    let states: Vec<u8> = soc
        .sleep_states
        .iter()
        .flat_map(|&(state, slp_typ)| {
            let mut package = PackageBuilder::new();
            [slp_typ, 0, 0, 0]
                .iter()
                .for_each(|value| package.add_element(value));
            name(&alloc::format!("_S{state}_"), &package)
        })
        .collect();
    Ok([ioapic_acpi::pic_aml(&nbios)?, scope_vec("\\", &states)?].concat())
}

fn processors(inputs: &Inputs) -> Result<Vec<u8>, AmlError> {
    let power = inputs.power.as_ref().map(PowerAml::new);
    inputs
        .cpus
        .iter()
        .enumerate()
        .try_fold(Vec::new(), |mut out, (index, cpu)| {
            let uid = index as u32;
            let index = u16::try_from(index).map_err(|_| AmlError::InvalidOperand)?;
            let mut body = power
                .as_ref()
                .map(|p| p.for_cpu(cpu.apic_id))
                .unwrap_or_default();
            body.extend_from_slice(&cpu.aml);
            out.extend(processor_device(ProcessorName::new(index), uid, &body)?);
            Ok(out)
        })
}

/// The DSDT body for `fstart_acpi::platform::assemble*` (inside `\_SB`).
pub fn build(inputs: &Inputs, windows: &[GsiWindow]) -> Result<Vec<u8>, AmlError> {
    let bridges = ordered(inputs.root_bridges);
    if bridges.len() > MAX_ROOT_BRIDGES || inputs.cpus.len() > 0x1000 {
        return Err(AmlError::InvalidOperand);
    }
    let gsi_base = |index| {
        windows
            .iter()
            .find(|w| w.bridge == Some(index))
            .map(|w| w.gsi_base)
    };
    let board = inputs.board;
    let lpc_aml: Vec<u8> = board
        .ipmi
        .map(|k| k.dsdt_aml())
        .into_iter()
        .flatten()
        .chain(board.lpc_aml.iter().copied())
        .collect();
    let mut out = root_objects(inputs.soc, bridges.len())?;
    let routed = bridges
        .iter()
        .enumerate()
        .filter(|(_, (index, _))| gsi_base(*index).is_some())
        .map(|(uid, _)| uid);
    out.extend(wake_gpe(inputs.soc.wake, routed));
    for (uid, (index, rb)) in bridges.iter().enumerate() {
        out.extend(root_bridge(inputs, gsi_base(*index), uid, rb, &lpc_aml)?);
    }
    out.extend(fstart_acpi::osc::platform_osc());
    if let Some(ff) = inputs.apei.and_then(|apei| apei.firmware_first) {
        out.extend(super::apei::firmware_first_aml(&ff));
    }
    if let Some(tpm) = inputs.tpm {
        out.extend(tpm.dsdt_aml());
    }
    if let Some(notify) = inputs.bmc_sx_notify {
        if let Some(smi) = inputs.acpi_smi {
            let port = u16::try_from(smi.smi_cmd).map_err(|_| AmlError::InvalidOperand)?;
            out.extend(notify.aml(port));
        } else {
            out.extend(notify.s5_aml(fstart_driver_amd::fch::smi::APM_CNT));
        }
    }
    out.extend(processors(inputs)?);
    for device in inputs.devices {
        out.extend(
            fstart_acpi::devices::GenericAcpi {
                name: device.name.as_str(),
                hid: device.hid.as_str(),
                resources: &device.resources,
                gsiv: device.gsiv,
                interrupt_flags: device.interrupt_flags,
            }
            .dsdt_aml(),
        );
    }
    out.extend_from_slice(inputs.sb_aml);
    out.extend_from_slice(&board.sb_aml);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtract_mmio_carves_ioapic_and_hsmp_out_of_non_pci_pool() {
        let remaining = subtract_mmio(
            0xfd00_0000,
            0x0100_0000,
            &[(0xfd08_0000, 0x1000), (0xfd20_0000, 0x0010_0000)],
        );
        assert_eq!(
            remaining,
            alloc::vec![
                (0xfd00_0000, 0x0008_0000),
                (0xfd08_1000, 0x0017_f000),
                (0xfd30_0000, 0x00d0_0000),
            ]
        );
        // Leading-edge IOAPIC (e.g. RB2/RB5 without an IOMMU).
        assert_eq!(
            subtract_mmio(0xd300_0000, 0x0100_0000, &[(0xd300_0000, 0x1000)]),
            alloc::vec![(0xd300_1000, 0x00ff_f000)]
        );
    }
}
