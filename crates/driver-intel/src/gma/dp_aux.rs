//! DisplayPort AUX, DPCD, and link-training helpers.
//!
//! This module mirrors libgfxinit's DP AUX framing and provides live AUX
//! transactions for DPCD and DDC-over-AUX reads used during display probing and
//! link training.

use tock_registers::interfaces::{Readable, Writeable};

use crate::gma::edid::EDID_BLOCK_LEN;
use crate::gma::error::GmaError;
use crate::gma::gmbus::DdcBus;
use crate::gma::mmio::{Mmio, delay_us};
use crate::gma::regs::{DP_AUX_CTL, DpAuxRegs};
use fstart_core::typed::{Mmio32, MmioAddr};

use crate::gma::types::Port;

/// Maximum raw AUX message size handled by Intel GMA AUX data registers.
pub const AUX_MAX_MESSAGE_LEN: usize = 20;
/// Maximum accepted AUX response length (libgfxinit `Aux_Response_Length`).
pub const AUX_MAX_RESPONSE_LEN: usize = 17;
/// Maximum native AUX payload bytes after the four-byte AUX header.
pub const AUX_MAX_PAYLOAD_LEN: usize = AUX_MAX_MESSAGE_LEN - AUX_HEADER_LEN;
/// Raw AUX request header length.
pub const AUX_HEADER_LEN: usize = 4;
/// Number of Intel AUX data registers.
pub const AUX_DATA_REG_COUNT: usize = 5;
/// Native AUX write command nibble.
pub const AUX_NATIVE_WRITE: u8 = 0x8;
/// Native AUX read command nibble.
pub const AUX_NATIVE_READ: u8 = 0x9;
/// I2C-over-AUX write command nibble.
pub const AUX_I2C_WRITE: u8 = 0x0;
/// I2C-over-AUX read command nibble.
pub const AUX_I2C_READ: u8 = 0x1;
/// I2C-over-AUX write-status-update request command nibble.
pub const AUX_I2C_WR_STATUS_REQ: u8 = 0x2;
/// I2C-over-AUX middle-of-transaction bit.
pub const AUX_I2C_MOT: u8 = 0x4;
/// Standard 7-bit DDC EDID I2C address used over AUX.
pub const AUX_DDC_EDID_ADDRESS: u8 = 0x50;
/// EDID extension segment pointer I2C address used over AUX.
pub const AUX_DDC_SEGMENT_ADDRESS: u8 = 0x30;
/// AUX ACK bits in a reply header (bits 5:4).
pub const AUX_REPLY_ACK: u8 = 0x00;
/// AUX DEFER bits in a reply header (bits 5:4).
pub const AUX_REPLY_DEFER: u8 = 0x20;
/// AUX reply status mask (bits 5:4).
pub const AUX_REPLY_MASK: u8 = 0x30;
/// I2C-over-AUX ACK bits in a reply header (bits 7:6).
pub const AUX_I2C_REPLY_ACK: u8 = 0x00;
/// I2C-over-AUX NACK bits in a reply header (bits 7:6).
pub const AUX_I2C_REPLY_NAK: u8 = 0x40;
/// I2C-over-AUX DEFER bits in a reply header (bits 7:6).
pub const AUX_I2C_REPLY_DEFER: u8 = 0x80;
/// I2C-over-AUX reply status mask (bits 7:6).
pub const AUX_I2C_REPLY_MASK: u8 = 0xc0;

/// DPCD receiver capability base address.
pub const DPCD_RECEIVER_CAPS: u32 = 0x00000;
/// DPCD link bandwidth set register.
pub const DPCD_LINK_BW_SET: u32 = 0x00100;
/// DPCD lane count set register.
pub const DPCD_LANE_COUNT_SET: u32 = 0x00101;
/// DPCD training pattern set register.
pub const DPCD_TRAINING_PATTERN_SET: u32 = 0x00102;
/// DPCD first per-lane training set register.
pub const DPCD_TRAINING_LANE0_SET: u32 = 0x00103;
/// DPCD downspread control register.
pub const DPCD_DOWNSPREAD_CTRL: u32 = 0x00107;
/// DPCD main-link channel coding register.
pub const DPCD_MAIN_LINK_CHANNEL_CODING_SET: u32 = 0x00108;
/// DPCD link status base address.
pub const DPCD_LINK_STATUS: u32 = 0x00202;

const DP_AUX_CTL_SEND_BUSY: u32 = DP_AUX_CTL::SEND_BUSY::SET.value;
const DP_AUX_CTL_DONE: u32 = DP_AUX_CTL::DONE::SET.value;
const DP_AUX_CTL_INTERRUPT_ON_DONE: u32 = DP_AUX_CTL::INTERRUPT_ON_DONE::SET.value;
const DP_AUX_CTL_TIME_OUT_ERROR: u32 = DP_AUX_CTL::TIME_OUT_ERROR::SET.value;
const DP_AUX_CTL_TIME_OUT_TIMER_MASK: u32 = DP_AUX_CTL::TIME_OUT_TIMER.val(0b11).value;
const DP_AUX_CTL_TIME_OUT_TIMER_600US: u32 = DP_AUX_CTL::TIME_OUT_TIMER::Timer600us.value;
const DP_AUX_CTL_TIME_OUT_TIMER_1600US: u32 = DP_AUX_CTL::TIME_OUT_TIMER::Timer1600us.value;
const DP_AUX_CTL_PRECHARGE_TIME_SHIFT: u32 = 16;
/// Haswell AUX precharge time (5, matching Haswell PRM / i915).
pub const HASWELL_AUX_PRECHARGE_TIME: u8 = 5;
const DP_AUX_CTL_RECEIVE_ERROR: u32 = DP_AUX_CTL::RECEIVE_ERROR::SET.value;
const DP_AUX_CTL_MESSAGE_SIZE_MASK: u32 = DP_AUX_CTL::MESSAGE_SIZE.val(0b1_1111).value;
const DP_AUX_CTL_MESSAGE_SIZE_SHIFT: u32 = 20;
const DP_AUX_CTL_PRECHARGE_TIME_MASK: u32 = DP_AUX_CTL::PRECHARGE_TIME.val(0b1111).value;
const DP_AUX_CTL_2X_BIT_CLOCK_DIV_MASK: u32 = DP_AUX_CTL::BIT_CLOCK_2X_DIVIDER.val(2047).value;
const AUX_RAW_RETRY_COUNT: usize = 3;
const AUX_DEFER_RETRY_COUNT: usize = 32;
const AUX_DEFER_DELAY_US: u32 = 500;
const AUX_I2C_DEFER_RETRY_COUNT: usize = 7;
const AUX_I2C_READ_EMPTY_RETRIES: usize = 4;
const AUX_BUSY_POLL_US: u32 = 10;
const AUX_BUSY_TIMEOUT_POLLS: u32 = 1_000;
const AUX_DEFAULT_2X_CLOCK_DIV: u16 = 0;

/// Native AUX command kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxNativeCommand {
    /// Native AUX write.
    Write,
    /// Native AUX read.
    Read,
}

impl AuxNativeCommand {
    const fn nibble(self) -> u8 {
        match self {
            Self::Write => AUX_NATIVE_WRITE,
            Self::Read => AUX_NATIVE_READ,
        }
    }
}

/// I2C-over-AUX command kind used for EDID/DDC probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxI2cCommand {
    /// I2C write.
    Write,
    /// I2C read.
    Read,
}

impl AuxI2cCommand {
    const fn nibble(self) -> u8 {
        match self {
            Self::Write => AUX_I2C_WRITE,
            Self::Read => AUX_I2C_READ,
        }
    }
}

/// Decoded raw AUX reply status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxReplyStatus {
    /// Request was acknowledged.
    Ack,
    /// Sink deferred the request.
    Defer,
    /// Negative acknowledgement or unknown reply status.
    NakOrUnknown(u8),
}

impl AuxReplyStatus {
    /// Decode native AUX status bits (5:4) from the first response byte.
    pub const fn decode(byte: u8) -> Self {
        match byte & AUX_REPLY_MASK {
            AUX_REPLY_ACK => Self::Ack,
            AUX_REPLY_DEFER => Self::Defer,
            other => Self::NakOrUnknown(other),
        }
    }
}

/// Decoded I2C-over-AUX reply status (bits 7:6 of the reply header byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxI2cReplyStatus {
    /// I2C transaction was acknowledged.
    Ack,
    /// Sink deferred the I2C transaction (bridge still clocking I2C).
    Defer,
    /// I2C NACK or reserved status.
    NakOrUnknown(u8),
}

impl AuxI2cReplyStatus {
    /// Decode I2C-over-AUX status bits (7:6) from the first response byte.
    pub const fn decode(byte: u8) -> Self {
        match byte & AUX_I2C_REPLY_MASK {
            AUX_I2C_REPLY_ACK => Self::Ack,
            AUX_I2C_REPLY_DEFER => Self::Defer,
            other => Self::NakOrUnknown(other),
        }
    }
}

/// GMCH AUX register offsets for one DP port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuxRegs {
    /// AUX control register.
    pub ctl: usize,
    /// AUX data registers, in hardware order.
    pub data: [usize; AUX_DATA_REG_COUNT],
    /// Optional DDI AUX mutex register.
    pub mutex: Option<usize>,
    gen9: bool,
}

