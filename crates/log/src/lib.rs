//! `ufmt`-backed firmware logger; build-time cap via `FSTART_LOG_LEVEL`.

#![no_std]

#[cfg(feature = "memconsole")]
pub mod mem;
#[cfg(feature = "memconsole")]
use mem::write_bytes as write_to_ring;
#[cfg(not(feature = "memconsole"))]
#[inline]
fn write_to_ring(_: &[u8]) -> bool {
    false
}

// Re-export ufmt for code that uses `fstart_log::ufmt::uWrite` etc.
// Note: fstart_log macros use `::ufmt` paths because ufmt's own
// macros internally expand to `ufmt::` paths. This means any crate
// using fstart_log macros must also depend on `ufmt` directly.
#[doc(hidden)]
pub use ufmt;

use fstart_core::services::{Console, ServiceError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

impl Level {
    const fn tag(self) -> &'static str {
        match self {
            Self::Error => "[ERROR] ",
            Self::Warn => "[WARN ] ",
            Self::Info => "[INFO ] ",
            Self::Debug => "[DEBUG] ",
            Self::Trace => "[TRACE] ",
        }
    }
}

/// Build-time verbosity selected by `FSTART_LOG_LEVEL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    Off,
    Max(Level),
}

pub const BUILD_VERBOSITY: Option<Verbosity> = match option_env!("FSTART_LOG_LEVEL") {
    None => None,
    Some(name) => Some(parse_verbosity(name)),
};

const BUILD_LIMIT: u8 = match BUILD_VERBOSITY {
    None => Level::Trace as u8 + 1,
    Some(Verbosity::Off) => 0,
    Some(Verbosity::Max(level)) => level as u8 + 1,
};

pub const fn parse_verbosity(name: &str) -> Verbosity {
    const fn is(name: &str, expected: &str) -> bool {
        let (a, b) = (name.as_bytes(), expected.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let mut i = 0;
        while i < a.len() {
            if a[i] != b[i] {
                return false;
            }
            i += 1;
        }
        true
    }
    if is(name, "off") {
        Verbosity::Off
    } else if is(name, "error") {
        Verbosity::Max(Level::Error)
    } else if is(name, "warn") {
        Verbosity::Max(Level::Warn)
    } else if is(name, "info") {
        Verbosity::Max(Level::Info)
    } else if is(name, "debug") {
        Verbosity::Max(Level::Debug)
    } else if is(name, "trace") {
        Verbosity::Max(Level::Trace)
    } else {
        panic!("FSTART_LOG_LEVEL must be off, error, warn, info, debug or trace")
    }
}

#[doc(hidden)]
pub const fn build_enabled(level: Level) -> bool {
    (level as u8) < BUILD_LIMIT
}

use core::cell::UnsafeCell;
use portable_atomic::{AtomicBool, Ordering};

/// Guards the console across CPUs.
///
/// Application processors log as well (CPU drivers, MP flight-plan steps) and
/// the console backend has a single transmit path, so two CPUs writing at once
/// interleave their bytes and can wedge the output. One message is written
/// while this is held; coreboot guards its console the same way.
///
/// An SMI that interrupts a CPU while it holds this lock and then logs would
/// deadlock; firmware SMI handlers use their own output path.
static CONSOLE_LOCK: AtomicBool = AtomicBool::new(false);

struct ConsoleLockGuard;

impl ConsoleLockGuard {
    fn try_acquire() -> Result<Self, ServiceError> {
        CONSOLE_LOCK
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self)
            .map_err(|_| ServiceError::IoError)
    }

    fn acquire() -> Self {
        while CONSOLE_LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        Self
    }
}

impl Drop for ConsoleLockGuard {
    fn drop(&mut self) {
        CONSOLE_LOCK.store(false, Ordering::Release);
    }
}

/// Interior-mutable cell that is `Sync` by firmware invariant.
///
/// Console and level are written once during single-threaded init, then only
/// read; concurrent *writes* to the console itself are serialised by
/// [`CONSOLE_LOCK`].
/// This replaces `static mut` which is deprecated in Rust edition 2024.
struct SyncCell<T>(UnsafeCell<T>);

// SAFETY: Firmware runs single-threaded during init; after init the
// values are only read. No concurrent mutation is possible.
unsafe impl<T> Sync for SyncCell<T> {}

