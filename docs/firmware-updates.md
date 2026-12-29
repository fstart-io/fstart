# Firmware Updates

Authenticated, power-fail-safe firmware updates using RO/RW slot selection
(`ro-a` or `ro-a-b`) and UEFI Capsule-on-Disk via CrabEFI.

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
again. Once confirmed, RO no longer falls back to a slot with a lower version.
This does not stop someone who can write the flash.

Run the automated QEMU update tests (`ro-ab-update`, `ro-ab-update-xip-alias`,
`ro-a-repair`, `ro-a-running`):

```sh
nix build .#boot-assets
cargo fbuild boot-test --assets result qemu-q35
```

Note: QEMU's CFI flash has no chipset write protection.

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
- Silicon-fixed regions (Intel FIT/ME/initial ucode, AMD PSP directories/blobs)
  stay in RO.
- RO is never updated in the field, so newer RW builds must remain backward-compatible
  with every fielded RO ABI version:
  - `PrologConfig` (`crates/core/src/prolog.rs`, magic `b"FSTPROLG"`, v1)
  - `ActiveSlotHandoff` (`crates/stage/src/slot/mod.rs`, magic `b"FSSH"`, v2)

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

## Capsule delivery and lockdown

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
- **S3 resume**: RO must select the exact same slot as cold boot (pinned via
  RTC-well CMOS + `Root` digest), re-apply SPI and TPM locks, and never
  decrement trials or install capsules. On mismatch, cold reset.