impl AuxRegs {
    /// Return GMCH AUX registers for fstart's logical G45 DP ports.
    pub const fn gmch_for_port(port: Port) -> Result<Self, GmaError> {
        match port {
            Port::DpA => Ok(aux_regs(0x64110, 0x64114, Some(0x6412c))),
            Port::DpB => Ok(aux_regs(0x64210, 0x64214, Some(0x6422c))),
            Port::DpC => Ok(aux_regs(0x64310, 0x64314, Some(0x6432c))),
            _ => Err(GmaError::UnsupportedPort),
        }
    }

    /// Return split-PCH AUX registers for Ironlake/Sandy Bridge/Ivy Bridge DP ports.
    pub const fn pch_for_port(port: Port) -> Result<Self, GmaError> {
        match port {
            Port::DpB => Ok(aux_regs(0xe4110, 0xe4114, None)),
            Port::DpC => Ok(aux_regs(0xe4210, 0xe4214, None)),
            Port::DpD => Ok(aux_regs(0xe4310, 0xe4314, None)),
            _ => Err(GmaError::UnsupportedPort),
        }
    }

    /// Return Ironlake/Sandy Bridge/Ivy Bridge AUX registers for logical
    /// split-PCH ports (`Edp` on CPU channel A, `DpA`..`DpC` on PCH channels B..D).
    pub const fn ironlake_for_port(port: Port) -> Result<Self, GmaError> {
        match port {
            Port::Edp => Ok(aux_regs(0x64010, 0x64014, None)),
            Port::DpA => Ok(aux_regs(0xe4110, 0xe4114, None)),
            Port::DpB => Ok(aux_regs(0xe4210, 0xe4214, None)),
            Port::DpC => Ok(aux_regs(0xe4310, 0xe4314, None)),
            _ => Err(GmaError::UnsupportedPort),
        }
    }

    /// Return Haswell AUX registers (`Has_PCH_Aux_Channels = true`).
    ///
    /// DDI-A (eDP) uses the CPU AUX channel at `0x64010`; DDI-B/C/D use the
    /// Lynx Point PCH AUX channels at `0xe4110` / `0xe4210` / `0xe4310`.
    pub const fn haswell_for_port(port: Port) -> Result<Self, GmaError> {
        match port {
            Port::Edp | Port::DpA => Ok(aux_regs(0x64010, 0x64014, None)),
            Port::DpB => Ok(aux_regs(0xe4110, 0xe4114, None)),
            Port::DpC => Ok(aux_regs(0xe4210, 0xe4214, None)),
            Port::DpD => Ok(aux_regs(0xe4310, 0xe4314, None)),
            _ => Err(GmaError::UnsupportedPort),
        }
    }

    /// Return DDI AUX registers for Skylake/Broxton and later DDI platforms.
    pub const fn ddi_for_port(port: Port) -> Result<Self, GmaError> {
        match port {
            Port::Edp | Port::DpA => Ok(aux_regs(0x64010, 0x64014, Some(0x6402c))),
            Port::DpB => Ok(aux_regs(0x64110, 0x64114, Some(0x6412c))),
            Port::DpC => Ok(aux_regs(0x64210, 0x64214, Some(0x6422c))),
            Port::DpD => Ok(aux_regs(0x64310, 0x64314, Some(0x6432c))),
            _ => Err(GmaError::UnsupportedPort),
        }
    }
    /// Gen9 DDI AUX uses sync pulse lengths rather than a legacy clock divider.
    pub(crate) const fn gen9_for_port(port: Port) -> Result<Self, GmaError> {
        match Self::ddi_for_port(port) {
            Ok(mut regs) => {
                regs.gen9 = true;
                Ok(regs)
            }
            Err(error) => Err(error),
        }
    }
}

const fn aux_regs(ctl: usize, first_data: usize, mutex: Option<usize>) -> AuxRegs {
    AuxRegs {
        ctl,
        data: [
            first_data,
            first_data + 4,
            first_data + 8,
            first_data + 12,
            first_data + 16,
        ],
        mutex,
        gen9: false,
    }
}

fn aux_block(mmio: &Mmio, regs: AuxRegs) -> &'static DpAuxRegs {
    debug_assert_eq!(regs.data[0], regs.ctl + 4);
    debug_assert_eq!(regs.data[4], regs.ctl + 20);
    debug_assert!(regs.mutex.is_none_or(|mutex| mutex == regs.ctl + 0x1c));
    // SAFETY: `AuxRegs` constructors return AUX_CTL-relative register blocks
    // for decoded Intel display MMIO windows. The PCH variants do not expose a
    // mutex architecturally, but this block is only used for ctl/data there.
    unsafe { mmio.reg_block::<DpAuxRegs>(regs.ctl) }
}

/// Encode the AUX_CTL message-size field for a raw message length.
pub const fn aux_ctl_message_size(message_len: usize) -> Result<u32, GmaError> {
    if message_len == 0 || message_len > AUX_MAX_MESSAGE_LEN {
        Err(GmaError::InvalidConfig)
    } else {
        Ok((message_len as u32) << DP_AUX_CTL_MESSAGE_SIZE_SHIFT)
    }
}

/// Decode the AUX_CTL response message length field after a completed request.
pub const fn aux_ctl_response_len(ctl: u32) -> usize {
    ((ctl & DP_AUX_CTL_MESSAGE_SIZE_MASK) >> DP_AUX_CTL_MESSAGE_SIZE_SHIFT) as usize
}

/// AUX channel timing parameters encoded into `DP_AUX_CTL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuxCtlTiming {
    /// Timeout timer field (shifted into bits 27:26).
    pub timeout_timer: u32,
    /// Precharge time field (unshifted 4-bit value, bits 19:16).
    pub precharge_time: u8,
    /// 2x bit clock divider (11-bit value, bits 10:0).
    pub clock_div: u16,
}

impl AuxCtlTiming {
    /// Legacy GMCH/Ironlake timing (600 us timeout, 0 precharge, 0 divider).
    pub const LEGACY: Self = Self {
        timeout_timer: DP_AUX_CTL_TIME_OUT_TIMER_600US,
        precharge_time: 0,
        clock_div: AUX_DEFAULT_2X_CLOCK_DIV,
    };

    /// Haswell timing: 1600 us timeout (`TIME_OUT_TIMER = 3`), `PRECHARGE_TIME = 5`,
    /// and the explicit 2x bit clock divider for CDCLK (CPU AUX) or RAWCLK (PCH AUX).
    pub const fn haswell(clock_div: u16) -> Self {
        Self {
            timeout_timer: DP_AUX_CTL_TIME_OUT_TIMER_1600US,
            precharge_time: HASWELL_AUX_PRECHARGE_TIME,
            clock_div,
        }
    }
}

/// Compute the Intel AUX 2x bit clock divider `(clock_hz + 1_000_000) / 2_000_000`.
///
/// Examples:
/// - CDCLK 337.5 MHz -> 169, 450 MHz -> 225, 540 MHz -> 270
/// - RAWCLK 24 MHz (ULT/ULX) -> 12, 125 MHz (Traditional/H) -> 63
pub const fn aux_clock_2x_divider(clock_hz: u64) -> u16 {
    ((clock_hz + 1_000_000) / 2_000_000) as u16
}

/// Compute the Haswell AUX 2x bit clock divider for `port`.
///
/// DDI-A (eDP) clocks from CDCLK; DDI-B/C/D clock from PCH RAWCLK.
pub const fn haswell_aux_clock_div(
    port: Port,
    cdclk_hz: u64,
    rawclk_hz: u64,
) -> Result<u16, GmaError> {
    match port {
        Port::Edp | Port::DpA => Ok(aux_clock_2x_divider(cdclk_hz)),
        Port::DpB | Port::DpC | Port::DpD => Ok(aux_clock_2x_divider(rawclk_hz)),
        _ => Err(GmaError::UnsupportedPort),
    }
}

/// Return the `DP_AUX_CTL` start value for explicit [`AuxCtlTiming`] parameters.
pub const fn aux_ctl_start_value_with_timing(
    message_len: usize,
    timing: AuxCtlTiming,
) -> Result<u32, GmaError> {
    if (timing.clock_div as u32) > DP_AUX_CTL_2X_BIT_CLOCK_DIV_MASK || timing.precharge_time > 0x0f
    {
        return Err(GmaError::InvalidConfig);
    }
    match aux_ctl_message_size(message_len) {
        Ok(size) => Ok(DP_AUX_CTL_SEND_BUSY
            | DP_AUX_CTL_DONE
            | DP_AUX_CTL_TIME_OUT_ERROR
            | DP_AUX_CTL_RECEIVE_ERROR
            | timing.timeout_timer
            | size
            | ((timing.precharge_time as u32) << DP_AUX_CTL_PRECHARGE_TIME_SHIFT)
            | timing.clock_div as u32),
        Err(err) => Err(err),
    }
}

