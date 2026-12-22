//! Host-clean selection of supported QEMU machines.
//! Flash mapping and all normal image reservations are machine invariants owned
//! by the platform. Runtime geometry remains the validated linked descriptor.

#[derive(Debug, Clone, Copy)]
pub enum VirtMachine {
    Riscv64,
    Armv7,
    Aarch64,
    Q35,
    /// q35 with 32-bit protected-mode stages (`-cpu coreduo`), the test
    /// vehicle for boards built with `Platform::X86`.
    Q35ProtectedMode,
    Sbsa,
    SifiveU,
}

pub trait VirtBoardFacts {
    const MACHINE: VirtMachine;
}
