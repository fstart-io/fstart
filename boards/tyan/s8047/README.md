# Tyan S8047

S8047GM4NRE-2V: single-socket SP6, EPYC 8004 (Siena), AST2600 BMC on eSPI.

The lanes, pads and USB wiring are those of the vendor BIOS V0.07. On a board
with an EPYC 8004 (RSDN-A2) and six DIMMs, fstart trains the memory, finds the
onboard Ethernet, display and TPM, and boots Linux from USB. Linux reads NVMe
drives in PCIE#1 (Gen4 x4) and on MCIO5/MCIO6 (Gen3 x2). Traffic on the Ethernet
ports and the other MCIO and OCP connectors were not tried.

## Build

```sh
cargo fbuild assemble --board tyan-s8047 --release --payload uefi-ui \
  --donor /path/to/flash-backup.bin
```

The donor is a backup of the board's own 32 MiB flash (V0.07 works). An S8040
image is not a donor: its APCBs describe another board's memory slots.

SATA on the MCIO connectors, which the vendor's Setup offers, is not supported.

## Flash

The image is 16 MiB, for the lower half of the 32 MiB flash. The upper half can
keep what the vendor BIOS has there. Erase it if it may hold an fstart image, of
any build: fstart then cannot tell which half it booted, and saves neither
settings nor the memory training.

With the host off, from the BMC:

```sh
nf-bios-mux.sh 1
flashcp tyan-s8047.rom /dev/mtd/by-name/pnor
nf-bios-mux.sh 0
```

## PCIe errors

A KIOXIA CD8P NVMe drive in PCIE#1 has constant link errors at Gen5 on the board
tested, and drops off the bus. fstart can halt on that in PCI enumeration. The
vendor BIOS does not find the drive either, and logs PCIe errors to the BMC. With
the slot at Gen4 both boot and read the drive without errors: set "PCIE#1" under
"PCIe link speed" to Gen4, or build with `--setting s8047_pcie1_speed=4`.

Spread spectrum and ASPM are not the cause. Both are off, as in the vendor BIOS.