/// Return the libgfxinit-style AUX_CTL value used to start a raw transaction.
pub const fn aux_ctl_start_value(message_len: usize, clock_div: u16) -> Result<u32, GmaError> {
    aux_ctl_start_value_with_timing(
        message_len,
        AuxCtlTiming {
            clock_div,
            ..AuxCtlTiming::LEGACY
        },
    )
}

/// Return the Haswell `DP_AUX_CTL` start value (1600 us timeout, precharge 5, 2x clock divider).
pub const fn haswell_aux_ctl_start_value(
    message_len: usize,
    clock_div: u16,
) -> Result<u32, GmaError> {
    aux_ctl_start_value_with_timing(message_len, AuxCtlTiming::haswell(clock_div))
}

const AUX_CTL_START_CLEAR_MASK: u32 = DP_AUX_CTL_INTERRUPT_ON_DONE
    | DP_AUX_CTL_TIME_OUT_TIMER_MASK
    | DP_AUX_CTL_MESSAGE_SIZE_MASK
    | DP_AUX_CTL_PRECHARGE_TIME_MASK
    | DP_AUX_CTL_2X_BIT_CLOCK_DIV_MASK;

/// Four-byte DisplayPort AUX request header: 4-bit command + 20-bit address + length - 1.
#[repr(C)]
#[derive(
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
    zerocopy::Unaligned,
)]
struct AuxRequestHeader {
    cmd_addr_hi: u8,
    addr_mid: u8,
    addr_lo: u8,
    len_minus_1: u8,
}

impl AuxRequestHeader {
    const fn new(cmd_nibble: u8, address: u32, payload_len: usize) -> Self {
        Self {
            cmd_addr_hi: (cmd_nibble << 4) | ((address >> 16) as u8 & 0x0f),
            addr_mid: (address >> 8) as u8,
            addr_lo: address as u8,
            len_minus_1: (payload_len - 1) as u8,
        }
    }
}

/// Build a raw native AUX request into `out` and return the message length.
pub fn build_native_aux_request(
    command: AuxNativeCommand,
    address: u32,
    payload: &[u8],
    out: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    use zerocopy::IntoBytes;
    if address > 0x000f_ffff || payload.is_empty() || payload.len() > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    out.fill(0);
    let header = AuxRequestHeader::new(command.nibble(), address, payload.len());
    out[..AUX_HEADER_LEN].copy_from_slice(header.as_bytes());
    if matches!(command, AuxNativeCommand::Write) {
        out[AUX_HEADER_LEN..AUX_HEADER_LEN + payload.len()].copy_from_slice(payload);
        Ok(AUX_HEADER_LEN + payload.len())
    } else {
        Ok(AUX_HEADER_LEN)
    }
}

/// Build a native AUX read request.
pub fn build_native_read_request(
    address: u32,
    len: usize,
    out: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    let payload = [0u8; AUX_MAX_PAYLOAD_LEN];
    build_native_aux_request(AuxNativeCommand::Read, address, &payload[..len], out)
}

/// Build an I2C-over-AUX request into `out` and return the message length.
pub fn build_i2c_aux_request(
    command: AuxI2cCommand,
    address: u8,
    payload: &[u8],
    mot: bool,
    out: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    use zerocopy::IntoBytes;
    if address > 0x7f || payload.is_empty() || payload.len() > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    out.fill(0);
    let header = AuxRequestHeader::new(
        command.nibble() | if_bool_u8(mot, AUX_I2C_MOT),
        u32::from(address),
        payload.len(),
    );
    out[..AUX_HEADER_LEN].copy_from_slice(header.as_bytes());
    if matches!(command, AuxI2cCommand::Write) {
        out[AUX_HEADER_LEN..AUX_HEADER_LEN + payload.len()].copy_from_slice(payload);
        Ok(AUX_HEADER_LEN + payload.len())
    } else {
        Ok(AUX_HEADER_LEN)
    }
}

/// Build an I2C-over-AUX EDID read request for one DDC chunk.
pub fn build_i2c_edid_read_request(
    len: usize,
    mot: bool,
    out: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    if len == 0 || len > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let payload = [0u8; AUX_MAX_PAYLOAD_LEN];
    build_i2c_aux_request(
        AuxI2cCommand::Read,
        AUX_DDC_EDID_ADDRESS,
        &payload[..len],
        mot,
        out,
    )
}

/// Data-only I2C-over-AUX EDID request plan for one chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuxEdidReadChunkPlan {
    /// Optional segment-pointer write request length.
    pub segment_write_len: Option<usize>,
    /// Offset write request length.
    pub offset_write_len: usize,
    /// EDID data read request length.
    pub read_len: usize,
    /// Packed optional segment-pointer write request.
    pub segment_write: [u8; AUX_MAX_MESSAGE_LEN],
    /// Packed offset write request.
    pub offset_write: [u8; AUX_MAX_MESSAGE_LEN],
    /// Packed EDID data read request.
    pub read: [u8; AUX_MAX_MESSAGE_LEN],
}

impl AuxEdidReadChunkPlan {
    /// Build libgfxinit-style I2C-over-AUX DDC requests for an EDID chunk.
    pub fn new(segment: u8, offset: u8, len: usize) -> Result<Self, GmaError> {
        if len == 0 || len > AUX_MAX_PAYLOAD_LEN {
            return Err(GmaError::InvalidConfig);
        }
        let mut segment_write = [0u8; AUX_MAX_MESSAGE_LEN];
        let segment_write_len = if segment == 0 {
            None
        } else {
            Some(build_i2c_aux_request(
                AuxI2cCommand::Write,
                AUX_DDC_SEGMENT_ADDRESS,
                &[segment],
                true,
                &mut segment_write,
            )?)
        };
        let mut offset_write = [0u8; AUX_MAX_MESSAGE_LEN];
        let offset_write_len = build_i2c_aux_request(
            AuxI2cCommand::Write,
            AUX_DDC_EDID_ADDRESS,
            &[offset],
            true,
            &mut offset_write,
        )?;
        let mut read = [0u8; AUX_MAX_MESSAGE_LEN];
        let read_len = build_i2c_edid_read_request(len, false, &mut read)?;
        Ok(Self {
            segment_write_len,
            offset_write_len,
            read_len,
            segment_write,
            offset_write,
            read,
        })
    }
}

const fn if_bool_u8(condition: bool, value: u8) -> u8 {
    if condition { value } else { 0 }
}

/// Pack up to 20 AUX bytes into Intel AUX DATA register values, big-endian.
pub fn pack_aux_data(bytes: &[u8]) -> Result<[u32; AUX_DATA_REG_COUNT], GmaError> {
    if bytes.len() > AUX_MAX_MESSAGE_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let mut regs = [0u32; AUX_DATA_REG_COUNT];
    for (idx, byte) in bytes.iter().enumerate() {
        let reg = idx / 4;
        let shift = 24 - ((idx % 4) * 8);
        regs[reg] |= u32::from(*byte) << shift;
    }
    Ok(regs)
}

