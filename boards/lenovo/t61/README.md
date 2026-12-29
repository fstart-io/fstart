# Lenovo ThinkPad T61 / T61p / R61

GM965/ICH8M-E (T61/T61p) and GM965/ICH8M (R61). **Not hardware validated.**

```sh
cargo fbuild assemble --board lenovo-t61 --release --payload halt
cargo fbuild assemble --board lenovo-r61 --release --payload halt
```

## NVIDIA display

Quadro NVS 140M (`10de:0429`) and FX 570M (`10de:040c`) require their legacy
video ROM from your own firmware backup (typically `oprom_1.rom` /
`oprom_0.rom`, not bundled). Pass a file-assets JSON (use `pci10de,040c.rom`
for FX 570M):

```json
{
  "file_assets": [
    { "name": "pci10de,0429.rom", "path": "private/t61-nvs140m.rom" }
  ]
}
```

```sh
cargo fbuild assemble --board lenovo-t61 --release --payload halt \
  --option file-assets=/path/to/t61-assets.json
```

Without the matching asset, discrete-GPU systems boot headlessly.

## CPU undervolt

`cpu_undervolt` (T61 and X61) reduces normal P-state voltages in **12.5 mV
steps** (`0` = stock, `8` = -100 mV, `12` = -150 mV). **Undervolting can cause
instability or data corruption.** Reset to `0` to disable.

## Flash safety

Factory T61 4 MiB layout (differs from X61):

```text
00000000:00000fff descriptor
00001000:0027dfff ME
0027e000:0027ffff GbE
00280000:003fffff BIOS
```

Factory R61 2 MiB layout (no ME region):

```text
00000000:00000fff descriptor
0007e000:0007ffff GbE
00080000:001fffff BIOS
```

- Preserve descriptor, ME (T61), and GbE; flash **only** the BIOS region
  (`0x280000..0x400000` T61, `0x080000..0x200000` R61) and keep verified
  backups.
- **Check the fitted SPI flash chip:** configured VSCC is `0x2005` (W25X32,
  4 KiB erase `0x20`). SST chips require `0x2009`; update `.spi_vscc(...)`
  before building for them.
- For internal updates, use hardware sequencing
  (`flashrom -p internal:ich_spi_mode=hwseq`) with an explicit region layout—
  software sequencing can erase the whole chip.
- No redundant Top Swap bootblock is generated; do not attempt Top Swap
  installation. Use an external programmer for initial flashing.

## Limitations

TPM, digitizer, dock parallel/IR, and T60-style legacy Ultrabay I/O modules
are not supported.
