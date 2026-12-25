// SPDX-License-Identifier: MIT OR Apache-2.0
//! The error reporting of the I/O die's NBIO: parity checks in its RAM
//! arrays, poison, and the errors of the IOMMU, the NBIFs and the SYSHUB.
//!
//! Errors go to the NBIO's machine check bank and, from PCIe ports, to AER.
//! The OS handles both: no register here raises an SMI. High-severity
//! poison that leaves through one of the ports [`POISON_PORTS`] floods
//! HyperTransport sync and resets the machine, before the data spreads.
//!
//! This is what MSI's AM4 firmware does at its defaults (AmdNbioPcieDxe
//! e1db609a-d413-4791-c6ee-093d8bc047a4 0x3f90; its MCA mode, AER to the
//! OS). It has no handler for these errors either. Left out is its write of
//! the parity thresholds (13e20000), whose value it never initializes.
use super::{Nbio, NbioPolicy};
use crate::nbio::table::Entry;
use fstart_core::services::timer::{Timer, poll_until};
use fstart_pci::ConfigRegionAccess;
use tock_registers::interfaces::Readable;
use tock_registers::register_bitfields;

/// The egress ports, by bit, whose poison is acted on.
const POISON_PORTS: u64 = 1 << 2 | 1 << 48 | 1 << 49;

/// Table 0xcee0, with the values MSI's defaults pick. The names are those
/// of AMD's public headers for other versions of the NBIO.
static SETUP: &[Entry] = &[
    // Parity severity by group, two bits each: uncorrected fatal,
    // corrected and uncorrected-poisoned not.
    Entry::write(0x13b20008, 0xaaaa_aaaa),
    Entry::write(0x13b20010, 0),
    Entry::write(0x13b20014, 0),
    Entry::write(0x13b20018, 0),
    Entry::write(0x13b201cc, 0),
    // IOMMU L1 (PCIe wrappers 0 and 1, then the others): cache parity, then
    // the error signal for ATS data.
    Entry::rmw(0x14700034, 0x400, 0x400),
    Entry::rmw(0x14b00034, 0x400, 0x400),
    Entry::rmw(0x14f00034, 0x400, 0x400),
    Entry::rmw(0x15300034, 0x400, 0x400),
    Entry::rmw(0x14700038, 0x8, 0x8),
    Entry::rmw(0x14b00038, 0x8, 0x8),
    Entry::rmw(0x14f00038, 0x8, 0x8),
    Entry::rmw(0x15300038, 0x8, 0x8),
    // IOMMU: D0F2 parity response, the L2 caches, the L2B's SDP parity.
    Entry::rmw(0x13f00004, 0x40, 0x40),
    Entry::rmw(0x15700040, 0x8, 0x8),
    Entry::rmw(0x15700050, 0x8, 0x8),
    Entry::rmw(0x15700060, 0x8, 0x8),
    Entry::rmw(0x13f01140, 0x8, 0x8),
    Entry::rmw(0x13f01288, 0x6, 0x6),
    // An error event disables the link: no interrupt, sync flood or APML.
    Entry::rmw(0x13b201dc, 0x19, 0x8),
    // Poison, internal and egress: APML, link disable, sync flood.
    Entry::rmw(0x13b20814, 0x001f_001f, 0x0019_0019),
    // Error events of NBIF1; those of the other NBIFs and the SYSHUB off.
    Entry::write(0x10539080, 0xf61),
    // The SYSHUB's watchdog; its period in ms.
    Entry::rmw(0x0181f8c4, 0x733, 0x733),
    Entry::write(0x10139080, 0),
    Entry::write(0x10139084, 0),
    Entry::write(0x10139088, 0),
    Entry::write(0x1093908c, 0),
    Entry::write(0x10939090, 0),
    Entry::write(0x0181fc80, 0),
    Entry::write(0x0181fc84, 0),
    Entry::write(0x0141fa80, 0),
    Entry::write(0x0181fa84, 0),
    Entry::write(0x0141f880, 0),
    Entry::write(0x0141f884, 0),
    Entry::write(0x0141f888, 0),
    // The egress ports whose poison is ignored.
    Entry::write(0x13b20828, !(POISON_PORTS as u32)),
    Entry::write(0x13b2082c, !((POISON_PORTS >> 32) as u32)),
    Entry::write(0x13b2000c, 0x0002_aaaa),
];
/// After the table (0x41ce).
static WATCHDOG: &[Entry] = &[Entry::rmw(0x0181f8c4, 0xffff_0000, 2600 << 16)];

/// The straps that show AER and ACS on the NBIFs' functions and ports. MSI
/// writes them after the NBIF's lock, and so does [`init`]: whether they
/// still take effect is the hardware's to say, as there.
const NBIF_FUNCTIONS: [u32; 9] = [
    0x4008, 0x4208, 0x4408, 0x4608, 0x4808, 0x4a08, 0x4c08, 0x5008, 0x6008,
];
const NBIF_PORTS: [u32; 3] = [0x1000, 0x1200, 0x1400];

