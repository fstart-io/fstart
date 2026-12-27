//! General-purpose event wiring: a device's `_PRW` and the `\_GPE._Lxx` /
//! `_Exx` method that notifies the devices sharing one GPE (ACPI 6.5
//! §5.6.4, §7.3.13).
//!
//! The usual chipset pattern: PCIe/PME wake of several bridges lands on one
//! GPE, each bridge declares it in `_PRW`, and the GPE handler sends Device
//! Wake (`Notify(dev, 2)`) to all of them so the OS checks their PME status.

extern crate alloc;

use alloc::format;
use alloc::vec::Vec;

use acpi_tables::Aml;
use acpi_tables::aml::{Method, Name, Notify, PackageBuilder, Path, Scope};

/// Notify value for Device Wake.
const DEVICE_WAKE: u8 = 2;

/// `Name(_PRW, Package { gpe, sleep_state })`: the device can wake the
/// system through `gpe` from `sleep_state` or shallower.
pub fn prw(gpe: u8, sleep_state: u8) -> Vec<u8> {
    let mut package = PackageBuilder::new();
    package.add_element(&gpe);
    package.add_element(&sleep_state);
    let mut bytes = Vec::new();
    Name::new(Path::new("_PRW"), &package).to_aml_bytes(&mut bytes);
    bytes
}

/// `Scope(\_GPE) { Method(_Lgg) { Notify(target, 2) ... } }` (`_Egg` when
/// `edge`). `targets` are absolute ACPI paths. Empty without targets.
pub fn notify_wake(gpe: u8, edge: bool, targets: &[&str]) -> Vec<u8> {
    if targets.is_empty() {
        return Vec::new();
    }
    let method = format!("_{}{:02X}", if edge { 'E' } else { 'L' }, gpe);
    let paths: Vec<Path> = targets.iter().map(|t| Path::new(t)).collect();
    let notifies: Vec<Notify> = paths.iter().map(|p| Notify::new(p, &DEVICE_WAKE)).collect();
    let body: Vec<&dyn Aml> = notifies.iter().map(|n| n as &dyn Aml).collect();
    let handler = Method::new(Path::new(&method), 0, false, body);
    let mut bytes = Vec::new();
    Scope::new(Path::new("\\_GPE"), alloc::vec![&handler]).to_aml_bytes(&mut bytes);
    bytes
}
