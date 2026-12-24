//! The SMBus host ([`Host`]), SMBus/ASF I/O and the I2C controller enables.
//!
//! The SMBus host and ASF blocks live at the I/O base PMx00\[15:8\]
//! (`B00h`, set by ResetHwAcpi; ASF at `B20h`). The I2C controllers are
//! DesignWare masters driven by `fstart-driver-i2c`; here they are only
//! powered and routed. Controller 5 is not at a linear MMIO offset.

use fstart_driver_i2c::designware::{Speed, Timing};

use fstart_core::services::{ServiceError, Timer, poll_until, smbus::SmBus};
use fstart_pci::PciAddress;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

use super::FchHw;
use super::acpimmio::{self, AoacDevice};
use crate::fch::gpio::{self, Pad, Pin};
use crate::window::{At, Window};

register_bitfields![u8,
    /// SMBusx00, 8 bits: write 1 to clear, but BUSY.
    HostStatus [
        BUSY OFFSET(0) NUMBITS(1) [],
        DONE OFFSET(1) NUMBITS(1) [],
        /// No device acknowledged, or one held the clock for too long.
        DEVICE_ERROR OFFSET(2) NUMBITS(1) [],
        COLLISION OFFSET(3) NUMBITS(1) [],
        /// Ended by KILL.
        FAILED OFFSET(4) NUMBITS(1) []
    ],
    /// SMBusx02, 8 bits.
    HostControl [
        KILL OFFSET(1) NUMBITS(1) [],
        PROTOCOL OFFSET(2) NUMBITS(3) [
            ByteData = 2
        ],
        START OFFSET(6) NUMBITS(1) []
    ],
    /// SMBusx04, 8 bits.
    HostAddress [
        READ OFFSET(0) NUMBITS(1) [],
        DEVICE OFFSET(1) NUMBITS(7) []
    ],
    /// SMBusx08, 8 bits: arbitration with the other masters of the host.
    SlaveControl [
        HOST_SEMAPHORE OFFSET(4) NUMBITS(1) [],
        CLEAR_HOST_SEMAPHORE OFFSET(5) NUMBITS(1) []
    ]
];

const HOST_STATUS: At<u8, HostStatus::Register> = acpimmio::smbus::at(0x00);
const HOST_CONTROL: At<u8, HostControl::Register> = acpimmio::smbus::at(0x02);
/// SMBusx03, 8 bits: the device's register.
const HOST_COMMAND: At<u8> = acpimmio::smbus::at(0x03);
const HOST_ADDRESS: At<u8, HostAddress::Register> = acpimmio::smbus::at(0x04);
/// SMBusx05, 8 bits.
const HOST_DATA: At<u8> = acpimmio::smbus::at(0x05);
const SLAVE_CONTROL: At<u8, SlaveControl::Register> = acpimmio::smbus::at(0x08);

/// A byte takes under a millisecond at the slowest clock; a device may hold
/// the clock for 35 ms.
const TRANSFER_US: u64 = 50_000;
const SEMAPHORE_US: u64 = 100_000;

/// The SMBus host on its selected port, for byte transfers. The decode and
/// the clock are set up with the FCH.
pub struct Host<'a, W, T> {
    acpi: &'a W,
    timer: &'a T,
}

impl<'a, W: Window, T: Timer> Host<'a, W, T> {
    pub const fn new(acpi: &'a W, timer: &'a T) -> Self {
        Self { acpi, timer }
    }

    /// Read `register` of `device`, or write `data` to it.
    fn transfer(&self, device: u8, register: u8, data: Option<u8>) -> Result<u8, ServiceError> {
        let semaphore = self.acpi.at(SLAVE_CONTROL);
        poll_until(self.timer, SEMAPHORE_US, || {
            semaphore.modify(SlaveControl::HOST_SEMAPHORE::SET);
            semaphore.is_set(SlaveControl::HOST_SEMAPHORE).then_some(())
        })
        .ok_or(ServiceError::Timeout)?;
        let result = self.run(device, register, data);
        semaphore
            .modify(SlaveControl::HOST_SEMAPHORE::CLEAR + SlaveControl::CLEAR_HOST_SEMAPHORE::SET);
        result
    }

