// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! A root port: Ampere's wrapper registers around a Synopsys DesignWare
//! controller, and its link training. From edk2-platforms AmpereAltraPkg
//! `Ac01PcieLib/PcieCore.c`.

use super::Link;
use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_core::services::{Timer, timer::poll_until};
use fstart_pci::register::ConfigRegister;
use fstart_pci::{
    DwordReads, EcamDevice, PCI_AER_UNCORRECTABLE_STATUS, PCI_CLASS_REVISION, PCI_EXP_LNKCAP,
    PCI_EXP_LNKCTL, PCI_EXP_SLTCAP, PCI_EXT_CAP_ID_AER, PCI_INTERRUPT_PIN, PCI_PRIMARY_BUS,
    PCI_VENDOR_ID, is_crs_vendor_device,
};
use tock_registers::interfaces::{ReadWriteable, Readable};
use tock_registers::{LocalRegisterCopy, RegisterLongName, fields::FieldValue, register_bitfields};

register_bitfields![u32,
    /// Wrapper Link Control (0x00, 32 bit).
    LINK_CTRL [
        LTSSM_ENABLE OFFSET(0) NUMBITS(1) [],
    ],
    /// Wrapper Link Status (0x04, 32 bit).
    LINK_STAT [
        DATA_LINK_UP OFFSET(0) NUMBITS(1) [],
        PHY_LINK_UP OFFSET(1) NUMBITS(1) [],
        PIPE_CLOCK_UNSTABLE OFFSET(2) NUMBITS(1) [],
        LTSSM OFFSET(8) NUMBITS(6) [
            L0 = 0x11,
        ],
    ],
    /// Wrapper Interrupt Select (0x0c, 32 bit).
    IRQ_SEL [
        INT_PIN OFFSET(8) NUMBITS(8) [
            IntA = 1,
        ],
    ],
    /// Registers of one control or status bit: Block Event Status (0x3c),
    /// Reset (0xc000), Clock (0xc004), Memory Ready (0xc104) and RAM Shutdown
    /// (0xc10c), 32 bit each.
    FLAG [
        ON OFFSET(0) NUMBITS(1) [],
    ],
    /// Port Link Control (config 0x710, 32 bit).
    PORT_LINK_CTRL [
        LINK_CAPABLE OFFSET(16) NUMBITS(6) [],
    ],
    /// Filter Mask 2 (config 0x720, 32 bit).
    FILTER_MASK_2 [
        VENDOR_MESSAGE_0_DROP OFFSET(0) NUMBITS(1) [],
        VENDOR_MESSAGE_1_DROP OFFSET(1) NUMBITS(1) [],
        DATA_ABORT_FOR_UNEXPECTED_COMPLETION OFFSET(2) NUMBITS(1) [],
    ],
    /// Gen2 Control (config 0x80c, 32 bit).
    GEN2_CTRL [
        LANES OFFSET(8) NUMBITS(5) [],
    ],
    /// Gen3 Related (config 0x890, 32 bit).
    GEN3_RELATED [
        EQ_PHASE_2_3_DISABLE OFFSET(9) NUMBITS(1) [],
        RX_EQ_REGARDLESS OFFSET(13) NUMBITS(1) [],
        /// Which rate's copy of the equalization registers is accessed.
        RATE_SHADOW OFFSET(24) NUMBITS(2) [
            Gen3 = 0,
            Gen4 = 1,
        ],
    ],
    /// Gen3 Equalization Control (config 0x8a8, 32 bit).
    GEN3_EQ_CTRL [
        FEEDBACK_MODE OFFSET(0) NUMBITS(4) [
            FigureOfMerit = 1,
        ],
        PRESET_VECTOR OFFSET(8) NUMBITS(16) [],
        INITIAL_EVALUATION OFFSET(24) NUMBITS(1) [],
    ],
    /// Miscellaneous Control 1 (config 0x8bc, 32 bit).
    MISC_CTRL_1 [
        READ_ONLY_WRITABLE OFFSET(0) NUMBITS(1) [],
    ],
    /// AMBA Error Response Default (config 0x8d0, 32 bit).
    AMBA_ERROR_RESPONSE [
        /// What a request answered with Configuration Request Retry reads as.
        CRS OFFSET(3) NUMBITS(2) [
            VendorId0001 = 2,
        ],
    ],
    /// AMBA Link Timeout (config 0x8d4, 32 bit).
    AMBA_LINK_TIMEOUT [
        MILLISECONDS OFFSET(0) NUMBITS(8) [],
    ],
    /// AMBA Ordering Control (config 0x8d8, 32 bit).
    AMBA_ORDERING_CTRL [
        ZERO_LENGTH_READ_FORWARD OFFSET(7) NUMBITS(1) [],
    ],
    /// DTI Master Control 0 (config 0xab0, 32 bit).
    DTIM_CTRL_0 [
        ROOT_PORT_ID OFFSET(0) NUMBITS(16) [],
    ],
    /// Auxiliary Clock Frequency (config 0xb40, 32 bit).
    AUX_CLK_FREQ [
        MHZ OFFSET(0) NUMBITS(9) [],
    ],
    /// Link Capabilities (PCI Express capability + 0x0c, 32 bit).
    LINK_CAP [
        SPEED OFFSET(0) NUMBITS(4) [],
        WIDTH OFFSET(4) NUMBITS(6) [],
        ASPM OFFSET(10) NUMBITS(2) [
            L0sL1 = 3,
        ],
    ],
    /// Link Control and Link Status (PCI Express capability + 0x10, 32 bit).
    LINK_CTRL_STAT [
        COMMON_CLOCK OFFSET(6) NUMBITS(1) [],
        SPEED OFFSET(16) NUMBITS(4) [],
        WIDTH OFFSET(20) NUMBITS(6) [],
        SLOT_CLOCK OFFSET(28) NUMBITS(1) [],
        /// Write-1-to-clear bandwidth notifications.
        BANDWIDTH_STATUS OFFSET(30) NUMBITS(2) [],
    ],
    /// Slot Capabilities (PCI Express capability + 0x14, 32 bit).
    SLOT_CAP [
        HOT_PLUG_CAPABLE OFFSET(6) NUMBITS(1) [],
        POWER_LIMIT_WATTS OFFSET(7) NUMBITS(8) [],
    ],
    /// AER Uncorrectable Error Mask (AER capability + 0x08, 32 bit).
    AER_MASK [
        COMPLETION_TIMEOUT OFFSET(14) NUMBITS(1) [],
    ],
    /// Lane Equalization Control of two lanes (Secondary PCI Express
    /// capability + 0x0c + 4 * n, 32 bit).
    LANE_EQ [
        TX_PRESET_0 OFFSET(0) NUMBITS(4) [],
        TX_PRESET_1 OFFSET(16) NUMBITS(4) [],
    ],
    /// Event Counter Control (RAS D.E.S. capability + 0x08, 32 bit).
    EVENT_COUNTER_CTRL [
        CLEAR OFFSET(0) NUMBITS(2) [
            NoChange = 0,
            All = 3,
        ],
        ENABLE OFFSET(2) NUMBITS(3) [
            NoChange = 0,
            All = 7,
        ],
        LANE OFFSET(8) NUMBITS(4) [],
        EVENT OFFSET(16) NUMBITS(12) [],
    ],
];

