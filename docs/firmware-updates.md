# Firmware updates

## Choosing the layout

Each board and payload links one set of stages. At assembly, choose `--layout plain`
(the default), `ro-a` or `ro-a-b`. The original `--option layout=...` spelling
still works. RO contains a complete recovery copy, so `ro-a` needs two copies
and `ro-a-b` needs three. A request that does not fit fails. The builder never
silently removes a slot or changes the payload. Hardware variants are separate
products, not layout choices. All x86-64 targets and QEMU Arm virt on AArch64
support placement. The 32-bit boot path remains plain.

The Web assembler's **Check factory fit** uses the actual signed filesystem
and supplied vendor and payload files. It reports bytes per copy. A missing
input is not a size result, and a fit is not permission to write flash.

RO alone chooses which copy runs. It reads through the flash mapping. When
DRAM is unavailable, the processor runs the first stage in place through a
fixed virtual address. The page tables are in RO. When the boot ROM has
already initialized DRAM, the loader can decompress the stage into scratch
space and replace itself from a separate trampoline. Both paths give the
selected copy the same handoff. Later stages load from that copy's filesystem.
On dual-generation AMD images each bootable half has the same layout. The
PSP's selection of a flash half is independent of RO's selection of A or B.

On QEMU AArch64 the first bank contains the reset image and a placement
record. The second bank holds all FFS copies. RO jumps to the signed stage
in flash, which relocates itself over RO in RAM and mounts its own FFS.
The entry address distinguishes reset from slot entry. With no persistent
trial storage this machine boots only factory-marked slots or recovery.

Lewisburg and the Alder Lake and Raptor Lake PCHs also use factory copies
only: their SPI drivers cannot yet confirm an unmarked release. On these
paths both assemblers emit the signed factory image and deployment record
but no unmarked update or capsule. They reject `--deployed`.

## Factory images and later releases

Use a persistent P-384 signing key. Keep the factory deployment manifest or a
complete ROM dump. The CLI and Web UI can use either to check that an update
matches the installed family, key, layout, fixed files and entry requirements.
For example, on `qemu-q35`:

```sh
cargo fbuild assemble -r -b qemu-q35 --payload uefi --layout ro-a-b \
  --signing-key key.pem --fw-version 1
cargo fbuild assemble -r -b qemu-q35 --payload uefi --layout ro-a-b \
  --signing-key key.pem --fw-version 2 --capsule --deployed /path/to/qemu-q35.deployment.json
```

The first build writes a factory ROM and `.deployment.json`. With `--deployed`,
the second build emits a signed `.update.bin`. `--capsule` adds a `.cap`
containing those same bytes. It does not emit a replacement ROM. Use an
empty `--out` directory for each `compose-bundle` run so a previous capsule
cannot be mistaken for part of the new release.

- **Direct Linux install:** on a protected machine that publishes the `FSTU`
  ACPI table, `fbuild update IMAGE.update.bin` checks the image against the
  running firmware. Only `--apply` opens a programmer and writes the inactive
  slot. The running slot must already be confirmed. Boot back through RO after
  installation. Do not copy a marked slot out of a factory image.

  Linux needs access to the SPI controller and the RTC driver's
  `/sys/bus/nvmem/devices/cmos_nvram0/nvmem` to renew the trial count.
  The installer checks that every RO page is protected before erasing the
  target. If the Intel hardware sequencer reports the right flash size but
  a different erase size, the installer tries software sequencing. It must
  identify a single flash part covering the entire chip address space and
  support 4 KiB erases with the locked opcode menu.
