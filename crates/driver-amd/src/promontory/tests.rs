// SPDX-License-Identifier: MIT OR Apache-2.0

use core::cell::{Cell, RefCell};
use std::{collections::BTreeMap, fmt::Write};

use super::{
    program,
    window::{PtWindow, SataAccess},
    *,
};

#[derive(Default)]
struct TraceModel {
    indirect: RefCell<BTreeMap<u32, u8>>,
    // femu does not model SATA indirect registers: its four data lanes latch
    // independently of the address. Reproduce that readback, not a hardware reset.
    sata_data: Cell<[u8; 4]>,
    download: Cell<Option<Download>>,
    enabled: Cell<bool>,
    writes: RefCell<String>,
}

#[derive(Clone, Copy)]
struct Download {
    address: u16,
    count: usize,
    checksum: u32,
}

impl TraceModel {
    fn sata_select(&self, index: u16) -> usize {
        writeln!(self.writes.borrow_mut(), "SATA e0/4 {:x}", index & !3).unwrap();
        usize::from(index & 3)
    }

    fn write_sata<const W: usize>(&self, index: u16, bytes: [u8; W], value: u32) {
        let lane = self.sata_select(index);
        writeln!(
            self.writes.borrow_mut(),
            "SATA {:x}/{W} {value:x}",
            0xe4 + lane
        )
        .unwrap();
        let mut data = self.sata_data.get();
        data[lane..lane + W].copy_from_slice(&bytes);
        self.sata_data.set(data);
    }
}

impl PtWindow for TraceModel {
    fn byte(&self, index: u32) -> Result<u8, Error> {
        Ok(self
            .indirect
            .borrow()
            .get(&index)
            .copied()
            .unwrap_or_default())
    }
    fn write_byte(&self, index: u32, value: u8) -> Result<(), Error> {
        self.indirect.borrow_mut().insert(index, value);
        writeln!(self.writes.borrow_mut(), "PT {index:05x} {value:x}").unwrap();
        Ok(())
    }
    fn latch_byte(&self, index: u32, value: u8) -> Result<(), Error> {
        PtWindow::write_byte(self, index, value)
    }
    fn idle(&self) -> Result<(), Error> {
        Ok(())
    }
    fn download_mode(&self, enable: bool) {
        self.enabled.set(enable);
    }
    fn start_bank(&self, address: u16) -> Result<(), Error> {
        assert!(self.enabled.get());
        assert!(self.download.get().is_none_or(|d| d.count == 0x4000));
        self.download.set(Some(Download {
            address,
            count: 0,
            checksum: 0,
        }));
        writeln!(self.writes.borrow_mut(), "BANK {address:x}").unwrap();
        Ok(())
    }
    fn download_dword(&self, next: u16, value: u32) -> Result<(), Error> {
        let mut d = self.download.get().unwrap();
        assert!(self.enabled.get());
        assert_eq!(next, d.address.wrapping_add(2));
        d.address = next;
        d.count += 1;
        d.checksum = d.checksum.rotate_left(5).wrapping_add(value);
        self.download.set(Some(d));
        if d.count == 0x4000 {
            writeln!(
                self.writes.borrow_mut(),
                "STREAM {:x} {:08x}",
                d.count,
                d.checksum
            )
            .unwrap();
        }
        Ok(())
    }
}

impl SataAccess for TraceModel {
    fn byte(&self, index: u16) -> u8 {
        self.sata_data.get()[self.sata_select(index)]
    }
    fn write_byte(&self, index: u16, value: u8) {
        self.write_sata(index, [value], value.into());
    }
    fn write_word(&self, index: u16, value: u16) {
        self.write_sata(index, value.to_le_bytes(), value.into());
    }
    fn capability(&self) -> u32 {
        self.sata_select(0xd00);
        u32::from_le_bytes(self.sata_data.get())
    }
    fn write_capability(&self, value: u32) {
        self.write_sata(0xd00, value.to_le_bytes(), value);
    }
}

/// The ordered expectation comes from the actual vendor cold boot, not from
/// driver output. Set `FSTART_MS7B90_ROM` to the vendor E7B90AMS.1G0 ROM to
/// also run the firmware stream check without redistributing the binary.
#[test]
fn promontory_matches_msi_boot1() {
    let preload = Preload {
        key: 0x1234_5678,
        port_enable: [0x1e, 0x1e, 0x7e],
        b51c_bit3: false,
        c51f_ports: 0,
    };
    let matisse = TraceModel::default();
    program::preload(&matisse, 0x43d5, 0x0087_0f10, &preload).unwrap();
    // vmts boot 1 is otherwise byte-for-byte identical for this program.
    let matisse_write = matisse.writes.borrow();
    assert_eq!(
        matisse_write
            .lines()
            .filter(|write| write.starts_with("PT 0c51c "))
            .collect::<Vec<_>>(),
        ["PT 0c51c 1"]
    );

    let model = TraceModel::default();
    program::preload(&model, 0x43d5, 0x00a2_0f10, &preload).unwrap();
    let rom = std::env::var_os("FSTART_MS7B90_ROM");
    if let Some(path) = &rom {
        let bytes = std::fs::read(path).unwrap();
        let firmware = Firmware::parse(&bytes).unwrap();
        assert!(matches!(
            Firmware::parse(&bytes[..0x1c00b]),
            Err(Error::InvalidImage)
        ));
        program::upload(&model, firmware).unwrap();
        assert!(!model.enabled.get());
    }
    program::configure_usb(
        &model,
        &UsbPolicy {
            gen1: true,
            gen2: true,
            equalization: true,
            redriver: true,
            reg_6d_bit5: true,
            enabled_ports: 0xff,
            phy_9a: [[0xf0, 0xf0, 0x14, 0x13, 0x04, 0x09]; 2],
            phy_bcd: [[0xf0, 0x14, 0xf0, 0x1c]; 3],
            equalizer: [[0x1d, 0xd4, 0x41]; 4],
            indexed_port_tuning: [[0, 0x24, 0x38, 6]; 8],
        },
    )
    .unwrap();
    program::configure_sata(
        &model,
        &SataPolicy {
            mode: SataMode::Ahci,
            enabled_ports: 0xff,
            devslp: [DevSlp::Disabled; 2],
            dc8_bit3_ports: 0,
            d0a_bit0: false,
            d0a_bit1: false,
            d00_bit26: true,
            d00_bit13: true,
            d00_bit14: true,
        },
    );
    program::finish(&model).unwrap();
    let expected = include_str!("v5950_boot1.writes")
        .lines()
        .filter(|line| {
            !line.starts_with('#')
                && (rom.is_some()
                    || !line.starts_with("PT 050")
                        && !line.starts_with("BANK")
                        && !line.starts_with("STREAM"))
        })
        .collect::<Vec<_>>();
    let writes = model.writes.borrow();
    let actual = writes.lines().collect::<Vec<_>>();
    for (n, (seen, expected)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(seen, expected, "ordered boot-1 write {n}");
    }
    assert_eq!(actual.len(), expected.len());
    println!(
        "{} ordered PT/SATA writes and bank summaries match boot 1 (firmware stream: {})",
        actual.len(),
        if rom.is_some() {
            "checked"
        } else {
            "not requested"
        }
    );
}
