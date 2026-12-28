// SPDX-License-Identifier: MIT OR Apache-2.0
//! The power control unit of each socket. Until the firmware tells it that
//! initialization is complete it keeps the clocks low, and cores do not come
//! back from C6.

use crate::xeon_sp::{Error, IioStack, ThermalDesignPower};
use fstart_arch::x86::wait_us;
use fstart_core::mmio::MmioRegister;
use fstart_pci::ecam::EcamDevice;
use tock_registers::{
    LocalRegisterCopy, RegisterLongName,
    interfaces::{ReadWriteable, Readable, Writeable},
    register_bitfields,
};

register_bitfields![u32,
    /// Bit 31 of the registers that only have a lock here.
    Locked [ LOCK OFFSET(31) NUMBITS(1) [] ],
    /// `PACKAGE_RAPL_LIMIT`, function 0, offsets 0xe8 and 0xec (32-bit each):
    /// the sustained limit, then the short one. The lock is in the second.
    PowerLimit [
        /// In the units of `MSR_RAPL_POWER_UNIT`, 1/8 W.
        POWER OFFSET(0) NUMBITS(15) [],
        ENABLE OFFSET(15) NUMBITS(1) [],
        /// The averaging window is 2 to this power, in units of 1/1024 s.
        WINDOW OFFSET(17) NUMBITS(5) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// `BIOS_MAILBOX_INTERFACE`, function 1, offset 0x90 (32-bit).
    Mailbox [
        /// A [`Command`]; afterwards an error code, 0 for none.
        COMMAND OFFSET(0) NUMBITS(8) [],
        BUSY OFFSET(31) NUMBITS(1) []
    ],
    /// The misc configuration, which the mailbox reads and writes: what
    /// hardware P-states may do by themselves.
    MiscConfig [
        /// Raise a core straight to its highest clock when it has work.
        ROCKETING OFFSET(8) NUMBITS(1) [],
        /// Raise a core only as far as it gains from it.
        SCALABILITY OFFSET(9) NUMBITS(1) [],
        /// At the power limit, slow down first what asks for economy.
        PRIORITIZE_LIMIT OFFSET(10) NUMBITS(1) [],
        DYNAMIC_L1_DISABLE OFFSET(22) NUMBITS(1) []
    ],
    /// `BIOS_RESET_CPL`, function 1, offset 0x94 (32-bit): the steps the
    /// firmware completed and those the unit has acted on.
    ResetComplete [
        FIRMWARE3 OFFSET(3) NUMBITS(1) [],
        FIRMWARE4 OFFSET(4) NUMBITS(1) [],
        UNIT3 OFFSET(11) NUMBITS(1) [],
        UNIT4 OFFSET(12) NUMBITS(1) []
    ],
    /// `SAPMCTL`, function 1, offset 0xb0 (32-bit).
    SystemAgentPower [
        /// The FSP sets these; they must be clear.
        FSP_LEFTOVER OFFSET(28) NUMBITS(3) [],
        LOCK OFFSET(31) NUMBITS(1) []
    ],
    /// `PKG_CST_ENTRY_CRITERIA_MASK`, function 2, offset 0x8c (32-bit): the
    /// PCIe ports that must be in L1 for a package C-state.
    PortsInL1 [ PCIE OFFSET(0) NUMBITS(24) [] ],
    /// `PKG_CST_ENTRY_CRITERIA_MASK2`, function 2, offset 0x90 (32-bit), for
    /// the links between sockets.
    LinksInL1 [ UPI OFFSET(0) NUMBITS(3) [] ],
    /// `PROCHOT_RESPONSE_RATIO`, function 2, offset 0xb0 (32-bit).
    ProchotResponse [ RATIO OFFSET(0) NUMBITS(8) [] ],
    /// `DYNAMIC_PERF_POWER_CTL`, function 2, offset 0xdc (32-bit).
    DynamicPower [
        MEMORY_POWER_OVERRIDE OFFSET(10) NUMBITS(1) [],
        UNCORE_LIMIT_OVERRIDE OFFSET(20) NUMBITS(1) []
    ],
    /// `FLEX_RATIO`, function 3, offset 0xa0 (32-bit). Locked as coreboot does
    /// (`pcu3.c`); the vendor firmware leaves it 0.
    FlexRatio [ OC_LOCK OFFSET(20) NUMBITS(1) [] ],
    /// Function 3, offset 0xf4 (32-bit), which no public document describes.
    MeshPower [
        /// Set by the FSP. The mesh then keeps its highest clock when the
        /// package reaches its power limit, and the cores alone slow down.
        KEEP_CLOCK OFFSET(20) NUMBITS(1) []
    ],
    /// `C2C3TT`, function 1, offset 0xdc (32-bit): how long a package stays
    /// in C2 before it enters C3, in microseconds.
    PackageC3Delay [ MICROSECONDS OFFSET(0) NUMBITS(12) [] ],
    /// `PERF_P_LIMIT_CONTROL`, function 2, offset 0xe4 (32-bit): how the
    /// clock of one socket follows the other's.
    PeerLimit [
        ENABLE OFFSET(0) NUMBITS(1) [],
        /// Ratios below which a socket does not report its own.
        THRESHOLD OFFSET(1) NUMBITS(5) [],
        /// The highest ratio a socket is raised to.
        CLIP OFFSET(7) NUMBITS(5) [],
        /// How far below the peer a socket may stay.
        DIFFERENTIAL OFFSET(15) NUMBITS(3) []
    ]
];

/// The unit is on the first bus of a socket's second stack.
const STACK: u8 = 1;
const DEVICE: u8 = 30;
/// How long the unit may take, in microseconds: 5 s.
const TIMEOUT_US: u32 = 5_000_000;

/// What the mailbox takes. Only the first two are public.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Command {
    ReadMiscConfig = 0x05,
    WriteMiscConfig = 0x06,
    /// Returns the regulators that feed memory, one bit each.
    DramRegulators = 0x98,
    /// Meter the power of the memory controllers in the mask.
    EnableDramPower = 0x9f,
    DramPowerStatus = 0xa0,
    /// Pass the temperatures of the modules to their controllers.
    EnableDramThermal = 0xa2,
    DramThermalStatus = 0xa3,
    /// The modules on a channel: controller in bits 7:0, channel in 15:8, and
    /// one bit for each slot in 23:16.
    DramChannel = 0xa4,
    /// The regulator of a controller: controller in bits 7:0, address in 15:8.
    DramRegulator = 0xa5,
    /// The pace of the patrol scrubber: controller in bits 7:0, interval in
    /// 15:8.
    ScrubInterval = 0xaa,
}

