//! Holds the `_CRS` of every device in an emitted namespace against each
//! other and against the platform's [`ResourceModel`].
//!
//! ACPICA evaluates each `_CRS`, methods included, and prints the buffer;
//! only the descriptors in it are decoded here. `_STA` is not asked, so a
//! device counts as present, and what a method reads from hardware is what
//! `acpiexec` simulates. `docs/resources.md` has the rules and their limits.

use super::{ToolPhase, normalize_acpi_path, run_tool};
use fstart_image_build::acpi::{AddressRange, AddressSpace, ResourceModel};
use std::{collections::BTreeSet, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// `PNP0A03`/`PNP0A08`: its address windows contain other devices.
    HostBridge,
    /// `PNP0C01`/`PNP0C02`: reserves ranges, which may hold a device.
    Motherboard,
    Device,
}

/// What one `_CRS` says.
#[derive(Debug, Default, PartialEq, Eq)]
struct Resources {
    /// Addresses the device decodes itself.
    claims: Vec<AddressRange>,
    /// Address space descriptors: a host bridge's windows.
    windows: Vec<AddressRange>,
    buses: Vec<(u64, u64)>,
}

#[derive(Debug)]
struct Device {
    path: String,
    role: Role,
    resources: Resources,
}

/// What the check looked at, for its report: a check of nothing also passes.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Summary {
    devices: usize,
    claims: usize,
    regions: usize,
    free: Option<usize>,
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} fixed ranges of {} devices, {} port regions",
            self.claims, self.devices, self.regions
        )?;
        match self.free {
            Some(free) => write!(f, ", {free} free ranges of the allocator"),
            None => write!(f, ", no platform resource model"),
        }
    }
}

fn little_endian(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |v, &b| v << 8 | u64::from(b))
}

/// Decode a resource template (ACPI 6.5, 6.4). A descriptor this does not
/// know, or an address it does not pin down, is an error and never skipped.
fn decode(mut bytes: &[u8]) -> Result<Resources, String> {
    let mut out = Resources::default();
    loop {
        let &tag = bytes
            .first()
            .ok_or("resource template without an end tag")?;
        let (header, length) = if tag & 0x80 == 0 {
            (1, usize::from(tag & 7))
        } else {
            let length = bytes.get(1..3).ok_or("truncated resource descriptor")?;
            (3, little_endian(length) as usize)
        };
        let body = bytes
            .get(header..header + length)
            .ok_or("truncated resource descriptor")?;
        bytes = &bytes[header + length..];
        let field = |offset: usize, size: usize| {
            body.get(offset..offset + size)
                .map(little_endian)
                .ok_or_else(|| format!("resource descriptor {tag:#x} is too short"))
        };
        let range = |space, first, size| {
            AddressRange::new(space, first, size).ok_or_else(|| {
                format!("{size:#x} addresses from {first:#x} are not a range of {space:?} space")
            })
        };
        let kind = if tag & 0x80 == 0 { tag >> 3 } else { tag };
        match kind {
            0x0f => {
                return if bytes.is_empty() {
                    Ok(out)
                } else {
                    Err("data after the end tag".into())
                };
            }
            // IRQ, DMA, fixed DMA, vendor; register, vendor, interrupt,
            // GPIO, pin and serial bus connections: no addresses.
            0x04 | 0x05 | 0x0a | 0x0e => {}
            0x82 | 0x84 | 0x89 | 0x8c..=0x92 => {}
            // I/O ports.
            0x08 => {
                let (min, max, size) = (field(1, 2)?, field(3, 2)?, field(6, 1)?);
                if min != max {
                    return Err(format!("relocatable I/O range {min:#x}..{max:#x}"));
                }
                out.claims.push(range(AddressSpace::Io, min, size)?);
            }
            // Fixed I/O ports: ten address bits.
            0x09 => {
                let (base, size) = (field(0, 2)?, field(2, 1)?);
                out.claims.push(range(AddressSpace::Io, base, size)?);
            }
            // Memory32Fixed.
            0x86 => {
                let (base, size) = (field(1, 4)?, field(5, 4)?);
                out.claims.push(range(AddressSpace::Memory, base, size)?);
            }
            // DWord, Word and QWord address spaces.
            0x87 | 0x88 | 0x8a => {
                let width = match kind {
                    0x87 => 4,
                    0x88 => 2,
                    _ => 8,
                };
                let value = |index: usize| field(3 + index * width, width);
                let (min, max, offset, size) = (value(1)?, value(2)?, value(3)?, value(4)?);
                if offset != 0 {
                    return Err(format!("address space translated by {offset:#x}"));
                }
                if min.checked_add(size).and_then(|end| end.checked_sub(1)) != Some(max) {
                    return Err(format!(
                        "address space {min:#x}-{max:#x} is not {size:#x} long"
                    ));
                }
                match field(0, 1)? {
                    0 => out.windows.push(range(AddressSpace::Memory, min, size)?),
                    1 => out.windows.push(range(AddressSpace::Io, min, size)?),
                    2 => out.buses.push((min, max)),
                    other => return Err(format!("address space type {other:#x}")),
                }
            }
            _ => return Err(format!("unsupported resource descriptor {tag:#x}")),
        }
    }
}

