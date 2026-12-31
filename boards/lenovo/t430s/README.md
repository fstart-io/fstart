# Lenovo ThinkPad T430s / T431s

Ivy Bridge / Panther Point C216 (`bd82x6x`). **Not tested on hardware.**

## Build

Requires `intel-ucode/06-2a-07` and `intel-ucode/06-3a-09` from the pinned
`3rdparty/intel-microcode` submodule.

```sh
cargo fbuild assemble --board lenovo-t430s --release --payload uefi \
  --debug ehci --log-level debug
cargo fbuild assemble --board lenovo-t431s --release --payload uefi \
  --debug ehci --log-level debug
```

Debug consoles are opt-in: `--debug ehci` uses EHCI2 (`00:1a.0`, connect
gadget directly to its root port); `--debug flash-console` reserves a 256 KiB
SPI log after the 128 KiB training cache.

## Known gaps

- **T431s memory-down SPD**: channel 0 soldered RAM is not supported yet
  (raminit only reads SMBus SPDs; slot 0 is left unused).
- **T430s discrete GPU**: powered off (`peg10` disabled); no dual-graphics
  option yet.

## Flash safety

16 MiB layout (coreboot's `.fmd` files carry stale 12 MiB entries):

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0xb00000` |

Vendor descriptor, ME, and GbE are **not bundled**. Read and verify a complete
backup, flash only the BIOS region, and keep an external programmer available.
