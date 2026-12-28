//! IOSAV: the memory controller's DRAM command sequencer
//! (coreboot `raminit_iosav.c`).
//!
//! A sequence is 1..=4 sub-sequences, each one DRAM command repeated with a
//! gap, an address update rule and a wait afterwards. Loading a sequence
//! returns a [`ProgrammedSeq`] handle carrying its target bank and length
//! (callers must not reuse a handle after writing another sequence to the same
//! bank).

use super::Ctrl;
use crate::sandybridge::regs::{
    ADDR_UPDATE, BROADCAST, IOSAV_STATUS, Mchbar, SEQ_CTL, SP_CMD_ADDR, SP_CMD_CTRL, SUBSEQ_CTRL,
};
use tock_registers::interfaces::{Readable, Writeable};

/// DDR3 A10 bit (precharge-all / ZQCL).
pub const A10_ALL: u32 = 1 << 10;

/// IOSAV_n_SP_CMD_CTRL command encodings (!RAS/!CAS/!WE, CKE, ODT, CS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Command {
    Mrs = 0xf000,
    Pre = 0xf002,
    Zqcs = 0xf003,
    Act = 0xf006,
    Rd = 0xf105,
    NopAlt = 0xf107,
    Wr = 0xf201,
    Nop = 0xf207,
    /// NOP with ODT/CS bits (`[15:8]`) stripped (used for JEDEC ZQCL/CKE).
    NopNoOdt = 0xf207 & !(0xff << 8),
}

/// Target memory-controller bank for an IOSAV sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McTarget {
    Channel(usize),
    Broadcast,
}

impl McTarget {
    const fn bank(self) -> usize {
        match self {
            Self::Channel(ch) => ch,
            Self::Broadcast => BROADCAST,
        }
    }
}

/// Data direction of a sub-sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    None,
    Read,
    Write,
}

/// One sub-sequence (coreboot `struct iosav_ssq`).
#[derive(Debug, Clone, Copy)]
pub struct Ssq {
    pub command: Command,
    pub ranksel_ap: u32,
    pub executions: u32,
    pub gap: u32,
    pub post: u32,
    pub dir: Dir,
    pub address: u32,
    pub rowbits: u32,
    pub bank: u32,
    pub rank: u32,
    pub update: Update,
}

/// Address update rule (IOSAV_n_ADDR_UPDATE).
#[derive(Debug, Clone, Copy, Default)]
pub struct Update {
    pub inc_addr_1: bool,
    pub inc_addr_8: bool,
    pub inc_bank: bool,
    pub inc_rank: u32,
    pub wrap: u32,
    pub lfsr_upd: u32,
    pub lfsr_xors: u32,
}

impl Update {
    pub const fn wrap(wrap: u32) -> Self {
        Self {
            inc_addr_1: false,
            inc_addr_8: false,
            inc_bank: false,
            inc_rank: 0,
            wrap,
            lfsr_upd: 0,
            lfsr_xors: 0,
        }
    }
    pub const fn addr8(wrap: u32) -> Self {
        Self {
            inc_addr_8: true,
            ..Self::wrap(wrap)
        }
    }
    pub const fn bank(wrap: u32) -> Self {
        Self {
            inc_bank: true,
            ..Self::wrap(wrap)
        }
    }
}

impl Ssq {
    /// A one-shot command on `rank` with `rowbits` 6, the common shape.
    pub const fn new(command: Command, rank: u32) -> Self {
        Self {
            command,
            ranksel_ap: 1,
            executions: 1,
            gap: 3,
            post: 0,
            dir: Dir::None,
            address: 0,
            rowbits: 6,
            bank: 0,
            rank,
            update: Update::wrap(0),
        }
    }

