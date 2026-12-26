//! Client PEI reset tasks.

use fstart_core::services::Timer;
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};

use crate::fch::acpimmio::{
    self, ASF, AoacDevice, Decode, LpcGating, PM_DECODE, PM_LPC_GATING, PM_SERIAL_IRQ, PM_VRT_T2,
    PM1_STS, SerialIrq,
};
use crate::fch::lpc::{self, IO_MEM_DECODE, IoPortDecode, WIDEIO_GENERIC_PORT};
use crate::fch::smbus::{self, ASF_IO};
use crate::fch::tasks::reset::{self, emmc_off, prelim_common, prelim_finish};
use crate::fch::{FchHw, rtc, spi};
use crate::window::{Window, apply, update};

/// PEI af4f on client Huashan. Pass the eMMC-off drive value for `0xbb`,
/// or `None` if the board enables eMMC and keeps that pad routing.
pub(super) fn prelim(hw: &impl FchHw, emmc_off_drive: Option<u8>) {
    prelim_common(hw, false);
    let acpi = hw.acpi();
    acpi.at(PM_LPC_GATING).modify(LpcGating::LPC_ENABLE::SET);
    // Normal RTC battery sampling interval (SbPei VA 0x09d94b71).
    acpi.at(PM_VRT_T2).set(0xff);
    if let Some(drive) = emmc_off_drive {
        emmc_off(hw, drive);
    }
    prelim_finish(hw, true);
}

/// Board policy of FchHuashanPei's client HW ACPI reset task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcpiPolicy {
    pub wide_io0: Option<u16>,
    /// Set PMx47[3]; its hardware meaning is not documented.
    pub pm47_bit3: bool,
    pub ioapic_decode: bool,
    /// The SMBus host clock divider; `None` retains its inherited speed.
    pub smbus_clock_divider: Option<u8>,
    /// Set ASFx15[4]; its hardware meaning is not documented.
    pub asf_bit4: bool,
    pub serial_irq: bool,
}

/// PEI af40 on client Huashan (FchHuashanPei VA 0x09dc69be).
pub(super) fn hw_acpi(hw: &impl FchHw, policy: &AcpiPolicy) {
    let (acpi, io, lpc) = (hw.acpi(), hw.io(), hw.lpc());
    if let Some(port) = policy
        .wide_io0
        .filter(|&port| port != 0 && port != u16::MAX)
    {
        lpc.write16(WIDEIO_GENERIC_PORT.offset, port);
        lpc.write8(IO_MEM_DECODE.offset, 0x04);
    }
    reset::program_acpi_decode(hw, 0xff00, 0x0018_0000, 0);
    apply(acpi, super::tables::RESET_ACPI);
    update::<u8, _>(
        acpi,
        acpimmio::PM + 0x47,
        0x98,
        if policy.pm47_bit3 { 0x88 } else { 0x80 },
    );
    // PMx00[7] can arm the watchdog; the IOAPIC is controlled by bit 5.
    acpi.at(PM_DECODE).modify(
        Decode::WATCHDOG::CLEAR
            + Decode::IOAPIC.val(policy.ioapic_decode.into())
            + Decode::ASF_SM_MASTER::SET,
    );
    if let Some(divider) = policy.smbus_clock_divider {
        smbus::set_clock_divider(acpi, divider);
    }
    rtc_extension(acpi, io);
    reset::legacy_rtc_irq(io);
    io.write8(u32::from(ASF_IO) + 0x0a, 0x2f);
    // Test both live SMI status dwords, then the PM1 status byte (09dc6d03–6d43).
    if acpi.read32(acpimmio::SMI + 4) & acpi.read32(acpimmio::SMI) != 0 {
        io.write8(PM1_STS + 1, 0x40);
    }
    if io.read8(PM1_STS + 1) & 0x05 != 0 {
        io.write8(PM1_STS + 1, 0x40);
    }
    let serirq = acpi.at(PM_SERIAL_IRQ);
    serirq.modify(SerialIrq::QUIET_MODE::CLEAR);
    if policy.serial_irq {
        serirq.modify(SerialIrq::ENABLE::SET);
    }
    let battery = rtc::register::<_, ()>(io, 0x0d);
    let observed = battery.get();
    if observed & 0x3f == 0x3f {
        battery.set(observed & 0x80);
    }
    update::<u8, _>(acpi, ASF + 0x15, 0x10, u8::from(policy.asf_bit4) << 4);
}

