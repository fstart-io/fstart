// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{
    Error, Firmware,
    window::{PtWindow, SataAccess},
};

pub struct Policy {
    pub preload: Preload,
    pub usb: UsbPolicy,
    pub sata: SataPolicy,
}

pub struct Preload {
    /// Value written twice to the key at a520h and once to a51ch.
    pub key: u32,
    /// Packed `b520h..b522h` fields for the fitted DID. Each layout is
    /// described by `preload`. This is the encoded PT policy, not PCI config.
    pub port_enable: [u8; 3],
    pub b51c_bit3: bool,
    pub c51f_ports: u8,
}

pub struct UsbPolicy {
    pub gen1: bool,
    pub gen2: bool,
    pub equalization: bool,
    pub redriver: bool,
    pub reg_6d_bit5: bool,
    pub enabled_ports: u8,
    /// Packed writes to x450/x460/x459/x469/x450/x460, x = 9, a.
    pub phy_9a: [[u8; 6]; 2],
    /// Packed writes to x450/x459/x490/x499, x = b, c, d.
    pub phy_bcd: [[u8; 4]; 3],
    /// Bits programmed at x598h..x59ah, in order x = a, b, c, d.
    pub equalizer: [[u8; 3]; 4],
    /// Bits programmed at 2f22h..2f25h, indexed by 2efeh (port 0–7).
    pub indexed_port_tuning: [[u8; 4]; 8],
}

