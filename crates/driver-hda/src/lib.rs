// SPDX-License-Identifier: MIT OR Apache-2.0
//! High Definition Audio (HDA) controller interface.
//!
//! The HDA specification (Intel Rev 1.0a, June 2010) defines a standard
//! MMIO register interface used by every HDA controller — Intel ICH/PCH,
//! AMD/ATI SB, Nvidia MCP, VIA VT8xxx, and others.  This crate provides:
//!
//! - **Controller operations**: reset, codec detection, verb programming
//!   via the Immediate Command interface (IC/IR/ICS registers).
//! - **Verb table types**: [`HdaVerbTable`] and [`HdaConfig`] for
//!   describing codec pin configurations in Rust board metadata.
//! - **Pin descriptor types**: [`PinConfig`] with one named enum per field
//!   of the Configuration Default register — readable per-pin
//!   configuration instead of raw 32-bit values.
//! - **Helper functions**: [`hda_verb`], [`hda_pin_cfg`] for raw verb
//!   encoding when needed.
//!
//! # Rust pin configuration
//!
//! ```ignore
//! use fstart_driver_hda::{HdaConfig, HdaVerbTable, PinColor, PinConfig, PinConn, PinConnector, PinDevice, PinGeoLoc, PinLoc};
//! use fstart_core::hvec;
//!
//! let hda = HdaConfig {
//!     verbs: hvec([HdaVerbTable {
//!         vendor_id: 0x10ec0662,
//!         subsystem_id: 0x105b0d55,
//!         pins: hvec([
//!             PinConfig {
//!                 nid: 0x14,
//!                 device: PinDevice::LineOut,
//!                 conn: PinConn::Jack,
//!                 color: PinColor::Green,
//!                 loc: PinLoc::External,
//!                 geo: PinGeoLoc::Rear,
//!                 connector: PinConnector::StereoMono18,
//!                 misc: 0xC,
//!                 group: 1,
//!                 seq: 0,
//!                 nc: None,
//!             },
//!             PinConfig::not_connected(0x15),
//!         ]),
//!         extra_verbs: hvec([]),
//!     }]),
//! };
//! ```

#![no_std]

use embedded_hal::delay::DelayNs;
use fstart_core::{
    ConstVec,
    mmio::{MmioReadOnly, MmioReadWrite},
};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::{register_bitfields, register_structs};

register_bitfields![u32,
    /// GCTL, BAR0 + 0x08, 32 bits.
    GCTL [CRST OFFSET(0) NUMBITS(1) []]
];
register_bitfields![u16,
    /// STATESTS, BAR0 + 0x0e, 16 bits.
    STATESTS [CODECS OFFSET(0) NUMBITS(15) []],
    /// ICS, BAR0 + 0x68, 16 bits.
    ICS [
        BUSY OFFSET(0) NUMBITS(1) [],
        VALID OFFSET(1) NUMBITS(1) []
    ]
];

register_bitfields![u32,
    /// Codec command with a 12-bit verb and an 8-bit payload, 32 bits
    /// (HDA 1.0a, 7.3 "Controls").
    VERB12 [
        /// Codec address.
        CODEC OFFSET(28) NUMBITS(4) [],
        /// Node ID of the addressed widget.
        NID OFFSET(20) NUMBITS(8) [],
        ID OFFSET(8) NUMBITS(12) [],
        PAYLOAD OFFSET(0) NUMBITS(8) []
    ],
    /// Configuration Default of a pin widget, 32 bits: read with verb 0xf1c,
    /// written one byte at a time with verbs 0x71c to 0x71f
    /// (HDA 1.0a, 7.3.3.31).
    CONFIG_DEFAULT [
        /// Port connectivity, a [`PinConn`].
        CONN OFFSET(30) NUMBITS(2) [],
        /// Gross location, a [`PinLoc`].
        LOC OFFSET(28) NUMBITS(2) [],
        /// Geometric location, a [`PinGeoLoc`].
        GEO OFFSET(24) NUMBITS(4) [],
        /// Default device, a [`PinDevice`].
        DEVICE OFFSET(20) NUMBITS(4) [],
        /// Connection type, a [`PinConnector`].
        CONNECTOR OFFSET(16) NUMBITS(4) [],
        /// Jack color, a [`PinColor`].
        COLOR OFFSET(12) NUMBITS(4) [],
        /// Bit 0 is the jack presence detect override.
        MISC OFFSET(8) NUMBITS(4) [],
        /// Default association.
        GROUP OFFSET(4) NUMBITS(4) [],
        /// Sequence within the association.
        SEQ OFFSET(0) NUMBITS(4) []
    ]
];

