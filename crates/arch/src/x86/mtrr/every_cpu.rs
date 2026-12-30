//! MTRR changes on every CPU at once, after MP.
use super::*;
use crate::x86::{cpu::msr::PAT, mp::MpHandle};
use core::{cell::Cell, sync::atomic::AtomicU8};

/// Where the CPUs of a rendezvous wait for each other, up to `MEETINGS` times.
///
/// Caching may be off at a meeting. So arriving is a plain store: a locked
/// access does not work then on Pineview (erratum AAR51). And each meeting has
/// cache lines of its own, which nobody has cached from the meeting before.
struct Meetings<const MEETINGS: usize> {
    arrived: [alloc::vec::Vec<AtomicU8>; MEETINGS],
}

/// Between the arrival bytes of a meeting and anything else.
const CACHE_LINE: usize = 64;

impl<const MEETINGS: usize> Meetings<MEETINGS> {
    fn new(cpus: usize) -> Self {
        let bytes = || (0..CACHE_LINE + cpus + CACHE_LINE).map(|_| AtomicU8::new(0));
        Self {
            arrived: core::array::from_fn(|_| bytes().collect()),
        }
    }

    fn attend(&self, cpu: u32) -> Attendee<'_> {
        Attendee {
            arrived: &self.arrived,
            cpu: cpu as usize,
            next: Cell::new(0),
        }
    }
}

/// One CPU on its way through the [`Meetings`].
struct Attendee<'a> {
    arrived: &'a [alloc::vec::Vec<AtomicU8>],
    cpu: usize,
    next: Cell<usize>,
}

impl Attendee<'_> {
    /// The arrival byte of each CPU at the next meeting.
    fn next(&self) -> &[AtomicU8] {
        let bytes = &self.arrived[self.next.replace(self.next.get() + 1)];
        &bytes[CACHE_LINE..bytes.len() - CACHE_LINE]
    }
}

impl InStep for Attendee<'_> {
    fn meet(&self) {
        let arrived = self.next();
        arrived[self.cpu].store(1, Ordering::Release);
        for other in arrived {
            while other.load(Ordering::Acquire) == 0 {
                core::hint::spin_loop();
            }
        }
    }

    /// A meeting after the flush, whose one store is flushed as well, at the
    /// latest when the CPUs meet next.
    unsafe fn flush_and_set_cr0(&self, cr0: x86::controlregs::Cr0) {
        let arrived = self.next().as_ptr_range();
        // SAFETY: the caller's contract for the caches and CR0. The store is to
        // this CPU's byte, and the loop reads those of all CPUs, at least one.
        unsafe {
            core::arch::asm!(
                "wbinvd",
                "mov byte ptr [{own}], 1",
                "clflush byte ptr [{own}]",
                "mfence",
                "2:",
                "cmp byte ptr [{other}], 0",
                "jne 3f",
                "pause",
                "jmp 2b",
                "3:",
                "inc {other}",
                "cmp {other}, {end}",
                "jne 2b",
                "mov cr0, {cr0}",
                own = in(reg) arrived.start.add(self.cpu),
                other = inout(reg) arrived.start => _,
                end = in(reg) arrived.end,
                cr0 = in(reg) cr0.bits(),
                options(nostack)
            );
        }
    }
}

/// This CPU can take part: it caches now, and has CLFLUSH and MFENCE for the
/// meeting after the flush.
fn ready() -> bool {
    const CLFLUSH: u32 = 1 << 19;
    const SSE2: u32 = 1 << 26;
    let features = CLFLUSH | SSE2;
    // SAFETY: ring 0.
    let cr0 = unsafe { x86::controlregs::cr0() };
    !cr0.contains(x86::controlregs::Cr0::CR0_CACHE_DISABLE)
        && crate::x86::cpuid(1).3 & features == features
}

/// One meeting before the change, and the five of [`change_mtrrs`].
const MEETINGS: usize = 6;

