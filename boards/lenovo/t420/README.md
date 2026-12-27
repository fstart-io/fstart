# Lenovo ThinkPad T420 bring-up

Sandy Bridge / BD82X6X (Cougar Point) binding ported from coreboot's
`mainboard/lenovo/t420`. **Not tested on hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-t420 --release --payload uefi \
  --debug ehci --log-level debug
```

Assembly needs `intel-ucode/06-2a-07` from the pinned `intel-microcode`
submodule. Without `--signing-key` the image is signed with an ephemeral
development key.

Debug consoles are opt-in. `--debug ehci` installs a best-effort console on
EHCI2's debug port (`00:1a.0`, coreboot `USBDEBUG_HCD_INDEX=2`); connect the
gadget directly to the root port wired to it. `--debug flash-console`
reserves a 256 KiB SPI log after the 128 KiB training cache.

## Board facts

| Item | Value | coreboot source |
| --- | --- | --- |
| SPD addresses | `0x50` (ch0), `0x51` (ch1); CPU fuse clock cap | `devicetree.cb` |
| Console | EHCI debug port, EHCI2 `00:1a.0`, BAR `0xfef00000` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10, driven low on S3 entry | `DRAM_RESET_GATE_GPIO` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; PMH7 at `0x15e0` | `devicetree.cb` |
| EC SCI / wake | GPI1 (GPE `0x11`) / GPI13 (GPE `0x1d`) | `ec.h`, `smihandler.c` |
| BDC presence | GPIO54, low when fitted | `bdc_gpio_num` |
| Hybrid graphics | GPIO21 detect (low = fitted), GPIO52 panel mux (high = iGPU), PMH7 Thinker1 dGPU power | `devicetree.cb`, `early_init.c` |
| SATA | Ports 0..4 (HDD, ODD, mSATA, eSATA, dock), 6 Gb/s | `devicetree.cb` |
| PCIe | RP2 WLAN, RP4 ExpressCard (hot-plug), RP5 RCE822; coalesced | `devicetree.cb` |
| Subsystem ID | `0x17aa:0x21ce` | `devicetree.cb` |
| Display | DP1..3, HDMI1..3, VGA, LVDS panel | `gma-mainboard.ads` |
| VBT | `data.vbt` | `INTEL_GMA_HAVE_VBT` |

## Flash safety

This configuration describes the stock 8 MiB layout:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0x300000` |

Coreboot's `vboot-ro.fmd` and `vboot-rwa.fmd` list `SI_ME` as `0x4ed000`,
64 KiB short of `SI_BIOS` at `0x500000`; `FLASH` covers the full span to
`0x500000`.

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine, flash only the BIOS region and
keep an external programmer around.
