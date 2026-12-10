# MSI S4056 (MS-S378)

AMD SP5, one socket, EPYC 9004 (Genoa) and EPYC 9005 (Turin), twelve DDR5
channels, AST2600 BMC on eSPI. The console is COM1 (`0x3f8`, 115200 8N1) over
the BMC's SOL, and the native ASPEED driver initializes a 1024×768 framebuffer
for local VGA and BMC KVM. SMM counts corrected errors (ten per thresholding
SMI) and logs each overflow to the BMC's SEL with Add SEL Entry on the shared
KCS3 channel (`0xca2`); the boot does the same for the last boot's errors and
publishes them in the BERT. Turin also publishes the PSP's ACPI EINJ.

Status: the Turin half boots to Linux with native ACPI (NUMA, IVRS, NBIO
IOAPICs, FFH `_CPC` / `amd_pstate`, EINJ/HEST/BERT), SMBIOS (including Type 38
IPMI and DDR5 DIMMs), SATA, xHCI/BMC USB, IOMMU, and MSI-X. The Genoa half
(EPYC 9004 Genoa; not the dense Bergamo parts) is assembled into the same
32 MiB image but has not yet been verified on hardware.

```sh
# Build the paired 32 MiB flash image from MSI's ES378AMS.241 BIOS update:
cargo fbuild assemble --board msi-s4056 --release --payload uefi-basic \
    --donor /path/to/ES378AMS.241.zip
# Or a direct ROM Linux (bzImage with initramfs fitting the FFS window):
cargo fbuild assemble --board msi-s4056 --release --payload linux \
    --donor /path/to/ES378AMS.241.zip --kernel /path/to/bzImage \
    --linux-bootargs 'console=ttyS0,115200'
```

`--donor` extracts the Genoa and Turin PSP/ABL/SMU/MPIO blobs, APCBs, and
microcode patches from MSI's `ES378AMS.241.zip` (or its 32 MiB
`ES378AMS.241/ES378AMS.241` SPI image; do not use `msiboot.rom`, a single half,
or the `.hpm` capsule). To extract once and reuse with `--blobs`:

```sh
cargo fbuild blobs --board msi-s4056 --from /path/to/ES378AMS.241.zip \
    --out /path/to/s4056-blobs
cargo fbuild assemble --board msi-s4056 --release --payload uefi-basic \
    --blobs /path/to/s4056-blobs
```

## PCIe

Both halves ask the BMC for the chassis SKU (MSI's OEM IPMI request, or the
part number of its FRU) and train that SKU's fixed links and UBM
connectors, as the vendor firmware does. The ABL trains the BMC's link.

## Flash image

fstart packs a 32 MiB paired AMD EFS image carrying two independently linked
16 MiB halves, each with its own EFS, two-level PSP/BIOS directories, and reset
image, a duplicate signed FFS at half-relative offset `[0x800000, 0xc60000)`,
and a settings store at `[0xc60000, 0xca0000)`. A CPU sees only its half, so
each SoC keeps its own UEFI variables and options (the console level, Secure
Boot); `--setting` and the web assembler seed both halves alike.

| Half | EFS offset | EFS word | Reset (half-relative / size) | DRAM destination | APOB |
|---|---:|---:|---:|---:|---:|
| Lower (Genoa) | `0x20000` | `0xfffffffe` | `0xca0000` / `0x360000` | `0x75ca0000` | `0x75ba0000` |
| Upper (Turin) | `0x1020000` | `0xffffffe3` | `0xcc0000` / `0x340000` | `0x75cc0000` | `0x75bc0000` |

## Layout

| File | Content |
|---|---|
| `src/lib.rs` | `Board`, the paired flash's halves, ACPI board tables, KCS3 SEL hook |
| `src/wiring.rs` | SKU/FRU detection, fixed and UBM PCIe lanes, USB, console decode, AST2600 VGA |
| `src/management.rs` | early FCH/BMC watchdog cleanup, AC restore policy, S0/D0 notification |
| `src/smm.rs` | shared PSP/RAS SMM handler binding |
| `src/bin/genoa.rs` | the lower half's stage: Genoa's flow |
| `src/bin/turin.rs` | the upper half's stage: Turin's flow |
