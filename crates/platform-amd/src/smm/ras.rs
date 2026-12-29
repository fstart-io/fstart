// SPDX-License-Identifier: MIT OR Apache-2.0

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Corrected errors per bank before thresholding SMI (0 = OS-owned).
    pub threshold: u16,
    /// Experimental PFEH: intercepts OS writes to bank status (registers may
    /// already be cleared by Linux 7.3 when the SMI arrives).
    pub observe_mce: bool,
    pub storm: Storm,
    pub shared_bmc: bool,
}

/// Leaky-bucket storm limit (AMD PBS RAS defaults: 5 SMIs / 1000 ms, poll 1000 ms;
/// AmdPlatformRasRsSmm `0x95f4` / `0x5700` / `0x5830`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Storm {
    pub smis: u16,
    /// Leak window in ms (`window_ms / smis` per SMI).
    pub window_ms: u16,
    /// Polling period in ms (1..=32767).
    pub poll_ms: u16,
}

impl Storm {
    pub const VENDOR: Self = Self {
        smis: 5,
        window_ms: 1000,
        poll_ms: 1000,
    };
}

impl Policy {
    pub const OS_FIRST: Self = Self {
        threshold: 0,
        observe_mce: false,
        storm: Storm::VENDOR,
        shared_bmc: false,
    };
    pub const THRESHOLDS: Self = Self {
        threshold: 10,
        observe_mce: false,
        storm: Storm::VENDOR,
        shared_bmc: false,
    };

