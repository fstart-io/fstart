# Lenovo ThinkPad X131e bring-up

Ivy Bridge / C216 (Panther Point) binding ported from coreboot's
`mainboard/lenovo/x131e`. **Not tested on hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-x131e --release --payload uefi \
  --debug ehci --log-level debug
```

Assembly needs `intel-ucode/06-2a-07` and `intel-ucode/06-3a-09` from the
pinned `intel-microcode` submodule. Without `--signing-key` the image is
signed with an ephemeral development key.

Debug consoles are opt-in. `--debug ehci` installs a best-effort console on
EHCI2's debug port (00:1a.0, coreboot `USBDEBUG_HCD_INDEX=2`); connect the
gadget directly to the root port wired to it. `--debug flash-console`
reserves a 256 KiB SPI log after the 128 KiB training cache.

## Board facts

| Item | Value | coreboot source |
| --- | --- | --- |
| SPD addresses | `0x50` (ch0), `0x52` (ch1); clock from CPU fuses | `devicetree.cb` |
| Console | EHCI debug port, EHCI2 `00:1a.0`, BAR `0xfef00000` | `USBDEBUG_HCD_INDEX=2` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; no PMH7 | `devicetree.cb`, `Kconfig` |
| EC SCI | GPI6 (GPE `0x16`, `THINKPAD_EC_GPE=22`) | `devicetree.cb`, `ec.h` |
| xHCI | Panther Point enabled; switchable `0x3`, SuperSpeed `0x3` | `devicetree.cb` |
| SATA | Ports 0 (2.5") and 1 (mSATA), AHCI, 6 Gb/s | `devicetree.cb` |
| PCIe | RP1, RP2 WLAN, RP3 Card Reader, RP6 Ethernet; coalesced | `devicetree.cb` |
| Display | HDMI1, Analog (VGA), LVDS panel | `gma-mainboard.ads` |
| HDA | Realtek ALC269 (`10ec:0269`, `17aa:21fe`), HDMI (`8086:2806`) | `hda_verb.c` |
| TPM | TPM 1.2 TIS (`PNP0C31`) | `Kconfig`, `devicetree.cb` |
| VBT | `data.vbt` | `INTEL_GMA_HAVE_VBT` |

## Flash safety

This configuration describes the stock 12 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0x700000` |

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine, flash only the BIOS region and
keep an external programmer around.
