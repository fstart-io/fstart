# Lenovo ThinkPad T530 / W530 / T430 bring-up

Ivy Bridge / Panther Point C216 (BD82X6X) binding ported from coreboot's
`mainboard/lenovo/t530` (variants `t530`, `w530`, `t430`). **Not tested on
hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-t530 --release --payload uefi \
  --debug ehci --log-level debug
```

Replace `lenovo-t530` with `lenovo-w530` or `lenovo-t430` to build the W530 or
T430 variant. Without `--signing-key` the image is signed with an ephemeral
development key.

Debug consoles are opt-in. `--debug ehci` installs a best-effort console on
EHCI2's debug port (00:1a.0, coreboot `USBDEBUG_HCD_INDEX=2`); connect the
gadget directly to the root port wired to it. `--debug flash-console`
reserves a 256 KiB SPI log after the 128 KiB training cache.

## Board facts

| Item | Value | coreboot source |
| --- | --- | --- |
| SPD addresses | T530/T430 `0x50, 0, 0x51, 0`; W530 `0x50, 0x52, 0x51, 0x53`; fuse clock cap | `variants/*/overridetree.cb` |
| Console | EHCI debug port, EHCI2 `00:1a.0` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10, driven low on S3 entry | `DRAM_RESET_GATE_GPIO` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; PMH7 at `0x15e0` | `devicetree.cb` |
| EC SCI / wake | GPI1 (GPE `0x11`) / GPI13 | `ec.h`, `smihandler.c` |
| BDC / WWAN presence | GPIO54 low / GPIO70 low | `devicetree.cb`, `variants/*/overridetree.cb`, `gpio.c` |
| Hybrid graphics | GPIO21 detect, PMH7 dGPU power, GPIO52 panel mux (integrated high) | `devicetree.cb`, `early_init.c` |
| xHCI USB3 masks | T530/W530 `0xf` / `0xf`; T430 `0x7` / `0x7` | `devicetree.cb`, `variants/t430/overridetree.cb` |
| SATA port map | T530/W530 `0x3f`; T430 `0x17` (6 Gb/s AHCI) | `devicetree.cb`, `variants/t430/overridetree.cb` |
| PCIe | RP1 (RCE822 on W530 `0x83`, T430 `0x87`), RP2, RP3 ExpressCard (hot-plug); coalesced | `devicetree.cb`, `variants/*/overridetree.cb` |
| Subsystem IDs | T530 `0x21f6` (GbE `0x21f3`); W530 `0x21f6` (IGD `0x21f5`, GbE `0x21f3`); T430 `0x21f3` | `devicetree.cb`, `variants/*/overridetree.cb` |
| Display | DP1..3, HDMI1..3, VGA, LVDS panel; T430 backlight delays 210 ms vs 200 ms | `gma-mainboard.ads`, `variants/t430/overridetree.cb` |
| VBT | `t530.vbt`, `w530.vbt`, `t430.vbt` (copied from `variants/*/data.vbt`) | `INTEL_GMA_HAVE_VBT` |
| HDA | Realtek ALC269VC (`0x10ec0269`, subsys `0x21fa` T530/W530, `0x21f3` T430) + Intel HDMI (`0x80862806`) | `variants/*/hda_verb.c` |
| PS/2 EISA IDs | T530/W530 `LEN0071`/`LEN0015`; T430 `PNP0303`/`LEN0015` | `Kconfig` |

### Notes

- Coreboot omits `wwan_gpio_num` in `variants/w530/overridetree.cb`, while
  `Kconfig` selects `H8_HAS_WWAN_GPIO_DETECTION` and `variants/w530/gpio.c`
  configures GPIO70 as an input. This port reads GPIO70 on all three variants.
- In `variants/{t530,w530}/hda_verb.c`, four raw verbs (`0x01970804`,
  `0x01870803`, `0x01470740`, `0x00970600`) sit between pin `0x19` and pin
  `0x1a`. `HdaVerbTable` sends all pin defaults before raw `extra_verbs`; none
  of the four target NIDs `0x1a`, `0x1d`, or `0x1e`.
- Coreboot `devicetree.cb` sets `docking_supported = true` (FADT `DCK_CAP`),
  but defines no `\_SB_.DOCK` device in `dsdt.asl`, so `wake_gpe_aml` is
  emitted with `has_dock = false`.
- `early_init` configures GPIO21 as an input before calling `early_select_pmh7`
  because `IntelBd82x6x::pre_raminit_init()` defers `setup_pch_gpios()` until
  `train_memory()`.

## Flash safety

This configuration describes the stock 12 MiB layout (`vboot-ro.fmd` and
`vboot-rwab.fmd`):

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0x700000` |

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine, flash only the BIOS region and
keep an external programmer around.
