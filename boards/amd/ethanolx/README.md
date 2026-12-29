# AMD Ethanol-X

Two-socket SP3 reference board, EPYC 7003 (Milan) only (vendor firmware
RXM100CB is Milan-only; >254 threads unsupported; only board revision `0x30`
is supported).

## Build

```sh
cargo fbuild assemble --board amd-ethanolx --release --donor /path/to/RXM100CB.bin
cargo fbuild assemble --board amd-ethanolx --release --payload uefi --donor ...
cargo fbuild assemble --board amd-ethanolx --release --payload uefi-ui --donor ...
```

The donor is the board's own flash readout (`vendor/README.md`).
With `uefi-ui`, CrabEFI uses the native AST2500 framebuffer (1024×768) for BMC
KVM with USB input; the BMC must have already initialized its shared DRAM.
No VGA ROM is needed. The serial console is FCH UART1.

## Flash safety

The BMC exports a 64 MiB window: boot bank at `[0, 16 MiB)`, erased middle at
`[16, 48 MiB)`, and a second copy at `[48, 64 MiB)`.

- Non-combo BMC BIOS update writes the 16 MiB `amd-ethanolx.rom` to **both**
  the lower and upper banks. For an external programmer, place it at 0 and
  48 MiB.
- **No on-flash vendor fallback remains after an update.** Keep verified
  external readouts for recovery, verify the complete readout after writing
  (an upload `OK` is not proof), and **do not use combo mode**.
