//! QEMU `sifive_u` hardware facts. Platform Rust owns fixed image budgets.

use fstart_core::mmio32;
use fstart_driver_uart::sifive::SifiveUartConfig;
use fstart_platform_qemu::{
    QemuVirtConfig,
    facts::{VirtBoardFacts, VirtMachine},
    virt::QEMU_SIFIVE_U_UART_BASE,
};

impl VirtBoardFacts for crate::Board {
    const MACHINE: VirtMachine = VirtMachine::SifiveU;
}

/// QEMU `sifive_u` platform defaults, retained in ROM.
pub static QEMU_SIFIVE_U: QemuVirtConfig = QemuVirtConfig::sifive_u().build();

/// QEMU's FU740-compatible UART wiring and precomputed divisor.
pub static QEMU_SIFIVE_U_UART: SifiveUartConfig =
    SifiveUartConfig::new(mmio32(QEMU_SIFIVE_U_UART_BASE), 500_000_000, 115_200);
