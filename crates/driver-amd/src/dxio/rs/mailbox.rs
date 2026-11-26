// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Rs/Brh MPIO mailbox (Siena AmdNbioPei `ffcfa331` and V241 Turin
//! AmdNbioPei `75d09cff`): bit 31 ready, six
//! arguments, the request in bits 19:8, then a separate doorbell. Unlike the
//! vendor code, every wait is bounded, all-ones is an unavailable register
//! and a rejected request is an error.

use crate::smn::{SmnAccess, SmnReg};
use core::num::NonZeroU32;
use fstart_core::services::Timer;
use tock_registers::{
    LocalRegisterCopy,
    interfaces::{Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// SMN 0x0C9109C8 (32-bit), C2PMSG 5 (openSIL MpioLib.c
    /// `MPIO_C2PMSG_RESPONSE_ADDRESS`): the request's status, the
    /// request, and ready.
    pub Control [
        STATUS OFFSET(0) NUMBITS(8) [],
        REQUEST OFFSET(8) NUMBITS(12) [],
        READY OFFSET(31) NUMBITS(1) []
    ]
];

pub const CONTROL: SmnReg<Control::Register> = SmnReg::new(0x0c91_09c8);
/// SMN 0x0C9109CC (32-bit each, [`ARGUMENT_COUNT`] of them up to
/// 0x0C9109E0), openSIL MpioLib.c `MPIO_C2PMSG_ARGUMENT_0_ADDRESS` to
/// `_5_`: the request's arguments, read back with its response.
pub const ARGUMENTS: SmnReg = SmnReg::new(0x0c91_09cc);
/// SMN 0x0C910554 (32-bit), C2PMSG 21 (openSIL MpioLib.c
/// `MPIO_C2PMSG_DOORBELL_ADDRESS`): written to send the request. Turin
/// uses 0x0C910954 instead; Genoa and Siena this one.
pub const DOORBELL: SmnReg = SmnReg::new(0x0c91_0554);
/// Brh C2PMSG doorbell, SMN 0x0c910954 (32-bit).
pub const DOORBELL_BRH: SmnReg = SmnReg::new(0x0c91_0954);
/// SMN 0x0C91_0954 (32-bit): MPIO doorbell on newer IODs (BRH and WH).
pub const DOORBELL_V2: SmnReg = SmnReg::new(0x0c91_0954);
pub const ARGUMENT_COUNT: usize = 6;

pub mod msg {
    pub const STATUS: u16 = 1;
    pub const GLOBAL_CONFIG: u16 = 2;
    pub const GET_ASK: u16 = 3;
    /// Enable MPIO clock gating after SMU clock gating (`MPIO_ENABLE_CG`).
    pub const ENABLE_CG: u16 = 5;
    pub const TRANSFER_ASK: u16 = 7;
    pub const EXT_ATTRIBUTES: u16 = 8;
    /// A PCIe core strap ([`super::super::strap`]).
    pub const WRITE_STRAP: u16 = 0x0c;
    pub const I2C_ENUMERATE: u16 = 0x10;
    pub const I2C_DEVICE: u16 = 0x11;
    pub const PCIE_PROXY: u16 = 0x26;
    pub const UBM_PERST: u16 = 0x2a;
    pub const SETUP_LINK: u16 = 0x304;
    pub const UPDATE_LINK: u16 = 0x322;
}

/// SETUP_LINK's argument0 masks, not additional request IDs.
pub mod phase {
    pub const MAP: u32 = 1;
    pub const CONFIGURE: u32 = 6;
    pub const PERST: u32 = 8;
    pub const TRAIN: u32 = 0x30;
}

/// A finite number of SMN reads for each ready/completion wait. Time spent
/// in SMN accesses is additional to the requested inter-poll delays.
#[derive(Clone, Copy)]
pub struct Poll {
    pub reads: NonZeroU32,
    pub interval_us: NonZeroU32,
}
impl Default for Poll {
    fn default() -> Self {
        Self {
            reads: NonZeroU32::new(100_000).unwrap(),
            interval_us: NonZeroU32::new(100).unwrap(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidRequest(u16),
    ReadyTimeout,
    CompletionTimeout,
    IdleTimeout,
    Unavailable,
    Rejected(u8),
    /// A previous transport failure left firmware ownership unresolved.
    Poisoned,
    /// Empty/oversized alias view list or an invalid reference index.
    InvalidView,
}

/// Discover aliases of a reference mailbox among at most eight host-bridge
/// views. Two different cookies avoid mistaking an unrelated constant value
/// for an alias. Restore the exact argument word and verify every view.
/// No control/doorbell write or firmware command is issued.
///
/// # Safety
/// The caller exclusively owns ALL views and has established protocol idle
/// on them. Argument5 is host-writable, with no outstanding request or DMA.
/// On any error abort initialization; never use a failed restore as permission
/// to create a fresh session or submit another operation.
pub unsafe fn alias_mask<A: SmnAccess>(views: &[A], reference: usize) -> Result<u8, Error> {
    if views.is_empty() || views.len() > 8 || reference >= views.len() {
        return Err(Error::InvalidView);
    }
    let scratch = ARGUMENTS.offset(4 * (ARGUMENT_COUNT as u32 - 1));
    let mut previous = [0u32; 8];
    for (i, view) in views.iter().enumerate() {
        let control = view.reg(CONTROL).get();
        if control == u32::MAX {
            return Err(Error::Unavailable);
        }
        if !Control::READY.is_set(control) {
            return Err(Error::ReadyTimeout);
        }
        previous[i] = view.reg(scratch).get();
    }
    let mut aliases = ((1u16 << views.len()) - 1) as u8;
    for cookie in [!previous[reference], previous[reference] ^ 0xa5a5_5a5a] {
        views[reference].reg(scratch).set(cookie);
        for (i, view) in views.iter().enumerate() {
            if view.reg(scratch).get() != cookie {
                aliases &= !(1 << i);
            }
        }
    }
    views[reference].reg(scratch).set(previous[reference]);
    for (i, view) in views.iter().enumerate() {
        if view.reg(scratch).get() != previous[i] {
            return Err(Error::Poisoned);
        }
    }
    if aliases & (1 << reference) == 0 {
        return Err(Error::Unavailable);
    }
    Ok(aliases)
}

/// How the request goes into [`Control::REQUEST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// S8040/NFX's retained interface, including the posted-request bits.
    Retained,
    /// The Onyx's installed `MpioServiceRequestCommon` (at 0x20042E10)
    /// masks the shifted request with 0xFFFF; openSIL MpioLib.c also keeps
    /// only its low byte.
    LowByte,
}

/// Exclusive use of one selected SMN space's MPIO mailbox. A transport
/// failure poisons the session: the firmware might still own DMA buffers.
/// Do not create a replacement session to bypass a timeout.
pub struct Mailbox {
    poll: Poll,
    encoding: Encoding,
    doorbell: SmnReg,
    poisoned: bool,
}
impl Mailbox {
    /// # Safety
    /// `smn` supplied to subsequent calls always selects the same Siena
    /// instance, exclusively owned for this session. It is idle or a prior
    /// firmware operation has completed. Recovery after a timeout requires
    /// re-establishing firmware/DMA ownership, not merely reconstructing this.
    pub const unsafe fn new(poll: Poll) -> Self {
        unsafe { Self::new_with_encoding(poll, Encoding::Retained) }
    }
    /// Same ownership requirements as [`Self::new`]. Select the verified
    /// command encoding before the first request, never after a failure.
    /// # Safety
    /// Caller verifies the selected firmware interface and owns the controller.
    pub const unsafe fn new_with_encoding(poll: Poll, encoding: Encoding) -> Self {
        unsafe { Self::new_with_doorbell(poll, encoding, DOORBELL) }
    }
    /// Same ownership requirements as [`Self::new`], selecting a specific
    /// doorbell register (e.g. [`DOORBELL_V2`] on BRH/WH IODs).
    /// # Safety
    /// Caller verifies the selected firmware interface and owns the controller.
    pub const unsafe fn new_with_doorbell(
        poll: Poll,
        encoding: Encoding,
        doorbell: SmnReg,
    ) -> Self {
        Self {
            poll,
            encoding,
            doorbell,
            poisoned: false,
        }
    }

    /// Use Brh's doorbell and full retained request IDs.
    /// # Safety
    /// The caller owns the selected Brh controller and all its aliases;
    /// no previous command or foreign DMA can still be active.
    pub const unsafe fn new_brh(poll: Poll) -> Self {
        Self {
            poll,
            encoding: Encoding::Retained,
            doorbell: DOORBELL_BRH,
            poisoned: false,
        }
    }

    /// Wait for ready: `poll.reads` reads at most, all ones is an
    /// unavailable register at once.
    async fn ready(&self, smn: &impl SmnAccess, timer: &dyn Timer) -> Result<u32, Error> {
        let interval = u64::from(self.poll.interval_us.get());
        let reads = self.poll.reads.get();
        for i in 0..reads {
            match smn.reg(CONTROL).get() {
                u32::MAX => return Err(Error::Unavailable),
                value if Control::READY.is_set(value) => return Ok(value),
                _ => {}
            }
            if i + 1 < reads {
                fstart_core::task::delay_us(timer, interval).await;
            }
        }
        Err(Error::ReadyTimeout)
    }

    /// Send and collect all six reply words. Invalid IDs (including the
    /// donor's silent no-op 0xff) are rejected before any SMN access.
    ///
    /// # Safety
    /// Arguments obey the retained firmware's command ABI. Pointed buffers
    /// are physically addressable, coherent, reserved and live until firmware
    /// releases them. A timeout does NOT release those buffers. This raw
    /// transport neither allocates DMA memory nor establishes its lifetime.
    pub async unsafe fn request(
        &mut self,
        smn: &impl SmnAccess,
        request: u16,
        arguments: [u32; ARGUMENT_COUNT],
        timer: &dyn Timer,
    ) -> Result<[u32; ARGUMENT_COUNT], Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if request == 0 || request == 0xff || request > 0xfff {
            return Err(Error::InvalidRequest(request));
        }
        let wire = match self.encoding {
            Encoding::Retained => request,
            Encoding::LowByte => request & 0xff,
        };
        if wire == 0 || wire == 0xff {
            return Err(Error::InvalidRequest(request));
        }
        let result = async {
            self.ready(smn, timer).await?;
            for (i, value) in arguments.into_iter().enumerate() {
                smn.reg(ARGUMENTS.offset(4 * i as u32)).set(value);
            }
            smn.reg(CONTROL).write(Control::REQUEST.val(wire.into()));
            smn.reg(self.doorbell).set(u32::MAX);
            let value = self.ready(smn, timer).await.map_err(|e| match e {
                Error::ReadyTimeout => Error::CompletionTimeout,
                e => e,
            })?;
            // Collect arguments even when the firmware rejects the request.
            let reply = core::array::from_fn(|i| smn.reg(ARGUMENTS.offset(4 * i as u32)).get());
            let status =
                LocalRegisterCopy::<u32, Control::Register>::new(value).read(Control::STATUS) as u8;
            // Retained UBM device detail in V241 accepts both status 0
            // and 1. All other requests still require the normal ACK.
            if status != 1
                && !(request == msg::I2C_DEVICE
                    && status == 0
                    && matches!(self.encoding, Encoding::Retained))
            {
                return Err(Error::Rejected(status));
            }
            Ok(reply)
        }
        .await;
        if matches!(
            result,
            Err(Error::ReadyTimeout | Error::CompletionTimeout | Error::Unavailable)
        ) {
            self.poisoned = true;
        }
        result
    }

    /// Pointer-free STATUS query, retaining all six reply words for
    /// diagnostics. It does not submit configuration or start training.
    pub async fn status(
        &mut self,
        smn: &impl SmnAccess,
        timer: &dyn Timer,
    ) -> Result<[u32; ARGUMENT_COUNT], Error> {
        // SAFETY: STATUS's zero arguments contain no addresses.
        unsafe {
            self.request(smn, msg::STATUS, [0; ARGUMENT_COUNT], timer)
                .await
        }
    }

    /// Enable MPIO clock gating (`MPIO_ENABLE_CG`, 0x05) after SMU feature
    /// enablement (`SmuMpioClockGatingRTBCallBack`: Genoa/Siena `AmdNbioDxe`
    /// `0x1648` sends `[0, 0, 0]`; Turin `AmdNbioDxe` `0x3aa0` sends
    /// `[clock_gating, lclk_deep_sleep, unused_tile_cg]`).
    pub async fn enable_clock_gating(
        &mut self,
        smn: &impl SmnAccess,
        args: [u32; 3],
        timer: &dyn Timer,
    ) -> Result<(), Error> {
        // SAFETY: MPIO_ENABLE_CG takes three scalar flags and no DMA addresses.
        unsafe {
            self.request(
                smn,
                msg::ENABLE_CG,
                [args[0], args[1], args[2], 0, 0, 0],
                timer,
            )
            .await
        }
        .map(drop)
    }

    /// Status command has no pointers. Bound the protocol-level idle loop
    /// too: a responsive mailbox can indefinitely report a busy firmware.
    pub async fn wait_idle(
        &mut self,
        smn: &impl SmnAccess,
        timer: &dyn Timer,
        attempts: NonZeroU32,
    ) -> Result<(), Error> {
        for i in 0..attempts.get() {
            let reply = self.status(smn, timer).await?;
            if reply[0] == 0 {
                return Ok(());
            }
            if i + 1 < attempts.get() {
                fstart_core::task::delay_us(timer, u64::from(self.poll.interval_us.get())).await;
            }
        }
        self.poisoned = true;
        Err(Error::IdleTimeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smn::model::Model;
    use crate::smn::{SMN_DATA, Smn};
    use fstart_core::services::timer::ManualTimer;
    use fstart_core::task::block_on;
    use fstart_pci::{ConfigRegionAccess, PciAddress};

    #[derive(Clone)]
    struct Firmware {
        model: Model,
        status: u32,
        busy: bool,
        doorbell: SmnReg,
    }
    impl ConfigRegionAccess for Firmware {
        unsafe fn read(&self, a: PciAddress, off: u16) -> u32 {
            unsafe { self.model.read(a, off) }
        }
        unsafe fn write(&self, a: PciAddress, off: u16, value: u32) {
            unsafe { self.model.write(a, off, value) };
            let mut state = self.model.0.borrow_mut();
            if off == SMN_DATA && state.index[&a.bus()] == self.doorbell.address() {
                state.smn.insert((a.bus(), CONTROL.address()), self.status);
                for i in 0..6 {
                    state.smn.insert(
                        (a.bus(), ARGUMENTS.offset(i * 4).address()),
                        if self.busy { 1 } else { i + 10 },
                    );
                }
            }
        }
    }
    fn setup(status: u32) -> (Firmware, Smn<Firmware>, Mailbox) {
        let fw = Firmware {
            model: Model::default(),
            status,
            busy: false,
            doorbell: DOORBELL,
        };
        fw.model
            .0
            .borrow_mut()
            .smn
            .insert((0x80, CONTROL.address()), 1 << 31);
        let smn = unsafe { Smn::on_bus(fw.clone(), 0x80) };
        let mailbox = unsafe {
            Mailbox::new(Poll {
                reads: NonZeroU32::new(3).unwrap(),
                interval_us: NonZeroU32::new(2).unwrap(),
            })
        };
        (fw, smn, mailbox)
    }

    #[test]
    fn brh_uses_the_new_doorbell_and_keeps_posted_request_ids() {
        use crate::smn::testing::SmnSpace;
        let mut space = SmnSpace::default();
        space.set(CONTROL, 1 << 31);
        space.on_write = Some(|space, address, value| {
            assert_ne!(address, DOORBELL.address());
            if address == DOORBELL_BRH.address() {
                assert_eq!(value, u32::MAX);
                assert_eq!(space.get(CONTROL), u32::from(msg::SETUP_LINK) << 8);
                space.set(CONTROL, 0x8000_0001);
            }
        });
        let mut mailbox = unsafe { Mailbox::new_brh(Poll::default()) };
        let args = [1, 2, 3, 4, 5, 6];
        assert_eq!(
            unsafe {
                block_on(mailbox.request(&space.smn(), msg::SETUP_LINK, args, &ManualTimer::new()))
            },
            Ok(args)
        );
    }

    #[test]
    fn aliases_are_not_roots_and_two_cookies_exclude_a_coincidental_constant() {
        use crate::smn::testing::SmnSpace;
        fn only_scratch(_: &SmnSpace, address: u32, _: u32) {
            assert_eq!(address, ARGUMENTS.offset(20).address());
        }
        let mut a = SmnSpace::default();
        a.on_write = Some(only_scratch);
        let b = SmnSpace::default();
        for space in [&a, &b] {
            space.set(CONTROL, 1 << 31);
        }
        a.set(ARGUMENTS.offset(20), 0x12345678);
        b.set(ARGUMENTS.offset(20), !0x12345678);
        let views = [a.smn(), b.smn(), a.smn()];
        assert_eq!(unsafe { alias_mask(&views, 0) }, Ok(0b101));
        assert_eq!(a.get(ARGUMENTS.offset(20)), 0x12345678);
        assert_eq!(b.get(ARGUMENTS.offset(20)), !0x12345678);
        let eight = core::array::from_fn::<_, 8, _>(|_| a.smn());
        assert_eq!(unsafe { alias_mask(&eight, 7) }, Ok(0xff));
        assert_eq!(
            unsafe { alias_mask(&views[..0], 0) },
            Err(Error::InvalidView)
        );
        assert_eq!(unsafe { alias_mask(&views, 3) }, Err(Error::InvalidView));
    }

    #[test]
    fn alias_preflight_never_writes_a_busy_view_and_restore_failure_is_fatal() {
        use crate::smn::testing::SmnSpace;
        let mut a = SmnSpace::default();
        let b = SmnSpace::default();
        a.set(CONTROL, 1 << 31);
        a.set(ARGUMENTS.offset(20), 42);
        assert_eq!(
            unsafe { alias_mask(&[a.smn(), b.smn()], 0) },
            Err(Error::ReadyTimeout)
        );
        assert_eq!(a.get(ARGUMENTS.offset(20)), 42);
        a.on_write = Some(|space, address, value| {
            if value == 42 {
                space.set(address, 43);
            }
        });
        assert_eq!(unsafe { alias_mask(&[a.smn()], 0) }, Err(Error::Poisoned));
    }

    #[test]
    fn exact_order_and_six_arguments_on_selected_root_bus() {
        let (fw, smn, mut mailbox) = setup(0x8000_0001);
        let reply = unsafe {
            block_on(mailbox.request(
                &smn,
                msg::SETUP_LINK,
                [1, 2, 3, 4, 5, 6],
                &ManualTimer::ticking(),
            ))
        }
        .unwrap();
        assert_eq!(reply, [10, 11, 12, 13, 14, 15]);
        let log = &fw.model.0.borrow().log;
        assert_eq!(log.len(), 8);
        for (i, &entry) in log[..6].iter().enumerate() {
            assert_eq!(
                entry,
                (0x80, ARGUMENTS.offset(4 * i as u32).address(), i as u32 + 1)
            );
        }
        assert_eq!(log[6], (0x80, CONTROL.address(), 0x30400));
        assert_eq!(log[7], (0x80, DOORBELL.address(), u32::MAX));
    }

    #[test]
    fn v2_doorbell_preserves_control_before_doorbell_order() {
        let fw = Firmware {
            model: Model::default(),
            status: 0x8000_0001,
            busy: false,
            doorbell: DOORBELL_V2,
        };
        fw.model
            .0
            .borrow_mut()
            .smn
            .insert((0x80, CONTROL.address()), 1 << 31);
        let smn = unsafe { Smn::on_bus(fw.clone(), 0x80) };
        let mut mailbox = unsafe {
            Mailbox::new_with_doorbell(
                Poll {
                    reads: NonZeroU32::new(3).unwrap(),
                    interval_us: NonZeroU32::new(2).unwrap(),
                },
                Encoding::Retained,
                DOORBELL_V2,
            )
        };
        let timer = ManualTimer::new();
        let reply = fstart_core::task::block_on(unsafe {
            mailbox.request(&smn, msg::SETUP_LINK, [1, 2, 3, 4, 5, 6], &timer)
        })
        .unwrap();
        assert_eq!(reply, [10, 11, 12, 13, 14, 15]);
        let log = &fw.model.0.borrow().log;
        assert_eq!(log.len(), 8);
        for (i, &entry) in log[..6].iter().enumerate() {
            assert_eq!(
                entry,
                (0x80, ARGUMENTS.offset(4 * i as u32).address(), i as u32 + 1)
            );
        }
        assert_eq!(log[6], (0x80, CONTROL.address(), 0x30400));
        assert_eq!(log[7], (0x80, DOORBELL_V2.address(), u32::MAX));
    }

    #[test]
    fn genoa_posted_flags_are_host_only_not_control_bits() {
        let (fw, smn, original) = setup(0x8000_0001);
        let mut mailbox = unsafe { Mailbox::new_with_encoding(original.poll, Encoding::LowByte) };
        let timer = ManualTimer::ticking();
        unsafe { block_on(mailbox.request(&smn, msg::SETUP_LINK, [6, 0, 0, 0, 0, 0], &timer)) }
            .unwrap();
        unsafe { block_on(mailbox.request(&smn, msg::UPDATE_LINK, [0; 6], &timer)) }.unwrap();
        assert_eq!(fw.model.0.borrow().log[6], (0x80, CONTROL.address(), 0x400));
        assert_eq!(
            fw.model.0.borrow().log[14],
            (0x80, CONTROL.address(), 0x2200)
        );
        let count = fw.model.0.borrow().log.len();
        for id in [0x300, 0x3ff] {
            assert_eq!(
                unsafe { block_on(mailbox.request(&smn, id, [0; 6], &timer)) },
                Err(Error::InvalidRequest(id))
            );
        }
        assert_eq!(fw.model.0.borrow().log.len(), count);
    }

    #[test]
    fn bounded_failures_poison_and_do_not_submit_again() {
        for (value, error) in [
            (0, Error::CompletionTimeout),
            (u32::MAX, Error::Unavailable),
        ] {
            let (fw, smn, mut mailbox) = setup(value);
            let timer = ManualTimer::ticking();
            assert_eq!(
                unsafe { block_on(mailbox.request(&smn, 7, [0; 6], &timer)) },
                Err(error)
            );
            let count = fw.model.0.borrow().log.len();
            assert_eq!(
                unsafe { block_on(mailbox.request(&smn, 7, [0; 6], &timer)) },
                Err(Error::Poisoned)
            );
            assert_eq!(fw.model.0.borrow().log.len(), count);
            assert!(timer.now() <= 10);
        }
        let (fw, smn, mut mailbox) = setup(0x8000_0001);
        fw.model
            .0
            .borrow_mut()
            .smn
            .insert((0x80, CONTROL.address()), 0);
        assert_eq!(
            unsafe { block_on(mailbox.request(&smn, 7, [0; 6], &ManualTimer::ticking())) },
            Err(Error::ReadyTimeout)
        );
        assert!(fw.model.0.borrow().log.is_empty());
    }

    #[test]
    fn invalid_ids_do_not_touch_hardware_and_rejections_are_not_success() {
        let (fw, smn, mut mailbox) = setup(0x8000_00fe);
        for id in [0, 0xff, 0x1000] {
            assert_eq!(
                unsafe { block_on(mailbox.request(&smn, id, [0; 6], &ManualTimer::ticking())) },
                Err(Error::InvalidRequest(id))
            );
        }
        assert!(fw.model.0.borrow().log.is_empty());
        assert_eq!(
            unsafe { block_on(mailbox.request(&smn, 7, [0; 6], &ManualTimer::ticking())) },
            Err(Error::Rejected(0xfe))
        );
    }

    #[test]
    fn responsive_but_never_idle_is_bounded() {
        let (mut fw, _, mut mailbox) = setup(0x8000_0001);
        fw.busy = true;
        let smn = unsafe { Smn::on_bus(fw.clone(), 0x80) };
        assert_eq!(
            block_on(mailbox.wait_idle(&smn, &ManualTimer::ticking(), NonZeroU32::new(3).unwrap())),
            Err(Error::IdleTimeout)
        );
        assert_eq!(fw.model.0.borrow().log.len(), 3 * 8);
    }

    #[test]
    fn enable_clock_gating_sends_command_5_with_scalar_flags() {
        let (fw, smn, mut mailbox) = setup(0x8000_0001);
        let timer = ManualTimer::ticking();
        block_on(mailbox.enable_clock_gating(&smn, [1, 1, 0], &timer)).unwrap();
        let log = &fw.model.0.borrow().log;
        assert_eq!(log[0], (0x80, ARGUMENTS.address(), 1));
        assert_eq!(log[1], (0x80, ARGUMENTS.offset(4).address(), 1));
        assert_eq!(log[2], (0x80, ARGUMENTS.offset(8).address(), 0));
        assert_eq!(
            log[6],
            (0x80, CONTROL.address(), u32::from(msg::ENABLE_CG) << 8)
        );
        assert_eq!(log[7], (0x80, DOORBELL.address(), u32::MAX));
    }
}
