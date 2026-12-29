# Lenovo ThinkPad T530 / W530 / T430

Ivy Bridge / Panther Point C216 (`bd82x6x`). **Not tested on hardware.**

## Build

Variants: `lenovo-t530`, `lenovo-w530`, `lenovo-t430`.

```sh
cargo fbuild assemble --board lenovo-t530 --release --payload uefi \
  --debug ehci --log-level debug
```

Debug consoles are opt-in: `--debug ehci` uses EHCI2 (`00:1a.0`, connect
gadget directly to its root port); `--debug flash-console` reserves a 256 KiB
SPI log after the 128 KiB training cache.

## Flash safety

Stock 12 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0x700000` |

Vendor descriptor, ME, and GbE are **not bundled**. Read and verify a complete
backup, flash only the BIOS region, and keep an external programmer available.
