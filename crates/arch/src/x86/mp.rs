//! x86 Multi-Processor initialization and scoped work dispatch.
//!
//! This crate brings up Application Processors (APs) on x86 via the
//! standard INIT + SIPI protocol, runs a configurable flight plan for
//! CPU and SMM initialization, then provides a scoped work dispatch
//! API modelled after [`std::thread::scope`].
//!
//! # Architecture
//!
//! ```text
//!                         ┌──────────────┐
//!                         │  mp_init()   │
//!                         └──────┬───────┘
//!                                │
//!            ┌───────────────────┼───────────────────┐
//!            │                   │                   │
//!     pre_mp_init()       copy SIPI trampoline     mirror MTRRs
//!            │                   │                   │
//!            └───────────────────┼───────────────────┘
//!                                │
//!                        send INIT + SIPI
//!                                │
//!                    ┌───────────┴────────────┐
//!                    │  Flight plan (barriered │
//!                    │  steps for BSP + APs)   │
//!                    └───────────┬────────────┘
//!                                │
//!                         APs → mailbox spin
//!                                │
//!                    ┌───────────┴────────────┐
//!                    │     MpHandle           │
//!                    │  ├── scope()           │
//!                    │  │   ├── broadcast()   │
//!                    │  │   ├── scatter()     │
//!                    │  │   └── run_on()      │
//!                    │  └── park_aps()        │
//!                    └────────────────────────┘
//! ```
//!
//! # Scoped closures
//!
//! The [`MpHandle::scope`] method provides structured concurrency:
//! closures dispatched within a scope can safely borrow from the
//! caller's stack frame, because the scope waits for all APs to
//! complete before returning.  No `alloc`, no `Box`, no `dyn` —
//! closures are type-erased via monomorphized trampolines at zero cost.
//!
//! ```ignore
//! let timing = compute_timing(&spd);
//! mp.scope(|s| {
//!     s.broadcast(&|| program_msrs(&timing));  // borrows &timing
//! });
//! // timing still valid, all CPUs configured
//! ```

#![cfg_attr(
    not(any(feature = "alloc", test)),
    expect(dead_code, reason = "the MP bring-up needs alloc")
)]

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicUsize, Ordering, fence};

use crate::x86::lapic::Lapic;

#[cfg(not(rust_analyzer))]
mod sipi_blob {
    include!(concat!(env!("OUT_DIR"), "/sipi_trampoline.rs"));
}

#[cfg(rust_analyzer)]
mod sipi_blob {
    pub const TRAMPOLINE: &[u8] = &[];
    pub const CR3_OFFSET: usize = 0;
    pub const ENTRY_OFFSET: usize = 0;
    pub const STACK_BASE_OFFSET: usize = 0;
    pub const STACK_SIZE_OFFSET: usize = 0;
    pub const AP_LIMIT_OFFSET: usize = 0;
    pub const AP_COUNTER_OFFSET: usize = 0;
}

// ---------------------------------------------------------------------------
// Traits
// ---------------------------------------------------------------------------

/// x86 CPU vendor identified by CPUID leaf 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuVendor {
    /// GenuineIntel.
    Intel,
    /// AuthenticAMD.
    Amd,
    /// Any other vendor string.
    Other,
}

/// CPU identity used to select a model driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuIdentity {
    /// CPUID vendor.
    pub vendor: CpuVendor,
    /// CPUID.1:EAX family/model/stepping signature.
    pub signature: u32,
}

impl CpuIdentity {
    /// Identify the currently running x86 CPU.
    pub fn current() -> Self {
        let (_, ebx, ecx, edx) = crate::x86::cpuid(0);
        let vendor = if ebx == 0x756e_6547 && edx == 0x4965_6e69 && ecx == 0x6c65_746e {
            CpuVendor::Intel
        } else if ebx == 0x6874_7541 && edx == 0x6974_6e65 && ecx == 0x444d_4163 {
            CpuVendor::Amd
        } else {
            CpuVendor::Other
        };
        let (signature, _, _, _) = crate::x86::cpuid(1);
        Self { vendor, signature }
    }

    /// CPUID family value with extended family folded in.
    pub const fn family(self) -> u32 {
        ((self.signature >> 8) & 0x0f) + ((self.signature >> 20) & 0xff)
    }

    /// CPUID model value with extended model folded in.
    pub const fn model(self) -> u32 {
        ((self.signature >> 4) & 0x0f) + ((self.signature >> 12) & 0xf0)
    }
}

/// One CPUID match entry for a CPU model driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuIdMatch {
    /// Required vendor.
    pub vendor: CpuVendor,
    /// Signature value after applying [`Self::mask`].
    pub signature: u32,
    /// Signature bits that must match.
    pub mask: u32,
}

impl CpuIdMatch {
    /// Match all signature bits.
    pub const EXACT_MASK: u32 = 0xffff_ffff;
    /// Ignore stepping bits.
    pub const ALL_STEPPINGS_MASK: u32 = 0xffff_fff0;

    /// Return true if this entry matches `identity`.
    pub fn matches(self, identity: CpuIdentity) -> bool {
        self.vendor == identity.vendor
            && (identity.signature & self.mask) == (self.signature & self.mask)
    }
}

/// Imperative CPU model driver.
///
/// This is the Rust equivalent of coreboot's `struct cpu_driver`: generic MP
/// bringup identifies each CPU, finds a matching driver, and calls the driver
/// to perform model-specific MSR/MTRR/cache/microcode work.
pub trait CpuDriver: Send + Sync {
    /// Human-readable CPU model name.
    fn name(&self) -> &'static str;

    /// CPUID match table for this driver.
    fn id_table(&self) -> &'static [CpuIdMatch];

    /// Called on *every* logical CPU before [`Self::init_cpu`].
    ///
    /// Implement vendor-specific microcode loading here, or read-only
    /// verification for drivers that load via [`Self::sipi_microcode`].
    /// Generic MP code does not know Intel, AMD, or any update format.
    fn update_microcode(&self) {}

    /// Called on *every* logical CPU after AP bringup.
    ///
    /// Configure model-specific MSRs here: C-state config, SpeedStep/EIST,
    /// thermal monitoring, VMX feature control, AMD PSP-related MSRs, etc.
    fn init_cpu(&self);

    /// BSP-only: called before SIPI, after LAPIC setup.
    fn pre_mp_init(&self) {}

    /// BSP-only, before any AP starts: install the BSP's final cache policy
    /// and return the MSR writes every AP replays with caching disabled.
    ///
    /// The default installs the architectural MTRR solution and mirrors the
    /// MTRRs and PAT. AMD drivers keep their own fixed-MTRR DRAM routing.
    fn sipi_msrs(&self) -> Result<crate::x86::mtrr::SipiMsrs, MpError> {
        default_sipi_msrs()
    }

    /// Bits every AP sets in its own MSR while it replays
    /// [`Self::sipi_msrs`].
    fn sipi_unlock(&self) -> Option<SipiUnlock> {
        None
    }

    /// Prepared microcode patch for the SIPI trampoline, loaded on each AP
    /// before MTRR replay and before enabling caching.
    ///
    /// Generic MP code does not parse vendor update formats: drivers select and
    /// prepare the patch inside this hook (updating the BSP first if needed,
    /// before [`Self::sipi_msrs`] snapshots the final MTRRs). Called only on
    /// Intel CPUs.
    fn sipi_microcode(&self) -> Option<SipiMicrocode<'_>> {
        None
    }

    /// BSP-only: called after all CPUs are initialized and APs are parked.
    fn post_mp_init(&self) {}

    /// BSP-only: the logical CPUs the package has enabled, when the model
    /// reports them better than `CPUID.1:EBX[23:16]` (coreboot
    /// `mp_ops.get_cpu_count`). On Nehalem and later that field is the
    /// addressable APIC-ID span, not the number of threads.
    fn logical_cpu_count(&self) -> Option<u16> {
        None
    }

    /// Return true if this driver supports `identity`.
    fn matches(&self, identity: CpuIdentity) -> bool {
        self.id_table().iter().any(|id| id.matches(identity))
    }
}

/// Validated microcode payload prepared for the `.code32` SIPI trampoline.
///
/// The payload is non-empty, 16-byte aligned, starts above zero, and lies
/// entirely below 4 GiB so the trampoline can pass its address to
/// `IA32_BIOS_UPDT_TRIG` without paging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SipiMicrocode<'a> {
    data: &'a [u8],
    revision: u32,
}

