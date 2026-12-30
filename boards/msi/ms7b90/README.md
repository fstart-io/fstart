# MSI MS-7B90 (B450M-S01, B450M BAZOOKA PLUS)

Socket AM4 with a B450 chipset. One image boots Matisse and Vermeer CPUs,
with one or two CCDs. **Not tested on hardware.**

```sh
cargo fbuild assemble -r --board msi-ms7b90 --payload uefi --donor flash.bin
```

The donor is a read of the board's own flash. The port follows its BIOS,
E7B90AMT.1HD (AGESA 1.2.0.8). MSI's download 7B90v1G works as donor too, but
has older PSP firmware. The image keeps the donor's PSP and chipset firmware,
so it is written to the whole 16 MiB flash. Keep the read and an external
programmer: there is no fallback in the image.

PCI_E1 is split into four x4 links, as the board's BIOS has it, so a single
card gets four lanes. Set "PCI_E1 bifurcation" to x16 under "PCIe" in the boot
menu's firmware settings. The board turns on when AC power returns, unless
"Power on after AC power loss" under "Power" is off.

The console is COM1 at 115200 baud; POST codes go to port 80h.
