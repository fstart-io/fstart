# Booting the nightly distribution

The read-only `femu` job runs [`tools/femu-test`](../../tools/femu-test/src)
on Linux x86-64. It tests published bundles without rebuilding any firmware.
Use a trusted distribution: the runner executes its bundled `fbuild`.
No vendor images or physical devices are needed.

From the fstart root, with the distribution in `target/distribution` and
femu built at the revision in [nightly.yml](../../.github/workflows/nightly.yml):

```sh
nix build .#femu-assets --out-link target/femu-assets
cargo +stable build --release --locked -p femu-test -p fstart-image-build \
  --bins --example amd-parity-donor --example femu-s4056
target/release/femu-test --distribution target/distribution \
  --femu-dir ../femu/target/release --assets target/femu-assets
```

`--femu-dir` must contain `femu` and `examples/with-ifd`. Each case writes
its own log under `target/femu-logs` or `--logs DIR`. Cases run in parallel;
a failed case makes the command fail after the others finish. Each boot has
six minutes and 1.4 billion instructions to reach its serial milestone.
CI builds the Intel, BIOS, BMC and UEFI entries of `femu-assets` separately so
failure to build a probe only affects the cases that need it.

| Bundle | What the check requires |
| --- | --- |
| X60, SeaBIOS | Fail DRAM init with no DIMM. With one DIMM, enable HPET and move the trained delay by one clock when the receive window moves. Boot a disk and read back ICH7 SPIS.LOCK and GCS.BILD. Leave flash unchanged. |
| X60, crabios | Boot the same disk on the SATA port, in AHCI mode, and over USB, through the BIOS linked into the 32-bit ramstage. Read back both locks and leave flash unchanged. |
| X61, SeaBIOS | Boot without a descriptor but refuse training writes. With a descriptor, commit and verify the journal, run permanent SMI on both CPUs and reuse the journal without changing flash. Require BIOSWE clear at disk handoff. |
| X220, SeaBIOS | Save training data, boot a disk over AHCI and read back PCH HSFS.FLOCKDN and GCS.BILD. Boot the saved image again and check flash is unchanged. |
| X220, UEFI UI | Boot an EFI application from a GPT disk. Set a nonvolatile variable. Restart with the saved flash and the original disk. Check the variable's value and attributes with GetVariable. |
| MJ11-EC1 host, UEFI UI | Boot the variable probe twice from NVMe. Require both CPUs to return from SMM, a BMC power policy response and disk reads without DMA violations. With SPI write protection, require a blocked store erase, volatile fallback and unchanged flash. |
| MJ11-EC1 host, crabios | Boot a legacy boot sector from NVMe that reads its next sector over INT 13h and prints it over INT 10h to the UART. The SMM, DMA and flash checks are those of the UEFI boots. |
| MJ11-EC1 BMC, ELF | Train AST2500 DRAM, reserve 32 MiB for VGA and execute an ARM ELF in DRAM that writes its own UART marker. |
| Tyan S8030, UEFI UI | Boot Rome, then Milan on the same saved flash. Require the generation-specific FFS mappings, native AST2500 display, SMM and NVMe discovery. Milan must read the enrolled platform key without changing flash. |
| Tyan S8040, UEFI UI | Require Siena to complete SMM, send the fabric lock request and persist default keys. Fail link training on M.2 slot 1 and require boot discovery from slot 2 with no I/O on slot 1. |
| MSI S4056, UEFI UI | Boot the same paired image as Genoa and Turin. Require the correct half, SMM return, PSP lock and BootDone requests, NVMe discovery through each CPU's root port and unchanged flash. |

The `amd-parity-donor` example builds inert donors for MJ11 and Tyan.
The bundles supply the real x86 firmware. femu models the PSP handoff with
RAM ready and answers IPMI requests with its BMC model. This does not
execute PSP firmware, train host DRAM or run the BMC ELF alongside the host.
The host and BMC tests boot independently.

S4056 requires specific vendor halves for donor import. The `femu-s4056`
example takes no donor: it runs the published image plan on the bundle's
Genoa and Turin stages with inert PSP and microcode inputs. This tests the
paired image and x86 boot, not vendor import, real microcode or PSP lock
enforcement. Neither half has persistent variables. Never flash this image.

The X61 and X220 padded `.pflash` files contain erased bytes outside BIOS.
`with-ifd` supplies only the descriptor and BIOS bounds for the emulator.
It does not model vendor permissions, ME or GbE contents. **Never flash the
test images.** The lock bits freeze configuration, not all writes to the
BIOS region. Persistent variables need writable flash. A training cache hit
is not an S3 resume test.

The X61 disk probe also reports ICH8 HSFS.FLOCKDN and GCS.BILD. The
current ICH8 driver sets neither at handoff. This produces a warning,
not a passing lock assertion. X60 and X220 require both bits set.

`ddr2.hex` contains the first 64 bytes, including the checksum, of the
1 GiB Kingston 9905293-014.A00LF DIMM read at SMBus address 0x50 on the X60.
The original 256-byte dump had SHA-256
`048e587645c9b78346b727c6dcde3913819e1e034fcd73ae1e961429a34d5244`.
The Nix build zero-fills the rest instead of publishing the module serial.
X220 uses the existing Slippy Hynix HMT425S6AFR6A SPD on both channels.
