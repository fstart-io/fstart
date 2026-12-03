# Firmware Updates

Design for authenticated, power-fail-safe firmware updates in fstart using
RO/RW slot selection, UEFI Capsule-on-Disk via CrabEFI, and optional TPM 2.0
anti-rollback protection.

## Goals and Constraints

- **RO/A/B and RO/A** from one codebase: RO/A/B gives automatic fallback to the
  previously confirmed slot; RO/A trades the second RW slot for flash space and
  falls back to RO recovery.
- **Pre-RAM RO -> RW handoff** on x86 servers, workstations, and laptops so
  raminit/memory init is updatable in the field. SRAM-constrained SoCs where
  pre-RAM selection is infeasible are explicitly out of scope.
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

## Status

This document describes the whole design; not all of it exists yet.

**Implemented**

- The `SLOT_STATE` journal (`crates/ffs/src/slot_state.rs`): record format,
  RO appends, RW rollover, trial reservation with torn-cell headroom, RW
  repairs of stranded records and journal rebuild, TPM enrollment flag.
  Power-cut injection tests run a whole update lifecycle with the flash
  failing at every program and erase (`crates/stage/src/slot/ro_tests.rs`).
- One RO flow for every platform (`fstart_stage::slot::ro`): TPM floor read,
  factory provisioning, `FloorPending` finalization and NV lock, slot
  selection, stage loading and the journal-designated load-failure fallback.
  Platforms keep the flash transport, console, caching and hardware locks.
- TPM 2.0 NV rollback floor commands (`crates/driver-tpm/src/tpm20.rs`).
- CrabEFI Capsule-on-Disk backend (`crates/boot/src/crabefi/capsule.rs`) and
  the two lock hooks every A/B platform passes to CrabEFI: `post_capsule_lock`
  (trial confirmation, sync-before-bump, A/B region locked) right after
  capsule processing and `pre_boot_lock` before third-party code.
- FMP capsule and PKCS#7 signing (RustCrypto `rsa`, `cms`, `x509-cert`),
  bundle update assembly, `fbuild compose-bundle` and the WebUI.
- Boards: `qemu-q35 --option ab=true` (QEMU E2E tests: update, floor advance, downgrade and
  tampered-capsule rejection, trial exhaustion, no-TPM halt, rejected capsule
  then normal boot ends locked); Tyan S8030 (SP3, Rome lower 16 MiB half
  only, verified on hardware); Gigabyte MJ11-EC1 (SP4r2 Zeppelin, verified on
  hardware: cold boot, warm reboot SPI latch clear, live Linux FCH SPI
  lockdown check, and broken-trial automatic rollback); Tyan S8040 (SP6 Siena,
  build- and plan-verified only).

**Planned, not implemented** (described below as design)

- The trial watchdog: a trial that hangs instead of resetting stays hung
  until a manual reset, which then debits the next attempt.
- S3 resume slot pinning: A/B builds do not support S3.
- RO recovery: there is no recovery image. Wherever this document says RO
  boots "RO recovery", RO halts, logging the reason
  (`fstart_stage::slot::RecoveryReason`).
- OS-side confirmation (`CrabEFIFirmwareConfirm`): firmware confirms a trial
  at CrabEFI's post-capsule point.
- The deferred variable buffer (runtime `SetVariable(OsIndications)` without
  SMM) and an SMM variable store.
- RO write-protecting itself and the PSP region beyond the FCH ranges listed
  below; SP3 upper-half (Milan) A/B.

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
- **Early SPI and cache speedups before verification (real hardware):** on
  physical x86 platforms, RO enables fast SPI reads (e.g. Intel SPI
  prefetch/caching and AMD FCH SPI100) and maps the SPI flash MMIO window with
  Write-Protected (WP) MTRRs *before* running Ed25519 / SHA-256 verification on
  `RW_A`/`RW_B`. This keeps cold-boot verification well under a second
  instead of seconds at uncached SPI speeds (Tyan S8030: 718 ms measured for
  `Root` authentication, stage hashing and decompression of the active slot).
