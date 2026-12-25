# MSI MS-7B90 (B450M-S01, B450M BAZOOKA PLUS)

Socket AM4 with a B450 chipset. One image boots Matisse and Vermeer CPUs,
with one or two CCDs. **Not tested on hardware.**

```sh
cargo fbuild assemble -r --board msi-ms7b90 --payload uefi --donor E7B90AMS.1G0
```

The donor is MSI's BIOS 7B90v1G. The image keeps its PSP and chipset firmware,
so it is written to the whole 16 MiB flash. Keep a copy of the board's own
flash and an external programmer: there is no fallback in the image.

The console is COM1 at 115200 baud; POST codes go to port 80h.

The PSP's firmware TPM is on, with measured boot. It keeps its state in the
flash.

The flash is locked before the OS starts, so the OS can't update the firmware.
Turn off "Lock the firmware flash" in the boot menu's firmware settings to
write it from the OS.
