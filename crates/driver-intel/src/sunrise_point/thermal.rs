// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native PCH-H PCI thermal sensor, skylake/thermal.c SHA256
//! d19af4bc51a453d872225369ac2dd5bcd3f0f402880d39e8f5c9d31280ac5928.
//! PCI mode only: LP cross-throttling, ACPI/disabled-device modes and optional
//! PMSYNC memory-throttling wiring are not offered by this owner. This PCH
//! sensor recipe is NOT a board fan/EC policy or calibrated temperature proof.
use super::{
    dmi,
    gpio::{Group, PadDw0},
    hsio,
    pcr::{self, Pcr, Port},
    pmc::{self, pmc_registers},
};
use fstart_core::mmio::MmioBus;
use fstart_pci::{EcamDevice, PCI_COMMAND_BITS, PciWindow, PciWindowKind};
use pmc_registers::Interface as _;
use tock_registers::{
    Read, Write,
    interfaces::{ReadWriteable, Readable},
    register_bitfields, register_map,
};
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Native common/block/thermal: zero selects 50 C; maximum is 205 C.
    pub low_trip_c: u8,
}
impl Config {
    pub const NATIVE: Self = Self { low_trip_c: 0 };
    fn encoded(self) -> Result<u16, Error> {
        let c = if self.low_trip_c == 0 {
            50
        } else {
            self.low_trip_c
        };
        if c > 205 {
            return Err(Error::Policy);
        }
        Ok((u16::from(c) + 50) * 2)
    }
    pub(crate) fn validate(self) -> Result<(), Error> {
        self.encoded().map(|_| ())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Policy,
    Device,
    Resource,
    Locked,
    Readback,
    Pcr(pcr::Error),
    Gpio(super::gpio::Error),
    Hsio(hsio::Error),
}
impl From<pcr::Error> for Error {
    fn from(e: pcr::Error) -> Self {
        Self::Pcr(e)
    }
}
impl From<super::gpio::Error> for Error {
    fn from(e: super::gpio::Error) -> Self {
        Self::Gpio(e)
    }
}
impl From<hsio::Error> for Error {
    fn from(e: hsio::Error) -> Self {
        Self::Hsio(e)
    }
}
#[derive(Debug, Clone, Copy)]
pub struct Outcome {
    pub low_trip_c: u8,
    pub pchhot_native: bool,
}
register_bitfields![u8,
    SensorControl [
        CATASTROPHIC OFFSET(0) NUMBITS(1) [],
        LOCK OFFSET(7) NUMBITS(1) []
    ],
    SensorEnable [
        ENABLE OFFSET(0) NUMBITS(1) [],
        LOCK OFFSET(7) NUMBITS(1) []
    ],
    SmiControl [ LOCK OFFSET(7) NUMBITS(1) [] ],
    HotControl [ LOCK OFFSET(0) NUMBITS(1) [] ],
    DeviceDisable [ DISABLE OFFSET(0) NUMBITS(1) [] ],
    Misc0 [ ENABLE OFFSET(0) NUMBITS(1) [] ]
];
register_bitfields![u16,
    SensorPower [
        TRIP OFFSET(0) NUMBITS(9) [],
        NATIVE_CONFIG OFFSET(9) NUMBITS(6) [],
        LOCK OFFSET(15) NUMBITS(1) []
    ],
    Levels2 [
        PMC_ENABLE OFFSET(14) NUMBITS(1) [],
        LOCK OFFSET(15) NUMBITS(1) []
    ],
    HotLevel [ ENABLE OFFSET(15) NUMBITS(1) [] ],
    MiscA4 [ ENABLE OFFSET(0) NUMBITS(3) [] ]
];
register_bitfields![u32,
    Levels [
        T0 OFFSET(0) NUMBITS(9) [],
        T1 OFFSET(10) NUMBITS(9) [],
        T2 OFFSET(20) NUMBITS(9) [],
        ENABLE OFFSET(29) NUMBITS(1) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    DmiThermal [
        BIT0 OFFSET(0) NUMBITS(1) [],
        CLEAR OFFSET(4) NUMBITS(4) [],
        BIT8 OFFSET(8) NUMBITS(1) [],
        CLEAR2 OFFSET(9) NUMBITS(2) [],
        BIT11 OFFSET(11) NUMBITS(1) []
    ]
];
register_map! {
    #![bus(MmioBus)]
    thermal_registers {
        0x00 => _,
        0x04 => control: SensorControl::Register { Read, Write },
        0x05 => _,
        0x06 => status: u8 { Read, Write },
        0x07 => _,
        0x08 => enable: SensorEnable::Register { Read, Write },
        0x09 => _,
        0x0a => report_lock: u8 { Read, Write },
        0x0b => _,
        0x0c => smi: SmiControl::Register { Read, Write },
        0x0d => _,
        0x10 => catastrophic: u16 { Read, Write },
        0x12 => _,
        0x1c => power: SensorPower::Register { Read, Write },
        0x1e => _,
        0x40 => levels: Levels::Register { Read, Write },
        0x44 => _,
        0x50 => levels2: Levels2::Register { Read, Write },
        0x52 => _,
        0x60 => hot: HotLevel::Register { Read, Write },
        0x62 => hot_control: HotControl::Register { Read, Write },
        0x63 => _,
        0x80 => auxiliary_status: u8 { Read, Write },
        0x81 => _,
        0xa4 => misc_a4: MiscA4::Register { Read, Write },
        0xa6 => _,
        0xc0 => misc0: Misc0::Register { Read, Write },
        0xc1 => _,
        0xc4 => misc4: u32 { Read, Write },
        0xc8 => misc8: u32 { Read, Write },
        0xcc => calibration: u16 { Read },
        0xce => _,
        0xd0 => misc_d0: u32 { Read, Write },
        0xd4 => _,
        0xe0 => misc_e0: u32 { Read, Write },
        0xe4 => misc_e4: u32 { Read, Write },
        0xe8 => misc_e8: u32 { Read, Write },
        0xec => _,
        0xf0 => disabled: DeviceDisable::Register { Read },
        0xf1 => _: 0xf0f,
    }
}
use thermal_registers::Interface as _;
fn lp_cross_throttle_levels() -> (u32, u32, u32) {
    const MSR_TEMPERATURE_TARGET: u32 = 0x1a2;
    let lo = unsafe { fstart_arch::x86::msr::rdmsr(MSR_TEMPERATURE_TARGET) } as u32;
    let mut temp = (lo >> 16) & 0xff;
    let tcc = (lo >> 24) & 0x3f;
    if (lo & 0x7f) == 0 && temp > tcc {
        temp -= tcc;
    }
    let encode = |c: u32| (c + 50) * 2;
    (encode(temp), encode(temp + 5), encode(temp + 10))
}
/// # Safety
/// Actual cold PCH-H/LP, exclusive assigned PCI thermal BAR mapped UC, GPIO B23,
/// PWRM and DMI thermal controls. No AP/SMI/OS owner. The canonical allocator
/// owns this exact BAR0 window; no temporary or invented mapping is accepted.
/// Partial locks are irreversible and any failure forbids replay.
pub(crate) unsafe fn initialize(
    config: Config,
    pcr: &Pcr,
    pmc: pmc_registers::Real,
    window: PciWindow,
) -> Result<Outcome, Error> {
    let trip = config.encoded()?;
    let kind = hsio::Silicon::read(&EcamDevice::new(0, 0x1f, 0))?.kind();
    let device = EcamDevice::new(0, 0x14, 2);
    if device.vendor_id() != 0x8086 || device.read16(0xa) != 0x1180 {
        return Err(Error::Device);
    }
    let base = usize::try_from(window.base).map_err(|_| Error::Resource)?;
    if window.kind != PciWindowKind::Mmio
        || fstart_pci::PCI_MEMORY_BAR::PREFETCHABLE.is_set(device.read32(0x10))
        || base == 0
        || base & 0xfff != 0
        || window.size < 0x1000
        || window.base.checked_add(window.size).is_none()
        || usize::try_from(window.base + window.size - 1).is_err()
        || device.memory_bar(0x10) != Some(window.base)
    {
        return Err(Error::Resource);
    }
    unsafe { device.register::<u16, PCI_COMMAND_BITS::Register>(4) }
        .modify(PCI_COMMAND_BITS::MEMORY_SPACE::SET);
    if device.read16(4) & 2 == 0 {
        return Err(Error::Readback);
    }
    // SAFETY: `base` is the validated BAR0 UC MMIO window of at least 0x1000 bytes.
    let r = unsafe { thermal_registers::Real::new(MmioBus::from_addr(base)) };
    if r.disabled().is_set(DeviceDisable::DISABLE)
        || r.control().is_set(SensorControl::LOCK)
        || r.enable().is_set(SensorEnable::LOCK)
        || r.smi().is_set(SmiControl::LOCK)
        || r.hot_control().is_set(HotControl::LOCK)
        || r.power().is_set(SensorPower::LOCK)
        || r.levels().is_set(Levels::LOCK)
        || r.levels2().is_set(Levels2::LOCK)
    {
        return Err(Error::Locked);
    }
    let pad = Group::B.pad_for(kind, 23)?;
    let pchhot = pcr
        .register::<PadDw0::Register>(pad.info_for(kind)?.port, pad.config_offset_for(kind)?)?
        .read(PadDw0::MODE)
        == 2;
    r.catastrophic().set(0x14a);
    // Explicit boot thermal-status acknowledgement: only observed RW1C bits,
    // not a blanket FF write that also consumes newly arriving events.
    r.status().set(r.status().get());
    r.auxiliary_status().set(r.auxiliary_status().get());
    r.report_lock().set(1);
    if pchhot {
        r.hot().write(HotLevel::ENABLE::SET);
    }
    let (t0, t1, t2) = match kind {
        dmi::Kind::H => (0x13c, 0x142, 0x148),
        dmi::Kind::Lp => lp_cross_throttle_levels(),
    };
    r.levels()
        .write(Levels::T0.val(t0) + Levels::T1.val(t1) + Levels::T2.val(t2));
    r.levels().modify(Levels::LOCK::SET + Levels::ENABLE::SET);
    if kind == dmi::Kind::Lp {
        r.levels2().modify(Levels2::PMC_ENABLE::SET);
        pmc.pmsync()
            .modify(pmc::FinalLock::TT_STATE.val(1) + pmc::FinalLock::TT_EN::SET);
        pmc.pmsync().modify(pmc::FinalLock::LOCK::SET);
    }
    r.power()
        .write(SensorPower::NATIVE_CONFIG.val(0x25) + SensorPower::TRIP.val(trip));
    r.misc0().modify(Misc0::ENABLE::SET);
    r.misc4()
        .set((r.misc4().get() & !((1 << 12) | (1 << 11))) | 0x7c0);
    match kind {
        dmi::Kind::H => {
            r.misc8().set((r.misc8().get() & 0xffff) | 0x00100000);
            r.misc_d0().set(
                (r.misc_d0().get() & !((1 << 25) | (1 << 23) | (1 << 22) | (1 << 21))) | (1 << 24),
            );
        }
        dmi::Kind::Lp => {
            r.misc_d0().set(
                (r.misc_d0().get() & !((1 << 25) | (1 << 24) | (1 << 22))) | (1 << 23) | (1 << 21),
            );
        }
    }
    r.misc_e4()
        .set((r.misc_e4().get() & !0x0600070e) | 0x19000810);
    r.misc_e8().set((r.misc_e8().get() & !0xff00) | 0x8000);
    if r.calibration().get() == 0 {
        r.misc_e0().set(0x800002be);
    }
    r.misc_a4().modify(MiscA4::ENABLE.val(7));
    r.enable().modify(SensorEnable::ENABLE::SET);
    if kind == dmi::Kind::H {
        pcr.register::<DmiThermal::Register>(Port::Dmi, 0x2238)?
            .modify(
                DmiThermal::CLEAR.val(0)
                    + DmiThermal::CLEAR2.val(0)
                    + DmiThermal::BIT11::SET
                    + DmiThermal::BIT8::SET
                    + DmiThermal::BIT0::SET,
            );
    }
    r.control()
        .modify(SensorControl::LOCK::SET + SensorControl::CATASTROPHIC::SET);
    r.smi().modify(SmiControl::LOCK::SET);
    r.hot_control().modify(HotControl::LOCK::SET);
    r.levels2().modify(Levels2::LOCK::SET);
    r.enable().modify(SensorEnable::LOCK::SET);
    r.power().modify(SensorPower::LOCK::SET);
    if !r
        .control()
        .matches_all(SensorControl::LOCK::SET + SensorControl::CATASTROPHIC::SET)
        || !r
            .enable()
            .matches_all(SensorEnable::LOCK::SET + SensorEnable::ENABLE::SET)
        || !r.levels().matches_all(
            Levels::LOCK::SET
                + Levels::ENABLE::SET
                + Levels::T0.val(t0)
                + Levels::T1.val(t1)
                + Levels::T2.val(t2),
        )
        || !r.power().matches_all(
            SensorPower::LOCK::SET
                + SensorPower::TRIP.val(trip)
                + SensorPower::NATIVE_CONFIG.val(0x25),
        )
        || !r.smi().is_set(SmiControl::LOCK)
        || !r.hot_control().is_set(HotControl::LOCK)
        || !r.levels2().is_set(Levels2::LOCK)
        || pchhot && !r.hot().is_set(HotLevel::ENABLE)
    {
        return Err(Error::Readback);
    }
    Ok(Outcome {
        low_trip_c: ((trip / 2) - 50) as u8,
        pchhot_native: pchhot,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_default_and_highest_representable_trip_are_valid_but_higher_policy_is_rejected() {
        assert_eq!(Config::NATIVE.encoded(), Ok(200));
        assert_eq!(Config { low_trip_c: 205 }.encoded(), Ok(510));
        assert_eq!(Config { low_trip_c: 206 }.encoded(), Err(Error::Policy));
    }
}