    pub const fn smm(&self) -> bool {
        self.threshold != 0 || self.observe_mce
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bucket {
    level: u32,
    last_us: u64,
}

impl Bucket {
    pub fn hit(&mut self, storm: &Storm, now_us: u64) -> bool {
        let smis = u32::from(storm.smis);
        if smis == 0 {
            return false;
        }
        let per_us = u64::from(storm.window_ms) * 1000 / u64::from(smis);
        if self.level != 0 && per_us != 0 {
            let leaked = now_us.saturating_sub(self.last_us) / per_us;
            self.level -= leaked.min(u64::from(self.level)) as u32;
            self.last_us = if self.level == 0 {
                now_us
            } else {
                self.last_us + leaked * per_us
            };
        } else if self.level == 0 {
            self.last_us = now_us;
        }
        self.level += 1;
        if self.level >= smis {
            self.level = 0;
            return true;
        }
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Sent,
    Busy,
    Failed,
}

use fstart_driver_amd::apob::event::AblError;
use fstart_driver_amd::ccx::ras::{Kind, Record};
use fstart_driver_amd::ccx::tsc::Tsc;
use fstart_driver_ipmi::SelRecord;
use zerocopy::little_endian::{U16, U32};

#[derive(Debug, Clone, Copy)]
pub enum Event<'a> {
    Mca(&'a Record),
    Abl(&'a AblError),
    AblEvent(&'a AblError, u8, u8),
    Probe,
}

pub fn no_bmc(_: &Event<'_>, _: Tsc) -> Delivery {
    Delivery::Failed
}

/// The KCS poll budget of one event (`Kcs::with_poll_budget`), the abort
/// of a failed one included: 25000 readiness checks 10 us apart, about
/// 250 ms in all. The S8040's BMC takes about 25 ms to answer an event.
pub const SEL_POLL_BUDGET: u32 = 25_000;

/// The generator of the records: system software ID 10h, the first of
/// the SMI handler's (IPMI 2.0 §5.5, table 5-4).
const GENERATOR: u16 = 0x10 << 1 | 1;

// Standard system events work on the bench BMCs; OEM E0 entries are
// silently acknowledged without storage. FF names no SDR sensor.
fn event(sensor_type: u8, event_data: [u8; 3]) -> SelRecord {
    SelRecord {
        record_id: U16::ZERO,
        record_type: 2,
        timestamp: U32::ZERO,
        generator_id: U16::new(GENERATOR),
        event_message_revision: 4,
        sensor_type,
        sensor_number: 0xff,
        event_dir_type: 0x6f,
        event_data,
    }
}

/// Standard IPMI 2.0 table 42-3 SEL record (sensor 0Ch memory, 07h processor,
/// 08h power supply, C0h/70h OEM 4-part ABL payload, 12h auxiliary probe).
pub fn sel(event: &Event<'_>) -> SelRecord {
    let record = match event {
        Event::Mca(record) => record,
        Event::Abl(error) => {
            let place = |socket: u8, channel: u8| socket << 4 | channel & 0xf;
            return match **error {
                AblError::Dimm {
                    socket,
                    channel,
                    dimm,
                    ..
                } => self::event(0x0c, [0xa4, place(socket, channel), dimm]),
                AblError::Pmic {
                    socket,
                    channel,
                    dimm,
                    ..
                } => self::event(0x08, [0xa1, place(socket, channel), dimm]),
                AblError::CcdBist { data_a, .. } => {
                    let [low, high, ..] = data_a.to_le_bytes();
                    self::event(0x07, [0xa2, low, high])
                }
            };
        }
        Event::AblEvent(error, number, part) => {
            let bytes = abl_event(error).map_or([0; 12], |(event, a, b)| {
                let [e0, e1, ..] = event.to_le_bytes();
                let [a0, a1, a2, a3] = a.to_le_bytes();
                let [b0, b1, b2, b3] = b.to_le_bytes();
                [e0, e1, a0, a1, a2, a3, b0, b1, b2, b3, 0, 0]
            });
            // No indexing: this runs in SMM images too.
            let data = bytes
                .as_chunks::<3>()
                .0
                .get(usize::from(*part))
                .copied()
                .unwrap_or([0; 3]);
            return SelRecord {
                sensor_type: 0xc0,
                sensor_number: (number & 0x3f) << 2 | part & 3,
                event_dir_type: 0x70,
                ..self::event(0, data)
            };
        }
        // Entry added to auxiliary log, OEM data 'FS': a transport
        // check, never a manufactured machine-check record.
        Event::Probe => return self::event(0x12, [0xa3, b'F', b'S']),
    };
    let (sensor, offset) = match (record.memory(), record.uncorrected()) {
        (true, true) => (0x0c, 0x01),
        (true, false) if record.kind == Kind::Threshold => (0x0c, 0x05),
        (true, false) => (0x0c, 0x00),
        (false, true) => (0x07, 0x0b),
        (false, false) => (0x07, 0x0c),
    };
    self::event(sensor, [0xa0 | offset, record.cpu as u8, record.bank as u8])
}

pub const ABL_EVENT_PARTS: usize = 4;

pub fn abl_event(error: &AblError) -> Option<(u32, u32, u32)> {
    match *error {
        AblError::Dimm { .. } => None,
        AblError::CcdBist { data_a, data_b } => {
            Some((fstart_driver_amd::apob::event::id::CCD_BIST, data_a, data_b))
        }
        AblError::Pmic {
            event,
            data_a,
            data_b,
            ..
        } => Some((event, data_a, data_b)),
    }
}

#[cfg(feature = "smm")]
pub use handler::{
    DELIVERY_US, DIAG_COMMAND, DIAG_REQUEST, HOLD_US, MCE_SMI_COMMAND, RETRY_MS, RETRY_SMIS,
    SEL_PER_BOOT, SEL_PER_SMI, enter, own,
};

#[cfg(feature = "smm")]
mod handler {
    use core::sync::atomic::{
        AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering,
    };

    use fstart_arch::x86::cpu::amd::msr::SMM_BASE;
    use fstart_arch::x86::cpu::msr::{MsrAccess, NativeMsr};
    use fstart_core::services::Timer;
    use fstart_driver_amd::ccx::ras::{self, Kind, LocalSmiStatus, Record};
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::cpu::Silicon;
    use fstart_driver_amd::fch::smi::{self as fch_smi, source};
    use fstart_driver_amd::window::{Mmio, Window};
    use spin::mutex::SpinMutex;
    use tock_registers::interfaces::Readable;

    use super::{Bucket, Delivery, Event, Policy};

    const MAX_CPUS: usize = 512;
    const RECORDS: usize = 64;
    pub const SEL_PER_BOOT: u32 = 16;
    pub const SEL_PER_SMI: u32 = 2;
    pub const DELIVERY_US: u64 = 50_000;
    pub const RETRY_MS: u16 = 100;
    pub const RETRY_SMIS: u32 = 16;
    const BLOCKS: usize = 4096;
    pub use crate::smm::HOLD_US;
    pub const MCE_SMI_COMMAND: u8 = 0x80;
    /// Diagnostic I/O ABI: OUT AL,DX with RAX=DIAG_REQUEST, RDX=B2, RCX selector.
    /// 0 reads PFEH/cloak/mask into RAX/RCX/RDX. 1 requests one benign SEL probe;
    /// 2 reads its result (0 idle, 1 queued, 4 running, 2 success, 3 failure).
    /// 3 checks saved-SMBASE offsets (RAX=FF00 match, RCX=FE00 match, RDX=revision).
    /// 4 reads RAX=records journaled, RCX=dropped, RDX=refused CPUs.
    /// 5 reads the storm state: RAX=polling | periodic SMI on << 1 | this CPU
    /// polling << 2, RCX=switches to polling | periodic SMIs << 32,
    /// RDX=reports deferred (channel busy) | owner waits that timed out << 32.
    /// 6 reads the owner's wait: RAX=CPUs counted at the last timeout,
    /// RCX=the longest wait that succeeded (us), RDX=CPUs the handler counts.
    /// 7 reads RAX=the banks whose counters this CPU armed, RCX=the blocks
    /// SMM armed on every CPU, RDX=the banks with a counter this CPU left
    /// alone, their scope not known.
    /// No pointers, error injection or arbitrary MSRs are accepted.
    pub const DIAG_COMMAND: u8 = 0xd1;
    pub const DIAG_REQUEST: u64 = 0x4653_5241_5300_00d1;

    static CPU_STATE: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(0) }; MAX_CPUS];
    const TRIGGER: u8 = 1;
    const PFEH: u8 = 2;
    const REFUSED: u8 = 4;
    const POLLING: u8 = 8;
    static BANKS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
    static UNSCOPED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
    static ARMED: Blocks = Blocks::new();
    static COUNTED: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
    static REFUSED_CPUS: AtomicU32 = AtomicU32::new(0);
    static PROBE: AtomicU8 = AtomicU8::new(0);
    static DELIVERING: AtomicBool = AtomicBool::new(false);
    static SEL_FAILED: AtomicBool = AtomicBool::new(false);
    static JOURNAL: Journal = Journal::new();
    static RETRY: Retry = Retry::new();

    static STORM: AtomicBool = AtomicBool::new(false);
    // `try_lock` only: never spin in SMM while a sibling may wait in #MC.
    static BUCKET: SpinMutex<Bucket> = SpinMutex::new(Bucket {
        level: 0,
        last_us: 0,
    });
    static ACTIVITY: AtomicBool = AtomicBool::new(false);
    static PERIODIC: AtomicBool = AtomicBool::new(false);
    static PERIOD_MS: AtomicU16 = AtomicU16::new(0);
    static QUIET_LEFT: AtomicU32 = AtomicU32::new(0);
    static SWITCHES: AtomicU32 = AtomicU32::new(0);
    static TICKS: AtomicU32 = AtomicU32::new(0);
    static DEFERRED: AtomicU32 = AtomicU32::new(0);
    static HOLD_TIMEOUTS: AtomicU32 = AtomicU32::new(0);
    static HOLD_LAST: AtomicU32 = AtomicU32::new(0);
    static HOLD_LONGEST_US: AtomicU32 = AtomicU32::new(0);
    static HOLD_TOTAL: AtomicU32 = AtomicU32::new(0);

    pub(super) struct Blocks {
        arming: AtomicBool,
        len: AtomicUsize,
        ipid: [AtomicU64; BLOCKS],
        scope: [AtomicU64; BLOCKS],
        state: [AtomicU8; BLOCKS],
    }

    const HELD: u8 = 0;
    const SMMS: u8 = 1;
    const ARMING_TRIES: u32 = 1 << 26;

    pub(super) struct Reservation {
        scope: u64,
        ipid: u64,
    }

    impl Blocks {
        pub(super) const fn new() -> Self {
            Self {
                arming: AtomicBool::new(false),
                len: AtomicUsize::new(0),
                ipid: [const { AtomicU64::new(0) }; BLOCKS],
                scope: [const { AtomicU64::new(0) }; BLOCKS],
                state: [const { AtomicU8::new(HELD) }; BLOCKS],
            }
        }

        pub(super) fn reserve(&self, (scope, ipid): (u64, u64)) -> Option<Reservation> {
            self.reserve_within((scope, ipid), ARMING_TRIES)
        }

        fn reserve_within(&self, (scope, ipid): (u64, u64), mut tries: u32) -> Option<Reservation> {
            while self
                .arming
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                tries = tries.checked_sub(1)?;
                core::hint::spin_loop();
            }
            if self.find((scope, ipid)).is_none() && self.len.load(Ordering::Relaxed) >= BLOCKS {
                self.arming.store(false, Ordering::Release);
                return None;
            }
            Some(Reservation { scope, ipid })
        }

        pub(super) fn publish(&self, reservation: Reservation, armed: bool) {
            let Reservation { scope, ipid } = reservation;
            if armed && self.find((scope, ipid)).is_none() {
                let index = self.len.load(Ordering::Relaxed);
                if let (Some(slot), Some(instance), Some(state)) = (
                    self.ipid.get(index),
                    self.scope.get(index),
                    self.state.get(index),
                ) {
                    slot.store(ipid, Ordering::Relaxed);
                    instance.store(scope, Ordering::Relaxed);
                    state.store(SMMS, Ordering::Relaxed);
                    self.len.store(index + 1, Ordering::Release);
                }
            }
            self.arming.store(false, Ordering::Release);
        }

        // No indexing here: the SMM image takes no panic formatting code.
        fn find(&self, (scope, ipid): (u64, u64)) -> Option<usize> {
            let len = self.len.load(Ordering::Acquire);
            self.scope
                .iter()
                .zip(&self.ipid)
                .take(len)
                .position(|(instance, slot)| {
                    instance.load(Ordering::Relaxed) == scope
                        && slot.load(Ordering::Relaxed) == ipid
                })
        }

        pub(super) fn claim(&self, key: (u64, u64)) -> Option<usize> {
            let index = self.find(key)?;
            self.state
                .get(index)?
                .compare_exchange(SMMS, HELD, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
                .then_some(index)
        }

        pub(super) fn release(&self, index: usize) {
            if let Some(state) = self.state.get(index) {
                state.store(SMMS, Ordering::Release);
            }
        }
    }

    struct Claims {
        sharing: ras::Sharing,
        claimed: heapless::Vec<usize, { ras::MAX_BANKS as usize }>,
    }

    impl Claims {
        fn new() -> Self {
            Self {
                sharing: ras::Sharing::current(),
                claimed: heapless::Vec::new(),
            }
        }

        fn owns(&mut self, ipid: u64) -> bool {
            let Some(key) = self.sharing.key(ipid) else {
                return false;
            };
            ARMED.claim(key).is_some_and(|index| {
                self.claimed
                    .push(index)
                    .map_err(|_| ARMED.release(index))
                    .is_ok()
            })
        }
    }

    impl Drop for Claims {
        fn drop(&mut self) {
            self.claimed.iter().for_each(|&index| ARMED.release(index));
        }
    }

    fn observe_owned(
        cpu: &NativeMsr,
        logical_cpu: u32,
        status: u32,
        rearm: Option<u16>,
        sink: impl FnMut(Record),
    ) -> Option<ras::McaEvents> {
        let mut claims = Claims::new();
        ras::observe_mca(
            cpu,
            logical_cpu,
            status,
            rearm,
            |_, ipid| claims.owns(ipid),
            sink,
        )
    }

    struct Journal {
        dropped: AtomicU32,
        state: SpinMutex<State>,
    }

    struct State {
        records: [Record; RECORDS],
        count: usize,
        pending: usize,
        sent: u32,
    }

    impl Journal {
        const fn new() -> Self {
            Self {
                dropped: AtomicU32::new(0),
                state: SpinMutex::new(State {
                    records: [Record::EMPTY; RECORDS],
                    count: 0,
                    pending: 0,
                    sent: 0,
                }),
            }
        }

        fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> Option<T> {
            self.state.try_lock().map(|mut state| f(&mut state))
        }

        #[inline(always)]
        fn push(&self, record: Record) {
            let stored = self
                .with(|state| {
                    let kept = state.records.get(..state.count).unwrap_or_default();
                    if record.kind == Kind::Deferred && kept.iter().any(|r| r.same(&record)) {
                        return true;
                    }
                    let Some(slot) = state.records.get_mut(state.count) else {
                        return false;
                    };
                    *slot = record;
                    state.count += 1;
                    true
                })
                .unwrap_or(false);
            if !stored {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }

        fn peek(&self) -> Option<Record> {
            self.with(|state| {
                if state.pending >= state.count || state.sent >= SEL_PER_BOOT {
                    return None;
                }
                state.records.get(state.pending).copied()
            })
            .flatten()
        }

        fn sent(&self) {
            while self
                .with(|state| {
                    state.pending += 1;
                    state.sent += 1;
                })
                .is_none()
            {
                core::hint::spin_loop();
            }
        }

        fn waiting(&self) -> bool {
            self.with(|state| state.pending < state.count && state.sent < SEL_PER_BOOT)
                .unwrap_or(true)
        }
    }

    #[inline(always)]
    pub fn enter(policy: &Policy, logical_cpu: u32, silicon: Silicon) {
        if policy.smm() {
            enter_enabled(logical_cpu, silicon, *policy);
        }
    }

    // Keep SMRAM static references in their defining crate. Cross-crate
    // inlining into the board entry can materialize a GOT access, forbidden
    // in PIC SMM.
    #[inline(never)]
    fn enter_enabled(logical_cpu: u32, silicon: Silicon, policy: Policy) {
        let index = logical_cpu as usize;
        let (Some(state), Some(banks), Some(counted)) =
            (CPU_STATE.get(index), BANKS.get(index), COUNTED.get(index))
        else {
            return;
        };
        let (threshold, observe_mce) = (policy.threshold, policy.observe_mce);
        // SAFETY: SMM, ring 0.
        let cpu = unsafe { NativeMsr::new() };
        let smbase = cpu.reg(SMM_BASE).get() as usize;
        // SAFETY: this thread's locked SMBASE window, entirely identity-mapped.
        let saved = unsafe {
            fstart_smm::X86SaveState::from_top(
                (smbase + 0x10000) as *mut u8,
                fstart_smm::X86SaveStateFormat::Amd64,
            )
        };
        if state.load(Ordering::Relaxed) == 0 {
            let stepping = fstart_arch::x86::cpuid(1).0 as u8 & 0xf;
            let (port, command) = (fstart_driver_amd::fch::smi::APM_CNT, MCE_SMI_COMMAND);
            let armed = saved.revision().is_ok()
                && if observe_mce {
                    ras::arm(&cpu, silicon, stepping, port, command)
                } else {
                    ras::arm_trigger(&cpu, port, command)
                }
                .is_ok();
            if armed && threshold != 0 {
                let sharing = ras::Sharing::current();
                let mut unscoped = 0;
                let armed = ras::arm_thresholds(
                    &cpu,
                    threshold,
                    |bank, ipid| match sharing.key(ipid) {
                        Some(key) => ARMED.reserve(key),
                        // A counter of no known scope is not armed.
                        None => {
                            unscoped |= 1 << bank;
                            None
                        }
                    },
                    |reservation, armed| ARMED.publish(reservation, armed),
                );
                banks.store(armed, Ordering::Relaxed);
                if let Some(slot) = UNSCOPED.get(index) {
                    slot.store(unscoped, Ordering::Relaxed);
                }
            }
            state.store(
                match (armed, observe_mce) {
                    (false, _) => REFUSED,
                    (true, false) => TRIGGER,
                    (true, true) => TRIGGER | PFEH,
                },
                Ordering::Relaxed,
            );
            if !armed {
                REFUSED_CPUS.fetch_add(1, Ordering::Relaxed);
            }
        }
        let armed = state.load(Ordering::Relaxed);
        if armed & TRIGGER == 0 {
            return;
        }
        // SAFETY: this thread's installed AMD64 SMBASE; local status at +FEC4
        // is in its locked save-state window, mapped by the SMM identity tables.
        let save = unsafe { Mmio::new(smbase) };
        let status = save
            .reg::<u32, LocalSmiStatus::Register>(ras::LOCAL_SMI_STATUS)
            .get();
        let unscoped = UNSCOPED
            .get(index)
            .map_or(0, |unscoped| unscoped.load(Ordering::Relaxed));
        diagnostics(&cpu, saved, armed, banks.load(Ordering::Relaxed), unscoped);
        let mut sink = |record| {
            JOURNAL.push(record);
            RETRY.renew();
        };
        if armed & PFEH != 0 {
            ras::observe(&cpu, logical_cpu, status, &mut sink);
        }
        if threshold == 0 {
            observe_owned(&cpu, logical_cpu, status, None, &mut sink);
        } else {
            let banks = banks.load(Ordering::Relaxed);
            let storm = STORM.load(Ordering::Acquire);
            let was_polling = armed & POLLING != 0;
            if storm != was_polling {
                let mut claims = Claims::new();
                let poll = ras::switch_counting(
                    &cpu,
                    logical_cpu,
                    banks,
                    threshold,
                    !storm,
                    |_, ipid| claims.owns(ipid),
                    &mut sink,
                );
                drop(claims);
                counted.store(poll.counted, Ordering::Relaxed);
                if storm && poll.overflowed != 0 {
                    ACTIVITY.store(true, Ordering::Release);
                }
                if poll.skipped == 0 {
                    state.fetch_xor(POLLING, Ordering::Relaxed);
                }
            }
            if storm {
                if was_polling {
                    let mut claims = Claims::new();
                    let poll = ras::poll_thresholds(
                        &cpu,
                        logical_cpu,
                        banks,
                        threshold,
                        false,
                        |_, ipid| claims.owns(ipid),
                        &mut sink,
                    );
                    drop(claims);
                    let changed = poll.skipped == 0
                        && counted.swap(poll.counted, Ordering::Relaxed) != poll.counted;
                    if poll.overflowed != 0 || changed {
                        ACTIVITY.store(true, Ordering::Release);
                    }
                }
                ras::observe_mca(&cpu, logical_cpu, status, None, |_, _| false, &mut sink);
            } else if observe_owned(&cpu, logical_cpu, status, Some(threshold), &mut sink)
                .is_some_and(|events| events.thresholds != 0)
            {
                // SAFETY: SMM, ring 0; the P-state MSRs.
                let now = Tsc::native(&cpu).timestamp_us();
                if BUCKET
                    .try_lock()
                    .map(|mut bucket| bucket.hit(&policy.storm, now))
                    == Some(true)
                {
                    STORM.store(true, Ordering::Release);
                    SWITCHES.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if armed & PFEH != 0 && LocalSmiStatus::WRMSR.is_set(status) {
            use fstart_smm::save_state::Amd64Register::{Rax, Rcx, Rdx};
            // The trigger's SMI arrives after the write: the registers
            // are the ones at the SMI, which may no longer name it.
            let replayed = match (
                saved.read_amd64(Rcx),
                saved.read_amd64(Rax),
                saved.read_amd64(Rdx),
            ) {
                (Ok(index), Ok(low), Ok(high)) => {
                    let value = (high as u32 as u64) << 32 | low as u32 as u64;
                    ras::replay_clear(&cpu, index as u32, value)
                }
                _ => false,
            };
            if !replayed {
                // The write is lost (PFEH turned it into this SMI); the
                // OS's next poll logs the bank again and clears it, now
                // natively: this CPU leaves PFEH for good.
                ras::disarm(&cpu);
                state.fetch_and(!PFEH, Ordering::Relaxed);
                REFUSED_CPUS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn diagnostics<M: MsrAccess>(
        cpu: &M,
        saved: fstart_smm::X86SaveState,
        state: u8,
        banks: u64,
        unscoped: u64,
    ) {
        use fstart_smm::save_state::Amd64Register::{Rax, Rcx, Rdx};
        if saved.read_amd64(Rax) != Ok(DIAG_REQUEST) || saved.read_amd64(Rdx) != Ok(0xb2) {
            return;
        }
        let load = |counter: &AtomicU32| u64::from(counter.load(Ordering::Relaxed));
        match saved.read_amd64(Rcx) {
            Ok(0) => {
                let _ = saved.write_amd64(Rax, cpu.reg(ras::PFEH_CONFIG).get());
                let _ = saved.write_amd64(Rcx, cpu.reg(ras::PFEH_CLOAK).get());
                let _ = saved.write_amd64(Rdx, cpu.reg(ras::PFEH_DEFERRED_MASK).get());
            }
            Ok(3) => {
                let base = cpu.reg(SMM_BASE).get();
                // SAFETY: this CPU's locked, mapped save-state window.
                let memory = unsafe { Mmio::new(base as usize) };
                let _ = saved.write_amd64(Rax, u64::from(memory.read32(0xff00) == base as u32));
                let _ = saved.write_amd64(Rcx, u64::from(memory.read32(0xfe00) == base as u32));
                let _ = saved.write_amd64(Rdx, u64::from(saved.revision().unwrap_or(0)));
            }
            Ok(4) => {
                let count = JOURNAL.with(|state| state.count).unwrap_or(usize::MAX);
                let _ = saved.write_amd64(Rax, count as u64);
                let _ = saved.write_amd64(Rcx, load(&JOURNAL.dropped));
                let _ = saved.write_amd64(Rdx, load(&REFUSED_CPUS));
            }
            Ok(5) => {
                let flags = u64::from(STORM.load(Ordering::Relaxed))
                    | u64::from(PERIODIC.load(Ordering::Relaxed)) << 1
                    | u64::from(state & POLLING != 0) << 2;
                let _ = saved.write_amd64(Rax, flags);
                let _ = saved.write_amd64(Rcx, load(&SWITCHES) | load(&TICKS) << 32);
                let _ = saved.write_amd64(Rdx, load(&DEFERRED) | load(&HOLD_TIMEOUTS) << 32);
            }
            Ok(6) => {
                let _ = saved.write_amd64(Rax, load(&HOLD_LAST));
                let _ = saved.write_amd64(Rcx, load(&HOLD_LONGEST_US));
                let _ = saved.write_amd64(Rdx, load(&HOLD_TOTAL));
            }
            Ok(7) => {
                let _ = saved.write_amd64(Rax, banks);
                let _ = saved.write_amd64(Rcx, ARMED.len.load(Ordering::Relaxed) as u64);
                let _ = saved.write_amd64(Rdx, unscoped);
            }
            Ok(selector @ (1 | 2)) => {
                if selector == 1 {
                    let _ = PROBE.compare_exchange(0, 1, Ordering::Release, Ordering::Relaxed);
                }
                let _ = saved.write_amd64(Rax, u64::from(PROBE.load(Ordering::Acquire)));
            }
            _ => {}
        }
    }

    #[inline(always)]
    pub fn own<W: Window>(
        policy: &Policy,
        acpi: &W,
        first: bool,
        cpus: impl Fn() -> Option<(u32, u32)>,
        bmc: impl FnMut(&Event<'_>, Tsc) -> Delivery,
    ) {
        if !policy.smm() {
            return;
        }
        // SAFETY: SMM, ring 0; the P-state MSRs.
        let timer = Tsc::native(&unsafe { NativeMsr::new() });
        let hold = crate::smm::hold_cpus(&timer, cpus);
        let (held, seen) = (hold.all(), (hold.inside, hold.total, hold.waited_us));
        let tick = [source::SHORT_TIMER, source::LONG_TIMER]
            .into_iter()
            .any(|s| fch_smi::is_pending(acpi, s));
        if before_delivery(policy, held, seen) {
            deliver(timer, first, bmc);
        }
        if let Some(periodic) = clock(policy, tick, held) {
            fch_smi::periodic(acpi, periodic);
        }
    }

    // The statics stay in this crate (no GOT in the board's SMM image).
    #[inline(never)]
    fn before_delivery(
        policy: &Policy,
        held: bool,
        (inside, total, waited): (u32, u32, u64),
    ) -> bool {
        HOLD_TOTAL.store(total, Ordering::Relaxed);
        if held {
            HOLD_LONGEST_US.fetch_max(waited.min(u32::MAX.into()) as u32, Ordering::Relaxed);
        } else {
            HOLD_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
            HOLD_LAST.store(inside, Ordering::Relaxed);
        }
        if policy.shared_bmc && !held {
            if JOURNAL.waiting() {
                DEFERRED.fetch_add(1, Ordering::Relaxed);
            }
            return false;
        }
        true
    }

    struct Retry {
        left: AtomicU32,
    }

    impl Retry {
        const fn new() -> Self {
            Self {
                left: AtomicU32::new(0),
            }
        }

        fn renew(&self) {
            self.left.store(RETRY_SMIS, Ordering::Relaxed);
        }

        fn wants(&self, tick: bool, running: bool, waiting: bool, held: bool) -> bool {
            if running && tick {
                let _ = self
                    .left
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
            }
            (waiting && self.left.load(Ordering::Relaxed) != 0) || (!held && !tick)
        }
    }

    fn lagging() -> bool {
        let storm = STORM.load(Ordering::Acquire);
        CPU_STATE.iter().any(|state| {
            let state = state.load(Ordering::Relaxed);
            state & TRIGGER != 0 && (state & POLLING != 0) != storm
        })
    }

    #[inline(never)]
    fn clock(policy: &Policy, tick: bool, held: bool) -> Option<Option<u16>> {
        let waiting = !SEL_FAILED.load(Ordering::Relaxed)
            && (JOURNAL.waiting() || PROBE.load(Ordering::Acquire) == 1);
        let storm = STORM.load(Ordering::Acquire);
        let running = PERIODIC.load(Ordering::Relaxed);
        let reports = RETRY.wants(tick, running, waiting, held);
        if tick {
            TICKS.fetch_add(1, Ordering::Relaxed);
        }
        if storm && running && tick && held {
            if ACTIVITY.swap(false, Ordering::AcqRel) {
                QUIET_LEFT.store(policy.storm.smis.into(), Ordering::Relaxed);
            } else if QUIET_LEFT.load(Ordering::Relaxed) <= 1 {
                STORM.store(false, Ordering::Release);
            } else {
                QUIET_LEFT.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let polls = STORM.load(Ordering::Acquire) || lagging();
        let wanted = polls || reports;
        let period = if polls {
            policy.storm.poll_ms
        } else {
            RETRY_MS
        };
        if wanted == running && (!wanted || PERIOD_MS.load(Ordering::Relaxed) == period) {
            return None;
        }
        PERIODIC.store(wanted, Ordering::Relaxed);
        PERIOD_MS.store(period, Ordering::Relaxed);
        if wanted {
            QUIET_LEFT.store(policy.storm.smis.into(), Ordering::Relaxed);
            ACTIVITY.store(false, Ordering::Relaxed);
        }
        Some(wanted.then_some(period))
    }

    #[inline(always)]
    fn deliver(timer: Tsc, first: bool, mut bmc: impl FnMut(&Event<'_>, Tsc) -> Delivery) {
        let start = timer.timestamp_us();
        pass(
            first,
            |event| bmc(event, timer),
            || timer.timestamp_us().wrapping_sub(start) < DELIVERY_US,
        );
    }

    fn pass(first: bool, mut bmc: impl FnMut(&Event<'_>) -> Delivery, in_time: impl Fn() -> bool) {
        if !first || !begin() {
            return;
        }
        let mut sent = 0;
        while in_time() && sent < SEL_PER_SMI && !SEL_FAILED.load(Ordering::Relaxed) {
            let Some(event) = next() else {
                break;
            };
            let delivery = match event {
                Some(record) => bmc(&Event::Mca(&record)),
                None => bmc(&Event::Probe),
            };
            done(event.is_none(), delivery);
            if delivery != Delivery::Sent {
                break;
            }
            sent += 1;
        }
        end();
    }

    #[inline(never)]
    fn begin() -> bool {
        if DELIVERING
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        if SEL_FAILED.load(Ordering::Relaxed) {
            if PROBE.load(Ordering::Acquire) == 1 {
                PROBE.store(3, Ordering::Release);
            }
            DELIVERING.store(false, Ordering::Release);
            return false;
        }
        true
    }

    #[inline(never)]
    fn next() -> Option<Option<Record>> {
        if let Some(record) = JOURNAL.peek() {
            return Some(Some(record));
        }
        PROBE
            .compare_exchange(1, 4, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
            .then_some(None)
    }

    #[inline(never)]
    fn done(probe: bool, delivery: Delivery) {
        match (probe, delivery) {
            (true, Delivery::Busy) => PROBE.store(1, Ordering::Release),
            (true, _) => PROBE.store(
                if delivery == Delivery::Sent { 2 } else { 3 },
                Ordering::Release,
            ),
            (false, Delivery::Busy) => {}
            (false, _) => JOURNAL.sent(),
        }
        match delivery {
            Delivery::Sent => RETRY.renew(),
            Delivery::Busy => {
                DEFERRED.fetch_add(1, Ordering::Relaxed);
            }
            Delivery::Failed => SEL_FAILED.store(true, Ordering::Relaxed),
        }
    }

    #[inline(never)]
    fn end() {
        DELIVERING.store(false, Ordering::Release);
    }

    #[cfg(test)]
    mod tests {
        use super::super::{AblError, Storm};
        use super::*;

        #[test]
        fn journal_preserves_first_evidence_and_reports_overflow() {
            let journal = Journal::new();
            for bank in 0..RECORDS as u32 + 3 {
                journal.push(Record {
                    bank,
                    status: 1 << 63,
                    ..Record::EMPTY
                });
            }
            assert_eq!(journal.dropped.load(Ordering::Relaxed), 3);
            journal
                .with(|s| {
                    assert_eq!(s.count, RECORDS);
                    assert_eq!(s.records[0].bank, 0);
                    assert_eq!(s.records[RECORDS - 1].bank, RECORDS as u32 - 1);
                })
                .unwrap();
            for bank in 0..SEL_PER_BOOT {
                assert_eq!(journal.peek().unwrap().bank, bank);
                assert_eq!(journal.peek().unwrap().bank, bank, "kept until sent");
                journal.sent();
            }
            assert!(journal.peek().is_none());
            assert!(!journal.waiting(), "the per-boot budget is spent");
            assert_eq!(
                journal.with(|s| s.count),
                Some(RECORDS),
                "delivery does not erase evidence"
            );
        }

        #[test]
        fn a_deferred_error_read_again_is_kept_once() {
            let journal = Journal::new();
            let deferred = Record {
                kind: Kind::Deferred,
                bank: 3,
                status: 1 << 63 | 1 << 44,
                ..Record::EMPTY
            };
            journal.push(deferred);
            journal.push(Record { cpu: 9, ..deferred });
            journal.push(Record {
                kind: Kind::Threshold,
                ..deferred
            });
            journal.push(Record {
                kind: Kind::Threshold,
                ..deferred
            });
            assert_eq!(journal.with(|s| s.count), Some(3));
        }

        #[test]
        fn contended_producer_drops_instead_of_waiting() {
            let journal = Journal::new();
            journal.with(|_| journal.push(Record::EMPTY)).unwrap();
            assert_eq!(journal.dropped.load(Ordering::Relaxed), 1);
            assert_eq!(journal.with(|s| s.count), Some(0));
        }

        static STATICS: std::sync::Mutex<()> = std::sync::Mutex::new(());

        #[test]
        fn delivery_is_bounded_per_smi_and_carries_the_rest_over() {
            let _statics = STATICS.lock().unwrap();
            for bank in 0..6 {
                JOURNAL.push(Record {
                    bank: 100 + bank,
                    status: 1 << 63,
                    ..Record::EMPTY
                });
            }
            let banks = |first, in_time: &dyn Fn() -> bool, delivery: Delivery| {
                let mut banks = std::vec::Vec::new();
                pass(
                    first,
                    |event| {
                        if let Event::Mca(record) = event
                            && record.bank >= 100
                        {
                            banks.push(record.bank);
                        }
                        delivery
                    },
                    in_time,
                );
                banks
            };
            let sent = Delivery::Sent;
            assert_eq!(banks(true, &|| true, sent).len(), 2);
            assert!(banks(false, &|| true, sent).is_empty());
            assert!(banks(false, &|| false, sent).is_empty());
            assert!(JOURNAL.waiting());
            assert_eq!(banks(true, &|| true, sent).len(), 2);
            let calls = core::cell::Cell::new(0);
            let in_time = || {
                calls.set(calls.get() + 1);
                calls.get() < 2
            };
            assert_eq!(banks(true, &in_time, sent).len(), 1);
            assert!(banks(true, &|| false, sent).is_empty());
            assert_eq!(banks(true, &|| true, Delivery::Busy).len(), 1);
            assert!(JOURNAL.waiting());
            assert_eq!(banks(true, &|| true, sent), [105]);
            assert!(!JOURNAL.waiting());
            JOURNAL.push(Record {
                bank: 106,
                status: 1 << 63,
                ..Record::EMPTY
            });
            DELIVERING.store(true, Ordering::Relaxed);
            assert!(banks(true, &|| true, sent).is_empty());
            DELIVERING.store(false, Ordering::Relaxed);
            assert_eq!(banks(true, &|| true, Delivery::Failed), [106]);
            JOURNAL.push(Record {
                bank: 107,
                status: 1 << 63,
                ..Record::EMPTY
            });
            assert!(banks(true, &|| true, sent).is_empty());
            SEL_FAILED.store(false, Ordering::Relaxed);
            assert_eq!(banks(true, &|| true, sent), [107]);
            assert!(!DELIVERING.load(Ordering::Relaxed));
        }

        #[test]
        fn a_block_is_its_hardware_instance_with_one_writer() {
            let thread = |apic_id| ras::Sharing {
                apic_id,
                ccx_shift: 4,
                node: 0,
            };
            let key = |sharing: ras::Sharing, ipid| sharing.key(ipid).unwrap();
            let (t0, sibling, other_core, other_ccx) =
                (thread(4), thread(5), thread(6), thread(0x14));
            let l3 = 0x07 << 48 | 0xb0 << 32 | 3;
            let blocks = Blocks::new();
            let reserved = blocks.reserve(key(t0, l3)).unwrap();
            assert!(
                blocks.reserve_within(key(other_core, l3), 1000).is_none(),
                "the CCX's other core waits"
            );
            assert_eq!(blocks.claim(key(t0, l3)), None, "not armed yet");
            blocks.publish(reserved, true);
            let alias = blocks.reserve_within(key(other_core, l3), 1000).unwrap();
            blocks.publish(alias, false);
            let foreign = blocks.reserve_within(key(other_ccx, l3), 1000).unwrap();
            blocks.publish(foreign, false);
            assert_eq!(blocks.len.load(Ordering::Relaxed), 1);
            assert_eq!(
                blocks.claim(key(other_ccx, l3)),
                None,
                "the same IPID in another CCX: not SMM's"
            );
            let claim = blocks.claim(key(other_core, l3)).unwrap();
            assert_eq!(blocks.claim(key(t0, l3)), None, "the alias has it");
            blocks.release(claim);
            assert_eq!(blocks.claim(key(t0, l3)), Some(claim));
            blocks.release(claim);
            let ls = 0x10 << 48 | 0xb0 << 32;
            let own = blocks.reserve(key(t0, ls)).unwrap();
            blocks.publish(own, true);
            assert_eq!(
                blocks.claim(key(sibling, ls)),
                None,
                "the sibling's own counter"
            );
            assert!(blocks.claim(key(t0, ls)).is_some());
            let umc = 0x96 << 32 | 0x0035_0f00;
            let armed = blocks.reserve(key(t0, umc)).unwrap();
            blocks.publish(armed, true);
            assert!(blocks.claim(key(thread(0x40), umc)).is_some());
        }

        #[test]
        fn a_full_table_arms_no_new_block() {
            let blocks = Blocks::new();
            let key = |n: u64| (3 << 32, 0x96 << 32 | n);
            for n in 0..BLOCKS as u64 {
                let reservation = blocks.reserve(key(n)).unwrap();
                blocks.publish(reservation, true);
            }
            assert!(blocks.reserve(key(BLOCKS as u64)).is_none());
            assert!(!blocks.arming.load(Ordering::Relaxed), "the lock is free");
            let again = blocks.reserve(key(0)).unwrap();
            blocks.publish(again, false);
        }

        #[test]
        fn diagnostics_only_return_registers_to_the_requesting_context() {
            use fstart_smm::save_state::Amd64Register::{Rax, Rcx, Rdx};
            use fstart_smm::{X86SaveState, X86SaveStateFormat};
            struct Cpu;
            impl MsrAccess for Cpu {
                fn read(&self, index: u32) -> u64 {
                    match index {
                        0xc0010120 => 1,
                        0xc0010121 | 0xc0010122 => 0,
                        _ => panic!("unexpected MSR"),
                    }
                }
                fn write(&self, _: u32, _: u64) {
                    panic!("diagnostics must not write MSRs");
                }
            }
            let mut memory = [0u8; 0x400];
            memory[0x2fc..0x300].copy_from_slice(&0x30064u32.to_le_bytes());
            let saved = unsafe {
                X86SaveState::from_top(memory.as_mut_ptr().add(0x400), X86SaveStateFormat::Amd64)
            };
            saved.write_amd64(Rax, DIAG_REQUEST).unwrap();
            saved.write_amd64(Rcx, 0).unwrap();
            saved.write_amd64(Rdx, 0xb3).unwrap();
            diagnostics(&Cpu, saved, TRIGGER, 0, 0);
            assert_eq!(saved.read_amd64(Rax), Ok(DIAG_REQUEST));
            saved.write_amd64(Rdx, 0xb2).unwrap();
            diagnostics(&Cpu, saved, TRIGGER, 0, 0);
            assert_eq!(saved.read_amd64(Rax), Ok(1));
            assert_eq!(saved.read_amd64(Rcx), Ok(0));
            assert_eq!(saved.read_amd64(Rdx), Ok(0));
        }

        struct Acpi(core::cell::RefCell<[u8; 0x400]>);
        impl Acpi {
            fn new() -> Self {
                Self(core::cell::RefCell::new([0; 0x400]))
            }
            fn get(&self, off: u32, width: usize) -> u32 {
                let bytes = self.0.borrow();
                (0..width).fold(0, |v, i| v | u32::from(bytes[off as usize + i]) << (8 * i))
            }
            fn put(&self, off: u32, width: usize, value: u32) {
                let mut bytes = self.0.borrow_mut();
                for i in 0..width {
                    bytes[off as usize + i] = (value >> (8 * i)) as u8;
                }
            }
        }
        impl Window for Acpi {
            fn read32(&self, off: u32) -> u32 {
                self.get(off, 4)
            }
            fn write32(&self, off: u32, value: u32) {
                self.put(off, 4, value)
            }
            fn read16(&self, off: u32) -> u16 {
                self.get(off, 2) as u16
            }
            fn write16(&self, off: u32, value: u16) {
                self.put(off, 2, value.into())
            }
            fn read8(&self, off: u32) -> u8 {
                self.get(off, 1) as u8
            }
            fn write8(&self, off: u32, value: u8) {
                self.put(off, 1, value.into())
            }
        }

        #[test]
        fn a_storm_polls_until_a_quiet_bucket() {
            let _statics = STATICS.lock().unwrap();
            let policy = Policy {
                storm: Storm {
                    smis: 2,
                    window_ms: 1000,
                    poll_ms: 1000,
                },
                ..Policy::THRESHOLDS
            };
            let acpi = Acpi::new();
            let timer = fch_smi::SMI_TIMER.offset;
            let periodic = |policy: &Policy, acpi: &Acpi, tick, held, reports: bool| {
                if reports {
                    JOURNAL.push(Record::EMPTY);
                    RETRY.renew();
                }
                let policy = Policy {
                    shared_bmc: true,
                    ..*policy
                };
                if let Some(action) = clock(&policy, tick, held) {
                    fch_smi::periodic(acpi, action);
                }
                if reports {
                    JOURNAL.with(|state| state.pending = state.count);
                }
            };
            periodic(&policy, &acpi, false, true, false);
            assert_eq!(acpi.get(timer, 2), 0, "no storm, no periodic SMI");
            STORM.store(true, Ordering::Release);
            periodic(&policy, &acpi, false, true, false);
            assert_eq!(acpi.get(timer, 2), 0x8000 | 1000);
            ACTIVITY.store(true, Ordering::Release);
            periodic(&policy, &acpi, true, true, false);
            assert!(STORM.load(Ordering::Acquire), "a poll counted errors");
            periodic(&policy, &acpi, true, false, false);
            assert!(STORM.load(Ordering::Acquire), "not every CPU polled");
            periodic(&policy, &acpi, true, true, false);
            assert!(STORM.load(Ordering::Acquire), "one quiet poll of two");
            let cpus = [&CPU_STATE[0], &CPU_STATE[1]];
            cpus.iter()
                .for_each(|cpu| cpu.store(TRIGGER | POLLING, Ordering::Relaxed));
            periodic(&policy, &acpi, true, true, false);
            assert!(!STORM.load(Ordering::Acquire), "a quiet bucket");
            assert!(PERIODIC.load(Ordering::Relaxed), "the CPUs still poll");
            cpus[0].store(TRIGGER, Ordering::Relaxed);
            periodic(&policy, &acpi, true, true, false);
            assert!(
                PERIODIC.load(Ordering::Relaxed),
                "a CPU has not switched back"
            );
            assert_eq!(acpi.get(timer, 2) & 0x8000, 0x8000);
            cpus[1].store(TRIGGER, Ordering::Relaxed);
            periodic(&policy, &acpi, true, true, false);
            assert!(!PERIODIC.load(Ordering::Relaxed));
            assert_eq!(acpi.get(timer, 2) & 0x8000, 0);
            periodic(&policy, &acpi, false, true, true);
            assert!(PERIODIC.load(Ordering::Relaxed));
            assert_eq!(acpi.get(timer, 2), 0x8000 | u32::from(RETRY_MS));
            STORM.store(true, Ordering::Release);
            periodic(&policy, &acpi, false, true, false);
            assert_eq!(acpi.get(timer, 2), 0x8000 | 1000);
            STORM.store(false, Ordering::Release);
            periodic(&policy, &acpi, true, true, false);
            assert!(!PERIODIC.load(Ordering::Relaxed));
            assert_eq!(acpi.get(timer, 2) & 0x8000, 0);
        }

        #[test]
        fn a_late_record_is_retried_without_another_smi() {
            let retry = Retry::new();
            assert!(retry.wants(false, false, false, false));
            retry.renew();
            assert!(retry.wants(true, true, true, true));
            assert!(!retry.wants(true, true, false, true));
            assert!(!retry.wants(false, false, false, true));
            assert!(!retry.wants(true, true, false, false));
            retry.renew();
            assert!(retry.wants(false, false, true, true));
            for _ in 1..RETRY_SMIS {
                assert!(retry.wants(true, true, true, true));
            }
            assert!(!retry.wants(true, true, true, true), "spent");
            assert!(!retry.wants(false, false, true, true), "until renewed");
            retry.renew();
            assert!(retry.wants(false, false, true, true));
        }

        #[test]
        fn a_dimm_map_out_has_no_abl_event_and_a_bist_failure_keeps_both_words() {
            let mapped_out = AblError::Dimm {
                event: 0x4001,
                socket: 1,
                channel: 11,
                dimm: 1,
                data_a: 0x2_0b01,
                data_b: 0,
            };
            assert_eq!(super::super::abl_event(&mapped_out), None);
            let bist = AblError::CcdBist {
                data_a: 0x0102_0304,
                data_b: 0x0a0b_0c0d,
            };
            assert_eq!(
                super::super::abl_event(&bist),
                Some((0x4065, 0x0102_0304, 0x0a0b_0c0d))
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bucket_takes_the_vendors_five_smis_per_second() {
        let storm = Storm::VENDOR;
        let mut bucket = Bucket::default();
        assert!((1..=20).all(|n| !bucket.hit(&storm, n * 200_000)));
        let mut bucket = Bucket::default();
        let hits: [bool; 5] = core::array::from_fn(|n| bucket.hit(&storm, 1 + n as u64 * 10_000));
        assert_eq!(hits, [false, false, false, false, true]);
        assert!(!bucket.hit(&storm, 60_000));
        let off = Storm { smis: 0, ..storm };
        assert!((0..100).all(|n| !Bucket::default().hit(&off, n)));
    }

    #[test]
    fn the_bucket_carries_the_time_below_a_leak_over() {
        let storm = Storm::VENDOR;
        let mut bucket = Bucket::default();
        let mut now = 1_000_000;
        for n in 0..1000 {
            assert!(!bucket.hit(&storm, now), "hit {n}");
            now += if n % 2 == 0 { 150_000 } else { 250_000 };
        }
    }

    #[test]
    fn the_bucket_leaks_before_it_takes_the_smi() {
        let storm = Storm::VENDOR;
        let mut bucket = Bucket::default();
        assert!(!bucket.hit(&storm, 1_000));
        assert!(!bucket.hit(&storm, 2_000));
        let hits: [bool; 5] =
            core::array::from_fn(|n| bucket.hit(&storm, 5_000_000 + n as u64 * 1_000));
        assert_eq!(hits, [false, false, false, false, true]);
    }
}