register_bitfields![u32,
    /// 13b20004: a command to one of the parity-checked arrays.
    ParityControl [
        GROUP OFFSET(0) NUMBITS(5) [],
        /// Set for every array but those that take command 5 alone.
        BIT8 OFFSET(8) NUMBITS(1) [],
        ARRAY OFFSET(11) NUMBITS(5) [],
        COMMAND OFFSET(16) NUMBITS(4) [],
        TRIGGER OFFSET(30) NUMBITS(1) [],
        DONE OFFSET(31) NUMBITS(1) []
    ]
];
const PARITY_CONTROL: u32 = 0x13b20004;
const COMMAND_TIMEOUT_US: u64 = 1_000;

/// The arrays `first..=last` of a parity group and their commands. What a
/// command does isn't public.
struct Arrays {
    group: u32,
    first: u32,
    last: u32,
    bit8: bool,
    commands: &'static [u32],
    /// The PCIe wrapper the arrays belong to.
    wrapper: Option<u8>,
}

const fn arrays(group: u32, first: u32, last: u32, commands: &'static [u32]) -> Arrays {
    Arrays {
        group,
        first,
        last,
        bit8: true,
        commands,
        wrapper: None,
    }
}

impl Arrays {
    const fn of_wrapper(self, wrapper: u8) -> Self {
        Self {
            wrapper: Some(wrapper),
            ..self
        }
    }

    const fn without_bit8(self) -> Self {
        Self {
            bit8: false,
            ..self
        }
    }
}

/// Table 0xcad0, but for the arrays of the PCIe wrapper this die lacks.
/// The commands are those the code at 0x43c4 picks with MSI's mask of the
/// arrays that report uncorrected poison (0x3e60).
static ARRAYS: [Arrays; 40] = [
    arrays(17, 0, 1, &[5]),
    arrays(18, 0, 1, &[5]),
    arrays(19, 0, 1, &[5]),
    arrays(20, 0, 1, &[5]),
    arrays(21, 0, 19, &[5]),
    arrays(22, 0, 7, &[5]),
    arrays(17, 0, 20, &[5]).of_wrapper(0).without_bit8(),
    arrays(18, 0, 31, &[5]).of_wrapper(0).without_bit8(),
    arrays(19, 0, 3, &[5]).of_wrapper(0).without_bit8(),
    arrays(20, 0, 20, &[5]).of_wrapper(1).without_bit8(),
    arrays(21, 0, 31, &[5]).of_wrapper(1).without_bit8(),
    arrays(22, 0, 3, &[5]).of_wrapper(1).without_bit8(),
    arrays(0, 0, 11, &[1, 4, 7]).of_wrapper(0),
    arrays(1, 0, 11, &[1, 4, 7]).of_wrapper(1),
    arrays(3, 0, 0, &[1, 4, 7]),
    arrays(4, 0, 0, &[1, 4, 7]),
    arrays(5, 0, 0, &[1, 4, 7]),
    arrays(6, 0, 0, &[1, 4, 7]),
    arrays(7, 1, 2, &[1, 4, 7]),
    arrays(7, 4, 4, &[1, 4, 7]),
    arrays(8, 0, 1, &[1, 4, 7]),
    arrays(10, 2, 2, &[1, 4, 7]),
    arrays(13, 0, 0, &[1, 4, 7]),
    arrays(3, 1, 2, &[1, 4, 9, 12]),
    arrays(4, 1, 2, &[1, 4, 9, 12]),
    arrays(5, 1, 2, &[1, 4, 9, 12]),
    arrays(6, 1, 2, &[1, 4, 9, 12]),
    arrays(3, 3, 3, &[9, 12, 4]),
    arrays(4, 3, 3, &[9, 12, 4]),
    arrays(5, 3, 3, &[9, 12, 4]),
    arrays(6, 3, 3, &[9, 12, 4]),
    arrays(7, 3, 3, &[9, 12, 4]),
    arrays(8, 2, 3, &[7, 4]),
    arrays(9, 0, 2, &[9, 12, 4]),
    arrays(10, 0, 1, &[9, 12, 4]),
    arrays(11, 0, 0, &[9, 12, 4]),
    arrays(12, 0, 2, &[9, 12, 4]),
    arrays(14, 0, 1, &[9, 12, 4]),
    arrays(15, 0, 1, &[9, 12, 4]),
    arrays(16, 0, 4, &[7, 4]),
];