    fn run(&self, device: u8, register: u8, data: Option<u8>) -> Result<u8, ServiceError> {
        let (status, control) = (self.acpi.at(HOST_STATUS), self.acpi.at(HOST_CONTROL));
        poll_until(self.timer, TRANSFER_US, || {
            (!status.is_set(HostStatus::BUSY)).then_some(())
        })
        .ok_or(ServiceError::Timeout)?;
        let clear = HostStatus::DONE::SET
            + HostStatus::DEVICE_ERROR::SET
            + HostStatus::COLLISION::SET
            + HostStatus::FAILED::SET;
        status.write(clear);
        if status.any_matching_bits_set(clear + HostStatus::BUSY::SET) {
            return Err(ServiceError::IoError);
        }
        self.acpi
            .at(HOST_ADDRESS)
            .write(HostAddress::DEVICE.val(device) + HostAddress::READ.val(data.is_none().into()));
        self.acpi.at(HOST_COMMAND).set(register);
        if let Some(data) = data {
            self.acpi.at(HOST_DATA).set(data);
        }
        control.write(HostControl::PROTOCOL::ByteData + HostControl::START::SET);
        let ended = poll_until(self.timer, TRANSFER_US, || {
            let status = status.extract();
            (!status.is_set(HostStatus::BUSY) && status.any_matching_bits_set(clear))
                .then_some(status)
        });
        let Some(ended) = ended else {
            // Until it has ended, the host is busy for the next transfer too.
            control.write(HostControl::KILL::SET);
            let _ = poll_until(self.timer, TRANSFER_US, || {
                let status = status.extract();
                (status.is_set(HostStatus::FAILED) || !status.is_set(HostStatus::BUSY))
                    .then_some(())
            });
            control.set(0);
            status.write(clear);
            return Err(ServiceError::Timeout);
        };
        let read = self.acpi.at(HOST_DATA).get();
        status.write(clear);
        if ended.is_set(HostStatus::COLLISION) || ended.is_set(HostStatus::FAILED) {
            Err(ServiceError::IoError)
        } else if ended.is_set(HostStatus::DEVICE_ERROR) {
            Err(ServiceError::NoDevice)
        } else {
            Ok(read)
        }
    }
}

impl<W: Window + Send + Sync, T: Timer> SmBus for Host<'_, W, T> {
    fn read_byte(&mut self, addr: u8, cmd: u8) -> Result<u8, ServiceError> {
        self.transfer(addr, cmd, None)
    }

    fn write_byte(&mut self, addr: u8, cmd: u8, value: u8) -> Result<(), ServiceError> {
        self.transfer(addr, cmd, Some(value)).map(drop)
    }
}

/// SMBusx0E, 8 bits: divisor of the host SMBus serial clock.
const CLOCK_DIVIDER: At<u8> = acpimmio::smbus::at(0x0e);

pub(crate) fn set_clock_divider(acpi: &impl Window, divider: u8) {
    acpi.at(CLOCK_DIVIDER).set(divider);
}

/// The SMBus function.
pub fn function() -> PciAddress {
    PciAddress::new(0, 0, 0x14, 0)
}

/// RXM100CB AmdI2CMasterPei standard timing: 100 kHz at 150 MHz.
pub const I2C_TIMING: Timing = Timing {
    speed: Speed::Standard,
    scl_high: 0x285,
    scl_low: 0x357,
    spike_length: Some(7),
    sda_hold: None,
};

/// Hand I2C controller 0 to the SMU hotplug firmware: it drives the slot
/// expanders on that bus but relies on x86 for the master configuration
/// (Oxide `milan_fixup_i2c_clock`). The controller is left configured
/// and disabled.
///
/// # Safety
/// Nothing on x86 uses controller 0 from now on.
pub unsafe fn i2c_for_smu<D: embedded_hal::delay::DelayNs>(
    delay: D,
) -> Result<(), fstart_driver_i2c::designware::Error> {
    // SAFETY: the FCH APB window is decoded since reset; the caller gives
    // up the controller.
    unsafe {
        fstart_driver_i2c::designware::DesignWare::new(i2c_base(0) as usize, &I2C_TIMING, delay)
    }
    .map(drop)
}

/// SMBus host I/O base after ResetHwAcpi (PMx00\[15:8\] = `0Bh`).
pub const SMBUS_IO: u16 = 0xB00;
/// ASF I/O base.
pub const ASF_IO: u16 = SMBUS_IO + 0x20;
/// DesignWare I2C MMIO base of controller `n` (sp4r2 ACPI `I2CA..I2CF`).
pub const fn i2c_base(n: u8) -> u64 {
    I2C[n as usize].3 as u64
}