/// Unpack Intel AUX DATA register values into bytes, big-endian.
pub fn unpack_aux_data(
    regs: [u32; AUX_DATA_REG_COUNT],
    len: usize,
    out: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<(), GmaError> {
    if len > AUX_MAX_MESSAGE_LEN {
        return Err(GmaError::InvalidConfig);
    }
    out.fill(0);
    for (idx, out_byte) in out.iter_mut().take(len).enumerate() {
        let reg = idx / 4;
        let shift = 24 - ((idx % 4) * 8);
        *out_byte = (regs[reg] >> shift) as u8;
    }
    Ok(())
}

/// Perform one raw AUX transaction against explicit AUX registers using legacy timing.
pub(crate) fn raw_aux_request(
    mmio: &Mmio,
    regs: AuxRegs,
    request: &[u8],
    response: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    raw_aux_request_with_timing(mmio, regs, AuxCtlTiming::LEGACY, request, response)
}

/// Perform one raw AUX transaction with explicit [`AuxCtlTiming`].
pub(crate) fn raw_aux_request_with_timing(
    mmio: &Mmio,
    regs: AuxRegs,
    timing: AuxCtlTiming,
    request: &[u8],
    response: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    if request.is_empty() || request.len() > AUX_MAX_MESSAGE_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let mut last_error = GmaError::HardwareError;
    for _ in 0..AUX_RAW_RETRY_COUNT {
        match raw_aux_request_once(mmio, regs, timing, request, response) {
            Ok(len) => return Ok(len),
            Err(GmaError::Timeout) => last_error = GmaError::Timeout,
            Err(GmaError::HardwareError) => last_error = GmaError::HardwareError,
            Err(err) => return Err(err),
        }
    }
    Err(last_error)
}

fn raw_aux_request_once(
    mmio: &Mmio,
    regs: AuxRegs,
    timing: AuxCtlTiming,
    request: &[u8],
    response: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    let aux = aux_block(mmio, regs);
    if aux.ctl.is_set(DP_AUX_CTL::SEND_BUSY) {
        return Err(GmaError::HardwareError);
    }
    let data = pack_aux_data(request)?;
    for (register, value) in aux.data.iter().zip(data.iter()) {
        register.set(*value);
    }
    let start = if regs.gen9 {
        // Gen9 AUX_CTL: 1.6 ms timeout, 18-bit fast-wake and 32-bit sync pulses.
        DP_AUX_CTL::SEND_BUSY::SET.value
            | DP_AUX_CTL_DONE
            | DP_AUX_CTL_TIME_OUT_ERROR
            | DP_AUX_CTL_RECEIVE_ERROR
            | (3 << 26)
            | aux_ctl_message_size(request.len())?
            | (17 << 5)
            | 31
    } else {
        (aux.ctl.get() & !AUX_CTL_START_CLEAR_MASK)
            | aux_ctl_start_value_with_timing(request.len(), timing)?
    };
    aux.ctl.set(start);
    let mut timeout = AUX_BUSY_TIMEOUT_POLLS;
    while timeout != 0 {
        if !aux.ctl.is_set(DP_AUX_CTL::SEND_BUSY) {
            break;
        }
        timeout -= 1;
        delay_us(AUX_BUSY_POLL_US);
    }
    if timeout == 0 {
        return Err(GmaError::Timeout);
    }
    let ctl = aux.ctl.get();
    if (ctl & (DP_AUX_CTL_TIME_OUT_ERROR | DP_AUX_CTL_RECEIVE_ERROR)) != 0 {
        return Err(GmaError::HardwareError);
    }
    let response_len = aux_ctl_response_len(ctl);
    // libgfxinit bounds `Aux_Response_Length` to 1 .. 17; a zero-length reply
    // is malformed and longer replies are rejected here.
    if response_len == 0 || response_len > AUX_MAX_RESPONSE_LEN {
        return Err(GmaError::HardwareError);
    }
    let mut response_regs = [0u32; AUX_DATA_REG_COUNT];
    for (idx, register) in aux.data.iter().enumerate() {
        response_regs[idx] = register.get();
    }
    unpack_aux_data(response_regs, response_len, response)?;
    Ok(response_len)
}

/// Perform a native AUX read with ACK/DEFER retry handling.
pub(crate) fn native_aux_read(
    mmio: &Mmio,
    regs: AuxRegs,
    address: u32,
    out: &mut [u8],
) -> Result<(), GmaError> {
    native_aux_read_with_timing(mmio, regs, AuxCtlTiming::LEGACY, address, out)
}

/// Perform a native AUX read with explicit [`AuxCtlTiming`].
pub(crate) fn native_aux_read_with_timing(
    mmio: &Mmio,
    regs: AuxRegs,
    timing: AuxCtlTiming,
    address: u32,
    out: &mut [u8],
) -> Result<(), GmaError> {
    if out.is_empty() || out.len() > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let mut request = [0u8; AUX_MAX_MESSAGE_LEN];
    let request_len = build_native_read_request(address, out.len(), &mut request)?;
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];
    for _ in 0..AUX_DEFER_RETRY_COUNT {
        let response_len = raw_aux_request_with_timing(
            mmio,
            regs,
            timing,
            &request[..request_len],
            &mut response,
        )?;
        if response_len == 0 {
            return Err(GmaError::HardwareError);
        }
        match AuxReplyStatus::decode(response[0]) {
            AuxReplyStatus::Ack => {
                if response_len < out.len() + 1 {
                    return Err(GmaError::HardwareError);
                }
                out.copy_from_slice(&response[1..1 + out.len()]);
                return Ok(());
            }
            AuxReplyStatus::Defer => delay_us(AUX_DEFER_DELAY_US),
            AuxReplyStatus::NakOrUnknown(_) => return Err(GmaError::HardwareError),
        }
    }
    Err(GmaError::Timeout)
}

/// Perform a native AUX write with ACK/DEFER retry handling.
pub(crate) fn native_aux_write(
    mmio: &Mmio,
    regs: AuxRegs,
    address: u32,
    payload: &[u8],
) -> Result<(), GmaError> {
    native_aux_write_with_timing(mmio, regs, AuxCtlTiming::LEGACY, address, payload)
}

/// Perform a native AUX write with explicit [`AuxCtlTiming`].
pub(crate) fn native_aux_write_with_timing(
    mmio: &Mmio,
    regs: AuxRegs,
    timing: AuxCtlTiming,
    address: u32,
    payload: &[u8],
) -> Result<(), GmaError> {
    if payload.is_empty() || payload.len() > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let mut request = [0u8; AUX_MAX_MESSAGE_LEN];
    let request_len =
        build_native_aux_request(AuxNativeCommand::Write, address, payload, &mut request)?;
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];
    for _ in 0..AUX_DEFER_RETRY_COUNT {
        let response_len = raw_aux_request_with_timing(
            mmio,
            regs,
            timing,
            &request[..request_len],
            &mut response,
        )?;
        if response_len == 0 {
            return Err(GmaError::HardwareError);
        }
        match AuxReplyStatus::decode(response[0]) {
            AuxReplyStatus::Ack => return Ok(()),
            AuxReplyStatus::Defer => delay_us(AUX_DEFER_DELAY_US),
            AuxReplyStatus::NakOrUnknown(_) => return Err(GmaError::HardwareError),
        }
    }
    Err(GmaError::Timeout)
}

/// Perform a native AUX read on a Haswell AUX channel with CDCLK/RAWCLK divider timing.
pub(crate) fn haswell_native_aux_read(
    mmio: &Mmio,
    port: Port,
    cdclk_hz: u64,
    rawclk_hz: u64,
    address: u32,
    out: &mut [u8],
) -> Result<(), GmaError> {
    let regs = AuxRegs::haswell_for_port(port)?;
    let clock_div = haswell_aux_clock_div(port, cdclk_hz, rawclk_hz)?;
    native_aux_read_with_timing(mmio, regs, AuxCtlTiming::haswell(clock_div), address, out)
}

/// Perform a native AUX write on a Haswell AUX channel with CDCLK/RAWCLK divider timing.
pub(crate) fn haswell_native_aux_write(
    mmio: &Mmio,
    port: Port,
    cdclk_hz: u64,
    rawclk_hz: u64,
    address: u32,
    payload: &[u8],
) -> Result<(), GmaError> {
    let regs = AuxRegs::haswell_for_port(port)?;
    let clock_div = haswell_aux_clock_div(port, cdclk_hz, rawclk_hz)?;
    native_aux_write_with_timing(
        mmio,
        regs,
        AuxCtlTiming::haswell(clock_div),
        address,
        payload,
    )
}

/// Perform a native AUX read on the GMCH AUX channel associated with `port`.
pub(crate) fn gmch_native_aux_read(
    mmio: &Mmio,
    port: Port,
    address: u32,
    out: &mut [u8],
) -> Result<(), GmaError> {
    native_aux_read(mmio, AuxRegs::gmch_for_port(port)?, address, out)
}

/// Perform a native AUX write on the GMCH AUX channel associated with `port`.
pub(crate) fn gmch_native_aux_write(
    mmio: &Mmio,
    port: Port,
    address: u32,
    payload: &[u8],
) -> Result<(), GmaError> {
    native_aux_write(mmio, AuxRegs::gmch_for_port(port)?, address, payload)
}

/// Hardware DDC-over-AUX reader for DisplayPort/eDP connectors.
#[derive(Debug, Clone, Copy)]
pub struct HardwareDpAuxDdc {
    mmio: Mmio,
    regs: AuxRegs,
    timing: AuxCtlTiming,
}

impl HardwareDpAuxDdc {
    const fn aux_window_size(regs: AuxRegs) -> u32 {
        (regs.ctl + core::mem::size_of::<DpAuxRegs>()) as u32
    }

    /// Create a DP AUX DDC reader over an already-validated GMA [`Mmio`] window.
    pub(crate) const fn with_mmio(mmio: Mmio, regs: AuxRegs, timing: AuxCtlTiming) -> Self {
        Self { mmio, regs, timing }
    }

    /// Create a GMCH DP AUX DDC reader for `port`.
    ///
    /// # Safety
    ///
    /// `mmio_base` must point at a decoded Intel display MMIO BAR whose AUX
    /// registers for `port` are accessible.
    pub unsafe fn gmch(mmio_base: MmioAddr<Mmio32>, port: Port) -> Result<Self, GmaError> {
        let regs = AuxRegs::gmch_for_port(port)?;
        // SAFETY: forwarded to the caller contract above.
        let mmio = unsafe { Mmio::new(mmio_base, Self::aux_window_size(regs)) };
        Ok(Self::with_mmio(mmio, regs, AuxCtlTiming::LEGACY))
    }

    /// Create a split-PCH DP AUX DDC reader for `port`.
    ///
    /// # Safety
    ///
    /// `mmio_base` must point at a decoded Intel display MMIO BAR whose AUX
    /// registers for `port` are accessible.
    pub unsafe fn pch(mmio_base: MmioAddr<Mmio32>, port: Port) -> Result<Self, GmaError> {
        let regs = AuxRegs::pch_for_port(port)?;
        // SAFETY: forwarded to the caller contract above.
        let mmio = unsafe { Mmio::new(mmio_base, Self::aux_window_size(regs)) };
        Ok(Self::with_mmio(mmio, regs, AuxCtlTiming::LEGACY))
    }

