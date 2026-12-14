//! Native EINJ dispatcher. Called only by the shared SMM dispatch owner.
//! The shared request is copied once and validated before any PSP command.

use crate::sp3::einj::*;
use core::cell::UnsafeCell;
use fstart_core::services::timer::Timer;
use fstart_driver_amd::psp::{
    command::Command,
    mailbox::{C2pTransport, Mailbox, PspError},
    ras::{Control, CorrectableMemory, MemoryTarget},
};
use fstart_driver_amd::smn::Smn;
use fstart_pci::ConfigRegionAccess;
use zerocopy::IntoBytes;

/// The target socket and its NBIO address-match registers (control, low,
/// high) before an injection changed them.
type SavedNbio = (u8, [u32; 3]);

/// Injections a boot may attempt.
const MAX_ATTEMPTS: u8 = 4;

#[derive(Clone, Copy)]
enum State {
    /// Not supported, or the targets did not validate.
    Disabled,
    /// A PSP command failed: no other is sent.
    Failed,
    /// Waiting for BEGIN.
    Idle { attempts: u8 },
    /// Between BEGIN and END: at most one injection, with what it changed.
    Open {
        attempts: u8,
        saved_nbio: Option<SavedNbio>,
    },
}
struct Shared(UnsafeCell<State>);
// SAFETY: only the shared SMM dispatcher owner accesses STATE, never APs.
unsafe impl Sync for Shared {}
static STATE: Shared = Shared(UnsafeCell::new(State::Disabled));

// Keep this crate-local: exporting a static address across crate boundaries
// introduces a forbidden GOT relocation into the standalone SMM image.
#[inline(never)]
fn state() -> *mut State {
    STATE.0.get()
}

fn write(offset: u64, value: u64) {
    // SAFETY: fixed, reserved communication page; no OS-supplied pointer.
    unsafe { fstart_core::mmio::write64((BASE + offset) as *mut u64, value) }
}

pub(super) fn status(error: PspError) -> u64 {
    match error {
        PspError::Status { status, .. } => u64::from(status),
        PspError::Timeout(_) => 0x1_0000,
        PspError::Recovery => 0x2_0000,
        PspError::Unsupported { .. } => 0x3_0000,
        PspError::Unavailable
        | PspError::Size { .. }
        | PspError::Poisoned
        | PspError::Finished
        | PspError::Placement
        | PspError::Busy => 0x4_0000,
    }
}

/// Through the C2P page registered with SmmInfo, never the SMM stack or
/// shared ACPI buffer, and only while it is the handler's
/// ([`crate::smm::psp::send`]): after a command whose completion is
/// uncertain no command of any SMI uses it. No retry after any failure.
unsafe fn send<C: Command>(
    mailbox: &Mailbox<impl C2pTransport>,
    timer: &impl Timer,
    request: C,
) -> Result<(), PspError> {
    // SAFETY: the caller owns shared dispatch.
    unsafe { crate::smm::psp::send(mailbox, timer, request) }
}

/// Once, after successful SmmInfo and Rome endpoint validation.
/// `supported` includes board opt-in, generation and topology. Match the
/// donor ordering: enable the PSP first, then validate live map/ECC gates.
pub unsafe fn init(
    supported: bool,
    mailbox: &Mailbox<impl C2pTransport>,
    timer: &impl Timer,
    sockets: u8,
    targets: &[u64; 2],
    validate_target: impl FnOnce() -> bool,
) {
    write(SUPPORTED, 0);
    write(SOCKET_COUNT, u64::from(sockets));
    for (s, &address) in targets.iter().enumerate() {
        write(TARGETS + s as u64 * 8, address);
    }
    write(TRIGGER_POINTER, BASE + TRIGGER);
    write(BUSY, 0);
    write(STATUS, 1);
    write(LEGACY_TYPE, 0);
    for offset in (PARAMETERS..PARAMETERS + 40).step_by(8) {
        write(offset, 0);
    }
    for offset in (BACKEND_STATUS..BACKEND_STATUS + 32).step_by(8) {
        write(offset, u64::MAX);
    }
    if !supported {
        return;
    }
    // SAFETY: shared dispatch owner, registered page, first use.
    let result = unsafe { send(mailbox, timer, Control::ENABLE) };
    write(BACKEND_STATUS, result.map_or_else(status, |_| 0));
    // SAFETY: only this dispatcher accesses the state.
    let state = unsafe { &mut *state() };
    *state = if result.is_err() {
        State::Failed
    } else if validate_target() {
        State::Idle { attempts: 0 }
    } else {
        State::Disabled
    };
    if matches!(state, State::Idle { .. }) {
        write(SUPPORTED, MEMORY_CORRECTABLE.into());
        write(STATUS, 0);
    }
}

