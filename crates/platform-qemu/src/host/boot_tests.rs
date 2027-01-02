use crate::facts::VirtMachine;
use crate::messages::{
    PCI_ROOT_READY, RAMSTAGE_ENTERED, READY, REGION_RO_RECOVERY, REGION_SLOT_A, REGION_SLOT_B,
    XIP_ALIAS_CODE_PHYS, XIP_ALIAS_SMM_SKIPPED,
};
use fstart_arch::messages::{
    MP_COMPLETE, SMI_ENABLE_LOCKED, SMI_RETURNED, SMM_RELOCATED, SMRAM_LOCKED,
};
use fstart_core::services::measure::kind::*;
use fstart_image_build::{
    boot_test::{
        Asset, Bank, BootTest, CRABEFI_FINISHED, GUEST_BOOTED, MeasuredBoot, SlotDamage,
        TPM_REPORT_END, TargetSlot, Tpm, TpmFamily, Update,
    },
    build_plan::FfsAssembly,
};
extern crate std;
use std::{format, vec, vec::Vec};

/// The name of sbsa-ref's secure flash, a run recipe input.
pub(super) const SECURE_FIRMWARE: &str = "secure-firmware";

fn halt() -> BootTest {
    BootTest::new("halt", "halt")
        .expect(RAMSTAGE_ENTERED)
        .expect(READY)
}

fn linux(kernel: Asset) -> BootTest {
    BootTest::new("linux", "linux")
        .input(FfsAssembly::KERNEL, kernel)
        .expect(GUEST_BOOTED)
}

fn uefi() -> BootTest {
    BootTest::new("uefi", "uefi").expect(CRABEFI_FINISHED)
}

fn smm(name: &str, cpus: u32, topology: &str) -> BootTest {
    BootTest::new(name, "halt")
        .smp(format!("{cpus}{topology}"))
        .expect(format!("{MP_COMPLETE} ({cpus} CPUs)"))
        .expect(format!("{cpus} {SMM_RELOCATED}"))
        .expect(SMRAM_LOCKED)
        .expect(SMI_ENABLE_LOCKED)
        .expect(format!("{SMI_RETURNED} {cpus} CPUs"))
        .expect(READY)
}

/// Measured boot: SeaBIOS (a coreboot payload) or CrabEFI continues the
/// event log fstart starts, and the guest's PCRs must replay from it.
fn measured(name: &str, payload: &str, family: TpmFamily, banks: &[Bank]) -> BootTest {
    let test = BootTest::new(name, payload)
        .expect(TPM_REPORT_END)
        .timeout(300);
    let mut events = vec![(EV_S_CRTM_VERSION, 0), (EV_S_CRTM_CONTENTS, 0)];
    let test = if payload == "coreboot" {
        // POST_CODE also describes SMM; EV_IPL proves SeaBIOS continued
        // measuring.
        events.push((
            match family {
                TpmFamily::Tpm12 => EV_POST_CODE,
                TpmFamily::Tpm20 => EV_POST_CODE2,
            },
            0,
        ));
        events.push((EV_IPL, 4));
        test.input(FfsAssembly::KERNEL, Asset::SeaBios)
            .payload_file("vgaroms/seavgabios.bin", Asset::SeaVgaBios)
            .payload_file("etc/sercon-port", Asset::SeaBiosSerconPort)
            .disk(Asset::BiosIso)
    } else {
        events.push((EV_EFI_BOOT_SERVICES_APPLICATION, 4));
        test.disk(Asset::UefiDisk)
    };
    test.measured(MeasuredBoot {
        tpm: Tpm {
            family,
            banks: banks.to_vec(),
        },
        events,
    })
}

const SLOT_A_CONFIRMED: &str = "slot A: confirmed";
const SLOT_B_CONFIRMED: &str = "slot B: confirmed";
const PAYLOAD_FAILED: &str = "payload load or verification failed";
const STARTS_A: &str = "starting slot A, confirmed";
const TRIES_A: &str = "starting slot A, to try it";