    fn write(&self, mch: &Mchbar, bank: usize, index: usize) {
        let mc = &mch.mc[bank];
        mc.sp_cmd_ctrl[index].write(
            SP_CMD_CTRL::COMMAND.val(self.command as u32)
                + SP_CMD_CTRL::RANKSEL_AP.val(self.ranksel_ap),
        );
        let dir = match self.dir {
            Dir::None => SUBSEQ_CTRL::DATA_DIRECTION::None,
            Dir::Read => SUBSEQ_CTRL::DATA_DIRECTION::Read,
            Dir::Write => SUBSEQ_CTRL::DATA_DIRECTION::Write,
        };
        mc.subseq_ctrl[index].write(
            SUBSEQ_CTRL::CMD_EXECUTIONS.val(self.executions)
                + SUBSEQ_CTRL::CMD_DELAY_GAP.val(self.gap)
                + SUBSEQ_CTRL::POST_SSQ_WAIT.val(self.post)
                + dir,
        );
        mc.sp_cmd_addr[index].write(
            SP_CMD_ADDR::ADDRESS.val(self.address)
                + SP_CMD_ADDR::ROWBITS.val(self.rowbits)
                + SP_CMD_ADDR::BANK.val(self.bank)
                + SP_CMD_ADDR::RANK.val(self.rank),
        );
        let u = self.update;
        mc.addr_update[index].write(
            ADDR_UPDATE::INC_ADDR_1.val(u32::from(u.inc_addr_1))
                + ADDR_UPDATE::INC_ADDR_8.val(u32::from(u.inc_addr_8))
                + ADDR_UPDATE::INC_BANK.val(u32::from(u.inc_bank))
                + ADDR_UPDATE::INC_RANK.val(u.inc_rank)
                + ADDR_UPDATE::ADDR_WRAP.val(u.wrap)
                + ADDR_UPDATE::LFSR_UPD.val(u.lfsr_upd)
                + ADDR_UPDATE::LFSR_XORS.val(u.lfsr_xors),
        );
    }
}

/// A non-empty IOSAV sequence loaded into a specific MC bank.
#[derive(Clone, Copy)]
pub struct ProgrammedSeq<'a> {
    mch: &'a Mchbar,
    target: McTarget,
    last_subseq: u32,
}

impl ProgrammedSeq<'_> {
    pub fn run(&self, loops: u32, as_timer: bool) {
        self.mch.mc[self.target.bank()].seq_ctl.write(
            SEQ_CTL::LOOPS.val(loops)
                + SEQ_CTL::LAST_SUBSEQ.val(self.last_subseq)
                + SEQ_CTL::AS_TIMER.val(u32::from(as_timer)),
        );
    }

    pub fn run_once_and_wait(&self) {
        self.run(1, false);
        wait_bank(self.mch, self.target.bank());
    }
}

fn wait_bank(mch: &Mchbar, bank: usize) {
    loop {
        let status = mch.mc[bank].status.extract();
        if status.is_set(IOSAV_STATUS::PANIC) || status.is_set(IOSAV_STATUS::DRAINED) {
            return;
        }
        core::hint::spin_loop();
    }
}

/// Stateless IOSAV sequencer handle over [`Mchbar`].
#[derive(Clone, Copy)]
pub struct Iosav<'a> {
    mch: &'a Mchbar,
}

impl<'a> Iosav<'a> {
    pub const fn new(mch: &'a Mchbar) -> Self {
        Self { mch }
    }

    /// Wait for any in-flight sequence on physical channel `ch` to drain.
    pub fn wait(&self, ch: usize) {
        wait_bank(self.mch, ch);
    }