    /// Create an Ironlake/Sandy Bridge/Ivy Bridge DP AUX DDC reader for `port`.
    ///
    /// # Safety
    ///
    /// `mmio_base` must point at a decoded Intel display MMIO BAR whose AUX
    /// registers for `port` are accessible.
    pub unsafe fn ironlake(mmio_base: MmioAddr<Mmio32>, port: Port) -> Result<Self, GmaError> {
        let regs = AuxRegs::ironlake_for_port(port)?;
        // SAFETY: forwarded to the caller contract above.
        let mmio = unsafe { Mmio::new(mmio_base, Self::aux_window_size(regs)) };
        Ok(Self::with_mmio(mmio, regs, AuxCtlTiming::LEGACY))
    }

    /// Create a Haswell DP AUX DDC reader for `port`, programming the CPU/PCH
    /// AUX channel addresses and CDCLK/RAWCLK 2x bit clock divider.
    ///
    /// # Safety
    ///
    /// `mmio_base` must point at a decoded Intel display MMIO BAR whose AUX
    /// registers for `port` are accessible.
    pub unsafe fn haswell(
        mmio_base: MmioAddr<Mmio32>,
        port: Port,
        cdclk_hz: u64,
        rawclk_hz: u64,
    ) -> Result<Self, GmaError> {
        let regs = AuxRegs::haswell_for_port(port)?;
        let clock_div = haswell_aux_clock_div(port, cdclk_hz, rawclk_hz)?;
        // SAFETY: forwarded to the caller contract above.
        let mmio = unsafe { Mmio::new(mmio_base, Self::aux_window_size(regs)) };
        Ok(Self::with_mmio(
            mmio,
            regs,
            AuxCtlTiming::haswell(clock_div),
        ))
    }

    /// Create a DDI AUX DDC reader for `port`.
    ///
    /// # Safety
    ///
    /// `mmio_base` must point at a decoded Intel display MMIO BAR whose AUX
    /// registers for `port` are accessible.
    pub unsafe fn ddi(mmio_base: MmioAddr<Mmio32>, port: Port) -> Result<Self, GmaError> {
        let regs = AuxRegs::ddi_for_port(port)?;
        // SAFETY: forwarded to the caller contract above.
        let mmio = unsafe { Mmio::new(mmio_base, Self::aux_window_size(regs)) };
        Ok(Self::with_mmio(mmio, regs, AuxCtlTiming::LEGACY))
    }

    pub(crate) fn gen9(mmio: Mmio, port: Port) -> Result<Self, GmaError> {
        Ok(Self::with_mmio(
            mmio,
            AuxRegs::gen9_for_port(port)?,
            AuxCtlTiming::LEGACY,
        ))
    }

    fn regs(self) -> AuxRegs {
        self.regs
    }
}

trait RawAuxTransport {
    fn raw_request(
        &mut self,
        request: &[u8],
        response: &mut [u8; AUX_MAX_MESSAGE_LEN],
    ) -> Result<usize, GmaError>;

    fn delay_us(&mut self, us: u32);
}

struct MmioAuxTransport<'a> {
    mmio: &'a Mmio,
    regs: AuxRegs,
    timing: AuxCtlTiming,
}

impl RawAuxTransport for MmioAuxTransport<'_> {
    fn raw_request(
        &mut self,
        request: &[u8],
        response: &mut [u8; AUX_MAX_MESSAGE_LEN],
    ) -> Result<usize, GmaError> {
        raw_aux_request_with_timing(self.mmio, self.regs, self.timing, request, response)
    }

    fn delay_us(&mut self, us: u32) {
        delay_us(us);
    }
}

impl DdcBus for HardwareDpAuxDdc {
    fn read_edid_block(
        &mut self,
        address: u8,
        block_index: u8,
        block: &mut [u8; EDID_BLOCK_LEN],
    ) -> Result<(), GmaError> {
        let mut transport = MmioAuxTransport {
            mmio: &self.mmio,
            regs: self.regs(),
            timing: self.timing,
        };
        read_edid_block_over_aux(&mut transport, address, block_index, block)
    }
}

fn read_edid_block_over_aux(
    transport: &mut impl RawAuxTransport,
    address: u8,
    block_index: u8,
    block: &mut [u8; EDID_BLOCK_LEN],
) -> Result<(), GmaError> {
    if address != AUX_DDC_EDID_ADDRESS {
        return Err(GmaError::InvalidConfig);
    }
    let segment = block_index / 2;
    let block_offset = (block_index % 2) * (EDID_BLOCK_LEN as u8);
    if segment != 0 {
        // E-DDC segment pointer write keeps MOT active for the repeated-START
        // offset write and data read that follow.
        aux_i2c_write(transport, AUX_DDC_SEGMENT_ADDRESS, &[segment], false)?;
        aux_i2c_write(transport, address, &[block_offset], false)?;
    } else {
        // Standard DDC block 0/1 sequence matching libgfxinit `I2C_Read`.
        aux_i2c_write(transport, address, &[block_offset], true)?;
    }
    aux_i2c_read(transport, address, block)
}

/// Send one AUX transaction, retrying on native `AUX_DEFER` (bits 5:4 = 0b10).
fn aux_request_acked(
    transport: &mut impl RawAuxTransport,
    request: &[u8],
    response: &mut [u8; AUX_MAX_MESSAGE_LEN],
) -> Result<usize, GmaError> {
    for _ in 0..AUX_DEFER_RETRY_COUNT {
        let response_len = transport.raw_request(request, response)?;
        if response_len == 0 {
            return Err(GmaError::HardwareError);
        }
        match AuxReplyStatus::decode(response[0]) {
            AuxReplyStatus::Ack => return Ok(response_len),
            AuxReplyStatus::Defer => transport.delay_us(AUX_DEFER_DELAY_US),
            AuxReplyStatus::NakOrUnknown(_) => return Err(GmaError::HardwareError),
        }
    }
    Err(GmaError::Timeout)
}

/// Send an address-only (3-byte, zero-length) I2C-over-AUX packet (START/STOP).
fn aux_i2c_empty_packet(
    transport: &mut impl RawAuxTransport,
    cmd: u8,
    address: u8,
) -> Result<(), GmaError> {
    let request = [cmd << 4, 0, address];
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];
    for _ in 0..AUX_I2C_DEFER_RETRY_COUNT {
        let _ = aux_request_acked(transport, &request, &mut response)?;
        match AuxI2cReplyStatus::decode(response[0]) {
            AuxI2cReplyStatus::Ack => return Ok(()),
            AuxI2cReplyStatus::Defer => transport.delay_us(AUX_DEFER_DELAY_US),
            AuxI2cReplyStatus::NakOrUnknown(_) => return Err(GmaError::HardwareError),
        }
    }
    Err(GmaError::Timeout)
}

/// Write `data` over I2C-over-AUX (matching libgfxinit `Do_I2C_Write` / `I2C_Out_Packet`),
/// handling both `AUX_DEFER` and `I2C_DEFER` (`WR_STATUS_REQ` polling).
fn aux_i2c_write(
    transport: &mut impl RawAuxTransport,
    address: u8,
    data: &[u8],
    send_stop: bool,
) -> Result<(), GmaError> {
    if data.is_empty() || data.len() > AUX_MAX_PAYLOAD_LEN || address > 0x7f {
        return Err(GmaError::InvalidConfig);
    }
    let cmd = AUX_I2C_WRITE | AUX_I2C_MOT;
    aux_i2c_empty_packet(transport, cmd, address)?;

    let mut request = [0u8; AUX_MAX_MESSAGE_LEN];
    let mut req_len =
        build_i2c_aux_request(AuxI2cCommand::Write, address, data, true, &mut request)?;
    let mut xfered = 0usize;
    let mut defers = 0usize;
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];

    let result = loop {
        let response_len = match aux_request_acked(transport, &request[..req_len], &mut response) {
            Ok(len) => len,
            Err(err) => break Err(err),
        };
        match AuxI2cReplyStatus::decode(response[0]) {
            AuxI2cReplyStatus::Ack => {
                if response_len <= 1 {
                    xfered = data.len();
                } else {
                    let count = usize::from(response[1]).min(data.len() - xfered);
                    xfered += count;
                    defers = 0;
                }
                if xfered == data.len() {
                    break Ok(());
                }
            }
            AuxI2cReplyStatus::Defer => {
                if defers >= AUX_I2C_DEFER_RETRY_COUNT {
                    break Err(GmaError::Timeout);
                }
                defers += 1;
            }
            AuxI2cReplyStatus::NakOrUnknown(_) => break Err(GmaError::HardwareError),
        }
        // Poll write status with a 3-byte address-only WR_STATUS_REQ packet.
        request[0] = (AUX_I2C_WR_STATUS_REQ | AUX_I2C_MOT) << 4;
        request[1] = 0;
        request[2] = address;
        req_len = 3;
        transport.delay_us(AUX_DEFER_DELAY_US);
    };

    if send_stop {
        let _ = aux_i2c_empty_packet(transport, AUX_I2C_WRITE, address);
    }
    result
}

