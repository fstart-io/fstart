// SPDX-License-Identifier: MIT OR Apache-2.0
//! SMM for every SoC: the configuration the installer writes into SMRAM,
//! the FCH as the owner of the SMI sources ([`Smi`]), and the handler on
//! the driver's SMI dispatcher (`fch::smi::dispatch`) and sleep path
//! (`fch::sx`).
//!
//! A SoC with SMM work of its own adds it as its part of the configuration
//! and a handler around the same dispatcher (SP3: the PSP's SMM info and
//! mailbox, EINJ, RAS, Rome's CF9 trap and Milan's FCH lock, in
//! [`crate::sp3::smm`]; RS: the PSP's SMM info, mailbox and EINJ, in
//! [`crate::rs::smm`]); Picasso and Zeppelin have none ([`handle`]). What
//! the PSP needs of SMM is the same for every SoC that registers with it
//! (`psp`). The board binds the handler in its `smm.rs` with
//! [`smm_bin!`], and adds its own sources there ([`handle_with`]).

use fstart_driver_amd::fch::smi;
pub use fstart_driver_ipmi::SleepNotify;

/// fstart-private software SMI numbers besides the FCH ones
/// (`fch::smi::sw`).
pub mod sw {
    /// Register the handler's PSP buffers with the PSP (SmmInfo, C2P 0x02).
    pub const PSP_SMM_INFO: u8 = 0xD0;
    /// Write the settings store of a locked flash ([`super::SettingsStore`]).
    pub const STORE: u8 = 0xD6;
}

/// How a handler reports a PSP command to normal mode, in a word of the
/// firmware's reserved DRAM that only the handler writes: 0 when the PSP
/// took it, its 16-bit C2P status if it refused it, or a transport error
/// above that range. Normal mode sets [`status::NOT_SENT`] before the SMI.
pub mod status {
    use fstart_driver_amd::psp::PspError;

    pub const NOT_SENT: u32 = u32::MAX;
    pub const TIMEOUT: u32 = 0x1_0000;
    pub const FAILED: u32 = 0x2_0000;
    const RECOVERY: u32 = 0x3_0000;
    const UNAVAILABLE: u32 = 0x4_0000;

    /// The report status of `result`.
    pub const fn of(result: Result<(), PspError>) -> u32 {
        match result {
            Ok(()) => 0,
            Err(PspError::Status { status, .. }) => status,
            Err(PspError::Timeout(_)) => TIMEOUT,
            Err(PspError::Recovery) => RECOVERY,
            Err(PspError::Unavailable) => UNAVAILABLE,
            Err(_) => FAILED,
        }
    }

    /// How long normal mode waits for the handler's report after the SW
    /// SMI: the handler's PSP commands wait at most 20 ms each.
    pub const WAIT_US: u64 = 1_000_000;

    /// The status `read` returns once it is no longer [`NOT_SENT`], or
    /// [`NOT_SENT`] after [`WAIT_US`] by `timer`: the SW SMI is taken at
    /// the OUT on every part fstart knows, but a report is read only once
    /// it is there, and never waited for without end.
    pub fn wait(timer: &impl fstart_core::services::Timer, read: impl Fn() -> u32) -> u32 {
        let start = timer.timestamp_us();
        loop {
            let status = read();
            if status != NOT_SENT || timer.timestamp_us().wrapping_sub(start) >= WAIT_US {
                return status;
            }
            core::hint::spin_loop();
        }
    }

    /// The handler's answers on RS: SmmInfo's status, then, if the board
    /// publishes EINJ (`einj`) and the PSP took SmmInfo, RasEinj ENABLE's,
    /// each as [`wait`] returned it. Neither is read again: a report that
    /// comes after its deadline stays [`NOT_SENT`], which halts the boot
    /// (SmmInfo) or leaves EINJ out.
    pub fn answers(
        timer: &impl fstart_core::services::Timer,
        einj: bool,
        smm_info: impl Fn() -> u32,
        einj_status: impl Fn() -> u32,
    ) -> (u32, Option<u32>) {
        let smm_info = wait(timer, smm_info);
        let einj = (einj && smm_info == 0).then(|| wait(timer, einj_status));
        (smm_info, einj)
    }

