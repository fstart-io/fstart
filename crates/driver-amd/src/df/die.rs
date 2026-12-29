// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{
    Df, MAX_ROOT_BRIDGES, RootBridge,
    regs::{self, CFG_ADDR_CTL, COMPONENT_CNT},
};
use crate::{smn::Smn, smu, soc::Soc};
use core::marker::PhantomData;
use fstart_pci::ConfigRegionAccess;
use tock_registers::interfaces::Readable;

/// Number of dies from DF1x204 (live topology).
pub fn die_count(pci: &impl ConfigRegionAccess) -> u8 {
    // SAFETY: a read of node 0's own register.
    let df = unsafe { Df::new(pci) };
    df.reg(regs::COMPONENT_CNT).read(COMPONENT_CNT::PIE) as u8
}

pub struct Die<S, P> {
    pci: P,
    index: u8,
    bus: u8,
    soc: PhantomData<S>,
}
impl<S, P: Copy> Clone for Die<S, P> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S, P: Copy> Copy for Die<S, P> {}
impl<S: Soc, P: ConfigRegionAccess + Copy> Die<S, P> {
    /// # Safety
    /// `index` is below [`die_count`]. The caller serializes all SMN, FICAA
    /// and SMU mailbox accesses of this die (BSP only during silicon init).
    pub unsafe fn new(pci: P, index: u8) -> Self {
        let df = unsafe { Df::for_node(pci, index) };
        let bus = df.reg(regs::CFG_ADDR_CTL).read(CFG_ADDR_CTL::BUS_NUM) as u8;
        Self {
            pci,
            index,
            bus,
            soc: PhantomData,
        }
    }
    pub const fn index(&self) -> u8 {
        self.index
    }
    pub const fn bus(&self) -> u8 {
        self.bus
    }
    pub fn ioms_fabric_id(&self) -> u8 {
        S::ioms_fabric_id(self.index)
    }
    pub fn pci(&self) -> P {
        self.pci
    }
    pub fn smn(&self) -> Smn<P> {
        // SAFETY: exclusivity is the caller's contract of `Die::new`.
        unsafe { Smn::on_bus(self.pci, self.bus) }
    }
    pub fn df(&self) -> Df<P> {
        // SAFETY: as above.
        unsafe { Df::for_node(self.pci, self.index) }
    }
    pub fn mailbox<D: fstart_core::services::Timer>(&self, timer: D) -> smu::Smu<P, D> {
        smu::Smu::new(self.smn(), S::SMU, timer, u32::MAX)
    }
}

pub fn root_bridges<S: Soc, P: ConfigRegionAccess + Copy>(
    dies: &[Die<S, P>],
    last_bus: u8,
) -> heapless::Vec<RootBridge, MAX_ROOT_BRIDGES> {
    dies.iter()
        .enumerate()
        .map(|(i, die)| RootBridge {
            socket: die.index / 4,
            segment: 0,
            index: die.index % 4,
            fabric_id: die.ioms_fabric_id().into(),
            bus_base: die.bus,
            bus_limit: dies.get(i + 1).map_or(last_bus, |next| next.bus - 1),
            primary: die.index == 0,
        })
        .collect()
}

/// # Safety
/// As [`Die::new`]: the caller serializes the dies' register accesses.
pub unsafe fn dies<S: Soc, P: ConfigRegionAccess + Copy>(
    pci: P,
) -> impl Iterator<Item = Die<S, P>> {
    let count = if S::MAX_DIES > 1 {
        die_count(&pci).min(S::MAX_DIES as u8)
    } else {
        1
    };
    (0..count).map(move |index| {
        if S::MAX_DIES == 1 {
            Die {
                pci,
                index,
                bus: 0,
                soc: PhantomData,
            }
        } else {
            // SAFETY: the caller's contract.
            unsafe { Die::new(pci, index) }
        }
    })
}
