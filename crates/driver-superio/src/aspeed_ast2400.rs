//! ASPEED AST2400/AST2500 BMC Super I/O.
//!
//! Configuration mode is entered with
//! `0xA5` twice and left with a raw `0xAA` to the index port. Besides the
//! usual LDNs the BMC exposes an iLPC2AHB bridge (LDN 0xd) through which the
//! host reads and writes BMC registers, e.g. the SCU pin multiplexing.
//!
//! LDNs: SUART1=2, SUART2=3, SWC=4, KBC=5, GPIO=7, SUART3=0xb, SUART4=0xc,
//! iLPC2AHB=0xd, mailbox=0xe.

use tock_registers::register_bitfields;

use crate::generic::ConfigMode;
use crate::{IoResource, SuperIo, SuperIoChip};

pub use crate::{ComPortConfig, SuperIoConfig};

pub const SUART1: u8 = 0x2;
pub const SUART2: u8 = 0x3;
pub const SWC: u8 = 0x4;
pub const KBC: u8 = 0x5;
pub const GPIO: u8 = 0x7;
pub const SUART3: u8 = 0xb;
pub const SUART4: u8 = 0xc;
pub const ILPC2AHB: u8 = 0xd;
pub const MAILBOX: u8 = 0xe;

/// The Super I/O config port the BMCs answer on.
pub const CONFIG_PORT: u16 = 0x2e;

/// BMC System Control Unit, reachable through iLPC2AHB.
pub const SCU_BASE: u32 = 0x1e6e_2000;
/// SCU00: protection key.
pub const SCU00: u32 = SCU_BASE;
/// SCU84: multi-function pin control #1.
pub const SCU84: u32 = SCU_BASE + 0x84;
/// SCU90: multi-function pin control #5.
pub const SCU90: u32 = SCU_BASE + 0x90;

register_bitfields![u32,
    pub Scu84 [
        /// UART1 pin functions: TXD1, RXD1 and the modem lines.
        UART1 OFFSET(16) NUMBITS(8) []
    ],
    pub Scu90 [
        /// Cleared by the vendor AST2500 PEIMs with the UART1 routing.
        BITS_5_4 OFFSET(4) NUMBITS(2) []
    ]
];

/// Writing this to SCU00 unlocks the other SCU registers.
pub const SCU_PROTECTION_KEY: u32 = 0x1688_a8a8;
/// Any other value locks them.
const SCU_LOCK: u32 = 1;
/// What SCU00 reads while they are unlocked, else 0.
const SCU_UNLOCKED: u32 = 1;

/// iLPC2AHB registers of LDN 0xd.
const AHB_ADDRESS: u8 = 0xf0; // 0xf0..0xf3, big endian
const AHB_DATA: u8 = 0xf4; // 0xf4..0xf7, big endian
const AHB_ACCESS: u8 = 0xf8; // [1:0] width, 2 = 32-bit
const AHB_TRIGGER: u8 = 0xfe;
const AHB_WRITE_TRIGGER: u8 = 0xcf;

/// Zero-sized chip descriptor for the AST2400/AST2500 Super I/O.
pub struct Ast2400Chip;

impl SuperIoChip for Ast2400Chip {
    const ENTER_SEQ: &'static [u8] = &[0xa5, 0xa5];
    const EXIT_REG: u8 = 0x00;
    const EXIT_VAL: u8 = 0x00;
    const EXIT_RAW: Option<u8> = Some(0xaa);
    // No ID check: the BMC firmware controls these registers.
    const CHIP_ID: u16 = 0;
    const COM1_LDN: Option<u8> = Some(SUART1);
    const COM2_LDN: Option<u8> = Some(SUART2);
    const KBC_LDN: Option<u8> = Some(KBC);
    const MOUSE_LDN: Option<u8> = None;
    const EC_LDN: Option<u8> = None;
    const GPIO_LDN: Option<u8> = Some(GPIO);
    const CIR_LDN: Option<u8> = None;
    const PARALLEL_LDN: Option<u8> = None;
}

/// AST2400/AST2500 Super I/O driver.
pub type Ast2400 = SuperIo<Ast2400Chip>;

impl Ast2400 {
    /// Disable logical devices the host must not claim. A BMC uses some of
    /// them itself (SUART4 carries IPMI SOL on the MJ11), so leaving them
    /// decoded garbles its traffic.
    pub fn disable(&self, ldns: &[u8]) {
        let session = self.config_mode();
        for &ldn in ldns {
            session.logical_device(ldn).set_enabled(false);
        }
    }

    /// Enable a UART at `io_base`/`irq`, with its MSC0 register (0xf0)
    /// explicitly set instead of left to the BMC.
    pub fn enable_uart(&self, ldn: u8, io_base: u16, irq: u8, msc0: u8) {
        let session = self.config_mode();
        let mut device = session.logical_device(ldn);
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(io_base));
        device.set_irq(crate::IrqResource::Primary(irq));
        device.write(0xf0, msc0);
        device.set_enabled(true);
    }

    /// Move a UART to `io_base`, keeping the interrupt and MSC0 the BMC
    /// set (the vendor PEIMs of AST2600 boards program the base alone).
    pub fn relocate_uart(&self, ldn: u8, io_base: u16) {
        let session = self.config_mode();
        let mut device = session.logical_device(ldn);
        device.set_enabled(false);
        device.set_io_base(IoResource::Primary(io_base));
        device.set_enabled(true);
    }

    /// Give the BMC's UART1 pins to SUART1 (SCU84[23:16]), clearing
    /// SCU90[5:4], as the vendor AST2500 PEIMs of the Gigabyte MJ11 and the
    /// Tyan S8030 do. The host then reaches the board's COM header through
    /// SUART1.
    ///
    /// Nothing is written if the BMC routed the pins itself. A BMC that did
    /// may also have closed the bridge.
    pub fn route_uart1_pins(&self) {
        route_uart1_pins(self);
    }

    /// Select 32-bit accesses to a BMC (AHB) address through iLPC2AHB, the
    /// way the vendor AST2500 PEIM does. Enables the bridge LDN.
    fn ahb_access<T>(
        &self,
        address: u32,
        access: impl FnOnce(&ConfigMode<'_, Ast2400Chip>) -> T,
    ) -> T {
        let session = self.config_mode();
        let _ = session.logical_device(ILPC2AHB);
        session.write_reg(0x30, session.read_reg(0x30) | 1);
        for (i, byte) in address.to_be_bytes().into_iter().enumerate() {
            session.write_reg(AHB_ADDRESS + i as u8, byte);
        }
        session.write_reg(AHB_ACCESS, (session.read_reg(AHB_ACCESS) & !3) | 2);
        access(&session)
    }
}

