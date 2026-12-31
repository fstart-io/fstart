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

Unit tests check the cases we thought to write down. For security-critical code—like the A/B slot selector from [Firmware storage and updates](flash.md)—we want stronger confidence that no odd combination of versions, marks, lost tries and load failures can slip past verification.

For that, we use **Kani**, a bounded model checker for Rust. Here is the core of the proof for `start` (`crates/stage/src/slot/choice.rs`), which chooses a slot, loads it and takes one of its tries:

```rust,ignore
#[kani::proof]
#[kani::unwind(6)]
fn verify_only_a_valid_slot_starts_and_an_unconfirmed_one_with_a_try() {
    let before = [any_candidate(), any_candidate()];
    let mut slots = before;

    // ... run start; loading a slot and taking its try each succeed or fail ...

    if let Some((slot, stage)) = started {
        let found = before[slot.index()].expect("a slot with a valid root");
        assert!(stage == slot && loaded.get() == Some(slot));
        if found.mark.is_none() {
            assert!(found.tries > 0 && taken.get() == Some(slot));
        }
    }
}
```

Instead of testing a few versions, Kani is free to choose *any* versions, marks and tries, and to let any load or CMOS write fail. Whenever RO starts a writable slot, the assertions require that its boot root was valid and that this slot was the last one loaded and verified. A slot that hasn’t proved itself must also have paid with a try. A failure gives us a concrete counterexample showing how to trigger the bug.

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
