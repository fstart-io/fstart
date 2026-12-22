// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Tacoma FCH's reset tasks, as the vendor firmware runs them before
//! memory is up, and the device setup that follows: the I2C/I3C AOAC
//! devices and their pads, SD, the HPET and IOAPIC decode.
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
//! | 5 | eSPI's AOAC device | [`super::power_devices`], for a board with eSPI |
//! | 6, 7 | xHCI and USB4 straps | [`super::usb`] |
//!
//! The vendor's AOAC polls are bounded ([`acpimmio::power_off`]); its PM
//! timer delay has no stuck-timer bound.
use crate::fch::acpimmio::{
    self, AOAC_94, AcpiPorts, Aoac94, AoacControl, AoacDevice, CgPllConfig0, ClkGateDCntl, Decode,
    DecodeLow, IsaControl, MISC_CGPLL_CONFIG0, MISC_CLK_GATE_CNTL, PM, PM_0A, PM_ACPI_CPU_CNT,
    PM_ACPI_GPE0, PM_ACPI_PM_TMR, PM_ACPI_PM1_CNT, PM_ACPI_PM1_EVT, PM_ACPI_PM2_CNT,
    PM_ACPI_PMA_CNT, PM_ACPI_SMI_CMD, PM_D2, PM_DECODE, PM_DECODE_LOW, PM_ISA_CONTROL,
    PM_S5_RESET_STATUS, Pm0a, PmioDebug, S5ResetStatus, aoac, aoac_control, pm,
};
use crate::fch::gpio::{self, Pad, Pin};
use crate::fch::smbus::{self, SMBUS_IO};
use crate::window::{self, At, Op, Window};
use embedded_hal::delay::DelayNs;
use tock_registers::{
    fields::{Field, FieldValue},
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// PMx70, 32 bits. Not publicly named.
    Pm70 [
        BIT15 OFFSET(15) NUMBITS(1) []
    ],
    /// AOACx90, 32 bits: the devices whose shadow SRAM entry the FCH
    /// replays by itself, a bit per AOAC device ([`replayed`]).
    ShadowReplay [
        DEVICES OFFSET(0) NUMBITS(32) []
    ]
];
register_bitfields![u8,
    /// PMx94, 8 bits. Not publicly named.
    Pm94 [
        BITS3_0 OFFSET(0) NUMBITS(4) []
    ]
];

const PM_70: At<u32, Pm70::Register> = pm::at(0x70);
const PM_94: At<u8, Pm94::Register> = pm::at(0x94);
/// AOACx88, 16 bits: the shadow SRAM entry [`AOAC_SHADOW_DATA`] writes,
/// by the number of its AOAC device.
const AOAC_SHADOW_ENTRY: At<u16> = aoac::at(0x88);
/// AOACx8C, 32 bits: the data of the entry [`AOAC_SHADOW_ENTRY`] names.
const AOAC_SHADOW_DATA: At<u32> = aoac::at(0x8c);
const AOAC_SHADOW_REPLAY: At<u32, ShadowReplay::Register> = aoac::at(0x90);
/// AOACx9C, 32 bits: the control of the shadow timer.
const AOAC_SHADOW_TIMER_CONTROL: At<u32> = aoac::at(0x9c);
/// ACPI MMIO 1110h, 32 bits: the shadow timer for S0i3, which counts the
/// 48 MHz clock.
const SHADOW_TIMER: At<u32> = At::new(0x1110);
/// SMBus I/O 14h, 8 bits: the SMBus host's automatic poll.
const SMBUS_AUTO_POLL: At<u8> = At::new(SMBUS_IO as u32 + 0x14);

/// AOAC device `device`'s bit of [`ShadowReplay`].
const fn replayed(device: AoacDevice) -> Field<u32, ShadowReplay::Register> {
    Field::new(1, device.0 as usize)
}

