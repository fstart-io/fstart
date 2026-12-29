//! ACPI-only device builders for hardware without fstart drivers.
//!
//! These structs produce DSDT device AML without going through the
//! `AcpiDevice` trait, since they have no associated driver struct.

extern crate alloc;

pub mod i2c;
mod ipmi;
pub mod tpm;
pub use ipmi::IpmiKcsAcpi;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use acpi_tables::Aml;
use acpi_tables::aml::{
    AddressSpace, AddressSpaceCacheable, Device, IO, Interrupt, Memory32Fixed, Name,
    ResourceTemplate,
};

// ---------------------------------------------------------------------------
// Auto-width MMIO descriptor — picks 32-bit vs 64-bit based on address range
// ---------------------------------------------------------------------------

/// MMIO resource descriptor with automatic width selection.
///
/// Mirrors coreboot's `acpigen_resource_mmio()` pattern: if the entire
/// region fits below 4 GiB, emit a compact `Memory32Fixed` descriptor;
/// otherwise emit a `QWordMemory` address space descriptor.
enum MmioDescriptor {
    /// 32-bit fixed memory range (ACPI tag `0x86`).
    Fixed32(Memory32Fixed),
    /// 64-bit memory address space (ACPI tag `0x8A`).
    QWord(AddressSpace<u64>),
}

fn resource_end(base: u64, size: u64) -> u64 {
    size.checked_sub(1)
        .and_then(|span| base.checked_add(span))
        .expect("empty or overflowing MMIO resource range")
}

impl MmioDescriptor {
    /// Create an MMIO descriptor for the given base address and size.
    ///
    /// Uses `Memory32Fixed` when the region fits entirely below 4 GiB,
    /// `QWordMemory` otherwise.
    fn new(base: u64, size: u64) -> Self {
        let end = resource_end(base, size);
        if end < (1u64 << 32) && size <= u64::from(u32::MAX) {
            MmioDescriptor::Fixed32(Memory32Fixed::new(true, base as u32, size as u32))
        } else {
            MmioDescriptor::QWord(AddressSpace::<u64>::new_memory(
                AddressSpaceCacheable::NotCacheable,
                true,
                base,
                end,
                None,
            ))
        }
    }
}

impl Aml for MmioDescriptor {
    fn to_aml_bytes(&self, sink: &mut dyn acpi_tables::AmlSink) {
        match self {
            Self::Fixed32(m) => m.to_aml_bytes(sink),
            Self::QWord(q) => q.to_aml_bytes(sink),
        }
    }
}

// ---------------------------------------------------------------------------
// GenericAcpi — multiple MMIO/PIO regions + optional interrupt
// ---------------------------------------------------------------------------

/// A generic device for ACPI table generation.
///
/// Produces a DSDT device node with `_HID`, `_UID`, and `_CRS` containing
/// one or more MMIO/PIO resource descriptors and an optional extended
/// interrupt.
///
/// MMIO regions above 4 GiB automatically use a `QWordMemory` descriptor;
/// regions that fit below 4 GiB use a compact `Memory32Fixed` descriptor.
pub struct GenericAcpi<'a> {
    /// ACPI namespace name (e.g., "DEV0").
    pub name: &'a str,
    /// ACPI `_HID` value (e.g., "ACPI0007").
    pub hid: &'a str,
    /// Hardware resources (MMIO regions, Port I/O ranges).
    pub resources: &'a [fstart_core::acpi::AcpiResource],
    /// Interrupt GSIV (optional).
    pub gsiv: Option<u32>,
    /// Trigger, polarity and sharing of `gsiv`.
    pub interrupt_flags: fstart_core::acpi::AcpiInterruptFlags,
}

impl GenericAcpi<'_> {
    /// Produce AML bytes for this device's DSDT entry.
    pub fn dsdt_aml(&self) -> Vec<u8> {
        let hid_str: String = String::from(self.hid);
        let hid = Name::new("_HID".into(), &hid_str);
        let uid = Name::new("_UID".into(), &0u32);

        // Build resource descriptors for each MMIO/PIO region.
        let mut mmio_descs: Vec<MmioDescriptor> = Vec::new();
        let mut pio_descs: Vec<IO> = Vec::new();

        for res in self.resources {
            match *res {
                fstart_core::acpi::AcpiResource::Mmio { base, size } => {
                    mmio_descs.push(MmioDescriptor::new(base, size));
                }
                fstart_core::acpi::AcpiResource::Pio { base, size } => {
                    pio_descs.push(IO::new(
                        base,
                        base,
                        0,
                        u8::try_from(size).expect("PIO resource length exceeds Byte field"),
                    ));
                }
            }
        }

        // Collect all resource references for the ResourceTemplate.
        let mut crs_children: Vec<&dyn Aml> = Vec::new();
        for m in &mmio_descs {
            crs_children.push(m);
        }
        for p in &pio_descs {
            crs_children.push(p);
        }

        let irq;
        if let Some(gsiv) = self.gsiv {
            irq = Interrupt::new(
                true,
                self.interrupt_flags.edge_triggered,
                self.interrupt_flags.active_low,
                self.interrupt_flags.shared,
                gsiv,
            );
            crs_children.push(&irq);
        }

        let crs = ResourceTemplate::new(crs_children);
        let crs_name = Name::new("_CRS".into(), &crs);
        let dev = Device::new(self.name.into(), vec![&hid, &uid, &crs_name]);

        let mut bytes = Vec::new();
        dev.to_aml_bytes(&mut bytes);
        bytes
    }
}

