# Booting the nightly distribution

The `femu` job in `nightly.yml` runs `run.sh` on Linux x86-64. The three
arguments are the distribution directory, femu's `target/release` directory
and a directory for logs. Use a trusted distribution: the script runs its
`fbuild`. The workflow pins femu and lists the packages, Rust target and
build commands. No vendor images or physical devices are needed.

| Bundle | What the check requires |
| --- | --- |
| X60, SeaBIOS | Fail DRAM init with no DIMM. With one DIMM, enable HPET and move the trained delay by one clock when the receive window moves. Boot a disk and read back ICH7 SPIS.LOCK and GCS.BILD. Leave flash unchanged. |
| X61, SeaBIOS | Reject training writes without a descriptor but still boot. With a descriptor, commit and verify the journal, run permanent SMI on both CPUs and reuse the journal on a second boot without changing flash. |
| X220, SeaBIOS | Save training data, boot a disk over AHCI and read back PCH HSFS.FLOCKDN and GCS.BILD. |
| X220, UEFI UI | Boot an EFI application from a GPT disk. Set a nonvolatile variable. Restart with the saved flash and the original disk. Check the variable's value and attributes with GetVariable. |
| MJ11-EC1 BMC, ELF | Train AST2500 DRAM, reserve 32 MiB for VGA and execute an ARM ELF in DRAM that writes its own UART marker. |

The X61 and X220 padded `.pflash` files contain erased bytes outside BIOS.
`with-ifd` supplies only the descriptor and BIOS bounds for the emulator.
It does not model vendor permissions, ME or GbE contents. **Never flash the
test images.** The lock bits freeze configuration, not all writes to the
BIOS region. Persistent variables need writable flash. A training cache hit
is not an S3 resume test.

`ddr2.hex` is the first 64 bytes of an X60 1 GiB module's SPD, including
the checksum. `ddr3.hex` is the 128-byte base section of the 4 GiB DDR3
SPD used with femu's X220 calibration. The runner zero-fills the remaining
EEPROM bytes and uses the same DDR3 timings on both channels.