/// The ACPI fixed I/O of a board: the blocks, the processor control block
/// and the SMI command port (PMx60-6E).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiIo {
    pub ports: AcpiPorts,
    pub cpu_control: u16,
    pub smi_command: u16,
}
impl AcpiIo {
    /// The PM2 control block: eight ports above the SMI command port,
    /// where the vendor firmware puts it.
    pub const fn pm2_control(&self) -> u16 {
        self.smi_command + 8
    }
}

/// Task 0: ACPI MMIO decode, the AOAC Sx bits off,
/// PMx0A\[4\], PMx70\[15\] off, PMx94 low nibble 0Dh, PMxD2\[6\] off and
/// the four-second power button status cleared.
pub fn early(acpi: &impl Window) {
    acpi.at(PM_ISA_CONTROL).modify(IsaControl::MMIO_EN::SET);
    acpi.at(AOAC_94).modify(Aoac94::SX::CLEAR);
    acpi.at(PM_0A).modify(Pm0a::BIT4::SET);
    acpi.at(PM_70).modify(Pm70::BIT15::CLEAR);
    acpi.at(PM_94).modify(Pm94::BITS3_0.val(0xd));
    acpi.at(PM_D2).modify(PmioDebug::CF9_RST_DISABLE::CLEAR);
    acpi.at(PM_S5_RESET_STATUS)
        .write(S5ResetStatus::FOUR_SECOND_PWR_BTN::SET);
}

/// Task 3: the SMBus decode at [`SMBUS_IO`], the board's ACPI
/// I/O, SMBUS0_SEL off, the SMBus host's automatic poll off.
pub fn acpi_io(acpi: &impl Window, io: &impl Window, board: &AcpiIo) {
    let [base, _] = SMBUS_IO.to_be_bytes();
    acpi.at(PM_DECODE_LOW)
        .modify(DecodeLow::SMBUS_ASF_IO_BASE.val(base.into()) + DecodeLow::SMBUS_ASF_IO::SET);
    let ports = &board.ports;
    for (reg, port) in [
        (PM_ACPI_PM1_EVT, ports.event),
        (PM_ACPI_PM1_CNT, ports.control),
        (PM_ACPI_PM_TMR, ports.timer),
        (PM_ACPI_CPU_CNT, board.cpu_control),
        (PM_ACPI_GPE0, ports.gpe),
        (PM_ACPI_SMI_CMD, board.smi_command),
        (PM_ACPI_PM2_CNT, board.pm2_control()),
        // The PMA block, which nothing uses.
        (PM_ACPI_PMA_CNT, 0xffff),
    ] {
        acpi.at(reg).set(port);
    }
    acpi.at(PM_DECODE).modify(Decode::SMBUS0_SEL::CLEAR);
    io.at(SMBUS_AUTO_POLL).set(0);
}

/// What a board has on one of the four pad pairs an I2C controller and an
/// I3C controller share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    /// Neither controller: both are powered off.
    Off,
    I2c,
    I3c,
}

/// A pad pair's SCL and SDA pins, and for its I2C and its I3C controller
/// the AOAC device and the IOMUX function that gives it the pads.
struct Pads {
    pins: [u16; 2],
    i2c: (AoacDevice, u8),
    i3c: (AoacDevice, u8),
}
impl Pads {
    /// The pads of I2C controller `n`, which are those of the Family 17h
    /// FCHs' ([`smbus::I2C`]), with the IOMUX function that gives them to
    /// I3C controller `n`.
    const fn new(n: usize, i3c_function: u8) -> Self {
        let (_, pins, i2c_function, _) = smbus::I2C[n];
        Self {
            pins,
            i2c: (super::aoac::I2C[n], i2c_function),
            i3c: (super::aoac::I3C[n], i3c_function),
        }
    }
}
/// The pads of I2C0-3, which are those of I3C0-3.
const I2C_I3C: [Pads; 4] = [
    Pads::new(0, 1),
    Pads::new(1, 1),
    Pads::new(2, 2),
    Pads::new(3, 2),
];