/// The object `acpiexec`'s `evaluate` printed for each of `paths`, in order.
/// An object that is missing is an error: nothing goes unchecked silently.
fn evaluated<'a>(log: &'a str, paths: &[String]) -> Result<Vec<&'a str>, String> {
    let objects: Vec<&str> = log.split("\nEvaluation of ").skip(1).collect();
    if objects.len() != paths.len() {
        return Err(format!(
            "acpiexec evaluated {} of {} resource objects",
            objects.len(),
            paths.len()
        ));
    }
    for (object, path) in objects.iter().zip(paths) {
        let (name, rest) = object.split_once(' ').unwrap_or((object, ""));
        if normalize_acpi_path(name) != *path || !rest.starts_with("returned object") {
            return Err(format!(
                "acpiexec did not evaluate {path}: {}",
                object.lines().next().unwrap_or_default()
            ));
        }
    }
    Ok(objects)
}

/// The bytes of a printed `[Buffer] Length 0E = 0000: 86 09 ...`.
fn buffer(object: &str) -> Result<Vec<u8>, String> {
    let (_, text) = object.split_once("[Buffer] Length ").ok_or("no buffer")?;
    let (length, dump) = text.split_once('=').ok_or("no buffer length")?;
    let length = usize::from_str_radix(length.trim(), 16).map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(length);
    for line in dump.lines() {
        let Some((offset, data)) = line.split_once(": ") else {
            continue;
        };
        if usize::from_str_radix(offset.trim(), 16) != Ok(bytes.len()) {
            break;
        }
        for byte in data.split_whitespace().take_while(|word| *word != "//") {
            bytes.push(u8::from_str_radix(byte, 16).map_err(|e| format!("{byte:?}: {e}"))?);
        }
    }
    if bytes.len() == length {
        Ok(bytes)
    } else {
        Err(format!("{} of {length} buffer bytes", bytes.len()))
    }
}

fn role(hid: &str) -> Role {
    let (_, value) = hid.split_once("] ").unwrap_or_default();
    let value = value.rsplit('=').next().unwrap_or_default();
    let value = value.lines().next().unwrap_or_default().trim();
    // An EISA ID is printed as the integer it is encoded in.
    match value.trim_matches('"') {
        "PNP0A03" | "PNP0A08" | "00000000030AD041" | "00000000080AD041" => Role::HostBridge,
        "PNP0C01" | "PNP0C02" | "00000000010CD041" | "00000000020CD041" => Role::Motherboard,
        _ => Role::Device,
    }
}

/// The longest batch `acpiexec -b` takes is 1023 bytes.
const BATCH: usize = 1000;

/// `paths` as `evaluate` commands, in batches `acpiexec` takes.
fn batches(paths: &[String]) -> Vec<(String, &[String])> {
    let command = |path: &String| format!("evaluate \\{path}");
    let mut out = Vec::new();
    let mut rest = paths;
    while !rest.is_empty() {
        let mut length = 0;
        let fit = rest
            .iter()
            .take_while(|path| {
                length += command(path).len() + 1;
                length <= BATCH
            })
            .count();
        // One command always goes, for `acpiexec` to refuse if it must.
        let (batch, later) = rest.split_at(fit.max(1));
        let commands: Vec<String> = batch.iter().map(command).collect();
        out.push((commands.join(";"), batch));
        rest = later;
    }
    out
}

