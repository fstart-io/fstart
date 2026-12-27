# Lenovo ThinkPad L520 bring-up

Sandy Bridge / Cougar Point (`bd82x6x`) binding ported from coreboot's
`mainboard/lenovo/l520`. **Not tested on hardware.**

## Build

From the repository root:

```sh
cargo fbuild assemble --board lenovo-l520 --release --payload uefi \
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
| SPD addresses | `0x50` (ch0), `0x52` (ch1); fuse clock cap | `devicetree.cb` |
| Console | EHCI debug port, EHCI2 `00:1a.0`, BAR `0xfef00000` | `USBDEBUG_HCD_INDEX=2` |
| DRAM reset gate | GPIO10, driven low on S3 entry | `DRAM_RESET_GATE_GPIO` |
| EC | H8 at `0x62/0x66`, `0x1600/0x1604`; PMH7 at `0x15e0` | `devicetree.cb` |
| EC SCI | GPI6 (GPE `0x16`); no separate EC wake GPI | `ec.h`, `smihandler.c` |
| LPC decodes | `0x1600/0x80`, `0x68/0x8`, `0x700/0x10`, `0x15e0/0x10` (PMH7) | `devicetree.cb` |
| SATA | Ports `0x3b` (0, 1, 3, 4, 5), AHCI, up to 6 Gb/s | `devicetree.cb` |
| PCIe | RP1..6 enabled (RP3..5 hot-plug), RP7..8 disabled; coalesced | `devicetree.cb` |
| Graphics | PEG10 enabled; IGD DP1..3, HDMI1..3, VGA, LVDS | `devicetree.cb`, `gma-mainboard.ads` |
| VBT | None (`VbtSource::NONE`) | `Kconfig` (no `INTEL_GMA_HAVE_VBT`) |
| Audio | ALC269 (`10ec:0269`, subsys `17aa:21de`), Intel HDMI (`8086:2805`) | `hda_verb.c` |
| GbE / TPM / Card reader | Intel GbE disabled; no TPM; no RCE822 | `Kconfig`, `devicetree.cb` |

## Flash safety

coreboot selects `BOARD_ROMSIZE_KB_4096` (4 MiB) with no `.fmd` or
`CBFS_SIZE` override and disables the Intel GbE region. This configuration
uses the typical 4 MiB consumer Cougar Point IFD split:

| Region | Offset | Size |
| --- | ---: | ---: |
| Descriptor | `0x000000` | `0x001000` |
| ME | `0x001000` | `0x1ff000` |
| BIOS | `0x200000` | `0x200000` |

Verify the actual region offsets with `ifdtool -d` against a full backup
from the target machine before flashing. Vendor descriptor and ME data are
**not bundled**. Flash only the BIOS region and keep an external programmer
around.