    /// SmmInfo as the handler reported it on [`super::sw::PSP_SMM_INFO`],
    /// read back by normal mode before anything that needs it: the PSP's
    /// DF lock breaks device DMA without it, and BootDone must not leave
    /// the DF unlocked. An error unless the PSP took it.
    pub fn smm_info(soc: &str, status: u32) -> Result<(), &'static str> {
        match status {
            0 => {
                fstart_log::info!("{}: PSP SmmInfo status 0", soc);
                Ok(())
            }
            NOT_SENT => {
                fstart_log::error!("{}: PSP SmmInfo not sent: no SMM handler answered", soc);
                Err("PSP SmmInfo")
            }
            RECOVERY | UNAVAILABLE => {
                let why = if status == RECOVERY {
                    PspError::Recovery
                } else {
                    PspError::Unavailable
                };
                fstart_log::error!("{}: PSP SmmInfo: {}", soc, why.parts().0);
                Err("PSP SmmInfo")
            }
            status => {
                fstart_log::error!("{}: PSP SmmInfo status {:#x}", soc, status);
                Err("PSP SmmInfo")
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use fstart_driver_amd::psp::mailbox::Wait;

        /// No handler answered, the PSP refused, it timed out: each halts
        /// the boot before the DF lock; only the PSP's 0 lets it go on.
        #[test]
        fn only_a_registration_the_psp_took_goes_on() {
            assert_eq!(smm_info("test", NOT_SENT), Err("PSP SmmInfo"));
            let refused = of(Err(PspError::Status {
                command: 2,
                status: 5,
            }));
            assert_eq!(refused, 5);
            assert_eq!(smm_info("test", refused), Err("PSP SmmInfo"));
            let timeout = of(Err(PspError::Timeout(Wait::Done)));
            assert_eq!(smm_info("test", timeout), Err("PSP SmmInfo"));
            assert_eq!(of(Err(PspError::Recovery)), RECOVERY);
            assert_eq!(of(Err(PspError::Unavailable)), UNAVAILABLE);
            for report in [RECOVERY, UNAVAILABLE, FAILED] {
                assert_eq!(smm_info("test", report), Err("PSP SmmInfo"));
            }
            assert_eq!(smm_info("test", of(Ok(()))), Ok(()));
        }

        /// The report is read once the handler wrote it, however late
        /// within the deadline; never written, the wait ends at the
        /// deadline with NOT_SENT, which halts the boot.
        #[test]
        fn the_report_is_waited_for_within_a_deadline() {
            use core::cell::Cell;
            use fstart_core::services::{ManualTimer, Timer};
            let timer = ManualTimer::ticking();
            let reads = Cell::new(0);
            let late = || {
                reads.set(reads.get() + 1);
                if reads.get() < 50 { NOT_SENT } else { 0 }
            };
            assert_eq!(wait(&timer, late), 0);
            assert_eq!(reads.get(), 50);
            let timer = ManualTimer::ticking();
            assert_eq!(wait(&timer, || NOT_SENT), NOT_SENT);
            assert!(timer.timestamp_us() >= WAIT_US);
            assert_eq!(smm_info("test", NOT_SENT), Err("PSP SmmInfo"));
        }

        /// A success that comes after the deadline does not count: the
        /// status is the one the wait returned. RasEinj ENABLE is waited
        /// for only with EINJ and SmmInfo taken, and its late success
        /// leaves EINJ out the same way.
        #[test]
        fn a_report_after_its_deadline_stays_not_sent() {
            use fstart_core::services::{ManualTimer, Timer};
            let timer = ManualTimer::ticking();
            let start = timer.timestamp_us();
            let after = |deadline: u64| {
                let timer = &timer;
                move || {
                    if timer.timestamp_us().wrapping_sub(start) > deadline {
                        0
                    } else {
                        NOT_SENT
                    }
                }
            };
            assert_eq!(
                answers(&timer, true, after(WAIT_US), after(0)),
                (NOT_SENT, None)
            );
            let timer = ManualTimer::ticking();
            let start = timer.timestamp_us();
            let late = || {
                if timer.timestamp_us().wrapping_sub(start) > 3 * WAIT_US {
                    0
                } else {
                    NOT_SENT
                }
            };
            assert_eq!(answers(&timer, true, || 0, late), (0, Some(NOT_SENT)));
            assert_eq!(answers(&timer, false, || 0, || 0), (0, None));
            assert_eq!(answers(&timer, true, || 5, || 0), (5, None));
        }
    }
}

/// Where the handler of a SoC that locks its flash writes the settings for
/// normal mode (`store::serve`). It goes into the SoC's part of [`SmmConfig`],
/// and only on a boot with the lock: without it [`sw::STORE`] does nothing.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsStore {
    /// The page of the request, in reserved RAM.
    pub request: u64,
    pub extent: fstart_driver_amd::fch::spi::Extent,
}