/// Power the controller the board has on each pad pair on and route the
/// pads to it, and power the others off: the I2C controllers first, then
/// the I3C ones. A controller has a millisecond to follow.
pub fn i2c_power(
    acpi: &impl Window,
    buses: &[Bus; 4],
    delay: &mut impl DelayNs,
) -> Result<(), acpimmio::Error> {
    for kind in [Bus::I2c, Bus::I3c] {
        for (pads, bus) in I2C_I3C.iter().zip(buses) {
            let (device, function) = if kind == Bus::I2c { pads.i2c } else { pads.i3c };
            if *bus != kind {
                acpimmio::power_off(acpi, device, delay)?;
                continue;
            }
            super::power_devices(acpi, [device], 10, delay)?;
            for pin in pads.pins {
                gpio::configure(acpi, &Pad::mux(Pin(pin), function));
            }
        }
    }
    Ok(())
}

/// SD off: its decode and its AOAC power.
pub fn sd_off(acpi: &impl Window, delay: &mut impl DelayNs) -> Result<(), acpimmio::Error> {
    acpimmio::legacy_sd_decode_off(acpi);
    acpimmio::power_off(acpi, AoacDevice::SD, delay)
}

/// Enable A-Link/B-Link/AB clock gating and S0i3/S3/S5 XTAL, 48 MHz, and USB
/// PHY clock turn-off for low-power idle (`FCH::MISC::CLKGATEDCNTL`,
/// `FCH::MISC::CGPLL_CONFIGURATION0`, `FCH::MISC::MISC_CLK_CNTL0`,
/// `FCH::PM::IsaControl`).
pub fn clock_gating(acpi: &impl Window) {
    use crate::fch::acpimmio::{MISC_CLK_CNTL1, MiscClkCntl1};
    acpi.at(MISC_CLK_GATE_CNTL).modify(
        ClkGateDCntl::ALINK_GATE_OFF::SET
            + ClkGateDCntl::BLINK_GATE_OFF::SET
            + ClkGateDCntl::XTAL_PAD_S0I3_OFF::SET
            + ClkGateDCntl::XTAL_PAD_S3_OFF::SET
            + ClkGateDCntl::XTAL_PAD_S5_OFF::SET,
    );
    acpi.at(MISC_CGPLL_CONFIG0).modify(
        CgPllConfig0::CGPLL_S0I3_EN::SET
            + CgPllConfig0::USB_PHY_CMCLK_S3_DIS::SET
            + CgPllConfig0::USB_PHY_CMCLK_S0I3_DIS::SET
            + CgPllConfig0::USB_PHY_CMCLK_S5_DIS::SET,
    );
    acpi.at(MISC_CLK_CNTL1)
        .modify(MiscClkCntl1::BP_X48M0_S0I3_DIS::SET);
    acpi.at(PM_ISA_CONTROL)
        .modify(IsaControl::AB_CLK_GATE_EN::SET);
}

/// The shadow SRAM entries of the devices the FCH restores by itself,
/// each with its data: the A-Link bridge (1), ACPI and SMBus (2), LPC (4)
/// and eSPI.
const SHADOW: [(AoacDevice, u32); 4] = [
    (AoacDevice(1), 0x3926_0080),
    (AoacDevice(2), 0x8844_0100),
    (AoacDevice(4), 0x8257_0200),
    (AoacDevice::ESPI, 0x211e_0380),
];