pub(super) struct Pcu {
    pub(super) socket: u8,
    bus: u8,
}

/// The units, that of the boot processor's socket (0) last: its completion
/// ends the system's.
pub(super) fn units(stacks: &[IioStack]) -> impl Iterator<Item = Pcu> {
    let of = |boot: bool| {
        (stacks.iter())
            .filter(move |stack| stack.index == STACK && (stack.socket == 0) == boot)
            .map(|stack| Pcu {
                socket: stack.socket,
                bus: stack.first_bus,
            })
    };
    of(false).chain(of(true))
}

impl Pcu {
    pub(super) fn register<R: RegisterLongName>(
        &self,
        function: u8,
        offset: u16,
    ) -> MmioRegister<u32, R> {
        // SAFETY: a register of the unit, which only the BSP programs.
        unsafe { EcamDevice::new(self.bus, DEVICE, function).register(offset) }
    }

    fn wait(&self, what: &str, done: impl FnMut() -> bool) -> Result<(), Error> {
        if wait_us(TIMEOUT_US, done) {
            return Ok(());
        }
        fstart_log::error!(
            "socket {}: power control unit: {} timed out",
            self.socket,
            what
        );
        Err(Error::PowerControl)
    }

    /// Give the unit `command` with `data`, and return its answer.
    pub(super) fn mailbox(&self, command: Command, data: u32) -> Result<u32, Error> {
        let interface = self.register::<Mailbox::Register>(1, 0x90);
        let content = self.register::<()>(1, 0x8c);
        self.wait("mailbox", || !interface.is_set(Mailbox::BUSY))?;
        content.set(data);
        interface.write(Mailbox::COMMAND.val(command as u32) + Mailbox::BUSY::SET);
        self.wait("mailbox command", || !interface.is_set(Mailbox::BUSY))?;
        let error = interface.read(Mailbox::COMMAND);
        if error != 0 {
            fstart_log::error!("socket {}: mailbox error {:#x}", self.socket, error);
            return Err(Error::PowerControl);
        }
        Ok(content.get())
    }

