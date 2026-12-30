//! Shared x86 SMM self-SMI delivery and permanent-entry smoke test.

use crate::x86::mp::MpHandle;

/// Trigger a self-SMI via the local APIC and wait for delivery.
pub(crate) fn send_smi_self() {
    let lapic = crate::x86::lapic::Lapic::from_msr();
    lapic.send_smi_self();
    lapic.wait_ready();
}

/// Exercise every CPU's permanent SMM entry once as a boot-time smoke test:
/// a broken stub or handler stops the boot here instead of at the first OS SMI.
pub(crate) fn smoke_test_permanent_entry(name: &str, mp: &MpHandle) {
    mp.scope(|scope| scope.scatter(&|_| send_smi_self()));
    fstart_log::info!(
        "{} {} {} CPUs",
        name,
        crate::messages::SMI_RETURNED,
        mp.num_cpus()
    );
}