impl<T> SyncCell<T> {
    const fn new(val: T) -> Self {
        Self(UnsafeCell::new(val))
    }
}

/// Global console reference, set once by [`init`].
///
/// SAFETY invariant: written exactly once during single-threaded boot
/// (before any log macro executes), then only read for the remainder of
/// execution. Firmware boot is single-core, so there are no data races.
static CONSOLE: SyncCell<Option<&'static dyn Console>> = SyncCell::new(None);

/// Debug consoles every message also goes to, like coreboot running every
/// enabled console driver: the platform adds them next to the board's
/// console when the build selects them (see [`StaticConsole::install_debug`]).
///
/// SAFETY invariant: as for [`CONSOLE`].
#[cfg(feature = "debug-consoles")]
static DEBUG: SyncCell<[Option<&'static dyn Console>; MAX_DEBUG_CONSOLES]> =
    SyncCell::new([None; MAX_DEBUG_CONSOLES]);

#[cfg(feature = "debug-consoles")]
pub const MAX_DEBUG_CONSOLES: usize = 2;

#[cfg(feature = "debug-consoles")]
#[inline]
fn consoles() -> impl Iterator<Item = &'static dyn Console> {
    // SAFETY: written once each during init, then only read.
    let (console, debug) = unsafe { (*CONSOLE.0.get(), *DEBUG.0.get()) };
    core::iter::once(console).chain(debug).flatten()
}

#[cfg(not(feature = "debug-consoles"))]
#[inline]
fn consoles() -> impl Iterator<Item = &'static dyn Console> {
    // SAFETY: written once during single-threaded init, then only read.
    core::iter::once(unsafe { *CONSOLE.0.get() }).flatten()
}

/// Raw payload console for builds routing output to the board and extra sinks.
/// Output succeeds if any backend accepts it; otherwise its error is returned.
/// Input has fixed board-first priority, falling back past idle/failed backends.
///
/// Each call is serialized with firmware log records. Reentrant or concurrent
/// calls return `IoError` instead of waiting: a backend can itself cause payload
/// logging. This applies identically with and without `debug-consoles`.
pub struct ConsoleMux;

fn mux_output(
    bytes: Option<&[u8]>,
    mut operation: impl FnMut(&dyn Console) -> Result<(), ServiceError>,
) -> Result<(), ServiceError> {
    let _guard = ConsoleLockGuard::try_acquire()?;
    let mut error = ServiceError::NotInitialized;
    let mut accepted = bytes.is_some_and(write_to_ring);
    for console in consoles() {
        match timed(|| operation(console)) {
            Ok(()) => accepted = true,
            Err(failure) => error = failure,
        }
    }
    if accepted { Ok(()) } else { Err(error) }
}

impl Console for ConsoleMux {
    fn write_byte(&self, byte: u8) -> Result<(), ServiceError> {
        mux_output(Some(&[byte]), |console| console.write_byte(byte))
    }

    fn write_bytes(&self, bytes: &[u8]) -> Result<(), ServiceError> {
        mux_output(Some(bytes), |console| console.write_bytes(bytes))
    }

    fn read_byte(&self) -> Result<Option<u8>, ServiceError> {
        let _guard = ConsoleLockGuard::try_acquire()?;
        let mut error = ServiceError::NotInitialized;
        let mut idle = false;
        for console in consoles() {
            match console.read_byte() {
                Ok(Some(byte)) => return Ok(Some(byte)),
                Ok(None) => idle = true,
                Err(failure) => error = failure,
            }
        }
        if idle { Ok(None) } else { Err(error) }
    }

    fn flush(&self) -> Result<(), ServiceError> {
        mux_output(None, |console| console.flush())
    }

    fn uart_port(&self) -> Option<fstart_core::services::UartPort> {
        consoles().find_map(Console::uart_port)
    }
}

static MAX_LEVEL: SyncCell<Level> = SyncCell::new(start_level(BUILD_VERBOSITY));

/// The level a build with `verbosity` starts at: the board's value of the
/// `debug_level` option.
pub const fn start_level(verbosity: Option<Verbosity>) -> Level {
    match verbosity {
        Some(Verbosity::Max(level)) => level,
        Some(Verbosity::Off) => Level::Error,
        None => Level::Info,
    }
}