register_structs! {
    HdaRegs {
        // GCAP is RO or R/WO depending on the controller generation.
        (0x00 => capabilities: MmioReadWrite<u16>),
        (0x02 => _reserved0),
        (0x08 => control: MmioReadWrite<u32, GCTL::Register>),
        (0x0c => _reserved1),
        // W1C: acknowledge with exact writes, never modify().
        (0x0e => codec_status: MmioReadWrite<u16, STATESTS::Register>),
        (0x10 => _reserved2),
        (0x60 => command: MmioReadWrite<u32>),
        (0x64 => response: MmioReadOnly<u32>),
        // BUSY is R/W and VALID is W1C; keep snapshot-write semantics.
        (0x68 => command_status: MmioReadWrite<u16, ICS::Register>),
        (0x6a => @END),
    }
}

/// Maximum number of codec addresses (0..14, spec limit).
pub const MAX_CODECS: u8 = 15;

// ---------------------------------------------------------------------------
// Pin Configuration Default — typed enums (HDA Spec §7.3.3.31)
// ---------------------------------------------------------------------------

/// Port connectivity (bits [31:30]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PinConn {
    /// External jack.
    #[default]
    Jack = 0,
    /// No physical connection.
    Nc = 1,
    /// Fixed / integrated device (e.g. internal speaker).
    Integrated = 2,
    /// Both jack and integrated.
    JackAndIntegrated = 3,
}

/// Gross location (bits [29:28]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PinLoc {
    /// External, on primary chassis.
    #[default]
    External = 0,
    /// Internal, not user-accessible.
    Internal = 1,
    /// Separate chassis (e.g. docking station).
    SeparateChassis = 2,
    /// Other location.
    Other = 3,
}

/// Geometric location (bits [27:24] — fine location within gross).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PinGeoLoc {
    #[default]
    NA = 0,
    Rear = 1,
    Front = 2,
    Left = 3,
    Right = 4,
    Top = 5,
    Bottom = 6,
    /// Special 7: Rear panel (External) / Riser (Internal) / Mobile lid inside (Other).
    Special7 = 7,
    /// Special 8: Drive bay (External) / Digital display (Internal) / Mobile lid outside (Other).
    Special8 = 8,
    /// Special 9: ATAPI (Internal only).
    Special9 = 9,
}

/// Default device function (bits [23:20]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PinDevice {
    #[default]
    LineOut = 0x0,
    Speaker = 0x1,
    HpOut = 0x2,
    Cd = 0x3,
    SpdifOut = 0x4,
    DigitalOtherOut = 0x5,
    ModemLineSide = 0x6,
    ModemHandsetSide = 0x7,
    LineIn = 0x8,
    Aux = 0x9,
    MicIn = 0xa,
    Telephony = 0xb,
    SpdifIn = 0xc,
    DigitalOtherIn = 0xd,
    DeviceOther = 0xf,
}

/// Connection type / connector (bits [19:16]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PinConnector {
    #[default]
    Unknown = 0x0,
    /// 1/8" (3.5mm) stereo/mono jack.
    StereoMono18 = 0x1,
    /// 1/4" (6.35mm) stereo/mono jack.
    StereoMono14 = 0x2,
    /// ATAPI internal connector.
    AtapiInternal = 0x3,
    Rca = 0x4,
    Optical = 0x5,
    OtherDigital = 0x6,
    OtherAnalog = 0x7,
    MultichannelAnalog = 0x8,
    Xlr = 0x9,
    Rj11 = 0xa,
    Combination = 0xb,
    ConnectorOther = 0xf,
}

