//! x86 port I/O primitives and tock-register wrappers.

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub use x86::io;

/// # Safety
/// `port` must be a valid I/O port address for the target device.
#[inline(always)]
pub unsafe fn inb(port: u16) -> u8 {
    unsafe { x86::io::inb(port) }
}

/// # Safety
/// `port` must be a valid I/O port address for the target device.
#[inline(always)]
pub unsafe fn outb(port: u16, val: u8) {
    unsafe { x86::io::outb(port, val) }
}

/// # Safety
/// `port` must be a valid I/O port address for the target device.
#[inline(always)]
pub unsafe fn inw(port: u16) -> u16 {
    unsafe { x86::io::inw(port) }
}

/// # Safety
/// `port` must be a valid I/O port address for the target device.
#[inline(always)]
pub unsafe fn outw(port: u16, val: u16) {
    unsafe { x86::io::outw(port, val) }
}

/// # Safety
/// `port` must be a valid I/O port address for the target device.
#[inline(always)]
pub unsafe fn inl(port: u16) -> u32 {
    unsafe { x86::io::inl(port) }
}

/// # Safety
/// `port` must be a valid I/O port address for the target device.
#[inline(always)]
pub unsafe fn outl(port: u16, val: u32) {
    unsafe { x86::io::outl(port, val) }
}

/// I/O delay via dummy write to POST port `0x80`.
///
/// # Safety
/// Only valid on x86 systems where port 0x80 is the POST code port.
#[inline(always)]
pub unsafe fn io_delay() {
    // SAFETY: port 0x80 write is a standard x86 I/O delay mechanism.
    unsafe { outb(0x80, 0) };
}

use core::marker::PhantomData;

use tock_registers::interfaces::{Readable, Writeable};
use tock_registers::{RegisterLongName, UIntLike};

pub trait PioValue: UIntLike {
    /// # Safety
    /// `port` must be valid for this register width.
    unsafe fn port_read(port: u16) -> Self;

    /// # Safety
    /// `port` must be valid for this register width.
    unsafe fn port_write(port: u16, value: Self);
}

impl PioValue for u8 {
    #[inline(always)]
    unsafe fn port_read(port: u16) -> Self {
        // SAFETY: caller upholds port validity.
        unsafe { inb(port) }
    }

    #[inline(always)]
    unsafe fn port_write(port: u16, value: Self) {
        // SAFETY: caller upholds port validity.
        unsafe { outb(port, value) };
    }
}

impl PioValue for u16 {
    #[inline(always)]
    unsafe fn port_read(port: u16) -> Self {
        // SAFETY: caller upholds port validity.
        unsafe { inw(port) }
    }

    #[inline(always)]
    unsafe fn port_write(port: u16, value: Self) {
        // SAFETY: caller upholds port validity.
        unsafe { outw(port, value) };
    }
}

impl PioValue for u32 {
    #[inline(always)]
    unsafe fn port_read(port: u16) -> Self {
        // SAFETY: caller upholds port validity.
        unsafe { inl(port) }
    }

    #[inline(always)]
    unsafe fn port_write(port: u16, value: Self) {
        // SAFETY: caller upholds port validity.
        unsafe { outl(port, value) };
    }
}

#[derive(Clone, Copy)]
pub struct PioRegister<T: PioValue, R: RegisterLongName = ()> {
    port: u16,
    _reg: PhantomData<(T, R)>,
}

impl<T: PioValue, R: RegisterLongName> PioRegister<T, R> {
    pub const fn new(port: u16) -> Self {
        Self {
            port,
            _reg: PhantomData,
        }
    }

    pub const fn port(&self) -> u16 {
        self.port
    }
}

impl<T: PioValue, R: RegisterLongName> Readable for PioRegister<T, R> {
    type T = T;
    type R = R;

    #[inline(always)]
    fn get(&self) -> T {
        // SAFETY: `PioRegister` is only constructed by drivers for valid ports.
        unsafe { T::port_read(self.port) }
    }
}

impl<T: PioValue, R: RegisterLongName> Writeable for PioRegister<T, R> {
    type T = T;
    type R = R;

    #[inline(always)]
    fn set(&self, value: T) {
        // SAFETY: `PioRegister` is only constructed by drivers for valid ports.
        unsafe { T::port_write(self.port, value) };
    }
}

/// 8-bit indexed register behind an index/data port pair.
/// Caller owns configuration-mode entry, serialization, and bank/LDN selection.
pub type IndexedPioRegister<R = ()> = crate::indexed::Indexed<PioRegister<u8>, PioRegister<u8>, R>;

impl<R: RegisterLongName> IndexedPioRegister<R> {
    pub const fn ports(index: u16, data: u16, register: u8) -> Self {
        Self::new(PioRegister::new(index), PioRegister::new(data), register)
    }
}

#[macro_export]
macro_rules! pio_register_structs {
    (
        $(#[$meta:meta])*
        $vis:vis $name:ident {
            $(($offset:expr => $field_vis:vis $field:ident : $reg_ty:ty)),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy)]
        $vis struct $name {
            base: u16,
        }

        impl $name {
            pub const fn new(base: u16) -> Self {
                Self { base }
            }

            pub const fn base(&self) -> u16 {
                self.base
            }

            $(
                #[inline(always)]
                $field_vis fn $field(&self) -> $reg_ty {
                    <$reg_ty>::new(self.base + $offset)
                }
            )+
        }
    };
}