/// What the normal-mode installer writes into SMRAM for the handler: the
/// FCH's SMI setup, the ECAM the handler reaches config space through, the
/// BMC's sleep-state notification and the SoC's own part `S`.
///
/// The SMM entry borrows this immutable block in locked SMRAM rather than
/// copying it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmmConfig<S = ()> {
    pub fch: smi::Config,
    /// ECAM base for the handler's config accesses (SMN on bus 0).
    pub ecam_base: u64,
    /// Sleep-state notification to the BMC, if the board has one.
    pub bmc: Option<SleepNotify>,
    pub soc: S,
}

/// The FCH side of SMM installation, for every SoC: SMIs off while TSEG
/// moves, then the FCH's sources and the SoC's own (`sources`).
#[cfg(feature = "bundle")]
pub struct Smi<'a, H, S> {
    pub fch: &'a H,
    pub config: SmmConfig<S>,
    pub sources: fn(&H, &SmmConfig<S>),
}

#[cfg(feature = "bundle")]
impl<H: fstart_driver_amd::fch::FchHw, S: Copy> fstart_arch::x86::cpu::amd::smm::SmiControl
    for Smi<'_, H, S>
{
    type HandlerConfig = SmmConfig<S>;

    fn smm_handler_config(&self) -> SmmConfig<S> {
        self.config
    }

    fn disable_smi(&self) {
        smi::disable(self.fch.acpi());
    }

    fn enable_smi(&self) {
        smi::enable(self.fch, &self.config.fch);
        (self.sources)(self.fch, &self.config);
    }
}

#[cfg(feature = "smm")]
pub use fstart_driver_amd::fch::smi::Pending;
#[cfg(feature = "smm")]
pub use fstart_smm::SmmContext;
#[cfg(feature = "bundle-smm")]
pub use fstart_smm::smm_bin;
#[cfg(feature = "smm")]
pub(crate) use handler::handle_with_psp;
#[cfg(feature = "smm")]
pub use handler::{
    Ecam, HOLD_US, Hold, SmmFch, handle, handle_with, hold_cpus, preserving_indices, with,
    with_fch, with_fch_mmio,
};

mod link;
pub use link::PspLink;
#[cfg(feature = "smm")]
pub(crate) mod psp;
pub mod ras;
#[cfg(any(
    feature = "smm",
    all(feature = "bundle", target_os = "none", feature = "payload-uefi")
))]
pub(crate) mod store;

#[cfg(feature = "smm")]
mod handler {
    use fstart_driver_amd::ccx::tsc::Tsc;
    use fstart_driver_amd::fch::smi::{self, Pending, source};
    use fstart_driver_amd::fch::sx::{self, Version};
    use fstart_driver_amd::fch::{Fch, FchHw, acpimmio};
    use fstart_driver_amd::psp::{Variant, command::SmmInfo};
    use fstart_driver_amd::smn::Smn;
    use fstart_driver_amd::smu::{Smu, v9, v11, v13_0_4};
    use fstart_driver_amd::window::{Mmio, Ports};
    use fstart_pci::{ConfigRegionAccess, EcamDevice, PciAddress};

    use super::{PspLink, SmmConfig, SmmContext, psp, sw};

    /// How long the rendezvous owner waits for every CPU to be in SMM, its
    /// local work done (EDK2 waits up to its PcdCpuSmmApSyncTimeout). A CPU
    /// that never comes (wait-for-SIPI) makes it give up each time.
    pub const HOLD_US: u64 = 2000;

    /// What [`hold_cpus`] saw last.
    #[derive(Debug, Clone, Copy)]
    pub struct Hold {
        /// The CPUs parked for the owner, itself included.
        pub inside: u32,
        /// The CPUs whose SMBASE points at this image; 0 for a CPU that
        /// does not own the rendezvous.
        pub total: u32,
        pub waited_us: u64,
    }