const LINK_CONTROL: BarReg<u32, LINK_CTRL::Register> = BarReg::new(0x00);
const LINK_STATUS: BarReg<u32, LINK_STAT::Register> = BarReg::new(0x04);
const IRQ_SELECT: BarReg<u32, IRQ_SEL::Register> = BarReg::new(0x0c);
/// Set once the link has come up since the last reset.
const LINK_UP_EVENT: BarReg<u32, FLAG::Register> = BarReg::new(0x3c);
const RESET: BarReg<u32, FLAG::Register> = BarReg::new(0xc000);
const CLOCK: BarReg<u32, FLAG::Register> = BarReg::new(0xc004);
const MEMORY_READY: BarReg<u32, FLAG::Register> = BarReg::new(0xc104);
const RAM_SHUTDOWN: BarReg<u32, FLAG::Register> = BarReg::new(0xc10c);
/// Bytes of one controller's wrapper registers.
pub const WRAPPER_SIZE: u32 = 0x1_0000;

const PORT_LINK_CONTROL: u16 = 0x710;
const FILTER_MASK_2_REG: u16 = 0x720;
const GEN2_CONTROL: u16 = 0x80c;
const GEN3_RELATED_REG: u16 = 0x890;
const GEN3_EQ_CONTROL: u16 = 0x8a8;
const MISC_CONTROL_1: u16 = 0x8bc;
const AMBA_ERROR_RESPONSE_REG: u16 = 0x8d0;
const AMBA_LINK_TIMEOUT_REG: u16 = 0x8d4;
const AMBA_ORDERING_CONTROL: u16 = 0x8d8;
const DTIM_CONTROL_0: u16 = 0xab0;
const AUX_CLOCK: u16 = 0xb40;
/// The PCI Express capability of a root port.
const PCIE_CAP: u16 = 0x70;
const LINK_CONTROL_2: u16 = 0x30;
const AER_UNCORRECTABLE_MASK: u16 = 0x08;
const EXT_CAP_RAS_DES: u16 = 0x000b;
const EXT_CAP_SECONDARY_PCIE: u16 = 0x0019;
const EXT_CAP_16GT: u16 = 0x0026;

