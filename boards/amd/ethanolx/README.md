# AMD Ethanol-X

AMD SP3 reference board, two sockets, EPYC 7003 (Milan) only: the
available vendor firmware (RXM100CB, MilanPI-SP3 0.0.9.0) is Milan-only.
Status: **experimental**, boots Linux on two EPYC 7643. More than 254
threads are not supported.

The SP3 platform owns topology, memory, MP, SMM and ACPI. This crate is
the board's data: identity and strap detection over I2C, the PCIe lane
map, GPIO, SATA policy, the FCH UART1 console and the BMC's IPMI KCS.

| Module | What |
|---|---|
| `lib.rs` | the `fstart_platform_amd::sp3::board::Board` implementation: policy, console, GPIO, ACPI |
| `i2c` | board ID EEPROM, PCIe strap/routing expanders, redriver programming |
| `dxio` | revision `0x30` lane map from the PCIe straps |
| `smm` | the SMM image's handler binding (SMM unit only) |

## Build

```sh
cargo fbuild assemble --board amd-ethanolx --release --donor /path/to/RXM100CB.bin
cargo fbuild assemble --board amd-ethanolx --release --payload uefi --donor ...
cargo fbuild assemble --board amd-ethanolx --release --payload uefi-ui --donor ...
```

The board initializes its AST2500 natively at 1024×768, 60 Hz, XRGB8888
and publishes the framebuffer to the payload. `uefi` provides the text
menu; `uefi-ui` enables CrabEFI's graphical boot manager for BMC KVM.
The serial console remains available. No VGA ROM is executed or needed.
The host driver requires BMC-initialized shared DRAM; it never resets the
BMC or trains its memory. USB supplies KVM input.

The AMD firmware comes from a donor image, the board's own flash
(`vendor/README.md`): fbuild extracts the files the platform's Milan table
names, and fstart packs them into its own 16 MiB bank, `amd-ethanolx.rom`.
The bank layout: the Milan partition from `0x20000`, the FFS at `[0x600000,
0xcc0000)`, the settings store at `[0xcc0000, 0xd00000)`, the 3 MiB reset
image at `0xd00000`.

The BMC exports a 64 MiB window: the boot bank at `[0, 16 MiB)`, erased
bytes at `[16, 48 MiB)` and a second copy at `[48, 64 MiB)`. Its BIOS update
(non-combo mode) writes a 16 MiB upload to **both** the lower and the upper
bank and leaves the middle alone. Upload the bank; for an external
programmer, place it at 0 and 48 MiB of the readout.

There is no on-flash vendor fallback after an update: both banks hold the
new image. Keep verified external readouts for recovery, verify the
complete readout after a write (an upload `OK` is not proof), and do not
use combo mode.

## Board revision and PCIe

Detection is read-only: the M24LC128 on I2C5 (`0xfedcb000`, not the
linear `0xfedc7000`) at `0x50`, byte `0x10`, is the board ID; the PCA9535A
on I2C0 at `0x20` reports the slot straps. Only revision `0x30` is
supported; others halt before any output changes. For `0x30` the board
then drives PCA9535A `0x22` P0.1 low (vendor order, with readback) and
re-reads the straps. Device errors halt rather than selecting a default
lane map.

Socket-0 strap nibbles select P0/P1/P2/P3 at shifts `0/8/12/4`:

- bit 3 clear: reversed x16 with the vendor slot number;
- `0xa`/`0xc`: quad x4 with PCIe-native Enterprise SSD hotplug;
- `0xb`/`0xd`: x8 + x8; `0xe`/`0xf`: forward x16;
- P0/P1 `0x8`: SATA on lanes 0–3, Ethernet on 4–7 and x8 PCIe on 8–15;
  `0x9` omits the PCIe link. P2/P3 `0x8`/`0x9` fall back to reversed x16.

Socket 1 has fixed SATA on P1 (AHCI controller 1), x16 PCIe on P3 and four
x4 NVMe hotplug ports on P0. The BMC uses WAFL lane 129 at Gen1. The NBIO
fuse reduced-I/O signature (`(fuse1 & 0x5380) == 0x5380`) omits socket-0
P1 and socket-1 P0, as the vendor does.

Selector `0xa` programs four DS125BR401A redrivers behind the matching
PCA9545A (`0x70`–`0x73`, channel 1) with the vendor tuning; P0/P1 `0x8`
uses the vendor's three-chip SATA/Ethernet profile at `0x58`–`0x5a`. The
mux is deselected even after a failed write.

Milan has no integrated xGbE (PPR 55898 lists no Ethernet complex; the
vendor's xGbE PCDs `0x148`–`0x14f` are all false), so Ethernet
descriptors of the mixed layouts are dropped with a warning.

The board selects the vendor's pre-training PCIe capabilities (10-bit
tags, Data Link Feature Exchange: PCDs `0x1c2`/`0x16d`/`0x16e`).

With the UEFI payload, CrabEFI's firmware settings menu overrides the
bifurcation of each socket-0 group (Auto keeps the card's straps; x16,
x8x8 or x4x4x4x4 split the card's x16 link and keep its redriver setting)
and Restore on AC power loss. A group with the SATA/Ethernet card or fused
off is shown but not editable; a set that does not give a valid DXIO lane
map is ignored with a warning.

Slot 4 (socket 0 P2) is an ExpressModule slot: the SMU hotplug firmware
drives its power and presence through the PCA9535 at `0x23` (behind the
PCA9545A at `0x70`). Split into x4x4x4x4 from the menu, the first link
carries the SMU slot and the other three are native hotplug ports.
