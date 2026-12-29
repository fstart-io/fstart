// SPDX-License-Identifier: MIT OR Apache-2.0

extern crate alloc;

use alloc::vec::Vec;

use fstart_acpi::ivrs::{DeviceEntry, Dte, IvrsConfig, Variety, build_ivrs};
use fstart_driver_amd::nbio::iommu::CAPABILITY;
use fstart_pci::bdf;

use super::fixed::GsiWindow;
use super::{Inputs, Iommu, RootBridgeAcpi};

/// FCH device that issues the FCH IOAPIC and HPET requests: 00:14.0.
const FCH_SOURCE: u16 = bdf(0, 0x14, 0);

/// The device entries of the IOMMU of root bridge `index`: its own root
/// bridge's, then those of the root bridges it hosts
/// ([`RootBridgeAcpi::iommu_host`]; S4056 V241 Turin `AmdNbioDxe`
/// `NbioCreateIvhd` `cb64`: a range and the NBIO IOAPIC of the IOHC at
/// `RBIndex + 4` too).
pub(super) fn devices(inputs: &Inputs, index: usize, windows: &[GsiWindow]) -> Vec<DeviceEntry> {
    let hosted = inputs
        .root_bridges
        .iter()
        .enumerate()
        .filter(|(i, rb)| *i != index && rb.iommu.is_none() && rb.iommu_host == Some(index))
        .flat_map(|(i, _)| own_devices(inputs, i, windows));
    own_devices(inputs, index, windows)
        .into_iter()
        .chain(hosted)
        .collect()
}

fn own_devices(inputs: &Inputs, index: usize, windows: &[GsiWindow]) -> Vec<DeviceEntry> {
    let rb = &inputs.root_bridges[index];
    let buses = rb.root.buses();
    // The FCH IOAPIC passes ExtINT, NMI, INIT and LINT0/1 (legacy 8259 and
    // NMI routing through the IOMMU).
    let legacy = Dte::INIT_PASS::SET
        + Dte::EXT_INT_PASS::SET
        + Dte::NMI_PASS::SET
        + Dte::LINT0_PASS::SET
        + Dte::LINT1_PASS::SET;
    // Start at the RCEC (e.g. bus:00.3 on Genoa/Siena/Turin) when present so
    // IOMMU interrupt remapping covers it; otherwise start at bus:01.0 (SP3/ZP).
    let default_start = bdf(*buses.start(), 1, 0);
    let start = match inputs.soc.rcec {
        Some((dev, func)) => bdf(*buses.start(), dev, func).min(default_start),
        None => default_start,
    };
    let range = DeviceEntry::Range {
        start,
        end: bdf(*buses.end(), 0x1f, 7),
        dte: 0,
    };
    let nbio_ioapic =
        windows
            .iter()
            .find(|w| w.bridge == Some(index))
            .map(|w| DeviceEntry::Special {
                variety: Variety::IoApic,
                handle: w.id,
                source: bdf(*buses.start(), 0, 1),
                dte: 0,
            });
    let fch = windows
        .iter()
        .find(|w| w.bridge.is_none())
        .filter(|_| rb.fch)
        .into_iter()
        .flat_map(|w| {
            [
                DeviceEntry::Special {
                    variety: Variety::IoApic,
                    handle: w.id,
                    source: FCH_SOURCE,
                    dte: legacy.value,
                },
                DeviceEntry::Special {
                    variety: Variety::Hpet,
                    handle: 0,
                    source: FCH_SOURCE,
                    dte: 0,
                },
            ]
        });
    let soc = inputs.ivrs_devices.iter().copied().filter(|_| rb.fch);
    core::iter::once(range)
        .chain(nbio_ioapic)
        .chain(fch)
        .chain(soc)
        .collect()
}

pub fn ivrs(inputs: &Inputs, windows: &[GsiWindow]) -> Option<Vec<u8>> {
    let iommus: Vec<(usize, &RootBridgeAcpi, Iommu)> = inputs
        .root_bridges
        .iter()
        .enumerate()
        .filter_map(|(index, rb)| Some((index, rb, rb.iommu?)))
        .collect();
    let entries: Vec<Vec<DeviceEntry>> = iommus
        .iter()
        .map(|&(index, ..)| devices(inputs, index, windows))
        .collect();
    let blocks: Vec<fstart_acpi::ivrs::Iommu> = iommus
        .iter()
        .zip(&entries)
        .map(|(&(_, rb, iommu), devices)| fstart_acpi::ivrs::Iommu {
            device_id: bdf(*rb.root.buses().start(), 0, 2),
            capability_offset: CAPABILITY,
            segment: rb.root.info().segment,
            base: iommu.base,
            registers: iommu.registers,
            devices,
            ivmds: &[],
        })
        .collect();
    build_ivrs(&IvrsConfig {
        iommus: &blocks,
        acpi_hid: inputs
            .ivrs_devices
            .iter()
            .any(|entry| matches!(entry, DeviceEntry::AcpiHid { .. })),
        ivmds: &[],
    })
}
