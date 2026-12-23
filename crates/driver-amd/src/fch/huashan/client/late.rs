//! Client ReadyToBoot HW ACPI task.

use crate::fch::tasks::late;
use crate::fch::{FchHw, acpimmio::SMI, irq, smi, uart};
use crate::window::{Window, update};

/// Board policy of FchHuashanDxe's client late HW ACPI task.
#[derive(Debug, Clone, Copy)]
pub struct AcpiPolicy<'a> {
    /// Late PCI_INTR entries F0h–F9h, in the board's programming order.
    pub routes: &'a [(u8, u8)],
    /// MsgCState bits within the task's managed mask.
    pub msg_cstate: u32,
    pub uart_legacy_decode: u16,
}

/// ReadyToBoot af70 on client Huashan (FchHuashanDxe RVA 0x3ea0).
/// SCI polarity follows the live GEVENT mapping, including board overrides.
pub(super) fn hw_acpi(hw: &impl FchHw, policy: &AcpiPolicy<'_>) {
    let acpi = hw.acpi();
    late::prepare(acpi, policy.msg_cstate, 0);
    irq::program(hw.io(), super::tables::PCI_INTR);
    irq::program(hw.io(), policy.routes);
    let event = acpi.read8(SMI + 0x79);
    update::<u32, _>(
        acpi,
        smi::SCI_LEVEL.offset,
        0,
        if event == 0 { 0 } else { 1 << (event & 0x1f) },
    );
    uart::set_legacy_decode(hw, policy.uart_legacy_decode);
}
