//! SPCR (Serial Port Console Redirection) for PL011 and 16550 UARTs.
//!
//! ACPI 6.5 / Microsoft SPCR spec. The upstream `acpi_tables` crate
//! only provides an SBI (RISC-V) constructor.

use core::num::NonZeroU32;

use acpi_tables::sdt::Sdt;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::{AcpiPath, WireGas};

const SDT_HEADER_LEN: usize = 36;
const NAMESPACE_OFFSET: usize = SDT_HEADER_LEN + core::mem::size_of::<SpcrBody>();

/// SPCR revision 4 fixed body, followed by a NUL-terminated namespace string.
#[repr(C)]
#[derive(Clone, Copy, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct SpcrBody {
    interface_type: u8,
    reserved: [u8; 3],
    base_address: WireGas,
    interrupt_type: u8,
    irq: u8,
    global_system_interrupt: U32,
    baud_rate: u8,
    parity: u8,
    stop_bits: u8,
    flow_control: u8,
    terminal_type: u8,
    language: u8,
    pci_device_id: U16,
    pci_vendor_id: U16,
    pci_bus: u8,
    pci_device: u8,
    pci_function: u8,
    pci_flags: U32,
    pci_segment: u8,
    clock_frequency: U32,
    precise_baud_rate: U32,
    namespace_string_length: U16,
    namespace_string_offset: U16,
}

const _: () = assert!(NAMESPACE_OFFSET == 88);

/// SPCR interface subtypes (ACPI DBG2 / SPCR spec).
#[expect(dead_code, reason = "the SPCR interface subtype table, kept whole")]
mod subtype {
    pub const FULLY_16550: u8 = 0;
    pub const ARM_PL011: u8 = 3;
    pub const ARM_SBSA_GENERIC: u8 = 0x0e;
    /// 16550-compatible with parameters defined in Generic Address Structure.
    pub const GENERIC_16550: u8 = 0x12;
}

/// SPCR permits a configured baud code or a precise rate, never both.
#[derive(Clone, Copy)]
enum Baud {
    AsIs,
    B9600,
    B19200,
    B57600,
    B115200,
    Precise(NonZeroU32),
}

impl Baud {
    const fn from_hz(hz: u32) -> Self {
        match hz {
            9600 => Self::B9600,
            19200 => Self::B19200,
            57600 => Self::B57600,
            115200 => Self::B115200,
            _ => match NonZeroU32::new(hz) {
                Some(rate) => Self::Precise(rate),
                None => Self::AsIs,
            },
        }
    }

    const fn fields(self) -> (u8, U32) {
        match self {
            Self::AsIs => (0, U32::ZERO),
            Self::B9600 => (3, U32::ZERO),
            Self::B19200 => (4, U32::ZERO),
            Self::B57600 => (6, U32::ZERO),
            Self::B115200 => (7, U32::ZERO),
            Self::Precise(rate) => (0, U32::new(rate.get())),
        }
    }
}

/// Build an SPCR table for an ARM PL011 UART.
///
/// # Arguments
///
/// * `base_addr` — Physical MMIO base address of the PL011 peripheral.
/// * `gsiv` — GIC System Interrupt Vector for the UART.
pub fn build_spcr_pl011(base_addr: u64, gsiv: u32) -> Sdt {
    // SystemMemory, 8 bits, byte access; ARM GIC interrupt.
    build_body(
        SpcrBody::new(
            subtype::ARM_PL011,
            WireGas::new(0, 8, 0, 1, base_addr),
            (0x08, 0, gsiv),
            Baud::B115200,
        ),
        ".",
    )
}

/// Build an SPCR table for a 16550 at I/O port `port` on ISA IRQ `irq`
/// (dual 8259 and I/O APIC interrupt, GSI = IRQ), 115200 8N1.
pub fn build_spcr_16550_io(port: u16, irq: u8) -> Sdt {
    build_16550_io(port, irq, Baud::B115200, ".")
}

/// Build an SPCR for a port-I/O 16550 that has an ACPI namespace device.
/// The ISA IRQ must map to the same GSI in the platform's MADT.
pub fn build_spcr_16550_io_named(port: u16, irq: u8, baud: u32, namespace: &AcpiPath) -> Sdt {
    build_16550_io(port, irq, Baud::from_hz(baud), namespace.as_str())
}