/// [`install_final_solution`] on every CPU, whatever each has in its MTRRs now.
/// Halts if an AP does not answer before that.
/// # Safety
/// RAM-stage BSP only, never CAR, with interrupts disabled on every CPU.
pub unsafe fn install_final_solution_on(
    mp: &MpHandle,
    wc: &[(u64, u64)],
) -> Result<(), ServiceError> {
    // SAFETY: ring 0, on a CPU with MTRRs.
    let caps = unsafe { Capabilities::current() };
    let plan = Plan::final_solution(caps, ram_ranges(), wc)?;
    plan.print();
    let differ = AtomicBool::new(false);
    let check = |_| {
        // SAFETY: as above.
        if !ready() || unsafe { Capabilities::current() } != caps {
            differ.store(true, Ordering::Release);
        }
    };
    check(0);
    mp.scope(|scope| scope.on_aps_or_halt(&check, 1_000_000));
    if differ.load(Ordering::Acquire) {
        fstart_log::error!("mtrr: a CPU cannot take the plan of the BSP");
        return Err(ServiceError::NotSupported);
    }
    let meetings = Meetings::<MEETINGS>::new(usize::from(mp.num_cpus()));
    mp.scope(|scope| {
        // SAFETY: the caller's contract, and every CPU does this.
        scope.rendezvous(&|cpu| unsafe { plan.write(&meetings.attend(cpu)) })
    });
    ROM_SLOT.store(0, Ordering::Release);
    FINAL_READY.store(true, Ordering::Release);
    Ok(())
}

struct Update {
    // Only previously disabled variable MTRRs are changed.
    writes: Vec<(u32, u64, u64), MAX_MTRRS>,
}

impl Update {
    fn build(
        caps: Capabilities,
        pairs: &[(u64, u64)],
        ranges: &[(u64, u64)],
    ) -> Result<Self, ServiceError> {
        if !(32..=52).contains(&caps.physical_bits)
            || !caps.write_combining
            || caps.variable_count > MAX_MTRRS
            || pairs.len() != caps.variable_count
        {
            return Err(ServiceError::NotSupported);
        }
        let physical = (caps.limit() - 1) & !0xfff;
        let occupied = pairs
            .iter()
            .copied()
            .filter(|(_, mask)| is_valid_mask(*mask))
            .map(|(base, mask)| {
                let size = (!(mask & physical) & physical) + 0x1000;
                let start = base & physical;
                let end = start.checked_add(size).ok_or(ServiceError::InvalidParam)?;
                if !size.is_power_of_two() || start & (size - 1) != 0 || end > caps.limit() {
                    return Err(ServiceError::InvalidParam);
                }
                Ok((start..end, decode_type(base)))
            })
            .collect::<Result<Vec<_, MAX_MTRRS>, ServiceError>>()?;
        let mut free = pairs
            .iter()
            .enumerate()
            .filter(|(_, (_, mask))| !is_valid_mask(*mask))
            .map(|(index, _)| index as u32);
        let mut writes = Vec::new();
        for &(base, size) in ranges.iter().filter(|(_, size)| *size != 0) {
            let end = base.checked_add(size).ok_or(ServiceError::InvalidParam)?;
            if base < ONE_MIB || base & 0xfff != 0 || end & 0xfff != 0 || end > caps.limit() {
                return Err(ServiceError::InvalidParam);
            }
            if occupied.iter().any(|(range, kind)| {
                base < range.end && range.start < end && *kind != MTRR_TYPE_WRITE_COMBINING
            }) {
                // UC wins over WC; WB/WC overlap is undefined. Never silently
                // install an ineffective or conflicting cache type.
                return Err(ServiceError::NotSupported);
            }
            if occupied
                .iter()
                .any(|(range, _)| range.start <= base && end <= range.end)
            {
                continue;
            }
            for (base, size) in chunks(base, size) {
                let index = free.next().ok_or(ServiceError::NotSupported)?;
                writes
                    .push((
                        index,
                        base | MTRR_TYPE_WRITE_COMBINING,
                        (!(size - 1) & physical) | VALID,
                    ))
                    .map_err(|_| ServiceError::NotSupported)?;
            }
        }
        Ok(Self { writes })
    }
}