/// Read `out.len()` bytes over I2C-over-AUX (matching libgfxinit `Do_I2C_Read` / `I2C_In_Packet`),
/// handling `I2C_DEFER` retries and short/partial chunk replies from slow I2C bridges.
fn aux_i2c_read(
    transport: &mut impl RawAuxTransport,
    address: u8,
    out: &mut [u8],
) -> Result<(), GmaError> {
    if out.is_empty() || address > 0x7f {
        return Err(GmaError::InvalidConfig);
    }
    let cmd = AUX_I2C_READ | AUX_I2C_MOT;
    aux_i2c_empty_packet(transport, cmd, address)?;

    let mut xfered = 0usize;
    let mut chunk = AUX_MAX_PAYLOAD_LEN;
    let mut empty_tries = 0usize;
    let mut request = [0u8; AUX_MAX_MESSAGE_LEN];
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];

    let mut result = Ok(());
    while xfered < out.len() && empty_tries < AUX_I2C_READ_EMPTY_RETRIES {
        let want = chunk.min(out.len() - xfered);
        request[0] = cmd << 4;
        request[1] = 0;
        request[2] = address;
        request[3] = (want - 1) as u8;

        let mut ack_len = None;
        for _ in 0..AUX_I2C_DEFER_RETRY_COUNT {
            match aux_request_acked(transport, &request[..AUX_HEADER_LEN], &mut response) {
                Ok(len) => match AuxI2cReplyStatus::decode(response[0]) {
                    AuxI2cReplyStatus::Ack => {
                        ack_len = Some(len);
                        break;
                    }
                    AuxI2cReplyStatus::Defer => transport.delay_us(AUX_DEFER_DELAY_US),
                    AuxI2cReplyStatus::NakOrUnknown(_) => {
                        result = Err(GmaError::HardwareError);
                        break;
                    }
                },
                Err(err) => {
                    result = Err(err);
                    break;
                }
            }
        }
        if result.is_err() {
            break;
        }
        let Some(response_len) = ack_len else {
            result = Err(GmaError::Timeout);
            break;
        };
        if response_len >= 2 {
            let got = (response_len - 1).min(out.len() - xfered);
            out[xfered..xfered + got].copy_from_slice(&response[1..1 + got]);
            chunk = got;
            xfered += got;
            empty_tries = 0;
        } else {
            empty_tries += 1;
        }
    }

    let _ = aux_i2c_empty_packet(transport, AUX_I2C_READ, address);
    result?;
    if xfered == out.len() {
        Ok(())
    } else {
        Err(GmaError::HardwareError)
    }
}

/// Read a small register window on an I2C device behind DP AUX.
pub(crate) fn read_i2c_registers(
    mmio: &Mmio,
    regs: AuxRegs,
    address: u8,
    offset: u8,
    out: &mut [u8],
) -> Result<(), GmaError> {
    if out.is_empty() || out.len() > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let mut req = [0; AUX_MAX_MESSAGE_LEN];
    let len = build_i2c_aux_request(AuxI2cCommand::Write, address, &[offset], true, &mut req)?;
    i2c_aux_write(mmio, regs, &req[..len])?;
    let len = build_i2c_aux_request(AuxI2cCommand::Read, address, out, false, &mut req)?;
    let result = i2c_aux_read(mmio, regs, &req[..len], out);
    if result.is_err() {
        // Release the I2C transaction if the repeated-start read failed.
        let _ = i2c_aux_write(mmio, regs, &[0, 0, address]);
    }
    result
}

/// Write one register on an I2C device behind DP AUX, with a STOP.
pub(crate) fn write_i2c_register(
    mmio: &Mmio,
    regs: AuxRegs,
    address: u8,
    offset: u8,
    value: u8,
) -> Result<(), GmaError> {
    let mut req = [0; AUX_MAX_MESSAGE_LEN];
    let len = build_i2c_aux_request(
        AuxI2cCommand::Write,
        address,
        &[offset, value],
        false,
        &mut req,
    )?;
    i2c_aux_write(mmio, regs, &req[..len])
}

fn i2c_reply(byte: u8) -> AuxReplyStatus {
    match AuxReplyStatus::decode(byte) {
        AuxReplyStatus::Ack => match byte & 0xc0 {
            0 => AuxReplyStatus::Ack,
            0x80 => AuxReplyStatus::Defer,
            other => AuxReplyStatus::NakOrUnknown(other),
        },
        status => status,
    }
}

fn i2c_aux_write(mmio: &Mmio, regs: AuxRegs, request: &[u8]) -> Result<(), GmaError> {
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];
    for _ in 0..AUX_DEFER_RETRY_COUNT {
        let response_len = raw_aux_request(mmio, regs, request, &mut response)?;
        if response_len == 0 {
            return Err(GmaError::HardwareError);
        }
        match i2c_reply(response[0]) {
            AuxReplyStatus::Ack => return Ok(()),
            AuxReplyStatus::Defer => delay_us(AUX_DEFER_DELAY_US),
            AuxReplyStatus::NakOrUnknown(_) => return Err(GmaError::HardwareError),
        }
    }
    Err(GmaError::Timeout)
}

fn i2c_aux_read(
    mmio: &Mmio,
    regs: AuxRegs,
    request: &[u8],
    out: &mut [u8],
) -> Result<(), GmaError> {
    if out.is_empty() || out.len() > AUX_MAX_PAYLOAD_LEN {
        return Err(GmaError::InvalidConfig);
    }
    let mut response = [0u8; AUX_MAX_MESSAGE_LEN];
    for _ in 0..AUX_DEFER_RETRY_COUNT {
        let response_len = raw_aux_request(mmio, regs, request, &mut response)?;
        if response_len == 0 {
            return Err(GmaError::HardwareError);
        }
        match i2c_reply(response[0]) {
            AuxReplyStatus::Ack => {
                if response_len < out.len() + 1 {
                    return Err(GmaError::HardwareError);
                }
                out.copy_from_slice(&response[1..1 + out.len()]);
                return Ok(());
            }
            AuxReplyStatus::Defer => delay_us(AUX_DEFER_DELAY_US),
            AuxReplyStatus::NakOrUnknown(_) => return Err(GmaError::HardwareError),
        }
    }
    Err(GmaError::Timeout)
}

/// DisplayPort link bandwidth code from DPCD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpLinkRate {
    /// 1.62 Gbit/s per lane.
    Rbr,
    /// 2.7 Gbit/s per lane.
    Hbr,
    /// 5.4 Gbit/s per lane.
    Hbr2,
    /// Unknown but preserved DPCD code.
    Unknown(u8),
}

impl DpLinkRate {
    /// Decode a DPCD link-rate code.
    pub const fn decode(raw: u8) -> Self {
        match raw {
            0x06 => Self::Rbr,
            0x0a => Self::Hbr,
            0x14 => Self::Hbr2,
            // libgfxinit `DP_Info`: codes above 0x14 are treated as HBR2,
            // everything else unrecognised as RBR.
            other if other > 0x14 => Self::Hbr2,
            _ => Self::Rbr,
        }
    }

    /// Return the DPCD code for this rate.
    pub const fn dpcd_code(self) -> u8 {
        match self {
            Self::Rbr => 0x06,
            Self::Hbr => 0x0a,
            Self::Hbr2 => 0x14,
            Self::Unknown(raw) => raw,
        }
    }
}

/// Parsed DPCD receiver capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverCaps {
    /// Raw DPCD revision byte.
    pub dpcd_revision: u8,
    /// Maximum supported link rate.
    pub max_link_rate: DpLinkRate,
    /// Maximum supported lane count: 1, 2, or 4 for normal sinks.
    pub max_lane_count: u8,
    /// Sink supports TPS3 training pattern.
    pub tps3_supported: bool,
    /// Sink supports enhanced framing.
    pub enhanced_framing: bool,
    /// Sink requires no AUX handshake during training.
    pub no_aux_handshake: bool,
    /// Raw AUX read interval field.
    pub aux_rd_interval: u8,
}

/// Wire layout of the 15-byte DPCD receiver capability block (`0x0000..0x000E`).
#[repr(C)]
#[derive(
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
    zerocopy::Unaligned,
)]
struct DpcdReceiverCaps {
    dpcd_rev: u8,
    max_link_rate: u8,
    max_lane_count: u8,
    max_downspread: u8,
    _reserved: [u8; 10],
    training_aux_rd_interval: u8,
}

tock_registers::register_bitfields![u8,
    /// DPCD `MAX_LANE_COUNT` (0x0002, 8 bits).
    MaxLaneCount [
        COUNT OFFSET(0) NUMBITS(5) [],
        TPS3_SUPPORTED OFFSET(6) NUMBITS(1) [],
        ENHANCED_FRAME_CAP OFFSET(7) NUMBITS(1) []
    ],
    /// DPCD `MAX_DOWNSPREAD` (0x0003, 8 bits).
    MaxDownspread [
        NO_AUX_HANDSHAKE OFFSET(6) NUMBITS(1) []
    ],
    /// DPCD `TRAINING_AUX_RD_INTERVAL` (0x000E, 8 bits).
    TrainingAuxRdInterval [
        INTERVAL OFFSET(0) NUMBITS(7) []
    ]
];