- **Silicon-fixed regions stay outside RW slots**:
  - *Intel*: reset vector, FIT pointer/table, reset-time microcode, and ME/TXE
    regions remain in RO/IFWI. RW may carry newer microcode loaded early by the
    RW pre-RAM stage.
  - *AMD*: EFS and the vendor PSP/BIOS directory structure stay outside x86 RW
    slots, with optional alignment to AMD PSP ISH A/B recovery directories
    (PSP directory entry types `0x48` / `0x4A` for L2A/L2B and BIOS directory
    `0x49`) when PSP A/B firmware updates are also enabled; x86 fstart stages
    live in `RW_A`/`RW_B` and load directly into fixed DRAM trained by PSP.

## RW FFS Image Format and Handoff

fstart already has the core primitives in `crates/core/src/ffs` and
`crates/ffs`:

- `TrustBlock` (`crates/core/src/ffs/trust.rs`) in RO replaces coreboot's GBB:
  it holds `image_family`, `minimum_security_version`, and up to 4 Ed25519
  `VerificationKey`s.
- `Root` (`crates/ffs/src/root.rs`, 512 bytes, `FSTARTBR`) replaces coreboot's
  `VBLOCK` + CBFS metadata hash: it is Ed25519-signed and pins
  `security_version`, `image_family`, `key_id`, `BootstrapDescriptor`s, and
  `DirectoryRef` (SHA-256 of the `FSMZ` directory).

Small extensions needed for RW slots:

1. **Slot-relative media view**: `crates/stage/src/root.rs` currently rejects
   `anchor.image_offset() != 0`. Wrap the selected slot in a bounded
   slot-relative `BootMedia` slice (offset 0 = start of chosen slot) and carry
   the selected slot ID, slot bounds, and authenticated `Root` SHA-256 through
   stage handoff (`install_locator` + store/handoff record).
2. **Pre-RAM RW bootstrap role**: add a `Romstage` (pre-RAM) role to
   `BootstrapRole` in `crates/ffs/src/root.rs` (currently only `Postcar` and
   `Mainstage`).
3. **Fixed execution address for identical A/B images**: an absolute-linked XIP
   pre-RAM stage cannot run from two different flash offsets.
   - **Intel XIP (`platform-intel`)**: Silvermont NEM forbids executing code
     from CAR (`#UD`), so RO instead builds 24 KiB of CAR-resident page tables
     (`XipAliasTables`) at RO entry (activating a not-present guard page below
     writable CAR stack and keeping journal writes off flash page walks), maps
     a fixed 2 MiB-aligned virtual window strictly above 4 GiB (`0x1_0000_0000`)
     read-only to the selected slot's 4 KiB-aligned, `0xcc`-padded uncompressed
     `romstage`, writes `ActiveSlotHandoff` + `IntelTail` to the reserved CAR
     handoff page, latches `CR0.WP`, and enters `_start_romstage` with the
     handoff address in `%rdi`. `romstage` trains DRAM, persists the handoff in
     `fstart_store` (`Tag::SLOT_HANDOFF`), and stashes RO's identity `CR3` so
     `postcar` restores ROM page tables and clears `CR0.WP` before CAR teardown
     (updatable microcode from the active RW slot is applied to all CPUs in
     `ramstage` MP init, since Silvermont NEM forbids microcode loads while CAR
     is active).
   - **AMD Zen PSP (`platform-amd`) / QEMU**: DRAM is already trained before
     x86 RO runs, so the verified RW mainstage loads directly to fixed DRAM.
4. **ESRT release version**: store a `u32` firmware release version (for UEFI
   ESRT/FMP) in `RootWire`'s 20 reserved bytes inside the signed area, keeping
   it distinct from `security_version: u64`.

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
  two *different* images verify RO halts: one of them may be a trial
  candidate that already failed, or an image the journal had retired, and
  without the journal RO cannot tell which one was confirmed.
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
6. Authenticate the selected slot's 512-byte `Root` against `TrustBlock` and
   `effective_floor`, stream-verify the pre-RAM `BootstrapDescriptor` into the
   fixed CAR/SRAM load address (never loading the full directory or whole slot
   into CAR), and hand off slot bounds + authenticated `Root` digest to RW.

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

The pinned CrabEFI (`crabefi-core`) already implements CoD scanning, FMP
parsing, PKCS#7 verification, ESRT, and `platform::CapsuleBackend` under
`efi/capsule/{disk,auth,fmp,apply,trial,result}.rs`. fstart integrates with it
rather than reimplementing FMP/FAT parsing:

1. **OS staging (`fwupd` / LVFS):**
   - fstart/CrabEFI publishes one stable board/product **ESRT system-firmware
     class GUID** (not per-slot) and advertises
     `EFI_OS_INDICATIONS_FILE_CAPSULE_DELIVERY_SUPPORTED` in
     `OsIndicationsSupported`.
   - `fwupd` matches the ESRT GUID, writes the `.cap` file to
     `\EFI\UpdateCapsule\` on the ESP, sets the file-capsule bit in
     `OsIndications`, and triggers a warm reboot.
   - **Deferred variable buffer:** enable CrabEFI's warm-reset-retained
     deferred buffer in `crates/boot/src/crabefi/runtime.rs` (currently
     `DeferredBufferConfig::disabled()`) so runtime `SetVariable(OsIndications)`
     survives warm reboot without SMM.
2. **Pre-driver capsule application in CrabEFI:**
   - CrabEFI starts with **built-in drivers only** (no option ROMs, no external
     EFI drivers, no shell, no bootloader).
   - It replays the deferred variable buffer, sees `OsIndications`, and scans
     the boot ESP for `\EFI\UpdateCapsule\`.
   - **Dual verification (kept for compatibility with stock CrabEFI):**
     1. CrabEFI validates the FMP header + **PKCS#7 signature** against the
        trusted update certificate embedded in the RO-authenticated RW image
        (rejecting embedded drivers). Keeping the capsule trust certificate in
        RW rather than RO allows rotating the capsule-signing CA by shipping an
        RW update with a higher `security_version`.
     2. fstart's `CapsuleBackend` validates the inner RW FFS **`Root` (Ed25519)**
        against RO's `TrustBlock`, `image_family`, `effective_floor`, and slot
        size *before* erasing anything; RO's `TrustBlock` remains the execution
        root of trust.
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
     hardware (`PR0..PR4` + `FLOCKDN` on Intel, `RomProtect` on AMD) covering
     RO, `SLOT_STATE_{0,1}`, `RW_A`, and `RW_B`, and reads back the lock bits.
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
    cold boot RO advances the TPM NV index. RO recovery itself is exempt from
    the RW floor (but refuses to install capsules below the floor).

## Bundle, CLI, and WebUI Update Assembly

Update-capable boards declare an explicit `FirmwareUpdateContract` on
`BuildPlan.update` (`crates/image-build/src/build_plan.rs`), carrying the
board's ESRT `firmware_guid`, RW `slot_size`, `ab` mode, default
`lowest_supported_version`, logical `rmap_region` (typically `"RW_SLOT"`),
and `capsule_trust_provisioned` (whether the built RW stage links at least one
capsule PKCS#7 trust certificate; RO never verifies capsules and carries none). `BuildPlan::order()` validates that the
contract agrees with the RW FFS step and any `X86AbFlash` step.

`Bundle::assemble()` (`crates/image-build/src/bundle.rs`) supports two modes:

- **`AssemblyMode::Full`**: assembles the complete flash image (including RO
  and any vendor donor) and, when `plan.update` is present, also emits the
  `0xff`-padded RW slot image (`{board}-rw-slot.bin`) plus an authenticated
  UEFI 2.10 FMP capsule (`{board}.cap`) whenever capsule signing credentials
  are supplied.
- **`AssemblyMode::UpdateOnly`**: executes only the RW FFS step
  (`execute_ffs_only`) to emit `{board}-rw-slot.bin` (and `{board}.cap` if a
  signing key + certificate are supplied). On boards whose RW FFS step does not
  consume donated vendor blobs (`Manifest::update_requires_donor() == false`),
  `UpdateOnly` requires **no vendor donor ROM**, making field updates and CI
  RW-slot iteration completely donor-free.

### Two Independent Trust Checks

An installed board verifies two distinct signatures before a capsule update
boots:

1. **Outer PKCS#7 capsule signature (RSA-SHA256)**: verified by CrabEFI against
   the capsule trust certificates linked into the running RW stage (not RO)
   before touching flash. Because they live in RW, a capsule can replace them
   with the next RW image; the inner `Root` check against RO below is what an
   update cannot change.
   Unsigned `.cap` files are intentionally never emitted; without `--capsule-key`
   and `--capsule-cert`, `Bundle::assemble()` emits `{board}-rw-slot.bin` only.
   Note that default CI bundles for `qemu-q35 --option ab=true` leave `dev-keys` disabled
   (`capsule_trust_provisioned: false`) so public development keys are never
   baked into release images by accident; for local QEMU capsule testing, build
   with `--option dev-keys=true`.
2. **Inner RW `Root` signature (Ed25519)**: verified both during CrabEFI's
   capsule preflight and on every cold boot by RO against RO's `TrustBlock`.
   Because a throwaway Ed25519 key can never match an installed board's RO
   `TrustBlock`, `Bundle::assemble()` **requires** an explicit `--signing-key`
   whenever `AssemblyMode::UpdateOnly` or `capsule_signing` is used.

### CLI (`fbuild compose-bundle`)

```bash
cargo fbuild compose-bundle \
  --bundle /path/to/board-bundle.zip \
  --update-only \
  --signing-key /path/to/board-ed25519.key.pem \
  --fw-version 5 \
  --security-version 2 \
  --capsule-key /path/to/capsule.key.pem \
  --capsule-cert /path/to/capsule.crt.pem \
  --monotonic-count 1 \
  --out /path/to/out