/// Jack color (bits [15:12]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PinColor {
    #[default]
    ColorUnknown = 0x0,
    Black = 0x1,
    Grey = 0x2,
    Blue = 0x3,
    Green = 0x4,
    Red = 0x5,
    Orange = 0x6,
    Yellow = 0x7,
    Purple = 0x8,
    Pink = 0x9,
    White = 0xe,
    ColorOther = 0xf,
}

/// Misc field values (bits [11:8]).
///
/// The HDA spec only defines bit 0 (jack presence detect override).
/// BIOS-extracted configs often have codec-specific bits set in the
/// upper 3 bits. Use the raw `u8` value in [`PinConfig::misc`].
pub const MISC_PRESENCE_DETECT: u8 = 0;
pub const MISC_NO_PRESENCE_DETECT: u8 = 1;

// ---------------------------------------------------------------------------
// Per-pin descriptor
// ---------------------------------------------------------------------------

/// Per-pin configuration for a single HDA widget node.
///
/// The Configuration Default register with named enum fields instead of
/// a raw hex value.  Produces four
/// SET_CONFIGURATION_DEFAULT verbs (0x71C–0x71F) when expanded.
///
/// # Not-connected shorthand
///
/// For unused pins, set `nc` to a sequence number:
/// ```text
/// ( nid: 0x15, nc: 0 )
/// ```
/// This produces the standard `0x411111f0 | seq` value.
///
/// # Full explicit form
///
/// ```text
/// ( nid: 0x14, device: LineOut, conn: Jack, color: Green,
///   loc: Rear, connector: StereoMono18, group: 1, seq: 0 )
/// ```
#[derive(Debug, Clone, Copy)]
pub struct PinConfig {
    /// Widget node ID (NID) — the pin number on the codec (e.g. 0x14).
    pub nid: u8,
    /// Not-connected shorthand — if `Some(seq)`, produces NC config.
    /// All other fields are ignored when this is set.
    pub nc: Option<u8>,
    /// Port connectivity.
    pub conn: PinConn,
    /// Gross location.
    pub loc: PinLoc,
    /// Geometric location (fine position within gross location).
    pub geo: PinGeoLoc,
    /// Default device function.
    pub device: PinDevice,
    /// Connection type (physical connector).
    pub connector: PinConnector,
    /// Jack color.
    pub color: PinColor,
    /// Misc field (bits [11:8]). Only bit 0 is defined by the HDA spec
    /// (0 = jack presence detect, 1 = no presence detect). BIOS-extracted
    /// configs may have additional codec-specific bits set.
    pub misc: u8,
    /// Default association group (bits [7:4], 1–15). 0 = reserved.
    pub group: u8,
    /// Sequence within the association group (bits [3:0], 0–15).
    pub seq: u8,
}

impl PinConfig {
    /// Encode the 32-bit pin configuration value.
    pub const fn encode(&self) -> u32 {
        use CONFIG_DEFAULT::{COLOR, CONN, CONNECTOR, DEVICE, GEO, GROUP, LOC, MISC, SEQ};
        if let Some(seq) = self.nc {
            return hda_pin_nc(seq);
        }
        CONN.val(self.conn as u32).value
            | LOC.val(self.loc as u32).value
            | GEO.val(self.geo as u32).value
            | DEVICE.val(self.device as u32).value
            | CONNECTOR.val(self.connector as u32).value
            | COLOR.val(self.color as u32).value
            | MISC.val(self.misc as u32).value
            | GROUP.val(self.group as u32).value
            | SEQ.val(self.seq as u32).value
    }
}

// ---------------------------------------------------------------------------
// Verb encoding helpers
// ---------------------------------------------------------------------------

/// GET_PARAMETER.
const GET_PARAMETER: u16 = 0xf00;
/// SET_CONFIGURATION_DEFAULT, lowest byte. The next three verbs write the
/// bytes above it.
const SET_CONFIG_DEFAULT: u16 = 0x71c;
/// SET_SUBSYSTEM_ID, lowest byte. The next three verbs write the bytes
/// above it.
const SET_SUBSYSTEM_ID: u16 = 0x720;

