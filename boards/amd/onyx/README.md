# AMD Onyx

Single-socket SP5 reference board, EPYC 9004 (Genoa), AST2600 BMC.
Console is SoC UART1 (`0xfedca000`, BMC SOL). SMM and the OS share KCS3
(`0xca2`) for BMC IPMI/SEL reporting.

```sh
cargo fbuild build --board amd-onyx --release
# Assemble from AMD's public Genoa blobs (`genoa/PSP/...`) + board APCBs (`onyx/...`):
cargo fbuild assemble --board amd-onyx --release --blobs /path/to/blobs
# Or extract blobs from a flash backup of the board:
cargo fbuild blobs --board amd-onyx --from flash-backup.bin --out /path/to/blobs
```

AMD publishes no firmware download for the Onyx; supply a flash backup of the
board as the donor for nightly bundles and the web assembler
([docs/distribution.md](../../../docs/distribution.md)).
