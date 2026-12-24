// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! A root port: Ampere's wrapper registers around a Synopsys DesignWare
//! controller, and its link training. From edk2-platforms AmpereAltraPkg
//! `Ac01PcieLib/PcieCore.c`.

use super::{LinkSpeed, lanes::LinkWidth};
use core::ops::RangeInclusive;
use fstart_core::mmio::{BarReg, MmioWindow};
use fstart_core::services::{Timer, timer::poll_until};
use fstart_pci::register::ConfigRegister;
use fstart_pci::{
    DwordReads, EcamDevice, PCI_AER_UNCORRECTABLE_STATUS, PCI_BRIDGE_BUSES, PCI_CLASS_REVISION,
    PCI_EXP_LNKCAP, PCI_EXP_LNKCTL, PCI_EXP_LNKSTA, PCI_EXP_SLTCAP,
    PCI_EXPRESS_LINK_CAPABILITIES as LINK_CAP, PCI_EXPRESS_LINK_STATUS,
    PCI_EXPRESS_SLOT_CAPABILITIES as SLOT_CAP, PCI_EXT_CAP_ID_AER, PCI_INTERRUPT_PIN,
    PCI_PRIMARY_BUS, PCI_VENDOR_ID, is_crs_vendor_device,
};
use tock_registers::interfaces::{ReadWriteable, Readable};
use tock_registers::{LocalRegisterCopy, RegisterLongName, fields::FieldValue, register_bitfields};