    impl Hold {
        /// Every CPU is parked for the owner.
        #[inline(always)]
        pub fn all(&self) -> bool {
            self.total != 0 && self.inside >= self.total
        }
    }

    /// For the rendezvous owner: wait, at most [`HOLD_US`], until every CPU
    /// has done its local work and is parked for it. `cpus` is the
    /// handler's `SmmContext::cpus_held`.
    #[inline(always)]
    pub fn hold_cpus(
        timer: &impl fstart_core::services::Timer,
        cpus: impl Fn() -> Option<(u32, u32)>,
    ) -> Hold {
        let start = timer.timestamp_us();
        loop {
            let (inside, total) = cpus().unwrap_or((0, 0));
            let hold = Hold {
                inside,
                total,
                waited_us: timer.timestamp_us().wrapping_sub(start),
            };
            if total == 0 || hold.all() || hold.waited_us >= HOLD_US {
                return hold;
            }
            core::hint::spin_loop();
        }
    }

    /// SMU message timing in SMM: each wait bounded by 1 s.
    const SMU_TIMEOUT_US: u32 = 1_000_000;

    /// Config space in SMM: the global ECAM window (`ecam::init` with the
    /// installer's base on every SMI) without `GlobalEcam`'s panic on an
    /// unmapped register, which the SMM image builder rejects. Such an
    /// access reads all ones and drops the write, like a master abort.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Ecam;

    impl ConfigRegionAccess for Ecam {
        unsafe fn read(&self, address: PciAddress, offset: u16) -> u32 {
            EcamDevice::new_address(address)
                .try_read32(offset)
                .unwrap_or(u32::MAX)
        }

        unsafe fn write(&self, address: PciAddress, offset: u16, value: u32) {
            let _ = EcamDevice::new_address(address).try_write32(offset, value);
        }
    }

    /// FCH 0 in SMM, over [`Ecam`].
    pub type SmmFch = Fch<Mmio, Mmio, Ports, Ecam, Tsc>;

    /// The handler's view of the machine on the rendezvous owner: config
    /// space through the installer's ECAM, FCH 0 and the SMU of die 0 or
    /// socket 0 ([`Version`]). The interrupted code may be in the middle of
    /// an SMN access on bus 0: its index is saved around `f`.
    pub fn with<S, R>(
        config: &SmmConfig<S>,
        f: impl FnOnce(&SmmFch, Option<&Smu<Ecam, Tsc>>) -> R,
    ) -> R {
        with_fch(config.ecam_base, |fch| {
            let smu = smu(config.fch.version, fch.timer);
            f(fch, smu.as_ref())
        })
    }

    /// [`with`] without the SMU, for a handler that does not take the
    /// sleep path: config space through the ECAM at `ecam_base` and FCH 0,
    /// the SMN index of bus 0 saved around `f`.
    #[inline(always)]
    pub fn with_fch<R>(ecam_base: u64, f: impl FnOnce(&SmmFch) -> R) -> R {
        fstart_pci::ecam::init(ecam_base as usize);
        let host = PciAddress::default();
        // SAFETY: SMM owns the CPU; the index is restored below.
        let saved = unsafe { Ecam.read(host, fstart_driver_amd::smn::SMN_INDEX) };
        let result = with_fch_mmio(f);
        // SAFETY: as above.
        unsafe { Ecam.write(host, fstart_driver_amd::smn::SMN_INDEX, saved) };
        result
    }

    /// The FCH's low MMIO and I/O ports, for a handler that never accesses
    /// PCI configuration space or SMN. The SMM tables only map low 4 GiB.
    #[inline(always)]
    pub fn with_fch_mmio<R>(f: impl FnOnce(&SmmFch) -> R) -> R {
        // SAFETY: ring 0 in SMM; the P-state MSRs.
        let timer = Tsc::native(&unsafe { fstart_arch::x86::cpu::msr::NativeMsr::new() });
        // SAFETY: SMM owns the CPU; the FCH ACPI-MMIO block, MMIO and ports
        // are mapped by the handler's identity tables.
        let fch = unsafe {
            Fch {
                acpi: Mmio::new(acpimmio::BASE as usize),
                mmio: Mmio::new(0),
                io: Ports::new(),
                pci: Ecam,
                bus: 0,
                timer,
            }
        };
        f(&fch)
    }

