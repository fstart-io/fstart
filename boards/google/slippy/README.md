# Google Peppy — Acer C720 Chromebook

Haswell ULT / Lynx Point-LP with soldered DDR3L, LPC ChromeEC, and 8 MiB AP
flash (includes C720P touchscreen). Not for Falco, Leon, Wolf, or later Acer
Chromebooks. **Not boot-tested on hardware.**

## Build

Requires `intel-microcode/intel-ucode/06-45-01` from the pinned submodule. No
MRC/PEI binary, VGA ROM, vendor BIOS, or EC firmware replacement is needed.

```sh
cargo fbuild assemble --board google-peppy --release --payload uefi-ui \
  --debug flash-console --log-level debug
cargo fbuild options google-peppy
```

`google-peppy-8m.pflash` is the 8 MiB chip-sized file (`google-peppy.ffs` is
not a flash image). Without `--signing-key`, an ephemeral key is used.

## Flash only the BIOS region

| Region | Offsets (end exclusive) | Source |
| --- | --- | --- |
| IFD | `0x000000..0x001000` | Retain machine's descriptor |
| ME9 | `0x001000..0x200000` | Retain machine's ME |
| BIOS | `0x200000..0x800000` | Replace with fstart BIOS |

**The first 2 MiB of `google-peppy-8m.pflash` are `0xff`. Do not write it to
the whole chip.**

1. Identify the AP flash (do not program the EC flash) and verify voltage.
   Make two full reads with an external programmer, compare, and archive the
   original (this replaces ChromeOS RO/RW, GBB, VPD, and recovery).
2. Run `ifdtool -d original.rom` and confirm an 8 MiB part with the exact
   regions above. **Stop on a mismatch.**
3. Flash only the BIOS region, e.g.
   `flashprog -p "$PROGRAMMER" --ifd -i bios -w google-peppy-8m.pflash`, then
   read back and verify both the BIOS region and the untouched first 2 MiB.
   Do not transplant the training journal (`0x200000..0x220000`) between boards.

## Returning to ChromeOS firmware

There is no ChromeOS vboot, recovery, or EC firmware sync. Modifying options
in fstart writes CMOS `0x40..=0x7f`, which overlaps the tail of ChromeOS VBNV
(`0x34..=0x43`) and coreboot's checksum (`0x7b..=0x7c`). Save CMOS as well as
the AP flash before switching.