    fn initialize(&self) -> Result<(), Error> {
        // The unit wants a configuration written even if it is its own.
        let mut config = LocalRegisterCopy::<u32, MiscConfig::Register>::new(
            self.mailbox(Command::ReadMiscConfig, 0)?,
        );
        config.modify(
            MiscConfig::ROCKETING::SET
                + MiscConfig::SCALABILITY::SET
                + MiscConfig::PRIORITIZE_LIMIT::SET
                + MiscConfig::DYNAMIC_L1_DISABLE::SET,
        );
        self.mailbox(Command::WriteMiscConfig, config.get())?;
        self.register::<SystemAgentPower::Register>(1, 0xb0)
            .modify(SystemAgentPower::FSP_LEFTOVER::CLEAR);
        self.register::<PortsInL1::Register>(2, 0x8c)
            .modify(PortsInL1::PCIE.val(0xff_ffff));
        self.register::<LinksInL1::Register>(2, 0x90)
            .modify(LinksInL1::UPI.val(7));
        self.register::<ProchotResponse::Register>(2, 0xb0)
            .write(ProchotResponse::RATIO.val(10));
        self.register::<DynamicPower::Register>(2, 0xdc).modify(
            DynamicPower::MEMORY_POWER_OVERRIDE::CLEAR + DynamicPower::UNCORE_LIMIT_OVERRIDE::SET,
        );
        self.register::<MeshPower::Register>(3, 0xf4)
            .modify(MeshPower::KEEP_CLOCK::CLEAR);
        self.register::<PackageC3Delay::Register>(1, 0xdc)
            .modify(PackageC3Delay::MICROSECONDS.val(16));
        self.register::<PeerLimit::Register>(2, 0xe4).modify(
            PeerLimit::ENABLE::SET
                + PeerLimit::THRESHOLD.val(15)
                + PeerLimit::CLIP.val(31)
                + PeerLimit::DIFFERENTIAL.val(1),
        );
        Ok(())
    }

    fn complete(&self, ThermalDesignPower(power): ThermalDesignPower) -> Result<(), Error> {
        // The specified power over a second, a fifth more for 2 ms.
        self.register::<PowerLimit::Register>(0, 0xe8).write(
            PowerLimit::POWER.val(power) + PowerLimit::ENABLE::SET + PowerLimit::WINDOW.val(10),
        );
        self.register::<PowerLimit::Register>(0, 0xec).write(
            PowerLimit::POWER.val(power * 6 / 5)
                + PowerLimit::ENABLE::SET
                + PowerLimit::WINDOW.val(1)
                + PowerLimit::LOCK::SET,
        );
        // `PMAX` must be locked before the last step.
        self.lock(0, 0xf0);
        for (function, offset) in [
            // Turbo activation ratio, P-state limits.
            (0, 0xb0),
            (0, 0xd8),
            // Desired cores, system agent power.
            (1, 0xa0),
            (1, 0xb0),
            // DRAM power information and limit.
            (2, 0xac),
            (2, 0xf0),
            // Configurable TDP.
            (3, 0x60),
            // Platform power limit and information.
            (6, 0xac),
            (6, 0xb4),
        ] {
            self.lock(function, offset);
        }
        let flex = self.register::<FlexRatio::Register>(3, 0xa0);
        flex.modify(FlexRatio::OC_LOCK::SET);
        if !flex.is_set(FlexRatio::OC_LOCK) {
            fstart_log::warn!("socket {}: PCU flex ratio lock did not latch", self.socket);
        }
        let state = self.register::<ResetComplete::Register>(1, 0x94);
        state.modify(ResetComplete::FIRMWARE3::SET);
        self.wait("reset step 3", || state.is_set(ResetComplete::UNIT3))?;
        state.modify(ResetComplete::FIRMWARE4::SET);
        self.wait("reset step 4", || state.is_set(ResetComplete::UNIT4))?;
        Ok(())
    }

    fn lock(&self, function: u8, offset: u16) {
        let reg = self.register::<Locked::Register>(function, offset);
        reg.modify(Locked::LOCK::SET);
        if !reg.is_set(Locked::LOCK) {
            fstart_log::warn!(
                "socket {}: PCU fn {} offset {:#x} lock did not latch",
                self.socket,
                function,
                offset
            );
        }
    }
}

/// Prepare the units before the processors start.
pub(super) fn initialize(stacks: &[IioStack]) -> Result<(), Error> {
    units(stacks).try_for_each(|unit| unit.initialize())
}

/// Set the power limits of processors specified for `power`, tell the units
/// that initialization is complete, and lock them.
pub(super) fn complete(stacks: &[IioStack], power: ThermalDesignPower) -> Result<(), Error> {
    units(stacks).try_for_each(|unit| unit.complete(power))
}