/// Register the global console backend for log macros.
///
/// # Safety
///
/// The caller must ensure that `console` outlives all subsequent log calls.
/// In fstart firmware this is guaranteed: the console device lives in
/// `fstart_main()` which never returns (it halts or jumps to a payload).
///
/// Must be called exactly once, before any log macro is used. A second
/// call is silently ignored (the first console wins).
pub unsafe fn init(console: &dyn Console) {
    // SAFETY: single-threaded boot — no concurrent access; the caller
    // guarantees the pointee lives for the rest of execution.
    unsafe {
        let slot = &mut *CONSOLE.0.get();
        if slot.is_some() {
            return;
        }
        *slot = Some(core::mem::transmute::<&dyn Console, &'static dyn Console>(
            console,
        ));
    }
}

/// Static storage for a stage's console so its `'static` reference never moves.
pub struct StaticConsole<C> {
    slot: SyncCell<Option<C>>,
    taken: AtomicBool,
}

impl<C: Console + 'static> StaticConsole<C> {
    pub const fn new() -> Self {
        Self {
            slot: SyncCell::new(None),
            taken: AtomicBool::new(false),
        }
    }

    /// Store `console` and make it the log backend. A second call keeps the
    /// first console and drops `console`.
    pub fn install(&'static self, console: C) -> &'static C {
        if !self.taken.swap(true, Ordering::AcqRel) {
            // SAFETY: the flag admits exactly one writer, before any reader.
            unsafe { *self.slot.0.get() = Some(console) };
        }
        // SAFETY: written once above (or by the first call) and never again;
        // the cell is 'static. No panic path: SRAM stages cannot afford the
        // formatting machinery.
        let console = unsafe { (*self.slot.0.get()).as_ref().unwrap_unchecked() };
        // SAFETY: the console is 'static and never moves.
        unsafe { init(console) };
        console
    }

    /// Store `console` and add it as a debug console next to the board's
    /// console (see [`DEBUG`]). A second call keeps the first console; past
    /// [`MAX_DEBUG_CONSOLES`] it is stored but not added.
    #[cfg(feature = "debug-consoles")]
    pub fn install_debug(&'static self, console: C) -> &'static C {
        let first = !self.taken.swap(true, Ordering::AcqRel);
        if first {
            // SAFETY: the flag admits exactly one writer, before any reader.
            unsafe { *self.slot.0.get() = Some(console) };
        }
        // SAFETY: as in install().
        let console = unsafe { (*self.slot.0.get()).as_ref().unwrap_unchecked() };
        if first {
            // SAFETY: single-threaded boot; the console is 'static and never
            // moves.
            unsafe {
                if let Some(free) = (*DEBUG.0.get()).iter_mut().find(|slot| slot.is_none()) {
                    *free = Some(console);
                }
            }
        }
        console
    }

    pub fn get(&'static self) -> Option<&'static C> {
        if !self.taken.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: written once before `taken` was observed set.
        unsafe { (*self.slot.0.get()).as_ref() }
    }
}

impl<C: Console + 'static> Default for StaticConsole<C> {
    fn default() -> Self {
        Self::new()
    }
}

/// Replace the global console backend.
///
/// # Safety
///
/// The caller must ensure that `console` outlives all subsequent log calls.
/// This is intended for x86 post-CAR transition, where the previous console
/// object lived in Cache-as-RAM that is about to be torn down.
pub unsafe fn replace_console(console: &'static dyn Console) {
    // SAFETY: single-threaded boot — no concurrent access.
    unsafe { *CONSOLE.0.get() = Some(console) };
}

/// Set the maximum log level. Messages above this level are discarded.
///
/// # Safety
///
/// Must not be called concurrently with log macros. In practice, call
/// this immediately after [`init`] during single-threaded boot.
pub unsafe fn set_max_level(level: Level) {
    // SAFETY: single-threaded boot — no concurrent access.
    unsafe { *MAX_LEVEL.0.get() = level };
}

#[inline]
pub fn max_level() -> Level {
    // SAFETY: MAX_LEVEL is only written during single-threaded init.
    unsafe { *MAX_LEVEL.0.get() }
}

/// User options (`fstart_options`): their logged resolution, and the
/// console log level as an option under coreboot's name and values (`debug_level`: 3 error, 4 warning, 6 info,
/// 7 debug, 8 spew), so a store coreboot shares reads the same. A level
/// above the build's `FSTART_LOG_LEVEL` prints nothing more: those
/// messages are not compiled in.
pub mod option {
    use super::Level;
    use fstart_options::{Choice, Kind, Knob, Meta, Provenance, Rejection, Setting, Source};

    const CHOICES: &[Choice] = &[
        Choice::new(3, "Error"),
        Choice::new(4, "Warning"),
        Choice::new(6, "Info"),
        Choice::new(7, "Debug"),
        Choice::new(8, "Trace"),
    ];

    pub const fn value(level: Level) -> u32 {
        match level {
            Level::Error => 3,
            Level::Warn => 4,
            Level::Info => 6,
            Level::Debug => 7,
            Level::Trace => 8,
        }
    }

    pub const fn level(value: u32) -> Level {
        match value {
            0..=3 => Level::Error,
            4 | 5 => Level::Warn,
            6 => Level::Info,
            7 => Level::Debug,
            _ => Level::Trace,
        }
    }

    pub static KNOBS: [Knob<Level>; 1] = [Knob::new(
        Meta {
            key: "debug_level",
            form: "Console",
            label: "Console log level",
            help: "The most verbose firmware and UEFI messages the console shows.",
            kind: Kind::Enum(CHOICES),
        },
        |l| value(*l),
        |l, v| *l = level(v),
    )];

    pub fn log(setting: &Setting) {
        let key = setting.meta.key;
        match setting.provenance {
            Provenance::Board => {}
            Provenance::Override => crate::info!(
                "options: {} = {} (board {})",
                key,
                setting.value,
                setting.default
            ),
            Provenance::Rejected { stored, why } => crate::warn!(
                "options: {} = {} not applied ({}), keeping {}",
                key,
                stored,
                match why {
                    Rejection::OutOfRange => "invalid value",
                    Rejection::Inactive => "unavailable",
                    Rejection::Source(_) => "store unreadable",
                    Rejection::Conflict(why) => why,
                },
                setting.value
            ),
        }
    }

    pub fn log_sources(count: usize, source: &dyn Source) {
        let mut names = [""; 3];
        let mut n = 0;
        source.names(&mut |name| {
            if let Some(slot) = names.get_mut(n) {
                *slot = name;
            }
            n += 1;
        });
        match n {
            0 | 1 => crate::info!("options: {} knobs from {}", count, names[0]),
            2 => crate::info!(
                "options: {} knobs from {}, then {}",
                count,
                names[0],
                names[1]
            ),
            _ => crate::info!(
                "options: {} knobs from {}, then {}, then {}",
                count,
                names[0],
                names[1],
                names[2]
            ),
        }
    }

    /// [`fstart_options::resolve_each`], logged. Allocates nothing, so
    /// pre-DRAM stages use it.
    pub fn resolve<C: Clone + 'static>(
        knobs: &'static [Knob<C>],
        source: &dyn Source,
        config: &mut C,
        check: impl FnOnce(&C) -> Result<(), &'static str>,
    ) {
        fstart_options::resolve_each(knobs, source, config, check, |s| log(&s));
        log_sources(knobs.len(), source);
    }

    #[cfg(feature = "alloc")]
    pub fn resolve_into<C: Clone + 'static>(
        knobs: &'static [Knob<C>],
        source: &dyn Source,
        config: &mut C,
        report: &mut fstart_options::Report,
        check: impl FnOnce(&C) -> Result<(), &'static str>,
    ) {
        let first = report.settings.len();
        let duplicates = report.duplicates.len();
        fstart_options::resolve_checked(knobs, source, config, report, check);
        for meta in &report.duplicates[duplicates..] {
            crate::error!(
                "options: {} is a key of another knob, not resolved",
                meta.key
            );
        }
        report.settings[first..].iter().for_each(log);
        log_sources(report.settings.len() - first, source);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_choice_is_its_levels_value() {
            for choice in CHOICES {
                assert_eq!(value(level(choice.value)), choice.value);
            }
            assert_eq!(value(Level::Info), 6);
        }
    }
}

