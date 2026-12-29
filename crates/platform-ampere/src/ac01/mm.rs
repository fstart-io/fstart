// SPDX-License-Identifier: BSD-2-Clause-Patent
// Copyright (c) 2020 - 2023, Ampere Computing LLC. All rights reserved.

//! Requests to the services of TF-A's management mode (MM). From
//! edk2-platforms AmpereAltraPkg `MmCommunicationLib`, `FlashLib` and
//! `NVParamLib`.

use super::memory::MM_BUFFER;
use aarch64_cpu::asm::barrier;
use core::marker::PhantomData;
use core::mem::MaybeUninit;
use smccc::error::success_or_error_64;
use uguid::Guid;
use zerocopy::little_endian::U64;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

/// `EFI_MM_COMMUNICATE` of the SMC calling convention, 64 bit.
const MM_COMMUNICATE: u32 = 0xc400_0041;

/// `EFI_MM_COMMUNICATE_HEADER`, then what the services here put behind it.
#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct Message {
    service: [u8; 16],
    /// Bytes of `data` that count.
    length: U64,
    data: Data,
}

#[repr(C)]
#[derive(FromBytes, IntoBytes, Immutable, KnownLayout, Unaligned)]
struct Data {
    /// The function in a request, the status in a reply.
    code: U64,
    body: [u8; BODY_SIZE],
}

const BODY_SIZE: usize = 4 * size_of::<U64>();

const _: () = assert!(size_of::<Message>() as u64 <= MM_BUFFER.size);

/// What a service is asked: the words behind the function's number.
///
/// # Safety
///
/// `FUNCTION` accesses no memory but that of the [`Source`]s and
/// [`Destination`]s in the request, only reads that of the former, and is done
/// with it when the call returns.
pub unsafe trait Request: IntoBytes + Immutable {
    const SERVICE: Guid;
    const FUNCTION: u64;
    /// What the service answers behind its status.
    type Reply: FromBytes;
}

/// Memory a service reads, as the services expect it: length, then address.
#[repr(C)]
#[derive(IntoBytes, Immutable, Unaligned)]
pub struct Source<'a> {
    length: U64,
    address: U64,
    memory: PhantomData<&'a [u8]>,
}

impl<'a> Source<'a> {
    pub fn new(memory: &'a [u8]) -> Self {
        Self {
            length: U64::new(memory.len() as u64),
            address: U64::new(memory.as_ptr().expose_provenance() as u64),
            memory: PhantomData,
        }
    }
}

/// Memory a service writes, laid out like [`Source`].
#[repr(C)]
#[derive(IntoBytes, Immutable, Unaligned)]
pub struct Destination<'a> {
    length: U64,
    address: U64,
    memory: PhantomData<&'a mut [u8]>,
}

impl<'a> Destination<'a> {
    pub fn new(memory: &'a mut [u8]) -> Self {
        Self {
            length: U64::new(memory.len() as u64),
            address: U64::new(memory.as_mut_ptr().expose_provenance() as u64),
            memory: PhantomData,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ufmt::derive::uDebug)]
pub enum Error {
    /// The secure monitor refused the call, with its status.
    Monitor(i64),
    /// The service has no value under this name.
    NotSet,
    NoPermission,
    Failed,
    /// A status EDK2 has no name for.
    Status(u64),
    /// The reply is too short, with its length.
    Reply(u64),
}

impl From<i64> for Error {
    fn from(status: i64) -> Self {
        Self::Monitor(status)
    }
}

/// `MM_NVPARAM_RES_*`. `MM_SPINOR_RES_*` has the first and the last of them.
fn check_status(status: u64) -> Result<(), Error> {
    match status {
        0xaabb_cc00 => Ok(()),
        0xaabb_cc01 => Err(Error::NotSet),
        0xaabb_cc02 => Err(Error::NoPermission),
        0xaabb_ccff => Err(Error::Failed),
        status => Err(Error::Status(status)),
    }
}

/// The way to the services, which answer in the buffer they are asked in.
pub struct Mm {
    buffer: &'static mut MaybeUninit<Message>,
}

impl Mm {
    /// # Safety
    ///
    /// [`MM_BUFFER`], and all memory requests will point to, is mapped at its
    /// physical address. From now on nothing else uses the buffer.
    pub unsafe fn new() -> Self {
        let buffer = core::ptr::with_exposed_provenance_mut(MM_BUFFER.base as usize);
        Self {
            // SAFETY: the buffer is mapped, ours and large enough, and a message
            // needs no alignment.
            buffer: unsafe { &mut *buffer },
        }
    }

    pub fn call<R: Request>(&mut self, request: R) -> Result<R::Reply, Error> {
        const {
            assert!(size_of::<R>() <= BODY_SIZE);
            assert!(size_of::<R::Reply>() <= BODY_SIZE);
        }
        let mut body = [0; BODY_SIZE];
        body[..size_of::<R>()].copy_from_slice(request.as_bytes());
        let message = self.buffer.write(Message {
            service: R::SERVICE.to_bytes(),
            length: U64::new(size_of::<Data>() as u64),
            data: Data {
                code: U64::new(R::FUNCTION),
                body,
            },
        });

        let mut arguments = [0; 17];
        // x1 is a cookie, x2 the address of the buffer.
        arguments[1] = core::ptr::from_mut(message).expose_provenance() as u64;
        barrier::dsb(barrier::SY);
        let [status, ..] = smccc::smc64(MM_COMMUNICATE, arguments);
        barrier::dsb(barrier::SY);
        success_or_error_64::<Error>(status)?;

        let Message { length, data, .. } = message;
        let length = length.get();
        // Without a status, `code` is still the function.
        let body = length
            .checked_sub(size_of_val(&data.code) as u64)
            .ok_or(Error::Reply(length))?;
        check_status(data.code.get())?;
        if body < size_of::<R::Reply>() as u64 {
            return Err(Error::Reply(length));
        }
        R::Reply::read_from_prefix(&data.body)
            .map(|(reply, _)| reply)
            .map_err(|_| Error::Reply(length))
    }
}
