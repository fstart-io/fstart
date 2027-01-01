# Lenovo ThinkPad T420s

Sandy Bridge / Cougar Point (`bd82x6x`). **Not tested on hardware.**

## Build

Requires `intel-ucode/06-2a-07` from the pinned `3rdparty/intel-microcode` submodule.

```sh
cargo fbuild assemble --board lenovo-t420s --release --payload uefi \
  --debug ehci --log-level debug
```

Debug consoles are opt-in: `--debug ehci` uses EHCI2 (`00:1a.0`, connect
gadget directly to its root port); `--debug flash-console` reserves a 256 KiB
SPI log after the 128 KiB training cache.

## Flash safety

Stock 8 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0x300000` |

Note: coreboot's `.fmd` files list `SI_ME` as `0x4ed000` (64 KiB short of
`0x500000`). Vendor descriptor, ME, and GbE are **not bundled**. Read and
verify a complete backup, flash only the BIOS region, and keep an external
programmer available.