/// I2C controllers 0..5. The AOAC device numbers and pads are leads from
/// the Taishan sp4r2 build (FCH_TAISHAN §7, inference): devices 5..10,
/// pads 145/146, 147/148 (function 0), 113/114, 19/20 (function 1),
/// 149/150, 151/152 (function 0). They match the S8030 `$A10` pads 145–152
/// and 113/114/19/20 (BOARD_S8030 §3.4), but were not re-checked in the SP3
/// donors' I2C PEIMs.
pub(super) const I2C: [(u8, [u16; 2], u8, u32); 6] = [
    (5, [145, 146], 0, 0xfedc_2000),
    (6, [147, 148], 0, 0xfedc_3000),
    (7, [113, 114], 1, 0xfedc_4000),
    (8, [19, 20], 1, 0xfedc_5000),
    (9, [149, 150], 0, 0xfedc_6000),
    (10, [151, 152], 0, 0xfedc_b000),
];

/// Power I2C controller `n` and route its pads.
pub fn enable_i2c<H: FchHw>(hw: &H, n: u8) {
    let (dev, pins, function, _) = I2C[usize::from(n)];
    pins.iter()
        .for_each(|&pin| gpio::configure(hw.acpi(), &Pad::mux(Pin(pin), function)));
    acpimmio::aoac_power(hw.acpi(), AoacDevice(dev), true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fch::model::{Mem, fch};
    use fstart_core::services::ManualTimer;

    /// A transfer whose status reads as `status`, one value a poll.
    fn transfer(status: &[u32], data: Option<u8>) -> (Result<u8, ServiceError>, Mem) {
        let acpi = Mem::default();
        acpi.put(0xa05, 1, 0x3c);
        acpi.0.borrow_mut().reads.insert(0xa00, status.to_vec());
        let timer = ManualTimer::ticking();
        let result = Host::new(&acpi, &timer).transfer(0x20, 0x50, data);
        // The semaphore is given back whatever happened.
        assert_eq!(acpi.writes_to(0xa08), [0x10, 0x20]);
        (result, acpi)
    }

    /// The address, command, data and protocol bytes are those of MSI's
    /// SmBusPei (boot 1 of v5950: 40h/41h, 48h).
    #[test]
    fn byte_transfers() {
        let (read, acpi) = transfer(&[0, 0, 1, 2], None);
        assert_eq!(read, Ok(0x3c));
        assert_eq!(acpi.writes_to(0xa04), [0x41]);
        assert_eq!(acpi.writes_to(0xa03), [0x50]);
        assert_eq!(acpi.writes_to(0xa02), [0x48]);
        let (written, acpi) = transfer(&[0, 0, 1, 2], Some(0x5a));
        assert!(written.is_ok());
        assert_eq!(acpi.writes_to(0xa04), [0x40]);
        assert_eq!(acpi.writes_to(0xa05), [0x5a]);
    }

    #[test]
    fn failed_transfers() {
        assert_eq!(transfer(&[0, 0, 4], None).0, Err(ServiceError::NoDevice));
        assert_eq!(transfer(&[0, 0, 8], None).0, Err(ServiceError::IoError));
        // An old error that doesn't clear: nothing is started.
        let (result, acpi) = transfer(&[4], None);
        assert_eq!(result, Err(ServiceError::IoError));
        assert!(acpi.writes_to(0xa02).is_empty());
        // It stays busy: killed.
        let (result, acpi) = transfer(&[0, 0, 1], None);
        assert_eq!(result, Err(ServiceError::Timeout));
        assert_eq!(acpi.writes_to(0xa02), [0x48, 0x02, 0]);
    }

    #[test]
    fn i2c5_is_not_a_linear_offset() {
        assert_eq!(i2c_base(5), 0xfedc_b000);
    }

    #[test]
    fn i2c1_pads_and_power() {
        let hw = fch();
        enable_i2c(&hw, 1);
        assert_eq!(hw.acpi.get(0xd00 + 147, 1), 0);
        assert_eq!(hw.acpi.writes_to(0xd00 + 148), vec![0]);
        assert_eq!(hw.acpi.get(0x1e40 + 12, 1), 0x08);
    }
}
