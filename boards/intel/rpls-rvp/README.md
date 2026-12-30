# Intel RPL-S / HX RVP

Early FSP bring-up (native enhanced NEM CAR, FSP-M, postcar, MP/SMM
relocation before FSP-S, FSP-S, PCI, ACPI/SMBIOS, halt payload; no FSP-T)
targeting lab board `00020` (`riddler.dut.lab.bs.9e.network:10000`, RPL-S
DDR5 SODIMM S17 / ADP-S RVP). The pre-reboot branch booted `riddler`
(CPUID `0xb0671`, 16 GiB DDR5 via SPD5 `@0x52`, 24 threads) through 24/24
SMM relocation, `FspSiliconInit`, permanent SMI return, ACPI/SMBIOS
emission, and payload handoff; this rebooted `Chipset` stack has not yet
run on hardware. Generic LPC EC decode windows (`0x800`, `0x200`, `0x900`)
are carried over from `adlrvp`. BIOS flash write-lock (`PchLockDownBiosLock`)
and `_PRT` routing are deferred.

## Blobs

Pass `--blobs <dir>` containing:

- `raptorlake-s-fsp.fd` — copied from
  `coreboot/3rdparty/fsp/RaptorLakeFspBinPkg/Client/RaptorLakeS/Fsp.fd`
  (`$RPLFSP$`, rev `0x0c00c850`, FSP-M `0xffe5_f000`, FSP-S `0xffe0_0000`;
  FSP-T at `0xfff1_f000` is unused).

Microcode blobs (`06-97-02`, `06-b7-01`) are read from
`intel-microcode/intel-ucode/`.

## Flash layout (32 MiB)

| Region | Offset | Size |
|---|---|---|
| Descriptor | `0x0000_0000` | `0x0000_1000` |
| EC | `0x0000_1000` | `0x0008_0000` |
| GbE | `0x0008_1000` | `0x0000_2000` |
| ME | `0x0008_3000` | `0x0042_2000` |
| DevExp2 | `0x004a_5000` | `0x00b5_b000` |
| BIOS | `0x0100_0000` | `0x0100_0000` |

Always preserve the lower 16 MiB (`0x0000_0000..0x0100_0000`) when flashing.
