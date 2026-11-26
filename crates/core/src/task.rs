// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cooperative single-core `async` for `no_std` firmware.
//!
//! No interrupts, waker queues, heap or task macros: [`block_on`] polls one
//! future in a loop with [`Waker::noop`], [`join`] polls two in turn. It
//! overlaps the long hardware waits of ramstage (IPMI KCS, SMU DXIO and MPIO
//! training) on the BSP.
//!
//! ```ignore
//! let (stage, fru) = task::block_on(task::join(
//!     stage.train_dxio_async(&lanes),
//!     bmc::read_fru(clock),
//! ));
//! ```
//!
//! # Rules
//!
//! - **One implementation.** Code that waits on hardware is written once, as
//!   a future. A caller with nothing to overlap wraps it in [`block_on`] at
//!   its call site. A function has a blocking twin (`foo` beside
//!   `foo_async`) only where production code calls both; without a twin it
//!   has no `_async` suffix.
//! - **A future does not wait by blocking.** It waits with [`delay_us`] or
//!   [`delay_ms`] and awaits the future of what it calls, not the blocking
//!   twin: [`block_on`] inside a future that [`block_on`] is polling stalls
//!   every sibling for as long as it runs. Host tests panic on it (the
//!   `testing` feature).
//! - **Timeouts count the siblings.** A task's siblings run between its
//!   polls, on the same clock as its timeouts: the longest stretch a task
//!   runs without yielding is added to every wait of the tasks joined with
//!   it. Keep those stretches short, and leave a joined task's timeouts
//!   that margin.
//! - **SMM shares through `poll_fn`.** An `async fn` carries a panic for a
//!   poll after it completed, which an SMM image must not link
//!   (`fstart_smm_panic_is_possible`). A driver whose blocking twin runs in
//!   SMM is a [`poll_fn`] state machine instead, the way
//!   `fstart_driver_ipmi::kcs` is one: an enum of its waits, and one
//!   function that takes it from wait to wait with [`core::task::ready!`]
//!   and `?`.

use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use crate::services::Timer;

/// Drive `future` to completion on the current core by polling it in a
/// spin loop: what a caller with nothing to overlap does.
///
/// Not inside a future (the module's rules); host tests panic on that.
pub fn block_on<F: Future>(future: F) -> F::Output {
    #[cfg(any(test, feature = "testing"))]
    let _running = nesting::enter();
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        core::hint::spin_loop();
    }
}

/// [`block_on`] inside a future [`block_on`] is polling, caught in host
/// tests: per thread, so that tests run in parallel. Firmware has no such
/// check: its SMM images link no panic, and its APs and SMIs would need a
/// count per CPU.
#[cfg(any(test, feature = "testing"))]
mod nesting {
    extern crate std;
    use core::cell::Cell;

    std::thread_local! {
        static RUNNING: Cell<bool> = const { Cell::new(false) };
    }

    pub struct Running;

    pub fn enter() -> Running {
        let nested = RUNNING.with(|running| running.replace(true));
        assert!(
            !nested,
            "block_on inside a future block_on is polling: await the future instead"
        );
        Running
    }

    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.with(|running| running.set(false));
        }
    }
}

/// Yield once so the sibling future of a [`join`] can advance.
pub async fn yield_now() {
    let mut yielded = false;
    poll_fn(|_| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            Poll::Pending
        }
    })
    .await
}

/// Cooperatively wait for at least `us` microseconds on `timer`, yielding
/// between checks so sibling tasks can run during the delay.
pub async fn delay_us(timer: &(impl Timer + ?Sized), us: u64) {
    if us == 0 {
        return;
    }
    let start = timer.timestamp_us();
    while timer.timestamp_us().wrapping_sub(start) < us {
        yield_now().await;
    }
}

/// Cooperatively wait for at least `ms` milliseconds on `timer`.
pub async fn delay_ms(timer: &(impl Timer + ?Sized), ms: u64) {
    delay_us(timer, ms.saturating_mul(1000)).await;
}

/// Poll two futures concurrently until both complete, returning their outputs.
pub async fn join<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let mut a = pin!(a);
    let mut b = pin!(b);
    let mut a_out = None;
    let mut b_out = None;
    poll_fn(|cx| {
        if a_out.is_none()
            && let Poll::Ready(v) = a.as_mut().poll(cx)
        {
            a_out = Some(v);
        }
        if b_out.is_none()
            && let Poll::Ready(v) = b.as_mut().poll(cx)
        {
            b_out = Some(v);
        }
        if a_out.is_some() && b_out.is_some() {
            match (a_out.take(), b_out.take()) {
                (Some(av), Some(bv)) => Poll::Ready((av, bv)),
                _ => Poll::Pending,
            }
        } else {
            Poll::Pending
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::services::ManualTimer;
    use core::cell::Cell;

    #[test]
    fn block_on_drives_yield_and_delay() {
        let timer = ManualTimer::ticking();
        let val = block_on(async {
            yield_now().await;
            delay_us(&timer, 5).await;
            42u32
        });
        assert_eq!(val, 42);
        assert!(timer.now() >= 5);
    }

    #[test]
    fn join_interleaves_two_tasks() {
        let trace = Cell::new(0u32);
        let push = |digit: u32| trace.set(trace.get() * 10 + digit);
        let (a, b) = block_on(join(
            async {
                push(1);
                yield_now().await;
                push(3);
                "a"
            },
            async {
                push(2);
                yield_now().await;
                push(4);
                "b"
            },
        ));
        assert_eq!((a, b), ("a", "b"));
        assert_eq!(trace.get(), 1234);
    }

    /// Two delays that overlap take the longer one, not their sum.
    #[test]
    fn join_overlaps_delays() {
        let timer = ManualTimer::ticking();
        block_on(join(delay_us(&timer, 30), delay_us(&timer, 40)));
        assert!((40..70).contains(&timer.now()), "{} us", timer.now());
    }

    #[test]
    #[should_panic(expected = "block_on inside a future")]
    fn block_on_inside_a_future_is_caught() {
        block_on(async { block_on(yield_now()) });
    }

    /// The check is of nesting, not of use: one `block_on` after another,
    /// and after one that panicked, is fine.
    #[test]
    fn block_on_after_block_on_is_not_nested() {
        block_on(yield_now());
        block_on(yield_now());
        assert!(std::panic::catch_unwind(|| block_on(async { block_on(yield_now()) })).is_err());
        block_on(yield_now());
    }
}
