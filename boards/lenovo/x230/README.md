# Lenovo ThinkPad X230 / X230t / X230 eDP / X230s

Ivy Bridge / C216 (Panther Point). **Not tested on hardware.**

## Build

Variants: `lenovo-x230`, `lenovo-x230t`, `lenovo-x230-edp`, `lenovo-x230s`.

```sh
cargo fbuild assemble --board lenovo-x230 --release --payload uefi \
  --debug ehci --log-level debug
```

Debug consoles are opt-in: `--debug ehci` uses EHCI2 (`00:1a.0`).

## Flash safety

| Region | Offset | Size (X230/X230t/eDP) | Size (X230s) |
| --- | ---: | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` | `0x001000` |
| GbE | `0x001000` | `0x002000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` | `0x4fd000` |
| BIOS | `0x500000` | `0x700000` | `0xb00000` |

Vendor descriptor, ME, and GbE are **not bundled**. Read and verify a complete
backup, flash only the BIOS region, and keep an external programmer available.
