// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FCH's write protection of the boot flash: four ranges in the LPC
//! bridge, enabled and locked in `AltSPICS`, and the write enable command
//! refused to the host.
//!
//! The order is that of MSI's AM4 firmware: AmdSpiRomProtectDxe
//! c178e415-6e49-469a-b73d-f6c5eb4101eb (0x4d1) before the OS, and
//! FlashDriverSmm 0c375a90-4c4c-4428-8ea0-531be8959bf7, whose SMM code
//! opens (0x45ac) and closes (0x46e4) it around its own writes. The locks
//! are open to SMM alone.
use super::{ALT_SPI_CS, AltSpiCs, CNTRL0, Cntrl0, RomProtect, SPI_BASE};
use crate::fch::FchHw;
use crate::window::{At, Window};
#[cfg(feature = "smm")]
use tock_registers::fields::FieldValue;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

/// How many ranges there are.
pub const RANGES: usize = 4;
const UNIT: u32 = 0x1_0000;

/// SPIx09 FCH::ITF::SPI::SPI_RestrictedCmd2, byte 1: a command without an
/// address the host can't send once it has no ROM access.
const RESTRICTED_COMMAND: At<u8> = At::new(SPI_BASE + 0x09);
const WRITE_ENABLE: u8 = 0x06;

/// D14F3x50 + 4n: ROM protect range n.
const fn range(index: usize) -> At<u32, RomProtect::Register> {
    At::new(0x50 + 4 * index as u32)
}

/// A write-protected range of the flash window below 4 GiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    base: u32,
    units: u16,
}

impl Range {
    /// `size` bytes from `base`: 64 KiB aligned, 16 MiB at most.
    pub const fn new(base: u32, size: u32) -> Option<Self> {
        if size == 0
            || size > 0x100 * UNIT
            || !size.is_multiple_of(UNIT)
            || !base.is_multiple_of(UNIT)
            || base as u64 + size as u64 > 1 << 32
        {
            return None;
        }
        Some(Self {
            base,
            units: (size / UNIT) as u16,
        })
    }

    fn register(self) -> u32 {
        (RomProtect::BASE.val(self.base >> 12)
            + RomProtect::UNIT_64K::SET
            + RomProtect::RANGE.val(u32::from(self.units) - 1)
            + RomProtect::WRITE_PROTECT::SET)
            .value
    }
}

/// Protect `ranges`, the first of the registers, and lock the protection.
/// The registers after them stay 0 for [`close`]. An error if the FCH
/// doesn't show it.
pub fn protect(hw: &impl FchHw, ranges: &[Range]) -> Result<(), &'static str> {
    if ranges.len() > RANGES {
        return Err("ROM protect ranges");
    }
    let lock = hw.mmio().at(ALT_SPI_CS);
    lock.modify(AltSpiCs::PROTECT_EN0::SET);
    lock.modify(AltSpiCs::PROTECT_LOCK::SET);
    let lpc = hw.lpc();
    for (index, protected) in ranges.iter().enumerate() {
        lpc.at(range(index)).set(protected.register());
    }
    let kept = (ranges.iter().enumerate())
        .all(|(index, protected)| lpc.at(range(index)).get() == protected.register());
    (kept && lock.is_set(AltSpiCs::PROTECT_EN0) && lock.is_set(AltSpiCs::PROTECT_LOCK))
        .then_some(())
        .ok_or("ROM protection not locked")
}

/// After [`protect`], before the OS: protect `last` too, in every register
/// that is still 0, as the OS could fill one, and refuse the host the write
/// enable command. Only SMM writes the flash after this. An error if the
/// FCH doesn't show it.
pub fn close(hw: &impl FchHw, last: Range) -> Result<(), &'static str> {
    let mmio = hw.mmio();
    mmio.at(RESTRICTED_COMMAND).set(WRITE_ENABLE);
    mmio.at(CNTRL0)
        .modify(Cntrl0::ACCESS_ROM_EN::CLEAR + Cntrl0::HOST_ACCESS_ROM_EN::CLEAR);
    let lpc = hw.lpc();
    for index in 0..RANGES {
        let register = lpc.at(range(index));
        if register.get() == 0 {
            register.set(last.register());
        }
    }
    let access = mmio.at(CNTRL0).extract();
    ((0..RANGES).all(|index| lpc.at(range(index)).get() != 0)
        && mmio.at(RESTRICTED_COMMAND).get() == WRITE_ENABLE
        && !access.is_set(Cntrl0::ACCESS_ROM_EN)
        && !access.is_set(Cntrl0::HOST_ACCESS_ROM_EN))
    .then_some(())
    .ok_or("the flash is not closed to the OS")
}

/// The flash is open for the SMM handler until this drops, which closes it
/// as it was. The FCH takes the writes only while an SMI is being handled.
#[cfg(feature = "smm")]
pub struct Open<'a, H: FchHw> {
    hw: &'a H,
    closed: Option<Closed>,
}

/// The protection as the handler found it.
#[cfg(feature = "smm")]
struct Closed {
    ranges: [u32; RANGES],
    restricted: u8,
    /// Whether it was locked: an SMI can come before [`protect`] is done.
    locked: bool,
    /// The host's ROM access, which [`close`] takes.
    access: FieldValue<u32, Cntrl0::Register>,
}