#[inline]
fn timed<R>(write: impl FnOnce() -> R) -> R {
    let start = fstart_timestamp::now();
    let result = write();
    fstart_timestamp::add_console_time(fstart_timestamp::now().wrapping_sub(start));
    result
}

/// Zero-sized writer that routes [`ufmt::uWrite`] calls to the global
/// console.
///
/// If no console has been registered via [`init`], writes are silently
/// discarded.
pub struct ConsoleWriter {
    /// Held from `writer()` until the macro's writer goes out of scope, which
    /// brackets the tag, the message and the flush.
    _guard: ConsoleLockGuard,
    /// Set by `panic_writer()` so memory-log writes use try-lock and never
    /// deadlock if a panic fires while the memory log is locked.
    #[cfg(feature = "memconsole")]
    panicking: bool,
}

impl ConsoleWriter {
    #[inline]
    fn write_mem(&self, bytes: &[u8]) -> bool {
        #[cfg(feature = "memconsole")]
        if self.panicking {
            return mem::try_write_bytes(bytes);
        }
        write_to_ring(bytes)
    }
}

impl ufmt::uWrite for ConsoleWriter {
    type Error = ();

    // Out of line: ufmt calls write_str for every literal fragment and formatted
    // argument, so inlining duplicates the newline loop and timing at every log
    // site (matching write_all under debug-consoles).
    #[cfg(not(feature = "debug-consoles"))]
    #[inline(never)]
    fn write_str(&mut self, s: &str) -> Result<(), Self::Error> {
        let accepted = self.write_mem(s.as_bytes());
        // SAFETY: CONSOLE is written once during init, then only read.
        let console = unsafe { *CONSOLE.0.get() };
        let result = console.map_or(Ok(()), |c| write_translated(c, s));
        if accepted { Ok(()) } else { result }
    }

