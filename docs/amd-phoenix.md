# Native AMD Phoenix / Hawk Point and the GMKtec K11

Native (no AGESA, no openSIL binary) support for AMD Phoenix and Hawk Point
(Family 19h Models 70h-7Fh: Ryzen 7040/8040 mobile on FP7/FP8, Ryzen 8000G
on AM5), and the GMKtec K11 (Ryzen 9 8945HS, Hawk Point A2, CPUID
00a70f52) as its first board. The target is full platform support: every
board on the SoC reuses the silicon code, a board crate holds only its
wiring and policy.

Status: the reset image builds and runs the early flow to a checkpoint.
No flash image is assembled yet and nothing has run on hardware.

## Sources

- The public openSIL `phoenix_poc` (MIT; coreboot's
  `src/vendorcode/amd/opensil/phoenix_poc`) and the 3mdeb AM5 fork of it:
  the IP blocks' register layouts and init algorithms (xUSL `DF/DfX`,
  `Nbio/Phx`, `Mpio/Phx`, `SMU/Phx`, `CCX/Zen4/PHX`, `FCH/Tacoma`).
- coreboot `soc/amd/phoenix` and `soc/amd/common` for facts the openSIL
  drop leaves out (IOMUX tables, UART pads, AOAC devices).
- The K11 vendor image (AMI, 2025-05-14 "260514") as analysed in the
  `gmktec-k11` workspace: its directory layout, its PSP/SMU/MPIO
  transports and board tables. Its `reports/VALIDATION-2026-10-24.md`
  lists which of those findings are confirmed.
- Linux `drivers/gpu/drm/amd` (DCN 3.1.4, PSP 13.0.4, SMU 13.0.4) and
  `drivers/thunderbolt` (USB4) for the OS-visible blocks.

## Code layout

- `crates/amdfw-format`: the flash format. Phoenix has no BIOS directory in
  the EFS: the PSP level 1 has A/B recovery entries pointing to image slot
  headers (ISH), the boot ROM boots the level 2 of its PSP ID (0xbc0d0400)
  with the highest priority, and that level 2's entry 0x49 points to the
  `$BL2` (`BiosDirectorySlot::PspLevel2`).
