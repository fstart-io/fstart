// SPDX-License-Identifier: MIT OR Apache-2.0
//! High Definition Audio (HDA) controller interface.
//!
//! The HDA specification (Intel Rev 1.0a, June 2010) defines a standard
//! MMIO register interface used by every HDA controller — Intel ICH/PCH,
//! AMD/ATI SB, Nvidia MCP, VIA VT8xxx, and others.  This crate provides:
//!
//! - **Controller operations**: [`HdaController`] resets the link, detects
//!   the codecs and sends verbs through the Immediate Command interface
//!   (IC/IR/ICS registers). There is one sequence for each; what
//!   controllers do differently is a value ([`Ack`], [`LinkReset`]). Every
//!   wait takes an embedded-hal delay.
//! - **Verb table types**: [`HdaVerbTable`] and [`HdaConfig`] for
//!   describing codec pin configurations in Rust board metadata, and
//!   [`VerbStream`] for a codec whose whole program is an ordered list.
//! - **Pin descriptor types**: [`PinConfig`] with one named enum per field
//!   of the Configuration Default register — readable per-pin
//!   configuration instead of raw 32-bit values.
//! - **Helper functions**: [`hda_verb`], [`hda_verb16`], [`hda_pin_cfg`]
//!   for raw verb encoding when needed.

#![no_std]

use embedded_hal::delay::DelayNs;
use fstart_core::{
    ConstVec,
    mmio::{BarReg, MmioRegister, MmioWindow},
    services::poll_tries,
};
use tock_registers::interfaces::{ReadWriteable, Readable, Writeable};
use tock_registers::register_bitfields;