    #[cfg(feature = "debug-consoles")]
    #[inline]
    fn write_str(&mut self, s: &str) -> Result<(), Self::Error> {
        let mem_taken = self.write_mem(s.as_bytes());
        write_all(s, mem_taken)
    }
}

impl embedded_io::ErrorType for ConsoleWriter {
    type Error = fstart_core::services::ServiceError;
}

/// Raw byte writer over the global console(s).
///
/// Unlike [`ufmt::uWrite`], bytes are written verbatim without `\n` → `\r\n`
/// translation. Writes are silently discarded if no console is registered.
/// Under `debug-consoles`, `write` uses best-effort fan-out across consoles
/// (succeeding if any backend accepts the bytes), while `flush` reports any
/// backend flush error.
impl embedded_io::Write for ConsoleWriter {
    #[cfg(not(feature = "debug-consoles"))]
    fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let accepted = self.write_mem(buf);
        // SAFETY: CONSOLE is written once during init, then only read.
        let console = unsafe { *CONSOLE.0.get() };
        let result = console.map_or(Ok(()), |c| timed(|| c.write_bytes(buf)));
        if accepted {
            Ok(buf.len())
        } else {
            result.map(|()| buf.len())
        }
    }

    #[cfg(feature = "debug-consoles")]
    fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut result = Ok(());
        let mut taken = self.write_mem(buf);
        for c in consoles() {
            match timed(|| c.write_bytes(buf)) {
                Ok(()) => taken = true,
                Err(error) => result = Err(error),
            }
        }
        if taken {
            Ok(buf.len())
        } else {
            result.map(|()| buf.len())
        }
    }

    #[cfg(not(feature = "debug-consoles"))]
    fn flush(&mut self) -> Result<(), Self::Error> {
        // SAFETY: CONSOLE is written once during init, then only read.
        let console = unsafe { *CONSOLE.0.get() };
        if let Some(c) = console {
            timed(|| c.flush())?;
        }
        Ok(())
    }

    #[cfg(feature = "debug-consoles")]
    fn flush(&mut self) -> Result<(), Self::Error> {
        let mut result = Ok(());
        for c in consoles() {
            if let Err(error) = timed(|| c.flush())
                && result.is_ok()
            {
                result = Err(error);
            }
        }
        result
    }
}

/// Write `s` to every console. Out of line: ufmt writes each fragment of a
/// message separately, and every log call site would otherwise carry its own
/// copy of the backend loop.
///
/// An error ends the message for every backend, so report one only when no
/// backend took the text: an offline console (an absent debug gadget) must
/// not cut another's messages short.
#[cfg(feature = "debug-consoles")]
#[inline(never)]
fn write_all(s: &str, mem_taken: bool) -> Result<(), ()> {
    let mut result = Ok(());
    let mut taken = mem_taken;
    for c in consoles() {
        match write_translated(c, s) {
            Ok(()) => taken = true,
            Err(error) => result = Err(error),
        }
    }
    if taken { Ok(()) } else { result }
}

