// SPDX-License-Identifier: MIT OR Apache-2.0
//! The AMD eSPI controller at SPI BAR + 0x10000. Sandstone's has four
//! generic I/O windows, Tacoma's sixteen and ALERT_ENABLE ([`Generation`]).
use fstart_core::mmio::MmioReadWrite;
use fstart_core::services::Timer;
use heapless::Vec;
use tock_registers::{
    fields::FieldValue,
    interfaces::{Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// Global control 1, offset 0x34, 32 bits.
    GlobalControl1 [
        BUS_MASTER_ENABLE OFFSET(1) NUMBITS(1) [],
        /// Cycles no other decode claims go to the slave
        /// [`Self::SUBTRACTIVE_SLAVE`] selects.
        SUBTRACTIVE_DECODE OFFSET(2) NUMBITS(1) [],
        SUBTRACTIVE_SLAVE OFFSET(3) NUMBITS(2) [],
        /// The interrupt a controller error raises.
        ERROR_INTERRUPT OFFSET(8) NUMBITS(5) [
            Smi = 31
        ],
        /// The interrupt a register command raises.
        COMMAND_INTERRUPT OFFSET(13) NUMBITS(5) [],
        /// Only [`Generation::Tacoma`] has it: the controller watches the
        /// alert pin.
        ALERT_ENABLE OFFSET(20) NUMBITS(1) []
    ],
    /// Decode enables, offset 0x40, 32 bits.
    DecodeEnable [
        /// Ports 2Eh and 2Fh.
        SUPERIO OFFSET(0) NUMBITS(1) [],
        /// Ports 60h and 64h.
        KEYBOARD OFFSET(1) NUMBITS(1) [],
        PORT80 OFFSET(2) NUMBITS(1) [],
        /// A bit for each of the I/O windows 0-3.
        IO_WINDOWS OFFSET(8) NUMBITS(4) [],
        /// A bit for each of the I/O windows 4-15 of
        /// [`Generation::Tacoma`].
        IO_WINDOWS_EXT OFFSET(16) NUMBITS(12) []
    ]
];
/// Global control 1, offset 0x34, 32 bits.
const GLOBAL_CONTROL_1: u16 = 0x34;
/// Decode enables, offset 0x40: 16 bits on [`Generation::Sandstone`], 32
/// bits on [`Generation::Tacoma`].
const DECODE_ENABLE: u16 = 0x40;
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum Mode {
    Single,
    Dual,
    Quad,
}
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum Frequency {
    Mhz16,
    Mhz33,
    Mhz66,
}
#[derive(Debug, Clone, Copy)]
pub enum Alert {
    InBand,
    PushPull,
    OpenDrain,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoRange {
    pub base: u16,
    pub size: u16,
}
/// The controller's generation, by the FCH that has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generation {
    /// Four generic I/O windows, of 256 ports at most each.
    Sandstone,
    /// Twelve more I/O windows in three groups of four, a fifth MMIO
    /// window (base 0xbc, size 0xc0) and ALERT_ENABLE.
    Tacoma,
}
impl Generation {
    /// The generic I/O windows the controller has.
    pub const fn io_windows(self) -> usize {
        match self {
            Self::Sandstone => 4,
            Self::Tacoma => 16,
        }
    }
}
/// The registers of each group of four I/O windows: the bases, 16 bits a
/// window, and the sizes, 8 bits a window.
const GROUPS: [(u16, u16); 4] = [(0x44, 0x4c), (0x80, 0x88), (0x8c, 0x94), (0xb0, 0xb8)];
/// The registers of one I/O window.
struct Window {
    base: u16,
    size: u16,
    enable: FieldValue<u32, DecodeEnable::Register>,
}
impl Window {
    /// Window `n` of the sixteen.
    fn at(n: usize) -> Self {
        let (base, size) = GROUPS[n / 4];
        let i = (n % 4) as u16;
        Self {
            base: base + 2 * i,
            size: size + i,
            enable: match n.checked_sub(4) {
                None => DecodeEnable::IO_WINDOWS.val(1 << n),
                Some(extended) => DecodeEnable::IO_WINDOWS_EXT.val(1 << extended),
            },
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// The window the first of [`Self::io`] takes. The windows before it
    /// stay disabled, for a board whose firmware gives them to another
    /// decode later, as on resume.
    pub first_io_window: u8,
    /// The board's I/O ranges, split into windows of at most 256 ports.
    pub io: &'static [IoRange],
    pub port80: bool,
    pub keyboard: bool,
    pub superio: bool,
    pub mode: Mode,
    pub frequency: Frequency,
    pub alert: Alert,
    pub crc: bool,
    pub peripheral: bool,
    pub virtual_wire: bool,
    pub oob: bool,
    pub flash: bool,
    pub subtractive: bool,
    pub irq_polarity: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Window,
    Unavailable,
    BusyTimeout,
    CompletionTimeout,
    Status(u32),
    Capability,
    ChannelTimeout,
}
pub trait Registers {
    fn read32(&mut self, offset: u16) -> u32;
    fn write32(&mut self, offset: u16, value: u32);
    fn read16(&mut self, offset: u16) -> u16;
    fn write16(&mut self, offset: u16, value: u16);
    fn read8(&mut self, offset: u16) -> u8;
    fn write8(&mut self, offset: u16, value: u8);
}
const COMPLETE: u32 = 1 << 28;
fn available(value: u32) -> Result<u32, Error> {
    if value == u32::MAX {
        Err(Error::Unavailable)
    } else {
        Ok(value)
    }
}
fn update(r: &mut impl Registers, offset: u16, clear: u32, set: u32) -> Result<(), Error> {
    let old = available(r.read32(offset))?;
    r.write32(offset, (old & !clear) | set);
    Ok(())
}
fn ready(r: &mut impl Registers, timer: &impl Timer) -> Result<(), Error> {
    let start = timer.timestamp_us();
    for _ in 0..=100 {
        if available(r.read32(0))? & 8 == 0 {
            return Ok(());
        }
        if timer.timestamp_us().wrapping_sub(start) >= 100 {
            break;
        }
        timer.delay_us(1);
    }
    Err(Error::BusyTimeout)
}
fn clear_status(r: &mut impl Registers) -> Result<(), Error> {
    let status = available(r.read32(0x70))?;
    if status != 0 {
        r.write32(0x70, status);
    } // W1C, never plain zero.
    Ok(())
}
fn command(
    r: &mut impl Registers,
    timer: &impl Timer,
    header: u32,
    data: u32,
    payload: u32,
    allowed: u32,
) -> Result<(), Error> {
    ready(r, timer)?;
    clear_status(r)?;
    r.write32(4, data);
    r.write32(8, 0);
    r.write32(0xc, payload);
    r.write32(0, header | 8); // Trigger LAST.
    ready(r, timer)?;
    let start = timer.timestamp_us();
    for _ in 0..=100 {
        let status = available(r.read32(0x70))?;
        if status != 0 {
            if status & COMPLETE == 0 || status & !(COMPLETE | allowed) != 0 {
                return Err(Error::Status(status));
            }
            r.write32(0x70, status);
            return Ok(());
        }
        if timer.timestamp_us().wrapping_sub(start) >= 100 {
            break;
        }
        timer.delay_us(1);
    }
    Err(Error::CompletionTimeout)
}
fn header(kind: u32, address: u16) -> u32 {
    kind | (u32::from(address >> 8) << 8) | (u32::from(address & 255) << 16)
}
fn get(r: &mut impl Registers, timer: &impl Timer, address: u16) -> Result<u32, Error> {
    command(r, timer, header(1, address), 0, 0, 0)?;
    available(r.read32(4))
}
fn set(r: &mut impl Registers, timer: &impl Timer, address: u16, value: u32) -> Result<(), Error> {
    command(r, timer, header(0, address), value, 0, 0)
}
/// Expand board resource ranges into physical 256-byte windows before reset.
/// Reject wrapping, overlapping ranges or exhaustion before any hardware write.
pub fn windows(config: &Config, controller: Generation) -> Result<Vec<IoRange, 16>, Error> {
    let mut windows = Vec::new();
    if usize::from(config.first_io_window) >= controller.io_windows() {
        return Err(Error::Window);
    }
    for range in config.io {
        if range.size == 0 || u32::from(range.base) + u32::from(range.size) > 65536 {
            return Err(Error::Window);
        }
        let mut base = u32::from(range.base);
        let mut remaining = range.size;
        while remaining != 0 {
            let size = remaining.min(256);
            if windows.iter().any(|other: &IoRange| {
                base < u32::from(other.base) + u32::from(other.size)
                    && u32::from(other.base) < base + u32::from(size)
            }) {
                return Err(Error::Window);
            }
            if usize::from(config.first_io_window) + windows.len() >= controller.io_windows() {
                return Err(Error::Window);
            }
            windows
                .push(IoRange {
                    base: base as u16,
                    size,
                })
                .map_err(|_| Error::Window)?;
            remaining -= size;
            base += u32::from(size);
        }
    }
    Ok(windows)
}
/// Native capability negotiation can reduce requested rate/lane width. Return
/// the negotiated host configuration for diagnostics, not a silent success.
fn general(config: &Config, caps: u32) -> Result<(u32, u32), Error> {
    let modes = caps >> 24 & 3;
    let mode = match config.mode {
        Mode::Quad if modes & 2 != 0 => 2,
        Mode::Quad | Mode::Dual if modes & 1 != 0 => 1,
        _ => 0,
    };
    let maximum = match caps >> 16 & 7 {
        0 => 20,
        1 => 25,
        2 => 33,
        3 => 50,
        4 => 66,
        _ => return Err(Error::Capability),
    };
    let (slave_rate, host_rate) = match config.frequency {
        Frequency::Mhz66 if maximum >= 66 => (4, 2),
        Frequency::Mhz66 | Frequency::Mhz33 if maximum >= 33 => (2, 1),
        _ => (0, 0),
    };
    let (slave_alert, host_alert) = match config.alert {
        Alert::InBand => (0, 0),
        Alert::PushPull => (1 << 28, 1 << 30),
        Alert::OpenDrain if caps & (1 << 19) != 0 => ((1 << 28) | (1 << 23), 1 << 30),
        Alert::OpenDrain => return Err(Error::Capability),
    };
    let crc = if config.crc { 1 << 31 } else { 0 };
    Ok((
        crc | slave_alert | mode << 26 | slave_rate << 20,
        crc | host_alert | mode << 28 | host_rate << 25,
    ))
}
fn channel(
    r: &mut impl Registers,
    timer: &impl Timer,
    address: u16,
    config: u32,
    host_bit: u32,
) -> Result<(), Error> {
    set(r, timer, address, config)?;
    if config & 1 == 0 {
        return Ok(());
    }
    let start = timer.timestamp_us();
    for _ in 0..=10000 {
        if get(r, timer, address)? & 2 != 0 {
            return update(r, 0x68, 0, host_bit);
        }
        if timer.timestamp_us().wrapping_sub(start) >= 10000 {
            break;
        }
        timer.delay_us(1);
    }
    Err(Error::ChannelTimeout)
}
/// Open an I/O range on an already-trained eSPI link without resetting the
/// controller or disturbing existing decodes, for boards whose APCB brings up
/// the eSPI slave.
pub fn open_io_window(
    r: &mut impl Registers,
    controller: Generation,
    range: IoRange,
) -> Result<(), Error> {
    if range.size == 0 || u32::from(range.base) + u32::from(range.size) > 65536 {
        return Err(Error::Window);
    }
    let std = match (range.base, range.size) {
        (0x80, 1) => Some(DecodeEnable::PORT80::SET),
        (0x60 | 0x64, 1) => Some(DecodeEnable::KEYBOARD::SET),
        (0x2e, 2) | (0x2e | 0x2f, 1) => Some(DecodeEnable::SUPERIO::SET),
        _ => None,
    };
    if let Some(enable) = std {
        return update(r, DECODE_ENABLE, 0, enable.value);
    }
    let decode = match controller {
        Generation::Sandstone => {
            let value = r.read16(DECODE_ENABLE);
            if value == u16::MAX {
                return Err(Error::Unavailable);
            }
            u32::from(value)
        }
        Generation::Tacoma => {
            let value = r.read32(DECODE_ENABLE);
            if value == u32::MAX {
                return Err(Error::Unavailable);
            }
            value
        }
    };
    let mut base = u32::from(range.base);
    let mut remaining = range.size;
    let mut current_decode = decode;
    while remaining != 0 {
        let chunk = remaining.min(256);
        let mut matched = None;
        let mut free = None;
        for n in 0..controller.io_windows() {
            let win = Window::at(n);
            let enabled = current_decode & win.enable.value != 0;
            if enabled {
                if u32::from(r.read16(win.base)) == base {
                    matched = Some((n, win));
                    break;
                }
            } else if free.is_none() {
                free = Some(win);
            }
        }
        if let Some((_, win)) = matched {
            let existing = u16::from(r.read8(win.size)).saturating_add(1);
            if existing < chunk {
                r.write8(win.size, (chunk - 1) as u8);
            }
        } else {
            let win = free.ok_or(Error::Window)?;
            r.write16(win.base, base as u16);
            r.write8(win.size, (chunk - 1) as u8);
            update(r, DECODE_ENABLE, 0, win.enable.value)?;
            current_decode |= win.enable.value;
        }
        remaining -= chunk;
        base += u32::from(chunk);
    }
    Ok(())
}

/// Cold connection setup. Board eSPI GPIOs and SPI BAR must be ready first.
/// Any submission error requires stop/reset, never partial setup/retry. Do not
/// reset an already-active PSP/EC connection merely to rediscover CBI facts.
pub fn initialize(
    r: &mut impl Registers,
    timer: &impl Timer,
    config: &Config,
    controller: Generation,
) -> Result<u32, Error> {
    let ranges = windows(config, controller)?;
    r.write32(0x30, 8);
    r.write32(
        GLOBAL_CONTROL_1,
        (GlobalControl1::COMMAND_INTERRUPT.val(23) + GlobalControl1::ERROR_INTERRUPT::Smi).value,
    );
    r.write32(0x6c, 0);
    clear_status(r)?;
    // Every decode off, in one write of the register as wide as it is.
    match controller {
        Generation::Sandstone => r.write16(DECODE_ENABLE, 0),
        Generation::Tacoma => r.write32(DECODE_ENABLE, 0),
    }
    for i in 0..4 {
        r.write16(0x44 + i * 2, 0);
        r.write8(0x4c + i, 0);
    }
    for i in 0..4 {
        r.write32(0x50 + i * 4, 0);
        r.write16(0x60 + i * 2, 0);
    }
    if controller == Generation::Tacoma {
        // The I/O windows 4-15 and the fifth MMIO window.
        for n in 4..16 {
            let window = Window::at(n);
            r.write16(window.base, 0);
            r.write8(window.size, 0);
        }
        r.write32(0xbc, 0);
        r.write16(0xc0, 0);
    }
    let initial = match config.alert {
        Alert::InBand => 0,
        _ => 1 << 30,
    };
    r.write32(0x68, initial);
    // Native workaround tolerates NO_RESPONSE only when reset COMPLETE is set.
    command(r, timer, 2, 0, 0, 1 << 4)?;
    r.write32(0x68, initial);
    let caps = get(r, timer, 8)?;
    let (slave, host) = general(config, caps)?;
    set(r, timer, 8, slave)?;
    r.write32(0x68, host);
    r.write32(0xac, config.irq_polarity); // BEFORE enabling VW.
    if config.virtual_wire {
        if caps & 2 == 0 {
            return Err(Error::Capability);
        }
        let slave_vw = get(r, timer, 0x20)?;
        let master = available(r.read32(0x2c))?;
        let count = (slave_vw >> 8 & 63).min(master >> 13 & 63);
        channel(r, timer, 0x20, 1 | count << 16, 4)?;
        command(r, timer, 5, 0, 3 | (0x20 << 8), 0)?; // Assert PLTRST
        command(r, timer, 5, 0, 3 | (0x22 << 8), 0)?; // Deassert PLTRST
    }
    let mut peripheral = get(r, timer, 0x10)?;
    if config.peripheral {
        if caps & 1 == 0 {
            return Err(Error::Capability);
        }
        peripheral |= 5;
    } else {
        peripheral &= !5;
    }
    channel(r, timer, 0x10, peripheral, 8)?;
    for (enabled, capability, address, bit) in
        [(config.oob, 4, 0x30, 2), (config.flash, 8, 0x40, 1)]
    {
        if !enabled {
            continue;
        }
        if caps & capability == 0 {
            return Err(Error::Capability);
        }
        let old = get(r, timer, address)?;
        channel(r, timer, address, old | 1, bit)?;
    }
    let standard = DecodeEnable::PORT80.val(config.port80.into())
        + DecodeEnable::KEYBOARD.val(config.keyboard.into())
        + DecodeEnable::SUPERIO.val(config.superio.into());
    update(r, DECODE_ENABLE, 0, standard.value)?;
    for (i, range) in ranges.iter().enumerate() {
        let window = Window::at(usize::from(config.first_io_window) + i);
        r.write16(window.base, range.base);
        r.write8(window.size, (range.size - 1) as u8);
        update(r, DECODE_ENABLE, 0, window.enable.value)?;
    }
    // Subtractive decode goes to slave 0, or is off.
    let (clear, set) = if config.subtractive {
        (
            GlobalControl1::SUBTRACTIVE_SLAVE.val(3).value,
            GlobalControl1::SUBTRACTIVE_DECODE::SET.value,
        )
    } else {
        (GlobalControl1::SUBTRACTIVE_DECODE::SET.value, 0)
    };
    update(r, GLOBAL_CONTROL_1, clear, set)?;
    // The controller watches the alert pin where it can and the slave
    // signals on one: an in-band alert comes with the slave's responses.
    let alert_pin = controller == Generation::Tacoma && !matches!(config.alert, Alert::InBand);
    let enable =
        GlobalControl1::BUS_MASTER_ENABLE::SET + GlobalControl1::ALERT_ENABLE.val(alert_pin.into());
    update(r, GLOBAL_CONTROL_1, 0, enable.value)?;
    available(r.read32(0x68))
}

pub struct Native {
    base: usize,
    _exclusive: core::marker::PhantomData<*mut ()>,
}
impl Native {
    /// # Safety
    /// Full 0x100-byte controller aperture decoded UC/exclusive, SPI BAR valid.
    pub unsafe fn new(spi_base: usize) -> Self {
        Self {
            base: spi_base + 0x10000,
            _exclusive: core::marker::PhantomData,
        }
    }
    fn register8(&self, offset: u16) -> &MmioReadWrite<u8> {
        assert!(offset < 0x100);
        unsafe { &*((self.base + usize::from(offset)) as *const MmioReadWrite<u8>) }
    }
    fn register16(&self, offset: u16) -> &MmioReadWrite<u16> {
        assert!(offset < 0xff && offset.is_multiple_of(2));
        unsafe { &*((self.base + usize::from(offset)) as *const MmioReadWrite<u16>) }
    }
    fn register32(&self, offset: u16) -> &MmioReadWrite<u32> {
        assert!(offset < 0xfd && offset.is_multiple_of(4));
        unsafe { &*((self.base + usize::from(offset)) as *const MmioReadWrite<u32>) }
    }
}
impl Registers for Native {
    fn read32(&mut self, offset: u16) -> u32 {
        self.register32(offset).get()
    }
    fn write32(&mut self, offset: u16, value: u32) {
        self.register32(offset).set(value);
    }
    fn read16(&mut self, offset: u16) -> u16 {
        self.register16(offset).get()
    }
    fn write16(&mut self, offset: u16, value: u16) {
        self.register16(offset).set(value);
    }
    fn read8(&mut self, offset: u16) -> u8 {
        self.register8(offset).get()
    }
    fn write8(&mut self, offset: u16, value: u8) {
        self.register8(offset).set(value);
    }
}