// Client clears lost RTC data before enabling the extension, not after as on SP3.
fn rtc_extension(acpi: &impl Window, io: &impl Window) {
    if reset::rtc_ext(acpi, 1).get() == 0xff {
        reset::rtc_ext(acpi, 0).set(0);
        reset::clear_lost_rtc_entries(acpi);
    }
    let ctrl = reset::rtc_ext(acpi, 0);
    ctrl.set(ctrl.get() | 1);
    reset::clear_rtc_daylight_saving(io);
    ctrl.set(ctrl.get() & !1);
}

/// The AOAC power state af44 requests for eSPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EspiPower {
    Off,
    On,
}

/// PEI af44 AOAC for client Huashan (FchHuashanPei 0x09dc8412).
/// If enabled, follow with eSPI link and decode configuration, and don't
/// install a software override after a timeout as the vendor does. One that
/// stays on although nothing uses it gets the vendor's override instead.
pub(super) fn espi(hw: &impl FchHw, power: EspiPower) -> Result<(), acpimmio::Error> {
    use acpimmio::{AoacControl, AoacState, aoac_control, aoac_state};
    let enabled = power == EspiPower::On;
    let acpi = hw.acpi();
    let dev = AoacDevice::ESPI.0;
    let (control, status) = (acpi.at(aoac_control(dev)), acpi.at(aoac_state(dev)));
    let state_bits =
        AoacState::POWER_RESET::SET + AoacState::REFERENCE_CLOCK::SET + AoacState::RESET::SET;
    for attempt in 0..=100 {
        let state = status.extract();
        if enabled && state.get() == u8::MAX {
            return Err(acpimmio::Error::Unavailable(dev));
        }
        if (enabled && state.matches_all(state_bits))
            || (!enabled && !state.any_matching_bits_set(state_bits))
        {
            return Ok(());
        }
        if attempt == 100 {
            break;
        }
        if enabled {
            control.modify(AoacControl::IS_SW_CONTROL::CLEAR + AoacControl::TARGET.val(0));
            control.modify(AoacControl::POWER::SET);
        } else {
            control.modify(AoacControl::IS_SW_CONTROL::CLEAR + AoacControl::POWER::CLEAR);
        }
        hw.timer().delay_us(10);
    }
    if !enabled {
        fstart_log::warn!("fch: eSPI didn't turn off");
        control.write(AoacControl::IS_SW_CONTROL::SET);
        return Ok(());
    }
    Err(acpimmio::Error::PowerTimeout(dev))
}

/// Fixed LPC decode ranges and the two LPCCLK outputs of af42.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LpcPolicy {
    Off,
    Legacy {
        clock0: Clock,
        clock1: Clock,
    },
    /// The vendor's few ranges and `ports`, which the task closes otherwise.
    Firmware {
        clock0: Clock,
        clock1: Clock,
        ports: LpcPorts,
        /// Decode discrete TPM MMIO (TPM 1.2) and legacy TPM I/O on LPC.
        tpm_decode: bool,
    },
}

/// Legacy I/O ports of the board's Super I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LpcPorts(u32);