/// The equalization presets EDK2 uses at 8 GT/s and 16 GT/s.
const GEN3_PRESET: u32 = 5;
const GEN4_PRESET: u8 = 0x57;
/// Presets 4, 5, 6, 8 and 9 take part in the equalization.
const EQ_PRESETS: u32 = 0x370;

const LINK_UP_TIMEOUT_US: u64 = 100_000;
const ENDPOINT_TIMEOUT_US: u64 = 500_000;
/// How often a link is trained again, at most.
pub const RETRAINS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    ItsMemoryNotReady,
    PipeClockUnstable,
}

/// A root port that has lanes.
#[derive(Clone, Copy)]
pub struct Port {
    pub wrapper: MmioWindow,
    pub config: EcamDevice<DwordReads>,
    /// The function a card in the slot shows up as while the port's
    /// secondary bus is its own device number.
    pub endpoint: EcamDevice<DwordReads>,
    /// PCI device ID the port gets.
    pub device_id: u16,
    pub width: u8,
    pub generation: u8,
    /// First lane of the port in its root complex's error counters.
    pub first_lane: u8,
}

fn register<R: RegisterLongName>(
    device: &EcamDevice<DwordReads>,
    offset: u16,
) -> ConfigRegister<EcamDevice<DwordReads>, R> {
    // SAFETY: the callers pass dword registers of a function that only this
    // code uses until enumeration.
    unsafe { ConfigRegister::new(*device, device.address(), offset) }
}

fn modify<R: RegisterLongName>(
    device: &EcamDevice<DwordReads>,
    offset: u16,
    value: FieldValue<u32, R>,
) {
    register(device, offset).modify(value);
}

fn read<R: RegisterLongName>(
    device: &EcamDevice<DwordReads>,
    offset: u16,
) -> LocalRegisterCopy<u32, R> {
    register(device, offset).extract()
}

impl Port {
    /// Set the controller up and start training its link.
    pub fn start(&self, timer: &dyn Timer) -> Result<(), Error> {
        let wrapper = self.wrapper;
        if !wrapper.reg(RESET).is_set(FLAG::ON) {
            wrapper.reg(RESET).modify(FLAG::ON::SET);
            timer.delay_ms(50);
        }
        wrapper.reg(RAM_SHUTDOWN).modify(FLAG::ON::CLEAR);
        poll_until(timer, 10, || {
            wrapper.reg(MEMORY_READY).is_set(FLAG::ON).then_some(())
        })
        .ok_or(Error::ItsMemoryNotReady)?;
        wrapper
            .reg(LINK_CONTROL)
            .modify(LINK_CTRL::LTSSM_ENABLE::CLEAR);
        wrapper.reg(CLOCK).modify(FLAG::ON::SET);
        wrapper.reg(RESET).modify(FLAG::ON::CLEAR);
        // Nothing reports that the reset is released.
        timer.delay_us(1);
        poll_until(timer, 20_000, || {
            let stable = !wrapper
                .reg(LINK_STATUS)
                .is_set(LINK_STAT::PIPE_CLOCK_UNSTABLE);
            stable.then_some(())
        })
        .ok_or(Error::PipeClockUnstable)?;

        self.with_read_only_writable(|config| {
            self.configure(config);
            wrapper
                .reg(LINK_CONTROL)
                .modify(LINK_CTRL::LTSSM_ENABLE::SET);
        });
        Ok(())
    }

