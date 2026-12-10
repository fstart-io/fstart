# ASRock Z97E-ITX/ac

**Build- and host-tested only. No boot on physical hardware.** This is a
mini-ITX LGA1150 board: a Haswell desktop CPU, the Intel Z97 PCH (Lynx Point-H
family), a Nuvoton NCT6776 Super I/O, a Realtek ALC1150 codec, and an 8 MiB
socketed DIP-8 SPI flash.

It is also the first Haswell traditional (non-ULT) / Lynx Point-H board in
fstart. The `HaswellTrad` composition, the LPT-H code paths and the native
raminit on UDIMMs have never run on silicon.

## Build and assemble

```sh
cargo fbuild build-boards asrock-z97e-itx-ac
cargo fbuild assemble --board asrock-z97e-itx-ac --release
cargo fbuild check-acpi asrock-z97e-itx-ac
```

`intel-microcode` must be checked out (`06-3c-03`, `06-46-01` and
`06-47-01`). No MRC.bin,
VGA option ROM or vendor blob is needed.

## Flash layout

| Region | Offsets (end exclusive) | Source |
| --- | --- | --- |
| IFD | `0x000000..0x001000` | Keep the board's descriptor |
| GbE | `0x001000..0x003000` | Keep the board's GbE NVM (MAC address) |
| ME | `0x003000..0x200000` | Keep the installed ME 9.1 |
| BIOS | `0x200000..0x800000` | fstart |

These are the regions of the descriptor in ASRock's BIOS 2.20 update
(`Z9ITXA_2.20`, minus its 4 KiB capsule header), as `ifdtool -d` reports them.
A board's own descriptor normally matches, but check `ifdtool -d` on a
verified dump before flashing and stop on a mismatch. Write only the BIOS
region (`flashprog --ifd -i bios`). The chip is socketed, so keep a
programmed spare.

## Console

The board has no serial port: the NCT6776's COM A pins are routed to GPIO8.
Use the EHCI debug port on EHCI #1 (`00:1d.0`), the top USB 2.0 port above the
PS/2 connector (coreboot `USBDEBUG_HCD_INDEX` 1), or the flash console.

## Where the board facts came from

From coreboot `src/mainboard/asrock/z97e-itx_ac` (change 82760):

| Reference | fstart |
| --- | --- |
| `devicetree.cb` northbridge | `config.rs`: SPD at `0x50`/`0x52`, PEG 01.0 only, DDI hotplug 4/4/4, DDI-E connected, subsystem IDs |
| `devicetree.cb` southbridge | `config.rs`: `gen1_dec` 0x290/16, `gpe0_en_1`, SATA ports and DTLE, RP1 and RP4, GbE |
| `devicetree.cb` NCT6776 | `superio.rs`: PS/2, GPIO bank activation and direction, ACPI LDN, HWM at 0x290 |
| `bootblock.c` | `superio.rs` `pin_mux`, typed from the NCT6776F/D datasheet v1.2 |
| `gpio.c`, `romstage.c` | `config.rs` `GPIO`, `USB2`, `USB3` |
| `hda_verb.c` | `config.rs` `ALC1150` |
| `gma-mainboard.ads` | `config.rs` `DISPLAY` |
| `data.vbt` | `data.vbt`, unchanged |

## Vendor BIOS comparison

Decompiled from the 2.20 update (AMI Aptio 4) with its Setup defaults
(`StdDefaults` NVAR, IFR). These follow the vendor:

| Vendor module | Behavior | Here |
| --- | --- | --- |
| `CORE_PEI` SIO table, `HWMINIT` | GPIO1 direction `0x38`, data `0x01` | Same. coreboot leaves the reset state (all inputs) |
| `PLEDPEI` (Good Night LED: Auto) | HWM `CRF7 = 0x87`: green LED follows SLP_S3#/S5# | Same. coreboot writes 0 (LED high-Z) |
| `CORE_PEI` SIO table, `WakeupCtrlSmm` (PS/2 Keyboard Power On: Disabled) | ACPI `CRE0` = `0x01` but for bits 3:2: no keyboard or mouse wake | Same. The register is battery-backed, so a wake setting of the vendor BIOS is cleared. coreboot enables any-key wake |
| `SIOSLPSMI` | S3 entry sets ACPI `CRE4[4]` (3VSBSW#) | Same, in the board's SMI handler |
| `HDAudioSmi` (front panel: HD) | Pins as coreboot, plus NID 0x1d `0x4025e601` and 4 coefficients | Same |
| `HWMINIT` | Pin 95: CIR receiver if GP24 reads high, else GPIO | GPIO (coreboot's `CR1B`, i.e. no CIR header) |
| `HWMINIT` (Over Temperature Protection: Enabled) | GPIOA output low | Same |
| `SioScriptPEI` (CPU Input Offset: Auto) | GP57 high before memory training (low = +400 mV VCCIN) | Same. coreboot sets it in ramstage |

Not ported from the vendor:

- **Unused functions.** `CORE_PEI` enables the floppy, CIR and CIR wake-up
  devices and takes the AUXFANIN tachometers from pins 3-5. Here, as in
  coreboot, those devices are off and the tachometers use GP70, GP72 and GP73.
- **Fan control.** `HWMINIT` enables PECI (TjMax from `MSR 0x1a2`) and
  programs SmartFan curves on the CPU and chassis fans. Here, as in coreboot,
  the HWM keeps its reset fan state.
- **Serial IRQ.** The vendor default is quiet mode. Here, as in coreboot,
  continuous.
- Port 80 routing and the debug-LED pins (`CR27[4]`, `GCS.RPR`). The board has
  no debug display.

## Differences from coreboot and limits

- **Native raminit only.** coreboot's port was tested with the Broadwell
  MRC.bin; fstart has no MRC path. Its raminit accepts Haswell, Haswell
  Refresh and Broadwell desktop CPUs, none of them tried on this board.
- **VGA through DVI-I** (passive DVI-to-VGA adapter) runs over FDI to the
  PCH DAC. Two FDI lanes with spread headroom carry about 171 MHz, below
  the DAC's own 180 MHz: 1920x1080@60 and reduced-blanking 1920x1200@60
  (154 MHz) fit, the 193 MHz 1920x1200@60 timing does not. No interlaced
  modes. Haswell CPUs only: a Broadwell CPU drives just the digital outputs.
- **No TPM.** coreboot lists the LPC TPM header (`pc80/tpm`); fstart does
  not probe it.
- **USB ports** start on xHCI and the EHCI controllers are turned off, unless
  one is the debug port. coreboot also routes to xHCI but leaves EHCI on.
- **AC-loss "keep"** uses the NCT6776's hardware previous-state mode.
  coreboot uses the user-defined mode, which without an S5 SMI hook behaves
  as "always on".
- **USB overcurrent pins** copy coreboot's table. The Lynx Point driver
  reuses the EHCI overcurrent map for xHCI; the 9 Series datasheet gives
  xHCI its own port-to-bit tables. Unverified against a vendor dump.
- coreboot also writes CR30 of the ACPI (0x0a) and GPIOA (0x17) logical
  devices, which the datasheet does not define. fstart activates GPIOA through
  LDN 8 only.