/// Standard i8042 PnP nodes, independent of whether an EC or a SuperIO hosts
/// the controller. The mouse shares the keyboard's ports and owns only IRQ12
/// (or the explicitly supplied IRQ).
pub fn i8042_aml(
    data_port: u16,
    command_port: u16,
    keyboard_irq: u8,
    mouse_irq: Option<u8>,
) -> Vec<u8> {
    i8042_aml_with_ids(
        [data_port, command_port],
        keyboard_irq,
        mouse_irq,
        ["PNP0303", "PNP0F13"],
    )
}

/// [`i8042_aml`] with the EISA IDs of the keyboard and the mouse (coreboot
/// `CONFIG_PS2K_EISAID` and `CONFIG_PS2M_EISAID`), such as a ThinkPad's
/// `LEN0018` TrackPoint. Both stay compatible with the standard devices.
pub fn i8042_aml_with_ids(
    [data_port, command_port]: [u16; 2],
    keyboard_irq: u8,
    mouse_irq: Option<u8>,
    [keyboard_hid, mouse_hid]: [&str; 2],
) -> Vec<u8> {
    let mut aml = ps2_device(
        "PS2K",
        keyboard_hid,
        "PNP030B",
        &[data_port, command_port],
        keyboard_irq,
    );
    if let Some(irq) = mouse_irq {
        aml.extend(ps2_device("PS2M", mouse_hid, "PNP0F13", &[], irq));
    }
    aml
}

fn ps2_device(name: &str, hid: &str, cid: &str, ports: &[u16], irq: u8) -> Vec<u8> {
    assert!(irq < 16, "invalid ISA IRQ");
    let mut resources = Vec::new();
    for &port in ports {
        IO::new(port, port, 1, 1).to_aml_bytes(&mut resources);
    }
    // IRQ descriptor: a mask of the lines, then edge, active high, exclusive.
    let [low, high] = (1u16 << irq).to_le_bytes();
    resources.extend([0x23, low, high, 0x01]);

    let (hid, cid) = (crate::eisa_id(hid), crate::eisa_id(cid));
    let mut body: Vec<u8> = fstart_acpi_macros::acpi_dsl! {
        Name("_HID", #{dword hid});
        Name("_CID", #{dword cid});
        Name("_UID", 0u32);
    }
    .into();
    Name::new(
        "_CRS".into(),
        &ResourceTemplate::new(vec![&crate::RawAml(&resources)]),
    )
    .to_aml_bytes(&mut body);
    body.extend_from_slice(&fstart_acpi_macros::acpi_dsl! {
        Method("_STA", 0, NotSerialized) { Return(0x0Fu32); }
    });
    crate::aml_linker::device_vec(name, &body).expect("PS/2 device emission")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_that_looks_like_an_irq_descriptor_stays_an_id() {
        // AAC0100 encodes as 04 23 01 00, with an IRQ descriptor's first bytes.
        let id = crate::eisa_id("AAC0100").to_le_bytes();
        let aml = i8042_aml_with_ids([0x60, 0x64], 1, Some(12), ["AAC0100", "AAC0100"]);
        let count = |bytes: &[u8]| aml.windows(bytes.len()).filter(|w| *w == bytes).count();
        assert_eq!(id, [0x04, 0x23, 0x01, 0x00]);
        assert_eq!(count(&id), 2);
        assert_eq!(count(&[0x23, 0x02, 0x00, 0x01]), 1);
        assert_eq!(count(&[0x23, 0x00, 0x10, 0x01]), 1);
    }

    #[test]
    #[should_panic(expected = "three capital letters")]
    fn a_lower_case_id_is_refused() {
        let _ = crate::eisa_id("len0071");
    }

    #[test]
    fn generic_device_uses_explicit_irq_attributes() {
        use fstart_core::acpi::AcpiInterruptFlags;
        for (flags, byte) in [
            (AcpiInterruptFlags::default(), 0x01),
            (
                AcpiInterruptFlags {
                    active_low: true,
                    ..Default::default()
                },
                0x05,
            ),
            (
                AcpiInterruptFlags {
                    edge_triggered: true,
                    shared: true,
                    ..Default::default()
                },
                0x0b,
            ),
        ] {
            let aml = GenericAcpi {
                name: "DEV0",
                hid: "TEST0001",
                resources: &[],
                gsiv: Some(5),
                interrupt_flags: flags,
            }
            .dsdt_aml();
            assert!(
                aml.windows(9)
                    .any(|w| w == [0x89, 6, 0, byte, 1, 5, 0, 0, 0])
            );
        }
    }

    #[test]
    fn mmio_limits_do_not_wrap_or_truncate() {
        assert!(matches!(
            MmioDescriptor::new(0, 1u64 << 32),
            MmioDescriptor::QWord(_)
        ));
        assert!(matches!(
            MmioDescriptor::new(u64::MAX, 1),
            MmioDescriptor::QWord(_)
        ));
        for (base, size) in [(1, 0), (u64::MAX, 2)] {
            assert!(std::panic::catch_unwind(|| MmioDescriptor::new(base, size)).is_err());
        }
    }
}