/// Set the reporting up, after the NBIF's lock and before the PCIe cores'.
/// `wrapper` says whether a PCIe wrapper has a port. An error if an array
/// doesn't take its command; the rest is left as it was then.
pub fn init<P: ConfigRegionAccess + Clone>(
    nbio: &Nbio<P>,
    policy: &NbioPolicy,
    timer: &impl Timer,
    wrapper: impl Fn(u8) -> bool,
) -> Result<(), &'static str> {
    nbio.run_table(SETUP, nbio.index, policy);
    for nbif in 0..3 {
        for function in NBIF_FUNCTIONS {
            nbio.modify32(nbio.nbif(nbif) + 0x3_0000 + function, 0, 0x3_0000);
        }
        for port in NBIF_PORTS {
            nbio.modify32(nbio.nbif(nbif) + 0x3_0000 + port, 0, 0xc);
        }
    }
    nbio.run_table(WATCHDOG, nbio.index, policy);
    for arrays in &ARRAYS {
        if arrays.wrapper.is_none_or(&wrapper) {
            for array in arrays.first..=arrays.last {
                command(nbio, timer, arrays, array)?;
            }
        }
    }
    Ok(())
}

/// The commands of one array (0x3d34).
fn command<P: ConfigRegionAccess + Clone>(
    nbio: &Nbio<P>,
    timer: &impl Timer,
    arrays: &Arrays,
    array: u32,
) -> Result<(), &'static str> {
    use tock_registers::interfaces::Writeable;
    let register = nbio.reg_at::<ParityControl::Register>(nbio.at(PARITY_CONTROL));
    let done = || {
        poll_until(timer, COMMAND_TIMEOUT_US, || {
            let value = register.extract();
            value.is_set(ParityControl::DONE).then_some(value)
        })
        .ok_or("NBIO parity command")
    };
    register.set(0);
    done()?;
    let mut value = tock_registers::LocalRegisterCopy::<u32, ParityControl::Register>::new(
        (ParityControl::GROUP.val(arrays.group)
            + ParityControl::ARRAY.val(array)
            + ParityControl::BIT8.val(arrays.bit8.into()))
        .value,
    );
    for &command in arrays.commands {
        value.modify(ParityControl::COMMAND.val(command) + ParityControl::TRIGGER::CLEAR);
        register.set(value.get());
        value.modify(ParityControl::TRIGGER::SET);
        register.set(value.get());
        value = done()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::Silicon;
    use crate::df::topology::RootBridge;
    use crate::nbio::Fuses;
    use crate::smn::testing::{SmnModel, SmnTest};
    use fstart_core::services::ManualTimer;
    use std::collections::BTreeMap;

    /// The registers, with a parity engine that finishes a command as soon
    /// as it is triggered.
    #[derive(Default)]
    struct Registers {
        values: BTreeMap<u32, u32>,
        commands: std::vec::Vec<u32>,
        stuck: bool,
    }

    const CONTROL: u32 = PARITY_CONTROL + 0x30_0000;

    impl SmnModel for Registers {
        fn read(&mut self, address: u32) -> u32 {
            self.values.get(&address).copied().unwrap_or(0)
        }
        fn write(&mut self, address: u32, value: u32) {
            let mut value = value;
            if address == CONTROL {
                self.commands.push(value);
                if (value == 0 || value & 1 << 30 != 0) && !self.stuck {
                    value = value & !(1 << 30) | 1 << 31;
                }
            }
            self.values.insert(address, value);
        }
    }

    fn run(registers: &SmnTest<Registers>) -> Result<(), &'static str> {
        let root = RootBridge {
            socket: 0,
            segment: 0,
            index: crate::df::ssp::AM4_NBIO_INDEX,
            fabric_id: 0,
            bus_base: 0,
            bus_limit: 0,
            primary: true,
        };
        // SAFETY: a model.
        let nbio = unsafe { Nbio::new(registers, Silicon::Vmr, &root, Fuses::NONE) };
        init(&nbio, &NbioPolicy::am4(), &ManualTimer::ticking(), |_| true)
    }

    /// MSI's 928 commands on a 5950X, a Matisse and a Vermeer.
    #[test]
    fn the_arrays_get_the_vendor_commands_in_order() {
        let registers = SmnTest::new(Registers::default());
        run(&registers).unwrap();
        let expected: std::vec::Vec<u32> = include_str!("fixtures/v5950-parity-commands.txt")
            .lines()
            .map(|line| u32::from_str_radix(line, 16).unwrap())
            .collect();
        assert_eq!(registers.model().commands, expected);
        let get = |address| registers.model().values[&address];
        // The values MSI leaves.
        assert_eq!(get(0x13e2_0828), 0xffff_fffb);
        assert_eq!(get(0x13e2_082c), 0xfffc_ffff);
        assert_eq!(get(0x01b1_f8c4), 0x0a28_0733);
        assert_eq!(get(0x10c3_6008), 0x3_0000);
        assert_eq!(get(0x1083_1400), 0xc);
    }

    #[test]
    fn an_array_that_does_not_answer_ends_the_setup() {
        let registers = SmnTest::new(Registers {
            stuck: true,
            ..Default::default()
        });
        assert!(run(&registers).is_err());
        assert_eq!(registers.model().commands, [0]);
    }
}