fn devices(
    dir: &Path,
    tables: &[&str],
    namespace: &BTreeSet<String>,
) -> Result<Vec<Device>, String> {
    let mut paths = Vec::new();
    for crs in namespace.iter().filter(|path| path.ends_with("._CRS")) {
        paths.push(crs.clone());
        let hid = format!("{}._HID", crs.trim_end_matches("._CRS"));
        paths.extend(namespace.contains(&hid).then_some(hid));
    }
    let mut devices: Vec<Device> = Vec::new();
    for (index, (commands, paths)) in batches(&paths).into_iter().enumerate() {
        let mut args = vec!["-di", "-dt", "-b", &commands];
        args.extend(tables);
        let log = run_tool(
            dir,
            "acpiexec",
            &args,
            &format!("acpiexec-resources-{index}.log"),
            ToolPhase::AcpiExec,
        )?;
        for (path, object) in paths.iter().zip(evaluated(&log, paths)?) {
            if let Some(device) = path.strip_suffix("._CRS") {
                let resources = buffer(object)
                    .and_then(|bytes| decode(&bytes))
                    .map_err(|e| format!("{path}: {e}"))?;
                devices.push(Device {
                    path: device.into(),
                    role: Role::Device,
                    resources,
                });
            } else if let Some(device) = devices.last_mut() {
                device.role = role(object);
            }
        }
    }
    // Only a host bridge forwards what an address space descriptor says; any
    // other device decodes it.
    for device in &mut devices {
        if device.role != Role::HostBridge {
            let windows = std::mem::take(&mut device.resources.windows);
            device.resources.claims.extend(windows);
        }
    }
    Ok(devices)
}

/// Whether two devices may both claim `a` and `b`, which overlap. A
/// motherboard device reserves around devices: it may hold a device's whole
/// range, or nest with another reservation. Anything else is two decoders
/// for one address, or a reservation an OS refuses.
fn may_share(a: (Role, &AddressRange), b: (Role, &AddressRange)) -> bool {
    match (a.0, b.0) {
        (Role::Motherboard, Role::Motherboard) => a.1.contains(b.1) || b.1.contains(a.1),
        (Role::Motherboard, _) => a.1.contains(b.1),
        (_, Role::Motherboard) => b.1.contains(a.1),
        _ => false,
    }
}

/// Devices of one namespace that claim the same address, or host bridges
/// that forward it.
fn conflicts(devices: &[Device]) -> Vec<String> {
    let mut found = Vec::new();
    for (index, a) in devices.iter().enumerate() {
        for b in &devices[index + 1..] {
            for (x, y) in pairs(&a.resources.claims, &b.resources.claims) {
                if x.overlaps(y) && !may_share((a.role, x), (b.role, y)) {
                    found.push(format!(
                        "{} claims {x}, which overlaps {y} of {}",
                        a.path, b.path
                    ));
                }
            }
            for (x, y) in pairs(&a.resources.windows, &b.resources.windows) {
                if x.overlaps(y) {
                    found.push(format!(
                        "host bridges {} and {} both forward part of {x}",
                        a.path, b.path
                    ));
                }
            }
        }
    }
    found
}

fn pairs<'a>(
    a: &'a [AddressRange],
    b: &'a [AddressRange],
) -> impl Iterator<Item = (&'a AddressRange, &'a AddressRange)> {
    a.iter().flat_map(move |x| b.iter().map(move |y| (x, y)))
}

/// `ranges` sorted, those that overlap or meet as one.
fn merged(ranges: impl IntoIterator<Item = AddressRange>) -> Vec<AddressRange> {
    let mut ranges: Vec<AddressRange> = ranges.into_iter().collect();
    ranges.sort_unstable();
    let mut out: Vec<AddressRange> = Vec::new();
    for range in ranges {
        match out.last_mut() {
            Some(last)
                if last.space == range.space && range.first <= last.last.saturating_add(1) =>
            {
                last.last = last.last.max(range.last);
            }
            _ => out.push(range),
        }
    }
    out
}

fn list(ranges: &[AddressRange]) -> String {
    let ranges: Vec<String> = ranges.iter().map(ToString::to_string).collect();
    format!("[{}]", ranges.join(", "))
}

