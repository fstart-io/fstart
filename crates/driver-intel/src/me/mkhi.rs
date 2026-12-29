// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::heci::{self, MmioTransport};
use embedded_hal::delay::DelayNs;
use fstart_core::services::ServiceError;
use zerocopy::{
    FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned, byteorder::little_endian::U32,
};

pub const CLIENT_MKHI: u8 = 7;
pub const CLIENT_ICC: u8 = 8;

pub const GROUP_FWCAPS: u8 = 0x03;
pub const GROUP_HMRFPO: u8 = 0x05;
pub const GROUP_GEN: u8 = 0xff;

pub const CMD_GET_FW_VERSION: u8 = 0x02;
pub const CMD_FWCAPS_SET_RULE: u8 = 0x03;
pub const CMD_HMRFPO_LOCK: u8 = 0x02;
pub const CMD_HMRFPO_LOCK_NOACK: u8 = 0x05;
pub const CMD_END_OF_POST: u8 = 0x0c;
pub const CMD_END_OF_POST_NOACK: u8 = 0x1a;

pub const RESPONSE_BIT: u8 = 0x80;

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct MkhiHeader {
    pub group: u8,
    pub opcode: u8,
    pub reserved: u8,
    pub result: u8,
}

#[repr(C)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned,
)]
pub struct MkhiU32Message {
    pub header: MkhiHeader,
    pub data: U32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Transport(heci::Error),
    ResponseSize { expected: usize, actual: usize },
    ResponseHeader,
    FirmwareResult(u8),
    InvalidEopAction(u32),
}

impl From<heci::Error> for Error {
    fn from(e: heci::Error) -> Self {
        Self::Transport(e)
    }
}

impl From<Error> for ServiceError {
    fn from(e: Error) -> Self {
        match e {
            Error::Transport(t) => Self::from(t),
            Error::ResponseSize { .. } | Error::ResponseHeader => Self::IoError,
            Error::FirmwareResult(_) | Error::InvalidEopAction(_) => Self::HardwareError,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EopReply {
    Continue,
    Action1,
}

impl MkhiHeader {
    #[must_use]
    pub const fn request(group: u8, command: u8) -> Self {
        Self {
            group,
            opcode: command,
            reserved: 0,
            result: 0,
        }
    }

    pub fn validate_response(bytes: &[u8], group: u8, command: u8) -> Result<&[u8], Error> {
        let (header, rest) = Self::ref_from_prefix(bytes).map_err(|_| Error::ResponseHeader)?;
        if header.group != group
            || header.opcode != (command | RESPONSE_BIT)
            || header.reserved != 0
        {
            return Err(Error::ResponseHeader);
        }
        if header.result != 0 {
            return Err(Error::FirmwareResult(header.result));
        }
        Ok(rest)
    }
}

impl EopReply {
    pub fn parse_response(response: &[u8]) -> Result<Self, Error> {
        let msg = MkhiU32Message::ref_from_bytes(response).map_err(|_| Error::ResponseSize {
            expected: core::mem::size_of::<MkhiU32Message>(),
            actual: response.len(),
        })?;
        MkhiHeader::validate_response(msg.header.as_bytes(), GROUP_GEN, CMD_END_OF_POST)?;
        match msg.data.get() {
            0 => Ok(Self::Continue),
            1 => Ok(Self::Action1),
            action => Err(Error::InvalidEopAction(action)),
        }
    }
}

pub fn exchange_exact(
    transport: &mut MmioTransport,
    group: u8,
    command: u8,
    payload: &[u8],
    response_payload: &mut [u8],
    delay: &mut impl DelayNs,
) -> Result<(), Error> {
    let header = MkhiHeader::request(group, command);
    let header_len = core::mem::size_of::<MkhiHeader>();
    let req_len = header_len
        .checked_add(payload.len())
        .ok_or(Error::Transport(heci::Error::InvalidInput))?;
    let expected = header_len
        .checked_add(response_payload.len())
        .ok_or(Error::Transport(heci::Error::InvalidInput))?;
    let mut req_buf = [0u8; 64];
    let mut raw = [0u8; 64];
    if req_len > req_buf.len() || expected > raw.len() {
        return Err(Error::Transport(heci::Error::InvalidInput));
    }
    req_buf[..header_len].copy_from_slice(header.as_bytes());
    req_buf[header_len..req_len].copy_from_slice(payload);
    let count = transport.send_receive(
        &req_buf[..req_len],
        &mut raw[..expected],
        0,
        CLIENT_MKHI,
        delay,
    )?;
    if count != expected {
        return Err(Error::ResponseSize {
            expected,
            actual: count,
        });
    }
    let rest = MkhiHeader::validate_response(&raw[..count], group, command)?;
    response_payload.copy_from_slice(rest);
    Ok(())
}

pub fn send_eop(
    transport: &mut MmioTransport,
    delay: &mut impl DelayNs,
) -> Result<EopReply, Error> {
    let request = MkhiHeader::request(GROUP_GEN, CMD_END_OF_POST);
    let mut response = [0u8; core::mem::size_of::<MkhiU32Message>()];
    let count = transport.send_receive(request.as_bytes(), &mut response, 0, CLIENT_MKHI, delay)?;
    EopReply::parse_response(&response[..count])
}