```

`fbuild compose-bundle` records the assembly mode, ESRT GUID, `fw_version`,
`security_version`, `ed25519_public_key`, `ephemeral_signing_key`,
`capsule_trust_provisioned`, `monotonic_count`, `lowest_supported_version`,
and SHA-256 digests of emitted outputs in `assembly-report.json`. Reusing
`--out` across runs automatically removes stale firmware outputs recorded in a
previous `assembly-report.json`.

### Browser WebUI (`tools/image-web`)

The browser assembler exposes the same `Bundle::assemble()` path over WASM:

- Catalog entries advertise update capability (`update: true`, `update_ab` in
  `catalog.json`) with an `"A/B updates"` (or `"Updates"` for RO/A) badge on
  the board card.
- Update-capable bundles show a **Firmware update & UEFI capsule** panel with
  **Full ROM** vs **Update only** mode selection, plus a notice whenever the
  bundle's RW stage has no capsule trust certificate provisioned
  (`capsule_trust_provisioned: false`).
- When **Update only** is selected, Intel flash-region inputs, firmware
  settings, and Secure Boot key inputs are hidden; the vendor donor dropzone is
  also hidden whenever `updateRequiresDonor` is `false`.
- Optional RSA private key (PEM/DER) and matching X.509 certificate (PEM/DER)
  inputs validate the key/certificate pair inside the WASM worker and produce
  both `{board}-rw-slot.bin` and a PKCS#7-signed `{board}.cap` locally in the
  browser—private keys never leave the user's machine. Both **Update only** and
  capsule signing require supplying the board's Ed25519 signing key.

## AMD Platforms (SP4r2 Gigabyte MJ11-EC1, SP3 Tyan S8030 & SP6 Siena Tyan S8040)

Gigabyte MJ11-EC1 (SP4r2 Zeppelin), Tyan S8030 (SP3 Rome lower 16 MiB half),
and Tyan S8040 (SP6 Siena) implement RO/A/B updates via `--option ab=true` on
the physical board (no separate `*-ab` hardware variants). Each board uses its
physical-board `image_family` (`"gigabyte-mj11-ec1"` / `"tyan-s8030"` /
`"tyan-s8040"`).
Hardware verification covers Gigabyte MJ11-EC1 (cold boot, warm reboot SPI
latch clearing, live Linux FCH SPI lockdown inspection, and broken-trial
automatic rollback) and Tyan S8030 (SP3 Rome); Tyan S8040 (SP6 Siena) is
build- and plan-verified. **S8030 A/B supports only the Rome lower half:** on
SP3, A/B packs only the single lower 16 MiB generation (Rome); upper-half
Milan A/B is rejected at plan and assembly time until upper-half SPI lockdown
is validated, and RO and RW halt when booted from the upper half.

**Capsule trust certificates** are linked into the RW stage, never RO:
`dev-keys` builds carry the public development certificate; a production
build supplies its own certificate as a compiler input,
`fbuild ... --compiler-input FSTART_CAPSULE_TRUST_CERT=capsule-cert.der`
(X.509 DER, bound to the RW unit only, snapshotted and content-hashed like
every compiler input, and validated with `crabefi-pkcs7` at build time). Either
sets `capsule_trust_provisioned`; without one the RW stage trusts no
certificate and rejects every capsule.

### Flash and DRAM Layout (16 MiB Lower Half)

PSP trains DRAM and loads the x86 BIOS reset image before releasing the BSP.
In A/B mode the PSP BIOS directory (`0x62` reset image) loads only the 512 KiB
RO selector (`0xf8_0000..0x100_0000`) to `early_base + 0xf8_0000` (where
`early_base` is `0x7500_0000` on SP3/Siena and `0x7600_0000` on Zeppelin).
`SLOT_STATE`, `RW_A`, `RW_B`, and `NVRAM` live in the lower 16 MiB half
(`0x00_0000..0x100_0000`). Both RO and RW verify `rom_page == 0` (halting
fail-closed if booted from an upper half) and probe SPI100 addressing against
a lower-half-only region (`RW_A`, `RW_B`, or lower EFS — never RO). RO verifies
the active RW slot from the lower 16 MiB ROM2 window
(`0xff00_0000..0x1_0000_0000`, or ROM3 when required), decompresses the
authenticated RW stage via a disjoint early-RAM scratch window
(`0x7530_0000..0x7580_0000` on SP3/Siena; `0x7630_0000..0x7690_0000` on
Zeppelin) into fixed DRAM at `early_base + 0xc8_0000..+0xf8_0000` (3 MiB), and
passes `ActiveSlotHandoff` (with `AmdTail` in `platform_tail`) at `early_base + 0xaf_0000`:

| Region | Gigabyte MJ11-EC1 (Zeppelin) | Tyan S8030 (SP3) | Tyan S8040 (SP6 Siena) | Notes |
|---|---|---|---|---|
| Vendor PSP / EFS / ABL | `0x00_0000..0x30_0000` | `0x00_0000..0x60_0000` | `0x00_0000..0x80_0000` | Untouched by RW updates |
| `SLOT_STATE_0` / `1` | `0x30_0000`, `0x30_1000` | `0x60_0000`, `0x60_1000` | `0x80_0000`, `0x80_1000` | Two 4 KiB append-only journal sectors |
| `RW_A` | `0x34_0000` (6 MiB) | `0x64_0000` (4.5 MiB) | `0x84_0000` (3.5 MiB) | Identical self-contained FFS (`Root` at offset 0) |
| `RW_B` | `0x94_0000` (6 MiB) | `0xac_0000` (4.5 MiB) | `0xbc_0000` (3.5 MiB) | Identical self-contained FFS (`Root` at offset 0) |
| `NVRAM` (varstore) | `0xf4_0000` (256 KiB) | `0xf4_0000` (256 KiB) | `0xf4_0000` (256 KiB) | CrabEFI variable store (outside A/B slots) |
| `RO` | `0xf8_0000` (512 KiB) | `0xf8_0000` (512 KiB) | `0xf8_0000` (512 KiB) | Reset vector, RO selector, `TrustBlock`, slot table |

### Early SPI100 and WP MTRR Speedup

Uncached SPI MMIO reads across a 3–6 MiB RW slot take seconds at reset defaults.
Before verifying `RW_A` or `RW_B`, the AMD RO selector:

1. Captures and logs entry SPI lock registers (`RomProtect0..3`, `AltSPICS`,
   `SPIx00`, `SPIRestrictedCmd1/2`) so warm-reset vs cold-reset latch clearing
   is directly observable (verified on Gigabyte MJ11-EC1: Linux `sudo reboot`
   clears all FCH SPI lock latches cleanly).
2. Enables fast FCH SPI100 read mode (`fch::spi::reset` on SP3;
   `Spi100HostPrefetch::HOST_BURST_EN` on Siena and Zeppelin).
3. Enables Write-Protected (WP) caching on the lower 16 MiB ROM window via a
   variable MTRR (`set_rom_window_wp`), following the x86 SDM MTRR update
   sequence (`WBINVD`, `CR0.CD=1`, `CR4.PGE=0`, `CR3` TLB flush,
   `IA32_MTRR_DEF_TYPE=0`, mutate variable MTRR, restore `IA32_MTRR_DEF_TYPE`,
   `CR3`/`CR4`, `CR0.CD=0`, requiring `IA32_MTRR_DEF_TYPE.E` to already be set).
4. Measures verification + stage copy latency with the TSC and logs it over
   serial (454 ms on Gigabyte MJ11-EC1 with a 1.25 MiB LZ4 -> 2.01 MiB RW
   stage; 718 ms on Tyan S8030 with a 4.5 MiB slot).
5. Tears down the temporary WP MTRR with the same SDM sequence and executes
   `WBINVD` before jumping to the verified RW stage at `early_base + 0xc8_0000`
   so RW inherits a clean MTRR/cache state.

### Hardware FCH SPI Lockdown, Runtime Variable Status, TPM Floor Policy, and PSP ROM Armor

Both CrabEFI's `FstartCapsuleBackend` (`[state_base, 0xf4_0000)`) and
`FlashStorage` (`NVRAM` `0xf4_0000..0xf8_0000`) share a single FCH SPI100
`Flash<Tsc>` instance bounded strictly to `[state_base, 0xf8_0000)` via
`SharedFlash` / `GuardedAbsoluteSubRegion` / `SubRegion`, structurally
preventing RW from ever issuing SPI writes to the PSP partition
(`[0, state_base)`) or RO (`0xf8_0000..0x100_0000`). AMD A/B requires full
UEFI (`--payload uefi` or `--payload uefi-ui`, rejecting `uefi-basic` at both
plan and compile time). Because `RomProtect` ranges only restrict direct ROM2
accesses while SPI100 indexed commands can still issue flash opcodes unless
restricted, fstart enforces a **readback-verified, two-phase hardware
lockdown** (halting fail-closed on any verification failure):

1. **Stage 1A (always before CrabEFI):** programs and verifies `RomProtect0`
   (`0x00_0000..state_base`, PSP/EFS/ABL) and `RomProtect1`
   (`0xf8_0000..0x100_0000`, RO), and locks `TPM_RH_PLATFORM`. `SLOT_STATE`,
   `RW_A`, `RW_B`, and `NVRAM` remain open so CrabEFI can process any pending
   Capsule-on-Disk request (`capsule_on_disk_only: true`; in-memory
   `UpdateCapsule` scatter-gather delivery is disabled).
2. **Stage 1B (`post_capsule_lock` at `TS_CRABEFI_VARSTORE_INIT`):** runs
   unconditionally right after `process_pending_capsules()` and
   `complete_import()`, before `measure_initial_boot()` and
   `boot_manager::run()`:
   - Confirms an active A/B trial or resumes `Phase::Syncing` only after
     CrabEFI has initialized cleanly.
   - Programs and verifies `RomProtect0..2` (`PSP`, `RO`, and
     `SLOT_STATE` + `RW_A` + `RW_B`), latches `AltSPICS[PROTECT_EN0 | PROTECT_LOCK]`,
     and sets `AMD_AB_WRITE_LOCKED`.
   - Leaves `NVRAM` (`0xf4_0000..0xf8_0000`) writable solely for CrabEFI's own
     trusted Boot Menu (`BootNext` consumption, Firmware Settings UI, and
     Secure Boot UI); CrabEFI executes no third-party Option ROMs or EFI
     drivers before `TS_CRABEFI_OS_LOADER_START`.
3. **Stage 2 (`pre_boot_lock` before any third-party EFI binary or OS runs):**
   runs unconditionally at `TS_CRABEFI_OS_LOADER_START` (after `LoadImage`
   Secure Boot authentication succeeds and before `StartImage` executes
   third-party code), `TS_CRABEFI_EXIT_BOOT_SERVICES_ENTRY`,
   `TS_CRABEFI_EXIT_BOOT_SERVICES`, `quiesce_dma()`, and
   `on_exit_boot_services()` (and inside `pre_launch_hook` on non-UEFI payloads
   after kernel verification and placement), ensuring Stage 1B ran first if
   `TS_CRABEFI_VARSTORE_INIT` was ever skipped:
   - Verifies `RomProtect0..2` and `AltSPICS[PROTECT_LOCK]`.
   - Programs `SPIRestrictedCmd` (`SPIx04`: `0x02`, `0x20`, `0x12`, `0x21`) and
     `SPIRestrictedCmd2` (`SPIx08`: `CMD4=0xD8` plus unconditional addressless
     `WO_ADDR0..2 = 0x06 [WREN], 0x50 [Volatile SR WREN], 0x01 [WRSR]`).
   - Clears write-0-once `SPIx00[23:22]` (`SpiHostAccessRomEn=0`,
     `SpiAccessMacRomEn=0`), which locks `SPIx04`/`SPIx08` and enforces
     opcode blocking on all SPI100 indexed commands (including `NVRAM`) until
     reset, verified via readback (and empirically verified from Linux on
     Gigabyte MJ11-EC1: `RomProtect0=0xff00052f`, `RomProtect1=0xfff80507`,
     `RomProtect2=0xff3005c3`, `AltSPICS=0xb8`, `SPIx00=0x6f2cd303`,
     `Restrict1=0x21122002`, `Restrict2=0x015006d8`).
   - Because `OS_LOADER_LOAD` stays unlocked, an image rejected during
     `LoadImage` authentication returns to the Boot Menu with `NVRAM` still
     writable for Settings / Secure Boot UI. Once an authenticated loader
     starts (`OS_LOADER_START`) and later returns to the Boot Menu, `NVRAM`
     remains write-protected for the rest of the boot.
   - **OS runtime `SetVariable(OsIndications)` status (follow-up):** just like
     `qemu-q35 --option ab=true`, AMD A/B currently leaves `deferred_buffer` disabled
     (`capsule_on_disk_only: true`) because pinned CrabEFI couples
     `deferred_buffer` to in-memory `UpdateCapsule` delivery and EPYC warm-reset
     DRAM survival across PSP/ABL CF9 `0x06` has not yet been verified.
     Consequently, CrabEFI processes Capsule-on-Disk updates whenever
     `OsIndications` is present in `NVRAM`, while unattended OS runtime
     `SetVariable(OsIndications)` staging after Stage 2 SPI lockdown awaits a
     follow-up layer wiring SMM-mediated variable storage (`crabefi-mm` /
     `payload-mm`) or a decoupled, hardware-verified warm-reset variable channel.

**TPM 2.0 anti-rollback & platform hierarchy lock:** boards set
`AbUpdateConfig::tpm_floor` using `TpmFloorPolicy`:
- `Disabled` (Gigabyte MJ11-EC1, which has no discrete TPM): RO skips TPM
  probing and relies on the `TrustBlock` minimum floor.
- `Optional { provision }` (Tyan S8030/S8040, where the discrete TPM header is
  optional): RO probes for a discrete FIFO TPM 2.0, uses and enrolls it if
  present, and fails closed once `SLOT_STATE` records `flags.tpm_enrolled` (or
  while `SLOT_STATE` is in `Phase::Syncing` or `Phase::FloorPending`), so a
  TPM that stops answering cannot silently drop the floor to the RO minimum.
  Late TPM enrollment uses the minimum `security_version` across all
  authenticated bootable slots so an older valid peer slot stays bootable until
  explicitly synced. The journal is not authenticated: this catches a fault,
  not a physical attacker who can rewrite `SLOT_STATE`. A board whose TPM was
  removed on purpose needs its journal erased (RO then rebuilds it as described
  above).
- `Required { provision }`: RO halts fail-closed if no discrete FIFO TPM 2.0
  responds.

Whenever RO interacted with a TPM (`tpm_present != 0`), RW unconditionally
ensures `TPM_RH_PLATFORM` is locked (respecting
`fstart_tcg::platform_hierarchy_locked()` when `fstart-tcg` already locked or
hid the TPM via `Remedy::Hide`, otherwise calling `fstart_tcg::lock()` or
direct TIS `TPM2_HierarchyChangeAuth`/`HierarchyControl`) before any payload
runs so the OS cannot undefine the `TPMA_NV_PLATFORMCREATE` rollback floor NV
index (`0x0146_5301`).

> **Note on PSP ROM Armor:** On systems where AMD PSP ROM Armor is active, the
> PSP takes ownership of the SPI controller and blocks direct x86 FCH SPI100
> writes; capsule installation and `SLOT_STATE` updates must then go through
> the PSP ROM Armor mailbox rather than direct x86 SPI100 MMIO. On standard
> non-ROM-Armor SP4r2/SP3/SP6 server boards (including Gigabyte MJ11-EC1, Tyan
> S8030, and Tyan S8040), x86 owns the FCH SPI100 controller until locked with
> `RomProtect0..2` + `PROTECT_LOCK` + `SPIRestrictedCmd` + `SpiHostAccessRomEn=0`.

### Alignment with AMD PSP ISH A/B (`0x48` / `0x4A` / `0x49`)

AMD PSP supports its own A/B recovery layout using Image Slot Header (ISH)
entries in the L1 PSP directory:

- `0x48` (`PSP_L2A`) / `0x4A` (`PSP_L2B`): two PSP L2 directories (slot A and
  slot B), selected by PSP according to ISH boot priority and anti-rollback
  state.
- `0x49` (`BIOS_L2`): BIOS L2 directory paired with the chosen PSP L2 slot.

fstart's x86 RO/A/B design intentionally keeps the entire vendor PSP/EFS/ABL
region (`0x00_0000..0x60_0000` on SP3, `0x00_0000..0x80_0000` on Siena) outside
`RW_A` and `RW_B`:

- **Today (donor PSP + updatable x86 fstart):** the donor PSP/BIOS directory
  points its `0x62` reset image at fstart RO (`0xf8_0000..0x100_0000`). x86
  updates only touch `RW_A`/`RW_B` and `SLOT_STATE_{0,1}`—never modifying EFS,
  PSP directories, or signed vendor PSP/ABL binaries, so donor PSP verification
  remains intact (note that `UpdateOnly` composition still extracts donated CPU
  microcode patches for `cpu_microcode.bin` inside the RW FFS).
- **Future combined PSP + x86 A/B:** when a board enables PSP ISH A/B (`0x48` /
  `0x4A` / `0x49`), both BIOS L2 directories (`0x49`) can continue pointing
  their `0x62` reset image at the shared RO selector (or per-PSP-slot RO),
  while PSP ISH A/B handles signed AMD PSP/ABL/microcode updates independently
  of x86 fstart `RW_A`/`RW_B` capsules.

## Implementation Roadmap

1. **FFS & stage primitives (`crates/core`, `crates/ffs`, `crates/stage`):**
   - Add `BootstrapRole::Romstage` and `fw_version: u32` to `RootWire`.
   - Support slot-relative `BootMedia` slicing (`image_offset != 0`) in
     `crates/stage/src/root.rs` and carry active slot + `Root` digest in
     handoff.
2. **Slot-state journal (new `crates/slot-state` or module in `crates/ffs`):**
   - Implement the 128-byte record format, two-sector scanner, pre-RAM
     append-only writer (no erase), and CrabEFI rollover helper with unit tests
     covering torn writes, wraparound, and power-cut recovery.
3. **Host image assembly (`crates/image-build`):**
   - Support RO/A and RO/A/B layouts in the board plan: build identical RW FFS
     images linked for fixed CAR/SRAM `load_addr`, patch RO `TrustBlock` + slot
     table, and emit a signed `.cap` artifact alongside the full ROM image.
4. **RO pre-RAM selector & hardware SPI locks (`crates/platform-intel`, `crates/platform-amd`):**
   - Wire RO slot selection, CAR/SRAM bounds checks, pre-RAM try debit,
     watchdog arming, and hardware SPI range locks (`PR0..PR4`/`FLOCKDN`,
     `RomProtect`) + S3 slot pinning.
5. **CrabEFI CoD integration (`crates/boot/src/crabefi`):**
   - Enable `DeferredBufferConfig` for warm-reset variable persistence.
   - Implement `platform::CapsuleBackend` backed by RO handoff + `SLOT_STATE` +
     Ed25519 `Root` preflight verification, firmware confirmation, and
     sync-before-bump.
   - Enforce SPI lockdown before launching any third-party EFI code.
6. **Optional TPM 2.0 NV rollback (`crates/driver-tpm`):**
   - Add `NV_DefineSpace`, `NV_Read`, `NV_Write`, and `NV_WriteLock` to
     `crates/driver-tpm/src/tpm20.rs` and wire RO floor check/bump/lock.