/// Where the tables and `model` disagree.
fn mismatches(model: &ResourceModel, devices: &[Device]) -> Vec<String> {
    let mut found = Vec::new();
    let of = |path: &str| {
        let path = normalize_acpi_path(path);
        devices.iter().find(|device| device.path == path)
    };

    // The fixed decodes of the platform itself.
    let decodes: Vec<(&str, &AddressRange)> = model
        .roots
        .iter()
        .flat_map(|root| {
            root.motherboard
                .iter()
                .map(|range| ("chipset range", range))
        })
        .chain(
            [
                ("chipset I/O block", &model.chipset_io),
                ("fixed BAR", &model.fixed_bars),
                ("LPC window", &model.lpc_windows),
            ]
            .into_iter()
            .flat_map(|(what, ranges)| ranges.iter().map(move |range| (what, range))),
        )
        .collect();
    for (index, (what, range)) in decodes.iter().enumerate() {
        for (other, taken) in &decodes[index + 1..] {
            // Lynx Point-H's GPIO block is in the chipset's list too.
            let twice = range == taken && what != other;
            if range.overlaps(taken) && !twice {
                found.push(format!("{what} {range} overlaps {other} {taken}"));
            }
        }
        for free in model.free().filter(|free| free.overlaps(range)) {
            found.push(format!(
                "the PCI allocator may place a BAR of {free} on {what} {range}"
            ));
        }
    }

    // Each host bridge: all it forwards and nothing else. It may consume part
    // of that itself (the configuration ports), but not also forward it.
    for root in &model.roots {
        match of(&root.host_bridge) {
            None => found.push(format!("no {} with a _CRS", root.host_bridge)),
            Some(bridge) => {
                let resources = &bridge.resources;
                let (first, last) = root.buses;
                if resources.buses != [(first.into(), last.into())] {
                    found.push(format!(
                        "{} has buses {:x?}, the platform {first:#x}-{last:#x}",
                        root.host_bridge, resources.buses
                    ));
                }
                let emitted = merged(resources.windows.iter().chain(&resources.claims).copied());
                let forwarded = merged(root.forwarded.iter().copied());
                if emitted != forwarded {
                    found.push(format!(
                        "{} describes {}, the platform forwards {}",
                        root.host_bridge,
                        list(&emitted),
                        list(&forwarded)
                    ));
                }
                for (claim, window) in pairs(&resources.claims, &resources.windows) {
                    if claim.overlaps(window) {
                        found.push(format!(
                            "{} both consumes and forwards {claim}",
                            root.host_bridge
                        ));
                    }
                }
                let windows = merged(resources.windows.iter().copied());
                for free in &root.free {
                    if !windows.iter().any(|window| window.contains(free)) {
                        found.push(format!(
                            "the PCI allocator may use {free}, outside the windows of {}",
                            root.host_bridge
                        ));
                    }
                }
            }
        }

        // The paired motherboard device: the platform's list, range by range.
        let mut emitted = of(&root.motherboard_device)
            .map(|device| device.resources.claims.clone())
            .unwrap_or_default();
        let mut owned = root.motherboard.clone();
        emitted.sort_unstable();
        owned.sort_unstable();
        if emitted != owned {
            found.push(format!(
                "{} claims {}, the platform keeps {}",
                root.motherboard_device,
                list(&emitted),
                list(&owned)
            ));
        }
    }

    // No device where the allocator may place a BAR, and every I/O decode of
    // the southbridge known to the OS. A fixed BAR it finds in configuration
    // space.
    let claims = || {
        devices.iter().flat_map(|device| {
            let claims = device.resources.claims.iter();
            claims.map(move |claim| (&device.path, claim))
        })
    };
    for (path, claim) in claims() {
        for free in model.free().filter(|free| free.overlaps(claim)) {
            found.push(format!(
                "{path} claims {claim}, where the PCI allocator may place a BAR ({free})"
            ));
        }
    }
    let claimed = merged(claims().map(|(_, claim)| *claim));
    for (what, resource) in (model.lpc_windows.iter().map(|range| ("LPC window", range))).chain(
        model
            .chipset_io
            .iter()
            .map(|range| ("chipset I/O block", range)),
    ) {
        if !claimed.iter().any(|claim| claim.contains(resource)) {
            found.push(format!("no device claims all of {what} {resource}"));
        }
    }

    // The chipset decodes these blocks whatever a device claims in them. The
    // motherboard device may reserve one around a device, which `conflicts`
    // allows; a device inside it is hidden, unless the block is the device's.
    for block in &model.chipset_io {
        for device in devices.iter().filter(|d| d.role != Role::Motherboard) {
            for claim in &device.resources.claims {
                if claim.overlaps(block) && !claim.contains(block) {
                    found.push(format!(
                        "chipset I/O block {block} covers {claim} of {}",
                        device.path
                    ));
                }
            }
        }
    }
    found
}