impl ReceiverCaps {
    /// Parse the 15-byte DPCD receiver caps block.
    pub fn parse(bytes: &[u8]) -> Result<Self, GmaError> {
        use zerocopy::FromBytes;
        let (wire, _) =
            DpcdReceiverCaps::ref_from_prefix(bytes).map_err(|_| GmaError::InvalidConfig)?;
        Ok(Self {
            dpcd_revision: wire.dpcd_rev,
            max_link_rate: DpLinkRate::decode(wire.max_link_rate),
            max_lane_count: MaxLaneCount::COUNT.read(wire.max_lane_count),
            tps3_supported: MaxLaneCount::TPS3_SUPPORTED.is_set(wire.max_lane_count),
            enhanced_framing: MaxLaneCount::ENHANCED_FRAME_CAP.is_set(wire.max_lane_count),
            no_aux_handshake: MaxDownspread::NO_AUX_HANDSHAKE.is_set(wire.max_downspread),
            aux_rd_interval: TrainingAuxRdInterval::INTERVAL.read(wire.training_aux_rd_interval),
        })
    }
}

/// DP voltage-swing training level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VoltageSwing {
    /// Level 0.
    Level0,
    /// Level 1.
    Level1,
    /// Level 2.
    Level2,
    /// Level 3.
    Level3,
}

impl VoltageSwing {
    const fn raw(self) -> u8 {
        self as u8
    }
}

/// DP pre-emphasis training level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PreEmphasis {
    /// Level 0.
    Level0,
    /// Level 1.
    Level1,
    /// Level2.
    Level2,
    /// Level 3.
    Level3,
}

impl PreEmphasis {
    const fn raw(self) -> u8 {
        self as u8
    }
}

/// One DP lane training set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrainSet {
    /// Voltage swing request.
    pub voltage_swing: VoltageSwing,
    /// Pre-emphasis request.
    pub pre_emphasis: PreEmphasis,
}

impl TrainSet {
    /// Encode a DPCD TRAINING_LANEx_SET byte.
    pub const fn encode(self, max_vs: VoltageSwing, max_pe: PreEmphasis) -> u8 {
        let vs = self.voltage_swing.raw();
        let pe = self.pre_emphasis.raw();
        let mut encoded = vs | (pe << 3);
        if vs >= max_vs.raw() {
            encoded |= 0x04;
        }
        if pe >= max_pe.raw() {
            encoded |= 0x20;
        }
        encoded
    }
}

/// Training pattern value written to DPCD TRAINING_PATTERN_SET.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainingPattern {
    /// Disable training pattern.
    None,
    /// Training pattern 1 with scrambling disabled.
    Pattern1,
    /// Training pattern 2 with scrambling disabled.
    Pattern2,
    /// Training pattern 3 with scrambling disabled.
    Pattern3,
}

impl TrainingPattern {
    /// Encode DPCD TRAINING_PATTERN_SET like libgfxinit.
    pub const fn encode(self) -> u8 {
        match self {
            Self::None => 0x00,
            Self::Pattern1 => 0x21,
            Self::Pattern2 => 0x22,
            Self::Pattern3 => 0x23,
        }
    }
}

/// Wire layout of the 6-byte DPCD link status block (`0x0202..0x0207`).
#[repr(C)]
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
    zerocopy::Unaligned,
)]
struct DpcdLinkStatus {
    lane_status: [u8; 2],
    lane_align_status_updated: u8,
    sink_status: u8,
    adjust_request: [u8; 2],
}

/// Parsed six-byte DPCD link status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkStatus {
    wire: DpcdLinkStatus,
}

impl LinkStatus {
    /// Parse a six-byte link status block from DPCD 0x202.
    pub fn parse(bytes: &[u8]) -> Result<Self, GmaError> {
        use zerocopy::FromBytes;
        let (wire, _) =
            DpcdLinkStatus::read_from_prefix(bytes).map_err(|_| GmaError::InvalidConfig)?;
        Ok(Self { wire })
    }

    /// Raw six-byte DPCD 0x202..0x207 status block.
    pub const fn raw_bytes(self) -> [u8; 6] {
        [
            self.wire.lane_status[0],
            self.wire.lane_status[1],
            self.wire.lane_align_status_updated,
            self.wire.sink_status,
            self.wire.adjust_request[0],
            self.wire.adjust_request[1],
        ]
    }

    /// Return true when all active lanes have clock recovery done.
    pub const fn clock_recovery_done(self, lane_count: u8) -> bool {
        self.lanes_satisfy(lane_count, 0x01)
    }

    /// Return true when all active lanes have channel EQ, symbol lock, and align done.
    pub const fn channel_eq_done(self, lane_count: u8) -> bool {
        self.lanes_satisfy(lane_count, 0x06) && (self.wire.lane_align_status_updated & 0x01) != 0
    }

    const fn lanes_satisfy(self, lane_count: u8, mask: u8) -> bool {
        let mut lane = 0;
        while lane < lane_count {
            let byte = self.wire.lane_status[(lane / 2) as usize];
            let shift = (lane % 2) * 4;
            if ((byte >> shift) & mask) != mask {
                return false;
            }
            lane += 1;
        }
        true
    }

    /// Decode requested train set for a lane from ADJUST_REQUEST bytes.
    pub const fn requested_train_set(self, lane: u8) -> TrainSet {
        let byte = self.wire.adjust_request[(lane / 2) as usize];
        let shift = (lane % 2) * 4;
        let nibble = (byte >> shift) & 0x0f;
        TrainSet {
            voltage_swing: decode_vs(nibble & 0x03),
            pre_emphasis: decode_pe((nibble >> 2) & 0x03),
        }
    }
}

const fn decode_vs(raw: u8) -> VoltageSwing {
    match raw {
        0 => VoltageSwing::Level0,
        1 => VoltageSwing::Level1,
        2 => VoltageSwing::Level2,
        _ => VoltageSwing::Level3,
    }
}

