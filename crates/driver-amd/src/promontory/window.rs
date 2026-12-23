// SPDX-License-Identifier: MIT OR Apache-2.0

use fstart_core::{
    mmio::{BarReg, MmioWindow},
    services::timer::{Timer, poll_until},
};
use fstart_pci::EcamDevice;
use tock_registers::{
    interfaces::{Readable, Writeable},
    register_bitfields,
};

use super::Error;

register_bitfields![u8,
    /// BAR0+3009h (8 bits): indirect-window status.
    IndexStatus [ BUSY OFFSET(7) NUMBITS(1) [] ],
];
register_bitfields![u32,
    /// BAR0+20h (32 bits): xHCI programming status.
    DownloadStatus [ BUSY OFFSET(1) NUMBITS(1) [] ],
];

const STATUS: BarReg<u32, DownloadStatus::Register> = BarReg::new(0x20);
const INDEX_LOW: BarReg<u8> = BarReg::new(0x3000);
const INDEX_HIGH: BarReg<u8> = BarReg::new(0x3001);
const INDEX_BANK: BarReg<u8> = BarReg::new(0x3002);
const INDEX_DWORD: BarReg<u32> = BarReg::new(0x3000);
const INDEX_STATUS: BarReg<u8, IndexStatus::Register> = BarReg::new(0x3009);
const WRITE_DATA: BarReg<u8> = BarReg::new(0x3004);
const READ_DATA: BarReg<u8> = BarReg::new(0x3008);
const DOWNLOAD_DATA: BarReg<u32> = BarReg::new(0x3010);
const DOWNLOAD_ADDRESS: u16 = 0xe2;
const DOWNLOAD_MODE: u16 = 0xef;

const INDIRECT_US: u64 = 1_000;
const ACTIVATION_US: u64 = 500_000;

/// These methods are the transactions shared by the hardware and trace model.
pub(super) trait PtWindow {
    fn byte(&self, index: u32) -> Result<u8, Error>;
    fn write_byte(&self, index: u32, value: u8) -> Result<(), Error>;
    fn latch_byte(&self, index: u32, value: u8) -> Result<(), Error>;
    fn idle(&self) -> Result<(), Error>;
    fn download_mode(&self, enable: bool);
    fn start_bank(&self, index: u16) -> Result<(), Error>;
    fn download_dword(&self, next: u16, value: u32) -> Result<(), Error>;

    fn modify(&self, index: u32, preserve: u8, value: u8) -> Result<(), Error> {
        self.write_byte(index, (self.byte(index)? & preserve) | value)
    }
}

pub(super) struct Indirect<'a> {
    mmio: MmioWindow,
    pci: &'a EcamDevice,
    timer: &'a dyn Timer,
}

impl<'a> Indirect<'a> {
    pub fn new(mmio: MmioWindow, pci: &'a EcamDevice, timer: &'a dyn Timer) -> Self {
        Self { mmio, pci, timer }
    }

    fn ready(&self) -> Result<(), Error> {
        let status = self.mmio.reg(INDEX_STATUS);
        poll_until(self.timer, INDIRECT_US, || {
            (!status.is_set(IndexStatus::BUSY)).then_some(())
        })
        .ok_or(Error::IndexBusy)
    }

    fn select(&self, index: u32, verify: bool) -> Result<(), Error> {
        // PEI byte transactions use bank 0; ReadyToBoot explicitly uses bank 1.
        let [low, high, bank, _] = index.to_le_bytes();
        if bank != 0 {
            self.mmio.reg(INDEX_DWORD).set(index);
            return self.ready();
        }
        self.mmio.reg(INDEX_BANK).set(0);
        self.ready()?;
        for (reg, byte) in [(INDEX_LOW, low), (INDEX_HIGH, high)] {
            let reg = self.mmio.reg(reg);
            reg.set(byte);
            if verify {
                poll_until(self.timer, INDIRECT_US, || {
                    (reg.get() == byte).then_some(())
                })
                .ok_or(Error::IndexBusy)?;
            }
            self.ready()?;
        }
        Ok(())
    }

    fn wait_download_address(&self, address: u16) -> Result<(), Error> {
        poll_until(self.timer, INDIRECT_US, || {
            (self.pci.read16(DOWNLOAD_ADDRESS) == address).then_some(())
        })
        .ok_or(Error::DownloadAddress)
    }
}

impl PtWindow for Indirect<'_> {
    fn byte(&self, index: u32) -> Result<u8, Error> {
        self.select(index, false)?;
        Ok(self.mmio.reg(READ_DATA).get())
    }

    fn write_byte(&self, index: u32, value: u8) -> Result<(), Error> {
        self.select(index, false)?;
        self.mmio.reg(WRITE_DATA).set(value);
        self.ready()
    }

    fn latch_byte(&self, index: u32, value: u8) -> Result<(), Error> {
        self.select(index, true)?;
        let data = self.mmio.reg(WRITE_DATA);
        data.set(value);
        poll_until(self.timer, INDIRECT_US, || {
            (data.get() == value).then_some(())
        })
        .ok_or(Error::Activation)?;
        self.ready()
    }

    fn idle(&self) -> Result<(), Error> {
        let status = self.mmio.reg(STATUS);
        poll_until(self.timer, ACTIVATION_US, || {
            (!status.is_set(DownloadStatus::BUSY)).then_some(())
        })
        .ok_or(Error::DownloadBusy)
    }

    fn download_mode(&self, enable: bool) {
        self.pci
            .write8(DOWNLOAD_MODE, if enable { 0x80 } else { 0 });
    }

    fn start_bank(&self, index: u16) -> Result<(), Error> {
        self.pci.write16(DOWNLOAD_ADDRESS, index);
        self.wait_download_address(index)
    }

    fn download_dword(&self, next: u16, value: u32) -> Result<(), Error> {
        self.mmio.reg(DOWNLOAD_DATA).set(value);
        self.wait_download_address(next)
    }
}

pub(super) trait SataAccess {
    fn byte(&self, index: u16) -> u8;
    fn write_byte(&self, index: u16, value: u8);
    fn write_word(&self, index: u16, value: u16);
    fn capability(&self) -> u32;
    fn write_capability(&self, value: u32);

    fn modify(&self, index: u16, preserve: u8, value: u8) {
        self.write_byte(index, self.byte(index) & preserve | value);
    }
}

const SATA_INDEX: u16 = 0xe0;
const SATA_DATA: u16 = 0xe4;
const SATA_CAPABILITY: u32 = 0xd00;

pub(super) struct SataWindow<'a>(pub &'a EcamDevice);

impl SataWindow<'_> {
    fn select(&self, index: u16) -> u16 {
        self.0.write32(SATA_INDEX, u32::from(index & !3));
        SATA_DATA + (index & 3)
    }
}

impl SataAccess for SataWindow<'_> {
    fn byte(&self, index: u16) -> u8 {
        self.0.read8(self.select(index))
    }
    fn write_byte(&self, index: u16, value: u8) {
        self.0.write8(self.select(index), value);
    }
    fn write_word(&self, index: u16, value: u16) {
        self.0.write16(self.select(index), value);
    }
    fn capability(&self) -> u32 {
        self.0.write32(SATA_INDEX, SATA_CAPABILITY);
        self.0.read32(SATA_DATA)
    }
    fn write_capability(&self, value: u32) {
        self.0.write32(SATA_INDEX, SATA_CAPABILITY);
        self.0.write32(SATA_DATA, value);
    }
}