impl<'a> SipiMicrocode<'a> {
    /// Validate a borrowed microcode payload for the `.code32` SIPI trampoline.
    pub fn new(data: &'a [u8], revision: u32) -> Option<Self> {
        let start = data.as_ptr() as usize;
        if data.is_empty() || start == 0 || start & 15 != 0 {
            return None;
        }
        let end = start.checked_add(data.len())?;
        u32::try_from(start).ok()?;
        u32::try_from(end.checked_sub(1)?).ok()?;
        Some(Self { data, revision })
    }

    fn address(self) -> u32 {
        self.data.as_ptr() as usize as u32
    }
}

#[cfg(any(feature = "alloc", test))]
struct SipiReplay<'a> {
    msrs: &'a [crate::x86::mtrr::MsrEntry],
    unlock: Option<SipiUnlock>,
    microcode: Option<SipiMicrocode<'a>>,
}

/// Bits of an MSR that make others of [`CpuDriver::sipi_msrs`] writable: the
/// SIPI trampoline sets them in the AP's own value before the replay and
/// clears them afterwards, as for SYSCFG.MtrrFixDramModEn and the fixed
/// MTRRs' RdDram/WrDram bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SipiUnlock {
    msr: u32,
    bits: u32,
    post_set: u32,
    post_test: u32,
    post_then: u32,
}
impl SipiUnlock {
    /// `field` of `msr`; the trampoline handles the low 32 bits only.
    pub const fn new<R: tock_registers::RegisterLongName>(
        msr: crate::x86::cpu::msr::Msr<R>,
        field: tock_registers::fields::FieldValue<u64, R>,
    ) -> Self {
        let bits = field.value;
        assert!(bits != 0 && bits >> 32 == 0);
        Self {
            msr: msr.index(),
            bits: bits as u32,
            post_set: 0,
            post_test: 0,
            post_then: 0,
        }
    }

    /// Update the AP's OWN value after replay, still with caching off:
    /// clear the modification gate, OR `set`, and OR `then` if any `test`
    /// bit is set. This avoids copying BSP-only/reserved MSR state to APs
    /// (AMD Rs: DRAM routing enables, conditional TOM2 write-back).
    pub const fn with_post_replay<R: tock_registers::RegisterLongName>(
        mut self,
        set: tock_registers::fields::FieldValue<u64, R>,
        test: tock_registers::fields::FieldValue<u64, R>,
        then: tock_registers::fields::FieldValue<u64, R>,
    ) -> Self {
        assert!((set.value | test.value | then.value) >> 32 == 0);
        assert!((set.value | then.value) & self.bits as u64 == 0);
        self.post_set = set.value as u32;
        self.post_test = test.value as u32;
        self.post_then = then.value as u32;
        self
    }
}

fn default_sipi_msrs() -> Result<crate::x86::mtrr::SipiMsrs, MpError> {
    // SAFETY: BSP-only, called by MP init before any AP starts.
    unsafe { crate::x86::mtrr::snapshot_for_sipi() }.map_err(|_| MpError::CacheabilitySetupFailed)
}

/// Generic x86 CPU driver used by virtual boards until model-specific MSR
/// programming is needed.
pub struct GenericX86CpuDriver;

impl CpuDriver for GenericX86CpuDriver {
    fn name(&self) -> &'static str {
        "generic-x86"
    }

    fn id_table(&self) -> &'static [CpuIdMatch] {
        &[]
    }

    fn matches(&self, _identity: CpuIdentity) -> bool {
        true
    }

    fn init_cpu(&self) {}
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// CPU-only MP initialization configuration. Chipset SMM installation is
/// ordinary post-MP platform code using the returned [`MpHandle`].
pub struct MpConfig<'a> {
    pub cpu_drivers: &'a [&'a dyn CpuDriver],
    /// System-wide number of online CPUs, including the BSP. The platform
    /// supplies discovery, like coreboot's `mp_ops.get_cpu_count`.
    pub num_cpus: u16,
    /// Capacity of the platform's per-CPU storage and embedded SMM image.
    pub max_cpus: u16,
}

/// Errors from MP initialization.
#[derive(Debug)]
pub enum MpError {
    /// A system CPU count or capacity must include at least the BSP.
    NoCpus,
    /// The requested total CPU capacity exceeds the static MP limit.
    TooManyCpus { requested: u16, supported: u16 },
    /// Hardware reports or starts more CPUs than the configured storage can hold.
    HardwareCpuCountExceedsCapacity { reported: u32, capacity: u32 },
    /// No APs responded to INIT+SIPI within the timeout.
    NoApsResponded,
    /// Fewer APs than expected checked in.
    PartialBringup { expected: u16, actual: u16 },
    /// The complete BSP cacheability solution could not be installed/mirrored.
    CacheabilitySetupFailed,
    /// The platform's AP release (instead of INIT/SIPI) failed.
    PlatformLaunchFailed(u32),
    /// SIPI trampoline placement failed.
    TrampolinePlacementFailed,
    /// No CPU driver matched one or more CPUs.
    UnsupportedCpu,
    /// A platform prerequisite (e.g. SMM relocation) failed before CPU init.
    PlatformSetupFailed,
}

// ---------------------------------------------------------------------------
// Mailbox — per-AP communication slot
// ---------------------------------------------------------------------------

/// Mailbox states.
const MB_IDLE: usize = 0;

/// Per-AP mailbox for work dispatch.  Cache-line aligned to prevent
/// false sharing between adjacent mailboxes on different CPUs.
#[repr(C, align(64))]
struct ApMailbox {
    /// 0 = idle.  Non-zero = trampoline function pointer ("go" signal).
    func: AtomicUsize,
    /// Raw data pointer (argument to trampoline).
    data: AtomicUsize,
    /// Hardware LAPIC ID recorded by this AP; its mailbox slot determines
    /// the 1-based firmware CPU index.
    cpu_index: AtomicUsize,
}

impl ApMailbox {
    const fn new() -> Self {
        Self {
            func: AtomicUsize::new(MB_IDLE),
            data: AtomicUsize::new(0),
            cpu_index: AtomicUsize::new(0),
        }
    }
}

/// Architectural default SMBASE used before SMM relocation.
pub const SMM_DEFAULT_SMBASE: u64 = 0x30000;
/// Architectural SMM entry address for the default SMBASE.
pub const SMM_DEFAULT_ENTRY: u64 = SMM_DEFAULT_SMBASE + fstart_smm::layout::SMM_ENTRY_OFFSET;
/// Temporary stack top for the default-SMRAM entry stub.
pub const SMM_DEFAULT_ENTRY_STACK_TOP: u64 = SMM_DEFAULT_SMBASE + 0x7000;
/// Architectural 64 KiB SMM "AB segment" around the default SMBASE: the entry
/// stub, its stack and the relocation identity tables are written here while
/// SMM relocates. Platforms must exclude it from OS-visible RAM on every path
/// that re-runs MP/SMM init, including an S3 resume.
pub const SMM_DEFAULT_ASEG: (u64, u64) = (SMM_DEFAULT_SMBASE, SMM_DEFAULT_SMBASE + 0x1_0000);

/// Heap-allocated AP mailbox slice, published once MP init sizes it for the
/// current platform. One slot per AP (index 0 = AP #1, etc.).
static MAILBOX_PTR: AtomicPtr<ApMailbox> = AtomicPtr::new(core::ptr::null_mut());
static MAILBOX_LEN: AtomicUsize = AtomicUsize::new(0);

fn mailboxes() -> &'static [ApMailbox] {
    let len = MAILBOX_LEN.load(Ordering::Acquire);
    if len == 0 {
        return &[];
    }
    let ptr = MAILBOX_PTR.load(Ordering::Acquire);
    // SAFETY: `ensure_ap_storage` writes `MAILBOX_PTR` with a leaked slice of
    // at least `len` initialized `ApMailbox` entries before publishing `len`.
    unsafe { core::slice::from_raw_parts(ptr, len) }
}

const AP_STACK_SIZE: usize = 4 * 1024;

#[repr(C, align(16))]
struct ApStack([u8; AP_STACK_SIZE]);

