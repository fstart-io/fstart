# Lenovo ThinkPad T410

Arrandale (Ironlake) / QM57 (Ibex Peak).

## Build

Requires `intel-ucode/06-25-02` and `intel-ucode/06-25-05` from the pinned
`3rdparty/intel-microcode` submodule.

```sh
cargo fbuild assemble --board lenovo-t410 --release --payload uefi-ui \
  --debug ehci --debug flash-console --log-level debug
```

The T410 has no serial port. Debug consoles are opt-in: `--debug ehci` uses
EHCI2 (`00:1a.0`); `--debug flash-console` reserves a 256 KiB SPI log after
the 128 KiB training cache.

## Flash safety

8 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4ed000` |
| BIOS | `0x500000` | `0x300000` |

Vendor descriptor, ME, and GbE are **not bundled**. Verify the target
machine's descriptor against a full backup, flash only the BIOS region, and
keep an external programmer available.
