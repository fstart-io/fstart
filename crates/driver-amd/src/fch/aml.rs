// SPDX-License-Identifier: MIT OR Apache-2.0
//! ACPI devices of the FCH's MMIO controllers and of its ISA legacy
//! devices, as the vendors' DSDTs have them, and the FCH's ports and MMIO
//! no device claims; shared by every FCH (Sandstone, Taishan, Huashan).
//!
//! [`FchAcpi`] describes the controllers fstart leaves running, read back
//! from the hardware: the AMBA UARTs (`AMDI0020`) or their legacy COM
//! aliases (`PNP0501`), the I2C controllers (`AMDI0010`) and the GPIO
//! controller (`AMDI0030`). A controller is described when its DesignWare
//! component register answers (it is powered and decoded), its interrupt
//! is the PCI_INTR IOAPIC route fstart programmed, and a UART that the
//! legacy decode maps to a COM port is described as that port only. The
//! SP3 donor DSDTs (ACPI_SMM §3.7) carry the same objects with CRB-static
//! IRQs that disagree with the routes their own FCH code programs; HIDs,
//! MMIO and DMA blocks are taken from them as facts. PCI_INTR indices are
//! public (AMD PPR 55570 Table 71).
extern crate alloc;

use alloc::vec::Vec;
use fstart_acpi::aml_linker::device_vec;
use fstart_acpi::ivrs::{AcpiUid, DeviceEntry, Dte};
use fstart_acpi::{AmlError, BoundAmlFragment, acpi_dsl};
use heapless::Vec as HVec;

use super::smbus::SMBUS_IO;
use super::{ACPI_MMIO, HPET, SPI_BASE, irq, uart};
use crate::window::Window;

/// The GPIO banks in the ACPI MMIO.
pub const GPIO_BASE: u32 = ACPI_MMIO + 0x1500;
/// Path of the GPIO controller, [`gpio`].
pub const GPIO_PATH: &str = "\\_SB.GPIO";

/// The GPIO controller's MMIO: `length` bytes of GPIO banks from
/// [`GPIO_BASE`] and, on some FCHs, a second range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpioBanks {
    pub length: u32,
    /// A second `(base, length)` the controller owns.
    pub extra: Option<(u32, u32)>,
}

impl GpioBanks {
    /// Zeppelin and the SP3 FCHs: 0x300 bytes.
    pub const SP3: Self = Self {
        length: 0x300,
        extra: None,
    };
    /// Qilian (GIGABYTE MD25-CG0 DSDT `\_SB.GPIO`): 0x400 bytes and the
    /// remote GPIO block's `FED8_1200h`, 0x2C bytes.
    pub const QILIAN: Self = Self {
        length: 0x400,
        extra: Some((ACPI_MMIO + 0x1200, 0x2c)),
    };
}

impl Default for GpioBanks {
    fn default() -> Self {
        Self::SP3
    }
}

/// The GPIO controller `\_SB.GPIO` (`AMDI0030`): `length` bytes of GPIO
/// banks from [`GPIO_BASE`] (0x300 on Zeppelin and SP3, 0x400 on Picasso),
/// interrupting on the level-low, shared FCH IRQ `irq`.
pub fn gpio(irq: u8, length: u32) -> Result<Vec<u8>, AmlError> {
    gpio_banks(
        irq,
        &GpioBanks {
            length,
            extra: None,
        },
    )
}

