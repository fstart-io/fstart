// SPDX-License-Identifier: MIT OR Apache-2.0
//! Nuvoton NCT6797D PnP resources, pin policy and banked hardware monitor.

use crate::{ConfigMode, IoResource, SuperIo, SuperIoChip, SuperIoConfig};
use fstart_core::{
    pio::{IndexedPioRegister, PioRegister},
    services::{
        device::DeviceError,
        timer::{Timer, poll_until},
    },
};
use tock_registers::{
    RegisterLongName,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

pub const CONFIG_PORT: u16 = 0x4e;
const HWM_LDN: u8 = 0x0b;

register_bitfields![u8,
    /// ErP LDN 16h, CR30h (8 bits).
    ErpActivation [ ENABLE OFFSET(0) NUMBITS(1) [] ],
    /// ErP LDN 16h, CRf4h (8 bits).
    ErpTrimClock [ SELECT OFFSET(0) NUMBITS(3) [Calibration = 2] ],
    /// ErP LDN 16h, CRf6h (8 bits).
    ErpTrimLatch [ ENABLE OFFSET(0) NUMBITS(1) [] ],
    /// ErP LDN 16h, CRf7h (8 bits).
    ErpTrimCode [ VALUE OFFSET(0) NUMBITS(6) [] ],
    /// HWM index 4eh (8 bits), at I/O base+5/+6.
    MonitorBank [ SELECT OFFSET(0) NUMBITS(4) [] ],
    /// HWM bank 0, index 40h (8 bits).
    MonitorControl [ START OFFSET(0) NUMBITS(1) [] ],
    /// HWM bank 0, index 4ch (8 bits).
    MonitorOutputControl [ BIT3 OFFSET(3) NUMBITS(1) [] ],
    /// HWM auxiliary decode +0dh (8 bits).
    AuxiliaryControl [ ENABLE OFFSET(0) NUMBITS(1) [] ],
    /// HWM fan banks, index 36h (8 bits).
    CriticalPwm [ OVERRIDE OFFSET(0) NUMBITS(1) [] ],
    /// HWM fan banks, index 02h (8 bits).
    FanMode [
        CONTROL OFFSET(4) NUMBITS(4) [
            Manual = 0,
            SmartFan = 4
        ],
        LOW_BITS OFFSET(0) NUMBITS(3) []
    ],
];

pub struct Nct6797dChip;
impl SuperIoChip for Nct6797dChip {
    const ENTER_SEQ: &'static [u8] = &[0x87, 0x87];
    const EXIT_REG: u8 = 0;
    const EXIT_VAL: u8 = 0;
    const EXIT_RAW: Option<u8> = Some(0xaa);
    const CHIP_ID: u16 = 0xd450;
    const CHIP_ID_MASK: u16 = 0xfff0;
    const COM1_LDN: Option<u8> = Some(2);
    const COM2_LDN: Option<u8> = None;
    const KBC_LDN: Option<u8> = Some(5);
    const MOUSE_LDN: Option<u8> = Some(5);
    const MOUSE_IRQ_SECONDARY: bool = true;
    const EC_LDN: Option<u8> = None;
    const GPIO_LDN: Option<u8> = None;
    const CIR_LDN: Option<u8> = None;
    const PARALLEL_LDN: Option<u8> = Some(1);

    fn validate_config(config: &SuperIoConfig) -> Result<(), DeviceError> {
        if config.com2.is_some()
            || config.env_controller.is_some()
            || config.gpio.is_some()
            || config.cir.is_some()
        {
            return Err(DeviceError::ConfigError);
        }
        if config.com1.is_some_and(|com| !valid_window(com.io_base))
            || config
                .parallel
                .is_some_and(|parallel| !valid_window(parallel.io_base))
            || config.keyboard.is_some_and(|kbc| {
                !(1..0x1000).contains(&kbc.io_base) || !(1..0x1000).contains(&kbc.io_ext)
            })
        {
            return Err(DeviceError::ConfigError);
        }
        Ok(())
    }
}

pub type Nct6797d = SuperIo<Nct6797dChip>;

fn valid_window(base: u16) -> bool {
    (8..0x1000).contains(&base) && base.is_multiple_of(8)
}

fn require_chip(session: &ConfigMode<'_, Nct6797dChip>) -> Result<(), DeviceError> {
    if Nct6797dChip::matches_chip_id(session.read_chip_id()) {
        Ok(())
    } else {
        Err(DeviceError::InitFailed)
    }
}

/// Pin, power and HWM policy registers used by board tables. The normal
/// COM1/KBC/parallel resources are configured through [`SuperIoConfig`].
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum PinDevice {
    Parallel = 1,
    Serial = 2,
    Gpio678 = 7,
    Watchdog = 8,
    Gpio12345 = 9,
    Acpi = 0x0a,
    Hwmon = HWM_LDN,
    Gpio0 = 0x0e,
    GpioOpenDrain = 0x0f,
    DeepSleep = 0x12,
    Erp = 0x16,
}

/// A byte RMW of an OEM policy register; `preserve = 0` is a direct write.
/// Preserve values come from the firmware or datasheet, not reset snapshots.
#[derive(Clone, Copy)]
pub struct ByteUpdate {
    pub register: u8,
    pub preserve: u8,
    pub value: u8,
}

impl ByteUpdate {
    fn apply(self, register: &(impl Readable<T = u8> + Writeable<T = u8>)) {
        let old = if self.preserve == 0 {
            0
        } else {
            register.get()
        };
        register.set(old & self.preserve | self.value);
    }
}

#[derive(Clone, Copy)]
pub enum PinUpdate {
    Global(ByteUpdate),
    Device(PinDevice, ByteUpdate),
}

/// HWM and optional auxiliary I/O decode; mux and sensor wiring belong to the
/// board's pin and monitor programs.
#[derive(Clone, Copy)]
pub struct HwmonConfig {
    pub base: u16,
    pub auxiliary: Option<u16>,
    /// The monitor device's own configuration bytes, written while its
    /// decode is off.
    pub setup: &'static [ByteUpdate],
}

impl Nct6797d {
    /// Construct at the board-wired 4eh/4fh pair. Use the common `init` for
    /// COM1, keyboard/mouse and optional parallel resources.
    pub fn at_4e(config: SuperIoConfig) -> Result<Self, DeviceError> {
        Self::new_at_base(config, CONFIG_PORT)
    }

    /// Apply pin mux, ACPI or GPIO settings at the requested boot phase.
    pub fn configure_pins(&self, updates: &[PinUpdate]) -> Result<(), DeviceError> {
        if updates.iter().any(|entry| match entry {
            PinUpdate::Global(update) => {
                !(0x10..0x30).contains(&update.register) || matches!(update.register, 0x20 | 0x21)
            }
            PinUpdate::Device(_, update) => update.register != 0x30 && update.register < 0x90,
        }) {
            return Err(DeviceError::ConfigError);
        }
        let session = self.config_mode();
        require_chip(&session)?;
        for entry in updates {
            let update = match *entry {
                PinUpdate::Global(update) => update,
                PinUpdate::Device(device, update) => {
                    session.logical_device(device as u8);
                    update
                }
            };
            update.apply(&session.register::<()>(update.register));
        }
        Ok(())
    }

    /// Enable or disable the ErP low-power policy bit (NuvEUPPei).
    pub fn configure_erp(&self, enabled: bool) -> Result<(), DeviceError> {
        let session = self.config_mode();
        require_chip(&session)?;
        session.logical_device(PinDevice::Erp as u8);
        session
            .register::<ErpActivation::Register>(0x30)
            .modify(ErpActivation::ENABLE.val(u8::from(enabled)));
        Ok(())
    }

    /// Latch the live six-bit calibration value into the ErP trim control.
    /// The caller supplies the settling delay for this board. A failed latch
    /// exits config mode without starting trim measurement.
    pub fn calibrate_erp(&self, timer: &dyn Timer, settle_us: u64) -> Result<(), DeviceError> {
        // NCT6797DPeiInit 9029f23e-e1ee-40d1-9382-36dd61a63eaa, 09efadd1.
        let session = self.config_mode();
        require_chip(&session)?;
        let mut erp = session.logical_device(PinDevice::Erp as u8);
        let clock = session.register::<ErpTrimClock::Register>(0xf4);
        clock.modify(ErpTrimClock::SELECT::Calibration);
        erp.write(0xf3, 0x10);
        let latch = session.register::<ErpTrimLatch::Register>(0xf6);
        poll_until(timer, 1_000, || {
            latch.modify(ErpTrimLatch::ENABLE::CLEAR);
            (!latch.is_set(ErpTrimLatch::ENABLE)).then_some(())
        })
        .ok_or(DeviceError::InitFailed)?;
        erp.write(0xf5, 0xc1);
        timer.delay_us(settle_us);
        let measured = session
            .register::<ErpTrimCode::Register>(0xf0)
            .read(ErpTrimCode::VALUE);
        session
            .register::<ErpTrimCode::Register>(0xf7)
            .modify(ErpTrimCode::VALUE.val(measured));
        erp.write(0xf5, 0xc0);
        latch.modify(ErpTrimLatch::ENABLE::SET);
        Ok(())
    }

    /// Enable the two PnP resources before any banked HWM I/O. The platform
    /// must first enable their upstream LPC/eSPI decode.
    pub fn enable_hwmon(&self, config: HwmonConfig) -> Result<HardwareMonitor, DeviceError> {
        if !valid_window(config.base)
            || config
                .auxiliary
                .is_some_and(|base| !valid_window(base) || base == config.base)
            || config.setup.iter().any(|update| update.register < 0x90)
        {
            return Err(DeviceError::ConfigError);
        }
        let session = self.config_mode();
        require_chip(&session)?;
        let mut device = session.logical_device(HWM_LDN);
        let base = IoResource::Primary(config.base);
        device.set_enabled(false);
        device.set_io_base(base);
        if let Some(auxiliary) = config.auxiliary {
            device.set_io_base(IoResource::Secondary(auxiliary));
        }
        for update in config.setup {
            update.apply(&session.register::<()>(update.register));
        }
        device.set_enabled(true);
        if !device.is_enabled()
            || !device.matches_io_base(base)
            || config
                .auxiliary
                .is_some_and(|auxiliary| !device.matches_io_base(IoResource::Secondary(auxiliary)))
        {
            device.set_enabled(false);
            return Err(DeviceError::InitFailed);
        }
        Ok(HardwareMonitor {
            base: config.base,
            auxiliary: config.auxiliary,
        })
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum HwmBank {
    Bank0 = 0,
    Bank1 = 1,
    Bank2 = 2,
    Bank3 = 3,
    Bank4 = 4,
    Bank6 = 6,
    Bank8 = 8,
    Bank9 = 9,
}

/// One ordered same-bank group of sensor/controller configuration bytes.
pub struct MonitorUpdate<'a> {
    pub bank: HwmBank,
    pub registers: &'a [ByteUpdate],
}

/// Physical fan control banks wired by the platform. This does not identify
/// board connectors or their temperature source.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum FanChannel {
    Bank1 = 1,
    Bank2 = 2,
    Bank3 = 3,
    Bank8 = 8,
    Bank9 = 9,
}

/// Smart Fan control bytes. The indices not represented here (e.g. fan mode
/// electrical selection in bank 0) remain explicit board monitor policy.
pub struct FanCurve {
    pub channel: FanChannel,
    pub temperature_source: u8,
    pub temperature_points: Option<[u8; 4]>,
    pub duty_points: [u8; 4],
    pub critical_pwm_override: Option<u8>,
    pub critical_temperature: u8,
    /// Board settings for the fan bank's 66h and 67h extension bytes.
    pub extension: [u8; 2],
    pub step_up: u8,
    pub step_down: u8,
    /// Low mode bits 2:0; Smart Fan setup preserves the live bit 3.
    pub mode_low_bits: u8,
}

/// Serialized HWM index/data access at base+5/base+6. Never share a live
/// monitor with an SMI or another CPU without external arbitration.
pub struct HardwareMonitor {
    base: u16,
    auxiliary: Option<u16>,
}

impl HardwareMonitor {
    fn register<R: RegisterLongName>(&self, index: u8) -> IndexedPioRegister<R> {
        IndexedPioRegister::ports(self.base + 5, self.base + 6, index)
    }

    fn with_bank(&mut self, bank: u8, apply: impl FnOnce(&Self)) {
        let select = self.register::<MonitorBank::Register>(0x4e);
        let original = select.get();
        select.set(MonitorBank::SELECT.val(bank).modify(original));
        apply(self);
        select.set(original);
    }

    /// Board's ordered monitor program, for initial fan output and sensor
    /// setup. Bank changes are explicit and restored around each group.
    pub fn configure(&mut self, program: &[MonitorUpdate<'_>]) -> Result<(), DeviceError> {
        if program
            .iter()
            .flat_map(|group| group.registers)
            .any(|update| update.register == 0x4e)
        {
            return Err(DeviceError::ConfigError);
        }
        for group in program {
            self.with_bank(group.bank as u8, |monitor| {
                for update in group.registers {
                    update.apply(&monitor.register::<()>(update.register));
                }
            });
        }
        Ok(())
    }

    /// Program the optional secondary decode. Its board-assigned range must
    /// extend through +16h and be forwarded by the upstream LPC decode.
    pub fn configure_auxiliary(&mut self, control_16: u8) -> Result<(), DeviceError> {
        // SioProtocol 3a19c267-0170-4de3-9d2d-45b248ea14cd, RVA 702h..71eh.
        let base = self
            .auxiliary
            .ok_or(DeviceError::MissingResource("hwmon_auxiliary"))?;
        PioRegister::<u8, AuxiliaryControl::Register>::new(base + 0x0d)
            .modify(AuxiliaryControl::ENABLE::SET);
        PioRegister::<u8>::new(base + 0x16).set(control_16);
        Ok(())
    }

    /// Program the curve before handing a channel to Smart Fan control.
    pub fn configure_fan(&mut self, curve: &FanCurve) {
        self.with_bank(curve.channel as u8, |monitor| {
            for (index, value) in (0x66..).zip(curve.extension) {
                monitor.register::<()>(index).set(value);
            }
            if let Some(points) = curve.temperature_points {
                for (index, value) in (0x21..).zip(points) {
                    monitor.register::<()>(index).set(value);
                }
            }
            for (index, value) in (0x27..).zip(curve.duty_points) {
                monitor.register::<()>(index).set(value);
            }
            if let Some(duty) = curve.critical_pwm_override {
                monitor.register::<()>(0x37).set(duty);
            }
            monitor
                .register::<CriticalPwm::Register>(0x36)
                .modify(CriticalPwm::OVERRIDE.val(u8::from(curve.critical_pwm_override.is_some())));
            monitor.register::<()>(0x35).set(curve.critical_temperature);
            monitor.register::<()>(0x00).set(curve.temperature_source);
            monitor.register::<()>(0x03).set(curve.step_up);
            monitor.register::<()>(0x04).set(curve.step_down);
            monitor
                .register::<FanMode::Register>(0x02)
                .modify(FanMode::CONTROL::SmartFan + FanMode::LOW_BITS.val(curve.mode_low_bits));
        });
    }

    /// PEI manual cooling before the temperature path and curve are ready.
    pub fn set_manual_fan(&mut self, channel: FanChannel, mode_low_bits: u8, duty: u8) {
        self.with_bank(channel as u8, |monitor| {
            monitor
                .register::<FanMode::Register>(0x02)
                .write(FanMode::CONTROL::Manual + FanMode::LOW_BITS.val(mode_low_bits));
            monitor.register::<()>(0x09).set(duty);
        });
    }

    pub fn start(&mut self) {
        self.with_bank(0, |monitor| {
            // SioDxeInit 4e82091e-32a1-4689-8a00-cde41ed63cdd, RVA 2178h.
            monitor
                .register::<MonitorControl::Register>(0x40)
                .modify(MonitorControl::START::SET);
            monitor
                .register::<MonitorOutputControl::Register>(0x4c)
                .modify(MonitorOutputControl::BIT3::CLEAR);
        });
    }
}