    fn configure(&self, config: &EcamDevice<DwordReads>) {
        let (width, speed) = (u32::from(self.width), u32::from(self.generation));
        // No hot-plug service runs, so the slot does not offer hot-plug.
        modify(
            config,
            PCIE_CAP + PCI_EXP_SLTCAP,
            SLOT_CAP::HOT_PLUG_CAPABLE::CLEAR + SLOT_CAP::POWER_LIMIT_WATTS.val(75),
        );
        modify(config, DTIM_CONTROL_0, DTIM_CTRL_0::ROOT_PORT_ID.val(0));
        modify(
            config,
            PORT_LINK_CONTROL,
            PORT_LINK_CTRL::LINK_CAPABLE.val(2 * width - 1),
        );
        modify(config, GEN2_CONTROL, GEN2_CTRL::LANES.val(width));
        modify(
            config,
            PCIE_CAP + PCI_EXP_LNKCAP,
            LINK_CAP::WIDTH.val(width) + LINK_CAP::SPEED.val(speed) + LINK_CAP::ASPM::L0sL1,
        );
        // Bits 3:0 are the target speed. Only write this half of the dword:
        // Link Status 2 above it has write-1-to-clear bits.
        let control = config.read16(PCIE_CAP + LINK_CONTROL_2);
        config.write16(PCIE_CAP + LINK_CONTROL_2, control & !0xf | speed as u16);
        modify(
            config,
            FILTER_MASK_2_REG,
            FILTER_MASK_2::VENDOR_MESSAGE_0_DROP::CLEAR
                + FILTER_MASK_2::VENDOR_MESSAGE_1_DROP::CLEAR
                + FILTER_MASK_2::DATA_ABORT_FOR_UNEXPECTED_COMPLETION::CLEAR,
        );
        modify(
            config,
            AMBA_ORDERING_CONTROL,
            AMBA_ORDERING_CTRL::ZERO_LENGTH_READ_FORWARD::CLEAR,
        );
        modify(
            config,
            AMBA_ERROR_RESPONSE_REG,
            AMBA_ERROR_RESPONSE::CRS::VendorId0001,
        );
        // INTA. Its dword also holds write-1-to-clear Bridge Control bits.
        config.write8(PCI_INTERRUPT_PIN, 1);
        self.wrapper.reg(IRQ_SELECT).modify(IRQ_SEL::INT_PIN::IntA);
        self.equalize(config);
        modify(
            config,
            AMBA_LINK_TIMEOUT_REG,
            AMBA_LINK_TIMEOUT::MILLISECONDS.val(2),
        );
        self.mask_completion_timeout(true);
        // Bridge, PCI-to-PCI, revision 4.
        config.modify32(PCI_CLASS_REVISION, 0x0000_ff00, 0x0604_0004);
        config.write32(PCI_VENDOR_ID, u32::from(self.device_id) << 16 | 0x1def);
        self.use_common_clock(config, PCIE_CAP);
        modify(config, AUX_CLOCK, AUX_CLK_FREQ::MHZ.val(500));
    }

