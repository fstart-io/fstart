# Firmware Updates

Design for authenticated, power-fail-safe firmware updates in fstart using
RO/RW slot selection, UEFI Capsule-on-Disk via CrabEFI, and optional TPM 2.0
anti-rollback protection.

## One mechanism for every x86-64 board

Every x86-64 board, Intel, AMD or QEMU, boots and updates RO/A/B the same way.
The user picks `--option layout=plain`, `ro-a` or `ro-a-b`. The build refuses a
layout that does not fit.

```text
RO starts -> slot::ro::resolve: scan the journal, authenticate, debit a trial
          -> enter the slot's copy of the same first stage, or go on in RO
          -> DRAM init (Intel), later stages and payload from that slot's FFS
          -> store what the OS left in RAM -> apply a capsule -> lock -> OS
```

### Shared, one copy each

| What | Where |
|---|---|
| Where state, A, B and RO are | `image_build::x86_flash::compute_slot_layout` |
| Journal, trials, authentication, fallback, repair | `fstart_stage::slot`, entered through `slot::ro::resolve` |
| Entry: copy to RAM and jump, or map in place | `fstart_arch::x86::boot::prolog` |
| Capsule check, slot writer, confirmation, lock point | `fstart_payload::SlotFlash` |

**A chipset supplies** its flash driver, the lock and its read-back, what its
resets keep (`OsReset`), and which entry it uses.

**A board supplies** facts: flash size, regions, addresses, and whether the
updater was measured on it. No board has slot code, a slot binary or a feature.

### Differences the hardware forces

| Difference | Fact |
|---|---|
| Intel maps the slot, AMD copies it | Intel selects before DRAM exists, and cache-as-RAM is too small for the stage. The PSP starts x86 with DRAM up. |
| The Intel body is linked between 4 and 6 GiB | Nothing is mapped there before DRAM init, and cache-as-RAM is within the 2 GiB a relative reference reaches. |
| Intel keeps the slot's page tables in cache-as-RAM | A page walk must not read the flash while the journal is being programmed. |
| Intel leaves the settings store out of the lock, AMD cannot | PR0 to PR4 lock ranges. The SPI100 block refuses opcodes for the whole part. |

### What the resets keep

A capsule request waits in RAM across the OS's reboot, and the lock must be off
before anything can be installed. The shared flow asks the chipset one question
(`OsReset`): is there a reset that keeps the RAM and ends the lock?

| Answer | Chipsets | The boot after it |
|---|---|---|
| Yes | Picasso; Turin with `DramSurvivesWarmReset` and the self-refresh request | applies the capsule |
| No, the reset that keeps the RAM keeps the lock too | Bay Trail, Rome, Milan | stores the variables, does a full reset, then applies the capsule |
| Not measured | every other one | no request from the OS, no updater, no lock |

In the second row the settings store has to be written while the lock holds. On
Intel it is outside the locked ranges. On SP3 only SMM can write it, and only
there is the SMM writer linked.

SP3 has no better reset (measured on 2026-12-27, S8030 and Ethanol-X): CF9 = 6
and 0Eh lose the RAM. `DramSurvivesWarmReset` is not in the APCB or ABL of any
SP3 image we have, and setting it changes nothing while ECC is on.

The full reset is the chipset's too (`SlotFlash::full_reset`): CF9 = 6 hangs the
Ethanol-X, 0Eh works on both SP3 boards.

## What runs today

The reference target is `qemu-q35` with `--payload uefi`. Capsule updates
require `ro-a` or `ro-a-b` at assembly. `plain` builds a single image
without capsule updates. A slot layout that does not fit is an error.
`load-and-jump` and `xip-alias` are different execution contracts.
Keep the deployed entry mode, layout, image family and P-384 key across
releases. Never use an ephemeral key for a machine you intend to update.

For a disposable q35 guest, assemble each release with the same PKCS#8 key:

