# Lenovo ThinkPad X201

Arrandale (Ironlake) / QM57 (Ibex Peak).

## Build

Requires `intel-ucode/06-25-02` and `intel-ucode/06-25-05` from the pinned
`3rdparty/intel-microcode` submodule.

```sh
cargo fbuild assemble --board lenovo-x201 --release --payload uefi-ui \
  --debug ehci --debug flash-console --log-level debug
```

The X201 has no serial port. Debug consoles are opt-in: `--debug ehci` uses
EHCI2 (`00:1a.0`, connect a high-speed USB debug gadget directly to its root
port); `--debug flash-console` reserves a 256 KiB SPI log at `0x520000..0x560000`
after the 128 KiB `mrc-cache`. `_S3_` is advertised once the training cache has
been saved to flash.

## Flash safety

8 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4ed000` |
| BIOS | `0x500000` | `0x300000` |

Vendor descriptor, ME, and GbE are **not bundled**. Read and verify a complete
backup, flash only the BIOS region, and keep an external programmer available.
If cleaning ME, preserve the EFFS partition (`me_cleaner -S -w EFFS`) or USB
and SATA will misbehave.
