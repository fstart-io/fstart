# Tyan S8030

Single-socket SP3, EPYC 7002 (Rome) or 7003 (Milan), AST2500 BMC. One build
(`tyan-s8030`) supports both generations and both SKUs (S8030GM2NE and
S8030GM4NE-2T).

## Build

```sh
cargo fbuild assemble --board tyan-s8030 --release --payload uefi-ui \
  --donor /path/to/8030V404.ROM

# Seed flash settings (run `cargo fbuild options tyan-s8030` for keys):
cargo fbuild assemble --board tyan-s8030 --release --payload uefi \
  --donor /path/to/8030V404.ROM --setting s8030_pcie3_bifurcation=x4x4x4x4
```

With onboard VGA enabled, fstart initializes the AST2500 natively (1024×768)
without a VGA ROM; the BMC must have already initialized its shared DRAM.
Use `--payload uefi-ui` for CrabEFI's graphical menu over BMC KVM.

## Donor and flash layout

Vendor AMD firmware is not bundled (`vendor/README.md`). Pass Tyan v4.04
(`8030V404.ROM`, 32 MiB) to `--donor` for a dual-generation image (Rome in
lower 16 MiB, Milan in upper 16 MiB), or a Rome-only flash backup for a 16 MiB
Rome-only image. Use `cargo fbuild blobs` to extract once for `--blobs`.

| Region | Dual-generation (32 MiB) | Rome-only (16 MiB) |
|---|---|---|
| Lower half | Rome partition from `0x20000` | Rome partition from `0x20000` |
| Upper half | Milan partition from `0x20000` | — |
| Reset image (`0x300000`, linked at `0x75d00000`) | `0xd00000` in each half | `0xd00000` |
| Settings store | `[0xcc0000, 0xd00000)` in each half | `[0xcc0000, 0xd00000)` |
| FFS | `[0x600000, 0xcc0000)` in each half | `[0x600000, 0xcc0000)` |

Each CPU sees only its own half through ROM2 and keeps its own settings, so an
full reflash of a dual-generation image must cover both halves. `--layout ro-a-b`
splits the FFS window in each populated half into RO, A and B. The firmware
can confirm a boot, but does not offer field updates without hardware RO
protection. See [firmware updates](../../../docs/firmware-updates.md).
