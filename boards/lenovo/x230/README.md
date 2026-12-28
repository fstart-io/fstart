# Lenovo ThinkPad X230 family bring-up

Ivy Bridge / C216 (Panther Point) binding ported from coreboot's
`mainboard/lenovo/x230` (variants `x230`, `x230t`, `x230_edp`, `x230s`).
**Not tested on hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-x230 --release --payload uefi \
  --debug ehci --log-level debug
```

Variants: `lenovo-x230` (default), `lenovo-x230t`, `lenovo-x230-edp`,
`lenovo-x230s`.

Debug consoles are opt-in. `--debug ehci` installs a best-effort console on
EHCI2's debug port (00:1a.0, coreboot `USBDEBUG_HCD_INDEX=2`).

## Board facts

| Item | Value | coreboot source |
| --- | --- | --- |
| SPD addresses | `0x50` (ch0), `0x51` (ch1); `0x50` only on X230s; CPU fuse clock | `devicetree.cb`, `overridetree.cb` |
| Console | EHCI debug port, EHCI2 `00:1a.0` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10, driven low on S3 entry | `DRAM_RESET_GATE_GPIO` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; PMH7 at `0x15e0` | `devicetree.cb` |
| EC SCI / wake | GPI1 (GPE `0x11`) / GPI13 | `ec.h`, `smihandler.c` |
| WWAN presence | GPIO70 low (non-X230s); assumed fitted on X230s | `Kconfig`, `devicetree.cb` |
| TPM 1.2 | Present on X230/X230t/X230 eDP; absent on X230s | `Kconfig` |
| xHCI | Enabled; `switchable = 0x7`, `superspeed_capable = 0x7` | `devicetree.cb` |
| PCIe | RP1 RCE822, RP2 WLAN, RP3 ExpressCard (hot-plug, off on X230s); coalesced | `devicetree.cb`, `overridetree.cb` |
| Display | X230/X230t: LVDS+DP1..3+HDMI1..3+VGA; eDP: DP3 panel; X230s: eDP (DP1) | `variants/*/gma-mainboard.ads` |
| VBT | `data.vbt`, `x230_edp.vbt`, `x230s.vbt` | `variants/*/data.vbt` |
| Subsystem ID | `0x17aa:0x21fa` (`0x2209` X230s), GbE `0x17aa:0x21f3` | `devicetree.cb`, `overridetree.cb` |

## Flash safety

Descriptor, GbE and ME match coreboot's layout; BIOS grows from 7 MiB to
11 MiB on X230s:

| Region | Offset | Size (X230/X230t/eDP) | Size (X230s) |
| --- | ---: | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` | `0x001000` |
| GbE | `0x001000` | `0x002000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` | `0x4fd000` |
| BIOS | `0x500000` | `0x700000` | `0xb00000` |

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine, flash only the BIOS region and
keep an external programmer around.
