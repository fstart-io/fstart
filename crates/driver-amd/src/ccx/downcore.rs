//! Downcore and SMT-off policy via SMU::PWR::SOFT_DOWNCORE / THREAD_CONFIGURATION (CCX_SP3 §3.6).

use fstart_pci::ConfigRegionAccess;
use heapless::Vec;
use tock_registers::LocalRegisterCopy;

use super::release::{APPLY_KEY, MSG_APPLY, SmuPwr, ThreadCfg};
use crate::cpu::Silicon;
use crate::smn::{Smn, SmnAddr};
use crate::smu::{Error as SmuError, SmuMessages, send1};

/// Enabled cores per complex (Milan has one 8-core complex: `ccx1 == 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreMode {
    pub ccx0: u8,
    pub ccx1: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CcdMode {
    /// Desktop one-CCD mode (MTS PEI 0x09d9dbab, VMR PEI 0x09dac155).
    One,
    Two,
    Four,
    Six,
}

impl CcdMode {
    /// Physical CCDs to turn off. `One` keeps physical CCD 0 when both
    /// desktop CCDs are present; an already single-CCD part is unchanged.
    pub const fn disabled(self) -> u8 {
        match self {
            Self::One => 0xfe,
            Self::Two => 0xeb,
            Self::Four => 0xaa,
            Self::Six => 0x28,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DowncorePolicy {
    pub ccds: Option<CcdMode>,
    pub cores: Option<CoreMode>,
    pub smt: bool,
}

impl Default for DowncorePolicy {
    fn default() -> Self {
        Self {
            ccds: None,
            cores: None,
            smt: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DowncoreError {
    CoreMode(CoreMode),
    CcdMode,
    TooManyUnits,
    Smu(SmuError),
}

impl CoreMode {
    /// The SOFT_DOWNCORE value: disabled-core bits.
    pub fn discore(self, generation: Silicon) -> Result<u8, DowncoreError> {
        let ok = match generation {
            // ZP PCD 0xa modes 1..7.
            Silicon::Zp => matches!(
                (self.ccx0, self.ccx1),
                (1, 0) | (1, 1) | (2, 0) | (3, 0) | (2, 2) | (4, 0) | (3, 3)
            ),
            // SSP PCD 0xb: 2+0, 3+0, 4+0 are rejected for SP3 (PkgType 4).
            Silicon::Ssp => {
                matches!((self.ccx0, self.ccx1), (1, 1) | (2, 2) | (3, 3))
            }
            // The desktop CBS modes also allow a single populated CCX.
            Silicon::Mts => matches!(
                (self.ccx0, self.ccx1),
                (2, 0) | (3, 0) | (4, 0) | (1, 1) | (2, 2) | (3, 3)
            ),
            // GN PCD 0x167: 1..7 of 8 cores (modes 1, 3, 4, 6, 8, 9, 10).
            Silicon::Gn | Silicon::Vmr => self.ccx1 == 0 && (1..=7).contains(&self.ccx0),
        };
        if !ok {
            return Err(DowncoreError::CoreMode(self));
        }
        let enabled = |n: u8| (1u16 << n) - 1;
        let on = match generation {
            Silicon::Gn | Silicon::Vmr => enabled(self.ccx0),
            _ => enabled(self.ccx0) | enabled(self.ccx1) << 4,
        };
        Ok(!(on as u8))
    }

    /// Milan with xAPIC forced on 256 threads ([`super::x2apic`]).
    pub const SEVEN_PER_CCD: Self = Self { ccx0: 7, ccx1: 0 };
}

/// One die (Naples) or CCD (Rome/Milan) as found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unit {
    pub socket: u8,
    /// Naples die; 0 on Rome/Milan.
    pub die: u8,
    /// Physical CCD (Rome/Milan); 0 on Naples.
    pub ccd: u8,
    pub thread_cfg: u32,
}

impl Unit {
    pub const fn regs(&self, generation: Silicon) -> SmuPwr {
        match generation {
            Silicon::Zp => SmuPwr::NAPLES,
            _ => SmuPwr::ccd(self.ccd),
        }
    }
}

/// One register update: `(v & !clear) | set` on the unit's SMN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub socket: u8,
    pub die: u8,
    pub addr: SmnAddr,
    pub clear: u32,
    pub set: u32,
}

/// Most units: 2 sockets × 8 CCDs.
pub const MAX_UNITS: usize = 16;

pub fn plan(
    generation: Silicon,
    policy: &DowncorePolicy,
    units: &[Unit],
) -> Result<Vec<Write, { 2 * MAX_UNITS }>, DowncoreError> {
    let am4 = matches!(generation, Silicon::Mts | Silicon::Vmr);
    match (generation, policy.ccds) {
        (_, None)
        | (Silicon::Mts | Silicon::Vmr, Some(CcdMode::One))
        | (Silicon::Ssp | Silicon::Gn, Some(CcdMode::Two | CcdMode::Four | CcdMode::Six)) => {}
        _ => return Err(DowncoreError::CcdMode),
    }
    if am4 && policy.ccds.is_some() && units.len() > 1 && !units.iter().any(|u| u.ccd == 0) {
        return Err(DowncoreError::CcdMode);
    }
    if units.len() > MAX_UNITS {
        return Err(DowncoreError::TooManyUnits);
    }
    let discore = policy.cores.map(|m| m.discore(generation)).transpose()?;
    let off = if am4 && units.len() <= 1 {
        0
    } else {
        policy.ccds.map_or(0, CcdMode::disabled)
    };
    let writes = units.iter().flat_map(|u| {
        let cfg = LocalRegisterCopy::<u32, ThreadCfg::Register>::new(u.thread_cfg);
        let regs = u.regs(generation);
        let write = |addr, clear, set| Write {
            socket: u.socket,
            die: u.die,
            addr,
            clear,
            set,
        };
        let complexes = cfg.read(ThreadCfg::COMPLEX_COUNT) as u8 + 1;
        let cores = cfg.read(ThreadCfg::CORE_COUNT) as u8 + 1;
        let current = CoreMode {
            ccx0: cores,
            ccx1: if complexes > 1 { cores } else { 0 },
        };
        let full = complexes * cores >= 8;
        let ccd_off = off & 1u8.checked_shl(u.ccd.into()).unwrap_or(0) != 0;
        let downcore = if ccd_off {
            Some(write(regs.soft_downcore, 0xff, 0xff))
        } else {
            discore
                .filter(|_| full && policy.cores != Some(current))
                .map(|d| write(regs.soft_downcore, 0xff, d as u32))
        };
        let smt_on = !cfg.is_set(ThreadCfg::SMT_MODE);
        let smt = (!policy.smt && smt_on && !ccd_off)
            .then(|| write(regs.thread_cfg, 0, ThreadCfg::SMT_DISABLE::SET.value));
        downcore.into_iter().chain(smt)
    });
    Ok(writes.collect())
}

pub fn commit<P, M>(smn: &Smn<P>, smu: &M, writes: &[Write]) -> Result<(), DowncoreError>
where
    P: ConfigRegionAccess,
    M: SmuMessages + ?Sized,
{
    if writes.is_empty() {
        return Ok(());
    }
    // These registers only take effect at the next reset.
    writes
        .iter()
        .for_each(|w| smn.modify32(w.addr, w.clear, w.set));
    send1(smu, MSG_APPLY, APPLY_KEY).map_err(DowncoreError::Smu)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Silicon::*;

    #[test]
    fn core_masks() {
        let m = |a, b| CoreMode { ccx0: a, ccx1: b };
        let naples: std::vec::Vec<_> = [(1, 0), (1, 1), (2, 0), (3, 0), (2, 2), (4, 0), (3, 3)]
            .into_iter()
            .map(|(a, b)| m(a, b).discore(Zp).unwrap())
            .collect();
        assert_eq!(naples, [0xfe, 0xee, 0xfc, 0xf8, 0xcc, 0xf0, 0x88]);
        assert!(m(2, 0).discore(Ssp).is_err(), "not on SP3");
        assert_eq!(m(3, 3).discore(Ssp), Ok(0x88));
        assert_eq!(CoreMode::SEVEN_PER_CCD.discore(Gn), Ok(0x80));
        assert_eq!(m(5, 0).discore(Gn), Ok(0xe0));
        assert!(m(8, 0).discore(Gn).is_err());
    }

    #[test]
    fn plan_rules() {
        let units = [
            Unit {
                socket: 0,
                die: 0,
                ccd: 0,
                thread_cfg: 0x07,
            },
            Unit {
                socket: 0,
                die: 0,
                ccd: 2,
                thread_cfg: 0x05,
            },
        ];
        let policy = DowncorePolicy {
            cores: Some(CoreMode::SEVEN_PER_CCD),
            smt: false,
            ccds: None,
        };
        let w = plan(Gn, &policy, &units).unwrap();
        assert_eq!(w.len(), 3);
        assert_eq!((w[0].addr, w[0].set), (0x3008_1020, 0x80));
        assert_eq!((w[1].addr, w[1].set), (0x3008_101c, 0x200));
        assert_eq!(w[2].addr, 0x3008_101c + 2 * 0x0200_0000);
        assert!(
            plan(Gn, &DowncorePolicy::default(), &units)
                .unwrap()
                .is_empty()
        );
        let same = DowncorePolicy {
            cores: Some(CoreMode { ccx0: 4, ccx1: 4 }),
            ..Default::default()
        };
        let rome = [Unit {
            socket: 0,
            die: 0,
            ccd: 3,
            thread_cfg: 0x13,
        }];
        assert!(plan(Ssp, &same, &rome).is_err(), "4+4 is not a mode");
        let two = DowncorePolicy {
            ccds: Some(CcdMode::Two),
            ..Default::default()
        };
        let w = plan(Ssp, &two, &rome).unwrap();
        assert_eq!((w[0].addr, w[0].set), (0x3008_1020 + 3 * 0x0200_0000, 0xff));
        assert_eq!(plan(Zp, &two, &[]), Err(DowncoreError::CcdMode));
    }
}