fn q35_slot_tests() -> Vec<BootTest> {
    let mut tests = Vec::new();
    for (entry_mode, suffix, is_xip) in [(None, "", false), (Some("xip-alias"), "-xip-alias", true)]
    {
        let with_mode = |mut test: BootTest| {
            if let Some(mode) = entry_mode {
                test = test
                    .option("entry-mode", mode)
                    .expect(XIP_ALIAS_SMM_SKIPPED);
            }
            test
        };

        let mut intact = with_mode(
            BootTest::new(&format!("ro-ab-slot-a{suffix}"), "halt")
                .option("layout", "ro-a-b")
                .expect(REGION_SLOT_A)
                .expect(PCI_ROOT_READY)
                .expect(READY)
                .reject(REGION_SLOT_B)
                .reject(REGION_RO_RECOVERY),
        );
        if is_xip {
            intact = intact.expect(XIP_ALIAS_CODE_PHYS);
        }
        tests.push(intact);

        // The other CPU must be out of the flash before the first command to
        // it, which comes before both last lines.
        for (name, payload) in [("ro-ab-smp2", "halt"), ("ro-ab-uefi-smp2", "uefi")] {
            let test = BootTest::new(&format!("{name}{suffix}"), payload)
                .option("layout", "ro-a-b")
                .smp("2")
                .expect(format!("{MP_COMPLETE} (2 CPUs)"))
                .expect(REGION_SLOT_A);
            tests.push(with_mode(if payload == "uefi" {
                test.expect(CRABEFI_FINISHED)
            } else {
                test.expect(SLOT_A_CONFIRMED)
            }));
        }

        tests.push(with_mode(
            BootTest::new(&format!("ro-ab-payload-corrupt{suffix}"), "coreboot")
                .option("layout", "ro-a-b")
                .input(FfsAssembly::KERNEL, Asset::SeaBios)
                .damage(TargetSlot::A, SlotDamage::CorruptPayload)
                .expect(REGION_SLOT_A)
                .expect(PAYLOAD_FAILED)
                .reject(SLOT_A_CONFIRMED),
        ));

        for (name, damage) in [
            ("stage", SlotDamage::CorruptStage),
            ("root", SlotDamage::CorruptRoot),
            ("directory", SlotDamage::CorruptDirectory),
        ] {
            tests.push(with_mode(
                BootTest::new(&format!("ro-ab-slot-b-{name}-corrupt{suffix}"), "halt")
                    .option("layout", "ro-a-b")
                    .damage(TargetSlot::A, damage)
                    .expect(REGION_SLOT_B)
                    .expect(READY)
                    .reject(REGION_SLOT_A)
                    .reject(REGION_RO_RECOVERY),
            ));
        }

        tests.push(with_mode(
            BootTest::new(&format!("ro-ab-ro-recovery{suffix}"), "halt")
                .option("layout", "ro-a-b")
                .damage(TargetSlot::A, SlotDamage::CorruptStage)
                .damage(TargetSlot::B, SlotDamage::CorruptStage)
                .expect(REGION_RO_RECOVERY)
                .expect("no_valid_rw_slot")
                .expect(READY)
                .reject(REGION_SLOT_A)
                .reject(REGION_SLOT_B),
        ));

        tests.push(with_mode(
            BootTest::new(&format!("ro-a-ro-recovery{suffix}"), "halt")
                .option("layout", "ro-a")
                .damage(TargetSlot::A, SlotDamage::CorruptStage)
                .expect(REGION_RO_RECOVERY)
                .expect("no_valid_rw_slot")
                .expect(READY)
                .reject(REGION_SLOT_A),
        ));

        // QEMU's CMOS is empty at power-on, so slot B starts first and brings
        // the tries back. The resets keep CMOS.
        tests.push(with_mode(
            BootTest::new(&format!("ro-ab-trial{suffix}"), "halt")
                .option("layout", "ro-a-b")
                .damage(TargetSlot::A, SlotDamage::Unconfirmed)
                .reset_after(SLOT_B_CONFIRMED)
                .reset_after(SLOT_A_CONFIRMED)
                .expect("not confirmed, tries left: 0; B:")
                .expect(TRIES_A)
                .expect("not confirmed, tries left: 2; B:")
                .expect(STARTS_A)
                .reject(REGION_RO_RECOVERY),
        ));

        // The payload of slot A never starts. After three times B does, and
        // only an empty CMOS gives A three more.
        let mut fallback = BootTest::new(&format!("ro-ab-fallback{suffix}"), "coreboot")
            .option("layout", "ro-a-b")
            .input(FfsAssembly::KERNEL, Asset::SeaBios)
            .damage(TargetSlot::A, SlotDamage::Unconfirmed)
            .damage(TargetSlot::A, SlotDamage::CorruptPayload)
            .reset_after(SLOT_B_CONFIRMED);
        for _ in 0..3 {
            fallback = fallback.reset_after(PAYLOAD_FAILED);
        }
        tests.push(with_mode(
            fallback
                .reset_after(SLOT_B_CONFIRMED)
                .lose_cmos_after(SLOT_B_CONFIRMED)
                .reset_after(SLOT_B_CONFIRMED)
                .reset_after(PAYLOAD_FAILED)
                .timeout(240)
                .expect(TRIES_A)
                .reject(SLOT_A_CONFIRMED)
                .reject(STARTS_A)
                .reject(REGION_RO_RECOVERY),
        ));

        let mut recovery = BootTest::new(&format!("ro-a-fallback{suffix}"), "coreboot")
            .option("layout", "ro-a")
            .input(FfsAssembly::KERNEL, Asset::SeaBios)
            .damage(TargetSlot::A, SlotDamage::Unconfirmed)
            .damage(TargetSlot::A, SlotDamage::CorruptPayload)
            .reset_after(REGION_RO_RECOVERY);
        for _ in 0..3 {
            recovery = recovery.reset_after(PAYLOAD_FAILED);
        }
        tests.push(with_mode(
            recovery
                .reset_after(REGION_RO_RECOVERY)
                .timeout(240)
                .expect("starting RO (A: fw=0 (unnumbered) sec=0, not confirmed, tries left: 0; B: no slot)")
                .reject(SLOT_A_CONFIRMED),
        ));

        tests.push(with_mode(
            BootTest::new(&format!("ro-ab-update{suffix}"), "uefi")
                .option("layout", "ro-a-b")
                .disk(Asset::CapsuleDisk(Update::Release))
                .timeout(240)
                .expect("starting slot A, confirmed (A: fw=1 ")
                .expect("LINUX requested file capsule")
                .expect("Capsule applied successfully")
                .expect("starting slot B, to try it")
                .expect("B: fw=2 sec=0, not confirmed, tries left: 2)")
                .expect(SLOT_B_CONFIRMED)
                .expect("LINUX returned after reboot")
                .reject(REGION_RO_RECOVERY),
        ));

        tests.push(with_mode(
            BootTest::new(&format!("ro-a-repair{suffix}"), "uefi")
                .option("layout", "ro-a")
                .damage(TargetSlot::A, SlotDamage::CorruptRoot)
                .disk(Asset::CapsuleDisk(Update::Repair))
                .timeout(240)
                .expect(REGION_RO_RECOVERY)
                .expect("LINUX requested file capsule")
                .expect("Capsule applied successfully")
                .expect("starting slot A, to try it (A: fw=2 sec=0, not confirmed, tries left: 2;")
                .expect("starting slot A, confirmed (A: fw=2 sec=0, confirmed (1);")
                .expect("LINUX returned after reboot"),
        ));

        if !is_xip {
            tests.push(
                BootTest::new("ro-a-running", "uefi")
                    .option("layout", "ro-a")
                    .disk(Asset::CapsuleDisk(Update::RefuseRunningSlot))
                    .timeout(120)
                    .expect("starting slot A, confirmed (A: fw=1 ")
                    .expect("LINUX requested file capsule")
                    .expect("Processing ESP capsule")
                    .expect("LINUX returned after reboot")
                    .reject("Capsule applied successfully")
                    .reject(REGION_RO_RECOVERY),
            );
        }

        tests.push(with_mode(
            BootTest::new(&format!("ro-ab-uefi{suffix}"), "uefi")
                .option("layout", "ro-a-b")
                .expect(REGION_SLOT_A)
                .expect(CRABEFI_FINISHED)
                .reject(REGION_SLOT_B)
                .reject(REGION_RO_RECOVERY),
        ));
    }
    tests
}