- **Capsule:** the firmware that reads the ESP must run full CrabEFI (`uefi`
  or `uefi-ui`) with an installer. The replacement payload need not run
  CrabEFI. When building an update in the browser, select capsule delivery
  only if the installed firmware supports it. Put the `.cap` under
  `\EFI\UpdateCapsule\` on the ESP and set bit 2 (`0x4`, file capsule delivery)
  in `OsIndications`. If EFI variables use a deferred RAM buffer, use a warm
  EFI reset. On MinnowMax, Linux `reboot=warm,efi` preserved the request;
  `reboot=efi` lost it on cold reset. Without a deferred buffer CrabEFI looks
  for a newer signed file on a writable ESP without waiting for `OsIndications`.

### Entering recovery once

On Linux with a protected installer and a valid trial record, `fbuild recover`
requests RO for the next reset. It does not reboot or modify flash. Resume
does not consume the request. RO consumes it before entering recovery. If
the record cannot be read back, normal selection continues. Intel firmware
can explicitly continue a boot through up to two chipset setup resets. These
resets do not spend another try or consume a second request. An unexpected
reset starts a new boot.

With RO/A, request recovery before rebooting to deliver a capsule or to run
`fbuild update IMAGE.update.bin --apply` from Linux booted by RO. The only
writable copy is then inactive. Without an install the following reset
returns to normal selection. With RO/A/B, requested recovery preserves the
last intact confirmed slot and targets its peer. It retains the confirmed
release's firmware and security version limits. Recovery is not a way to
reset a failed trial's budget.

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

### Checking coverage

`fbuild checks` enumerates x86-64 boards and hardware variants and compares
compilation units for each supported payload and entry mode across layouts.
`fbuild build-boards --layout-blobs DIR` links and assembles release images,
using `DIR/<board-id>/` for each product with external firmware. It checks the
actual RO, slots and marks in each bootable image. A missing input is not a
capacity limit. A linked filesystem without a flash image is not a boot test.

`femu-test --slots` takes the factory `.deployment.json` files next to their
images. It saves the emulated RTC, requests recovery without damaging the
running slot, then checks that the next reset returns to A. It also damages
individual stages, directories and roots in disposable copies of the flash
and checks which region reaches the payload. These are emulated boots, not evidence that
a physical chip enforces the requested protection.

## Flash layout and RO/RW ABI contract

```text
RO (reset vector, RO bootblock, TrustBlock, slot table, recovery FFS)
RW_A (self-contained FFS image, Root at offset 0)
RW_B (optional; identical format/size to RW_A)
Persistent data (EFI variable store, MRC/APOB cache)
```

- Slot geometry is RO-owned. `RW_A` and `RW_B` take the same signed bytes on
  non-FSP platforms. On Intel FSP platforms, `FSP-M` and `FSP-S` are slot-local
  and rebased in place to each slot's physical flash address at assembly time
  (while `FSP-T`, when present on Skylake-SP, remains fixed in immutable RO
  beside the reset prolog). The dual-target `SLOT_A`/`SLOT_B` RMAP update
  format is wired in the image builder, CrabEFI, and `fbuild update` so one
  `.cap` or `.update.bin` can install into whichever slot is inactive; current
  FSP chipsets (`AlderLakePch`, `Lewisburg`) still report `SpiHost::Unsupported`
  (`factory-only`) until their SPI flash protection and writer drivers are
  implemented, so live field updates on those boards remain gated.
- The first 4 KiB of a slot belong to its `Root` and, in the last 256 bytes,
  to the marks of a slot that has booted well (`crates/ffs/src/mark.rs`). The image
  builder keeps them erased and no digest covers them. In an image of the whole
  flash it marks the slots. Later the running firmware marks its slot. With the
  `uefi` and `uefi-ui` payloads CrabEFI does it, once storage is up and before
  its boot manager starts. Any other payload is loaded and verified, and the slot
  is marked just before it starts.
- Silicon-fixed regions such as the Intel FIT, initial microcode and AMD PSP
  directories stay outside the update. Settings, training data and the Intel
  descriptor and ME regions do not move with the selected slot.
- A signed root with up to two bootstrap descriptors uses revision 2. A chain
  of bootblock, postcar and ramstage uses revision 3. It omits reserved bytes
  so the signed size and signature offset stay the same.
- RO is never updated in the field. A new slot must work with the RO that is there,
  or be refused by it ([which images fit together](#which-images-fit-together)):
  - `PrologConfig` (`crates/core/src/prolog.rs`, magic `b"FSTPROLG"`, v2)
  - `ActiveSlotHandoff` (`crates/stage/src/slot/mod.rs`, magic `b"FSSH"`, v3)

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

- **Selection never writes flash.** The eight-byte trial record uses CMOS
  `0x78..0x7f` on x86. RO allows three tries for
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
- **RO/A**: a slot cannot replace itself. Updates go in from RO, either after
  a [one-shot request](#entering-recovery-once) or when A cannot start.

### Which images fit together

An image's family is the board, and with slots also `HANDOFF_VERSION`
(`crates/ffs/src/slot_state.rs`): what RO and a slot agree on. RO starts only
slots of its own family, the updater installs only those, and CrabEFI knows
them by the GUID of the capsule. Raise `HANDOFF_VERSION` when the handoff, the
place of the slots or `PrologConfig` changes.

Then a board needs an image of the whole flash once. Until then it keeps running
what it has. The updater refuses a capsule of another version. If such a slot was
written in some other way, RO does not enter it, marked or not: it logs `can't
start`, and starts the other slot or itself.

Version 2 dropped the journal and its two sectors. Version 3 moved the handoff
of PSP-loaded images and reserved fixed page tables for mapped slots. Machines
using older layouts need a full flash image once, not a slot update.

## Capsule delivery, lockdown, and TPM rollback

- **Verification**: CrabEFI parses the FMP envelope and calls fstart's backend,
  which verifies the P-384 signature with the same `TrustBlock` key that
  authenticates the slot `Root`. `MonotonicCount`, payload version, and `Root`
  release version must agree.
- **Flash protection:** the driver verifies disjoint immutable and writable
  ranges in chip offsets. Only a writer carrying that hardware proof may
  install updates. A confirmation-only writer cannot grant installation.
  The current Linux ACPI table describes a protected suffix; a different
  split must not advertise this table. The direct-update policy leaves A and
  B writable. On supported Intel controllers the protected range and its lock
  must read back correctly. Closing the firmware writer does not lock the slots
  against Linux. An OS with flash access can erase both slots, change their
  marks or replay a signed image. Marks select a version, not a trust anchor.
  Protecting the variable store is a separate policy.
- **Limits:** a mapping called RO is not hardware protection. AMD `RomProtect`
  alone does not establish that the command engine cannot write RO. AMD and
  unsupported Intel controllers must not advertise protected field installation.
  They can still boot slots and, with a working writer, confirm them.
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
    - The floor never goes down again. With `uefi-basic` a slot is marked before
      CrabEFI starts, so its mark says less.
- **S3 resume:** a wake must not start a pending update or spend a try. Before
  reusing cached stages, the Intel bootblock compares the running region and
  root digest to the retained firmware store. A mismatch forces a cold reset.