    /// The SMU of die 0 or socket 0 through bus 0, for the sleep entry;
    /// Sandstone sends it nothing.
    fn smu(version: Version, timer: Tsc) -> Option<Smu<Ecam, Tsc>> {
        let (regs, limit) = match version {
            Version::Sandstone => return None,
            Version::Taishan => (v9::MAILBOX, v9::ID_LIMIT),
            Version::Huashan => (
                v11::MAILBOX,
                v11::id_limit(fstart_driver_amd::cpu::Silicon::Ssp),
            ),
            Version::Milan => (
                v11::MAILBOX,
                v11::id_limit(fstart_driver_amd::cpu::Silicon::Gn),
            ),
            Version::Tacoma => (v13_0_4::MAILBOX, v13_0_4::MESSAGE_COUNT),
        };
        // SAFETY: the handler owns this bus's SMN index/data pair while it
        // runs ([`with`] restores the index).
        let smn = unsafe { Smn::on_bus(Ecam, 0) };
        Some(Smu::new(smn, regs, timer, limit).with_timeout_us(SMU_TIMEOUT_US))
    }

    /// The FCH's own SMI work: ACPI mode, the BMC's sleep notification,
    /// power button and sleep; the board's `sources` besides.
    struct Fch0<'a, S, F> {
        fch: &'a SmmFch,
        smu: Option<&'a Smu<Ecam, Tsc>>,
        config: &'a SmmConfig<S>,
        sources: F,
    }

    impl<S, F: Fn(&SmmFch, &Pending)> smi::Handler for Fch0<'_, S, F> {
        fn command(&self, command: u8) {
            let fch = &self.config.fch;
            if command == fch.acpi_enable || command == fch.acpi_disable {
                sx::acpi_mode(self.fch, &fch.ports, command == fch.acpi_enable);
            } else if let Some(bmc) = self.config.bmc {
                // SAFETY: the board's KCS ports; SMM owns the CPUs.
                unsafe { bmc.report(command, self.fch.timer) };
            }
        }

        fn sources(&self, pending: &Pending) {
            (self.sources)(self.fch, pending);
        }

        fn power_button(&self) {
            let fch = &self.config.fch;
            if !sx::sci_enabled(self.fch.io(), &fch.ports) {
                sx::power_button(self.fch, &fch.ports, fch.version, self.smu);
            }
        }

        fn sleep(&self, slp_typ: u8) {
            let fch = &self.config.fch;
            sx::enter(self.fch, &fch.ports, fch.version, slp_typ, self.smu, &[]);
        }
    }

    /// The SMI handler of a SoC without SMM work of its own (Picasso,
    /// Zeppelin) on a board with SMI sources of its own: `sources` gets
    /// every SMI's sources before the power button and sleep.
    pub fn handle_with(
        _ctx: &mut SmmContext<'_>,
        config: &SmmConfig,
        sources: impl Fn(&SmmFch, &Pending),
    ) {
        with(config, |fch, smu| {
            let handler = Fch0 {
                fch,
                smu,
                config,
                sources,
            };
            smi::dispatch(
                fch.acpi(),
                fch.io(),
                &config.fch.ports,
                config.fch.command,
                &handler,
            );
        });
    }

    /// The SMI handler of a SoC without SMM work of its own on a board
    /// without SMI sources of its own.
    pub fn handle(ctx: &mut SmmContext<'_>, config: &SmmConfig) {
        handle_with(ctx, config, |_, _| {});
    }

    /// [`Fch0`], and the PSP's requests of SMM.
    struct WithPsp<'a, F, I> {
        fch0: Fch0<'a, PspLink, F>,
        variant: Variant,
        info: I,
    }

    impl<F: Fn(&SmmFch, &Pending), I: Fn(SmmInfo) -> SmmInfo> smi::Handler for WithPsp<'_, F, I> {
        fn command(&self, command: u8) {
            if command == sw::PSP_SMM_INFO {
                let link = &self.fch0.config.soc;
                link.answer_registration(
                    &link.mailbox(self.variant),
                    &self.fch0.fch.timer,
                    &self.info,
                );
            } else {
                self.fch0.command(command);
            }
        }

        fn sources(&self, pending: &Pending) {
            if pending.has(source::PSP) {
                psp::answer(self.fch0.fch.acpi(), pending);
            }
            self.fch0.sources(pending);
        }

        fn power_button(&self) {
            self.fch0.power_button();
        }

        fn sleep(&self, slp_typ: u8) {
            self.fch0.sleep(slp_typ);
        }
    }

    /// [`handle_with`] for a SoC whose handler registers with its PSP, of
    /// `variant`: `info` makes the SoC's SmmInfo of the shared one.
    #[inline(always)]
    pub(crate) fn handle_with_psp(
        config: &SmmConfig<PspLink>,
        variant: Variant,
        info: impl Fn(SmmInfo) -> SmmInfo,
        sources: impl Fn(&SmmFch, &Pending),
    ) {
        with(config, |fch, smu| {
            let handler = WithPsp {
                fch0: Fch0 {
                    fch,
                    smu,
                    config,
                    sources,
                },
                variant,
                info,
            };
            smi::dispatch(
                fch.acpi(),
                fch.io(),
                &config.fch.ports,
                config.fch.command,
                &handler,
            );
            // After the SMI's end: the PSP may send its next request.
            psp::release();
        });
    }

    /// What [`preserving_indices`] saves of the root complex's configuration
    /// space (D0F0), in the order it reads and restores them: SMN index
    /// registers 0 and 5, and the two offsets where the root complexes
    /// before SMN had the index registers of their link interface and of
    /// their memory controller. The SMN index this crate uses, D0F0xB8
    /// ([`fstart_driver_amd::smn::SMN_INDEX`]), is [`with_fch`]'s to save.
    const HOST_INDICES: [u16; 4] = {
        use fstart_driver_amd::smn::{SMN_INDEX_0, SMN_INDEX_5};
        const LINK_INTERFACE_INDEX: u16 = 0x94;
        const MEMORY_CONTROLLER_INDEX: u16 = 0xe8;
        [
            SMN_INDEX_0,
            LINK_INTERFACE_INDEX,
            SMN_INDEX_5,
            MEMORY_CONTROLLER_INDEX,
        ]
    };

    /// Run `f`, an SMI handler, with the index registers the interrupted
    /// code may be using saved around it and restored before RSM: the PCI
    /// configuration address (CF8), the RTC/CMOS and PCI_INTR indices and
    /// [`HOST_INDICES`] of the root complex at `ecam_base`. The ACPI enable
    /// path writes PCI_INTR: without this an SMI in the middle of the OS's
    /// own access through it corrupts that access. The sleep path writes
    /// the SMN index, D0F0xB8, which is not saved here: a handler that
    /// reaches SMN runs in [`with`] or [`with_fch`] inside `f`, which save
    /// it, as Phoenix's handlers do.
    pub fn preserving_indices<R>(ecam_base: u64, f: impl FnOnce() -> R) -> R {
        use fstart_core::pio::{inb, inl, outb, outl};
        use fstart_driver_amd::fch::{irq, rtc};
        const CF8: u16 = 0xcf8;
        fstart_pci::ecam::init(ecam_base as usize);
        let host = PciAddress::default();
        // SAFETY: SMM owns the CPU; each register is restored below.
        let (cf8, rtc_idx, rtc_ext, pci_intr) = unsafe {
            (
                inl(CF8),
                inb(rtc::INDEX),
                inb(rtc::EXTENDED_INDEX),
                inb(irq::INDEX as u16),
            )
        };
        // SAFETY: as above, through the installer's ECAM.
        let d0f0 = HOST_INDICES.map(|offset| unsafe { Ecam.read(host, offset) });
        let result = f();
        fstart_pci::ecam::init(ecam_base as usize);
        for (offset, value) in HOST_INDICES.into_iter().zip(d0f0) {
            // SAFETY: the value read on entry.
            unsafe { Ecam.write(host, offset, value) };
        }
        // SAFETY: the values read on entry.
        unsafe {
            outb(irq::INDEX as u16, pci_intr);
            outb(rtc::EXTENDED_INDEX, rtc_ext);
            outb(rtc::INDEX, rtc_idx);
            outl(CF8, cf8);
        }
        result
    }
}
