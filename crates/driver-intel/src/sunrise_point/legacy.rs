// SPDX-License-Identifier: MIT OR Apache-2.0
//! The PC/AT devices behind the LPC bridge, and the bridge's power control.

use super::{espi, hsio};
use crate::pch::{
    irq,
    lpc::{self, Error},
    pcr::{Pcr, Port},
};
use fstart_pci::ecam::EcamDevice;
use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::register_bitfields;

register_bitfields![u8,
    SerialIrqControl [
        CONTINUOUS OFFSET(6) NUMBITS(1) [],
        ENABLE OFFSET(7) NUMBITS(1) []
    ],
    ClockControl [ CLKRUN OFFSET(0) NUMBITS(1) [] ],
    PpiControl [
        SERR_DISABLE OFFSET(2) NUMBITS(1) [],
        STATUS OFFSET(4) NUMBITS(4) []
    ]
];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SerialIrq {
    Disabled,
    Continuous,
    Quiet,
}

register_bitfields![u32,
    PowerControl [
        LOW OFFSET(0) NUMBITS(4) [],
        CLEAR OFFSET(8) NUMBITS(3) [],
        BIT13 OFFSET(13) NUMBITS(1) []
    ]
];

/// Native pch.c LPC PRC power policy; the post-PCI legacy initializer owns
/// CLKRUN, so it is not programmed a second time here.
/// # Safety
/// Own the actual cold H LPC PCR, before final endpoint masks/locks.
pub(crate) unsafe fn configure_power(pcr: &Pcr) -> Result<(), Error> {
    use tock_registers::interfaces::ReadWriteable;
    let r = pcr.register::<PowerControl::Register>(Port::Lpc, 0x341c)?;
    if r.get() == u32::MAX {
        return Err(Error::Unavailable);
    }
    let fields = PowerControl::LOW.val(15) + PowerControl::CLEAR.val(0) + PowerControl::BIT13::SET;
    r.modify(fields);
    if !r.matches_all(fields) {
        return Err(Error::Readback);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub serial_irq: SerialIrq,
    pub pcat: bool,
    pub interrupts: irq::Policy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitError {
    Device,
    Espi(espi::Error),
    Irq(irq::Error),
    Pic(Error),
}

/// Native LPC device initialization, AFTER canonical PCI resource assignment.
/// Flash control belongs to the separately owned SPI function; never reuse an
/// ICH BIOS-control/RCBA programming path here.
/// # Safety
/// Own actual PCH-H PCI/PCR, IOAPIC/LAPIC and decoded PC/AT ports. Run only in
/// the authenticated cold successor, with interrupts disabled and no AP/OS
/// competitors. Any partial failure is fatal, not a retry/rollback request.
pub unsafe fn initialize(
    lpc: &EcamDevice,
    pcr: &Pcr,
    pci: &fstart_pci::PciEcam,
    policy: Policy,
    delay: &mut impl embedded_hal::delay::DelayNs,
) -> Result<espi::Interface, InitError> {
    use fstart_arch::x86::legacy_pc;
    use fstart_core::pio::PioRegister;
    use tock_registers::interfaces::ReadWriteable;
    let silicon = hsio::Silicon::read(lpc).map_err(|_| InitError::Device)?;
    policy.interrupts.validate().map_err(InitError::Irq)?;
    legacy_pc::initialize_isa_dma();
    let ppi = PioRegister::<u8, PpiControl::Register>::new(0x61);
    let status = ppi.read(PpiControl::STATUS);
    ppi.write(PpiControl::STATUS.val(status) + PpiControl::SERR_DISABLE::SET);
    PioRegister::<u8>::new(0x70).set(0x80); // Native NMI disable, CMOS index 0.
    unsafe { lpc.register::<u8, ClockControl::Register>(0xe0) }.modify(ClockControl::CLKRUN::SET);
    let interface =
        unsafe { espi::initialize(lpc, pcr, silicon.kind(), delay) }.map_err(InitError::Espi)?;
    let serial = unsafe { lpc.register::<u8, SerialIrqControl::Register>(0x64) };
    if policy.serial_irq == SerialIrq::Disabled {
        serial.modify(SerialIrqControl::ENABLE::CLEAR);
    } else {
        // Quiet mode requires the initial continuous frame on this PCH.
        serial.modify(SerialIrqControl::ENABLE::SET + SerialIrqControl::CONTINUOUS::SET);
        if policy.serial_irq == SerialIrq::Quiet {
            serial.modify(SerialIrqControl::CONTINUOUS::CLEAR);
        }
    }
    let p2sb = EcamDevice::new(0, 0x1f, 1);
    unsafe { irq::initialize_ioapic(pcr, &p2sb, irq::IOAPIC_ID, irq::IOAPIC_ENTRIES) }
        .map_err(InitError::Irq)?;
    irq::assign_pic_lines(pcr, pci, policy.interrupts).map_err(InitError::Irq)?;
    if policy.pcat {
        // SAFETY: the caller's contract, after `initialize_ioapic`.
        unsafe { lpc::initialize_pic() }.map_err(InitError::Pic)?;
    }
    Ok(interface)
}