/// Encode a single 12-bit HDA verb for widget `nid` of `codec`.
#[inline]
pub const fn hda_verb(codec: u8, nid: u8, verb_id: u16, payload: u8) -> u32 {
    VERB12::CODEC.val(codec as u32).value
        | VERB12::NID.val(nid as u32).value
        | VERB12::ID.val(verb_id as u32).value
        | VERB12::PAYLOAD.val(payload as u32).value
}

/// The four verbs that write `val` to a 32-bit codec register one byte at a
/// time, lowest byte first. `byte0` is the verb of the lowest byte.
const fn set_bytes(codec: u8, nid: u8, byte0: u16, val: u32) -> [u32; 4] {
    let bytes = val.to_le_bytes();
    let mut verbs = [0; 4];
    let mut i = 0;
    while i < verbs.len() {
        verbs[i] = hda_verb(codec, nid, byte0 + i as u16, bytes[i]);
        i += 1;
    }
    verbs
}

/// Expand a pin configuration value into four SET_CONFIGURATION_DEFAULT verbs.
#[inline]
pub const fn hda_pin_cfg(codec: u8, pin: u8, val: u32) -> [u32; 4] {
    set_bytes(codec, pin, SET_CONFIG_DEFAULT, val)
}

/// Pin configuration value for "not connected", `0x411111f0 | seq`: no
/// physical connection, association 15 and 1 in every field between them,
/// the value firmware conventionally gives a pin with nothing attached.
const fn hda_pin_nc(seq: u8) -> u32 {
    PinConfig {
        nid: 0,
        nc: None,
        conn: PinConn::Nc,
        loc: PinLoc::External,
        geo: PinGeoLoc::Rear,
        device: PinDevice::Speaker,
        connector: PinConnector::StereoMono18,
        color: PinColor::Black,
        misc: MISC_NO_PRESENCE_DETECT,
        group: 15,
        seq,
    }
    .encode()
}

/// Encode a SET_SUBSYSTEM_ID verb sequence (4 verbs writing to NID 1).
const fn hda_subvendor(codec: u8, val: u32) -> [u32; 4] {
    set_bytes(codec, 1, SET_SUBSYSTEM_ID, val)
}

/// GET_PARAMETER verb for reading a parameter from a widget. Parameter
/// `0x00` of the root node is the codec's vendor and device ID.
#[inline]
pub const fn hda_get_param(codec: u8, nid: u8, param: u8) -> u32 {
    hda_verb(codec, nid, GET_PARAMETER, param)
}

// ---------------------------------------------------------------------------
// Verb table types used by Rust board metadata
// ---------------------------------------------------------------------------

/// A single codec's verb table entry.
///
/// Each entry describes one HDA codec's pin configuration and optional
/// extra verb commands.
///
/// # Example
///
/// ```rust,ignore
/// HdaVerbTable::new(0x10ec_0662, 0x105b_0d55)
///     .pin(pin_config(
///         0x14, PinDevice::LineOut, PinConn::Jack, PinLoc::External,
///         PinGeoLoc::Rear, PinConnector::StereoMono18, PinColor::Green,
///         0x0c, 1, 0,
///     ))
///     .pin(pin_not_connected(0x15, 0))
///     .verb(0x00c3_b027)
/// ```
#[derive(Debug, Clone, Copy)]
pub struct HdaVerbTable {
    /// Codec vendor/device ID (e.g. `0x10ec0662` for Realtek ALC662).
    pub vendor_id: u32,
    /// Subsystem ID to write to the codec.
    pub subsystem_id: u32,
    /// Raw codec-addressed commands that must precede subsystem and pin setup
    /// (e.g. Realtek's double Function Reset).
    pub pre_verbs: &'static [u32],
    /// Per-pin configurations. Expanded into SET_CONFIGURATION_DEFAULT
    /// verbs at setup time.
    pub pins: ConstVec<PinConfig, 16>,
    /// Additional raw 32-bit verbs (amp gains, power states, EAPD, etc.)
    /// sent after pin configs.
    pub extra_verbs: ConstVec<u32, 32>,
}