    fn equalize(&self, config: &EcamDevice<DwordReads>) {
        if self.generation < 2 {
            return;
        }
        for rate in [
            GEN3_RELATED::RATE_SHADOW::Gen3,
            GEN3_RELATED::RATE_SHADOW::Gen4,
        ] {
            modify(config, GEN3_RELATED_REG, rate);
            modify(
                config,
                GEN3_RELATED_REG,
                GEN3_RELATED::EQ_PHASE_2_3_DISABLE::CLEAR + GEN3_RELATED::RX_EQ_REGARDLESS::SET,
            );
            modify(
                config,
                GEN3_EQ_CONTROL,
                GEN3_EQ_CTRL::FEEDBACK_MODE::FigureOfMerit
                    + GEN3_EQ_CTRL::PRESET_VECTOR.val(EQ_PRESETS)
                    + GEN3_EQ_CTRL::INITIAL_EVALUATION::SET,
            );
        }
        let lanes = u16::from(self.width);
        if self.generation >= 3
            && let Some(cap) = config.find_extended_capability(EXT_CAP_SECONDARY_PCIE)
        {
            for pair in 0..lanes / 2 {
                modify(
                    config,
                    cap + 0x0c + pair * 4,
                    LANE_EQ::TX_PRESET_0.val(GEN3_PRESET) + LANE_EQ::TX_PRESET_1.val(GEN3_PRESET),
                );
            }
        }
        if self.generation >= 4
            && let Some(cap) = config.find_extended_capability(EXT_CAP_16GT)
        {
            // A byte per lane.
            for pair in 0..lanes / 2 {
                config.write16(cap + 0x20 + pair * 2, u16::from_le_bytes([GEN4_PRESET; 2]));
            }
        }
    }

    /// Whether something is connected that did not bring the link up: the
    /// controller then clears its training enable by itself.
    pub fn is_stuck(&self) -> bool {
        !self.is_up()
            && !self
                .wrapper
                .reg(LINK_CONTROL)
                .is_set(LINK_CTRL::LTSSM_ENABLE)
    }

    /// Check the link a second after [`Self::start`], and train it again up
    /// to three times while it is slower or narrower than both ends allow or
    /// reports errors. `None` if nothing is connected.
    pub fn finish(&self, timer: &dyn Timer) -> Option<Link> {
        if !self.is_up() {
            return None;
        }
        for _ in 0..RETRAINS {
            if self.is_up() && self.is_good(timer) {
                break;
            }
            if self.start(timer).is_err() {
                return None;
            }
            let _ = poll_until(timer, LINK_UP_TIMEOUT_US, || self.is_up().then_some(()));
        }
        // Like EDK2, keep a link that is up but not at its best.
        self.is_up().then(|| {
            self.mask_completion_timeout(false);
            let status = self.link_status();
            Link {
                width: status.read(LINK_CTRL_STAT::WIDTH) as u8,
                generation: status.read(LINK_CTRL_STAT::SPEED) as u8,
            }
        })
    }

    /// Clear the errors enumeration caused, mostly reads of empty slots.
    pub fn end_enumeration(&self) {
        if !self.is_up() {
            self.mask_completion_timeout(true);
        }
        if let Some(aer) = self.config.find_extended_capability(PCI_EXT_CAP_ID_AER) {
            let status = aer + PCI_AER_UNCORRECTABLE_STATUS;
            self.config.write32(status, self.config.read32(status));
        }
    }

    fn is_up(&self) -> bool {
        self.wrapper.reg(LINK_UP_EVENT).is_set(FLAG::ON)
            && self
                .wrapper
                .reg(LINK_STATUS)
                .matches_all(LINK_STAT::LTSSM::L0)
    }

    fn link_status(&self) -> LocalRegisterCopy<u32, LINK_CTRL_STAT::Register> {
        read(&self.config, PCIE_CAP + PCI_EXP_LNKCTL)
    }

    fn is_good(&self, timer: &dyn Timer) -> bool {
        let counters = self.config.find_extended_capability(EXT_CAP_RAS_DES);
        if let Some(counters) = counters {
            self.count_errors(counters, EVENT_COUNTER_CTRL::ENABLE::All);
        }
        let best = self.endpoint_link(timer).map(|link| {
            (
                link.width.min(self.width),
                link.generation.min(self.generation),
            )
        });
        let status = self.link_status();
        let trained = (
            status.read(LINK_CTRL_STAT::WIDTH) as u8,
            status.read(LINK_CTRL_STAT::SPEED) as u8,
        );
        // Let the link report what went wrong while it trained.
        timer.delay_ms(100);
        let clean = counters.is_none_or(|counters| {
            let clean = self.error_counters_are_zero(counters, timer);
            self.count_errors(counters, EVENT_COUNTER_CTRL::CLEAR::All);
            clean
        });
        best == Some(trained)
            && clean
            && self
                .wrapper
                .reg(LINK_STATUS)
                .matches_all(LINK_STAT::DATA_LINK_UP::SET + LINK_STAT::PHY_LINK_UP::SET)
            && self.is_up()
    }

