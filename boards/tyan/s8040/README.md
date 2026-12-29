# Tyan S8040

Single-socket SP6, EPYC 8004 (Siena), AST2600 BMC on eSPI.

## Build

```sh
cargo fbuild assemble --board tyan-s8040 --release --payload uefi-ui \
  --donor /path/to/S8040GM2NE_BIOS-v2.00.zip

# Direct ROM Linux:
cargo fbuild assemble --board tyan-s8040 --release --payload linux \
  --donor /path/to/flash-backup.bin --kernel /path/to/bzImage \
  --linux-bootargs 'console=ttyS0,115200'

# Seed flash settings:
cargo fbuild assemble --board tyan-s8040 --release --payload uefi \
  --donor /path/to/S8040GM2NE_BIOS-v2.00.zip \
  --setting s8040_pcie3_bifurcation=x4+x4+x4+x4 \
  --setting s8040_mcio23_speed=Gen4
```

Use `--payload uefi-ui` for CrabEFI's graphical menu over BMC KVM (native
AST2600 framebuffer, no VGA ROM). Enabling PCIe compliance mode in firmware
settings may prevent the affected slots/MCIO devices from enumerating.

## Donor

Use a flash backup or MiTAC's **S8040GM2NE BIOS V2.00** update ZIP (or its
`BIOS8040020200.rom`, not the capsule or `.hpm`; also used by nightly bundles
and the web assembler, see [docs/distribution.md](../../../docs/distribution.md)).
**V2.02 is missing required Siena firmware blobs and does not work as a
donor.**

fstart packs the lower 16 MiB boot window; the remainder of the 64 MiB flash
is unused.
