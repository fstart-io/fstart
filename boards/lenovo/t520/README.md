# Lenovo ThinkPad T520 / W520

Sandy Bridge / Cougar Point (`bd82x6x`). **Not tested on hardware.**

## Build

Requires `intel-ucode/06-2a-07` and `intel-ucode/06-3a-09` from the pinned
`3rdparty/intel-microcode` submodule.

```sh
cargo fbuild assemble --board lenovo-t520 --release --payload uefi \
  --debug ehci --log-level debug
cargo fbuild assemble --board lenovo-w520 --release --payload uefi \
  --debug ehci --log-level debug
```

## Flash safety

Stock 8 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4ed000` |
| Unused | `0x4f0000` | `0x010000` |
| BIOS | `0x500000` | `0x300000` |

Vendor descriptor, ME, and GbE are **not bundled**. Read and verify a complete
backup, flash only the BIOS region, and keep an external programmer available.