/// The I/O operation regions in `log`, a namespace `acpiexec` printed, by
/// name. Those a method creates while it runs are not in it.
fn port_regions(log: &str) -> Result<Vec<(&str, AddressRange)>, String> {
    let regions = log.lines().filter(|line| line.contains("[SystemIO]"));
    regions
        .map(|line| {
            let range = || {
                let (_, rest) = line.split_once(" Addr ")?;
                let (first, size) = rest.split_once(" Len ")?;
                let number = |text: &str| u64::from_str_radix(text.trim(), 16).ok();
                AddressRange::new(AddressSpace::Io, number(first)?, number(size)?)
            };
            let name = line.split_whitespace().nth(1).unwrap_or_default();
            let range = range().ok_or_else(|| format!("operation region {line:?}"))?;
            Ok((name, range))
        })
        .collect()
}

/// Ports the AML itself uses and no device claims: the OS, or the firmware's
/// PCI allocator, may give them away.
fn unclaimed(regions: &[(&str, AddressRange)], devices: &[Device]) -> Vec<String> {
    let claimed = merged(
        devices
            .iter()
            .flat_map(|d| d.resources.claims.iter().copied()),
    );
    regions
        .iter()
        .filter(|(_, range)| !claimed.iter().any(|claim| claim.contains(range)))
        .map(|(name, range)| format!("no device claims {range} of operation region {name}"))
        .collect()
}