pub(super) fn boot_tests(machine: VirtMachine) -> Vec<BootTest> {
    use Bank::*;
    use TpmFamily::*;
    match machine {
        VirtMachine::Q35 => {
            let mut tests = vec![
                halt().expect(PCI_ROOT_READY),
                smm("halt-smp4", 4, ""),
                smm("halt-smp4-multisocket", 4, ",sockets=2,cores=2,threads=1"),
                smm("halt-smp4-hotplug", 4, ",maxcpus=8"),
                uefi(),
                // The whole chain: fstart, CrabEFI, GRUB from the ESP, Linux.
                BootTest::new("uefi-disk", "uefi")
                    .disk(Asset::UefiDisk)
                    .expect(GUEST_BOOTED),
                // fstart, crabios, GRUB from the MBR over INT 13h, Linux.
                BootTest::new("crabios-disk", "crabios")
                    .disk(Asset::BiosDisk)
                    .expect(GUEST_BOOTED),
                measured("tpm12-seabios", "coreboot", Tpm12, &[Sha1]),
                measured("tpm20-seabios", "coreboot", Tpm20, &[Sha1, Sha256]),
                measured("tpm12-crabefi", "uefi", Tpm12, &[Sha1]),
                measured("tpm20-crabefi", "uefi", Tpm20, &[Sha1, Sha256]),
                measured("tpm20-crabefi-sha384", "uefi", Tpm20, &[Sha256, Sha384]),
                // Exercise the XIP-alias prolog/body shape used by Intel boards.
                // Monolithic q35 runs above 4 GiB here, so SMM relocation is skipped.
                BootTest::new("halt-xip-alias", "halt")
                    .option("entry-mode", "xip-alias")
                    .expect(RAMSTAGE_ENTERED)
                    .expect(PCI_ROOT_READY)
                    .expect(XIP_ALIAS_SMM_SKIPPED)
                    .expect(READY),
                BootTest::new("halt-smp4-hotplug-xip-alias", "halt")
                    .option("entry-mode", "xip-alias")
                    .smp("4,maxcpus=8")
                    .expect(format!("{MP_COMPLETE} (4 CPUs)"))
                    .expect(XIP_ALIAS_SMM_SKIPPED)
                    .expect(READY),
                BootTest::new("uefi-xip-alias", "uefi")
                    .option("entry-mode", "xip-alias")
                    .expect(XIP_ALIAS_SMM_SKIPPED)
                    .expect(CRABEFI_FINISHED),
            ];
            tests.extend(q35_slot_tests());
            tests
        }
        // 32-bit stages on a CPU without long mode (-cpu coreduo).
        VirtMachine::Q35ProtectedMode => vec![halt(), smm("halt-smp2", 2, "")],
        VirtMachine::Riscv64 => vec![
            halt().expect(PCI_ROOT_READY),
            linux(Asset::Riscv64Linux).input(FfsAssembly::FIRMWARE, Asset::OpenSbi),
            uefi().input(FfsAssembly::FIRMWARE, Asset::OpenSbi),
        ],
        VirtMachine::SifiveU => vec![
            halt(),
            linux(Asset::Riscv64Linux).input(FfsAssembly::FIRMWARE, Asset::OpenSbi),
            uefi().input(FfsAssembly::FIRMWARE, Asset::OpenSbi),
        ],
        VirtMachine::Aarch64 => vec![
            halt().expect(PCI_ROOT_READY),
            BootTest::new("ro-ab-slot-a", "halt")
                .option("layout", "ro-a-b")
                .expect(REGION_SLOT_A)
                .expect(READY),
            BootTest::new("ro-ab-slot-b", "halt")
                .option("layout", "ro-a-b")
                .damage(TargetSlot::A, SlotDamage::CorruptStage)
                .expect(REGION_SLOT_B)
                .expect(READY)
                .reject(REGION_SLOT_A),
            BootTest::new("ro-ab-ro-recovery", "halt")
                .option("layout", "ro-a-b")
                .damage(TargetSlot::A, SlotDamage::CorruptDirectory)
                .damage(TargetSlot::B, SlotDamage::CorruptRoot)
                .expect(REGION_RO_RECOVERY)
                .expect(READY),
            BootTest::new("ro-a-ro-recovery", "halt")
                .option("layout", "ro-a")
                .damage(TargetSlot::A, SlotDamage::CorruptRoot)
                .expect(REGION_RO_RECOVERY)
                .expect(READY),
            BootTest::new("ro-a-linux", "linux")
                .option("layout", "ro-a")
                .input(FfsAssembly::KERNEL, Asset::Aarch64Linux)
                .input(FfsAssembly::FIRMWARE, Asset::Bl31)
                .expect(REGION_SLOT_A)
                .expect(GUEST_BOOTED),
            linux(Asset::Aarch64Linux).input(FfsAssembly::FIRMWARE, Asset::Bl31),
            uefi().input(FfsAssembly::FIRMWARE, Asset::Bl31),
        ],
        VirtMachine::Armv7 => vec![halt().expect(PCI_ROOT_READY), linux(Asset::Armv7Linux)],
        // TF-A first: fstart is BL33 in pflash1, entered non-secure from BL31.
        VirtMachine::Sbsa => vec![
            halt()
                .expect(PCI_ROOT_READY)
                .input(SECURE_FIRMWARE, Asset::SbsaSecureFlash),
            uefi().input(SECURE_FIRMWARE, Asset::SbsaSecureFlash),
        ],
    }
}