static AP_STACKS_PTR: AtomicPtr<ApStack> = AtomicPtr::new(core::ptr::null_mut());
static AP_STACKS_LEN: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(feature = "alloc", test))]
fn ensure_ap_storage(max_aps: usize) -> Result<(), MpError> {
    if max_aps == 0 {
        return Ok(());
    }
    if MAILBOX_LEN.load(Ordering::Acquire) < max_aps {
        let mut mbs = alloc::vec::Vec::with_capacity(max_aps);
        for _ in 0..max_aps {
            mbs.push(ApMailbox::new());
        }
        let leaked = alloc::boxed::Box::leak(mbs.into_boxed_slice());
        MAILBOX_PTR.store(leaked.as_mut_ptr(), Ordering::Release);
        MAILBOX_LEN.store(leaked.len(), Ordering::Release);
    } else {
        for mb in &mailboxes()[..max_aps] {
            mb.func.store(MB_IDLE, Ordering::Release);
            mb.data.store(0, Ordering::Relaxed);
            mb.cpu_index.store(0, Ordering::Release);
        }
    }
    if AP_STACKS_LEN.load(Ordering::Acquire) < max_aps {
        let layout = alloc::alloc::Layout::array::<ApStack>(max_aps)
            .map_err(|_| MpError::TrampolinePlacementFailed)?;
        // SAFETY: `max_aps > 0` and `ApStack` is non-zero-sized; `alloc_zeroed`
        // allocates 16-byte-aligned zeroed stack memory without touching the
        // BSP stack. The allocation lives for the lifetime of the stage.
        let ptr = unsafe { alloc::alloc::alloc_zeroed(layout) as *mut ApStack };
        if ptr.is_null() {
            return Err(MpError::TrampolinePlacementFailed);
        }
        AP_STACKS_PTR.store(ptr, Ordering::Release);
        AP_STACKS_LEN.store(max_aps, Ordering::Release);
    }
    Ok(())
}

/// Atomic counter: number of APs that have checked in.
static AP_COUNT: AtomicUsize = AtomicUsize::new(0);

/// APs that reached Rust after their trampoline/cache replay. Platform
/// launchers may serialize first reset releases against this counter; it
/// does not mean CPU-driver initialization or the flight plan has finished.
pub fn ap_checkins() -> u16 {
    AP_COUNT.load(Ordering::Acquire) as u16
}

/// Flag: tells APs to enter the mailbox loop (vs flight plan).
static AP_IN_MAILBOX_LOOP: AtomicU8 = AtomicU8::new(0);

/// Total logical CPUs brought online by the most recent MP init.
static ONLINE_CPUS: AtomicUsize = AtomicUsize::new(1);
/// BSP's hardware ID, captured before releasing APs (zero before MP init).
static BSP_APIC_ID: AtomicUsize = AtomicUsize::new(0);
static BSP_X2APIC: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Flight plan (internal)
// ---------------------------------------------------------------------------

/// One step of the flight plan (coreboot's `mp_flight_record`).
///
/// Every step is barriered: APs announce their arrival and wait, the BSP
/// waits for all of them, runs [`bsp`](Self::bsp), then releases the barrier
/// and the APs run [`ap`](Self::ap). Sides without work keep the defaults.
trait FlightStep: Sync {
    fn bsp(&self) {}
    fn ap(&self) {}
}

/// Every CPU identifies itself and runs the matching CPU driver.
struct CpuInit;
impl FlightStep for CpuInit {
    fn bsp(&self) {
        cpu_init();
    }
    fn ap(&self) {
        cpu_init();
    }
}

/// APs park in the mailbox loop; the BSP continues.
struct ParkAps;
impl FlightStep for ParkAps {
    fn ap(&self) {
        ap_mailbox_loop();
    }
}

const FLIGHT_PLAN: &[&dyn FlightStep] = &[&CpuInit, &ParkAps];
const MAX_FLIGHT_STEPS: usize = FLIGHT_PLAN.len();

/// Per-step rendezvous state, reset by the BSP before APs start.
struct StepSync {
    /// 0 = APs blocked, 1 = APs may proceed.
    barrier: AtomicUsize,
    /// Number of APs that have reached this step.
    cpus_entered: AtomicUsize,
}

static STEP_SYNC: [StepSync; MAX_FLIGHT_STEPS] = [const {
    StepSync {
        barrier: AtomicUsize::new(0),
        cpus_entered: AtomicUsize::new(0),
    }
}; MAX_FLIGHT_STEPS];

// ---------------------------------------------------------------------------
// Trampoline types used by the flight plan
// ---------------------------------------------------------------------------

/// The configuration of the running [`mp_init`], published for the
/// monomorphic `fn()` flight-plan callbacks that APs execute.
///
/// Set before any AP starts and cleared before `mp_init` returns, so the
/// borrowed CPU drivers outlive every access through it.
static MP_CONFIG: AtomicPtr<MpConfig<'static>> = AtomicPtr::new(core::ptr::null_mut());
static CPU_INIT_ERRORS: AtomicUsize = AtomicUsize::new(0);
static DEFER_MODEL_INIT: AtomicBool = AtomicBool::new(false);

fn publish_config(config: &MpConfig<'_>) {
    MP_CONFIG.store(
        core::ptr::from_ref(config)
            .cast_mut()
            .cast::<MpConfig<'static>>(),
        Ordering::Release,
    );
}

fn clear_mp_globals() {
    MP_CONFIG.store(core::ptr::null_mut(), Ordering::Release);
}

fn active_config() -> Option<&'static MpConfig<'static>> {
    let config = MP_CONFIG.load(Ordering::Acquire);
    // SAFETY: published by `publish_config()` from a borrow that `mp_init`
    // keeps alive until it clears the pointer; the callee never outlives it.
    (!config.is_null()).then(|| unsafe { &*config })
}

fn load_cpu_drivers() -> &'static [&'static dyn CpuDriver] {
    active_config().map_or(&[], |config| config.cpu_drivers)
}

fn find_cpu_driver(identity: CpuIdentity) -> Option<&'static dyn CpuDriver> {
    load_cpu_drivers()
        .iter()
        .copied()
        .find(|driver| driver.matches(identity))
}

fn cpu_init() {
    let identity = CpuIdentity::current();
    if let Some(driver) = find_cpu_driver(identity) {
        fstart_log::debug!(
            "cpu: init cpu{} with {} (family {:#x} model {:#x})",
            current_cpu_index(),
            driver.name(),
            identity.family(),
            identity.model(),
        );
        driver.update_microcode();
        if !DEFER_MODEL_INIT.load(Ordering::Relaxed) {
            driver.init_cpu();
        }
    } else {
        let vendor = match identity.vendor {
            CpuVendor::Intel => "Intel",
            CpuVendor::Amd => "AMD",
            CpuVendor::Other => "other",
        };
        fstart_log::error!(
            "cpu: no driver for cpu{} vendor {} signature {:#x}",
            current_cpu_index(),
            vendor,
            identity.signature,
        );
        CPU_INIT_ERRORS.fetch_add(1, Ordering::AcqRel);
    }
}

fn pre_mp_cpu_drivers(drivers: &[&dyn CpuDriver]) {
    for driver in drivers {
        driver.pre_mp_init();
    }
}

fn post_mp_cpu_drivers(drivers: &[&dyn CpuDriver]) {
    for driver in drivers {
        driver.post_mp_init();
    }
}

/// AP mailbox loop — the terminal flight plan step for APs.
fn ap_mailbox_loop() {
    AP_IN_MAILBOX_LOOP.store(1, Ordering::Release);

    // Determine our CPU index from the AP counter.
    // (Each AP atomically claimed an index during bringup.)
    // We find our mailbox by reading the cpu_index stored in each slot.
    let my_index = current_cpu_index();
    let mbs = mailboxes();
    if my_index == 0 || my_index as usize > mbs.len() {
        // BSP or invalid — shouldn't be in the mailbox loop.
        return;
    }
    let mb = &mbs[my_index as usize - 1]; // AP indices are 1-based

    loop {
        let func_ptr = mb.func.load(Ordering::Acquire);
        if func_ptr == MB_IDLE {
            core::hint::spin_loop();
            continue;
        }

        // Read the data pointer (guaranteed visible by Acquire on func).
        let data_ptr = mb.data.load(Ordering::Relaxed);

        // Call the trampoline.
        // SAFETY: BSP wrote a valid trampoline fn pointer and data
        // pointer.  The scope guarantees the data is alive.
        let trampoline: fn(*const (), u32) = unsafe { core::mem::transmute(func_ptr) };
        trampoline(data_ptr as *const (), my_index);

        // Signal completion by clearing the func slot.
        mb.func.store(MB_IDLE, Ordering::Release);
    }
}