/// Check the `_CRS` objects of `namespace`, loaded from `tables` in `dir`,
/// and the operation regions in its printout `log`.
pub(super) fn check(
    dir: &Path,
    tables: &[&str],
    namespace: &BTreeSet<String>,
    log: &str,
    model: Option<&ResourceModel>,
) -> Result<Summary, String> {
    let devices = devices(dir, tables, namespace)?;
    let regions = port_regions(log)?;
    let mut found = conflicts(&devices);
    found.extend(unclaimed(&regions, &devices));
    if let Some(model) = model {
        found.extend(mismatches(model, &devices));
    }
    if found.is_empty() {
        Ok(Summary {
            devices: devices.len(),
            claims: devices.iter().map(|d| d.resources.claims.len()).sum(),
            regions: regions.len(),
            free: model.map(|model| model.free().count()),
        })
    } else {
        Err(format!("resource conflicts:\n  {}", found.join("\n  ")))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{assemble_with_dsdt_and_extra, compile_asl};
    use super::super::{BASE, validate};
    use super::*;
    use fstart_image_build::acpi::AcpiBaseline;
    use fstart_pci::PciRole::{Forwarded, Kept, Own, Window};
    use fstart_pci::{PciEcam, PciRoot, PciRootInfo};

    /// All of `check-acpi` on a DSDT.
    fn check_dsdt(dsdt: &[u8], resources: Option<ResourceModel>) -> Result<Summary, String> {
        let dir = tempfile::tempdir().unwrap();
        let baseline = AcpiBaseline {
            scenario: "test".into(),
            physical_base: BASE,
            rsdp: BASE,
            bytes: assemble_with_dsdt_and_extra(dsdt, &[]),
            resources,
        };
        validate(dir.path(), &baseline)
    }

    /// A DSDT of devices, each a name, a `_HID` and its `_CRS` descriptors.
    fn check_devices(devices: &[(&str, &str, &str)]) -> Result<Summary, String> {
        let dir = tempfile::tempdir().unwrap();
        let devices: String = devices
            .iter()
            .map(|(name, hid, crs)| {
                format!(
                    "Device ({name}) {{ Name (_HID, EisaId (\"{hid}\")) \
                     Name (_CRS, ResourceTemplate () {{ {crs} }}) }}\n"
                )
            })
            .collect();
        let asl = format!(
            "DefinitionBlock (\"\", \"DSDT\", 2, \"FSTART\", \"TEST\", 1) {{\n\
             Scope (\\_SB) {{ {devices} }} }}\n"
        );
        check_dsdt(&compile_asl(dir.path(), "dsdt", &asl), None)
    }

    const COM1: &str = "IO (Decode16, 0x3F8, 0x3F8, 1, 8)";

    #[test]
    fn two_devices_may_not_claim_one_address() {
        let error = check_devices(&[
            ("COM1", "PNP0501", COM1),
            ("LPT0", "PNP0400", "IO (Decode16, 0x3FF, 0x3FF, 1, 1)"),
        ])
        .unwrap_err();
        assert!(
            error.contains("claims I/O 0x3f8-0x3ff, which overlaps I/O 0x3ff-0x3ff"),
            "{error}"
        );
        // The next port, and the same number in the other address space.
        check_devices(&[
            ("COM1", "PNP0501", COM1),
            ("LPT0", "PNP0400", "IO (Decode16, 0x400, 0x400, 1, 8)"),
            ("MEM0", "PNP0103", "Memory32Fixed (ReadWrite, 0x3F8, 8)"),
        ])
        .unwrap();
    }

    #[test]
    fn a_motherboard_device_reserves_around_a_device_but_not_inside_one() {
        let around = |crs| check_devices(&[("COM1", "PNP0501", COM1), ("RSV0", "PNP0C02", crs)]);
        around("IO (Decode16, 0x3F0, 0x3F0, 1, 0x10)").unwrap();
        for crs in [
            "IO (Decode16, 0x3F8, 0x3F8, 1, 4)",
            "IO (Decode16, 0x3FC, 0x3FC, 1, 8)",
        ] {
            assert!(around(crs).unwrap_err().contains("overlaps"), "{crs}");
        }
    }

    #[test]
    fn a_crs_that_pins_down_no_address_is_an_error() {
        let error =
            check_devices(&[("COM1", "PNP0501", "IO (Decode16, 0x100, 0x3F8, 8, 8)")]).unwrap_err();
        assert!(error.contains("relocatable"), "{error}");
    }

    const ECAM: u64 = 0xf000_0000;
    const TPM: u64 = 0xfed4_0000;

    /// A root bridge with ECAM at `ecam`, and `reserved` ports the southbridge
    /// keeps the allocator off.
    fn platform(ecam: u64, reserved: &[(u64, u64)]) -> (PciRoot, ResourceModel) {
        let info = PciRootInfo {
            segment: 0,
            ecam_base: ecam,
            bus_start: 0,
            bus_end: 63,
        };
        let root = PciRoot::new(
            info,
            [
                Forwarded.io(0, 0x1_0000),
                Window.io(0x1000, 0xf000),
                Window.mmio(0x8000_0000, 0x7ec0_0000),
                Window.mmio(1 << 32, 1 << 32),
                Kept.mmio(TPM, 0x5000),
                Own.mmio(ecam, 64 << 20),
            ],
        )
        .unwrap();
        let mut pci = PciEcam::new([root.clone()]).unwrap();
        for &(base, size) in reserved {
            pci.reserve_io_range(base, size).unwrap();
        }
        let board = reserved
            .iter()
            .map(|&(base, size)| AddressRange::new(AddressSpace::Io, base, size).unwrap())
            .collect();
        let model = ResourceModel::of(
            &pci,
            [("\\_SB_.PCI0".into(), "\\_SB_.PDRC".into())],
            Vec::new(),
            Vec::new(),
            board,
        )
        .unwrap();
        (root, model)
    }

    /// The tables fstart emits for `root`, and an embedded controller with
    /// ports `ec`.
    fn dsdt(root: &PciRoot, ec: (u16, u8)) -> Vec<u8> {
        use fstart_acpi::Aml;
        use fstart_acpi::aml::{EISAName, IO, Name, ResourceTemplate};
        let device = |name, hid, crs: &[u8]| {
            let mut body = Vec::new();
            Name::new("_HID".into(), &EISAName::new(hid)).to_aml_bytes(&mut body);
            body.extend_from_slice(crs);
            fstart_acpi::aml_linker::device_vec(name, &body).unwrap()
        };
        let mut ports = Vec::new();
        Name::new(
            "_CRS".into(),
            &ResourceTemplate::new(vec![&IO::new(ec.0, ec.0, 1, ec.1)]),
        )
        .to_aml_bytes(&mut ports);
        let mut aml = device("PCI0", "PNP0A08", &fstart_acpi::pci_root::crs(root));
        aml.extend(fstart_acpi::pci_root::motherboard("PDRC", root).unwrap());
        aml.extend(device("EC00", "PNP0C09", &ports));
        fstart_acpi::platform::build_dsdt(&aml)
    }

    #[test]
    fn emitted_tables_must_say_what_the_platform_does() {
        let (root, model) = platform(ECAM, &[(0x1600, 0x20)]);
        let tables = dsdt(&root, (0x1600, 0x20));
        let summary = check_dsdt(&tables, Some(model)).unwrap();
        // Ports and memory below 4 GiB around what is taken, memory above.
        assert_eq!((summary.devices, summary.free), (3, Some(5)));

        // The chipset was programmed with its ECAM elsewhere.
        let (_, moved) = platform(ECAM - (64 << 20), &[(0x1600, 0x20)]);
        let error = check_dsdt(&tables, Some(moved)).unwrap_err();
        assert!(error.contains("PCI0 describes"), "{error}");
        assert!(error.contains("PDRC claims"), "{error}");

        // The embedded controller is described, but one port short, next to
        // it, or without the allocator knowing.
        let (_, model) = platform(ECAM, &[(0x1600, 0x20)]);
        let error = check_dsdt(&dsdt(&root, (0x1600, 0x1f)), Some(model)).unwrap_err();
        assert!(
            error.contains("no device claims all of LPC window I/O 0x1600-0x161f"),
            "{error}"
        );
        let (_, unreserved) = platform(ECAM, &[]);
        let error = check_dsdt(&tables, Some(unreserved)).unwrap_err();
        assert!(
            error.contains("EC00 claims I/O 0x1600-0x161f, where the PCI allocator may place"),
            "{error}"
        );
    }

    #[test]
    fn fixed_decodes_of_the_platform_may_not_overlap() {
        let (root, mut model) = platform(ECAM, &[]);
        let tables = dsdt(&root, (0x62, 1));
        // A fixed BAR on the last page of the TPM's registers.
        model.fixed_bars.extend(AddressRange::new(
            AddressSpace::Memory,
            TPM + 0x4000,
            0x1000,
        ));
        let error = check_dsdt(&tables, Some(model)).unwrap_err();
        assert!(
            error.contains("chipset range memory 0xfed40000-0xfed44fff overlaps fixed BAR"),
            "{error}"
        );
    }

    #[test]
    fn a_chipset_block_may_not_hide_a_device_nor_be_claimed_in_part() {
        let (root, mut model) = platform(ECAM, &[]);
        // The GPIO block of a PCH at 0x480, on the 8259's ELCR.
        let block = |first| AddressRange::new(AddressSpace::Io, first, 0x80).unwrap();
        model.chipset_io.push(block(0x480));
        let error = check_dsdt(&dsdt(&root, (0x4d0, 2)), Some(model.clone())).unwrap_err();
        assert!(
            error.contains("I/O block I/O 0x480-0x4ff covers I/O 0x4d0-0x4d1 of _SB_.EC00"),
            "{error}"
        );
        assert!(error.contains("no device claims all of"), "{error}");
        // The block is the device's own.
        check_dsdt(&dsdt(&root, (0x480, 0x80)), Some(model)).unwrap();
    }

    #[test]
    fn ports_the_aml_uses_must_be_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let check = |port: &str| {
            let asl = format!(
                "DefinitionBlock (\"\", \"DSDT\", 2, \"FSTART\", \"TEST\", 1) {{\n\
                 Scope (\\_SB) {{ OperationRegion (DLPC, SystemIO, {port}, 1)\n\
                 Device (COM1) {{ Name (_HID, EisaId (\"PNP0501\")) \
                 Name (_CRS, ResourceTemplate () {{ {COM1} }}) }} }} }}\n"
            );
            check_dsdt(&compile_asl(dir.path(), "dsdt", &asl), None)
        };
        assert_eq!(check("0x3FF").unwrap().regions, 1);
        let error = check("0x164C").unwrap_err();
        assert!(
            error.contains("no device claims I/O 0x164c-0x164c of operation region DLPC"),
            "{error}"
        );
    }

    #[test]
    fn a_range_can_end_its_address_space_but_not_leave_it() {
        let io = |first, size| AddressRange::new(AddressSpace::Io, first, size);
        let memory = |first, size| AddressRange::new(AddressSpace::Memory, first, size);
        assert!(io(0xffff, 1).is_some() && io(0xffff, 2).is_none());
        assert!(memory(u64::MAX, 1).is_some() && memory(u64::MAX, 2).is_none());
        assert!(memory(0, 0).is_none());
    }
}
