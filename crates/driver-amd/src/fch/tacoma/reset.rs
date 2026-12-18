// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Tacoma FCH's PEI reset tasks, as the vendor's FchTacomaPei runs
//! them (Framework 16 BIOS 4.05 and the K11's are the same code:
//! `silicon-pei/opus` §4, `analysis/fch/CONTRACTS.md` P1-P4), and the
//! device setup that follows: SMBus, the I2C/I3C AOAC devices and their
//! pads, SD, the HPET and IOAPIC decode.
//!
//! The vendor's task list, and where each is here:
//!
//! | Task | What | Here |
//! |---|---|---|
//! | 0 | PM/AOAC early bits | [`early`] |
//! | 1 | A-Link index `CD8h` | [`crate::fch::tasks::reset::ab_bar`] |
//! | 2 | SPI controller | not ported: the PSP set the SPI up and fstart runs from DRAM |
//! | 3 | ACPI I/O, SMBus decode, AOAC/pads | [`acpi_io`], [`i2c_power`] |
//! | 4 | LPC (none on Phoenix) | - |
//! | 5 | eSPI's AOAC device | [`crate::fch::tacoma::EARLY_AOAC`] |
//! | 6, 7 | xHCI and USB4 straps | [`super::usb`] |
//!
//! The vendor's AOAC polls and delays are bounded here; its PM timer
//! delay has no stuck-timer bound.
use crate::fch::acpimmio::{
    AOAC_94, AcpiPorts, Aoac94, AoacControl, Decode, IOMUX, IsaControl, PM, PM_ACPI_CPU_CNT,
    PM_ACPI_GPE0, PM_ACPI_PM_TMR, PM_ACPI_PM1_CNT, PM_ACPI_PM1_EVT, PM_ACPI_PM2_CNT,
    PM_ACPI_PMA_CNT, PM_ACPI_SMI_CMD, PM_D2, PM_DECODE, PM_ISA_CONTROL, PM_S5_RESET_STATUS,
    aoac_control, aoac_state,
};
use crate::window::{Window, update};
use embedded_hal::delay::DelayNs;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

/// The ACPI fixed I/O of a board: the blocks, the processor control block
/// and the SMI command port (PMx60-6E). PM2 is the SMI command port + 8,
/// as the vendor programs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiIo {
    pub ports: AcpiPorts,
    pub cpu_control: u16,
    pub smi_command: u16,
}

/// The SMBus host's I/O base, the vendor's `B00h` (ASF at `B20h`).
pub const SMBUS_IO: u16 = 0xb00;

/// Task 0 (vendor `0x09aaa1df`): ACPI MMIO decode, the AOAC Sx bits off,
/// PMx0A\[4\], PMx70\[15\] off, PMx94 low nibble 0Dh, PMxD2\[6\] off and
/// the four-second power button status cleared.
pub fn early(acpi: &impl Window) {
    acpi.at(PM_ISA_CONTROL).modify(IsaControl::MMIO_EN::SET);
    acpi.at(AOAC_94).modify(Aoac94::SX::CLEAR);
    update::<u8, _>(acpi, PM + 0x0a, 0, 0x10);
    update::<u32, _>(acpi, PM + 0x70, 0x8000, 0);
    update::<u8, _>(acpi, PM + 0x94, 0x0f, 0x0d);
    update::<u8, _>(acpi, PM_D2.offset, 0x40, 0);
    acpi.write8(PM_S5_RESET_STATUS.offset, 0x02);
}

/// Task 3 (vendor P3): the SMBus decode at [`SMBUS_IO`], the board's ACPI
/// I/O, SMBUS0_SEL off, the SMBus host's +14h cleared.
pub fn acpi_io(acpi: &impl Window, io: &impl Window, board: &AcpiIo) {
    update::<u16, _>(acpi, PM_DECODE.offset, 0xff00, SMBUS_IO + 0x10);
    let ports = &board.ports;
    for (reg, port) in [
        (PM_ACPI_PM1_EVT, ports.event),
        (PM_ACPI_PM1_CNT, ports.control),
        (PM_ACPI_PM_TMR, ports.timer),
        (PM_ACPI_CPU_CNT, board.cpu_control),
        (PM_ACPI_GPE0, ports.gpe),
        (PM_ACPI_SMI_CMD, board.smi_command),
        (PM_ACPI_PM2_CNT, board.smi_command + 8),
        (PM_ACPI_PMA_CNT, 0xffff),
    ] {
        acpi.at(reg).set(port);
    }
    acpi.at(PM_DECODE).modify(Decode::SMBUS0_SEL::CLEAR);
    io.write8(u32::from(SMBUS_IO) + 0x14, 0);
}

