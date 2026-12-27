# Lenovo ThinkPad T410 bring-up

Arrandale (Ironlake uncore) / QM57 (Ibex Peak) binding ported from
coreboot's `mainboard/lenovo/t410`.

## Build

From the repository root:

```sh
cargo fbuild build --board lenovo-t410 --release --payload uefi-ui \
  --debug ehci --debug flash-console --log-level debug
cargo fbuild assemble --board lenovo-t410 --release --payload uefi-ui \
  --debug ehci --debug flash-console --log-level debug
```

Assembly needs `intel-ucode/06-25-02` and `intel-ucode/06-25-05` from the
pinned `intel-microcode` submodule. In a jj workspace, populate them
separately. Without `--signing-key` the image is signed with an ephemeral
development key.

Debug consoles are opt-in. `--debug ehci` installs a best-effort EHCI
console; `--debug flash-console` reserves a 256 KiB SPI log after the
128 KiB training cache. Verify the actual machine's descriptor before
flashing.

## Board facts

| Item | Value | coreboot source |
| --- | --- | --- |
| SPD addresses | `0x50` (ch0), `0x51` (ch1) | `romstage.c` |
| Console | EHCI debug port, EHCI2 `00:1a.0` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10, driven low on S3 entry | `DRAM_RESET_GATE_GPIO` |
| SATA | AHCI, port map `0x13` (HDD, ODD, eSATA) | `devicetree.cb` |
| PCIe | Ports 1–5 on (`1c.3` ExpressCard hotplug, `1c.4` RCE822), 6–8 off | `devicetree.cb` |
| Ricoh RCE822 | Disable mask `0x87`, inverted SD WP, SSID `17aa:2134` | `devicetree.cb` |
| Hybrid graphics | Detect GPIO21, panel GPIO52 (hi=IGD), BL GPIO50 (lo=IGD), dGPU pwr GPIO49 (lo=off) | `devicetree.cb`, `romstage.c` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; PMH7 at `0x15e0` | `devicetree.cb` |
| EC SCI / wake | GPI1 (GPE `0x11`) / GPI13 (GPE `0x1d`) | `ec.h`, `smihandler.c` |
| Dock | ID straps GPIO3..5, EC links `0x02/0x1a/0xfe`, ACPI GP28 | `dock.c`, `acpi/dock.asl` |
| PS/2 EISAIDs | `PNP0303` / `LEN0015` | `Kconfig` |
| Audio | Conexant CX20585 (`17aa:214c`), Ibex Peak HDMI (`17aa:21b5`) | `hda_verb.c` |
| Display | LVDS panel; DP2 (dock), HDMI2, VGA | `gma-mainboard.ads` |
| VBT | `data.vbt` | `INTEL_GMA_HAVE_VBT` |

The T410 has no serial port. The EC enables USB power before the debug
console starts, matching coreboot's `bootblock_mainboard_early_init()`.

## Known divergences from coreboot

- `_Q18` remains mapped to `HKEY.RHK(0x09)` (Fn-F9) in `h8_acpi`, matching
  `lenovo-x201`. Dock notifications use `_Q45`, `_Q50`, `_Q58`, and `_Q37`.
- `hybrid_graphics_mode` exposes `Dual graphics` (`2`) from
  `fstart_driver_lenovo::hybrid_graphics`, whereas coreboot's
  `t410/cmos.layout` lists only `Integrated Only` (`0`) and
  `Discrete Only` (`1`).
- `t410/Kconfig` omits `H8_HAS_BDC_GPIO_DETECTION` and `devicetree.cb` omits
  `bdc_gpio_num`/`bdc_gpio_lvl`, so `bdc_gpio_level` is `None` even though
  `gpio.c` labels GPIO48 `-BDC_PRESENCE`.

## Flash safety

This configuration describes coreboot's 8 MiB layout (`vboot-rwa.fmd`):

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| GbE | `0x001000` | `0x002000` |
| ME | `0x003000` | `0x4ed000` |
| BIOS | `0x500000` | `0x300000` |

Vendor descriptor, ME and GbE data are **not bundled**. Read and verify a
complete backup from the actual machine and keep an external programmer
around.