#[derive(Clone, Copy)]
pub enum SataMode {
    Ahci,
    Raid,
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum DevSlp {
    Disabled = 0,
    Encoding90 = 0x90,
    EncodingA0 = 0xa0,
    EncodingC0 = 0xc0,
}

pub struct SataPolicy {
    pub mode: SataMode,
    pub enabled_ports: u8,
    pub devslp: [DevSlp; 2],
    /// Per-port bit 3 at dc8h..dcfh (the separate AMI Setup option array).
    pub dc8_bit3_ports: u8,
    /// Independent CBS policy controls in d0ah[1:0] and d00h[26,13,14].
    pub d0a_bit0: bool,
    pub d0a_bit1: bool,
    pub d00_bit26: bool,
    pub d00_bit13: bool,
    pub d00_bit14: bool,
}

// FchPromontoryXhciPei 53070378-119a-4836-77bd-893c824aceb2,
// 09dca6ea (keys, DID-specific port maps), 09dca608 (400-series port byte).
pub(super) fn preload(
    pt: &impl PtWindow,
    did: u16,
    signature: u32,
    policy: &Preload,
) -> Result<(), Error> {
    let masks = match did {
        0x43d0..=0x43d2 => [0xfe, 0xff, 0x7f],
        0x43d3 => [0x7e, 0x7e, 0x7e],
        0x43d5 | 0x43d6 | 0x43d8 => [0x1e, 0x1e, 0x7e],
        _ => return Err(Error::ChipsetNotFound),
    };
    fn key(pt: &impl PtWindow, index: u32, key: u32) -> Result<(), Error> {
        for (index, value) in (index..).zip(key.to_le_bytes()) {
            pt.write_byte(index, value)?;
        }
        Ok(())
    }
    key(pt, 0xa520, policy.key)?;
    for (index, (value, mask)) in (0xb520..).zip(policy.port_enable.into_iter().zip(masks)) {
        pt.write_byte(index, value & mask)?;
    }
    key(pt, 0xa51c, policy.key)?;
    bit(pt, 0xb51c, 3, policy.b51c_bit3)?;
    // 09dcae7c: Fn8000_0001.EAX extended family 8, low byte 00h/10h/11h.
    let stepping_workaround = signature & 0x0ff0_0000 == 0x0080_0000
        && matches!(signature.to_le_bytes()[0], 0x00 | 0x10 | 0x11);
    bit(pt, 0xc51c, 0, stepping_workaround)?;
    key(pt, 0xa520, policy.key)?;
    pt.write_byte(0xc51f, policy.c51f_ports)
}

fn bit(pt: &impl PtWindow, index: u32, bit: u8, enabled: bool) -> Result<(), Error> {
    let mask = 1 << bit;
    pt.modify(index, !mask, if enabled { mask } else { 0 })
}

// FchPromontoryXhciPei 53070378-119a-4836-77bd-893c824aceb2,
// 09dcc46b: two 16K-dword banks with auto-advancing 16-bit address at e2h.
pub(super) fn upload(pt: &impl PtWindow, firmware: Firmware<'_>) -> Result<(), Error> {
    pt.latch_byte(0x5040, 2)?;
    pt.latch_byte(0x5042, 1)?;
    pt.idle()?;
    let result = (|| {
        pt.latch_byte(0x500e, 1)?;
        pt.download_mode(true);
        let halves = firmware.0.split_at(0x10000);
        let (first, second) = halves.0.split_at(0x8000);
        bank(pt, 0, first, second)?;
        let (third, fourth) = halves.1.split_at(0x8000);
        bank(pt, 0x8000, third, fourth)?;
        pt.latch_byte(0x5040, 3)
    })();
    pt.download_mode(false);
    let release = pt.latch_byte(0x500e, 0);
    result.and(release)?;
    pt.idle()
}

fn bank(pt: &impl PtWindow, start: u16, low: &[u8], high: &[u8]) -> Result<(), Error> {
    pt.start_bank(start)?;
    let low = low.as_chunks::<2>().0;
    let high = high
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .chain(core::iter::repeat([0, 0]));
    for ((&[a, b], [c, d]), offset) in low.iter().zip(high).zip((0..0x8000).step_by(2)) {
        pt.download_dword(
            (start + offset).wrapping_add(2),
            u32::from_le_bytes([a, b, c, d]),
        )?;
    }
    Ok(())
}

/// First USB policy table from FchPromontoryCbsPei
/// 3eceb3c6-1b1c-4729-9c62-33dd81d65dde, 09dd27ec (bank 0 indices).
const USB_PORTS: [u32; 8] = [
    0x9201, 0xa201, 0xb201, 0xb281, 0xc201, 0xc281, 0xd201, 0xd281,
];

pub(super) fn configure_usb(pt: &impl PtWindow, usb: &UsbPolicy) -> Result<(), Error> {
    pt.idle()?;
    for port in USB_PORTS {
        bit(pt, port, 4, usb.gen1)?;
        pt.modify(port, u8::MAX, 4)?;
        bit(pt, port + 0x10, 2, !usb.gen1)?;
    }
    for port in USB_PORTS {
        bit(pt, port + 1, 1, !usb.gen2)?;
        pt.modify(port, u8::MAX, 4)?;
    }
    for (index, field) in [(0xa58c, 7), (0xb58c, 0x1f), (0xc58c, 0x1f), (0xd58c, 0x1f)] {
        pt.modify(
            index,
            if usb.equalization { u8::MAX } else { !field },
            if usb.equalization { field } else { 0 },
        )?;
    }
    bit(pt, 0x8515, 7, !usb.redriver)?;
    bit(pt, 0x6d, 5, usb.reg_6d_bit5)?;
    let flags = pt.byte(0x151)?;
    if flags & 4 == 0 {
        pt.write_byte(0x151, flags | 4)?;
    }
    pt.write_byte(0x4c1, !usb.enabled_ports)?;
    if usb.enabled_ports == 0 {
        let flags = pt.byte(0x151)?;
        if flags & 4 != 0 {
            pt.write_byte(0x151, flags & !4)?;
        }
    }
    subsystem_ids(pt)?;
    pt.idle()?;
    series_400(pt, usb)?;
    let flags = pt.byte(0x151)?;
    if flags & 2 == 0 {
        pt.write_byte(0x151, flags | 2)?;
    }
    Ok(())
}

fn subsystem_ids(pt: &impl PtWindow) -> Result<(), Error> {
    // FchPromontoryCbsPei 3eceb3c6-1b1c-4729-9c62-33dd81d65dde, 09dcf7bc.
    for (index, id) in [
        (0x50, 0x1142u16),
        (0x58, 0x1062),
        (0x30, 0x0201),
        (0x1030, 0x3306),
        (0x1130, 0x3306),
        (0x1230, 0x3306),
        (0x1330, 0x3306),
        (0x1830, 0x3306),
    ] {
        for (offset, value) in
            (index..).zip(0x1b21u16.to_le_bytes().into_iter().chain(id.to_le_bytes()))
        {
            pt.write_byte(offset, value)?;
        }
    }
    Ok(())
}

fn series_400(pt: &impl PtWindow, usb: &UsbPolicy) -> Result<(), Error> {
    // FchPromontoryCbsPei 3eceb3c6-1b1c-4729-9c62-33dd81d65dde,
    // 09dd0437..09dd0839, with packed tuning fields from the caller.
    for (base, fields) in [0x9000, 0xa000].into_iter().zip(usb.phy_9a) {
        let registers = [
            (0x450, 0x0f),
            (0x460, 0x0f),
            (0x459, 0xe0),
            (0x469, 0xe0),
            (0x450, 0xf0),
            (0x460, 0xf0),
        ];
        for ((offset, preserve), value) in registers.into_iter().zip(fields) {
            pt.modify(base + offset, preserve, value & !preserve)?;
        }
    }
    for (base, fields) in [0xb000, 0xc000, 0xd000].into_iter().zip(usb.phy_bcd) {
        let registers = [(0x450, 0x0f), (0x459, 0xe0), (0x490, 0x0f), (0x499, 0xe0)];
        for ((offset, preserve), value) in registers.into_iter().zip(fields) {
            pt.modify(base + offset, preserve, value & !preserve)?;
        }
    }
    for (index, [a, b, c]) in [0xa598, 0xb598, 0xc598, 0xd598]
        .into_iter()
        .zip(usb.equalizer)
    {
        pt.modify(index, 0xe0, a & 0x1f)?;
        pt.modify(index + 1, 0x03, b & 0xfc)?;
        pt.modify(index + 2, 0x3e, c & 0xc1)?;
    }
    for (port, [a, b, c, d]) in (0..8).zip(usb.indexed_port_tuning) {
        pt.write_byte(0x2efe, port)?;
        pt.write_byte(0x2f22, a)?;
        pt.write_byte(0x2f23, b)?;
        pt.write_byte(0x2f24, c)?;
        pt.modify(0x2f25, 0xf8, d & 7)?;
    }
    Ok(())
}

pub(super) fn configure_sata(sata: &impl SataAccess, policy: &SataPolicy) {
    // FchPromontoryCbsPei 3eceb3c6-1b1c-4729-9c62-33dd81d65dde,
    // 09dd08fc (port enable), 09dd0a2d (port disable), 09dd0d30 (mode and DevSlp).
    for port in 0..8 {
        let mask = 1 << port;
        let enabled = policy.enabled_ports & mask != 0;
        if enabled {
            sata.write_byte(0xefe, port);
            let old = sata.byte(0xe88);
            if old != 0 {
                sata.write_byte(0xe88, old & !2);
            }
        }
        sata.modify(0x800, u8::MAX, 0x80);
        sata.modify(0x888, 0xf6, 6);
        sata.modify(0x81c, !mask, if enabled { mask } else { 0 });
        sata.modify(0x800, 0x7f, 0);
        sata.modify(0x888, 0xf0, 0);
        if !enabled {
            sata.write_byte(0xefe, port);
            sata.modify(0xe88, u8::MAX, 2);
        }
        sata.modify(0xd06, !mask, if enabled { mask } else { 0 });
    }
    let mode = sata.byte(0x800);
    sata.write_byte(0x800, mode | 0x80);
    let (subclass, device) = match policy.mode {
        SataMode::Ahci => (6, 0x43c8),
        SataMode::Raid => (4, 0x43bd),
    };
    sata.write_byte(0x815, subclass);
    sata.write_word(0x806, device);
    sata.write_byte(0x800, mode & 0x7d | 2);
    for (bit, set) in [(0, policy.d0a_bit0), (1, policy.d0a_bit1)] {
        let mask = 1 << bit;
        sata.modify(0xd0a, !mask, if set { mask } else { 0 });
    }
    for (bit, set) in [
        (26, policy.d00_bit26),
        (13, policy.d00_bit13),
        (14, policy.d00_bit14),
    ] {
        let mask = 1 << bit;
        sata.write_capability(sata.capability() & !mask | if set { mask } else { 0 });
    }
    for (port, devslp) in (0..).zip(policy.devslp) {
        sata.write_byte(0xefe, port);
        sata.write_byte(0xf45, devslp as u8);
    }
    for port in 0..8 {
        sata.modify(
            0xdc8 + port,
            !8,
            if policy.dc8_bit3_ports & (1 << port) != 0 {
                8
            } else {
                0
            },
        );
    }
}

pub(super) fn finish(pt: &impl PtWindow) -> Result<(), Error> {
    // FchPromontorySsdt 84fb407d-d076-4ddd-871f-33373a26babb, RVA 48ch..4f4h.
    bit(pt, 0x15087, 4, false)
}