/// Write `s` to `c`. Serial terminals require \r\n, but ufmt's uwriteln!
/// only emits \n: translate on the fly so every newline is \r\n.
#[inline(always)]
fn write_translated(c: &dyn Console, s: &str) -> Result<(), ()> {
    let bytes = s.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            if i > start {
                // SAFETY: slicing a valid UTF-8 string at ASCII
                // byte boundaries always yields valid UTF-8.
                let chunk = unsafe { core::str::from_utf8_unchecked(&bytes[start..i]) };
                timed(|| c.write_str(chunk)).map_err(|_| ())?;
            }
            timed(|| c.write_str("\r\n")).map_err(|_| ())?;
            start = i + 1;
        }
    }
    if start < bytes.len() {
        // SAFETY: as above.
        let tail = unsafe { core::str::from_utf8_unchecked(&bytes[start..]) };
        timed(|| c.write_str(tail)).map_err(|_| ())?;
    }
    Ok(())
}

#[doc(hidden)]
#[inline]
pub fn writer() -> ConsoleWriter {
    ConsoleWriter {
        _guard: ConsoleLockGuard::acquire(),
        #[cfg(feature = "memconsole")]
        panicking: false,
    }
}

/// Console writer for the panic handler.
///
/// A panic may fire while this CPU holds the console lock (for example from
/// inside a log call), so the lock is taken over rather than waited for: the
/// panic is terminal and its message must get out.
#[doc(hidden)]
pub fn panic_writer() -> ConsoleWriter {
    CONSOLE_LOCK.store(true, Ordering::Release);
    ConsoleWriter {
        _guard: ConsoleLockGuard,
        #[cfg(feature = "memconsole")]
        panicking: true,
    }
}

#[inline]
pub fn log_enabled(level: Level) -> bool {
    build_enabled(level) && (level as u8) <= (max_level() as u8)
}

/// Formats a `u64` as `0x`-prefixed lowercase hex via `ufmt`.
pub struct Hex(pub u64);

impl ufmt::uDisplay for Hex {
    fn fmt<W: ufmt::uWrite + ?Sized>(
        &self,
        f: &mut ufmt::Formatter<'_, W>,
    ) -> Result<(), W::Error> {
        f.write_str("0x")?;
        let mut n = self.0;
        if n == 0 {
            return f.write_str("0");
        }
        let hex = b"0123456789abcdef";
        let mut buf = [0u8; 16];
        let mut i = buf.len();
        while n > 0 {
            i -= 1;
            buf[i] = hex[(n & 0xf) as usize];
            n >>= 4;
        }
        // SAFETY: buf[i..] contains only ASCII hex digit bytes.
        let s = unsafe { core::str::from_utf8_unchecked(&buf[i..]) };
        f.write_str(s)
    }
}

/// Format an existing `core::fmt::Debug` value in a `{:?}` log argument.
/// Prefer native `ufmt` arguments for frequent or size-sensitive messages.
pub struct DebugValue<'a, T: ?Sized>(pub &'a T);

impl<T: core::fmt::Debug + ?Sized> ufmt::uDebug for DebugValue<'_, T> {
    fn fmt<W: ufmt::uWrite + ?Sized>(
        &self,
        f: &mut ufmt::Formatter<'_, W>,
    ) -> Result<(), W::Error> {
        struct Adapter<'a, 'f, W: ufmt::uWrite + ?Sized> {
            formatter: &'a mut ufmt::Formatter<'f, W>,
            error: Option<W::Error>,
        }
        impl<W: ufmt::uWrite + ?Sized> core::fmt::Write for Adapter<'_, '_, W> {
            fn write_str(&mut self, text: &str) -> core::fmt::Result {
                self.formatter.write_str(text).map_err(|error| {
                    self.error = Some(error);
                    core::fmt::Error
                })
            }
        }
        let mut adapter = Adapter {
            formatter: f,
            error: None,
        };
        let _ = core::fmt::write(&mut adapter, format_args!("{:?}", self.0));
        adapter.error.map_or(Ok(()), Err)
    }
}

#[cfg(not(feature = "debug-consoles"))]
#[inline]
pub fn raw_write_byte(b: u8) {
    write_to_ring(&[b]);
    // SAFETY: CONSOLE is written once during init, then only read.
    let console = unsafe { *CONSOLE.0.get() };
    if let Some(c) = console {
        let _ = timed(|| c.write_byte(b));
    }
}