const fn decode_pe(raw: u8) -> PreEmphasis {
    match raw {
        0 => PreEmphasis::Level0,
        1 => PreEmphasis::Level1,
        2 => PreEmphasis::Level2,
        _ => PreEmphasis::Level3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_aux_requests_match_libgfxinit_framing() {
        let mut req = [0u8; AUX_MAX_MESSAGE_LEN];
        let len = build_native_read_request(0x202, 6, &mut req).unwrap();
        assert_eq!(len, 4);
        assert_eq!(&req[..4], &[0x90, 0x02, 0x02, 0x05]);

        let len = build_native_aux_request(
            AuxNativeCommand::Write,
            DPCD_LINK_BW_SET,
            &[0x0a, 0x84],
            &mut req,
        )
        .unwrap();
        assert_eq!(len, 6);
        assert_eq!(&req[..6], &[0x80, 0x01, 0x00, 0x01, 0x0a, 0x84]);
    }

    #[test]
    fn i2c_aux_edid_requests_match_ddc_over_aux_framing() {
        let mut req = [0u8; AUX_MAX_MESSAGE_LEN];
        let len = build_i2c_aux_request(
            AuxI2cCommand::Write,
            AUX_DDC_EDID_ADDRESS,
            &[0x80],
            true,
            &mut req,
        )
        .unwrap();
        assert_eq!(len, 5);
        assert_eq!(&req[..5], &[0x40, 0x00, 0x50, 0x00, 0x80]);

        let len = build_i2c_edid_read_request(16, false, &mut req).unwrap();
        assert_eq!(len, 4);
        assert_eq!(&req[..4], &[0x10, 0x00, 0x50, 0x0f]);
        assert_eq!(
            build_i2c_edid_read_request(AUX_MAX_PAYLOAD_LEN + 1, false, &mut req),
            Err(GmaError::InvalidConfig)
        );
    }

    #[test]
    fn aux_edid_chunk_plan_includes_segment_offset_and_read() {
        let plan = AuxEdidReadChunkPlan::new(2, 0x40, 16).unwrap();
        assert_eq!(plan.segment_write_len, Some(5));
        assert_eq!(&plan.segment_write[..5], &[0x40, 0x00, 0x30, 0x00, 0x02]);
        assert_eq!(plan.offset_write_len, 5);
        assert_eq!(&plan.offset_write[..5], &[0x40, 0x00, 0x50, 0x00, 0x40]);
        assert_eq!(plan.read_len, 4);
        assert_eq!(&plan.read[..4], &[0x10, 0x00, 0x50, 0x0f]);

        let base = AuxEdidReadChunkPlan::new(0, 0, 16).unwrap();
        assert_eq!(base.segment_write_len, None);
        assert_eq!(
            AuxEdidReadChunkPlan::new(0, 0, 0),
            Err(GmaError::InvalidConfig)
        );
    }

    #[test]
    fn aux_data_registers_pack_big_endian() {
        let regs = pack_aux_data(&[0x90, 0x02, 0x02, 0x05, 0xaa]).unwrap();
        assert_eq!(regs[0], 0x9002_0205);
        assert_eq!(regs[1], 0xaa00_0000);
        let mut bytes = [0u8; AUX_MAX_MESSAGE_LEN];
        unpack_aux_data(regs, 5, &mut bytes).unwrap();
        assert_eq!(&bytes[..5], &[0x90, 0x02, 0x02, 0x05, 0xaa]);
    }

    #[test]
    fn aux_ctl_rejects_invalid_message_sizes() {
        assert_eq!(aux_ctl_message_size(0), Err(GmaError::InvalidConfig));
        assert_eq!(aux_ctl_message_size(21), Err(GmaError::InvalidConfig));
    }

    #[test]
    fn aux_reply_status_decodes_ack_defer_and_nak() {
        assert_eq!(AuxReplyStatus::decode(0x00), AuxReplyStatus::Ack);
        assert_eq!(AuxReplyStatus::decode(0x20), AuxReplyStatus::Defer);
        assert_eq!(
            AuxReplyStatus::decode(0x10),
            AuxReplyStatus::NakOrUnknown(0x10)
        );
    }

    #[test]
    fn parses_receiver_caps() {
        let mut caps = [0u8; 15];
        caps[0] = 0x12;
        caps[1] = 0x0a;
        caps[2] = 0x80 | 0x40 | 4;
        caps[3] = 0x40;
        caps[14] = 7;
        let parsed = ReceiverCaps::parse(&caps).unwrap();
        assert_eq!(parsed.dpcd_revision, 0x12);
        assert_eq!(parsed.max_link_rate, DpLinkRate::Hbr);
        assert_eq!(parsed.max_lane_count, 4);
        assert!(parsed.tps3_supported);
        assert!(parsed.enhanced_framing);
        assert!(parsed.no_aux_handshake);
        assert_eq!(parsed.aux_rd_interval, 7);
    }

    #[test]
    fn train_set_marks_the_maximum_drive_levels() {
        let set = TrainSet {
            voltage_swing: VoltageSwing::Level2,
            pre_emphasis: PreEmphasis::Level1,
        };
        assert_eq!(set.encode(VoltageSwing::Level3, PreEmphasis::Level3), 0x0a);
        assert_eq!(set.encode(VoltageSwing::Level2, PreEmphasis::Level1), 0x2e);
    }

    #[test]
    fn parses_link_status_for_active_lanes() {
        let status = LinkStatus::parse(&[0x77, 0x77, 0x01, 0, 0x94, 0xe4]).unwrap();
        assert!(status.clock_recovery_done(1));
        assert!(status.clock_recovery_done(2));
        assert!(status.clock_recovery_done(4));
        assert!(status.channel_eq_done(1));
        assert!(status.channel_eq_done(2));
        assert!(status.channel_eq_done(4));
        assert_eq!(
            status.requested_train_set(0),
            TrainSet {
                voltage_swing: VoltageSwing::Level0,
                pre_emphasis: PreEmphasis::Level1,
            }
        );
        assert_eq!(
            status.requested_train_set(3),
            TrainSet {
                voltage_swing: VoltageSwing::Level2,
                pre_emphasis: PreEmphasis::Level3,
            }
        );

        let not_aligned = LinkStatus::parse(&[0x77, 0x77, 0x00, 0, 0, 0]).unwrap();
        assert!(not_aligned.clock_recovery_done(4));
        assert!(!not_aligned.channel_eq_done(4));
    }

    #[test]
    fn gmch_aux_rejects_unsupported_ports() {
        assert_eq!(
            AuxRegs::gmch_for_port(Port::DpD),
            Err(GmaError::UnsupportedPort)
        );
    }

    #[test]
    fn unknown_dpcd_link_rates_are_normalised_like_libgfxinit() {
        // 0x14 is HBR2; codes above it collapse to HBR2, everything else to RBR.
        assert_eq!(DpLinkRate::decode(0x14), DpLinkRate::Hbr2);
        assert_eq!(DpLinkRate::decode(0x15), DpLinkRate::Hbr2);
        assert_eq!(DpLinkRate::decode(0x20), DpLinkRate::Hbr2);
        assert_eq!(DpLinkRate::decode(0x00), DpLinkRate::Rbr);
        assert_eq!(DpLinkRate::decode(0x0f), DpLinkRate::Rbr);
        assert_eq!(DpLinkRate::decode(0x06), DpLinkRate::Rbr);
        assert_eq!(DpLinkRate::decode(0x0a), DpLinkRate::Hbr);
    }

    #[test]
    fn pch_aux_rejects_unsupported_ports() {
        assert_eq!(
            AuxRegs::pch_for_port(Port::DpA),
            Err(GmaError::UnsupportedPort)
        );
    }

    #[test]
    fn ddi_aux_rejects_unsupported_ports() {
        assert_eq!(
            AuxRegs::ddi_for_port(Port::HdmiA),
            Err(GmaError::UnsupportedPort)
        );
    }

    #[test]
    fn i2c_reply_status_decodes_ack_defer_and_nak() {
        assert_eq!(AuxI2cReplyStatus::decode(0x00), AuxI2cReplyStatus::Ack);
        assert_eq!(AuxI2cReplyStatus::decode(0x80), AuxI2cReplyStatus::Defer);
        assert_eq!(
            AuxI2cReplyStatus::decode(0x40),
            AuxI2cReplyStatus::NakOrUnknown(0x40)
        );
        // Native AUX bits [5:4] stay independent of I2C bits [7:6].
        assert_eq!(AuxReplyStatus::decode(0x80), AuxReplyStatus::Ack);
    }

    #[test]
    fn edid_over_aux_handles_i2c_defer_wr_status_and_partial_chunks() {
        use alloc::collections::VecDeque;
        use alloc::vec::Vec;

        struct MockTransport {
            replies: VecDeque<Vec<u8>>,
            requests: Vec<Vec<u8>>,
            delays: usize,
        }
        impl RawAuxTransport for MockTransport {
            fn raw_request(
                &mut self,
                request: &[u8],
                response: &mut [u8; AUX_MAX_MESSAGE_LEN],
            ) -> Result<usize, GmaError> {
                self.requests.push(request.to_vec());
                let reply = self.replies.pop_front().ok_or(GmaError::HardwareError)?;
                response[..reply.len()].copy_from_slice(&reply);
                Ok(reply.len())
            }
            fn delay_us(&mut self, _us: u32) {
                self.delays += 1;
            }
        }

        let mut expected = [0u8; EDID_BLOCK_LEN];
        for (i, b) in expected.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut replies = VecDeque::new();
        // 1. Offset write START: AUX_DEFER then I2C_DEFER then ACK.
        replies.push_back(alloc::vec![0x20]);
        replies.push_back(alloc::vec![0x80]);
        replies.push_back(alloc::vec![0x00]);
        // 2. Offset write payload: I2C_DEFER -> WR_STATUS_REQ -> ACK.
        replies.push_back(alloc::vec![0x80]);
        replies.push_back(alloc::vec![0x00]);
        // 3. Offset write STOP: ACK.
        replies.push_back(alloc::vec![0x00]);
        // 4. Read START: ACK.
        replies.push_back(alloc::vec![0x00]);
        // 5. Read 128 bytes in 4-byte partial chunks (with I2C_DEFER on the first chunk).
        replies.push_back(alloc::vec![0x80]);
        for chunk in expected.chunks(4) {
            let mut r = alloc::vec![0x00];
            r.extend_from_slice(chunk);
            replies.push_back(r);
        }
        // 6. Read STOP: ACK.
        replies.push_back(alloc::vec![0x00]);

        let mut transport = MockTransport {
            replies,
            requests: Vec::new(),
            delays: 0,
        };
        let mut block = [0u8; EDID_BLOCK_LEN];
        read_edid_block_over_aux(&mut transport, AUX_DDC_EDID_ADDRESS, 0, &mut block).unwrap();
        assert_eq!(block, expected);
        // Verify START, data write, WR_STATUS_REQ poll, STOP, read START, and final read STOP.
        assert_eq!(transport.requests[0], [0x40, 0x00, 0x50]);
        assert_eq!(transport.requests[3], [0x40, 0x00, 0x50, 0x00, 0x00]);
        assert_eq!(transport.requests[4], [0x60, 0x00, 0x50]);
        assert_eq!(transport.requests[5], [0x00, 0x00, 0x50]);
        assert_eq!(transport.requests[6], [0x50, 0x00, 0x50]);
        // First read asks for 16 bytes; after 4-byte short reply, subsequent reads ask for 4.
        assert_eq!(transport.requests[7], [0x50, 0x00, 0x50, 0x0f]);
        assert_eq!(transport.requests[9], [0x50, 0x00, 0x50, 0x03]);
        assert_eq!(transport.requests.last().unwrap(), &[0x10, 0x00, 0x50]);
        assert_eq!(transport.delays, 4);
    }

    #[test]
    fn edid_over_aux_rejects_i2c_nak() {
        struct NakTransport;
        impl RawAuxTransport for NakTransport {
            fn raw_request(
                &mut self,
                _request: &[u8],
                response: &mut [u8; AUX_MAX_MESSAGE_LEN],
            ) -> Result<usize, GmaError> {
                response[0] = AUX_I2C_REPLY_NAK;
                Ok(1)
            }
            fn delay_us(&mut self, _us: u32) {}
        }
        let mut block = [0u8; EDID_BLOCK_LEN];
        assert_eq!(
            read_edid_block_over_aux(&mut NakTransport, AUX_DDC_EDID_ADDRESS, 0, &mut block),
            Err(GmaError::HardwareError)
        );
    }
}