```text
cargo fbuild assemble -r -b qemu-q35 --payload uefi --option layout=ro-a-b --signing-key key.pem --fw-version 1
cargo fbuild assemble -r -b qemu-q35 --payload uefi --option layout=ro-a-b --signing-key key.pem --fw-version 2
```

Start with the first `.rom`. Copy the second `.cap` to `\EFI\UpdateCapsule\` on
the EFI System Partition, set the file-capsule bit (4) in the `OsIndications`
variable and reboot. The file alone does not start an update. Do not copy the
second `.rom` over pflash. `--fw-version` orders
releases. A versioned build needs the `uefi` or `uefi-ui` payload: no other
payload confirms a trial.

`--security-version` defaults to zero. Raise it only when the older release
must not run again. Once the new release is confirmed, RO no longer falls back
to a slot with a lower security version. If the new slot is damaged later, RO
boots itself for recovery instead, until a capsule installs a working release.

q35 does not enable the TPM rollback floor. Anyone who can write the flash or
boot the older slot can run an older release signed with the same key.

Build the boot assets and point the runner at the Nix output link:

```text
nix build .#boot-assets
cargo fbuild boot-test --assets result qemu-q35
```

The runner stages the capsule in a fresh ESP copy with mtools. Linux requests
delivery through efivarfs, and restarts once more after the trial boot. The
runner reads the journal and compares the flash against its original contents
before discarding it.

- `ro-ab-update` and `ro-ab-update-xip-alias`: install to B, leave A and RO untouched.
- `ro-a-repair`: boot RO with a damaged A, repair A, then confirm it.
- `ro-a-running`: refuse to replace a running A without touching the journal.

On RO/A, only recovery can replace A. The writable slot can
confirm a trial but cannot overwrite itself. Old q35 images with the journal
at offset zero lack the EFI store prefix and cannot use this delivery path.

QEMU's CFI device has no chipset write protection. Closing the firmware
writer does not stop a guest from writing the device. Physical platform
integration, verified flash protection, S3 pinning and browser update
assembly are requirements below, not properties of the q35 tests.

### AMD SP3 boards

`--option layout=ro-a` or `ro-a-b` works for the SP3 boards too. It is tested
on the Tyan S8030. The PSP starts RO's copy of the reset image. RO checks a
slot, decodes the slot's stage in RAM, copies it over itself and enters it.
Without a bootable slot RO goes on as the recovery firmware. All copies are the
same image, linked at the same address.

- The flash may carry one CPU generation. A second one boots from the upper
  half, which has no slots.
- The TPM measures the reset image, which is RO's, and then the signed Root of
  the slot that runs, both into PCR 0.
- Only Rome has an updater and a lock. On Naples and Milan a slot layout only
  chooses between the slots.
- **A plain layout leaves the flash unlocked.** It has no update path from the
  OS, and a lock would stop reflashing from it.
- **A slot layout leaves the flash unlocked too, unless the payload is `uefi` or
  `uefi-ui`.** The OS can then write all of it, RO included.

The rest is about Rome with a slot layout and one of these two payloads.

- **Lock.** The SPI100 controller refuses the write enable opcodes. It ignores
  the address, so this covers the whole part, the settings store too. The
  FCH's ROM protect ranges are not used: the command engine writes through
  them. A CPU-only reset (CF9h = 4) keeps the lock. A full reset (CF9h = 6)
  ends it, and so can SMM.
- **Settings store.** After the lock the SMM handler writes the store, and only
  the store. It does that for the OS too, so the OS can write the variables
  without the UEFI runtime, Secure Boot's keys among them. Every CPU has to be
  in SMM for a write, so the APs wait for the OS halted, not in wait-for-SIPI.
  The handler of a boot without the lock refuses all of this.
  The OS can also make the SPI100 controller refuse reads. The handler ends
  that before each write, and the firmware asks it to after a CPU-only reset.
- **Resets.** A full reset clears the RAM, where the variables that the OS set
  wait. The OS therefore gets the CPU-only reset, through the runtime service
  and the FADT. The boot after it stores the variables and does a full reset.
  Then RO chooses a slot, and the updater can write. Every reboot of the OS
  takes this extra pass, about 7 s on the S8030. The variables are lost if the
  OS is powered off, or resets the board in another way.
- **Flash part.** Capsule updates need a part in 4-byte address mode, so one
  larger than 16 MiB. With 3-byte addresses, as on a 16 MiB part, the lock also
  refuses the firmware's own reads of the settings store: the board still boots,
  but a reboot loses the settings and capsule requests made from the OS (read
  from the code, not tested).

## Goals and Constraints

- **RO/A/B and RO/A** from one codebase: RO/A/B gives automatic fallback to the
  previously confirmed slot; RO/A trades the second RW slot for flash space and
  falls back to RO recovery.
- **Pre-RAM RO -> RW handoff** wherever silicon allows it (primarily x86
  servers, workstations, and laptops) so raminit/memory init is updatable in
  the field. Constrained SoCs where pre-RAM selection is infeasible (e.g.
  Allwinner) explicitly declare a post-RAM boundary instead.
- **Identical RW_A and RW_B images**: each RW slot is a self-contained FFS
  image with its `Root` at byte 0 of the slot and all offsets relative to the
  slot base, so one signed update capsule flashes into either slot.
- **UEFI Capsule-on-Disk (CoD) first, CrabEFI only** (no EDK2).
- **No SMM required initially**, with hardware SPI write-protection locking
  before any third-party EFI code executes. The flash formats, RO selector, and
  slot-state journal are designed so an optional SMM writer/variable service
  can be added later without breaking the on-flash ABI.
- **Optional TPM 2.0 rollback protection**, enforcing a monotonic security
  floor in RO without ever bricking a failed trial boot.

## Flash Layout

```text
+-------------------------------------------------------------------+
| RO (hardware write-protected)                                     |
|   Reset vector / silicon headers (FIT, initial ucode, PSP, ...)   |
|   RO bootblock + TrustBlock (.rodata.fstart_trust) + slot table   |
|   RO recovery FFS (optional minimal or full CrabEFI recovery)     |
+-------------------------------------------------------------------+
| SLOT_STATE_0 (4 KiB, erase-aligned)                               |
| SLOT_STATE_1 (4 KiB, erase-aligned)                               |
+-------------------------------------------------------------------+
| RW_A (self-contained FFS image, Root at slot offset 0)            |
+-------------------------------------------------------------------+
| RW_B (optional; identical format/size to RW_A)                    |
+-------------------------------------------------------------------+
| Persistent data (outside slots)                                   |
|   EFI variable store (CrabEFI varstore)                           |
|   Memory training cache (MRC / APOB)                              |
+-------------------------------------------------------------------+
```

- **Slot geometry is RO-owned**: slot offsets, sizes, and permitted CAR/RAM
  load windows live in RO's board layout, never in the capsule or RW image.
- **RO/A vs RO/A/B**: the RO slot table simply has 1 or 2 `(offset, size)`
  entries. Note that RO/A only avoids bricking on a power-cut mid-flash if RO
  contains a self-contained recovery path (DRAM init + CrabEFI + storage/USB
  drivers) capable of re-flashing `RW_A` without reading any bytes from `RW_A`.
- **Silicon-fixed regions stay outside RW slots**:
  - *Intel*: reset vector, FIT pointer/table, reset-time microcode, and ME/TXE
    regions remain in RO/IFWI. RW may carry newer microcode loaded early by the
    RW pre-RAM stage.
  - *AMD*: PSP directories and early PSP blobs stay in RO for phase 1; x86
    fstart stages live in `RW_A`/`RW_B`.

## RW FFS Image Format and Handoff

fstart already has the core primitives in `crates/core/src/ffs` and
`crates/ffs`:

- `TrustBlock` (`crates/core/src/ffs/trust.rs`) in RO replaces coreboot's GBB:
  it holds `image_family`, `minimum_security_version`, and up to 4 ECDSA P-384
  `VerificationKey`s.
- `Root` (`crates/ffs/src/root.rs`, 544 bytes, `FSTARTBR`) replaces coreboot's
  `VBLOCK` + CBFS metadata hash: it is ECDSA P-384-signed and pins
  `security_version`, `image_family`, `key_id`, `BootstrapDescriptor`s, and
  `DirectoryRef` (SHA-256 of the `FSMZ` directory).

The slot flow is shared. A platform supplies:

- its flash as a `FlashRegion`, and a mapped view of it for RO;
- a `StageContract`: where the mainstage goes, and whether the platform maps
  or copies the stored bytes or the verified loader decodes them. RO selects
  with it and the updater admits with it;
- a lock that ends firmware writes before external code runs. It runs on every
  boot of a slot layout, also when RO allows no update. If the OS's reset keeps
  the lock, the platform says so and gives the full reset that ends it;
- the jump into the stage RO selected.

Selection, authentication, the journal, trials and fallback are in
`fstart_stage::slot`, and the update writer is `fstart_payload::SlotFlash`.
A platform must not have its own copy of either. `slot::ro::resolve` is the
whole choice between RO and a slot. The arch crate enters the slot with
`load_and_jump` (copy to RAM) or `map_and_jump` (in place). AMD SoCs use
`fstart_platform_amd::slots` for all of it.

The current q35 implementation selects a bounded slot-relative view and
passes `ActiveSlotHandoff` to the verified stage. The prolog either loads the
stage at its linked address or maps a fixed virtual execution window onto the
chosen slot. The two slots have the same size and take the same signed bytes.
The signed `fw_version` used by ESRT is distinct from `security_version`.

## Contract between RO and a slot

RO is written once at manufacturing and is never updated in the field, while RW
slots ship from newer builds. A newer slot build must accept every version of
the RO-produced blocks that a fielded RO image can carry.

| Block | Location | Magic / version | Written by | Read by |
|---|---|---|---|---|
| `PrologConfig` | `crates/core/src/prolog.rs` | `b"FSTPROLG"`, `PROLOG_CONFIG_VERSION` (`1`) | Image assembly into RO `.prolog.config` | RO prolog assembly, RO body, and every RW slot body |
| `ActiveSlotHandoff` | `crates/stage/src/slot/mod.rs` | `b"FSSH"`, `HANDOFF_VERSION` (`1`) | RO selector into reserved handoff RAM | Selected RW slot body and downstream stages |

Breaking either layout in place bricks field updates from older RO builds. To
evolve either block, consume zeroed reserved bytes in a backward-compatible way
or increment the version constant while keeping decoders for every fielded
version in the slot reader.

## Slot-State Journal (`SLOT_STATE_0` / `SLOT_STATE_1`)

RO is the sole boot selector and needs durable, power-fail-safe metadata that
does not live in the EFI variable store (because a broken raminit never reaches
CrabEFI, and without SMM the varstore may be exposed differently).

### Storage Model: Append-Only 128-Byte Records, CrabEFI-Managed Rollover

Reserve **two 4 KiB erase-aligned NOR flash sectors** (`SLOT_STATE_0` and
`SLOT_STATE_1`). Each sector holds 32 fixed **128-byte records**.

- **Why 128-byte append-only records instead of 1-byte `1 -> 0` bit burns?**
  Standard SPI NOR (Winbond/Macronix/GigaDevice) allows re-programming
  individual bytes in a page, but ECC-protected NOR flashes (e.g. Infineon
  Semper with 16-byte ECC lines) forbid programming the same line twice.
  Appending a fresh 128-byte record whose body + CRC32C occupy `0x00..0x70`
  and whose commit byte (`0x5A`) lives on its own dedicated 16-byte trailing
  commit line (`0x70..0x80`) works on every NOR part and keeps every metadata
  byte under CRC32C.
- **Why RO pre-RAM stays tiny (no erase code in RO, 128-byte stack):**
  When CrabEFI writes a `Trial(N)` record during capsule install, CrabEFI
  (running in full DRAM with the full SPI driver) checks whether the active
  sector has at least `N + 2 + 2` free 128-byte records remaining (the
  `Trial` record, `N` debits, the exhaustion record, and two cells of
  headroom, `TORN_CELL_HEADROOM`, because a torn append leaves a cell that is
  never reused). If not, **CrabEFI** erases the inactive sector and writes
  there. `Syncing`, `FloorPending` and repaired records likewise keep room
  for RO's finalizing `Stable` plus the headroom. RO pre-RAM stream-scans one
  128-byte record at a time (128 bytes of stack) and only ever programs the
  next erased slot—never erasing.

### Record Layout (128 Bytes, Little-Endian, Format Version 2)

| Offset | Size | Field | Description |
|---:|---:|---|---|
| `0x00` | 4 | `magic` | `b"FSSL"` |
| `0x04` | 1 | `version` | Format version (`2`) |
| `0x05` | 1 | `phase` | `Stable = 1`, `Installing = 2`, `Trial = 3`, `FloorPending = 4`, `Recovery = 5`, `Syncing = 6` |
| `0x06` | 1 | `active_slot` | `SlotA = 0`, `SlotB = 1`, `Recovery = 0xff` |
| `0x07` | 1 | `fallback_slot` | `SlotA = 0`, `SlotB = 1`, `Recovery = 0xff` |
| `0x08` | 1 | `tries_left` | Remaining trial attempts (e.g. starts at `3`) |
| `0x09` | 1 | `flags` | Bit 0: `confirmed`, Bit 1: `sync_done`, Bit 2: `tpm_enrolled` (sticky: every transition carries it) |
| `0x0a` | 2 | `reserved` | Zero |
| `0x0c` | 4 | `fw_version` | Active/candidate ESRT `u32` release version |
| `0x10` | 8 | `seq` | Strictly monotonic sequence number |
| `0x18` | 8 | `sec_version` | Active/candidate `security_version` |
| `0x20` | 4 | `last_attempt_ver` | ESRT `LastAttemptVersion` |
| `0x24` | 4 | `last_attempt_status` | ESRT `LastAttemptStatus` (standard UEFI values) |
| `0x28` | 32 | `root_digest` | Full SHA-256 of active/candidate `Root` (binds active slot to image; fallback admission is signature + floor checked) |
| `0x48` | 36 | `reserved_body` | Zero |
| `0x6c` | 4 | `crc32c` | CRC32C over bytes `0x00..0x6c` |
| `0x70` | 15 | `commit_pad` | `0xff` (dedicated 16-byte commit line) |
| `0x7f` | 1 | `commit` | Programmed last (`0x5a`) after bytes `0x00..0x70` are written and verified |

### Read, Write, and Power-Loss Rules

- **Read (in RO):** scan all 32 slots of **both** sectors (never stop at the
  first hole). Accept records with valid `magic`, `version`, `commit == 0x5a`,
  and `crc32c`. Select the record with the highest `seq`. RO scans once per
  boot: the TPM policy, floor finalization and slot selection all decide on
  that one view, which RO's own appends update in memory.
- **No usable journal:** a blank journal on an unprovisioned board is factory
  bring-up: boot `RW_A`, else `RW_B`. A blank journal on a provisioned board,
  a corrupt one, or two conflicting records boot only when the choice is
  unambiguous, and the handoff then asks RW to rebuild the journal
  (`journal_rebuild`): both slots verify with the same `Root` (the peer
  becomes the fallback), or exactly one slot verifies (no RW fallback). When
  two *different* images verify, RO falls back to booting itself as recovery:
  one of them may be a trial candidate that already failed, or an image the
  journal had retired, and without the journal RO cannot tell which one was
  confirmed.
- **Append:** program bytes `0x00..0x70` into the next fully erased (`0xff`)
  128-byte slot, read back, then program the dedicated commit line (`0x70..0x80`,
  with `commit = 0x5a` at `0x7f`) and verify. A power cut
  at any point leaves an invalid record that is ignored on reboot, preserving
  `seq - 1`.
- **Sector rollover (CrabEFI only):** never erase the sector containing the
  highest valid `seq`. Erase the *other* sector, verify erased, append
  `seq + 1` with `commit = 0x5a` there, and verify. Only after the new sector
  holds a valid `seq + 1` may the old sector be reclaimed on a future rollover.
- **Wear:** normal stable boots write **zero bytes**. Writes occur only on
  capsule install, trial debit, confirmation, fallback, the one-time TPM
  enrollment record, and repairs.
- **Repairs (RW):** at the health point (and before an install) RW repairs a
  record RO can no longer move forward, after establishing from RO's
  authenticated handoff that the repair is what RO would have written: a
  `Trial` whose budget is spent (`tries_left == 0`, or no erased cell left
  for another debit) while RO booted its authenticated fallback becomes the
  exhaustion record (`Stable` on the fallback, attempt `UNSUCCESSFUL`); a
  `FloorPending` for the running slot becomes `Stable` once the TPM floor RO
  read is at or above the pending version. Repairs may roll the journal over;
  they never touch the TPM floor and never make an exhausted candidate active
  again. A live trial is left alone and installs stay refused until it ends.

## Boot Flow

### Cold Boot (RO Pre-RAM Selector)

1. Hardware RO write-protect is already in effect; RO locks any software RO
   protection registers early.
2. Read the latest valid record from `SLOT_STATE_{0,1}`.
3. If TPM rollback protection is enabled (`TpmFloorPolicy::Optional` or `Required`):
   - Read the platform NV rollback index (default `0x0146_5301`, `"FS"` + `01`
     in the TCG platform-defined range, avoiding `0x0140_0001` which collides
     with legacy Intel TXT PO LCP and cloud vTPM platform indices).
   - If the index is undefined and the board permits provisioning on an
     un-enrolled journal (`!flags.tpm_enrolled`, not in
     `FloorPending`/`Syncing`/`Recovery`), define and initialize it to the
     minimum `security_version` across all authenticated bootable slots
     (clamped `>= trust.minimum_security_version`) so late TPM enrollment never
     orphans a valid fallback slot.
   - If the journal is in `FloorPending`, re-authenticate the confirmed slot's
     `Root` (and in A/B, confirm both slots meet the new floor), advance the
     TPM NV index to `confirmed.sec_version`, read back, and append `Stable`.
   - Record the enrollment in the journal once (`flags.tpm_enrolled`).
   - Issue `TPM2_NV_WriteLock` (reset-scoped) and verify lock succeeded before
     running any RW code.
   - Without a TPM, RO halts (instead of treating the floor as the RO
     minimum) when the board requires one, when the journal has a floor
     advance pending (`FloorPending`, `Syncing`), or when the journal records
     an enrolled TPM. The journal is not authenticated, so this guards
     against a TPM that stops answering (a fault), not against a physical
     attacker who can rewrite `SLOT_STATE`.
4. Compute `effective_floor = max(trust.minimum_security_version, tpm_nv_floor)`.
5. Select slot:
   - **`Stable`**: verify `active_slot`. If verification fails, fall back to
     `fallback_slot`, then RO recovery.
   - **`FloorPending`**: verify `active_slot`. If it fails (its `Root`, or its
     stage at load), boot `fallback_slot` only if it holds the same image (the
     sync left it so) and record `Syncing` from it, so the floor advance stays
     pending and RW copies the healthy slot over the broken one.
   - **`Trial`**:
     - If `tries_left > 0`: **append `tries_left - 1` to `SLOT_STATE` before
       jumping to RW** (if the debit write fails, do not jump). Arm platform
       watchdog (sized to allow first-boot server DRAM retraining). Verify
       `active_slot`; on verification failure, fall back immediately.
     - If `tries_left == 0`: trial exhausted. Append fallback to `fallback_slot`
       with ESRT `LastAttemptStatus = UNSUCCESSFUL` (or `Recovery` in RO/A) and
       boot the fallback.
   - **`Installing` / `Recovery`**: boot RO recovery (RO/A) or `fallback_slot`
     (RO/A/B, since the previous slot is untouched).
6. Authenticate the selected slot's 544-byte `Root` against `TrustBlock` and
   `effective_floor`, stream-verify the pre-RAM `BootstrapDescriptor` into the
   fixed CAR/SRAM load address (never loading the full directory or whole slot
   into CAR), and hand off slot bounds + authenticated `Root` digest to RW.
7. When no RW slot is bootable, RO continues in its own copy with
   `ActiveSlotHandoff.active_slot = Slot::Recovery` instead of halting. This
   covers an invalid slot layout, an unreadable `SLOT_STATE` journal, a failed
   journal write for a trial debit or fallback switch, and verification or
   stage-load failures on the active and fallback slots. A failed debit or
   fallback write never boots the trial or unpersisted fallback slot. When a
   TPM answers, RO starts it, runs self-test, reads any existing rollback
   floor, and write-locks the NV index before continuing in RO. An RO boot
   writes nothing to the journal, never advances the TPM floor, and never
   confirms a trial. Only a TPM policy decision or command fault, or
   `RoBelowFloorPolicy::Halt` when RO is below `effective_floor`, halts the
   boot. `RoBelowFloorPolicy::Boot` is the default.

### S3 Resume

S3 is a continuation, not a new boot:
- RO must select the **exact same slot** as the cold boot (pinned via an
  RTC-well CMOS byte + verified against the expected `Root` digest).
- Never install capsules, decrement trial counters, confirm a trial, or advance
  the TPM floor on S3 resume.
- Re-verify the RW pre-RAM stage from flash, re-apply SPI flash locks and TPM
  platform/NV locks before jumping to the OS waking vector.
- If the pinned slot identity or resume context cannot be validated, discard S3
  and perform a cold reset.

## UEFI Capsule-on-Disk in CrabEFI (No SMM Initially)

CrabEFI handles CoD scanning, FMP parsing, ESRT and result variables.
`crates/boot/src/crabefi/capsule.rs` implements the platform backend.

1. **OS staging (`fwupd` / LVFS):**
   - fstart/CrabEFI publishes one stable board/product **ESRT system-firmware
     class GUID** (not per-slot) and advertises
     `EFI_OS_INDICATIONS_FILE_CAPSULE_DELIVERY_SUPPORTED` in
     `OsIndicationsSupported`.
   - `fwupd` matches the ESRT GUID, writes the `.cap` file to
     `\EFI\UpdateCapsule\` on the ESP, sets the file-capsule bit in
     `OsIndications`, and triggers a warm reboot.
    - **Deferred variable buffer:** q35 reserves RAM for the variable journal
      independently of capsule delivery. `CapsuleDelivery::DiskOnly` keeps
      `SetVariable` available but does not require RAM capsule staging.
2. **Pre-driver capsule application in CrabEFI:**
   - CrabEFI starts with **built-in drivers only** (no option ROMs, no external
     EFI drivers, no shell, no bootloader).
   - It replays the deferred variable buffer, sees `OsIndications`, and scans
     the boot ESP for `\EFI\UpdateCapsule\`.
    - **One trust policy, two signed objects.** CrabEFI parses the FMP envelope
      and calls `verify_vendor_capsule_auth`. The fstart backend verifies the
      P-384 signature over the FMP payload and little-endian `MonotonicCount`
      with the key that authenticates the slot Root. The count, payload version
      and Root release version must agree. The slot must match the target size
      and family and meet the effective security floor. CrabEFI refuses a release
      older than the running one.
      No per-board capsule certificate or key in the capsule is trusted.
   - **Install target:** `CapsuleBackend` exposes one logical `"RW_SLOT"`
     target resolved from RO's handoff (never a capsule-chosen flash address)
     and returns `platform_owns_trial() == true` so CrabEFI skips its own
     EFI-variable trial state machine in favor of RO's journal.
     - *RO/A/B*: append `Installing` to `SLOT_STATE` (rolling over sector if
       fewer than `tries + 5` cells remain: the `Installing` record plus the trial reservation), erase & program the inactive slot,
       read back and verify, append `Trial(tries = 3)`, clear `OsIndications`,
       and cold-reset.
     - *RO/A*: do not erase `RW_A` while running from `RW_A`; updates apply
       only from RO recovery (`running_slot == Recovery`), which verifies full
       readback and appends `Trial` directly.
3. **Hardware SPI lockdown (normal boots and post-failure):**
   - Before CrabEFI dispatches **any** third-party EFI image, option ROM, or
     boot manager (not at `ExitBootServices`), fstart locks SPI flash in
     hardware (`PR0..PR4` + `FLOCKDN` on Intel, the SPI100 opcode block on
     AMD) covering RO, `SLOT_STATE_{0,1}`, `RW_A`, and `RW_B`, and checks it.
   - **No-SMM variable store trade-off:** without SMM, if the EFI variable
     store remains unlocked at runtime, the OS can write directly to it over
     SPI (including Secure Boot keys). Locking the variable store too and
     relying exclusively on the RAM deferred buffer protects Secure Boot keys
     at the cost of losing runtime EFI variable writes across a full power-off
     (warm reboot for `fwupd` still works). Boards must explicitly choose this
     policy.

### Future SMM Path

Because RO owns the slot table, `SLOT_STATE_{0,1}`, and TPM floor, and CrabEFI
talks to flash through `CapsuleBackend`, adding SMM later is an additive
change:
- An fstart SMM handler (`crates/smm`) can own SPI writes for the EFI variable
  store (solving power-off variable persistence + Secure Boot key protection
  simultaneously) and optionally mediate capsule flashing.
- Neither the RW FFS image format, `SLOT_STATE` journal, RO boot selector, nor
  TPM anti-rollback logic needs to change.

## Boot Confirmation and Anti-Rollback Policy

### Confirmation ("Mark Slot Good")

- **Default (firmware confirmation):** when a `Trial` boot reaches CrabEFI's
  lockdown point—meaning RW raminit, postcar, ramstage, CrabEFI, and boot
  target discovery all succeeded—CrabEFI marks the slot confirmed in
  `SLOT_STATE` (and disables CrabEFI's redundant EFI-variable retry counter so
  RO's journal is the sole authority).
- **Optional (OS confirmation):** for managed systems, policy can defer
  confirmation until userspace signals health (e.g. via `CrabEFIFirmwareConfirm`
  in the deferred variable buffer from a small systemd/fwupd health service),
  consumed on the next boot before trial exhaustion is checked.

### Optional TPM 2.0 Rollback Floor (Sync-Before-Bump)

- **TPM NV index:** an 8-byte platform-hierarchy NV index created with
  `TPMA_NV_WRITESTCLEAR` (requiring `NV_DefineSpace`, `NV_Read`, `NV_Write`,
  and `NV_WriteLock` in `crates/driver-tpm`).
- **Normal updates (`confirmed.sec_version == effective_floor`):**
  - Confirm `active_slot` as `Stable`. Do **not** touch the inactive slot or
    TPM NV. This preserves the previous working release in the other slot as an
    A/B fallback with zero extra flash wear.
- **Security updates (`confirmed.sec_version > effective_floor`):**
  - *RO/A/B*: once the new slot is confirmed `Good`, CrabEFI copies the
    confirmed slot into the inactive slot (a raw byte copy since A and B are
    identical), verifies the copy against the authenticated `Root`, and appends
    `FloorPending` to `SLOT_STATE`. On the next cold boot, RO verifies the
    confirmed slot and advances the TPM NV index to `confirmed.sec_version`
    before locking it. This ensures a CVE fix actually closes rollback
    immediately after confirmation without leaving the other slot unbootable.
  - *RO/A*: once `RW_A` is confirmed `Good`, append `FloorPending`; on the next
    cold boot RO advances the TPM NV index. RO recovery boots below the floor by
    default (`RoBelowFloorPolicy::Boot`), or halts if board policy selects
    `RoBelowFloorPolicy::Halt`; either way it refuses to install capsules below
    the floor.
