# Lenovo ThinkPad T520 / W520 bring-up

Sandy Bridge / Cougar Point (BD82X6X) binding ported from coreboot's
`mainboard/lenovo/t520` (variants `t520` and `w520`). **Not tested on hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-t520 --release --payload uefi \
  --debug ehci --log-level debug
cargo fbuild assemble --board lenovo-w520 --release --payload uefi \
  --debug ehci --log-level debug
```

Assembly needs `intel-ucode/06-2a-07` and `intel-ucode/06-3a-09` from the
pinned `intel-microcode` submodule. Without `--signing-key` the image is
signed with an ephemeral development key.

## Board facts

| Item | Value | coreboot source |
| --- | --- | --- |
| SPD addresses | T520: `0x50`, `0x51` (2 DIMM); W520: `0x50`, `0x52`, `0x51`, `0x53` (4 DIMM) | `variants/*/overridetree.cb` |
| Console | EHCI debug port, EHCI2 `00:1a.0` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10, driven low on S3 entry | `DRAM_RESET_GATE_GPIO` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; PMH7 at `0x15e0` | `devicetree.cb` |
| EC SCI / wake | GPI1 (GPE `0x11`) / GPI13 (GPE `0x1d`) | `ec.h`, `smihandler.c` |
| BDC / WWAN presence | GPIO54 / GPIO70, low when fitted | `devicetree.cb`, `variants/*/gpio.c` |
| Hybrid graphics | Detect GPIO21, panel mux GPIO52 (high = integrated), Thinker1 PMH7 dGPU power | `devicetree.cb`, `early_init.c` |
| PCIe | RP2 WLAN, RP4 ExpressCard (hot-plug), RP5 card reader, RP7 USB 3.0 (W520 only); coalesced | `devicetree.cb`, `variants/w520/overridetree.cb` |
| Display | DP1..3, HDMI1..3, VGA, LVDS panel | `gma-mainboard.ads` |
| VBT | T520: `t520.vbt`; W520: none (`VbtSource::NONE`) | `Kconfig`, `variants/t520/data.vbt` |

Note: coreboot omits `wwan_gpio_num` from `variants/w520/overridetree.cb`, while
`variants/w520/gpio.c` configures GPIO70 as `-WWAN_DTCT` input; this port reads
GPIO70 on both variants.

## Flash safety

This configuration describes the stock 8 MiB layout (`vboot-ro.fmd` /
`vboot-rwa.fmd`):

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4ed000` |
| Unused | `0x4f0000` | `0x010000` |
| BIOS | `0x500000` | `0x300000` |

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine, flash only the BIOS region and
keep an external programmer around.