impl LpcPorts {
    pub const NONE: Self = Self(0);
    /// The UART at 3F8h.
    pub const COM1: Self = Self(IoPortDecode::SERIAL0::SET.value);
    /// The parallel port at 378h.
    pub const LPT_378: Self = Self(IoPortDecode::PARALLEL0.val(1).value);
    /// The keyboard controller at 60h and 64h.
    pub const KBC: Self = Self(IoPortDecode::KBC::SET.value);

    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    Off,
    On,
}

/// PEI af42 (FchHuashanPei VA 0x09dc665f).
pub(super) fn lpc(hw: &impl FchHw, policy: LpcPolicy) {
    let bridge = hw.lpc();
    lpc::prepare_reset(&bridge);
    let (ranges, clock0, clock1) = match policy {
        LpcPolicy::Off => {
            bridge.at(lpc::IO_PORT_DECODE).set(0);
            update::<u32, _>(&bridge, IO_MEM_DECODE.offset, !0xff00, 0);
            return;
        }
        LpcPolicy::Legacy { clock0, clock1 } => (0xff03_ffd5, clock0, clock1),
        LpcPolicy::Firmware {
            clock0,
            clock1,
            ports,
            tpm_decode,
        } => {
            if tpm_decode {
                // SbPei VA 0x09d94634; the byte access leaves LPCCLK1's GPIO controls alone.
                bridge
                    .at(lpc::TPM_DECODE)
                    .modify(lpc::TpmDecode::TPM12::SET + lpc::TpmDecode::LEGACY::SET);
            }
            (0x0003_c000 | ports.0, clock0, clock1)
        }
    };
    update::<u8, _>(&bridge, IO_MEM_DECODE.offset, 0xfb, 0x03);
    lpc::finish_reset(&bridge, clock0 == Clock::On, clock1 == Clock::On, ranges);
}

/// Client SPI policy. `None` keeps the ABL's speed for that operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpiPolicy {
    /// Enable SPI100 (SPIx20[0]).
    pub spi100: bool,
    pub normal_speed: Option<spi::Speed>,
    pub fast_speed: Option<spi::Speed>,
    /// Enable AltSPICS write buffering.
    pub write_buffer: bool,
}

/// PEI af43 on client Huashan (FchHuashanPei VA 0x09dc670b). The ABL's
/// read mode is preserved; unlike SP3 this task does not select one.
pub(super) fn spi(hw: &impl FchHw, policy: &SpiPolicy) {
    use spi::{
        ALT_SPI_CS, AltSpiCs, SPI100_ENABLE_BYTE, SPI100_HOST_PREFETCH, SPI100_SPEED,
        Spi100EnableByte, Spi100HostPrefetch, Spi100Speed,
    };
    spi::prepare_reset(
        hw,
        !0x1f,
        spi::Cntrl0::ARB_WAIT_COUNT.val(7) + spi::Cntrl0::BIT19::SET + spi::Cntrl0::BUSY::CLEAR,
    );
    let mmio = hw.mmio();
    mmio.at(SPI100_ENABLE_BYTE)
        .modify(Spi100EnableByte::ENABLE.val(policy.spi100.into()));
    if let Some(speed) = policy.normal_speed {
        mmio.at(SPI100_SPEED)
            .modify(Spi100Speed::NORMAL.val(speed as u16));
    }
    if let Some(speed) = policy.fast_speed {
        mmio.at(SPI100_SPEED)
            .modify(Spi100Speed::FAST.val(speed as u16));
    }
    mmio.at(ALT_SPI_CS)
        .modify(AltSpiCs::WRITE_BUFFER_EN.val(policy.write_buffer.into()));
    mmio.at(SPI100_HOST_PREFETCH)
        .modify(Spi100HostPrefetch::HOST_BURST_EN::SET);
    mmio.at(SPI100_HOST_PREFETCH)
        .modify(Spi100HostPrefetch::RD4DW_EN_HOST::CLEAR);
    spi::rom_dma_prefetch(
        hw,
        &[lpc::RomDmaControl::BIT8::SET, lpc::RomDmaControl::BIT7::SET],
    );
}
