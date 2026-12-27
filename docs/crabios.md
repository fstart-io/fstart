# crabios, a PC BIOS linked into fstart

`--payload crabios` links [crabios](https://github.com/ArthurHeymans/crabios)
into the x86 mainstage, as `uefi` does CrabEFI. It boots legacy boot loaders
through real-mode BIOS services. AMD boards, Intel boards and q35 take it, also
the Intel boards without long mode, such as the ThinkPad X60, where CrabEFI
cannot run:

```sh
cargo fbuild assemble -b lenovo-x60 --release --payload crabios
```

It needs no payload file, but more than 512 KiB of BIOS flash.

On Intel boards and q35, SeaBIOS (docs/seabios.md) remains the choice for what
crabios lacks:

- IDE disks, CDs and floppies: crabios boots AHCI, NVMe, SDHCI and USB disks.
- Option ROMs.
- Measured boot: fstart extends the separators of PCR 0-7 and locks the TPM
  before crabios starts, so the boot loader is not measured. SeaBIOS continues
  the event log.

It does not find eMMC behind an SoC's fixed-address controller, as on the
Vilboz Chromebook.

On most Intel boards `INT 15h AX=E801h` only reports memory up to 64 MiB,
where fstart keeps its stages. `AX=E820h` is complete.