/// HD Audio configuration block for a board.
///
/// Contains verb tables for all codecs present on the board.
/// Placed in the southbridge/chipset driver config in Rust board metadata.
#[derive(Debug, Clone, Copy)]
pub struct HdaConfig {
    /// Codec verb tables.  Up to 4 codecs on one HDA link.
    pub verbs: ConstVec<HdaVerbTable, 4>,
}

impl HdaConfig {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            verbs: ConstVec::new(HdaVerbTable::new(0, 0)),
        }
    }

    #[must_use]
    pub const fn verb(mut self, verb: HdaVerbTable) -> Self {
        self.verbs = self.verbs.push(verb);
        self
    }
}

impl Default for HdaConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl HdaVerbTable {
    #[must_use]
    pub const fn new(vendor_id: u32, subsystem_id: u32) -> Self {
        Self {
            vendor_id,
            subsystem_id,
            pre_verbs: &[],
            pins: ConstVec::new(pin_not_connected(0, 0)),
            extra_verbs: ConstVec::new(0),
        }
    }

    #[must_use]
    pub const fn pin(mut self, pin: PinConfig) -> Self {
        self.pins = self.pins.push(pin);
        self
    }

    #[must_use]
    pub const fn extra_verb(mut self, verb: u32) -> Self {
        self.extra_verbs = self.extra_verbs.push(verb);
        self
    }
}

/// Construct a typed HDA pin configuration for board metadata.
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per HDA pin configuration field"
)]
#[must_use]
pub const fn pin_config(
    nid: u8,
    device: PinDevice,
    conn: PinConn,
    loc: PinLoc,
    geo: PinGeoLoc,
    connector: PinConnector,
    color: PinColor,
    misc: u8,
    group: u8,
    seq: u8,
) -> PinConfig {
    PinConfig {
        nid,
        nc: None,
        conn,
        loc,
        geo,
        device,
        connector,
        color,
        misc,
        group,
        seq,
    }
}

/// Construct a not-connected HDA pin descriptor.
#[must_use]
pub const fn pin_not_connected(nid: u8, seq: u8) -> PinConfig {
    PinConfig {
        nid,
        nc: Some(seq),
        conn: PinConn::Nc,
        loc: PinLoc::External,
        geo: PinGeoLoc::NA,
        device: PinDevice::LineOut,
        connector: PinConnector::Unknown,
        color: PinColor::ColorUnknown,
        misc: 0,
        group: 0,
        seq: 0,
    }
}

// ---------------------------------------------------------------------------
// HdaController — generic HDA MMIO interface
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerError {
    ResetTimeout,
    Busy,
    CommandTimeout,
    InvalidResponse,
}

// One canonical Immediate Command protocol for all HDA controllers. VALID is
// RW1C, not an alternative to BUSY completing. Never return a stale response.
fn immediate_command(
    command: &impl Writeable<T = u32>,
    response: &impl Readable<T = u32>,
    status: &(impl Readable<T = u16, R = ICS::Register> + Writeable<T = u16, R = ICS::Register>),
    verb: u32,
    delay: &mut impl DelayNs,
) -> Result<u32, ControllerError> {
    let wait = |delay: &mut dyn DelayNs| {
        for sample in 0..=200 {
            if !status.is_set(ICS::BUSY) {
                return true;
            }
            if sample != 200 {
                delay.delay_us(5);
            }
        }
        false
    };
    if !wait(delay) {
        return Err(ControllerError::Busy);
    }
    command.set(verb);
    status.write(ICS::BUSY::SET + ICS::VALID::SET);
    if !wait(delay) {
        // Abort BUSY without acknowledging a late VALID response.
        status.write(ICS::BUSY::CLEAR + ICS::VALID::CLEAR);
        return Err(ControllerError::CommandTimeout);
    }
    if !status.is_set(ICS::VALID) {
        return Err(ControllerError::InvalidResponse);
    }
    Ok(response.get())
}