register_bitfields![u32,
    /// GCTL, BAR0 + 0x08, 32 bits.
    GCTL [CRST OFFSET(0) NUMBITS(1) [
        Reset = 0,
        Run = 1
    ]]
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
    /// Codec command with a 4-bit verb and a 16-bit payload, 32 bits
    /// (HDA 1.0a, 7.3 "Controls").
    VERB4 [
        /// Codec address.
        CODEC OFFSET(28) NUMBITS(4) [],
        /// Node ID of the addressed widget.
        NID OFFSET(20) NUMBITS(8) [],
        ID OFFSET(16) NUMBITS(4) [],
        PAYLOAD OFFSET(0) NUMBITS(16) []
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

/// GCAP, BAR0 + 0x00, 16 bits. Read-only or write-once, by controller
/// generation.
const CAPABILITIES: BarReg<u16> = BarReg::new(0x00);
/// GCTL, BAR0 + 0x08, 32 bits.
const CONTROL: BarReg<u32, GCTL::Register> = BarReg::new(0x08);
/// STATESTS, BAR0 + 0x0e, 16 bits. Write one to clear: exact writes, never
/// modify().
const CODEC_STATUS: BarReg<u16, STATESTS::Register> = BarReg::new(0x0e);
/// ICW, the immediate command, BAR0 + 0x60, 32 bits.
const COMMAND: BarReg<u32> = BarReg::new(0x60);
/// IRR, the immediate response, BAR0 + 0x64, 32 bits. Read-only.
const RESPONSE: BarReg<u32> = BarReg::new(0x64);
/// ICS, BAR0 + 0x68, 16 bits. BUSY is R/W and VALID is write one to clear:
/// exact writes, never modify().
const COMMAND_STATUS: BarReg<u16, ICS::Register> = BarReg::new(0x68);

/// Maximum number of codec addresses (0..14, spec limit).
const MAX_CODECS: u8 = 15;

/// A codec's address on the link, 0 to 14: the number of the SDI line the
/// codec answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodecAddr(u8);

impl CodecAddr {
    /// The codec at `addr`. Panics above 14, which in a `const` verb table is
    /// a compile error.
    #[must_use]
    pub const fn new(addr: u8) -> Self {
        assert!(addr < MAX_CODECS, "HDA codec addresses are 0 to 14");
        Self(addr)
    }

    /// The address as a number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// A set of codec addresses, one bit per SDI line as in STATESTS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodecMask(u16);

impl CodecMask {
    /// Every address a link can have.
    pub const ALL: Self = Self(0x7fff);

    /// The codecs whose bits are set in `bits`. Panics if bit 15 is set: no
    /// SDI line has that number.
    #[must_use]
    pub const fn new(bits: u16) -> Self {
        assert!(bits & !Self::ALL.0 == 0, "HDA codec masks are 15 bits");
        Self(bits)
    }

    /// The set as STATESTS shows it.
    #[must_use]
    pub const fn bits(self) -> u16 {
        self.0
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, codec: CodecAddr) -> bool {
        self.0 & (1 << codec.0) != 0
    }

    pub fn insert(&mut self, codec: CodecAddr) {
        self.0 |= 1 << codec.0;
    }

    /// The addresses in the set, lowest first.
    pub fn addresses(self) -> impl Iterator<Item = CodecAddr> {
        (0..MAX_CODECS)
            .map(CodecAddr)
            .filter(move |codec| self.contains(*codec))
    }
}

impl core::ops::BitAnd for CodecMask {
    type Output = Self;

    fn bitand(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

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
pub const fn hda_verb(codec: CodecAddr, nid: u8, verb_id: u16, payload: u8) -> u32 {
    VERB12::CODEC.val(codec.0 as u32).value
        | VERB12::NID.val(nid as u32).value
        | VERB12::ID.val(verb_id as u32).value
        | VERB12::PAYLOAD.val(payload as u32).value
}

/// Encode a single 4-bit HDA verb with its 16-bit payload for widget `nid`
/// of `codec`: the coefficient index and value of a processing widget, an
/// amplifier gain, a converter format.
#[inline]
pub const fn hda_verb16(codec: CodecAddr, nid: u8, verb_id: u8, payload: u16) -> u32 {
    VERB4::CODEC.val(codec.0 as u32).value
        | VERB4::NID.val(nid as u32).value
        | VERB4::ID.val(verb_id as u32).value
        | VERB4::PAYLOAD.val(payload as u32).value
}

/// The four verbs that write `val` to a 32-bit codec register one byte at a
/// time, lowest byte first. `byte0` is the verb of the lowest byte.
const fn set_bytes(codec: CodecAddr, nid: u8, byte0: u16, val: u32) -> [u32; 4] {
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
pub const fn hda_pin_cfg(codec: CodecAddr, pin: u8, val: u32) -> [u32; 4] {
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
pub const fn hda_subvendor(codec: CodecAddr, val: u32) -> [u32; 4] {
    set_bytes(codec, 1, SET_SUBSYSTEM_ID, val)
}

/// The verbs of `groups` in order, put together at compile time: a board's
/// program for a [`VerbStream`]. Does not compile unless they are `N`.
pub const fn concat_verbs<const N: usize>(mut groups: &[&[u32]]) -> [u32; N] {
    let mut verbs = [0; N];
    let mut remaining = verbs.as_mut_slice();
    while let Some((group, rest)) = groups.split_first() {
        let (dst, tail) = remaining.split_at_mut(group.len());
        dst.copy_from_slice(group);
        remaining = tail;
        groups = rest;
    }
    assert!(remaining.is_empty());
    verbs
}

/// GET_PARAMETER verb for reading a parameter from a widget. Parameter
/// `0x00` of the root node is the codec's vendor and device ID.
#[inline]
pub const fn hda_get_param(codec: CodecAddr, nid: u8, param: u8) -> u32 {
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
/// ```
/// # use fstart_driver_hda::*;
/// const ALC662: HdaVerbTable = HdaVerbTable::new(0x10ec_0662, 0x105b_0d55)
///     .pin(pin_config(
///         0x14, PinDevice::LineOut, PinConn::Jack, PinLoc::External,
///         PinGeoLoc::Rear, PinConnector::StereoMono18, PinColor::Green,
///         0x0c, 1, 0,
///     ))
///     .pin(pin_not_connected(0x15, 0))
///     .extra_verb(0x00c3_b027);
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

    fn find(&self, vendor_id: u32) -> Option<&HdaVerbTable> {
        self.verbs
            .as_slice()
            .iter()
            .find(|table| table.vendor_id == vendor_id)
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

    /// The verbs the codec at `addr` is sent, in order. Raw verbs go out as
    /// written; the subsystem ID and the pin defaults are addressed to `addr`.
    fn verbs(&self, addr: CodecAddr) -> impl Iterator<Item = u32> + '_ {
        self.pre_verbs
            .iter()
            .copied()
            .chain(hda_subvendor(addr, self.subsystem_id))
            .chain(
                self.pins
                    .as_slice()
                    .iter()
                    .flat_map(move |p| hda_pin_cfg(addr, p.nid, p.encode())),
            )
            .chain(self.extra_verbs.as_slice().iter().copied())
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

/// A codec's whole program as the verbs it is sent, in the order they must
/// go out, repeated writes included: for a codec whose setup is a sequence
/// (resets, coefficient writes, transactions to a chip behind it) rather
/// than a set of pin defaults.
#[derive(Debug, Clone, Copy)]
pub struct VerbStream {
    /// Codec vendor/device ID the stream is for.
    pub vendor_id: u32,
    /// The verbs, written for any codec address: each goes out addressed
    /// to the codec that answered with [`vendor_id`](Self::vendor_id).
    pub verbs: &'static [u32],
}

impl VerbStream {
    /// The verbs as the codec at `addr` is sent them.
    fn verbs(&self, addr: CodecAddr) -> impl Iterator<Item = u32> + '_ {
        // Both verb forms have the codec address in the same four bits.
        let codec = VERB12::CODEC.val(addr.0.into());
        self.verbs.iter().map(move |&verb| codec.modify(verb))
    }
}

// ---------------------------------------------------------------------------
// HdaController — generic HDA MMIO interface
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerError {
    /// The link did not follow CRST.
    ResetTimeout,
    /// The command before this one never finished.
    Busy,
    /// The controller did not finish this command.
    CommandTimeout,
    /// The command finished without a response.
    InvalidResponse,
}

/// How a controller takes the acknowledge of an immediate response
/// (ICS.VALID, write one to clear).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ack {
    /// The write that starts a command also clears a stale response.
    Combined,
    /// A stale response is cleared before the command is loaded and the new
    /// one after it is read, each in a write of its own.
    Separate,
}

/// The link reset codec discovery runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkReset {
    /// Leave reset, write GCAP back to itself, clear the codec wake status,
    /// then cycle the reset. Controllers with a write-once GCAP lock it here.
    LockCapabilities,
    /// Leave reset if the link is in it, clear the codec wake status, then
    /// cycle the reset once, held 100 us after CRST reads 0. GCAP is not
    /// written.
    SingleCycle,
}

/// CRST reads back the requested state once the link has followed. The first
/// read comes one interval after the write.
const RESET_POLL_US: u32 = 1000;
const RESET_POLLS: u32 = 50;
/// The link's RST# stays asserted at least this long
/// (HDA 1.0a, 5.5.1 "Link Reset").
const RESET_HOLD_US: u32 = 100;
/// Codecs have up to 25 frames at 48 kHz to request an address
/// (HDA 1.0a, 4.3 "Codec Discovery").
const CODEC_ADDRESS_US: u32 = 521;
/// An immediate command has 10 ms, sampled every 5 us.
const COMMAND_POLL_US: u32 = 5;
const COMMAND_POLLS: u32 = 2000;

/// The start of an HD Audio function's BAR0, as much of it as
/// [`HdaController`] uses, from the address PCI enumeration assigned. `None`
/// for an address that is null or outside the address space.
///
/// # Safety
///
/// `bar0` is BAR0 of an HD Audio function, mapped and with memory decode
/// enabled for as long as the returned window is used.
pub unsafe fn bar0_window(bar0: u64) -> Option<MmioWindow> {
    // `MmioWindow::new` panics on a null base and on a window that runs past
    // the address space. Refuse both.
    let base = usize::try_from(bar0).ok().filter(|base| *base != 0)?;
    base.checked_add(HdaController::WINDOW_SIZE as usize - 1)?;
    // SAFETY: the caller's contract.
    Some(unsafe { MmioWindow::new(base, HdaController::WINDOW_SIZE) })
}

/// HDA controller register interface.
///
/// Operates on any HDA-compliant controller through BAR0 MMIO.
/// PCI link configuration remains in the chipset drivers.
pub struct HdaController {
    capabilities: MmioRegister<u16>,
    control: MmioRegister<u32, GCTL::Register>,
    codec_status: MmioRegister<u16, STATESTS::Register>,
    command: MmioRegister<u32>,
    response: MmioRegister<u32>,
    command_status: MmioRegister<u16, ICS::Register>,
    ack: Ack,
    reset: LinkReset,
}

impl HdaController {
    /// How much of BAR0 the controller uses: from GCAP to the end of the
    /// immediate command status.
    pub const WINDOW_SIZE: u32 = COMMAND_STATUS.offset() + 2;

    /// The controller whose BAR0 starts where `window` starts. `None` for a
    /// window that cannot hold the registers: one shorter than
    /// [`WINDOW_SIZE`](Self::WINDOW_SIZE) or not aligned to 4 bytes.
    ///
    /// The caller owns the controller: while the returned value is in use,
    /// nothing else resets the link or uses the immediate command registers.
    ///
    /// The controller acknowledges a response with the next command
    /// ([`Ack::Combined`]) and locks GCAP in its link reset
    /// ([`LinkReset::LockCapabilities`]); [`with`](Self::with) is for one
    /// that does not.
    #[must_use]
    pub fn new(window: MmioWindow) -> Option<Self> {
        // `MmioWindow::reg` panics on a register outside the window or off
        // its alignment. Refuse such a window instead.
        if window.size() < Self::WINDOW_SIZE || !window.base().is_multiple_of(4) {
            return None;
        }
        Some(Self {
            capabilities: window.reg(CAPABILITIES),
            control: window.reg(CONTROL),
            codec_status: window.reg(CODEC_STATUS),
            command: window.reg(COMMAND),
            response: window.reg(RESPONSE),
            command_status: window.reg(COMMAND_STATUS),
            ack: Ack::Combined,
            reset: LinkReset::LockCapabilities,
        })
    }

    /// This controller with the acknowledge `ack` and the link reset
    /// `reset`.
    #[must_use]
    pub const fn with(mut self, ack: Ack, reset: LinkReset) -> Self {
        self.ack = ack;
        self.reset = reset;
        self
    }

    // ---- Controller reset ----

    fn set_link(
        &self,
        state: GCTL::CRST::Value,
        delay: &mut impl DelayNs,
    ) -> Result<(), ControllerError> {
        let control = self.control;
        control.modify(state.into());
        delay.delay_us(RESET_POLL_US);
        poll_tries(delay, RESET_POLLS - 1, RESET_POLL_US, || {
            (control.read_as_enum(GCTL::CRST) == Some(state)).then_some(())
        })
        .ok_or(ControllerError::ResetTimeout)
    }

    /// Put the link in reset.
    pub fn enter_reset(&self, delay: &mut impl DelayNs) -> Result<(), ControllerError> {
        self.set_link(GCTL::CRST::Value::Reset, delay)
    }

    /// Take the link out of reset and give the codecs time to request their
    /// addresses.
    pub fn exit_reset(&self, delay: &mut impl DelayNs) -> Result<(), ControllerError> {
        self.set_link(GCTL::CRST::Value::Run, delay)?;
        delay.delay_us(CODEC_ADDRESS_US);
        Ok(())
    }

    // ---- Codec detection ----

    /// The link reset of codec discovery ([`LinkReset`]): with the link out
    /// of reset, clear the codec wake status, cycle the reset, and read
    /// which codecs woke. A controller whose GCAP is write-once locks it by
    /// writing it back to itself before the cycle.
    fn discover(
        &self,
        sdins: CodecMask,
        delay: &mut impl DelayNs,
    ) -> Result<CodecMask, ControllerError> {
        // A controller in reset takes no write but that of CRST
        // (HDA 1.0a, 3.3.7): the wake status is cleared with the link
        // running.
        match self.reset {
            LinkReset::LockCapabilities => {
                self.exit_reset(delay)?;
                self.capabilities.set(self.capabilities.get());
            }
            LinkReset::SingleCycle => {
                if self.control.read_as_enum(GCTL::CRST) != Some(GCTL::CRST::Value::Run) {
                    self.exit_reset(delay)?;
                }
            }
        }
        self.codec_status.write(STATESTS::CODECS.val(sdins.0));
        self.enter_reset(delay)?;
        if self.reset == LinkReset::SingleCycle {
            delay.delay_us(RESET_HOLD_US);
        }
        self.exit_reset(delay)?;
        Ok(CodecMask(self.codec_status.read(STATESTS::CODECS)) & sdins)
    }

    /// Reset the link and return which of the `sdins` codec addresses
    /// answered. An empty set is a link without codecs, not a failed reset.
    /// The link is back in reset unless a codec answered.
    pub fn detect_codecs(
        &self,
        sdins: CodecMask,
        delay: &mut impl DelayNs,
    ) -> Result<CodecMask, ControllerError> {
        let found = self.discover(sdins, delay);
        match found {
            Ok(codecs) if !codecs.is_empty() => return found,
            Ok(_) => fstart_log::info!("hda: no codecs detected"),
            Err(_) => fstart_log::warn!("hda: link reset timed out"),
        }
        self.enter_reset(delay)?;
        found
    }

    // ---- Immediate command interface ----

    /// Send one verb through the immediate command registers and return the
    /// codec's response. A stale response is never returned.
    pub fn send_verb(&self, verb: u32, delay: &mut impl DelayNs) -> Result<u32, ControllerError> {
        let status = self.command_status;
        let idle = poll_tries(delay, COMMAND_POLLS, COMMAND_POLL_US, || {
            (!status.is_set(ICS::BUSY)).then_some(())
        });
        if idle.is_none() {
            // Abort the stuck command. Writing VALID as zero leaves a late
            // response unacknowledged.
            status.write(ICS::BUSY::CLEAR);
            return Err(ControllerError::Busy);
        }
        match self.ack {
            Ack::Combined => {
                self.command.set(verb);
                // Start the command. The one written to VALID clears a
                // stale response.
                status.write(ICS::BUSY::SET + ICS::VALID::SET);
            }
            Ack::Separate => {
                status.write(ICS::VALID::SET);
                self.command.set(verb);
                status.write(ICS::BUSY::SET);
            }
        }
        let done = poll_tries(delay, COMMAND_POLLS, COMMAND_POLL_US, || {
            status
                .matches_all(ICS::BUSY::CLEAR + ICS::VALID::SET)
                .then_some(())
        });
        if done.is_none() {
            // One more look: the response may have landed after the last poll.
            let ended = status.extract();
            if ended.is_set(ICS::BUSY) {
                status.write(ICS::BUSY::CLEAR);
                return Err(ControllerError::CommandTimeout);
            }
            if !ended.is_set(ICS::VALID) {
                return Err(ControllerError::InvalidResponse);
            }
        }
        let response = self.response.get();
        if self.ack == Ack::Separate {
            status.write(ICS::VALID::SET);
        }
        Ok(response)
    }

    /// Send `verbs` as written, in order. The first verb that fails ends the
    /// list.
    pub fn send_verbs(
        &self,
        verbs: impl IntoIterator<Item = u32>,
        delay: &mut impl DelayNs,
    ) -> Result<(), ControllerError> {
        verbs.into_iter().try_for_each(|verb| {
            self.send_verb(verb, delay).map(drop).inspect_err(|_| {
                fstart_log::warn!("hda: verb {:#010x} failed, rest of the list not sent", verb);
            })
        })
    }

    // ---- Verb table programming ----

    /// Read the vendor/device ID of the codec at `addr` and send it the
    /// matching table of `config`: pre-verbs, subsystem ID, pin defaults
    /// (expanded from [`PinConfig`]) and extra verbs. `Ok(false)` is a codec
    /// the board has no table for.
    pub fn program_codec(
        &self,
        addr: CodecAddr,
        config: &HdaConfig,
        delay: &mut impl DelayNs,
    ) -> Result<bool, ControllerError> {
        let id = self.send_verb(hda_get_param(addr, 0, 0), delay)?;
        let Some(table) = config.find(id) else {
            fstart_log::info!("hda: codec {} = {:#010x}, no verb table", addr.0, id);
            return Ok(false);
        };
        fstart_log::info!(
            "hda: codec {} = {:#010x}, {} pins + {} extra verbs",
            addr.0,
            id,
            table.pins.len() as u32,
            table.extra_verbs.len() as u32,
        );
        self.send_verbs(table.verbs(addr), delay)?;
        Ok(true)
    }

    /// Read the vendor/device ID of the codec at `addr` and send it the
    /// stream of `streams` that is for it, addressed to `addr`. `Ok(false)`
    /// is a codec the board has no stream for.
    fn program_stream(
        &self,
        addr: CodecAddr,
        streams: &[VerbStream],
        delay: &mut impl DelayNs,
    ) -> Result<bool, ControllerError> {
        let id = self.send_verb(hda_get_param(addr, 0, 0), delay)?;
        let Some(stream) = streams.iter().find(|stream| stream.vendor_id == id) else {
            fstart_log::info!("hda: codec {} = {:#010x}, no verb stream", addr.0, id);
            return Ok(false);
        };
        fstart_log::info!(
            "hda: codec {} = {:#010x}, {} verbs",
            addr.0,
            id,
            stream.verbs.len() as u32,
        );
        self.send_verbs(stream.verbs(addr), delay)?;
        Ok(true)
    }

    /// [`program_codec`](Self::program_codec) for every codec in `mask`,
    /// returning how many took their table. A codec that fails is logged and
    /// does not stop the ones after it.
    pub fn program_verb_tables(
        &self,
        config: &HdaConfig,
        mask: CodecMask,
        delay: &mut impl DelayNs,
    ) -> u8 {
        self.program_each(mask, delay, |addr, delay| {
            self.program_codec(addr, config, delay)
        })
    }

    /// [`program_stream`](Self::program_stream) for every codec in `mask`,
    /// returning how many took their stream. A codec that fails is logged
    /// and does not stop the ones after it.
    pub fn program_streams(
        &self,
        streams: &[VerbStream],
        mask: CodecMask,
        delay: &mut impl DelayNs,
    ) -> u8 {
        self.program_each(mask, delay, |addr, delay| {
            self.program_stream(addr, streams, delay)
        })
    }

    /// `program` for every codec in `mask`, lowest address first, returning
    /// for how many it found a program.
    fn program_each<D: DelayNs>(
        &self,
        mask: CodecMask,
        delay: &mut D,
        program: impl Fn(CodecAddr, &mut D) -> Result<bool, ControllerError>,
    ) -> u8 {
        let mut programmed = 0;
        for addr in mask.addresses() {
            match program(addr, delay) {
                Ok(found) => programmed += u8::from(found),
                Err(_) => fstart_log::error!("hda: codec {} not programmed", addr.0),
            }
        }
        programmed
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_stream_goes_to_the_codec_that_answered_whichever_verb_form() {
        // Every bit beside the codec address set, in both forms, and a
        // verb written for another address than 0.
        const STREAM: VerbStream = VerbStream {
            vendor_id: 0x1234_5678,
            verbs: &[
                hda_verb16(CodecAddr::new(0), 0xff, 0xf, 0xffff),
                hda_verb(CodecAddr::new(0), 0xff, 0xfff, 0xff),
                hda_verb(CodecAddr::new(14), 0x01, 0x705, 0x00),
            ],
        };
        assert!(
            STREAM
                .verbs(CodecAddr::new(5))
                .eq([0x5fff_ffff, 0x5fff_ffff, 0x5017_0500])
        );
        assert!(
            STREAM
                .verbs(CodecAddr::new(0))
                .eq([0x0fff_ffff, 0x0fff_ffff, 0x0017_0500])
        );
    }

    #[test]
    fn register_writes_go_out_lowest_byte_first_to_their_codec() {
        assert_eq!(
            hda_pin_cfg(CodecAddr::new(2), 0x12, 0x4111_11f0),
            [0x2127_1cf0, 0x2127_1d11, 0x2127_1e11, 0x2127_1f41]
        );
        assert_eq!(
            hda_subvendor(CodecAddr::new(2), 0x1179_0670),
            [0x2017_2070, 0x2017_2106, 0x2017_2279, 0x2017_2311]
        );
    }
}