/// The sleep state the system wakes from, from PM1_CNT's SLP_TYP (vendor
/// `0x09aa810f`): 3 (S3), 4 or 5, `None` from G3 or S0.
pub fn waking_from(io: &impl Window, ports: &AcpiPorts) -> Option<u8> {
    let raw = io.read16(u32::from(ports.control) & !1);
    match crate::fch::acpimmio::Pm1Control::SLP_TYP.read(raw) {
        3 => Some(3),
        4 => Some(4),
        5 => Some(5),
        _ => None,
    }
}

/// SMBus enable (vendor FchSmbusPei, §4.4): ACPI MMIO decode, then the
/// SMBus/ASF I/O decode at PMx00\[15:8\].
pub fn smbus(acpi: &impl Window) -> u16 {
    acpi.at(PM_ISA_CONTROL).modify(IsaControl::MMIO_EN::SET);
    acpi.at(PM_DECODE).modify(Decode::SMBUS_ASF_IO::SET);
    (acpi.read32(PM_DECODE.offset) & 0xff00) as u16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The device's power state didn't follow within the vendor's 100
    /// polls 10 µs apart.
    Power(u8),
    Unavailable(u8),
}

/// Power AOAC device `device` on or off as the vendor does (P4,
/// `0x09aaa83c`): on, PwrOnDev set with the target and software control
/// cleared until the state reads 7; off, PwrOnDev and DeviceState
/// cleared until it reads 0, then software control of the device's
/// target (D3) except for eSPI.
pub fn power(
    acpi: &impl Window,
    device: u8,
    on: bool,
    delay: &mut impl DelayNs,
) -> Result<(), Error> {
    let (control, state) = (acpi.at(aoac_control(device)), acpi.at(aoac_state(device)));
    let want = if on { 7 } else { 0 };
    for _ in 0..100 {
        let now = state.get();
        if now == u8::MAX {
            return Err(Error::Unavailable(device));
        }
        if now & 7 == want {
            if !on && device != super::aoac::ESPI {
                control.modify(AoacControl::TARGET.val(3));
            }
            return Ok(());
        }
        let value = control.get();
        control.set(if on {
            value & 0x7c | 0x08
        } else {
            value & 0x77
        });
        delay.delay_us(10);
    }
    Err(Error::Power(device))
}

/// The I2C and I3C controllers sharing pads (P4): bit of the vendor's
/// device mask, AOAC device, the pad pair and its IOMUX function. I2C0-3
/// are AOAC 5-8, I3C0-3 13-15 and 21 on the same pads.
pub const I2C_I3C: [(u8, u8, (u8, u8), u8); 8] = [
    (5, 5, (0x91, 0x92), 0),
    (6, 6, (0x93, 0x94), 0),
    (7, 7, (0x71, 0x72), 1),
    (8, 8, (0x13, 0x14), 1),
    (21, 21, (0x91, 0x92), 1),
    (13, 13, (0x93, 0x94), 1),
    (14, 14, (0x71, 0x72), 2),
    (15, 15, (0x13, 0x14), 2),
];

/// Power the I2C/I3C controllers in `mask` (bit = AOAC device) on, the
/// others off, and route the powered ones' pads, in the vendor's order
/// (later pairs win a shared pad).
pub fn i2c_power(acpi: &impl Window, mask: u32, delay: &mut impl DelayNs) -> Result<(), Error> {
    for (bit, device, (scl, sda), function) in I2C_I3C {
        let on = mask & 1 << bit != 0;
        power(acpi, device, on, delay)?;
        if on {
            acpi.write8(IOMUX + u32::from(scl), function);
            acpi.write8(IOMUX + u32::from(sda), function);
        }
    }
    Ok(())
}

/// The FCH I2C masters' timing at their 150 MHz clock (vendor
/// AmdI2cMasterPei, §4.5): 100 kHz, spike length 7, SDA hold 35h.
pub const I2C_TIMING: crate::fch::i2c::Timing = crate::fch::i2c::Timing {
    speed: crate::fch::i2c::Speed::Standard,
    scl_high: 0x285,
    scl_low: 0x357,
    spike_length: Some(7),
    sda_hold: Some(0x35),
};

/// SD off (openSIL `FchInitEnvSd` with `SdConfig` disabled, which unit 516
/// ran): its decode and AOAC power. The Framework 16 has no SD host.
pub fn sd_off(acpi: &impl Window, delay: &mut impl DelayNs) -> Result<(), Error> {
    use crate::fch::acpimmio::{AoacDevice, PM_SD_CONTROL, PM_SD_ENABLE, SdControl, SdEnable};
    acpi.at(PM_SD_CONTROL).modify(SdControl::LEGACY_SD::CLEAR);
    acpi.at(PM_SD_ENABLE).modify(SdEnable::ENABLE::CLEAR);
    power(acpi, AoacDevice::SD.0, false, delay)
}

/// The HPET (FED00000) and the FCH IOAPIC decoded, HPET MSI on, 32-bit.
pub fn hpet(acpi: &impl Window) {
    crate::fch::acpimmio::enable_hpet_ioapic(acpi);
}