/// HDA controller register interface.
///
/// Operates on any HDA-compliant controller through BAR0 MMIO.
/// PCI link configuration remains in the chipset drivers.
pub struct HdaController {
    base: usize,
}

// SAFETY: MMIO-based, single-threaded firmware context.
unsafe impl Send for HdaController {}
unsafe impl Sync for HdaController {}

fn deliver(mut verbs: impl Iterator<Item = u32>, mut send: impl FnMut(u32) -> bool) -> bool {
    verbs.all(|v| {
        if send(v) {
            true
        } else {
            fstart_log::warn!("HDA verb {:#010x} timed out: table not programmed", v);
            false
        }
    })
}

impl HdaController {
    /// Construct from the MMIO base address (BAR0 with low bits masked).
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    /// Return the MMIO base address.
    pub const fn base(&self) -> usize {
        self.base
    }

    fn regs(&self) -> &HdaRegs {
        // SAFETY: constructor receives the mapped, aligned controller BAR0.
        unsafe { &*(self.base as *const HdaRegs) }
    }

    // ---- Controller reset ----

    /// Enter reset (clear CRST, active-low).
    pub fn enter_reset(&self) -> bool {
        self.regs().control.modify(GCTL::CRST::CLEAR);
        self.wait_reset(false)
    }

    /// Exit reset (set CRST).
    pub fn exit_reset(&self) -> bool {
        self.regs().control.modify(GCTL::CRST::SET);
        self.wait_reset(true)
    }

    fn wait_reset(&self, running: bool) -> bool {
        for _ in 0..50 {
            fstart_arch::udelay(1000);
            if self.regs().control.is_set(GCTL::CRST) == running {
                if running {
                    // Codecs have up to 25 frames at 48 kHz to request an address
                    // (HDA 1.0a, 4.3 "Codec Discovery").
                    fstart_arch::udelay(521);
                }
                return true;
            }
        }
        false
    }

    // ---- Codec detection ----

    /// Detect codecs on the HDA link.
    ///
    /// Performs a full reset cycle and returns a bitmask of detected
    /// codec addresses (bits [14:0]).
    pub fn detect_codecs(&self) -> u16 {
        self.detect_sdins(0x7fff)
    }

    /// Detect codecs on a caller-specified bitmask of SDI lines.
    pub fn detect_sdins(&self, sdins: u16) -> u16 {
        if !self.exit_reset() {
            self.enter_reset();
            fstart_log::warn!("HDA: initial link reset timeout");
            return 0;
        }
        let regs = self.regs();
        let gcap = regs.capabilities.get();
        regs.capabilities.set(gcap);
        regs.codec_status.write(STATESTS::CODECS.val(sdins));

        if !self.enter_reset() {
            fstart_log::error!("hda: enter reset timeout");
            return 0;
        }
        if !self.exit_reset() {
            fstart_log::error!("hda: exit reset timeout");
            self.enter_reset();
            return 0;
        }

        let mask = regs.codec_status.read(STATESTS::CODECS) & sdins;
        if mask == 0 {
            self.enter_reset();
            fstart_log::info!("hda: no codecs detected");
        }
        mask
    }

    // ---- Immediate command interface ----

    /// Send a single verb and return the response. Returns `None` on timeout.
    pub fn send_verb(&self, verb: u32) -> Option<u32> {
        let regs = self.regs();
        if !fstart_arch::wait_us(10_000, || !regs.command_status.is_set(ICS::BUSY)) {
            regs.command_status.modify(ICS::BUSY::CLEAR);
            return None;
        }

        regs.command.set(verb);
        let mut status = regs.command_status.extract();
        // VALID is W1C. Discard any stale response before starting this verb.
        status.modify(ICS::VALID::SET + ICS::BUSY::SET);
        regs.command_status.set(status.get());

        if fstart_arch::wait_us(10_000, || {
            let status = regs.command_status.extract();
            status.is_set(ICS::VALID) && !status.is_set(ICS::BUSY)
        }) {
            Some(regs.response.get())
        } else {
            regs.command_status.modify(ICS::BUSY::CLEAR);
            None
        }
    }

