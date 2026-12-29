# AMD silicon: IP blocks, SoCs, boards

fstart's AMD code is split along three axes. Each has one home.

| Axis | Owns | Lives in |
|---|---|---|
| IP block and its versions | registers, sequences, generated vendor tables | `crates/driver-amd` |
| SoC | which version of each block, in which order, with which constants; its place in the boot flow | `crates/platform-amd` |
| Board | policy, lanes, pads, devices, the stage `main` | `boards/*` |

## Feature hygiene

`driver-amd` and `platform-amd` have no Cargo features for SoCs or IP versions.
`driver-amd` builds every block; release LTO and `--gc-sections` keep only what
a board's stage `main` reaches. `driver-amd` features are for optional
dependencies only (`acpi`, `smbios`, `smm`, `spi-flash`, `testing`), enforced
by `cargo fbuild checks`. Use `dep:` so optional dependencies are not exposed
as implicit features.

## Server flash layout

A server board's flash packs one 16 MiB half per SoC in `Board::SOCS` (each
with its own PSP firmware, FFS, optional settings store, and reset image);
boards whose APCBs place the reset image or APOB elsewhere override
`Board::PLACEMENTS` and link one stage per half. `server::locate` identifies
the booted half by comparing the EFS of both halves against ROM2, so writing
the same single-half image twice into a 32 MiB part disables flash writes
(settings and memory training).

## Adding a SoC

1. In `crates/driver-amd`, add only the new IP versions next to existing ones.
   Name versions by public AMD IP number where available, otherwise by die
   code name—never product names (Naples, Rome, ...).
2. In `crates/platform-amd`, add the SoC module (`Soc`, `Init`, layout,
   `flow::Soc`, and `board::SocId`).
3. In the board crate, list the SoC in `Board::SOCS` and dispatch to its flow
   from `src/bin/stage.rs` (or one stage per half for paired SP5 flashes).

A server SoC has no flash or memory map code of its own: its values go into
`host::server`, and its `flow::Soc::map` hands its APOB to `server::map`.

## Rules

- `driver-amd` never names a SoC: no product names in modules, types, or
  matches, and no SoC features.
- A difference between IP versions is data if it is a number, address, or
  table, and a function in the version's module if it is a sequence.
- Common code is the default; a version module exists only where two versions
  differ.
- Every register has one typed definition (`register_bitfields!`; format with
  `cargo ffmt --fix`).
- Generated vendor tables are checked in as Rust with their provenance; their
  generators are not part of the tree.
- Non-generic SoC code in `platform-amd` must hold no string (no log, `expect`,
  or panic message) or be `#[inline]`: the linker merges strings across the
  crate, so an un-inlined string alters every other board's image.
