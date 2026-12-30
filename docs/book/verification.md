# Testing the firmware

We saw in [Describing hardware](hardware.md) that the compiler can reject a board with no SPD addresses, yet it will happily accept `0x51` where the schematic says `0x52`. A mistake in early initialization can still leave a board completely silent with no serial output. How much more can we check before we have to flash a chip and boot the machine?

## What can the compiler tell us?

Earlier chapters already put the compiler and linker to work: `const fn` checks catch invalid board wiring, typestate enforces initialization and verified-load order, the linker rejects heap allocations in heapless stages, and the host plan catches duplicate option keys and CMOS overflows during the build. None of those require running the firmware.

## Can we test a driver without the chip?

Board crates are excluded from the workspace’s default test set so `cargo test` runs directly on the development machine. That lets us test drivers without a board in front of us.

Take the DS125BR401A, a PCIe redriver used on AMD server boards to clean up high-speed signals. At boot, firmware configures its equalization and de-emphasis over I2C. Because the driver is written against `embedded-hal`’s I2C trait, its unit test (`crates/driver-redriver/src/ds125br401a.rs`) hands it a mock bus (`embedded-hal-mock`) loaded with the exact sequence of expected I2C writes:

```rust,ignore
{{#include ../../crates/driver-redriver/src/ds125br401a.rs:91:100}}
```

If a refactor drops a register write, changes an address or swaps two writes out of order, `bus.done()` fails the test immediately. What the mock *cannot* tell us is whether those tuning values produce a clean PCIe link on a real motherboard.

The same host-execution idea is behind our ACPI checks in [Describing the machine to the OS](tables.md): we run the firmware’s own table builders on the development machine and let `iasl` and `acpiexec` check what they produce.

## Can we ever select an unverified slot?

Unit tests check the cases we thought to write down. For security-critical code—like the A/B slot selector from [Firmware storage and updates](flash.md)—we want stronger confidence that no odd combination of corrupt metadata, rollback floors and slot layouts can slip past verification.

For that, we use **Kani**, a bounded model checker for Rust. Here is the core of the proof for `select_slot_with` (`crates/stage/src/slot/mod.rs`):

```rust,ignore
#[kani::proof]
fn verify_select_slot_only_boots_verified_slot_or_ro() {
    let layout = any_layout();
    let media_size: usize = kani::any();
    let selector_policy = SelectorPolicy { provisioned: kani::any() };
    let status = any_scan_status();
    let min_security_version: u64 = kani::any();

    // ... run select_slot_with, recording any slot that passed verification ...

    if let SlotDecision::BootRw { slot, extent, root_digest, .. } = decision {
        let (v_extent, v_digest, v_sec) =
            observed.expect("returned RW slot must have been verified in this call");
        assert_eq!(v_extent, extent);
        assert_eq!(v_digest, root_digest);
        assert!(v_sec >= min_security_version);
    }
}
```

Instead of testing one flash layout, Kani is free to choose *any* layout, scan state, provisioning policy and security floor. Whenever the selector decides to boot a writable slot, the assertions require that the exact slot, extent and root digest were verified during that call and met the security floor. A failure gives us a concrete counterexample showing how to trigger the bug.

We use the same bounded proofs for FFS directory parsing, LZ4 decompression and SMM memory isolation. For the SMM communication-buffer check from [Stages and memory](stages.md), Kani feeds arbitrary 64-bit addresses and lengths—including values whose sum would wrap past `u64::MAX`—into `SmmBufferPolicy::validate` and checks in 128-bit arithmetic that no accepted buffer can overlap SMRAM or MMIO (`crates/smm/src/comm.rs`):

```rust,ignore
{{#include ../../crates/smm/src/comm.rs:366:389}}
```

Just like the compiler and the mock bus, Kani has limits: these proofs check our selector and isolation logic, not the cryptography beneath them or whether the flash chip’s hardware write-protect pin is actually asserted.

## What do we learn from booting in QEMU?

For emulated boards, `cargo fbuild boot-test` boots the assembled image in QEMU and checks that the firmware, payload and guest OS reach the expected console output.

When a test includes a software TPM (`swtpm`), it checks more than whether the machine booted. A silent bug that skipped a measurement would still boot Linux cleanly. So the test reads the PCRs reported by the guest, replays the guest’s TPM event log independently, and fails if the two don’t match—the check behind the PCR table in [Security](security.md).

## What still needs a real board?

No compiler check, mock bus, Kani proof or QEMU run can catch a wrong I2C address copied from a schematic, marginal DRAM timing or a silicon quirk that isn’t in the datasheet. Automated testing doesn’t replace booting real hardware. It means that when a board sits silent on the bench, most of the avoidable mistakes have already been ruled out.