    /// Program a controller-dedicated codec's literal command list: no ID probe
    /// and no synthesized subsystem-ID writes.
    pub fn program_list(&self, verbs: impl Iterator<Item = u32>) -> bool {
        deliver(verbs, |v| self.send_verb(v).is_some())
    }

    /// Send a verb, telling a busy controller from a missing response.
    pub fn send_verb_with_delay(
        &self,
        verb: u32,
        delay: &mut impl DelayNs,
    ) -> Result<u32, ControllerError> {
        let regs = self.regs();
        immediate_command(
            &regs.command,
            &regs.response,
            &regs.command_status,
            verb,
            delay,
        )
    }

    /// Bounded reset with an injectable clock, not a fabricated hardware ACK.
    pub fn reset_with_delay(
        &self,
        asserted: bool,
        delay: &mut impl DelayNs,
    ) -> Result<(), ControllerError> {
        self.regs()
            .control
            .modify(GCTL::CRST.val(u32::from(!asserted)));
        for _ in 0..50 {
            delay.delay_ms(1);
            if self.regs().control.is_set(GCTL::CRST) != asserted {
                return Ok(());
            }
        }
        Err(ControllerError::ResetTimeout)
    }

    /// Native codec discovery. No-codec is distinct from a failed reset.
    pub fn detect_codecs_checked(&self, delay: &mut impl DelayNs) -> Result<u16, ControllerError> {
        let result = (|| {
            self.reset_with_delay(false, delay)?;
            delay.delay_us(521);
            let regs = self.regs();
            regs.capabilities.set(regs.capabilities.get());
            regs.codec_status.write(STATESTS::CODECS.val(0x7fff));
            self.reset_with_delay(true, delay)?;
            self.reset_with_delay(false, delay)?;
            delay.delay_us(521);
            Ok(regs.codec_status.read(STATESTS::CODECS))
        })();
        if !matches!(result, Ok(mask) if mask != 0) {
            self.reset_with_delay(true, delay)?;
        }
        result
    }

    /// Read a codec's vendor/device ID.
    pub fn read_codec_vendor_id(&self, codec_addr: u8) -> Option<u32> {
        self.send_verb(hda_get_param(codec_addr, 0, 0x00))
    }

    // ---- Verb table programming ----

    /// Program verb tables for all detected codecs.
    ///
    /// For each codec address set in `codec_mask`, reads the vendor/device
    /// ID and searches `config.verbs` for a matching [`HdaVerbTable`].
    /// Sends pre-verbs, subsystem ID, pin configs (expanded from [`PinConfig`]),
    /// and any extra raw verbs.
    pub fn program_verb_tables(&self, config: &HdaConfig, codec_mask: u16) -> u8 {
        let mut programmed = 0u8;

        for addr in 0u8..MAX_CODECS {
            if codec_mask & (1 << addr) == 0 {
                continue;
            }

            let viddid = match self.read_codec_vendor_id(addr) {
                Some(id) => id,
                None => {
                    fstart_log::error!("hda: codec {} vendor ID read timeout", addr);
                    continue;
                }
            };

            let mut found = false;
            for table in config.verbs.as_slice() {
                if table.vendor_id == viddid {
                    fstart_log::info!(
                        "hda: codec {} = {:#010x}, {} pins + {} extra verbs",
                        addr,
                        viddid,
                        table.pins.len() as u32,
                        table.extra_verbs.len() as u32,
                    );

                    let verbs = table
                        .pre_verbs
                        .iter()
                        .copied()
                        .chain(hda_subvendor(addr, table.subsystem_id))
                        .chain(
                            table
                                .pins
                                .as_slice()
                                .iter()
                                .flat_map(|p| hda_pin_cfg(addr, p.nid, p.encode())),
                        )
                        .chain(table.extra_verbs.as_slice().iter().copied());
                    programmed += u8::from(self.program_list(verbs));
                    found = true;
                    break;
                }
            }

            if !found {
                fstart_log::info!("hda: codec {} = {:#010x}, no verb table", addr, viddid,);
            }
        }

        programmed
    }
}