/// Add exact, page-aligned prefetchable framebuffer apertures on every CPU.
/// Existing RAM, ROM, fixed MTRRs, PAT and vendor routing (including AMD
/// TOM2WB/RdDram/WrDram) are preserved. Failure to plan changes nothing.
///
/// # Safety
/// RAM-stage BSP only, never CAR. The caller owns MP dispatch, excludes
/// interrupts/asynchronous cache-policy writers, and guarantees these ranges
/// are allocated prefetchable memory, not side-effecting device registers.
/// Every online CPU must support MTRRs, have caching enabled, and still
/// participate in the supplied MP handle.
pub unsafe fn install_write_combining(
    ranges: impl IntoIterator<Item = (u64, u64)>,
    mp: &MpHandle,
) -> Result<(), ServiceError> {
    let mut requested: Vec<_, MAX_RANGES> = Vec::new();
    for range in ranges.into_iter().filter(|(_, size)| *size != 0) {
        requested
            .push(range)
            .map_err(|_| ServiceError::NotSupported)?;
    }
    if requested.is_empty() {
        return Ok(());
    }
    // SAFETY: ring 0, MTRRs supported, BSP owns cache-policy programming.
    let caps = unsafe { Capabilities::current() };
    if caps.variable_count > MAX_MTRRS {
        return Err(ServiceError::NotSupported);
    }
    let pairs: Vec<_, MAX_MTRRS> = (0..caps.variable_count as u32)
        .map(|index| unsafe { read_variable(index) })
        .collect();
    let default = unsafe { rdmsr(IA32_MTRR_DEF_TYPE) };
    if default & ENABLE == 0 {
        return Err(ServiceError::NotInitialized);
    }
    let update = Update::build(caps, &pairs, &requested)?;
    // Identity mappings use PAT entry 0 (WB). MTRR WC combined with PAT WB
    // is WC. Do not claim WC if the page-level policy would override it.
    let pat = (crate::x86::cpuid(1).3 & (1 << 16) != 0).then(|| unsafe { rdmsr(PAT.index()) });
    if pat.is_some_and(|pat| pat & 0xff != MTRR_TYPE_WRITE_BACK) {
        return Err(ServiceError::NotSupported);
    }
    let failed = AtomicBool::new(false);
    let participants = usize::from(mp.num_cpus());
    let meetings = Meetings::<MEETINGS>::new(participants);
    mp.scope(|scope| {
        scope.rendezvous(&|cpu| {
            let others = meetings.attend(cpu);
            // Preflight every CPU before any CPU changes its cache state.
            let matches = unsafe {
                Capabilities::current() == caps
                    && rdmsr(IA32_MTRR_DEF_TYPE) == default
                    && ready()
                    && (crate::x86::cpuid(1).3 & (1 << 16) != 0) == pat.is_some()
                    && pat.is_none_or(|pat| rdmsr(PAT.index()) == pat)
                    && pairs
                        .iter()
                        .enumerate()
                        .all(|(index, pair)| read_variable(index as u32) == *pair)
            };
            if !matches {
                failed.store(true, Ordering::Release);
            }
            others.meet();
            if failed.load(Ordering::Acquire) || update.writes.is_empty() {
                return;
            }
            // SAFETY: every CPU agreed on the same immutable plan, and the
            // change takes them through it together.
            unsafe {
                change_mtrrs(default, &others, || {
                    for &(index, base, mask) in &update.writes {
                        wrmsr(IA32_MTRR_PHYSMASK0 + 2 * index, 0);
                        wrmsr(IA32_MTRR_PHYSBASE0 + 2 * index, base);
                        wrmsr(IA32_MTRR_PHYSMASK0 + 2 * index, mask);
                    }
                });
                if update
                    .writes
                    .iter()
                    .any(|&(index, base, mask)| read_variable(index) != (base, mask))
                {
                    failed.store(true, Ordering::Release);
                }
            }
        })
    });
    if failed.load(Ordering::Acquire) {
        return Err(ServiceError::HardwareError);
    }
    for (base, size) in requested {
        fstart_log::info!(
            "mtrr: WC {:#x}..{:#x}, verified on {} CPUs",
            base,
            base + size,
            participants
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    fn caps(count: usize) -> Capabilities {
        Capabilities {
            variable_count: count,
            physical_bits: 40,
            fixed: true,
            write_combining: true,
        }
    }
    #[test]
    fn nobody_leaves_a_meeting_before_all_arrived() {
        const CPUS: u32 = 70;
        let meetings = Meetings::<3>::new(CPUS as usize);
        let there = [const { AtomicUsize::new(0) }; 3];
        std::thread::scope(|scope| {
            for cpu in 0..CPUS {
                let (meetings, there) = (&meetings, &there);
                scope.spawn(move || {
                    let others = meetings.attend(cpu);
                    for arrived in there {
                        arrived.fetch_add(1, Ordering::AcqRel);
                        others.meet();
                        assert_eq!(arrived.load(Ordering::Acquire), CPUS as usize);
                    }
                });
            }
        });
    }
    fn pair(base: u64, size: u64, kind: u64) -> (u64, u64) {
        (base | kind, (!(size - 1) & ((1 << 40) - 0x1000)) | VALID)
    }
    #[test]
    fn preserves_ram_and_rom_using_only_disabled_slots() {
        let pairs = [
            pair(0, 0x80000000, 6),
            (0, 0),
            pair(0xff000000, 0x1000000, 5),
            (0, 0),
        ];
        let update = Update::build(caps(4), &pairs, &[(0xe0000000, 0x10000000)]).unwrap();
        let (base, mask) = pair(0xe0000000, 0x10000000, 1);
        assert_eq!(update.writes.as_slice(), &[(1, base, mask)]);
    }
    #[test]
    fn exact_decomposition_does_not_round_wc_into_adjacent_registers() {
        let update = Update::build(caps(2), &[(0, 0); 2], &[(0xe0200000, 0x600000)]).unwrap();
        let (a, b) = pair(0xe0200000, 0x200000, 1);
        let (c, d) = pair(0xe0400000, 0x400000, 1);
        assert_eq!(update.writes.as_slice(), &[(0, a, b), (1, c, d)]);
        assert!(Update::build(caps(1), &[(0, 0)], &[(0xe0200000, 0x600000)]).is_err());
    }
    #[test]
    fn rejects_conflicts_unsupported_wc_and_invalid_spans() {
        for kind in [0, 5, 6] {
            assert!(
                Update::build(
                    caps(2),
                    &[pair(0xe0000000, 0x10000000, kind), (0, 0)],
                    &[(0xe0000000, 0x1000000)]
                )
                .is_err()
            );
        }
        let no_wc = Capabilities {
            write_combining: false,
            ..caps(1)
        };
        assert!(Update::build(no_wc, &[(0, 0)], &[(0xe0000000, 0x1000000)]).is_err());
        for range in [
            (0xe0000001, 0x1000),
            (0xe0000000, 0x1001),
            (0, 0x1000),
            (u64::MAX - 0xfff, 0x2000),
        ] {
            assert!(Update::build(caps(1), &[(0, 0)], &[range]).is_err());
        }
    }
    #[test]
    fn already_wc_needs_no_free_mtrrs() {
        assert!(
            Update::build(
                caps(1),
                &[pair(0xe0000000, 0x10000000, 1)],
                &[(0xe0000000, 0x1000000)]
            )
            .unwrap()
            .writes
            .is_empty()
        );
    }
}