#[cfg(feature = "smm")]
impl<'a, H: FchHw> Open<'a, H> {
    /// `None` if the protection stays: the caller's write would be lost.
    pub fn new(hw: &'a H) -> Option<Self> {
        let (mmio, lpc) = (hw.mmio(), hw.lpc());
        let lock = mmio.at(ALT_SPI_CS);
        if !lock.is_set(AltSpiCs::PROTECT_EN0) {
            return Some(Self { hw, closed: None });
        }
        let mut ranges = [0; RANGES];
        for (index, value) in ranges.iter_mut().enumerate() {
            *value = lpc.at(range(index)).get();
        }
        let closed = Closed {
            ranges,
            restricted: mmio.at(RESTRICTED_COMMAND).get(),
            locked: lock.is_set(AltSpiCs::PROTECT_LOCK),
            access: {
                let access = mmio.at(CNTRL0).extract();
                Cntrl0::ACCESS_ROM_EN.val(access.read(Cntrl0::ACCESS_ROM_EN))
                    + Cntrl0::HOST_ACCESS_ROM_EN.val(access.read(Cntrl0::HOST_ACCESS_ROM_EN))
            },
        };
        for index in 0..RANGES {
            lpc.at(range(index)).set(0);
        }
        lock.modify(AltSpiCs::PROTECT_LOCK::CLEAR);
        lock.modify(AltSpiCs::PROTECT_EN0::CLEAR);
        mmio.at(CNTRL0)
            .modify(Cntrl0::ACCESS_ROM_EN::SET + Cntrl0::HOST_ACCESS_ROM_EN::SET);
        mmio.at(RESTRICTED_COMMAND).set(0);
        let open = !lock.is_set(AltSpiCs::PROTECT_EN0);
        // Dropped if it isn't, which writes what was there.
        let this = Self {
            hw,
            closed: Some(closed),
        };
        open.then_some(this)
    }
}

#[cfg(feature = "smm")]
impl<H: FchHw> Drop for Open<'_, H> {
    fn drop(&mut self) {
        let Some(closed) = &self.closed else { return };
        let mmio = self.hw.mmio();
        mmio.at(RESTRICTED_COMMAND).set(closed.restricted);
        mmio.at(CNTRL0).modify(closed.access);
        let lock = mmio.at(ALT_SPI_CS);
        lock.modify(AltSpiCs::PROTECT_EN0::SET);
        if closed.locked {
            lock.modify(AltSpiCs::PROTECT_LOCK::SET);
        }
        let lpc = self.hw.lpc();
        for (index, &value) in closed.ranges.iter().enumerate() {
            lpc.at(range(index)).set(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::fch;

    /// AmdSpiRomProtectDxe on the MS-7B90: 16 MiB below 4 GiB.
    #[test]
    fn the_whole_flash_locks_as_the_vendor_does_it() {
        let hw = fch();
        hw.mmio.put(SPI_BASE, 4, 0x4fcc_0000);
        let nvram = Range::new(0xffd5_0000, 0x3_0000).unwrap();
        let rest = [(0xff00_0000, 0xd5_0000), (0xffd8_0000, 0x28_0000)]
            .map(|(base, size)| Range::new(base, size).unwrap());
        protect(&hw, &rest).unwrap();
        close(&hw, nvram).unwrap();
        let lpc = |offset| hw.pci.0.borrow().config[&(0, 0x14, 3, offset)];
        assert_eq!(lpc(0x50), 0xff00_05d4);
        assert_eq!(lpc(0x54), 0xffd8_0527);
        assert_eq!(lpc(0x58), 0xffd5_0502);
        assert_eq!(lpc(0x5c), 0xffd5_0502);
        assert_eq!(hw.mmio.get(SPI_BASE + 0x1d, 1), 0x28);
        assert_eq!(hw.mmio.get(SPI_BASE + 0x09, 1), 0x06);
        assert_eq!(hw.mmio.get(SPI_BASE, 4), 0x4f0c_0000);
        // The vendor's own range.
        let all = Range::new(0xff00_0000, 0x100_0000).unwrap();
        assert_eq!(all.register(), 0xff00_05ff);
    }

    #[cfg(feature = "smm")]
    #[test]
    fn the_handler_leaves_the_flash_as_it_found_it() {
        let hw = fch();
        let range = Range::new(0xff00_0000, 0xd5_0000).unwrap();
        protect(&hw, &[range]).unwrap();
        close(&hw, Range::new(0xffd5_0000, 0x3_0000).unwrap()).unwrap();
        let state = || {
            let config = hw.pci.0.borrow().config.clone();
            let spi = [(0, 4), (8, 4), (0x1c, 4)].map(|(at, n)| hw.mmio.get(SPI_BASE + at, n));
            (config, spi)
        };
        let closed = state();
        {
            let _open = Open::new(&hw).unwrap();
            assert_eq!(hw.mmio.get(SPI_BASE + 0x1d, 1) & 0x28, 0);
            assert_eq!(hw.mmio.get(SPI_BASE + 0x09, 1), 0);
            assert_eq!(hw.pci.0.borrow().config[&(0, 0x14, 3, 0x50)], 0);
        }
        assert!(state() == closed);
    }
}
