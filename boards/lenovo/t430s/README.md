# Lenovo ThinkPad T430s / T431s bring-up

Ivy Bridge / Panther Point C216 (`bd82x6x`) binding ported from coreboot's
`mainboard/lenovo/t430s` (variants `t430s` and `t431s`). **Not tested on
hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-t430s --release --payload uefi \
  --debug ehci --log-level debug
cargo fbuild assemble --board lenovo-t431s --release --payload uefi \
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

| Item | T430s | T431s | coreboot source |
| --- | --- | --- | --- |
| SPD addresses | `0x50` (ch0), `0x51` (ch1) | ch0 soldered (gap), `0x51` (ch1) | `variants/*/overridetree.cb`, `romstage.c` |
| Subsystem ID | `17aa:21fb`, GbE `17aa:21f3` | `17aa:2208`, GbE `17aa:21f3` | `devicetree.cb`, `overridetree.cb` |
| Console | EHCI2 `00:1a.0` | EHCI2 `00:1a.0` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10 | GPIO10 | `DRAM_RESET_GATE_GPIO` |
| EC | H8 `0x62/0x66`, `0x1600/0x1604`; PMH7 `0x15e0` | same | `devicetree.cb` |
| EC SCI / wake | GPI1 (GPE `0x11`) / GPI13 (GPE `0x1d`) | same | `ec.h`, `smihandler.c` |
| BDC detect | GPIO54, active low | none | `H8_HAS_BDC_GPIO_DETECTION` |
| SATA ports | `0x17` (0, 1, 2, 4), 6 Gb/s | `0x13` (0, 1, 4), 6 Gb/s | `devicetree.cb`, `overridetree.cb` |
| xHCI routing | switchable `0x7`, SS `0xf` | switchable `0x7`, SS `0xf` | `devicetree.cb` |
| PCIe | RP2 WLAN, RP3 ExpressCard (hot-plug), RP5 Thunderbolt (hot-plug) | RP1 Ricoh RCE822, RP2 WLAN | `devicetree.cb`, `overridetree.cb` |
| Display | LVDS, DP1..3, HDMI1..3, VGA | eDP (DP_A), DP1..3, HDMI1..3, VGA | `gma-mainboard.ads` |
| VBT | `t430s.vbt` | `t431s.vbt` | `variants/*/data.vbt` |
| TPM | TPM 1.2 | TPM 1.2 | `MAINBOARD_HAS_TPM1` |

## Known gaps

- **T431s memory-down SPD**: coreboot maps channel 0 slot 0 to
  `SPD_MEMORY_DOWN` (`variants/t431s/spd/samsung_4gb.spd.hex`), but
  `fstart-driver-intel`'s Sandy Bridge/Ivy Bridge raminit only reads SMBus
  SPDs today. Slot 0 is left `0` until memory-down SPD support is added.
- **T430s dual graphics (`enable_dual_graphics`)**: coreboot toggles PEG10
  power through `pmh7_dgpu_power_*`; `fstart-driver-lenovo`'s `Pmh7` does not
  yet expose those helpers, so `peg10` stays off (matching coreboot's
  `cmos.default`).
- **T430s HDA verb ordering**: `HdaVerbTable` emits all pin defaults before
  `extra_verbs`, whereas coreboot's `cim_verb_data` interleaves four
  Vref/pin-control verbs before pins `0x1a..0x1e`.

## Flash safety

This configuration describes the 16 MiB layout from coreboot `Kconfig`
(`BOARD_ROMSIZE_KB_16384`, `CBFS_SIZE = 0xB00000`). Note that coreboot's
`vboot-ro.fmd`/`vboot-rwab.fmd` still carry stale 12 MiB entries.

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4fd000` |
| BIOS | `0x500000` | `0xb00000` |

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine, flash only the BIOS region and
keep an external programmer around.
