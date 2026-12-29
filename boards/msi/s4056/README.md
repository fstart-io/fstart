# MSI S4056 (MS-S378)

Single-socket SP5, EPYC 9004 (Genoa, non-Bergamo; hardware-untested) and
EPYC 9005 (Turin), AST2600 BMC on eSPI. Console is COM1 (`0x3f8`, 115200 8N1)
over BMC SOL; native ASPEED driver initializes 1024×768 VGA/KVM.

## Build

```sh
# Paired 32 MiB image (lower 16 MiB Genoa, upper 16 MiB Turin):
cargo fbuild assemble --board msi-s4056 --release --payload uefi-basic \
  --donor /path/to/ES378AMS.241.zip

# Or direct ROM Linux:
cargo fbuild assemble --board msi-s4056 --release --payload linux \
  --donor /path/to/ES378AMS.241.zip --kernel /path/to/bzImage \
  --linux-bootargs 'console=ttyS0,115200'

# Extract blobs once and reuse with --blobs:
cargo fbuild blobs --board msi-s4056 --from /path/to/ES378AMS.241.zip \
  --out /path/to/s4056-blobs
cargo fbuild assemble --board msi-s4056 --release --payload uefi-basic \
  --blobs /path/to/s4056-blobs
```

## Donor

Use MSI's `ES378AMS.241.zip` or its 32 MiB `ES378AMS.241/ES378AMS.241` SPI
image. **Do not use `msiboot.rom`, a single 16 MiB half, or the `.hpm`
capsule.**

## Flash image

32 MiB paired AMD EFS image with two independently linked 16 MiB halves (each
carrying its own EFS, two-level PSP/BIOS directories, reset image, and
duplicate signed FFS at half-relative `[0x800000, 0xca0000)`). Both halves
query the BMC for the chassis SKU/FRU and train that SKU's fixed links and UBM
connectors; the ABL trains the BMC link.

| Half | EFS offset | EFS word | Reset (half-relative / size) | DRAM destination | APOB |
|---|---:|---:|---:|---:|---:|
| Lower (Genoa) | `0x20000` | `0xfffffffe` | `0xca0000` / `0x360000` | `0x75ca0000` | `0x75ba0000` |
| Upper (Turin) | `0x1020000` | `0xffffffe3` | `0xcc0000` / `0x340000` | `0x75cc0000` | `0x75bc0000` |
