# Intel ADL-P RVP (DDR5)

Full FSP bring-up (native enhanced NEM CAR, FSP-M, postcar, early MP/SMM,
FSP-S, ACPI/SMBIOS, halt payload; no FSP-T) targeting lab board `00024`
(`bentley.dut.lab.bs.9e.network:10000`, `ADL_P_DDR5_1`).
**Unverified on hardware**: host UART0 was silent on both fstart and stock
coreboot (no physical check possible).

## Blobs

Pass `--blobs <dir>` containing:

- `raptorlake-p-fsp.fd` — copied from
  `coreboot/3rdparty/fsp/RaptorLakeFspBinPkg/Client/RaptorLakeP/Fsp.fd`
  (`$RPLFSP$`, rev `0x0c01c850`, FSP-M `0xffe5_f000`, FSP-S `0xffe0_0000`;
  FSP-T at `0xfff1_f000` is unused).

Microcode blobs (`06-9a-03`, `06-9a-04`, `06-ba-02`) are read from
`intel-microcode/intel-ucode/`.

## Flash layout (32 MiB)

| Region | Offset | Size |
|---|---|---|
| Descriptor | `0x0000_0000` | `0x0000_1000` |
| EC | `0x0000_1000` | `0x0008_0000` |
| GbE | `0x0008_1000` | `0x0000_2000` |
| ME | `0x0008_3000` | `0x0050_8000` |
| DevExp2 | `0x0058_b000` | `0x00a7_5000` |
| BIOS | `0x0100_0000` | `0x0100_0000` |

Always preserve the lower 16 MiB (`0x0000_0000..0x0100_0000`) when flashing.

## Console

Uses legacy COM1 (`0x3f8`, 115200 8N1) matching `adlrvp_p`'s configuration.