    /// What the card in the slot supports. Turns its common clock on.
    fn endpoint_link(&self, timer: &dyn Timer) -> Option<Link> {
        let buses = self.config.read32(PCI_PRIMARY_BUS);
        let bus = u32::from(self.config.dev());
        let route = |value| self.with_read_only_writable(|c| c.write32(PCI_PRIMARY_BUS, value));
        route(buses & 0xff00_0000 | 0xff << 16 | bus << 8);
        let endpoint = &self.endpoint;
        let link = poll_until(timer, ENDPOINT_TIMEOUT_US, || {
            let id = endpoint.read32(PCI_VENDOR_ID);
            (id != u32::MAX && !is_crs_vendor_device(id)).then_some(())
        })
        .and_then(|()| endpoint.pcie_capability())
        .map(|(cap, _)| {
            self.use_common_clock(endpoint, cap);
            let capabilities = read::<LINK_CAP::Register>(endpoint, cap + PCI_EXP_LNKCAP);
            Link {
                width: capabilities.read(LINK_CAP::WIDTH) as u8,
                generation: capabilities.read(LINK_CAP::SPEED) as u8,
            }
        });
        route(buses);
        link
    }

    fn use_common_clock(&self, device: &EcamDevice<DwordReads>, pcie_cap: u16) {
        modify(
            device,
            pcie_cap + PCI_EXP_LNKCTL,
            LINK_CTRL_STAT::COMMON_CLOCK::SET
                + LINK_CTRL_STAT::SLOT_CLOCK::SET
                + LINK_CTRL_STAT::BANDWIDTH_STATUS.val(0),
        );
    }

    fn mask_completion_timeout(&self, mask: bool) {
        if let Some(aer) = self.config.find_extended_capability(PCI_EXT_CAP_ID_AER) {
            modify(
                &self.config,
                aer + AER_UNCORRECTABLE_MASK,
                AER_MASK::COMPLETION_TIMEOUT.val(mask.into()),
            );
        }
    }

    fn count_errors(&self, counters: u16, command: FieldValue<u32, EVENT_COUNTER_CTRL::Register>) {
        self.with_read_only_writable(|config| {
            let idle = EVENT_COUNTER_CTRL::ENABLE::NoChange + EVENT_COUNTER_CTRL::CLEAR::NoChange;
            modify(config, counters + 0x08, idle);
            modify(config, counters + 0x08, command);
        });
    }

    /// The events counted for the whole link; the per-lane groups 0 and 4 do
    /// not say whether it works.
    fn error_counters_are_zero(&self, counters: u16, timer: &dyn Timer) -> bool {
        self.with_read_only_writable(|config| {
            [0x105..=0x10a, 0x200..=0x207, 0x300..=0x305, 0x500..=0x50d]
                .into_iter()
                .flatten()
                .fold(true, |clean, event| {
                    modify(
                        config,
                        counters + 0x08,
                        EVENT_COUNTER_CTRL::ENABLE::NoChange
                            + EVENT_COUNTER_CTRL::CLEAR::NoChange
                            + EVENT_COUNTER_CTRL::LANE.val(self.first_lane.into())
                            + EVENT_COUNTER_CTRL::EVENT.val(event),
                    );
                    timer.delay_us(1);
                    clean & (config.read32(counters + 0x0c) == 0)
                })
        })
    }

    /// Run `f` while the port's read-only configuration registers take writes.
    fn with_read_only_writable<T>(&self, f: impl FnOnce(&EcamDevice<DwordReads>) -> T) -> T {
        modify(
            &self.config,
            MISC_CONTROL_1,
            MISC_CTRL_1::READ_ONLY_WRITABLE::SET,
        );
        let result = f(&self.config);
        modify(
            &self.config,
            MISC_CONTROL_1,
            MISC_CTRL_1::READ_ONLY_WRITABLE::CLEAR,
        );
        result
    }
}