fn build_16550_io(port: u16, irq: u8, baud: Baud, namespace: &str) -> Sdt {
    build_body(
        SpcrBody::new(
            subtype::FULLY_16550,
            WireGas::new(1, 8, 0, 1, port.into()),
            (0x01 | 0x02, irq, irq.into()),
            baud,
        ),
        namespace,
    )
}

/// Generic 16550 MMIO, 32-bit registers at four-byte stride, polling.
/// Used by AMD's AMDI0020 UART; this is not the port-I/O 16550 subtype.
pub fn build_spcr_16550_mmio32(base: u64, clock: u32) -> Sdt {
    let mut body = SpcrBody::new(
        subtype::GENERIC_16550,
        WireGas::new(0, 32, 0, 3, base),
        (0, 0, 0),
        Baud::B115200,
    );
    body.clock_frequency = U32::new(clock);
    build_body(body, ".")
}

impl SpcrBody {
    const fn new(
        interface_type: u8,
        base_address: WireGas,
        (interrupt_type, irq, gsi): (u8, u8, u32),
        baud: Baud,
    ) -> Self {
        let (baud_rate, precise_baud_rate) = baud.fields();
        Self {
            interface_type,
            reserved: [0; 3],
            base_address,
            interrupt_type,
            irq,
            global_system_interrupt: U32::new(gsi),
            baud_rate,
            parity: 0,
            stop_bits: 1,
            flow_control: 0,
            terminal_type: 0,
            language: 0,
            pci_device_id: U16::new(0xFFFF),
            pci_vendor_id: U16::new(0xFFFF),
            pci_bus: 0,
            pci_device: 0,
            pci_function: 0,
            pci_flags: U32::ZERO,
            pci_segment: 0,
            clock_frequency: U32::ZERO,
            precise_baud_rate,
            namespace_string_length: U16::ZERO,
            namespace_string_offset: U16::new(NAMESPACE_OFFSET as u16),
        }
    }
}

fn build_body(mut body: SpcrBody, namespace: &str) -> Sdt {
    let namespace_len = namespace.len() + 1;
    body.namespace_string_length = U16::new(namespace_len as u16);
    let mut sdt = Sdt::new(
        *b"SPCR",
        (NAMESPACE_OFFSET + namespace_len) as u32,
        4, // SPCR revision 4
        crate::OEM_ID,
        crate::OEM_TABLE_ID,
        crate::OEM_REVISION,
    );
    sdt.write_bytes(SDT_HEADER_LEN, body.as_bytes());
    // Sdt::new zero-initializes the trailing NUL.
    sdt.write_bytes(NAMESPACE_OFFSET, namespace.as_bytes());
    sdt
}

#[cfg(test)]
mod tests {
    use super::*;
    use acpi_tables::Aml;
    use alloc::vec::Vec;

    #[test]
    fn test_spcr_pl011() {
        let spcr = build_spcr_pl011(0x6000_0000, 33);

        let mut bytes = Vec::new();
        spcr.to_aml_bytes(&mut bytes);

        // Verify checksum
        let sum = bytes.iter().fold(0u8, |acc, x| acc.wrapping_add(*x));
        assert_eq!(sum, 0, "SPCR checksum failed");

        // Verify size
        assert_eq!(bytes.len(), 90);

        // Verify signature
        assert_eq!(&bytes[0..4], b"SPCR");

        // Verify interface type = PL011
        assert_eq!(bytes[36], 3);

        // Verify base address
        assert_eq!(
            u64::from_le_bytes(bytes[44..52].try_into().unwrap()),
            0x6000_0000
        );

        // Verify GSI
        assert_eq!(u32::from_le_bytes(bytes[54..58].try_into().unwrap()), 33);

        // Verify baud rate = 115200
        assert_eq!(bytes[58], 7);
    }

    #[test]
    fn com1() {
        let mut bytes = Vec::new();
        build_spcr_16550_io(0x3f8, 4).to_aml_bytes(&mut bytes);
        assert_eq!(bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
        assert_eq!((bytes[36], bytes[40]), (0, 1));
        assert_eq!(u64::from_le_bytes(bytes[44..52].try_into().unwrap()), 0x3f8);
        assert_eq!((bytes[52], bytes[53]), (3, 4));
        assert_eq!(u32::from_le_bytes(bytes[54..58].try_into().unwrap()), 4);
        let len = usize::from(u16::from_le_bytes(bytes[84..86].try_into().unwrap()));
        let offset = usize::from(u16::from_le_bytes(bytes[86..88].try_into().unwrap()));
        assert_eq!(&bytes[offset..offset + len], b".\0");
    }
}