    /// Load `seq` (1..=4 sub-sequences) into `target` and return a handle to run it.
    pub fn write(&self, target: McTarget, seq: &[Ssq]) -> ProgrammedSeq<'a> {
        assert!(
            !seq.is_empty() && seq.len() <= 4,
            "IOSAV sequences have 1..=4 sub-sequences"
        );
        let bank = target.bank();
        for (index, ssq) in seq.iter().enumerate() {
            ssq.write(self.mch, bank, index);
        }
        ProgrammedSeq {
            mch: self.mch,
            target,
            last_subseq: (seq.len() - 1) as u32,
        }
    }

    pub fn zqcs(&self, ch: usize, rank: u32, gap: u32, post: u32, wrap: u32) -> ProgrammedSeq<'a> {
        let mut ssq = Ssq::new(Command::Zqcs, rank);
        ssq.ranksel_ap = 0;
        ssq.gap = gap;
        ssq.post = post;
        ssq.update = Update::wrap(wrap);
        self.write(McTarget::Channel(ch), &[ssq])
    }

    pub fn prea(&self, ch: usize, rank: u32, post: u32, wrap: u32) -> ProgrammedSeq<'a> {
        let mut ssq = Ssq::new(Command::Pre, rank);
        ssq.post = post;
        ssq.address = A10_ALL;
        ssq.update = Update::wrap(wrap);
        self.write(McTarget::Channel(ch), &[ssq])
    }

    /// MR3 MPR enable, `loops` reads `gap` apart, `loops2` more, MPR disable.
    #[expect(
        clippy::too_many_arguments,
        reason = "the IOSAV sequence's timing parameters"
    )]
    pub fn read_mpr(
        &self,
        ch: usize,
        rank: u32,
        t_mod: u32,
        loops: u32,
        gap: u32,
        loops2: u32,
        post2: u32,
    ) -> ProgrammedSeq<'a> {
        let mrs = |address| Ssq {
            post: t_mod,
            address,
            bank: 3,
            ..Ssq::new(Command::Mrs, rank)
        };
        self.write(
            McTarget::Channel(ch),
            &[
                mrs(4),
                Ssq {
                    executions: loops,
                    gap,
                    post: 4,
                    dir: Dir::Read,
                    rowbits: 0,
                    ..Ssq::new(Command::Rd, rank)
                },
                Ssq {
                    executions: loops2,
                    gap: 4,
                    post: post2,
                    ..Ssq::new(Command::Rd, rank)
                },
                mrs(0),
            ],
        )
    }

    fn act_gap(c: &Ctrl) -> u32 {
        c.t_rrd.max((c.t_faw >> 2) + 1)
    }

    pub fn prea_act_read(&self, c: &Ctrl, ch: usize, rank: u32) -> ProgrammedSeq<'a> {
        let prea = Ssq {
            post: c.t_rp,
            address: A10_ALL,
            update: Update::wrap(18),
            ..Ssq::new(Command::Pre, rank)
        };
        self.write(
            McTarget::Channel(ch),
            &[
                prea,
                Ssq {
                    executions: 8,
                    gap: Self::act_gap(c),
                    post: c.cas,
                    update: Update::bank(18),
                    ..Ssq::new(Command::Act, rank)
                },
                Ssq {
                    executions: 500,
                    gap: 4,
                    post: c.t_rtp.max(8),
                    dir: Dir::Read,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Rd, rank)
                },
                prea,
            ],
        )
    }

    pub fn jedec_write_leveling(
        &self,
        c: &Ctrl,
        ch: usize,
        rank: u32,
        bank: u32,
        mr1: u32,
    ) -> ProgrammedSeq<'a> {
        // tWLMRD: first DQS rising edge after write leveling mode is set.
        const T_WLMRD: u32 = 40;
        self.write(
            McTarget::Channel(ch),
            &[
                Ssq {
                    post: T_WLMRD,
                    address: mr1,
                    bank,
                    ..Ssq::new(Command::Mrs, rank)
                },
                Ssq {
                    post: c.cwl + c.t_wlo,
                    dir: Dir::Write,
                    address: 8,
                    rowbits: 0,
                    ..Ssq::new(Command::Nop, rank)
                },
                Ssq {
                    post: c.cas + 38,
                    dir: Dir::Read,
                    address: 4,
                    rowbits: 0,
                    ..Ssq::new(Command::NopAlt, rank)
                },
                Ssq {
                    post: c.t_mod,
                    address: mr1 | 1 << 12,
                    bank,
                    ..Ssq::new(Command::Mrs, rank)
                },
            ],
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the IOSAV sequence's timing parameters"
    )]
    pub fn misc_write(
        &self,
        c: &Ctrl,
        ch: usize,
        rank: u32,
        gap0: u32,
        loops0: u32,
        gap1: u32,
        loops2: u32,
        wrap2: u32,
    ) -> ProgrammedSeq<'a> {
        let single = loops0 == 1;
        self.write(
            McTarget::Channel(ch),
            &[
                Ssq {
                    executions: loops0,
                    gap: gap0,
                    post: c.t_rcd,
                    update: Update {
                        inc_bank: !single,
                        ..Update::wrap(if single { 0 } else { 18 })
                    },
                    ..Ssq::new(Command::Act, rank)
                },
                Ssq {
                    gap: gap1,
                    post: 4,
                    dir: Dir::Write,
                    address: 8,
                    rowbits: 0,
                    update: Update::wrap(31),
                    ..Ssq::new(Command::Nop, rank)
                },
                Ssq {
                    executions: loops2,
                    gap: 4,
                    post: 4,
                    dir: Dir::Write,
                    rowbits: 0,
                    update: Update::addr8(wrap2),
                    ..Ssq::new(Command::Wr, rank)
                },
                Ssq {
                    post: c.cwl + c.t_wtr + 5,
                    dir: Dir::Write,
                    address: 8,
                    rowbits: 0,
                    update: Update::wrap(31),
                    ..Ssq::new(Command::Nop, rank)
                },
            ],
        )
    }

    pub fn command_training(
        &self,
        c: &Ctrl,
        ch: usize,
        rank: u32,
        address: u32,
    ) -> ProgrammedSeq<'a> {
        let lfsr = Update {
            lfsr_upd: 3,
            lfsr_xors: 2,
            ..Update::addr8(18)
        };
        self.write(
            McTarget::Channel(ch),
            &[
                Ssq {
                    executions: 8,
                    gap: Self::act_gap(c),
                    post: c.t_rcd,
                    address,
                    update: Update::bank(18),
                    ..Ssq::new(Command::Act, rank)
                },
                Ssq {
                    executions: 32,
                    gap: 4,
                    post: c.cwl + c.t_wtr + 8,
                    dir: Dir::Write,
                    rowbits: 0,
                    update: lfsr,
                    ..Ssq::new(Command::Wr, rank)
                },
                Ssq {
                    executions: 32,
                    gap: 4,
                    post: c.t_rtp.max(8),
                    dir: Dir::Read,
                    rowbits: 0,
                    update: lfsr,
                    ..Ssq::new(Command::Rd, rank)
                },
                Ssq {
                    gap: 4,
                    post: 15,
                    address: A10_ALL,
                    update: Update::wrap(18),
                    ..Ssq::new(Command::Pre, rank)
                },
            ],
        )
    }

    pub fn data_write(&self, c: &Ctrl, ch: usize, rank: u32) -> ProgrammedSeq<'a> {
        self.write(
            McTarget::Channel(ch),
            &[
                Ssq {
                    executions: 4,
                    gap: Self::act_gap(c),
                    post: c.t_rcd,
                    update: Update::wrap(18),
                    ..Ssq::new(Command::Act, rank)
                },
                Ssq {
                    executions: 32,
                    gap: 20,
                    post: c.cwl + c.t_wtr + 8,
                    dir: Dir::Write,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Wr, rank)
                },
                Ssq {
                    executions: 32,
                    gap: 20,
                    post: c.t_rtp.max(8),
                    dir: Dir::Read,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Rd, rank)
                },
                Ssq {
                    post: c.t_rp,
                    address: A10_ALL,
                    ..Ssq::new(Command::Pre, rank)
                },
            ],
        )
    }

    pub fn aggressive_write_read(&self, c: &Ctrl, ch: usize, rank: u32) -> ProgrammedSeq<'a> {
        self.write(
            McTarget::Channel(ch),
            &[
                Ssq {
                    executions: 4,
                    gap: Self::act_gap(c),
                    post: c.t_rcd,
                    update: Update::bank(18),
                    ..Ssq::new(Command::Act, rank)
                },
                Ssq {
                    executions: 480,
                    gap: 4,
                    post: c.t_wtr + c.cwl + 8,
                    dir: Dir::Write,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Wr, rank)
                },
                Ssq {
                    executions: 480,
                    gap: 4,
                    post: c.t_rtp.max(8),
                    dir: Dir::Read,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Rd, rank)
                },
                Ssq {
                    gap: 4,
                    post: c.t_rp,
                    address: A10_ALL,
                    ..Ssq::new(Command::Pre, rank)
                },
            ],
        )
    }

    pub fn memory_test(&self, ch: usize, rank: u32) -> ProgrammedSeq<'a> {
        self.write(
            McTarget::Channel(ch),
            &[
                Ssq {
                    executions: 4,
                    gap: 8,
                    post: 40,
                    update: Update::bank(18),
                    ..Ssq::new(Command::Act, rank)
                },
                Ssq {
                    executions: 100,
                    gap: 4,
                    post: 40,
                    dir: Dir::Write,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Wr, rank)
                },
                Ssq {
                    executions: 100,
                    gap: 4,
                    post: 40,
                    dir: Dir::Read,
                    rowbits: 0,
                    update: Update::addr8(18),
                    ..Ssq::new(Command::Rd, rank)
                },
                Ssq {
                    post: 40,
                    address: A10_ALL,
                    update: Update::wrap(18),
                    ..Ssq::new(Command::Pre, rank)
                },
            ],
        )
    }
}
