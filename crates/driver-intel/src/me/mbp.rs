// SPDX-License-Identifier: MIT OR Apache-2.0

use fstart_core::services::ServiceError;
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, Immutable, KnownLayout, Unaligned)]
pub struct MbpHeader {
    pub dwords: u8,
    pub entries: u8,
    pub reserved: [u8; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromBytes, Immutable, KnownLayout, Unaligned)]
pub struct MbpItemHeader {
    pub app_id: u8,
    pub item_id: u8,
    pub length_dwords: u8,
    pub reserved: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMatch {
    Exact,
    Prefix,
}

pub fn drain_raw_stream(
    available: u8,
    matching: StreamMatch,
    mut read: impl FnMut() -> Option<u32>,
    mut on_item: impl FnMut(MbpItemHeader, &[u32]),
) -> Result<(), ServiceError> {
    if available == 0 {
        return Err(ServiceError::HardwareError);
    }
    let header_word = read().ok_or(ServiceError::HardwareError)?;
    let header = MbpHeader::read_from_bytes(&header_word.to_le_bytes())
        .map_err(|_| ServiceError::HardwareError)?;
    let size = header.dwords;
    let count_ok = match matching {
        StreamMatch::Exact => size == available,
        StreamMatch::Prefix => size > 0 && size <= available,
    };
    if !count_ok || header.entries > size / 2 {
        return Err(ServiceError::HardwareError);
    }
    let mut remaining = size.checked_sub(1).ok_or(ServiceError::HardwareError)?;
    for _ in 0..header.entries {
        if remaining == 0 {
            return Err(ServiceError::HardwareError);
        }
        let item_word = read().ok_or(ServiceError::HardwareError)?;
        let item = MbpItemHeader::read_from_bytes(&item_word.to_le_bytes())
            .map_err(|_| ServiceError::HardwareError)?;
        let length = item.length_dwords;
        if length == 0 || length > remaining {
            return Err(ServiceError::HardwareError);
        }
        remaining -= length;
        let payload_words = usize::from(length - 1);
        let mut head = [0u32; 4];
        let mut captured = 0usize;
        for index in 0..payload_words {
            let word = read().ok_or(ServiceError::HardwareError)?;
            if index < head.len() {
                head[index] = word;
                captured = index + 1;
            }
        }
        on_item(item, &head[..captured]);
    }
    if remaining != 0 {
        return Err(ServiceError::HardwareError);
    }
    Ok(())
}