/// Close the operation and restore what its injection changed.
unsafe fn end(
    saved_nbio: Option<SavedNbio>,
    mailbox: &Mailbox<impl C2pTransport>,
    timer: &impl Timer,
    smns: &[Smn<impl ConfigRegionAccess>; 2],
) -> Result<(), PspError> {
    let result = unsafe { send(mailbox, timer, Control::END) };
    write(BACKEND_STATUS + 24, result.map_or_else(status, |_| 0));
    if result.is_ok()
        && let Some((socket, [control, low, high])) = saved_nbio
    {
        let Some(smn) = smns.get(usize::from(socket)) else {
            return Err(PspError::Status {
                command: 0x22,
                status: 2,
            });
        };
        // Restore the target socket, not the socket executing SMM.
        // Exact donor ordering; preserve this endpoint's OS index.
        smn.with_saved_index(|s| {
            s.write32(0x1d840, 0);
            s.write32(0x1d848, low);
            s.write32(0x1d84c, high);
            s.write32(0x1d840, control);
        });
    }
    result
}

pub unsafe fn dispatch(
    command: u8,
    mailbox: &Mailbox<impl C2pTransport>,
    timer: &impl Timer,
    target: impl Fn(u64) -> Option<MemoryTarget>,
    owned: &[u64; 2],
    smns: &[Smn<impl ConfigRegionAccess>; 2],
) {
    // SAFETY: only the shared SMM dispatcher owner accesses the state.
    let s = unsafe { &mut *state() };
    if matches!(s, State::Disabled | State::Failed) {
        write(STATUS, 1);
        return;
    }
    write(BUSY, 1);
    let result = match (command, *s) {
        (SW_BEGIN, State::Idle { attempts }) if attempts < MAX_ATTEMPTS => {
            // Clear stale parameters; every operation needs fresh type
            // and address input, including after an invalid request.
            for offset in (PARAMETERS..PARAMETERS + 40).step_by(8) {
                write(offset, 0);
            }
            // SAFETY: dispatch ownership and registered C2P page.
            let result = unsafe { send(mailbox, timer, Control::BEGIN) };
            write(BACKEND_STATUS + 8, result.map_or_else(status, |_| 0));
            if result.is_ok() {
                *s = State::Open {
                    attempts,
                    saved_nbio: None,
                };
            }
            result.map(|_| 0)
        }
        (
            SW_EXECUTE,
            State::Open {
                attempts,
                saved_nbio,
            },
        ) if attempts < MAX_ATTEMPTS => {
            let attempts = attempts + 1;
            *s = State::Open {
                attempts,
                saved_nbio,
            };
            // SAFETY: fixed, bounded 36-byte request. Copy once so later
            // OS changes cannot change the validated injection target.
            let mut p = Parameters::default();
            for (byte, address) in p.as_mut_bytes().iter_mut().zip(BASE + PARAMETERS..) {
                *byte = unsafe { fstart_core::mmio::read8(address as *const u8) };
            }
            let request = saved_nbio
                .is_none()
                .then(|| p.target(owned))
                .flatten()
                .and_then(|addr| target(addr).map(|t| (addr, t)))
                .and_then(|(addr, t)| smns.get(usize::from(t.socket)).map(|smn| (addr, t, smn)));
            match request {
                None => {
                    // Linux returns immediately on INVALID and does not
                    // execute END_OPERATION. Close the PSP operation here.
                    *s = State::Idle { attempts };
                    unsafe { end(saved_nbio, mailbox, timer, smns) }.map(|_| 2)
                }
                Some((address, target, smn)) => {
                    // Patch only the trigger's fixed GAS address, never
                    // a pointer obtained from untrusted shared memory.
                    write(TRIGGER + 24, address);
                    // The donor saves these before action 4 and restores
                    // them after action 3 (1d54 / 1f38). Do not leave the
                    // NBIO address-match state changed by an experiment.
                    let saved = smn.with_saved_index(|s| {
                        [s.read32(0x1d840), s.read32(0x1d848), s.read32(0x1d84c)]
                    });
                    *s = State::Open {
                        attempts,
                        saved_nbio: Some((target.socket, saved)),
                    };
                    // SAFETY: as above; no arbitrary address/type reaches PSP.
                    let result =
                        unsafe { send(mailbox, timer, CorrectableMemory::new(address, target)) };
                    write(BACKEND_STATUS + 16, result.map_or_else(status, |_| 0));
                    result.map(|_| 0)
                }
            }
        }
        (
            SW_END,
            State::Open {
                attempts,
                saved_nbio,
            },
        ) => {
            *s = State::Idle { attempts };
            unsafe { end(saved_nbio, mailbox, timer, smns) }.map(|_| 0)
        }
        _ => Ok(2),
    };
    let acpi_status = match result {
        Ok(status) => status,
        Err(error) => {
            // A completed PSP rejection can be closed and restored. A
            // timeout cannot: the PSP may still be using the C2P page.
            if let PspError::Status { .. } = error
                && let State::Open { saved_nbio, .. } = *s
            {
                let _ = unsafe { end(saved_nbio, mailbox, timer, smns) };
            }
            *s = State::Failed;
            1
        }
    };
    write(STATUS, acpi_status);
    write(BUSY, 0);
}
