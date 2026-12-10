# ASUS ROG Maximus VII Impact

**Build- and host-tested only. No boot on physical hardware.** A mini-ITX
LGA1150 board: a Haswell desktop CPU, the Intel Z97 PCH (Lynx Point-H
family), a Nuvoton NCT6791D Super I/O, the ALC1150 on the SupremeFX Impact II
card, and an 8 MiB SPI flash.

## Build and assemble

```sh
cargo fbuild build-boards asus-maximus-vii-impact
cargo fbuild assemble --board asus-maximus-vii-impact --release
cargo fbuild check-acpi asus-maximus-vii-impact
```

For bring-up, add a console: the default image has none.

```sh
cargo fbuild assemble --board asus-maximus-vii-impact --release --debug ehci
cargo fbuild assemble --board asus-maximus-vii-impact --release --debug flash-console
```

`intel-microcode` must be checked out (`06-3c-03`, `06-46-01` and
`06-47-01`). No MRC.bin,
VGA option ROM or vendor blob is needed.

## Flash layout

| Region | Offsets (end exclusive) | Source |
| --- | --- | --- |
| IFD | `0x000000..0x001000` | Keep the board's descriptor |
| GbE | `0x001000..0x003000` | Keep the board's GbE NVM (MAC address) |
| ME | `0x003000..0x180000` | Keep the installed ME |
| BIOS | `0x180000..0x800000` | fstart |

These are the regions of the descriptor in ASUS's BIOS 3003 capsule
(`MAXIMUS-VII-IMPACT-ASUS-3003.CAP` minus its 2 KiB header), as
`ifdtool -d` reports them. Check `ifdtool -d` on a verified dump of your
chip before flashing and stop on a mismatch. Write only the BIOS region
(`flashprog --ifd -i bios`). Keep an external programmer or a known-good
chip ready. The vendor image carries ASUS USB BIOS Flashback
(`ASUS_USBFLASHBACK`), which may restore the vendor firmware without a
programmer; that is inferred from the module, not tested.

## Console

The board has no serial port. Use the EHCI debug port on EHCI #2 (`00:1a.0`,
coreboot `USBDEBUG_HCD_INDEX` 2) or the flash console.

## Where the board facts came from

From coreboot `src/mainboard/asus/maximus_vii_series`, variant
`maximus_vii_impact` (changes 91672, 97268, 97935), which its porter booted
with Haswell native raminit, S3 included:

| Reference | fstart |
| --- | --- |
| `devicetree.cb` northbridge | `config.rs`: SPD at `0x50`/`0x52`, PEG 01.0 and 01.2 (M.2), DDI hotplug, subsystem IDs |
| `devicetree.cb` southbridge | `config.rs`: `gen1_dec` 0x290/8, `gen2_dec` 0x68/8, `gpe0_en_1`, SATA ports and DTLE, RP1 and RP4, GbE |
| `devicetree.cb` NCT6791D | `superio.rs`: PS/2, GPIO banks, ACPI LDN, HWM at 0x290, deep sleep |
| `gpio.c`, `romstage.c` | `config.rs` `GPIO`, `USB2`, `USB3` |
| `hda_verb.c` | `config.rs` `ALC1150` |
| `data.vbt` | `data.vbt`, unchanged: DP (dual mode) on DDI-B, HDMI on DDI-D |

The NCT6791D values in the devicetree are what ASUS's firmware leaves (an
autoport dump). The register fields follow the NCT6791D datasheet v1.11.

`ProjectPEI` in BIOS 3003 sets GP03, GP42 and GP10 from Setup. With the
Setup defaults in the image (`StdDefaults`) all three are inputs, as here.
`ASUS_EUPPEI` clears Deep S5, also as here.

## Differences and limits

- **Native raminit.** It also accepts Broadwell desktop CPUs (i5-5675C,
  i7-5775C); no CPU has been tried on this board.
- **No fan control or PECI.** ASUS's `SIOBasicIOPei` sets up PECI and the
  fans; here the hardware monitor keeps its reset fan state, as in coreboot.
  coreboot reports that the rear display shows no CPU temperature; whether
  that depends on PECI or on the ROG EC is untested.
- **ROG embedded controller untouched.** LPC decodes its window at 0x68 as
  coreboot does, but nothing talks to it.
- **No TPM.**
- **No ASUS Anti-Surge.** ACPI LDN `CREE[4]` is part of it (with HWM
  `E5`/`E6`/`F5` and ACPI `F1`); it and `CREC[7]`, both reserved in the
  datasheet, are not touched, where coreboot copies the vendor state. `CREE`
  is battery-backed, so it keeps what ASUS's firmware last set. If the first boot misbehaves around power-good, match coreboot.
- **GPIO latches of input pins** (GPIO1, 3 and 4), which coreboot copies from
  the vendor dump, are not written: the chip ignores them.
- **No vendor sleep SMIs:** the S3 power-LED blink, CIR wake, and ErP
  (Deep S5, off by default).
- **AC-loss "keep"** uses the NCT6791D's hardware previous-state mode.
- **USB ports** start on xHCI and the EHCI controllers are turned off, unless
  one is the debug port. coreboot also routes to xHCI but leaves EHCI on.
