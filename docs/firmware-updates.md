# Firmware Updates

Authenticated, power-fail-safe firmware updates using RO/RW slot selection
(`ro-a` or `ro-a-b`), UEFI Capsule-on-Disk via CrabEFI, and optional TPM 2.0
anti-rollback.

## Usage (`qemu-q35`)

Capsule updates require `--option layout=ro-a` or `ro-a-b` and a `--payload`
of `uefi` or `uefi-ui` (other payloads cannot confirm a trial). Keep the entry
mode (`load-and-jump` vs `xip-alias`), layout, image family, and P-384 signing
key identical across releases; never use an ephemeral key on an updatable
machine.

```sh
cargo fbuild assemble -r -b qemu-q35 --payload uefi --option layout=ro-a-b \
  --signing-key key.pem --fw-version 1
cargo fbuild assemble -r -b qemu-q35 --payload uefi --option layout=ro-a-b \
  --signing-key key.pem --fw-version 2
```

Boot the first `.rom`. Copy the second `.cap` to `\EFI\UpdateCapsule\` on the
ESP, set bit 2 (`0x4`, file capsule delivery) in `OsIndications`, and reboot.
Do not overwrite pflash with the second `.rom`.

Raise `--security-version` (default `0`) only when older releases must not run
again. With a TPM rollback floor, RO refuses them once every slot has booted
well with a newer one. In `ro-a-b` that takes a second update.

Run the automated QEMU update tests (`ro-ab-update`, `ro-ab-update-xip-alias`,
`ro-a-repair`, `ro-a-running`):

```sh
nix build .#boot-assets
cargo fbuild boot-test --assets result qemu-q35
```

Note: QEMU's CFI flash has no chipset write protection and q35 does not enable
the TPM rollback floor.

### AMD SP3 boards

`--option layout=ro-a` or `ro-a-b` works on single-generation SP3 images
(tested on Tyan S8030). RO checks a slot, decodes its stage in RAM, copies it
over itself, and enters it; without a bootable slot RO runs as recovery.
A dual-generation image's upper half has no slots. There is no SP3 capsule
updater or flash lock yet.

## Flash layout and RO/RW ABI contract

```text
RO (hardware write-protected: reset vector, RO bootblock, TrustBlock, slot table, recovery FFS)
SLOT_STATE_0 (4 KiB, erase-aligned)
SLOT_STATE_1 (4 KiB, erase-aligned)
RW_A (self-contained FFS image, Root at offset 0)
RW_B (optional; identical format/size to RW_A)
Persistent data (EFI variable store, MRC/APOB cache)
```

- Slot geometry is RO-owned. `RW_A` and `RW_B` take the same signed bytes.
- The first 4 KiB of a slot belong to its `Root` and, in the last 256 bytes,
  to the marks of a slot that has booted well (`crates/ffs/src/mark.rs`). The image
  builder keeps them erased and no digest covers them. In an image of the whole
  flash it marks the slots. Later the running firmware marks its slot. With the
  `uefi` and `uefi-ui` payloads CrabEFI does it, once storage is up and before
  its boot manager starts. Any other payload is loaded and verified, and the slot
  is marked just before it starts. A q35 with an older RO, whose journal is at
  offset 0, gets no mark with the UEFI payloads: the launcher leaves the updater
  out there. So far RO reads the marks only for the TPM rollback floor.
- Silicon-fixed regions (Intel FIT/ME/initial ucode, AMD PSP directories/blobs)
  stay in RO.
- RO is never updated in the field, so newer RW builds must remain backward-compatible
  with every fielded RO ABI version:
  - `PrologConfig` (`crates/core/src/prolog.rs`, magic `b"FSTPROLG"`, v1)
  - `ActiveSlotHandoff` (`crates/stage/src/slot/mod.rs`, magic `b"FSSH"`, v1)

## Slot-state journal (`SLOT_STATE_0` / `SLOT_STATE_1`)

Selection, authentication, journal state, trials, and fallback live in
`fstart_stage::slot`; capsule writing lives in `fstart_payload::SlotFlash`.

- **128-byte append-only records** (32 per 4 KiB sector) with CRC32C over bytes
  `0x00..0x6c` and commit byte `0x5a` on a separate trailing 16-byte line
  (`0x70..0x80`). This works on ECC-protected NOR flashes that forbid
  reprogramming the same 16-byte line.
- **RO never erases**: CrabEFI rolls over to the inactive sector before writing
  a `Trial(N)` record if fewer than `N + 4` free cells remain (record + `N`
  debits + exhaustion + 2 torn-cell headroom). Normal stable boots write zero
  bytes.
- **Read**: RO scans all 32 cells of both sectors and picks the highest valid
  `seq`. On a blank/corrupt journal on a provisioned board, RO boots RW only
  when unambiguous (one valid slot, or both slots holding the identical `Root`)
  and requests `journal_rebuild`; two different valid slots fall back to RO
  recovery.
- **Trial**: RO appends `tries_left - 1` before jumping to RW (if the write
  fails, it does not jump). At `tries_left == 0`, RO appends fallback and boots
  the fallback slot (or RO recovery in `ro-a`).
- **RO/A**: `RW_A` cannot overwrite itself while running; updates apply only
  from RO recovery (`running_slot == Recovery`).

## Capsule delivery, lockdown, and TPM rollback

- **Verification**: CrabEFI parses the FMP envelope and calls fstart's backend,
  which verifies the P-384 signature with the same `TrustBlock` key that
  authenticates the slot `Root`. `MonotonicCount`, payload version, and `Root`
  release version must agree.
- **Hardware SPI lockdown**: before CrabEFI dispatches any third-party EFI
  image, option ROM, or boot manager, fstart locks SPI flash (`PR0..PR4` +
  `FLOCKDN` on Intel, `RomProtect` on AMD) and reads back the lock bits.
  Without SMM, boards must explicitly choose whether to lock the EFI variable
  store (protecting Secure Boot keys at the cost of losing runtime variable
  persistence across full power-off; warm reboot for `fwupd` still works).
- **TPM 2.0 rollback floor** (platform NV index `0x0146_5301`, off by default;
  no board turns it on): the lowest security version RO starts.
  `effective_floor = max(trust.minimum_security_version, tpm_nv_floor)`.
  - RO raises it to the lowest version of all slots, once each is valid and
    marked. So it never refuses a slot that is there, and a power cut leaves the
    old or the new floor. RO writes no flash for it and copies no slot.
  - Until RO chooses slots by the marks, the journal is stricter than the floor:
    it never falls back to a slot with a lower security version than the
    confirmed one. So after the first security update in `ro-a-b`, a broken new
    slot leads to recovery and not to the old slot, although the floor would
    allow that one. The change that lets RO choose by the marks ends this.
  - After the raise RO write-locks the index and turns the platform hierarchy off,
    before a slot or a payload runs. Nothing later can write or delete the index.
  - The floor may rise above RO's own version. RO still starts as recovery,
    with a warning. A board with `RoBelowFloorPolicy::Halt` keeps the floor at
    RO's version instead.
  - `TpmFloorPolicy::IfPresent` boots without a TPM, `Required` halts. With both,
    RO halts if it can't read, define or lock the index: also if somebody else
    defined it with other attributes, or if the TPM is full. If it can't raise
    the floor, the old one stays.
  - RO can't notice that an optional TPM was removed. Who can take it out can
    start an older signed release. RO also can't tell a replaced TPM from a new
    one, with both settings: the floor starts over.
  - Before a board turns it on:
    - SeaBIOS stops measuring when it can't change the platform authorization,
      so its measured boot ends once the hierarchy is off. fstart's own halts
      with a TPM it can't measure into, as it can't hide it any more.
    - S3 resume needs a path that turns the hierarchy off again: `TPM2_Startup`
      turns it on.
    - An SP3 part booted from the upper half goes to recovery without
      `slot::ro::run`. Its TPM stays open there.
    - The floor never goes down again. With `uefi-basic` a slot is marked before
      CrabEFI starts, so its mark says less.
- **S3 resume**: RO must select the exact same slot as cold boot (pinned via
  RTC-well CMOS + `Root` digest), re-apply SPI and TPM locks, and never
  decrement trials, install capsules, or advance the floor. On mismatch, cold
  reset.
