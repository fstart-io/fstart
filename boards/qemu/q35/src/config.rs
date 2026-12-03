//! QEMU q35 hardware facts. Platform Rust owns fixed image budgets.

use fstart_platform_qemu::{
    QemuQ35Config,
    facts::{VirtBoardFacts, VirtMachine},
};

impl VirtBoardFacts for crate::Board {
    const MACHINE: VirtMachine = VirtMachine::Q35;
}

pub static QEMU_Q35_PLATFORM: QemuQ35Config = QemuQ35Config::new().build();

#[cfg(any(feature = "ab-ro", feature = "ab-ramstage"))]
pub static QEMU_Q35_AB_PLATFORM: QemuQ35Config = {
    let mut cfg = QemuQ35Config::new();
    cfg.firmware_base = fstart_platform_qemu::q35_ab::Q35_AB_FLASH_BASE;
    cfg.firmware_size = fstart_platform_qemu::q35_ab::Q35_AB_FLASH_SIZE;
    cfg.build()
};

#[cfg(all(feature = "ab-ramstage", feature = "dev-keys"))]
static CAPSULE_TRUST_CERTS: &[&[u8]] = &[include_bytes!("../dev-capsule-cert.der")];
#[cfg(all(feature = "ab-ramstage", not(feature = "dev-keys")))]
static CAPSULE_TRUST_CERTS: &[&[u8]] = &[];

#[cfg(feature = "ab-ro")]
pub const fn ab_ro_policy() -> fstart_platform_qemu::q35_ab::UpdatePolicy<'static> {
    fstart_platform_qemu::q35_ab::q35_ab_policy(&[])
}

#[cfg(feature = "ab-ramstage")]
pub const fn ab_rw_policy() -> fstart_platform_qemu::q35_ab::UpdatePolicy<'static> {
    fstart_platform_qemu::q35_ab::q35_ab_policy(CAPSULE_TRUST_CERTS)
}
