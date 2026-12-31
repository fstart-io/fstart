# Lenovo ThinkPad L520

Sandy Bridge / Cougar Point (`bd82x6x`). **Not tested on hardware.**

## Build

Requires `intel-ucode/06-2a-07` and `intel-ucode/06-3a-09` from the pinned
`3rdparty/intel-microcode` submodule.

```sh
cargo fbuild assemble --board lenovo-l520 --release --payload uefi \
  --debug ehci --log-level debug
```

Debug consoles are opt-in: `--debug ehci` uses EHCI2 (`00:1a.0`, connect
gadget directly to its root port); `--debug flash-console` reserves a 256 KiB
SPI log after the 128 KiB training cache.

## Flash safety

Assumes the 4 MiB consumer Cougar Point IFD layout (no GbE region):

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| ME | `0x001000` | `0x1ff000` |
| BIOS | `0x200000` | `0x200000` |

Vendor descriptor and ME are **not bundled**. Verify actual offsets with
`ifdtool -d` against a full backup from the target machine, flash only the
BIOS region, and keep an external programmer available.