/// The BMC's registers, as the host reaches them.
trait Ahb {
    fn read(&self, address: u32) -> u32;
    fn write(&self, address: u32, value: u32);
}

impl Ahb for Ast2400 {
    fn read(&self, address: u32) -> u32 {
        self.ahb_access(address, |session| {
            let _ = session.read_reg(AHB_TRIGGER);
            u32::from_be_bytes(core::array::from_fn(|i| {
                session.read_reg(AHB_DATA + i as u8)
            }))
        })
    }

    fn write(&self, address: u32, value: u32) {
        self.ahb_access(address, |session| {
            for (i, byte) in value.to_be_bytes().into_iter().enumerate() {
                session.write_reg(AHB_DATA + i as u8, byte);
            }
            session.write_reg(AHB_TRIGGER, AHB_WRITE_TRIGGER);
        });
    }
}

fn route_uart1_pins(bmc: &impl Ahb) {
    let scu84 = Scu84::UART1.val(0xff);
    let scu90 = Scu90::BITS_5_4.val(0);
    let routed = |address, mask, value| bmc.read(address) & mask == value;
    if routed(SCU84, scu84.mask(), scu84.value) && routed(SCU90, scu90.mask(), scu90.value) {
        return;
    }
    let locked = bmc.read(SCU00) != SCU_UNLOCKED;
    if locked {
        bmc.write(SCU00, SCU_PROTECTION_KEY);
    }
    bmc.write(SCU84, scu84.modify(bmc.read(SCU84)));
    bmc.write(SCU90, scu90.modify(bmc.read(SCU90)));
    // The protection belongs to the BMC's firmware, so it goes back only if
    // it was on. The datasheet says that a host cannot lock the SCU: where
    // that holds, it stays open as before.
    if locked {
        bmc.write(SCU00, SCU_LOCK);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{cell::RefCell, vec, vec::Vec};

    /// An SCU that ignores writes while it is locked. `closed` is a BMC that
    /// disabled the bridge.
    struct Bmc {
        unlocked: bool,
        closed: bool,
        scu84: u32,
        scu90: u32,
        writes: Vec<(u32, u32)>,
    }

    impl Ahb for RefCell<Bmc> {
        fn read(&self, address: u32) -> u32 {
            let bmc = self.borrow();
            match address {
                _ if bmc.closed => 0,
                SCU00 => u32::from(bmc.unlocked),
                SCU84 => bmc.scu84,
                SCU90 => bmc.scu90,
                _ => panic!("read of {address:#x}"),
            }
        }

        fn write(&self, address: u32, value: u32) {
            let mut bmc = self.borrow_mut();
            bmc.writes.push((address, value));
            match address {
                _ if bmc.closed => (),
                SCU00 => bmc.unlocked = value == SCU_PROTECTION_KEY,
                SCU84 if bmc.unlocked => bmc.scu84 = value,
                SCU90 if bmc.unlocked => bmc.scu90 = value,
                _ => panic!("write of {address:#x} while locked"),
            }
        }
    }

    fn route(unlocked: bool, closed: bool, scu84: u32, scu90: u32) -> Bmc {
        let bmc = RefCell::new(Bmc {
            unlocked,
            closed,
            scu84,
            scu90,
            writes: Vec::new(),
        });
        route_uart1_pins(&bmc);
        bmc.into_inner()
    }

    #[test]
    fn routes_the_pins_and_restores_the_protection() {
        let bmc = route(false, false, 0x0000_f000, 0x0fff_0030);
        assert_eq!(
            bmc.writes,
            [
                (SCU00, SCU_PROTECTION_KEY),
                (SCU84, 0x00ff_f000),
                (SCU90, 0x0fff_0000),
                (SCU00, SCU_LOCK),
            ]
        );
        assert!(!bmc.unlocked);
    }

    #[test]
    fn leaves_an_open_scu_open() {
        let bmc = route(true, false, 0, 0);
        assert_eq!(bmc.writes, [(SCU84, 0x00ff_0000), (SCU90, 0)]);
    }

    #[test]
    fn writes_nothing_if_the_bmc_routed_the_pins() {
        for unlocked in [false, true] {
            let bmc = route(unlocked, false, 0xffff_ff00, 0x0fff_0000);
            assert_eq!(bmc.writes, vec![]);
            assert_eq!(bmc.unlocked, unlocked);
        }
    }

    #[test]
    fn survives_a_closed_bridge() {
        let bmc = route(false, true, 0x00ff_0000, 0);
        assert_eq!(
            (bmc.scu84, bmc.scu90, bmc.unlocked),
            (0x00ff_0000, 0, false)
        );
    }
}
