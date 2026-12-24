# Google Peppy — Acer C720 Chromebook

**Build- and host-tested, not boot-tested on physical hardware.** This is the
Slippy-family Haswell ULT / Lynx Point-LP board with soldered DDR3L, an LPC
ChromeEC and an 8 MiB AP flash. It includes the C720P touchscreen description.
It is not a build for Falco, Leon, Wolf or a later Acer Chromebook.

## Build and assemble

From the repository root, with the pinned toolchain, ACPICA (`iasl` and
`acpiexec`), and `intel-microcode/intel-ucode/06-45-01` from the pinned Intel
microcode submodule available:

```sh
cargo fbuild build-boards google-peppy                 # release stages + board host tests
cargo fbuild assemble --board google-peppy --release   # default halt payload
cargo fbuild assemble --board google-peppy --release --payload uefi-ui \
  --debug flash-console --log-level debug
cargo fbuild options google-peppy
```

`assemble` prints the output location under `target/fstart-build/google-peppy/`.
`google-peppy-8m.pflash` is the chip-sized image; `google-peppy.ffs` is **not**
a full flash image. The BIOS contains the reset/CAR bootblock (including the
four trusted SPD images), microcode, postcar (`postcar_bin!`), ramstage, the
SMM image and the verified `data.vbt`. The payload depends on the selection. Use
`--signing-key` for your own ECDSA P-384 key; the default is an ephemeral
development key. No MRC/PEI binary, VGA ROM, vendor BIOS or replacement EC
firmware is needed to build.

## Flash only the BIOS region

| Region | Chip offsets (end exclusive) | Source |
| --- | --- | --- |
| IFD | `0x000000..0x001000` | Retain the machine's descriptor |
| ME9 | `0x001000..0x200000` | Retain the machine's installed ME |
| BIOS | `0x200000..0x800000` | Replace with fstart BIOS |

These bounds are the **expected** `slippy/chromeos.fmd` geometry, not a
measurement of your chip. There is no GbE region. **The first 2 MiB of the
assembled file are `0xff`, not a descriptor and ME. Do not write it to the
whole chip.**

1. Identify the AP flash and correct programmer voltage; don't program the EC
   flash. With the AP unpowered as required by your programmer, make two
   complete reads, compare them and keep a verified original off-machine.
   Keep an external recovery programmer available.
2. `ifdtool -d original.rom` must show an 8 MiB part and the exact enabled
   regions above. **Stop on a mismatch.** Archive the entire BIOS too: this
   replaces ChromeOS RO and both RW slots, GBB, VPD, recovery data and
   bootloader. fstart does not migrate those records. Respect flash and board
   write protection; do not change descriptor permissions to fit the image.
3. With a supported programmer and a verified matching descriptor, e.g.
   `flashprog -p "$PROGRAMMER" --ifd -i bios -w "$IMAGE"` using the **full
   8 MiB** `.pflash` file. Read back and compare the BIOS with the new image
   and the first 2 MiB with your backup. If preparing a full-chip file offline,
   start with the verified backup and replace **only** its BIOS slice.

The BIOS starts with a 128 KiB training journal (`0x200000..0x220000`).
`--debug flash-console` adds an erased 256 KiB log (`0x220000..0x260000`)
immediately after it. Both need an accessible, supported SPI chip and writable
BIOS extents. Don't transplant a training journal between boards.

## Devices and options

`touchpad_type=Auto` emits Elan (`0x15`) and Cypress (`0x67`) on I2C0, IRQ37
and wake GPIO12. A forced setting omits the other device. Atmel (`0x4a`) on
I2C1 uses IRQ38 and wake GPIO25; `ambient_light` enables ISL29018 (`0x44`,
IRQ35) on I2C1. `lte_ngff` enables physical RP2 **before enumeration** and
adds the SIM connector to PRT6. Both options default off. The cold port mask
and physical-to-PCI function map are checked with the Serial IO BARs on S3.
The AML uses GPE `0x69` for the EC's WAKE# and GPIO36 for SCI. PECI sensor 0
drives the 95/99 °C passive/critical trips with a critical re-read and 12 W EC
throttle.

There is no ChromeOS vboot, recovery or EC firmware sync.

## Going back to ChromeOS firmware

If you modify menu options in fstart, the fstart option
window (`0x40..=0x7f`, including its checksum) overlaps the tail of ChromeOS
VBNV (`0x34..=0x43`) and coreboot's checksum at `0x7b..=0x7c`. Save CMOS as
well as AP flash before switching firmware.