/// The power-good, PLL, reset and virtual-wire timings of S0i3 and the
/// Z-states: PM registers that are not publicly named, with the values
/// and the access widths of the vendor firmware, in its order.
const ZSTATE_TIMING: &[Op] = &[
    Op::store(PM + 0x14, 4, 0x4808_4810),
    Op::store(PM + 0x1c, 4, 0x1804_0801),
    Op::store(PM + 0x20, 2, 0x3820),
    Op::store(PM + 0x24, 2, 0x08a0),
    Op::store(PM + 0x4b, 1, 0x59),
    Op::store(PM + 0x4c, 1, 0x09),
    Op::store(PM + 0xa8, 4, 0x0823_0885),
    // PMx10[5] off.
    Op::rmw(PM + 0x10, 1, 0x20, 0x00),
    // PMxB8[21] on, PMxBC[25] off.
    Op::rmw(PM + 0xb8, 4, 0, 0x0020_0000),
    Op::rmw(PM + 0xbc, 4, 0x0200_0000, 0),
    // PMx3F, the high byte of PMx3C, then PMx3C[18] on.
    Op::store(PM + 0x3f, 1, 0x06),
    Op::rmw(PM + 0x3c, 4, 0, 0x0004_0000),
    // PMx8E[7:6] off.
    Op::rmw(PM + 0x8e, 1, 0xc0, 0x00),
    // PMx50[31:16] = 0100h and bit 0 on; bits 15:1 stay.
    Op::rmw(PM + 0x50, 4, 0xffff_0001, 0x0100_0001),
];

/// Program FCH AOAC shadow SRAM, automatic HPET/PM-timer store/restore, the
/// 48 MHz S0i3 shadow timer and the Z-state timings
/// ([`ZSTATE_TIMING`]). The FCH replays the eSPI entry only when eSPI is
/// powered.
pub fn aoac_shadow_and_zstate_timing(acpi: &impl Window) {
    for (device, data) in SHADOW {
        acpi.at(AOAC_SHADOW_ENTRY).set(device.0.into());
        acpi.at(AOAC_SHADOW_DATA).set(data);
    }
    let espi_on = acpi
        .at(aoac_control(AoacDevice::ESPI.0))
        .is_set(AoacControl::POWER);
    acpi.at(AOAC_SHADOW_REPLAY).write(
        SHADOW
            .iter()
            .filter(|(device, _)| *device != AoacDevice::ESPI || espi_on)
            .fold(FieldValue::<u32, _>::new(0, 0, 0), |all, (device, _)| {
                all + replayed(*device).val(1)
            }),
    );
    acpi.at(AOAC_SHADOW_TIMER_CONTROL).set(0x3);
    acpi.at(SHADOW_TIMER).set(0x9);
    window::apply(acpi, ZSTATE_TIMING);
    acpi.at(AOAC_94).modify(Aoac94::BITS27_20.val(0x3b));
}

/// A-Link/B-Link/AB/SDP clock gating and power saving.
pub fn alink_init(fch: &impl crate::fch::FchHw) {
    use crate::fch::alink;
    use crate::table;
    const ABCFG: &[alink::Rmw] = &[
        table::rmw(0x00090, 1 << 21, 1 << 21),
        table::rmw(0x00094, 1 << 20, (1 << 20) | 0x00fee),
        table::rmw(0x10054, 0x00ff_ffff, 0x0000_07ff),
        table::rmw(0x10060, 1 << 26, 0x0200_0000),
        table::rmw(0x10090, 1 << 16, 1 << 16),
        table::rmw(0x00054, 1 << 4, 1 << 4),
        table::rmw(0x00054, 1 << 24, 1 << 24),
        table::rmw(0x10054, 3 << 24, 3 << 24),
        table::rmw(0x00228, (1 << 1) | (1 << 3), (1 << 1) | (1 << 3)),
        table::rmw(0x00208, 5 << 7, 5 << 7),
        table::rmw(0x00238, 1 << 10, 1 << 10),
        table::rmw(0x00208, (1 << 15) | (1 << 22), (1 << 15) | (1 << 22)),
        table::rmw(0x00180, 1 << 0, 0),
        table::rmw(0x00184, 1 << 2, 0),
        table::rmw(0x00180, 0x1f << 8, 0),
        table::rmw(0x00180, 1 << 5, 0),
    ];
    alink::apply(fch.io(), ABCFG);
}
