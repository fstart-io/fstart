# Firmware Updates

Authenticated, power-fail-safe firmware updates using RO/RW slot selection
(`ro-a` or `ro-a-b`), UEFI Capsule-on-Disk via CrabEFI, and optional TPM 2.0
anti-rollback.

## Usage (`qemu-q35`)

Capsule updates require `--option layout=ro-a` or `ro-a-b` and a `--payload`
of `uefi` or `uefi-ui` (other payloads take no capsules). Keep the entry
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

Run the automated QEMU tests, among them an update (`ro-ab-update`), a repair
from RO (`ro-a-repair`) and three failed starts (`ro-ab-fallback`):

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
SLOT_STATE_0 (4 KiB, unused)
SLOT_STATE_1 (4 KiB, unused)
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
  out there.
- Silicon-fixed regions (Intel FIT/ME/initial ucode, AMD PSP directories/blobs)
  stay in RO.
- RO is never updated in the field, so newer RW builds must remain backward-compatible
  with every fielded RO ABI version:
  - `PrologConfig` (`crates/core/src/prolog.rs`, magic `b"FSTPROLG"`, v1)
  - `ActiveSlotHandoff` (`crates/stage/src/slot/mod.rs`, magic `b"FSSH"`, v1)

## Which slot RO starts

A slot is *confirmed* once it has booted well: it has a mark for its `Root`. RO
starts, in this order (`crates/stage/src/slot/choice.rs`):

1. A slot that is not confirmed, if it has a try left and neither its firmware
   nor its security version is lower than that of the confirmed slot. Of two, the
   newer, then the other.
2. The slot that was confirmed last, whatever its version.
3. The other slot, if it is confirmed too.
4. RO itself, as recovery.

Slot A wins a tie. RO logs one line with the slot it starts and the versions,
marks and tries of both, for example:

```text
starting slot A, confirmed (A: fw=6 sec=0, confirmed (3); B: fw=7 sec=0, not confirmed, tries left: 0)
```

- **RO never writes flash.** It counts the tries in CMOS `0x78..0x7f`: three for
  each image in each slot. It loads and verifies the stage first and takes the
  try just before it enters the slot. A slot that does not load loses no try, and
  RO chooses again. So if the confirmed slot fails to load once, an older slot
  that is not confirmed may start, get its mark and stay the preferred one.
- **Without valid CMOS no slot has a try.** So after a lost battery the confirmed
  slot starts. The tries come back when a confirmed slot or RO itself starts, and
  then a bad image gets three more. A new CMOS and a slot that nobody marked mean
  that RO starts once before that slot.
- **A lower security version is no reason to refuse a confirmed slot.** If the
  newer slot breaks, the older one starts, even if it has a known hole. Only the
  TPM rollback floor prevents that.
- **Builds without `--fw-version`** have version 0. They are older than every
  numbered release, so they are not tried beside a confirmed one. The log calls
  them `unnumbered`.
- **The updater** erases the first sector, writes the rest and compares it, gives
  the new image its tries, and writes the `Root` last. There is no other commit:
  after a power cut a slot has its old image or no valid `Root`. It installs
  nothing while the running slot is not confirmed, because the other one may be
  the only one that is. So firmware that can't mark its slot takes no updates.
  A running slot also refuses an image with a lower security version than its
  own, which RO would never start.
- **RO/A**: a slot cannot replace itself. Updates go in from RO, which starts only
  when no slot does. In `ro-a-b` RO replaces a slot that can't start, or else the
  older.
- **`SLOT_STATE_0` and `SLOT_STATE_1`** are unused. RO images before this kept a
  journal there.

A board whose RO is older than this needs an image of the whole flash once. Until
then no mix of old and new stops it from starting, but updates may not stick:

- **Older RO, new slot:** the RO waits for a journal entry that the new firmware
  does not write. After three boots it returns to the old slot, or in `ro-a`,
  where there is none, to RO recovery.
- **New RO, older slot with the UEFI payload that is not confirmed:** if the
  journal still has a record of something else, that firmware fails to update it
  and does not mark its slot. After three boots RO no longer tries it.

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
  - A slot below the floor counts as one that can't start. After the first
    security update in `ro-a-b` the old slot is still allowed, as a fallback.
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