#[cfg(not(feature = "debug-consoles"))]
#[inline]
pub fn flush() {
    // SAFETY: CONSOLE is written once during init, then only read.
    let console = unsafe { *CONSOLE.0.get() };
    if let Some(c) = console {
        let _ = timed(|| c.flush());
    }
}

#[cfg(feature = "debug-consoles")]
#[inline(never)]
pub fn raw_write_byte(b: u8) {
    write_to_ring(&[b]);
    for c in consoles() {
        let _ = timed(|| c.write_byte(b));
    }
}

#[cfg(feature = "debug-consoles")]
#[inline(never)]
pub fn flush() {
    for c in consoles() {
        let _ = timed(|| c.flush());
    }
}

/// Dump a byte slice as hex to the console (`xxd -r -p` compatible, 32 bytes/line,
/// bracketed by `ACPI_TABLE_DUMP_START <len>` / `ACPI_TABLE_DUMP_END`).
pub fn hex_dump(data: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    {
        let mut w = writer();
        let _ = ufmt::uwriteln!(w, "ACPI_TABLE_DUMP_START {}", data.len() as u32);
    }

    for chunk in data.chunks(32) {
        for &b in chunk {
            raw_write_byte(HEX[(b >> 4) as usize]);
            raw_write_byte(HEX[(b & 0xF) as usize]);
        }
        raw_write_byte(b'\r');
        raw_write_byte(b'\n');
        flush();
    }

    {
        let mut w = writer();
        let _ = ufmt::uwriteln!(w, "ACPI_TABLE_DUMP_END");
    }
}

/// Return `true` when `s` contains no `{` or `}` format directives, so a
/// single-literal log call can bypass `ufmt` completely.
#[doc(hidden)]
pub const fn is_plain_literal(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' || bytes[i] == b'}' {
            return false;
        }
        i += 1;
    }
    true
}

#[doc(hidden)]
#[inline(never)]
pub fn begin_record(level: Level) -> Option<ConsoleWriter> {
    if !log_enabled(level) {
        return None;
    }
    let mut w = writer();
    let _ = <ConsoleWriter as ufmt::uWrite>::write_str(&mut w, level.tag());
    Some(w)
}

#[doc(hidden)]
#[inline(never)]
pub fn end_record(mut writer: ConsoleWriter) {
    let _ = <ConsoleWriter as ufmt::uWrite>::write_str(&mut writer, "\n");
    flush();
    drop(writer);
}

#[doc(hidden)]
#[inline(never)]
pub fn log_str(level: Level, msg: &str) {
    if let Some(mut w) = begin_record(level) {
        let _ = <ConsoleWriter as ufmt::uWrite>::write_str(&mut w, msg);
        end_record(w);
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __emit_log {
    ($level:expr, $msg:literal $(,)?) => {{
        if const { $crate::build_enabled($level) } {
            if const { $crate::is_plain_literal($msg) } {
                $crate::log_str($level, $msg);
            } else if let Some(mut _w) = $crate::begin_record($level) {
                let _ = ::ufmt::uwrite!(_w, $msg);
                $crate::end_record(_w);
            }
        }
    }};
    ($level:expr, $($args:tt)*) => {{
        if const { $crate::build_enabled($level) } {
            if let Some(mut _w) = $crate::begin_record($level) {
                let _ = ::ufmt::uwrite!(_w, $($args)*);
                $crate::end_record(_w);
            }
        }
    }};
}

#[macro_export]
macro_rules! error {
    ($($args:tt)*) => {
        $crate::__emit_log!($crate::Level::Error, $($args)*)
    };
}

#[macro_export]
macro_rules! warn {
    ($($args:tt)*) => {
        $crate::__emit_log!($crate::Level::Warn, $($args)*)
    };
}

#[macro_export]
macro_rules! info {
    ($($args:tt)*) => {
        $crate::__emit_log!($crate::Level::Info, $($args)*)
    };
}

#[macro_export]
macro_rules! debug {
    ($($args:tt)*) => {
        $crate::__emit_log!($crate::Level::Debug, $($args)*)
    };
}

#[macro_export]
macro_rules! trace {
    ($($args:tt)*) => {
        $crate::__emit_log!($crate::Level::Trace, $($args)*)
    };
}
