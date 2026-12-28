//! The BL33 stage.

use super::{
    Ac01Board, BL33, HOB, hob,
    memory::map,
    messages,
    mm::Mm,
    pcie::{self, RootComplex},
    topology::Topology,
};
use aarch64_cpu::registers::{MPIDR_EL1, Readable};
use core::sync::atomic::{AtomicBool, Ordering};
use fstart_arch::aarch64::{GenericTimer, halt, mmu::PageTable};
use fstart_driver_uart::pl011::Pl011;
use fstart_log::Hex;
use fstart_stage::step;

core::arch::global_asm!(
    include_str!("entry.S"),
    load_address = const BL33.base,
    table_pool_size = const size_of::<[PageTable; map::TABLES]>(),
);

/// Report an exception taken at EL2 and stop: nothing here handles one.
#[unsafe(no_mangle)]
extern "C" fn ac01_el2_exception(esr: u64, elr: u64, far: u64) -> ! {
    static REPORTING: AtomicBool = AtomicBool::new(false);
    if !REPORTING.swap(true, Ordering::Relaxed) {
        fstart_log::error!(
            "ac01: EL2 exception ESR={} ELR={} FAR={}",
            Hex(esr),
            Hex(elr),
            Hex(far)
        );
    }
    halt()
}

/// Run BL33 on board `B`.
pub fn run<B: Ac01Board>() -> ! {
    // SAFETY: the first thing the stage does.
    let Ok(mut mmu) = (unsafe { map::enable() }) else {
        halt()
    };
    let Ok(mut console) = Pl011::new(B::CONSOLE) else {
        halt()
    };
    if console.init().is_err() {
        halt();
    }
    // SAFETY: `run` never returns, so the console outlives every record.
    unsafe { fstart_log::init(&console) };
    fstart_log::info!("{}: {}", B::NAME, messages::ENTERED);

    // SAFETY: TF-A wrote the list before it entered BL33 and left it alone
    // since; the window is mapped.
    let list = unsafe { core::slice::from_raw_parts(HOB.base as *const u8, HOB.size as usize) };
    let handoff = step("TF-A HOB list", || hob::parse(list));
    let topology = step("CPU topology", || {
        Topology::from_handoff(&handoff, MPIDR_EL1.get())
    });
    step("RAM map", || map::add_ram(&mut mmu, &handoff));
    for bank in handoff.usable_dram() {
        fstart_log::info!(
            "ac01: RAM {}..{}, node {}",
            Hex(bank.base),
            Hex(bank.end()),
            bank.node
        );
    }
    fstart_log::info!(
        "ac01: {}, {} cores, root complexes fused off {}",
        messages::HANDOFF_VALID,
        topology.cpus().count(),
        Hex(u64::from(handoff.rc_disable_mask))
    );
    step("PCIe map", || {
        map::add_pcie(&mut mmu, RootComplex::all(B::PCI_SEGMENTS))
    });
    // SAFETY: `map::enable` mapped the buffer, and this is its only user.
    let mut mm = unsafe { Mm::new() };
    let pcie = step("PCIe", || pcie::init::<B>(&handoff, &mut mm, &GenericTimer));
    fstart_log::info!(
        "ac01: {} PCIe devices",
        pcie.as_ref().map_or(0, |pcie| pcie.ecam.device_count())
    );
    #[cfg(feature = "payload-uefi")]
    super::uefi::boot::<B>(&handoff, &topology, pcie, mm, &console);
    #[cfg(not(feature = "payload-uefi"))]
    {
        super::watchdog::stop();
        fstart_log::info!("ac01: {}", messages::HALT);
        halt()
    }
}