/// [`gpio`] with the banks of [`GpioBanks`].
pub fn gpio_banks(irq: u8, banks: &GpioBanks) -> Result<Vec<u8>, AmlError> {
    let (irq, length) = (u64::from(irq), u64::from(banks.length));
    let mut body = Vec::new();
    match banks.extra {
        None => acpi_dsl! {
            Name("_HID", "AMDI0030");
            Name("_CID", "AMDI0030");
            Name("_UID", 0u8);
            Name("_CRS", ResourceTemplate {
                Interrupt(ResourceConsumer, Level, ActiveLow, Shared, #{dword irq});
                Memory32Fixed(ReadWrite, #{const dword GPIO_BASE}, #{dword length});
            });
        }
        .emit(&mut body)?,
        Some((base, size)) => {
            let (base, size) = (u64::from(base), u64::from(size));
            acpi_dsl! {
                Name("_HID", "AMDI0030");
                Name("_CID", "AMDI0030");
                Name("_UID", 0u8);
                Name("_CRS", ResourceTemplate {
                    Interrupt(ResourceConsumer, Level, ActiveLow, Shared, #{dword irq});
                    Memory32Fixed(ReadWrite, #{const dword GPIO_BASE}, #{dword length});
                    Memory32Fixed(ReadWrite, #{dword base}, #{dword size});
                });
            }
            .emit(&mut body)?
        }
    }
    device_vec("GPIO", &body)
}

/// A DesignWare I2C controller `name` (`AMDI0010`) at `base`, interrupting
/// on the edge-high FCH IRQ `irq`, with `body`: its timing and the devices
/// behind it.
pub fn i2c(name: &str, uid: u8, base: u32, irq: u8, body: &[u8]) -> Result<Vec<u8>, AmlError> {
    let (uid, base, irq) = (u64::from(uid), u64::from(base), u64::from(irq));
    let mut device = Vec::new();
    acpi_dsl! {
        Name("_HID", "AMDI0010");
        Name("_UID", #{byte uid});
        Name("_CRS", ResourceTemplate {
            Interrupt(ResourceConsumer, Edge, ActiveHigh, Exclusive, #{dword irq});
            Memory32Fixed(ReadWrite, #{dword base}, 0x1000u32);
        });
    }
    .emit(&mut device)?;
    device.extend_from_slice(body);
    device_vec(name, &device)
}

/// FCH I/O ports that no device object claims, `(port, length)`: the
/// legacy ranges, PCI_INTR, PMIO/SMBus index pairs, SMBus and ASF (the SP3
/// donors' `S900`, which lists the same set; 0x60/0x64 have length 0
/// there). The ACPI PM blocks are the SoC's to add.
pub const SYSTEM_IO: &[(u16, u8)] = &[
    (0x10, 0x10),
    (0x22, 0x1E),
    (0x63, 1),
    (0x65, 1),
    (0x67, 9),
    (0x72, 0x0E),
    (0x80, 1),
    (0x84, 3),
    (0x88, 1),
    (0x8C, 3),
    (0x90, 0x10),
    (0xA2, 0x1E),
    (0xB1, 1),
    (0xE0, 0x10),
    (0x40B, 1),
    (0x4D6, 1),
    (0x900, 0x10),
    (0x910, 0x10),
    // PCI_INTR index and data.
    (0xC00, 2),
    (0xC14, 1),
    (0xC50, 3),
    (0xC6C, 1),
    (0xC6F, 1),
    (0xCD0, 0x10),
    (SMBUS_IO, 0x10),
    (SMBUS_IO + 0x20, 0x20),
];

/// FCH MMIO that no device object claims, `(base, length)`: the ACPI MMIO
/// block around the GPIO banks the `GPIO` device owns, the `FEDC_0000h`
/// block, the SPI controller and the flash window (the SP3 donors' `S900`).
pub const SYSTEM_MMIO: &[(u32, u32)] = &[
    (ACPI_MMIO, GPIO_BASE - ACPI_MMIO),
    (GPIO_BASE + 0x400, 0xFED9_0000 - (GPIO_BASE + 0x400)),
    (0xFEDC_0000, 0x1000),
    (SPI_BASE, 0x1000),
    (0xFF00_0000, 0x0100_0000),
];

/// ISA legacy devices for the LPC bridge scope: PIC, DMA, PIT, RTC (no
/// IRQ 8: the HPET's legacy replacement owns it), speaker and the HPET.
pub fn lpc() -> Vec<u8> {
    acpi_dsl! {
        Device("PIC") {
            Name("_HID", EisaId("PNP0000"));
            Name("_CRS", ResourceTemplate {
                IO(0x20u16, 0x20u16, 0u8, 2u8);
                IO(0xA0u16, 0xA0u16, 0u8, 2u8);
                IO(0x4D0u16, 0x4D0u16, 0u8, 2u8);
                IRQNoFlags(2u8);
            });
        }
        Device("DMAC") {
            Name("_HID", EisaId("PNP0200"));
            Name("_CRS", ResourceTemplate {
                IO(0x00u16, 0x00u16, 0u8, 0x10u8);
                IO(0x81u16, 0x81u16, 0u8, 3u8);
                IO(0x87u16, 0x87u16, 0u8, 1u8);
                IO(0x89u16, 0x89u16, 0u8, 3u8);
                IO(0x8Fu16, 0x8Fu16, 0u8, 1u8);
                IO(0xC0u16, 0xC0u16, 0u8, 0x20u8);
            });
        }
        Device("TIMR") {
            Name("_HID", EisaId("PNP0100"));
            Name("_CRS", ResourceTemplate {
                IO(0x40u16, 0x40u16, 0u8, 4u8);
                IRQNoFlags(0u8);
            });
        }
        Device("RTC") {
            Name("_HID", EisaId("PNP0B00"));
            Name("_CRS", ResourceTemplate {
                IO(0x70u16, 0x70u16, 0u8, 2u8);
            });
        }
        Device("SPKR") {
            Name("_HID", EisaId("PNP0800"));
            Name("_CRS", ResourceTemplate {
                IO(0x61u16, 0x61u16, 0u8, 1u8);
            });
        }
        Device("HPET") {
            Name("_HID", EisaId("PNP0103"));
            Name("_UID", 0u8);
            Name("_CRS", ResourceTemplate {
                Memory32Fixed(ReadOnly, #{const dword HPET}, 0x400u32);
            });
        }
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpio_and_i2c() {
        let gpio = gpio(7, 0x300).unwrap();
        assert!(gpio.windows(8).any(|w| w == b"AMDI0030"));
        // Memory32Fixed: base 0xfed81500, length 0x300.
        let fixed = [0x86, 9, 0, 1, 0x00, 0x15, 0xd8, 0xfe, 0x00, 0x03, 0, 0];
        assert!(gpio.windows(12).any(|w| w == fixed));
        let i2c = i2c("I2CA", 0, 0xfedc_2000, 10, &[]).unwrap();
        assert!(i2c.windows(4).any(|w| w == b"I2CA"));
        assert!(i2c.windows(8).any(|w| w == b"AMDI0010"));
    }

    #[test]
    fn system_mmio_leaves_the_gpio_banks_out() {
        // The largest bank set, Picasso's.
        let gpio = u64::from(GPIO_BASE)..u64::from(GPIO_BASE + 0x400);
        assert!(SYSTEM_MMIO.iter().all(|&(b, l)| {
            let (b, l) = (u64::from(b), u64::from(l));
            b + l <= gpio.start || b >= gpio.end
        }));
        assert_eq!(
            SYSTEM_MMIO[..2],
            [(0xFED8_0000, 0x1500), (0xFED8_1900, 0xE700)]
        );
        assert!(lpc().windows(4).any(|name| name == b"HPET"));
    }
}

// ---- The controllers fstart leaves running ----

/// DesignWare component type register (`*_COMP_TYPE`, offset 0xFC); the
/// high half reads `"DW"` on a powered DesignWare block.
const DW_COMP_TYPE: u32 = 0xFC;
const DW_SIGNATURE: u32 = 0x4457;

/// PCI_INTR IOAPIC indices (PPR 55570 Table 71 index | 0x80).
const UART_INTR: [u8; 4] = [0xF4, 0xF5, 0xF8, 0xF9];
const I2C_INTR: [u8; 6] = [0xF0, 0xF1, 0xF2, 0xF3, 0xF6, 0xF7];
const GPIO_INTR: u8 = 0xE2;

/// UART `n`: MMIO block and its DMA block.
const UART_MMIO: [(u32, u32); 4] = [
    (0xFEDC_9000, 0xFEDC_7000),
    (0xFEDC_A000, 0xFEDC_8000),
    (0xFEDC_E000, 0xFEDC_C000),
    (0xFEDC_F000, 0xFEDC_D000),
];
const I2C_MMIO: [u32; 6] = [
    0xFEDC_2000,
    0xFEDC_3000,
    0xFEDC_4000,
    0xFEDC_5000,
    0xFEDC_6000,
    0xFEDC_B000,
];

/// The legacy ranges of [`uart::LEGACY_DECODE`]: bit `k` enables range `k`,
/// bits `8 + 2k` select the UART behind it (donor `CKST`/`COMn`).
const LEGACY_PORTS: [u16; 4] = [0x2E8, 0x2F8, 0x3E8, 0x3F8];
/// COM number of each legacy range (`_UID`/`_DDN`).
const LEGACY_COM: [u8; 4] = [4, 2, 3, 1];

/// A UART described by its MMIO (`AMDI0020`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uart {
    pub index: u8,
    pub irq: u8,
}

/// A UART reached through a legacy COM range (`PNP0501`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyCom {
    pub com: u8,
    pub port: u16,
    pub irq: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct I2c {
    pub index: u8,
    pub irq: u8,
}

/// What the FCH contributes to the DSDT.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FchAcpi {
    pub uarts: HVec<Uart, 4>,
    pub legacy: HVec<LegacyCom, 4>,
    pub i2c: HVec<I2c, 6>,
    /// GPIO controller interrupt (route of index 0xE2); `None` without a
    /// route.
    pub gpio_irq: Option<u8>,
    /// The GPIO controller's MMIO ([`GpioBanks::SP3`] unless the SoC says).
    pub gpio: GpioBanks,
}

/// Serialise a bound fragment, reporting a bad operand instead of panicking.
fn emit<const N: usize, const K: usize>(f: BoundAmlFragment<N, K>) -> Result<Vec<u8>, AmlError> {
    let mut v = Vec::new();
    f.emit(&mut v)?;
    Ok(v)
}

fn dw_present<M: Window>(mmio: &M, base: u32) -> bool {
    mmio.read32(base + DW_COMP_TYPE) >> 16 == DW_SIGNATURE
}

/// An ISA IRQ from a PCI_INTR route; 0x1F (and anything above 15) is
/// unrouted.
fn route<I: Window>(io: &I, index: u8) -> Option<u8> {
    Some(irq::read(io, index)).filter(|&r| r <= 15)
}

impl FchAcpi {
    /// Read the state the FCH tasks left: `mmio` reaches the physical FCH
    /// MMIO (`FEDCxxxx`, `FED8xxxx`), `io` the PCI_INTR ports.
    pub fn read<M: Window, I: Window>(mmio: &M, io: &I) -> Self {
        let decode = mmio.read16(uart::LEGACY_DECODE);
        let behind = |k: usize| (decode >> (8 + 2 * k)) as u8 & 3;
        let legacy_ranges = || (0..4).filter(move |&k| decode & (1 << k) != 0);
        let uart_irq = |n: u8| route(io, UART_INTR[usize::from(n)]);
        let mapped = |n: u8| legacy_ranges().any(|k| behind(k) == n);
        let powered = |n: u8| dw_present(mmio, UART_MMIO[usize::from(n)].0);
        Self {
            uarts: (0..4u8)
                .filter(|&n| powered(n) && !mapped(n))
                .filter_map(|n| uart_irq(n).map(|irq| Uart { index: n, irq }))
                .collect(),
            legacy: legacy_ranges()
                .filter(|&k| powered(behind(k)))
                .filter_map(|k| {
                    uart_irq(behind(k)).map(|irq| LegacyCom {
                        com: LEGACY_COM[k],
                        port: LEGACY_PORTS[k],
                        irq,
                    })
                })
                .collect(),
            i2c: (0..6u8)
                .filter(|&n| dw_present(mmio, I2C_MMIO[usize::from(n)]))
                .filter_map(|n| {
                    route(io, I2C_INTR[usize::from(n)]).map(|irq| I2c { index: n, irq })
                })
                .collect(),
            gpio_irq: route(io, GPIO_INTR),
            gpio: GpioBanks::SP3,
        }
    }

    /// The UARTs [`Self::sb_aml`] describes by their MMIO as IOMMU
    /// requesters, for a SoC whose IVRS lists them: each by the `_HID` and
    /// `_UID` of its device.
    pub fn uart_requesters(&self) -> Vec<DeviceEntry> {
        self.uarts.iter().map(|u| uart_requester(u.index)).collect()
    }

    /// Devices for `\_SB`: `FURn`/`COMn`, `I2Cx`, `GPIO`.
    pub fn sb_aml(&self) -> Result<Vec<u8>, AmlError> {
        let mut out = Vec::new();
        for u in &self.uarts {
            out.extend(uart(u.index, u.irq)?);
        }
        for c in &self.legacy {
            let body = emit(acpi_dsl! {
                Name("_HID", EisaId("PNP0501"));
                Name("_UID", #{byte c.com});
                Name("_CRS", ResourceTemplate {
                    IO(#{word c.port}, #{word c.port}, 1u8, 8u8);
                    Interrupt(ResourceConsumer, Edge, ActiveHigh, Exclusive, #{dword c.irq});
                });
            })?;
            out.extend(device_vec(&name("COM", b'0' + c.com), &body)?);
        }
        for i in &self.i2c {
            out.extend(i2c(
                &name("I2C", b'A' + i.index),
                i.index,
                I2C_MMIO[usize::from(i.index)],
                i.irq,
                &[],
            )?);
        }
        if let Some(irq) = self.gpio_irq {
            out.extend(gpio_banks(irq, &self.gpio)?);
        }
        Ok(out)
    }
}

/// FCH UART `index` (`AMDI0020`), `FUR0`-`FUR3`: its MMIO and DMA blocks,
/// interrupting on the edge-high FCH IRQ `irq`, with the 8250 properties
/// of its MMIO mode.
pub fn uart(index: u8, irq: u8) -> Result<Vec<u8>, AmlError> {
    let &(mmio, dma) = UART_MMIO
        .get(usize::from(index))
        .ok_or(AmlError::InvalidOperand)?;
    let body = emit(acpi_dsl! {
        Name("_HID", "AMDI0020");
        Name("_UID", #{byte index});
        Name("_DSD", Package(
            ToUUID("daffd814-6eba-4d8c-8a91-bc9bbf4aa301"),
            Package(
                Package("clock-frequency", #{const dword uart::MMIO_CLOCK_HZ}),
                Package("reg-shift", 2u8),
                Package("reg-io-width", 1u8),
            )
        ));
        Name("_CRS", ResourceTemplate {
            Interrupt(ResourceConsumer, Edge, ActiveHigh, Exclusive, #{dword irq});
            Memory32Fixed(ReadWrite, #{dword mmio}, 0x1000u32);
            Memory32Fixed(ReadWrite, #{dword dma}, 0x1000u32);
        });
    })?;
    device_vec(&name("FUR", b'0' + index), &body)
}

/// The ID the vendors' IVRS gives the requests of the FCH's UARTs: 00:14.5.
const UART_REQUESTER: u16 = fstart_pci::bdf(0, 0x14, 5);

/// The IVHD 40h entry of FCH UART `index` as [`uart`] describes it: its
/// `_HID` and `_UID`, passing LINT0 as in the vendors' IVRS. Theirs names
/// the four UARTs by path (`\_SB.FUR0`, UID format 2) instead, which is no
/// `_UID`: an OS that matches the `_UID`, as Linux does, then finds four
/// entries for one `_HID` and maps none of them.
fn uart_requester(index: u8) -> DeviceEntry {
    DeviceEntry::AcpiHid {
        device: UART_REQUESTER,
        hid: *b"AMDI0020",
        dte: Dte::LINT0_PASS::SET.value,
        uid: AcpiUid::Integer(index.into()),
    }
}

/// `prefix` plus one character (`FUR0`, `COM1`, `I2CA`).
fn name(prefix: &str, last: u8) -> alloc::string::String {
    let mut s = alloc::string::String::from(prefix);
    s.push(char::from(last));
    s
}

#[cfg(test)]
mod fch_acpi_tests {
    use super::*;
    use crate::fch::model::Mem;

    fn hw(decode: u16, powered_uarts: &[u8], powered_i2c: &[u8]) -> (Mem, Mem) {
        let mmio = Mem::default();
        mmio.put(uart::LEGACY_DECODE, 2, decode.into());
        powered_uarts
            .iter()
            .for_each(|&n| mmio.put(UART_MMIO[usize::from(n)].0 + DW_COMP_TYPE, 4, 0x4457_0110));
        powered_i2c
            .iter()
            .for_each(|&n| mmio.put(I2C_MMIO[usize::from(n)] + DW_COMP_TYPE, 4, 0x4457_0140));
        let io = Mem::ports();
        // Rome routes (FCH_SP3 §3.3 af70); everything else unrouted.
        (0..=255u32).for_each(|i| io.set_at(irq::DATA, i, 0x1F));
        [
            (0xE2, 7),
            (0xF0, 10),
            (0xF1, 11),
            (0xF4, 3),
            (0xF5, 4),
            (0xF8, 5),
            (0xF9, 12),
        ]
        .iter()
        .for_each(|&(i, r)| io.set_at(irq::DATA, i, r));
        (mmio, io)
    }

    #[test]
    fn powered_blocks_with_their_programmed_routes() {
        let (mmio, io) = hw(0, &[0, 1], &[0, 1]);
        let f = FchAcpi::read(&mmio, &io);
        assert_eq!(
            f.uarts.as_slice(),
            [Uart { index: 0, irq: 3 }, Uart { index: 1, irq: 4 }]
        );
        assert_eq!(
            f.i2c.as_slice(),
            [I2c { index: 0, irq: 10 }, I2c { index: 1, irq: 11 }]
        );
        assert!(f.legacy.is_empty());
        assert_eq!(f.gpio_irq, Some(7));
        let aml = f.sb_aml().unwrap();
        for n in [b"FUR0", b"FUR1", b"I2CA", b"I2CB", b"GPIO"] {
            assert!(aml.windows(4).any(|w| w == n));
        }
        assert!(!aml.windows(4).any(|w| w == b"FUR2"));
        for property in ["clock-frequency", "reg-shift", "reg-io-width"] {
            assert_eq!(
                aml.windows(property.len())
                    .filter(|w| *w == property.as_bytes())
                    .count(),
                f.uarts.len()
            );
        }
        assert_eq!(
            aml.windows(4)
                .filter(|w| *w == uart::MMIO_CLOCK_HZ.to_le_bytes())
                .count(),
            f.uarts.len()
        );
    }

    /// The requesters are the MMIO UARTs, each named as its device is.
    #[test]
    fn uart_requesters_name_the_described_uarts() {
        // UART1 is COM1 only (range 3 on, UART1 behind it).
        let (mmio, io) = hw(1 << 3 | 1 << 14, &[0, 1, 2], &[]);
        let f = FchAcpi::read(&mmio, &io);
        assert_eq!(
            f.uart_requesters(),
            [0, 2].map(|uid| DeviceEntry::AcpiHid {
                device: 0x00a5,
                hid: *b"AMDI0020",
                dte: 0x40,
                uid: AcpiUid::Integer(uid),
            })
        );
        for u in &f.uarts {
            let aml = uart(u.index, u.irq).unwrap();
            // Name (_UID, index)
            let uid = [0x08, b'_', b'U', b'I', b'D', 0x0a, u.index];
            assert!(aml.windows(8).any(|w| w == b"AMDI0020"));
            assert!(aml.windows(7).any(|w| w == uid));
        }
    }

    #[test]
    fn legacy_decoded_uart_is_only_a_com_port() {
        // Range 3 (3F8h, COM1) on, UART1 behind it.
        let (mmio, io) = hw(1 << 3 | 1 << 14, &[0, 1], &[]);
        let f = FchAcpi::read(&mmio, &io);
        assert_eq!(f.uarts.as_slice(), [Uart { index: 0, irq: 3 }]);
        assert_eq!(
            f.legacy.as_slice(),
            [LegacyCom {
                com: 1,
                port: 0x3F8,
                irq: 4
            }]
        );
        let aml = f.sb_aml().unwrap();
        assert!(aml.windows(4).any(|w| w == b"COM1"));
    }

    #[test]
    fn qilian_gpio_has_its_second_range() {
        let (mmio, io) = hw(0, &[], &[]);
        let f = FchAcpi {
            gpio: GpioBanks::QILIAN,
            ..FchAcpi::read(&mmio, &io)
        };
        let aml = f.sb_aml().unwrap();
        let banks = [0x86, 9, 0, 1, 0x00, 0x15, 0xd8, 0xfe, 0x00, 0x04, 0, 0];
        let remote = [0x86, 9, 0, 1, 0x00, 0x12, 0xd8, 0xfe, 0x2c, 0, 0, 0];
        assert!(aml.windows(12).any(|w| w == banks));
        assert!(aml.windows(12).any(|w| w == remote));
    }

    #[test]
    fn nothing_powered_gives_only_gpio() {
        let (mmio, io) = hw(0, &[], &[]);
        let f = FchAcpi::read(&mmio, &io);
        assert!(f.uarts.is_empty() && f.i2c.is_empty() && f.legacy.is_empty());
    }
}