impl HdaController {
    fn program_codec(
        &self,
        addr: u8,
        table: &HdaVerbTable,
        delay: &mut impl DelayNs,
    ) -> Result<(), ControllerError> {
        for verb in hda_subvendor(addr, table.subsystem_id) {
            self.send_verb_with_delay(verb, delay)?;
        }
        for pin in table.pins.as_slice() {
            for verb in hda_pin_cfg(addr, pin.nid, pin.encode()) {
                self.send_verb_with_delay(verb, delay)?;
            }
        }
        for &verb in table.extra_verbs.as_slice() {
            self.send_verb_with_delay(verb, delay)?;
        }
        Ok(())
    }
    /// Strict native consumer: a failed command never increments success.
    /// Unknown codecs have no board recipe and remain explicitly unmatched.
    pub fn program_verb_tables_checked(
        &self,
        config: &HdaConfig,
        mask: u16,
        delay: &mut impl DelayNs,
    ) -> Result<u16, ControllerError> {
        let mut programmed = 0;
        for addr in 0..MAX_CODECS {
            if mask & (1 << addr) == 0 {
                continue;
            }
            let id = self.send_verb_with_delay(hda_get_param(addr, 0, 0), delay)?;
            if let Some(table) = config
                .verbs
                .as_slice()
                .iter()
                .find(|table| table.vendor_id == id)
            {
                self.program_codec(addr, table, delay)?;
                programmed |= 1 << addr;
            }
        }
        Ok(programmed)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    extern crate alloc;
    use super::*;

    #[test]
    fn reset_preserves_other_control_bits_and_neighboring_registers() {
        let mut backing = [0xa5a5_a5a5u32; 28];
        let controller = HdaController::new(backing.as_mut_ptr() as usize);
        let before = controller.regs().control.get();
        assert!(controller.enter_reset());
        assert_eq!(controller.regs().control.get(), before & !1);
        assert!(controller.exit_reset());
        assert_eq!(controller.regs().control.get(), before);
        assert!(backing.iter().all(|&value| value == 0xa5a5_a5a5));
    }

    #[test]
    fn pin_default_fields_land_in_their_register_bits() {
        // S/PDIF out of the Foxconn D41S: every field but color and
        // sequence is non-zero.
        let spdif = pin_config(
            0x1e,
            PinDevice::SpdifOut,
            PinConn::Integrated,
            PinLoc::Internal,
            PinGeoLoc::Special9,
            PinConnector::AtapiInternal,
            PinColor::ColorUnknown,
            1,
            2,
            0,
        );
        assert_eq!(spdif.encode(), 0x9943_0120);
        // Its front headphone jack has the color and the sequence.
        let headphone = pin_config(
            0x1b,
            PinDevice::HpOut,
            PinConn::Jack,
            PinLoc::External,
            PinGeoLoc::Front,
            PinConnector::StereoMono18,
            PinColor::Green,
            0xc,
            1,
            15,
        );
        assert_eq!(headphone.encode(), 0x0221_4c1f);
        assert_eq!(pin_not_connected(0x15, 5).encode(), 0x4111_11f5);
    }

    #[test]
    fn register_writes_go_out_lowest_byte_first_to_their_codec() {
        assert_eq!(
            hda_pin_cfg(2, 0x12, 0x4111_11f0),
            [0x2127_1cf0, 0x2127_1d11, 0x2127_1e11, 0x2127_1f41]
        );
        assert_eq!(
            hda_subvendor(2, 0x1179_0670),
            [0x2017_2070, 0x2017_2106, 0x2017_2279, 0x2017_2311]
        );
    }

    #[test]
    fn first_failed_verb_aborts_only_current_list() {
        let mut trace = alloc::vec::Vec::new();
        let mut send = |v| {
            trace.push(v);
            v != 2
        };
        assert!(!deliver([1, 2, 3].into_iter(), &mut send));
        assert!(deliver([4].into_iter(), send));
        assert_eq!(trace, [1, 2, 4]);
    }
}