/// Read the current CPU's logical index from a thread-local variable.
///
/// During AP bringup, each AP stores its index. The BSP is always 0.
/// For now, we use the LAPIC ID as a proxy and map it via the AP
/// assignment order.
pub fn current_cpu_index() -> u32 {
    let lapic = Lapic::from_msr();
    let id = lapic.id();
    // Search mailboxes for our LAPIC ID.
    // During bringup, we store the LAPIC ID in cpu_index.
    // BSP always has index 0.
    if Lapic::is_bsp() {
        return 0;
    }
    for (i, mb) in mailboxes().iter().enumerate() {
        if mb.cpu_index.load(Ordering::Relaxed) == id as usize {
            return (i + 1) as u32; // 1-based AP index
        }
    }
    // Fallback: use raw LAPIC ID (not ideal but won't crash).
    id
}

// ---------------------------------------------------------------------------
// AP entry point (called from SIPI trampoline)
// ---------------------------------------------------------------------------

/// The BSP's IDTR, loaded by every AP.
#[cfg(target_arch = "x86_64")]
static mut BSP_IDTR: [u16; 5] = [0; 5];

/// C-callable AP entry point.  The SIPI trampoline jumps here after
/// entering 64-bit long mode with a valid stack.
///
/// `index` is the 0-based AP ordinal (first AP to check in = 0, etc.).
///
/// # Safety
///
/// Called from assembly with a valid stack and identity-mapped page tables.
#[unsafe(no_mangle)]
pub extern "C" fn fstart_ap_entry(index: u32) -> ! {
    // Share the BSP's exception handlers: a faulting AP reports instead of
    // triple-faulting the machine.
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the BSP stored its live IDTR before releasing any AP.
    unsafe {
        core::arch::asm!("lidt [{}]", in(reg) core::ptr::addr_of!(BSP_IDTR), options(readonly, nostack));
    }
    // Enable the local APIC and use the same identity width as the BSP.
    if BSP_X2APIC.load(Ordering::Acquire) && !Lapic::enable_x2apic() {
        crate::x86::boot::halt();
    }
    let lapic = Lapic::from_msr();
    lapic.enable();
    lapic.setup_virtual_wire(false);

    // Store our LAPIC ID in the mailbox so BSP can identify us.
    let ap_slot = index as usize;
    if let Some(mb) = mailboxes().get(ap_slot) {
        mb.cpu_index.store(lapic.id() as usize, Ordering::Release);
    }

    // Increment the global AP counter — BSP is waiting for this.
    AP_COUNT.fetch_add(1, Ordering::Release);

    // Walk the flight plan.
    for (step, sync) in FLIGHT_PLAN.iter().zip(STEP_SYNC.iter()) {
        // Signal that we've reached this step.
        sync.cpus_entered.fetch_add(1, Ordering::Release);

        // Wait for the barrier (BSP releases it after all APs check in).
        while sync.barrier.load(Ordering::Acquire) == 0 {
            core::hint::spin_loop();
        }

        step.ap();
    }

    // If we get past the flight plan, enter the mailbox loop.
    ap_mailbox_loop();

    // Should never reach here.
    loop {
        // SAFETY: HLT is always safe — just stops until next interrupt.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

// ---------------------------------------------------------------------------
// mp_init — the main entry point
// ---------------------------------------------------------------------------

/// Return the number of logical CPUs brought online by the most recent MP init.
pub fn online_cpus() -> u16 {
    ONLINE_CPUS.load(Ordering::Acquire) as u16
}

/// Hardware LAPIC IDs in firmware CPU-index order, BSP first. AP IDs are
/// recorded at check-in and need not be contiguous (e.g. 0, 1, 4, 5).
/// Use these IDs, not logical ordinals, when publishing OS CPU topology.
pub fn online_apic_ids() -> impl Iterator<Item = u32> + Clone {
    let mbs = mailboxes();
    let aps = usize::from(online_cpus()).saturating_sub(1).min(mbs.len());
    core::iter::once(BSP_APIC_ID.load(Ordering::Acquire) as u32).chain(
        mbs[..aps]
            .iter()
            .map(|mailbox| mailbox.cpu_index.load(Ordering::Acquire) as u32),
    )
}

/// A level of the topology leaf (0xb).
#[derive(Clone, Copy)]
#[repr(u32)]
pub(super) enum Topology {
    Thread = 1,
    Core = 2,
}

/// The threads in a unit of `level`, and how far to shift an APIC ID for the
/// number of the unit. `None` on a processor without the leaf.
pub(super) fn topology(level: Topology) -> Option<(u16, u32)> {
    if super::cpuid(0).0 < 0xb {
        return None;
    }
    (0..8)
        .map(|index| super::cpuid_count(0xb, index))
        .find(|&(_, _, ecx, _)| (ecx >> 8) & 0xff == level as u32)
        .map(|(eax, ebx, _, _)| ((ebx & 0xffff) as u16, eax & 0x1f))
        .filter(|(threads, _)| *threads != 0)
}

/// The number of the thread with `apic_id` in its core.
#[must_use]
pub fn thread_of(apic_id: u32) -> u32 {
    topology(Topology::Thread).map_or(0, |(_, shift)| apic_id & ((1 << shift) - 1))
}

/// The package of the thread with `apic_id`.
#[must_use]
pub fn package_of(apic_id: u32) -> u32 {
    topology(Topology::Core).map_or(0, |(_, shift)| apic_id >> shift)
}

/// Copy the SIPI trampoline, send INIT + SIPI and wait for every expected AP
/// to check in. Zero or partial check-in is boot-fatal before barriers open.
/// The trampoline resets the machine on a responder beyond `max_aps` before it
/// can index the stack arena, and this function rejects the machine if one
/// claimed an ordinal before the count is read.
#[cfg(any(feature = "alloc", test))]
fn start_aps(
    max_aps: u16,
    lapic: &Lapic,
    replay: &SipiReplay<'_>,
    launch: Option<&mut dyn FnMut(u16) -> Result<(), u32>>,
) -> Result<u16, MpError> {
    install_sipi_trampoline(max_aps, lapic, replay)?;

    if let Some(launch) = launch {
        fstart_log::info!("mp: platform release of {} AP(s)", max_aps);
        launch(max_aps).map_err(MpError::PlatformLaunchFailed)?;
        // Wait up to 50 ms per AP; the platform release cannot be repeated.
        let timeout_us = 50_000u64 * max_aps as u64;
        let mut elapsed = 0u64;
        while (AP_COUNT.load(Ordering::Acquire) as u16) < max_aps && elapsed < timeout_us {
            delay_us(50);
            elapsed += 50;
        }
        return finish_start(max_aps);
    }

    fstart_log::info!("mp: sending INIT IPI");
    lapic.send_init_all_but_self();

    // Wait 10 ms after INIT (Intel SDM requirement).
    delay_us(10_000);

    // First SIPI.
    fstart_log::info!("mp: sending SIPI (vector page {:#x})", SIPI_VECTOR_PAGE);
    lapic.send_sipi_all_but_self(SIPI_VECTOR_PAGE as u8);
    fstart_log::info!("mp: first SIPI sent, BSP alive");
    delay_us(200);
    fstart_log::info!(
        "mp: after 200us, {} AP(s) checked in",
        AP_COUNT.load(Ordering::Acquire) as u16
    );

    // Check if all APs responded.
    let checked_in = AP_COUNT.load(Ordering::Acquire) as u16;
    if checked_in < max_aps {
        // Second SIPI (per Intel SDM recommendation).
        lapic.send_sipi_all_but_self(SIPI_VECTOR_PAGE as u8);
        // Wait up to 50 ms per AP.
        let timeout_us = 50_000u64 * max_aps as u64;
        let mut elapsed = 0u64;
        while (AP_COUNT.load(Ordering::Acquire) as u16) < max_aps && elapsed < timeout_us {
            delay_us(50);
            elapsed += 50;
        }
    }

    finish_start(max_aps)
}

fn finish_start(max_aps: u16) -> Result<u16, MpError> {
    let final_count = AP_COUNT.load(Ordering::Acquire) as u16;

    // Responders beyond `max_aps` reset the machine in the trampoline without
    // touching the stack arena. Any that already claimed an ordinal make the
    // capacity mismatch explicit before that reset lands.
    let claimed = sipi_claimed_ap_count();
    if claimed > u32::from(max_aps) {
        return Err(MpError::HardwareCpuCountExceedsCapacity {
            reported: claimed.saturating_add(1),
            capacity: u32::from(max_aps) + 1,
        });
    }

    complete_ap_bringup(final_count, max_aps)
}

fn complete_ap_bringup(final_count: u16, max_aps: u16) -> Result<u16, MpError> {
    // Do not release any flight-plan barrier for a partial set. A responder
    // that claimed a valid stack ordinal but has not reached `AP_COUNT` yet
    // could otherwise arrive after the BSP snapshots `final_count`, pass
    // barriers released for the smaller set, and outlive the borrowed MP
    // configuration. Returning here leaves every late AP behind a closed
    // barrier until the boot-fatal error path takes over.
    if final_count == 0 {
        return Err(MpError::NoApsResponded);
    }
    if final_count < max_aps {
        return Err(MpError::PartialBringup {
            expected: max_aps,
            actual: final_count,
        });
    }

    fstart_log::info!("mp: {}/{} APs checked in", final_count, max_aps);
    Ok(final_count)
}

/// Initialize all CPUs, run CPU-model initialization, and leave APs in the
/// scoped-work mailbox loop. Chipset SMM setup is deliberately post-MP code.
/// Select `bsp_lint0` only on systems not routing ExtINT via GSI0.
#[cfg(any(feature = "alloc", test))]
pub fn mp_init(config: &MpConfig<'_>, bsp_lint0: bool) -> Result<MpHandle, MpError> {
    mp_init_inner(config, None, bsp_lint0, None)
}

/// Run a platform step with every CPU checked in and patched, before model
/// initialization. Select `bsp_lint0` only on systems not routing ExtINT via GSI0.
#[cfg(any(feature = "alloc", test))]
pub fn mp_init_with_setup(
    config: &MpConfig<'_>,
    bsp_lint0: bool,
    mut setup: impl FnMut(&MpHandle) -> Result<(), MpError>,
) -> Result<MpHandle, MpError> {
    mp_init_inner(config, None, bsp_lint0, Some(&mut setup))
}

/// Like [`mp_init`], but APs are released by the platform instead of
/// INIT/SIPI (e.g. the AMD SMU releasing them from reset). The launcher gets
/// the number of APs to release once the trampoline at
/// [`AP_BOOTSTRAP_ADDRESS`] is ready; the platform routes them there.
#[cfg(any(feature = "alloc", test))]
pub fn mp_init_with_launcher(
    config: &MpConfig<'_>,
    launch: &mut dyn FnMut(u16) -> Result<(), u32>,
) -> Result<MpHandle, MpError> {
    mp_init_inner(config, Some(launch), true, None)
}

#[cfg(any(feature = "alloc", test))]
type PlatformSetup<'a> = &'a mut dyn FnMut(&MpHandle) -> Result<(), MpError>;

#[cfg(any(feature = "alloc", test))]
fn mp_init_inner(
    config: &MpConfig<'_>,
    launch: Option<&mut dyn FnMut(u16) -> Result<(), u32>>,
    bsp_lint0: bool,
    setup: Option<PlatformSetup<'_>>,
) -> Result<MpHandle, MpError> {
    validate_cpu_capacity(config.max_cpus)?;
    let num_cpus = checked_logical_cpu_count(config.num_cpus, config.max_cpus)?;
    let max_aps = num_cpus.saturating_sub(1);
    ensure_ap_storage(usize::from(max_aps))?;

    fstart_log::info!(
        "mp: initializing {} CPUs (max_cpus bound {})",
        num_cpus,
        config.max_cpus
    );

    #[cfg(target_arch = "x86_64")]
    // SAFETY: SIDT only stores the current IDTR; no AP runs yet.
    unsafe {
        core::arch::asm!("sidt [{}]", in(reg) core::ptr::addr_of_mut!(BSP_IDTR), options(nostack));
    }

    // --- Step 1: BSP LAPIC setup ---
    let lapic = Lapic::from_msr();
    lapic.enable();
    lapic.setup_virtual_wire(bsp_lint0);

    BSP_X2APIC.store(lapic.is_x2apic(), Ordering::Release);
    BSP_APIC_ID.store(lapic.id() as usize, Ordering::Release);
    fstart_log::info!("mp: BSP LAPIC ID = {}", lapic.id());

    // The BSP solution is complete before any AP starts. Model drivers must
    // not recalculate MTRRs; SIPI replays the exact BSP MSRs before caching.
    let identity = CpuIdentity::current();
    let driver = config
        .cpu_drivers
        .iter()
        .find(|driver| driver.matches(identity));
    // Run before `sipi_msrs()` so an Intel BSP that needs an update applies it
    // under `with_mtrrs_disabled` before the final MTRRs are snapshotted.
    let microcode = if identity.vendor == CpuVendor::Intel {
        driver.and_then(|driver| driver.sipi_microcode())
    } else {
        None
    };
    let msrs = match driver {
        Some(driver) => driver.sipi_msrs()?,
        None => default_sipi_msrs()?,
    };
    let unlock = driver.and_then(|driver| driver.sipi_unlock());
    let replay = SipiReplay {
        msrs: &msrs,
        unlock,
        microcode,
    };

    // Pre-MP CPU-driver hooks (BSP only).
    pre_mp_cpu_drivers(config.cpu_drivers);

    // APs reach the drivers through the published config; it is
    // withdrawn before returning on every path.
    DEFER_MODEL_INIT.store(setup.is_some(), Ordering::Relaxed);
    publish_config(config);
    let flown = fly(config, max_aps, &lapic, &replay, launch);
    clear_mp_globals();
    let final_count = flown?;

    let handle = MpHandle {
        num_aps: final_count,
        _not_send: PhantomData,
    };
    finish_model_setup(&handle, config, setup)?;
    ONLINE_CPUS.store((final_count + 1) as usize, Ordering::Release);
    fstart_log::info!(
        "{} ({} CPUs)",
        crate::messages::MP_COMPLETE,
        final_count + 1
    );

    Ok(handle)
}

#[cfg(any(feature = "alloc", test))]
fn finish_model_setup(
    handle: &MpHandle,
    config: &MpConfig<'_>,
    setup: Option<PlatformSetup<'_>>,
) -> Result<(), MpError> {
    if let Some(setup) = setup {
        setup(handle)?;
        handle.scope(|s| {
            s.scatter(&|_| {
                // Every CPU already passed the match check in the patch step.
                let identity = CpuIdentity::current();
                config
                    .cpu_drivers
                    .iter()
                    .find(|d| d.matches(identity))
                    .expect("matched CPU driver")
                    .init_cpu();
            })
        });
    }
    post_mp_cpu_drivers(config.cpu_drivers);
    Ok(())
}

/// Start the APs and walk the CPU-only flight plan on the BSP side.
#[cfg(any(feature = "alloc", test))]
fn fly(
    _config: &MpConfig<'_>,
    max_aps: u16,
    lapic: &Lapic,
    replay: &SipiReplay<'_>,
    launch: Option<&mut dyn FnMut(u16) -> Result<(), u32>>,
) -> Result<u16, MpError> {
    CPU_INIT_ERRORS.store(0, Ordering::Release);
    AP_COUNT.store(0, Ordering::Release);
    AP_IN_MAILBOX_LOOP.store(0, Ordering::Release);

    for sync in STEP_SYNC.iter() {
        sync.barrier.store(0, Ordering::Release);
        sync.cpus_entered.store(0, Ordering::Release);
    }
    let plan = FLIGHT_PLAN;
    fence(Ordering::SeqCst);

    let final_count = if max_aps == 0 {
        0
    } else {
        start_aps(max_aps, lapic, replay, launch)?
    };
    // Mailboxes and SMM destinations use the observed LAPIC IDs. Reject
    // truncation/collisions before opening any flight-plan barrier.
    let mailboxes = &mailboxes()[..usize::from(final_count)];
    let bsp_id = lapic.id() as usize;
    for (i, slot) in mailboxes.iter().enumerate() {
        let id = slot.cpu_index.load(Ordering::Acquire);
        if id == bsp_id
            || mailboxes[..i]
                .iter()
                .any(|prior| prior.cpu_index.load(Ordering::Acquire) == id)
        {
            return Err(MpError::UnsupportedCpu);
        }
    }

    // Walk the flight plan on the BSP side; APs walk it in `fstart_ap_entry`.
    for (i, (step, sync)) in plan.iter().zip(STEP_SYNC.iter()).enumerate() {
        // Wait for all APs to reach this step.
        // Serial logging and per-CPU work can dominate on large systems.
        let timeout_us = 1_000_000u64.max(50_000 * u64::from(final_count));
        let mut elapsed = 0u64;
        while (sync.cpus_entered.load(Ordering::Acquire) as u16) < final_count {
            delay_us(100);
            elapsed += 100;
            if elapsed >= timeout_us {
                fstart_log::error!(
                    "mp: flight plan step {} timeout ({}/{} APs)",
                    i,
                    sync.cpus_entered.load(Ordering::Acquire),
                    final_count
                );
                // Keep this barrier closed and the borrowed drivers alive:
                // APs may still be executing callbacks through MP_CONFIG.
                crate::x86::boot::halt();
            }
        }
        step.bsp();
        // Release the barrier so APs can proceed.
        sync.barrier.store(1, Ordering::Release);
    }

    if CPU_INIT_ERRORS.load(Ordering::Acquire) != 0 {
        return Err(MpError::UnsupportedCpu);
    }
    Ok(final_count)
}

// ---------------------------------------------------------------------------
// SIPI trampoline installation
// ---------------------------------------------------------------------------

/// Physical page number for the SIPI vector (0x8000 = page 8).
///
/// This stays below conventional memory and avoids both the real-mode IVT/BDA
/// and the default SMRAM area at 0x30000.  Q35 boards use 0x1000 upward for
/// early page tables, so do not place the SIPI trampoline at page 1.
const SIPI_VECTOR_PAGE: u32 = 0x08;
/// Physical address of the SIPI trampoline.
const SIPI_VECTOR_ADDR: usize = (SIPI_VECTOR_PAGE as usize) << 12;
/// Physical page where APs start: platforms that release APs themselves route
/// them here and keep it reserved.
pub const AP_BOOTSTRAP_ADDRESS: u64 = SIPI_VECTOR_ADDR as u64;

/// Install the SIPI trampoline at the vector address.
///
/// Copies the trampoline code to `SIPI_VECTOR_ADDR` and patches the
/// parameter block (GDT, stack, CR3, AP entry point, etc.).
fn sipi_claimed_ap_count() -> u32 {
    // SAFETY: the trampoline page remains reserved and mapped throughout MP
    // bring-up. APs update this aligned field atomically before either taking a
    // stack slot or resetting as excess hardware.
    unsafe {
        fstart_core::mmio::read32(
            (SIPI_VECTOR_ADDR as *const u8).add(sipi_blob::AP_COUNTER_OFFSET) as *const u32,
        )
    }
}

#[cfg(test)]
mod sipi_tests;

fn patch_msr_table(page: &mut [u8], msrs: &[crate::x86::mtrr::MsrEntry]) -> Result<(), MpError> {
    use zerocopy::IntoBytes;
    let bytes = msrs.as_bytes();
    let end = sipi_blob::MSR_TABLE_OFFSET
        .checked_add(bytes.len())
        .ok_or(MpError::TrampolinePlacementFailed)?;
    let count_end = sipi_blob::MSR_COUNT_OFFSET + core::mem::size_of::<u32>();
    if end > page.len() || count_end > page.len() {
        return Err(MpError::TrampolinePlacementFailed);
    }
    page[sipi_blob::MSR_TABLE_OFFSET..end].copy_from_slice(bytes);
    page[sipi_blob::MSR_COUNT_OFFSET..count_end]
        .copy_from_slice(&(msrs.len() as u32).to_le_bytes());
    Ok(())
}

fn patch_u32_fields(page: &mut [u8], fields: &[(usize, u32)]) -> Result<(), MpError> {
    if fields
        .iter()
        .any(|(offset, _)| offset.checked_add(4).is_none_or(|end| end > page.len()))
    {
        return Err(MpError::TrampolinePlacementFailed);
    }
    for &(offset, value) in fields {
        page[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

fn patch_sipi_unlock(page: &mut [u8], unlock: Option<SipiUnlock>) -> Result<(), MpError> {
    let unlock = unlock.unwrap_or_default();
    patch_u32_fields(
        page,
        &[
            (sipi_blob::UNLOCK_MSR_OFFSET, unlock.msr),
            (sipi_blob::UNLOCK_BITS_OFFSET, unlock.bits),
            (sipi_blob::POST_SET_OFFSET, unlock.post_set),
            (sipi_blob::POST_TEST_OFFSET, unlock.post_test),
            (sipi_blob::POST_THEN_OFFSET, unlock.post_then),
        ],
    )
}

/// Independent volatile readback: a chipset may drop low-memory writes
/// when DRAM routing is not initialized. Never release APs into that page.
unsafe fn verify_sipi_page(base: *const u8, expected: &[u8]) -> Result<(), MpError> {
    for (offset, &byte) in expected.iter().enumerate() {
        // SAFETY: caller supplies the complete readable copied-page extent.
        let actual = unsafe { fstart_core::mmio::read8(base.add(offset)) };
        if actual != byte {
            fstart_log::error!(
                "mp: trampoline readback mismatch offset={:#x} expected={:#x} actual={:#x}",
                offset,
                byte,
                actual
            );
            return Err(MpError::TrampolinePlacementFailed);
        }
    }
    Ok(())
}

fn patch_sipi_ucode(page: &mut [u8], ucode: Option<SipiMicrocode<'_>>) -> Result<(), MpError> {
    let (ptr, rev) = ucode.map_or((0, 0), |patch| (patch.address(), patch.revision));
    patch_u32_fields(
        page,
        &[
            (sipi_blob::UCODE_PTR_OFFSET, ptr),
            (sipi_blob::UCODE_REV_OFFSET, rev),
        ],
    )
}

#[cfg(any(feature = "alloc", test))]
fn install_sipi_trampoline(
    max_aps: u16,
    _lapic: &Lapic,
    replay: &SipiReplay<'_>,
) -> Result<(), MpError> {
    let stacks_len = AP_STACKS_LEN.load(Ordering::Acquire);
    let stack_ptr = AP_STACKS_PTR.load(Ordering::Acquire);
    if max_aps as usize > stacks_len || stack_ptr.is_null() || sipi_blob::TRAMPOLINE.len() > 4096 {
        return Err(MpError::TrampolinePlacementFailed);
    }
    let dst = SIPI_VECTOR_ADDR as *mut u8;
    // We only expose the raw stack arena address to AP startup code;
    // Rust never creates references to individual AP stacks while they run.
    let stack_base = stack_ptr as u64;
    // Patch an owned staging page first: an ineffective physical copy must
    // not become both the write target and its own expected readback data.
    let mut expected = [0u8; 4096];
    let expected = &mut expected[..sipi_blob::TRAMPOLINE.len()];
    expected.copy_from_slice(sipi_blob::TRAMPOLINE);
    let patch = expected.as_mut_ptr();
    // SAFETY: linked patch offsets lie inside this owned page; the physical
    // destination is the reserved, mapped SIPI page and APs have not started.
    unsafe {
        patch_u64(patch, sipi_blob::CR3_OFFSET, read_cr3());
        patch_u64(
            patch,
            sipi_blob::ENTRY_OFFSET,
            fstart_ap_entry as *const () as usize as u64,
        );
        patch_u64(patch, sipi_blob::STACK_BASE_OFFSET, stack_base);
        patch_u32(patch, sipi_blob::STACK_SIZE_OFFSET, AP_STACK_SIZE as u32);
        patch_u32(patch, sipi_blob::AP_LIMIT_OFFSET, u32::from(max_aps));
        patch_u32(patch, sipi_blob::AP_COUNTER_OFFSET, 0);
    }
    patch_sipi_unlock(expected, replay.unlock)?;
    patch_sipi_ucode(expected, replay.microcode)?;
    patch_msr_table(expected, replay.msrs)?;
    // SAFETY: as above; INIT leaves AP caches disabled, so write back the
    // microcode payload (if any) and the complete trampoline page and verify
    // the copy before allowing the launcher to run.
    unsafe {
        if let Some(patch) = replay.microcode {
            crate::x86::writeback_cache_range(patch.data.as_ptr(), patch.data.len());
        }
        core::ptr::copy_nonoverlapping(expected.as_ptr(), dst, expected.len());
        crate::x86::writeback_cache_range(dst, expected.len());
        verify_sipi_page(dst, expected)?;
    }
    if let Some(patch) = replay.microcode {
        fstart_log::info!(
            "mp: SIPI microcode rev={:#x} at {:#x}",
            patch.revision,
            patch.address()
        );
    }

    // Diagnostic: the AP's first fetch depends entirely on this page and the
    // values patched into it. A wrong entry or stack turns into a triple fault
    // on the AP, which the chipset reports as a platform reset, so log both the
    // copied bytes and the patch values.
    // SAFETY: `dst` points at the copied page, which holds at least one u32.
    let words = unsafe { core::ptr::read_unaligned(dst as *const [u32; 4]) };
    // SAFETY: the entry symbol is a function in this stage.
    let entry = fstart_ap_entry as *const () as usize as u64;
    fstart_log::info!("mp: tramp[0]={:#010x} [4]={:#010x}", words[0], words[1]);
    fstart_log::info!("mp: tramp[8]={:#010x} [12]={:#010x}", words[2], words[3]);
    fstart_log::info!(
        "mp: mirroring {} BSP cache-policy MSRs before AP cache enable",
        replay.msrs.len()
    );
    fstart_log::info!("mp: patch cr3={:#x}", read_cr3());
    fstart_log::info!("mp: patch entry={:#x} base={:#x}", entry, stack_base);

    fstart_log::info!(
        "mp: SIPI trampoline at {:#x}, AP stacks at {:#x}, {} bytes each",
        SIPI_VECTOR_ADDR,
        stack_base as usize,
        AP_STACK_SIZE
    );
    Ok(())
}

unsafe fn patch_u32(base: *mut u8, offset: usize, value: u32) {
    // SAFETY: caller guarantees that `base + offset..+4` is inside the copied
    // SIPI trampoline page.
    unsafe { core::ptr::write_unaligned(base.add(offset) as *mut u32, value) };
}

unsafe fn patch_u64(base: *mut u8, offset: usize, value: u64) {
    // SAFETY: caller guarantees that `base + offset..+8` is inside the copied
    // SIPI trampoline page.
    unsafe { core::ptr::write_unaligned(base.add(offset) as *mut u64, value) };
}

fn read_cr3() -> u64 {
    // SAFETY: reading CR3 is side-effect-free and needed to let APs enter the
    // same identity-mapped long-mode address space as the BSP.
    unsafe { crate::x86::controlregs::cr3() }
}

// ---------------------------------------------------------------------------
// MpHandle — post-init work dispatch
// ---------------------------------------------------------------------------

/// Handle to the initialized MP subsystem.
///
/// Returned by [`mp_init`].  Provides scoped work dispatch to parked
/// APs and parking/shutdown operations.
///
/// The handle is `!Send` because it should only be used from the BSP.
pub struct MpHandle {
    num_aps: u16,
    _not_send: PhantomData<*mut ()>,
}

impl MpHandle {
    /// Number of application processors (excluding BSP).
    pub fn num_aps(&self) -> u16 {
        self.num_aps
    }

    /// Total CPU count (BSP + APs).
    pub fn num_cpus(&self) -> u16 {
        self.num_aps + 1
    }

    /// Structured concurrent execution across all CPUs.
    ///
    /// The closure `f` receives a [`Scope`] through which work can be
    /// dispatched to APs.  All dispatched work completes before `scope`
    /// returns — closures passed to the scope can safely borrow from
    /// the caller's stack frame.
    ///
    /// This is the firmware equivalent of [`std::thread::scope`].
    ///
    /// ```ignore
    /// let timing = compute_timing(&spd);
    /// mp.scope(|s| {
    ///     s.broadcast(&|| program_msrs(&timing));
    /// });
    /// // timing still valid
    /// ```
    pub fn scope<'env, F, R>(&self, f: F) -> R
    where
        F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> R,
    {
        let scope = Scope {
            handle: self,
            _scope: PhantomData,
            _env: PhantomData,
        };
        f(&scope)
    }

    /// Park all APs in a HLT loop.
    ///
    /// After this call, APs will not respond to mailbox dispatch.
    /// Call this before jumping to the payload/OS.
    pub fn park_aps(&self) {
        let mbs = mailboxes();
        let num_aps = (self.num_aps as usize).min(mbs.len());
        // Dispatch HLT to every AP.
        for mb in &mbs[..num_aps] {
            mb.data.store(0, Ordering::Relaxed);
            mb.func
                .store(park_cpu as *const () as usize, Ordering::Release);
        }
        if wait_for_aps_parked(num_aps) {
            fstart_log::info!("mp: {} APs parked", num_aps as u32);
        } else {
            fstart_log::error!("mp: timed out parking {} APs", num_aps as u32);
        }
    }
}

/// Park any APs brought up by [`mp_init`] before handing control to a payload or OS.
///
/// `mp_init` leaves APs in the mailbox loop so firmware can run scoped work on
/// them.  An OS does not know about that mailbox and expects APs to be quiescent
/// until it sends its own INIT/SIPI sequence.  Call this immediately before a
/// final payload jump.
#[must_use]
pub fn park_aps_for_payload() -> bool {
    let mbs = mailboxes();
    let num_aps = AP_COUNT.load(Ordering::Acquire).min(mbs.len());
    if num_aps == 0 {
        return true;
    }

    for mb in &mbs[..num_aps] {
        mb.data.store(0, Ordering::Relaxed);
        mb.func
            .store(park_cpu as *const () as usize, Ordering::Release);
    }

    if wait_for_aps_parked(num_aps) {
        fstart_log::info!("mp: {} APs parked for payload handoff", num_aps as u32);
        true
    } else {
        fstart_log::error!(
            "mp: timed out parking {} APs for payload handoff",
            num_aps as u32
        );
        false
    }
}

/// Flush caches and place an AP into hardware Wait-for-SIPI (matching coreboot
/// `stop_this_cpu()`), falling back to a halted loop if INIT does not take hold.
fn park_cpu(_data: *const (), cpu: u32) {
    // Disable maskable interrupts and flush dirty cache lines before signalling
    // completion to the BSP so the AP leaves no dirty state behind.
    // SAFETY: terminal AP handoff path.
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
        crate::x86::writeback_invalidate_caches();
    }

    // Acknowledge completion before asserting INIT-to-self: the CPU will enter
    // Wait-for-SIPI and never return to the mailbox loop.
    if let Some(mb) = cpu
        .checked_sub(1)
        .and_then(|index| mailboxes().get(index as usize))
    {
        mb.func.store(MB_IDLE, Ordering::Release);
    }

    let lapic = Lapic::from_msr();
    lapic.assert_init_self();
    delay_us(10_000);
    lapic.deassert_init_self();

    loop {
        // SAFETY: HLT is always safe as a fallback if INIT-to-self did not stop execution.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

fn wait_for_aps_parked(num_aps: usize) -> bool {
    const TIMEOUT_US: usize = 100_000;
    let mbs = mailboxes();
    let count = num_aps.min(mbs.len());

    for _ in 0..TIMEOUT_US {
        if mbs[..count]
            .iter()
            .all(|mb| mb.func.load(Ordering::Acquire) == MB_IDLE)
        {
            return true;
        }
        delay_us(1);
    }
    false
}

// ---------------------------------------------------------------------------
// Scope — scoped work dispatch
// ---------------------------------------------------------------------------

/// A scope for dispatching work to APs.
///
/// Created by [`MpHandle::scope`].  Work closures can borrow anything
/// that lives at least as long as the `scope()` call — i.e. the
/// caller's local variables.  The scope enforces that all APs finish
/// before each dispatch method returns.
///
/// The two lifetime parameters mirror [`std::thread::Scope`]:
/// - `'scope`: the scope itself (cannot be stored beyond `scope()`)
/// - `'env`: things borrowed by work closures (outlives `'scope`)
pub struct Scope<'scope, 'env: 'scope> {
    handle: &'scope MpHandle,
    _scope: PhantomData<&'scope ()>,
    _env: PhantomData<&'env ()>,
}

impl<'scope, 'env> Scope<'scope, 'env> {
    /// Run the same closure on all APs.  BSP waits for all to complete.
    ///
    /// The closure runs independently on each AP.  It can borrow from
    /// the enclosing scope.  For CPU-indexed work, use [`scatter`](Self::scatter).
    ///
    /// `f` is `&F` (shared reference) because multiple APs call it.
    pub fn broadcast<F>(&self, f: &F)
    where
        F: Fn() + Send + Sync + 'env,
    {
        if self.handle.num_aps == 0 {
            return;
        }
        self.dispatch_all(trampoline_void::<F>, f as *const F as usize);
    }

    /// Run a closure on all CPUs (BSP + APs) with the CPU index.
    ///
    /// Each CPU receives its logical index: 0 = BSP, 1..N = APs.
    /// Use for data-parallel work with per-CPU result slots.
    ///
    /// **Ordering**: APs execute and complete *before* the BSP runs
    /// `f(0)`. This is intentional — it guarantees the BSP can safely
    /// read AP results without data races (e.g., collecting per-CPU
    /// microcode versions or cache topology into a shared array).
    ///
    /// ```ignore
    /// let results = [AtomicU32::new(0); MAX_CPUS];
    /// mp.scope(|s| {
    ///     s.scatter(&|cpu: u32| {
    ///         results[cpu as usize].store(compute(cpu), Ordering::Release);
    ///     });
    /// });
    /// ```
    pub fn scatter<F>(&self, f: &F)
    where
        F: Fn(u32) + Send + Sync + 'env,
    {
        // Dispatch to APs.
        if self.handle.num_aps > 0 {
            self.dispatch_all(trampoline_indexed::<F>, f as *const F as usize);
        }

        // BSP runs with index 0.
        f(0);

        // Wait for APs (dispatch_all already waited, but if we added
        // the BSP call after dispatch, we need to re-check).
        self.wait_all();
    }

    /// Run on every CPU concurrently, including the BSP (index 0).
    /// Unlike `scatter`, callbacks may rendezvous with each other. Every
    /// callback must participate in the same barriers and eventually return.
    pub fn rendezvous<F>(&self, f: &F)
    where
        F: Fn(u32) + Send + Sync + 'env,
    {
        self.start_all(trampoline_indexed::<F>, f as *const F as usize);
        f(0);
        self.wait_all();
    }

    /// Run a closure on one specific AP.  BSP waits for it to complete.
    pub fn run_on<F>(&self, ap: u16, f: &F)
    where
        F: Fn() + Send + Sync + 'env,
    {
        if ap == 0 || ap > self.handle.num_aps {
            return;
        }
        let mb = &mailboxes()[ap as usize - 1];
        mb.data.store(f as *const F as usize, Ordering::Relaxed);
        fence(Ordering::Release);
        mb.func.store(
            trampoline_void::<F> as *const () as usize,
            Ordering::Release,
        );

        // Wait for this AP to complete.
        while mb.func.load(Ordering::Acquire) != MB_IDLE {
            core::hint::spin_loop();
        }
    }

    /// Dispatch to all APs and wait for completion.
    fn dispatch_all(&self, trampoline: fn(*const (), u32), data: usize) {
        self.start_all(trampoline, data);
        self.wait_all();
    }

    fn start_all(&self, trampoline: fn(*const (), u32), data: usize) {
        let mbs = mailboxes();
        for mb in &mbs[..self.handle.num_aps as usize] {
            mb.data.store(data, Ordering::Relaxed);
        }
        fence(Ordering::Release);
        for mb in &mbs[..self.handle.num_aps as usize] {
            mb.func
                .store(trampoline as *const () as usize, Ordering::Release);
        }
    }

    /// Wait for all APs to return to idle.
    fn wait_all(&self) {
        let mbs = mailboxes();
        for mb in &mbs[..self.handle.num_aps as usize] {
            while mb.func.load(Ordering::Acquire) != MB_IDLE {
                core::hint::spin_loop();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Trampolines — monomorphized closure-to-fn-ptr adapters
// ---------------------------------------------------------------------------

/// Trampoline for `Fn()` closures (ignores cpu index).
fn trampoline_void<F: Fn()>(data: *const (), _cpu: u32) {
    // SAFETY: `data` points to a valid `F` on the BSP's stack.
    // The scope guarantees `F` outlives this call.
    let f = unsafe { &*(data as *const F) };
    f();
}

/// Trampoline for `Fn(u32)` closures (passes cpu index).
fn trampoline_indexed<F: Fn(u32)>(data: *const (), cpu: u32) {
    // SAFETY: `data` points to a valid `F` on the BSP's stack.
    // The scope guarantees `F` outlives this call.
    let f = unsafe { &*(data as *const F) };
    f(cpu);
}

// ---------------------------------------------------------------------------
// Delay helper
// ---------------------------------------------------------------------------

#[cfg(any(feature = "alloc", test))]
fn validate_cpu_capacity(max_cpus: u16) -> Result<(), MpError> {
    if max_cpus == 0 {
        Err(MpError::NoCpus)
    } else {
        Ok(())
    }
}

#[cfg(any(feature = "alloc", test))]
fn checked_logical_cpu_count(count: u16, max_cpus: u16) -> Result<u16, MpError> {
    if count == 0 {
        Err(MpError::NoCpus)
    } else if count > max_cpus {
        Err(MpError::HardwareCpuCountExceedsCapacity {
            reported: u32::from(count),
            capacity: u32::from(max_cpus),
        })
    } else {
        Ok(count)
    }
}

fn delay_us(us: u64) {
    crate::x86::udelay(us.min(u32::MAX as u64) as u32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_topology_uses_sparse_hardware_ids_not_cpu_ordinals() {
        ensure_ap_storage(3).unwrap();
        let mbs = mailboxes();
        let old_bsp = BSP_APIC_ID.swap(0, Ordering::AcqRel);
        let mut old_ids = [0; 3];
        for ((mailbox, old), id) in mbs.iter().zip(old_ids.iter_mut()).zip([1, 4, 5]) {
            *old = mailbox.cpu_index.swap(id, Ordering::AcqRel);
        }
        let old_count = ONLINE_CPUS.swap(4, Ordering::AcqRel);
        let ids: heapless::Vec<u32, 4> = online_apic_ids().collect();
        ONLINE_CPUS.store(old_count, Ordering::Release);
        BSP_APIC_ID.store(old_bsp, Ordering::Release);
        for (mailbox, id) in mbs.iter().zip(old_ids) {
            mailbox.cpu_index.store(id, Ordering::Release);
        }
        assert_eq!(ids.as_slice(), &[0, 1, 4, 5]);
    }

    #[test]
    fn failed_relocation_does_not_run_model_or_post_init() {
        struct Driver(AtomicU8);
        impl CpuDriver for Driver {
            fn name(&self) -> &'static str {
                "test"
            }
            fn id_table(&self) -> &'static [CpuIdMatch] {
                &[]
            }
            fn matches(&self, _: CpuIdentity) -> bool {
                true
            }
            fn init_cpu(&self) {
                assert_eq!(self.0.swap(2, Ordering::Relaxed), 1);
            }
            fn post_mp_init(&self) {
                assert_eq!(self.0.swap(3, Ordering::Relaxed), 2);
            }
        }
        let driver = Driver(AtomicU8::new(0));
        let config = MpConfig {
            cpu_drivers: &[&driver],
            num_cpus: 1,
            max_cpus: 1,
        };
        let handle = MpHandle {
            num_aps: 0,
            _not_send: PhantomData,
        };
        assert!(
            finish_model_setup(
                &handle,
                &config,
                Some(&mut |_| Err(MpError::PlatformSetupFailed))
            )
            .is_err()
        );
        assert_eq!(driver.0.load(Ordering::Relaxed), 0);
        finish_model_setup(
            &handle,
            &config,
            Some(&mut |_| {
                driver.0.store(1, Ordering::Relaxed);
                Ok(())
            }),
        )
        .unwrap();
        assert_eq!(driver.0.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn total_cpu_capacity_includes_the_bsp() {
        assert!(validate_cpu_capacity(1).is_ok());
        assert!(validate_cpu_capacity(256).is_ok());
        assert!(matches!(validate_cpu_capacity(0), Err(MpError::NoCpus)));
        assert!(matches!(
            checked_logical_cpu_count(0, 4),
            Err(MpError::NoCpus)
        ));
        assert_eq!(checked_logical_cpu_count(4, 4).unwrap(), 4);
        assert!(matches!(
            checked_logical_cpu_count(5, 4),
            Err(MpError::HardwareCpuCountExceedsCapacity {
                reported: 5,
                capacity: 4
            })
        ));

        assert!(matches!(
            complete_ap_bringup(0, 3),
            Err(MpError::NoApsResponded)
        ));
        assert!(matches!(
            complete_ap_bringup(2, 3),
            Err(MpError::PartialBringup {
                expected: 3,
                actual: 2
            })
        ));
        assert_eq!(complete_ap_bringup(3, 3).unwrap(), 3);
    }
}