register_bitfields![u32,
    /// PCI Vendor and Device ID (config 0x00, host bridge 0x10, 32 bit).
    VENDOR_DEVICE_ID [
        VENDOR OFFSET(0) NUMBITS(16) [],
        DEVICE OFFSET(16) NUMBITS(16) [],
    ],
    /// PCI Class Code and Revision ID (config 0x08, 32 bit).
    CLASS_REV [
        REVISION OFFSET(0) NUMBITS(8) [],
        SUB_CLASS OFFSET(16) NUMBITS(8) [],
        BASE_CLASS OFFSET(24) NUMBITS(8) [],
    ],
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
    /// Wrapper Block Event Status (0x3c, 32 bit).
    EVENT_STAT [
        /// The link has come up since the last reset.
        LINK_UP OFFSET(0) NUMBITS(1) [],
    ],
    /// Wrapper Reset (0xc000, 32 bit).
    RESET_CTRL [
        ASSERT OFFSET(0) NUMBITS(1) [],
    ],
    /// Wrapper Clock (0xc004, 32 bit).
    CLOCK_CTRL [
        AXI_PIPE_ENABLE OFFSET(0) NUMBITS(1) [],
    ],
    /// Wrapper Memory Ready (0xc104, 32 bit).
    MEMORY_STAT [
        READY OFFSET(0) NUMBITS(1) [],
    ],
    /// Wrapper RAM Shutdown (0xc10c, 32 bit).
    RAM_CTRL [
        SHUTDOWN OFFSET(0) NUMBITS(1) [],
    ],
    /// Port Link Control (config 0x710, 32 bit).
    PORT_LINK_CTRL [
        /// Twice the lanes, less one.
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
        /// What a configuration request reads as while the card answers with
        /// Configuration Request Retry. 2: 0xffff_0001 for the vendor ID,
        /// else 0xffff_ffff.
        CRS OFFSET(3) NUMBITS(2) [
            VendorId0001 = 2,
        ],
    ],
    /// AMBA Link Timeout (config 0x8d4, 32 bit).
    AMBA_LINK_TIMEOUT [
        PERIOD OFFSET(0) NUMBITS(8) [],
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
    /// Link Control and Link Status (PCI Express capability + 0x10, 32 bit),
    /// for the bits EDK2 sets in both with one write.
    LINK_CTRL_STAT [
        COMMON_CLOCK OFFSET(6) NUMBITS(1) [],
        SLOT_CLOCK OFFSET(28) NUMBITS(1) [],
        /// Write-1-to-clear bandwidth notifications.
        BANDWIDTH_STATUS OFFSET(30) NUMBITS(2) [],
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

register_bitfields![u16,
    /// Link Control 2 (PCI Express capability + 0x30, 16 bit).
    LINK_CTRL_2 [
        TARGET_SPEED OFFSET(0) NUMBITS(4) [],
    ],
    /// 16.0 GT/s Lane Equalization Control of two lanes (Physical Layer 16.0
    /// GT/s capability + 0x20 + 2 * n, 16 bit): the transmitter presets of
    /// the ports at both ends.
    LANE_EQ_16G [
        DOWNSTREAM_0 OFFSET(0) NUMBITS(4) [],
        UPSTREAM_0 OFFSET(4) NUMBITS(4) [],
        DOWNSTREAM_1 OFFSET(8) NUMBITS(4) [],
        UPSTREAM_1 OFFSET(12) NUMBITS(4) [],
    ],
];

const LINK_CONTROL: BarReg<u32, LINK_CTRL::Register> = BarReg::new(0x00);
const LINK_STATUS: BarReg<u32, LINK_STAT::Register> = BarReg::new(0x04);
const IRQ_SELECT: BarReg<u32, IRQ_SEL::Register> = BarReg::new(0x0c);
const EVENT_STATUS: BarReg<u32, EVENT_STAT::Register> = BarReg::new(0x3c);
const RESET: BarReg<u32, RESET_CTRL::Register> = BarReg::new(0xc000);
const CLOCK: BarReg<u32, CLOCK_CTRL::Register> = BarReg::new(0xc004);
const MEMORY_STATUS: BarReg<u32, MEMORY_STAT::Register> = BarReg::new(0xc104);
const RAM_CONTROL: BarReg<u32, RAM_CTRL::Register> = BarReg::new(0xc10c);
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
/// A vendor-specific capability. The first one of these root ports is
/// Synopsys' RAS D.E.S., which EDK2 relies on too.
const EXT_CAP_RAS_DES: u16 = 0x000b;
const EXT_CAP_SECONDARY_PCIE: u16 = 0x0019;
const EXT_CAP_16GT: u16 = 0x0026;
const RAS_DES_EVENT_COUNTER_CTRL: u16 = 0x08;
const RAS_DES_EVENT_COUNTER_DATA: u16 = 0x0c;
const SPCIE_LANE_EQ_CTRL: u16 = 0x0c;
const PL16G_LANE_EQ_CTRL: u16 = 0x20;
/// The events counted for the whole link, as (group << 8 | event). Groups 0
/// and 4 count per lane and do not say whether the link works.
const LINK_EVENTS: [RangeInclusive<u32>; 4] =
    [0x105..=0x10a, 0x200..=0x207, 0x300..=0x305, 0x500..=0x50d];

const PCI_INTERRUPT_INTA: u8 = 1;
const BRIDGE_BASE_CLASS: u32 = 6;
const BRIDGE_SUB_CLASS: u32 = 4;
const BRIDGE_REVISION: u32 = 4;
const SLOT_POWER_LIMIT_WATTS: u32 = 75;
const LINK_TIMEOUT_PERIOD: u32 = 2;
const AUX_CLOCK_MHZ: u32 = 500;

/// The equalization presets EDK2 uses at 8 GT/s and 16 GT/s.
const GEN3_PRESET: u32 = 5;
const GEN4_DOWNSTREAM_PRESET: u16 = 7;
const GEN4_UPSTREAM_PRESET: u16 = 5;
/// The presets that take part in the equalization, a bit each.
const EQ_PRESETS: u32 = 1 << 4 | 1 << 5 | 1 << 6 | 1 << 8 | 1 << 9;

/// The delays and timeouts of EDK2.
const RESET_MS: u64 = 50;
const MEMORY_TIMEOUT_US: u64 = 10;
const PIPE_CLOCK_TIMEOUT_US: u64 = 20_000;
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
    pub width: LinkWidth,
    pub max_speed: LinkSpeed,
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

/// Ampere's PCI vendor ID.
const AMPERE: u32 = 0x1def;

/// The dword that identifies a function as Ampere's device `device`.
pub fn ampere_id(device: u16) -> u32 {
    (VENDOR_DEVICE_ID::VENDOR.val(AMPERE) + VENDOR_DEVICE_ID::DEVICE.val(device.into())).value
}

/// What a link trained to, or what one end of it supports. Cards may have one
/// lane, or be faster than the root ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub width: u32,
    pub generation: u32,
}

impl Port {
    /// Its number in the root complex, from 0.
    pub fn number(&self) -> u8 {
        self.config.dev() - 1
    }

    /// Set the controller up and start training its link.
    pub fn start(&self, timer: &dyn Timer) -> Result<(), Error> {
        let wrapper = self.wrapper;
        if !wrapper.reg(RESET).is_set(RESET_CTRL::ASSERT) {
            wrapper.reg(RESET).modify(RESET_CTRL::ASSERT::SET);
            timer.delay_ms(RESET_MS);
        }
        wrapper.reg(RAM_CONTROL).modify(RAM_CTRL::SHUTDOWN::CLEAR);
        poll_until(timer, MEMORY_TIMEOUT_US, || {
            let ready = wrapper.reg(MEMORY_STATUS).is_set(MEMORY_STAT::READY);
            ready.then_some(())
        })
        .ok_or(Error::ItsMemoryNotReady)?;
        wrapper
            .reg(LINK_CONTROL)
            .modify(LINK_CTRL::LTSSM_ENABLE::CLEAR);
        wrapper.reg(CLOCK).modify(CLOCK_CTRL::AXI_PIPE_ENABLE::SET);
        wrapper.reg(RESET).modify(RESET_CTRL::ASSERT::CLEAR);
        // Nothing reports that the reset is released.
        timer.delay_us(1);
        poll_until(timer, PIPE_CLOCK_TIMEOUT_US, || {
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
        let width = u32::from(self.width.lanes());
        let speed = u32::from(self.max_speed.number());
        // No hot-plug service runs, so the slot does not offer hot-plug.
        modify(
            config,
            PCIE_CAP + PCI_EXP_SLTCAP,
            SLOT_CAP::HOT_PLUG_CAPABLE::CLEAR
                + SLOT_CAP::POWER_LIMIT_VALUE.val(SLOT_POWER_LIMIT_WATTS),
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
            LINK_CAP::WIDTH.val(width) + LINK_CAP::SPEED.val(speed) + LINK_CAP::ASPM_SUPPORT::L0sL1,
        );
        // Only write this half of the dword: Link Status 2 above it has
        // write-1-to-clear bits.
        let control = config.read16(PCIE_CAP + LINK_CONTROL_2);
        config.write16(
            PCIE_CAP + LINK_CONTROL_2,
            LINK_CTRL_2::TARGET_SPEED
                .val(self.max_speed.number().into())
                .modify(control),
        );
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
        config.write8(PCI_INTERRUPT_PIN, PCI_INTERRUPT_INTA);
        self.wrapper.reg(IRQ_SELECT).modify(IRQ_SEL::INT_PIN::IntA);
        self.equalize(config);
        modify(
            config,
            AMBA_LINK_TIMEOUT_REG,
            AMBA_LINK_TIMEOUT::PERIOD.val(LINK_TIMEOUT_PERIOD),
        );
        self.mask_completion_timeout(true);
        modify(
            config,
            PCI_CLASS_REVISION,
            CLASS_REV::REVISION.val(BRIDGE_REVISION)
                + CLASS_REV::SUB_CLASS.val(BRIDGE_SUB_CLASS)
                + CLASS_REV::BASE_CLASS.val(BRIDGE_BASE_CLASS),
        );
        config.write32(PCI_VENDOR_ID, ampere_id(self.device_id));
        self.use_common_clock(config, PCIE_CAP);
        modify(config, AUX_CLOCK, AUX_CLK_FREQ::MHZ.val(AUX_CLOCK_MHZ));
    }

    fn equalize(&self, config: &EcamDevice<DwordReads>) {
        if self.max_speed < LinkSpeed::Gen2 {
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
        let pairs = u16::from(self.width.lanes()) / 2;
        if self.max_speed >= LinkSpeed::Gen3
            && let Some(cap) = config.find_extended_capability(EXT_CAP_SECONDARY_PCIE)
        {
            for pair in 0..pairs {
                modify(
                    config,
                    cap + SPCIE_LANE_EQ_CTRL + pair * 4,
                    LANE_EQ::TX_PRESET_0.val(GEN3_PRESET) + LANE_EQ::TX_PRESET_1.val(GEN3_PRESET),
                );
            }
        }
        if self.max_speed >= LinkSpeed::Gen4
            && let Some(cap) = config.find_extended_capability(EXT_CAP_16GT)
        {
            let presets = (LANE_EQ_16G::DOWNSTREAM_0.val(GEN4_DOWNSTREAM_PRESET)
                + LANE_EQ_16G::UPSTREAM_0.val(GEN4_UPSTREAM_PRESET)
                + LANE_EQ_16G::DOWNSTREAM_1.val(GEN4_DOWNSTREAM_PRESET)
                + LANE_EQ_16G::UPSTREAM_1.val(GEN4_UPSTREAM_PRESET))
            .value;
            for pair in 0..pairs {
                config.write16(cap + PL16G_LANE_EQ_CTRL + pair * 2, presets);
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

    /// Train the link again, up to [`RETRAINS`] times, while it is slower or
    /// narrower than both ends allow or reports errors. To call once it had
    /// time to train. `None` if nothing is connected.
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
            // Whether it came up is checked next.
            let _ = poll_until(timer, LINK_UP_TIMEOUT_US, || self.is_up().then_some(()));
        }
        // Like EDK2, keep a link that is up but not at its best.
        self.is_up().then(|| {
            self.mask_completion_timeout(false);
            self.trained()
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
        self.wrapper.reg(EVENT_STATUS).is_set(EVENT_STAT::LINK_UP)
            && self
                .wrapper
                .reg(LINK_STATUS)
                .matches_all(LINK_STAT::LTSSM::L0)
    }

    fn trained(&self) -> Link {
        let status = self.config.read16(PCIE_CAP + PCI_EXP_LNKSTA);
        Link {
            width: PCI_EXPRESS_LINK_STATUS::WIDTH.read(status).into(),
            generation: PCI_EXPRESS_LINK_STATUS::SPEED.read(status).into(),
        }
    }

    fn is_good(&self, timer: &dyn Timer) -> bool {
        let counters = self.config.find_extended_capability(EXT_CAP_RAS_DES);
        if let Some(counters) = counters {
            self.count_errors(counters, EVENT_COUNTER_CTRL::ENABLE::All);
        }
        let best = self.endpoint_link(timer).map(|card| Link {
            width: card.width.min(self.width.lanes().into()),
            generation: card.generation.min(self.max_speed.number().into()),
        });
        let trained = self.trained();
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
        let routed = (PCI_BRIDGE_BUSES::PRIMARY.val(0)
            + PCI_BRIDGE_BUSES::SECONDARY.val(self.config.dev().into())
            + PCI_BRIDGE_BUSES::SUBORDINATE.val(u8::MAX.into()))
        .modify(buses);
        let route = |value| self.with_read_only_writable(|c| c.write32(PCI_PRIMARY_BUS, value));
        route(routed);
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
                width: capabilities.read(LINK_CAP::WIDTH),
                generation: capabilities.read(LINK_CAP::SPEED),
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
            modify(config, counters + RAS_DES_EVENT_COUNTER_CTRL, idle);
            modify(config, counters + RAS_DES_EVENT_COUNTER_CTRL, command);
        });
    }

    fn error_counters_are_zero(&self, counters: u16, timer: &dyn Timer) -> bool {
        self.with_read_only_writable(|config| {
            let mut clean = true;
            for event in LINK_EVENTS.into_iter().flatten() {
                modify(
                    config,
                    counters + RAS_DES_EVENT_COUNTER_CTRL,
                    EVENT_COUNTER_CTRL::ENABLE::NoChange
                        + EVENT_COUNTER_CTRL::CLEAR::NoChange
                        + EVENT_COUNTER_CTRL::LANE.val(self.first_lane.into())
                        + EVENT_COUNTER_CTRL::EVENT.val(event),
                );
                timer.delay_us(1);
                clean &= config.read32(counters + RAS_DES_EVENT_COUNTER_DATA) == 0;
            }
            clean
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