- `crates/driver-amd`, the Phoenix die's IP versions:
  - `df::v4`: the DF4 layout the RS I/O die has too: FICAA/FICAD at
    D18F4x8c/b8, bus maps at D18F0xc80, I/O at 0xd00, MMIO at 0xd80, with
    8 MMIO rules and no address extension (`PHOENIX_MMIO`). The PSP leaves
    the bus maps and an I/O route but no MMIO route; x86 writes the MMIO
    and I/O routes (`df::plan::Policy::phoenix`, `v4::program_rules`).
  - `nbio::phx`: the NBIO early init (base configuration and the vendor
    GNB tables, SMU/PSP BARs, IOMMU, IOAPIC, DRAM tops).
  - `smu::v13_0_4`: the BIOS mailbox, response at SMN 0x03b10578.
  - `fch::tacoma`: pads and IOMUX, GEVENTs, I2C0-3, UART0-4, AOAC devices.
    The FCH has no PM index at CD6/CD7; ACPI MMIO decodes from reset.
  - `ccx::phx`: the silicon revisions (openSIL's logical ID table).
- `crates/platform-amd/src/phoenix`: the SoC (`Phoenix`: one die, IOMS0
  fabric ID 0x13, ECAM 0xe0000000 with 256 buses, MSR C001_0058 =
  e0000021 in the vendor reset image, the microcode signatures), its
  silicon init up to the checkpoint (`soc::Init`) and its place on the
  flow (`flow::Soc`, `board::SocId::Phoenix`;
  [amd-structure.md](amd-structure.md)).
- `boards/gmktec/k11`: the K11.

## The K11 DRAM layout

The vendor BIOS directories (both A/B slots) have the PSP inflate the
reset image to 0x09a7ffe0..0x0a000000 (0x580020 bytes, entry 0x62, two
instances) and write the APOB to 0x0a200000 (entry 0x61). The port keeps
both, so the PSP's directory entries stay as they are:

| Use | Range |
| --- | --- |
| Page tables | `09800000..09802000` |
| Data, BSS | `09810000..09910000` |
| Heap | `09910000..09990000` |
| BSP stack | `09990000..09a70000` |
| Reset image | `09a7ffe0..0a000000` |
| Reset vector | `09fffff0` |
| APOB (PSP) | `0a200000..0a240000` |

## Plan

In boot order. Each step names its public reference; the vendor image
supplies board data and checks, not code.

1. **Flash image.** Compose a 32-MiB image from the vendor one: keep every
   PSP/BIOS directory and signed blob, put the stage as an amdcompress file
   into both 0x62 instances' flash, and an FFS (payload, microcode) into
   flash the vendor image doesn't use. `AmdAssembly` today assumes a
   prefix plus a top-aligned reset image of at most 16 MiB; it needs a
   vendor-ISH mode. Open: which 16 MiB of the 32-MiB flash x86 sees at
   0xff000000, for the FFS.
2. **Early FCH**: LPC/SPI base, eSPI (the K11's IT8613E Super I/O and any
   EC are on eSPI; Phoenix has no LPC), SPI ROM speed, SMBus, the CF9 and
   legacy I/O decodes. The Sandstone `preinit` code mostly applies; move
   the common parts out of `fch::sandstone`.
3. **Board GPIOs**: the vendor's 78 rows (AmdCpmOemInitPeim `$A10`) use the
   CPM GPIO setting encoding, which still has to be decoded into `Pad`s.
   The NBIO board hook drives GPIO 0x4e/0x4f/0x1a/0x1b with delays.
4. **DF routes and NBIO** (done, `phoenix::fabric`): the one root
   bridge's MMIO and I/O routes as on the FW16 unit under coreboot and
   openSIL (0xf0000000-0xfeb00000, TOM-0xe0000000, 0xfed00000 + 64 KiB,
   TOM2 up to the HyperTransport hole, I/O 0-0x1ffffff), then the NBIO
   early init with the SMU, PSP, IOMMU and IOAPIC BARs from 0xfd000000
   in the root bridge's non-PCI MMIO. Still open: SMU features.
5. **MPIO** (openSIL `Mpio/Phx`): the mailbox at SMN 0x0c9109c8 (arguments
   0x0c9109cc..e0, doorbell 0x0c910554); the vendor sends the request ID
   as `(id & 0xff) << 8`, openSIL masks 12 bits. The K11's PCIe/DDI
   descriptors (NVMe, WLAN, LAN, the display PHYs) from the vendor's
   templates.
6. **CCX and MP**: the Zen 4 reset MSR values, the AP release through SMN
   0x5a818 (thread-enable bits complex * 8 + core * threads + thread), the
   wrapped microcode (256-byte header and signature around the patch; the
   vendor validates it through PSP command 0x38), MCA.
7. **SMM**: the shared SMM (`smm`, `tseg`) with Phoenix's TSEG and the PSP SMM info
   (C2P 0x02, buffers 0x110 bytes), SMM lock (0x6c), LockDFReg (0x1b),
   BootDone (0x06). The PSP mailbox is MMIO at the BAR in IOHC+0x2e0
   (+0x10570/74/78), not the SMN path the Family 17h code uses.
8. **PCI, ACPI, payload**: the shared flow. Phoenix-specific: the GPIO
   controller (AMDI0030), the S0i3/Modern Standby or S3 decision, CPPC
   through the SMU.
9. **USB**: xHCI and the USB PHYs (SMU messages 0x2b/0x2c in openSIL),
   USB4 and the K11's external Type-C ports. The
   PD controller's identity, bootstrap and control interface are not
   known yet; this is the largest open item.
10. **Graphics** (DCN 3.1.4, like Linux): the PSP loads DMCUB; the cold
    PHY/PLL/clock/power-up the OS driver expects, and a framebuffer for
    the payload.
11. **Thermal and fans**: the IT8613E hardware monitor (LDN4 at 0xa30,
    index/data 0xa35/0xa36) with the vendor's fan curves.

Never assumed: a debug console. The vendor leaves the UART0-3 pads GPIOs;
whether any reaches a test point is a hardware question. The K11 build
uses FCH UART0 (GPIO143/141) until that is known.

## Building

```sh
cargo fbuild build --board gmktec-k11 --release
```

This builds the reset image (`stage.bin`, 0x580020 bytes, reset vector at
its last 16 bytes) and the board's SMM image; no FFS or flash image.
