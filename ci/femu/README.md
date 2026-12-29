# Booting the nightly distribution in femu

The `femu` CI job runs [`tools/femu-test`](../../tools/femu-test/src) on
Linux x86-64 against published nightly bundles without rebuilding firmware.
Use a trusted distribution: the runner executes its bundled `fbuild`.
No vendor images or physical devices are needed.

From the fstart root, with the distribution in `target/distribution` and
`femu` built at the revision pinned in [nightly.yml](../../.github/workflows/nightly.yml):

```sh
nix build .#femu-assets --out-link target/femu-assets
cargo +stable build --release --locked -p femu-test -p fstart-image-build \
  --bins --example amd-parity-donor --example femu-s4056
target/release/femu-test --distribution target/distribution \
  --femu-dir ../femu/target/release --assets target/femu-assets
```

`--femu-dir` must contain `femu` and `examples/with-ifd`. Cases run in parallel
and write logs to `target/femu-logs` (override with `--logs DIR`). See
`tools/femu-test/src` for the full list of board cases and assertions.

## Limitations and safety

- **Never flash the test images.** `amd-parity-donor` and `femu-s4056` build
  inert donors/inputs; X61 and X220 `.pflash` files contain erased bytes
  outside BIOS and `with-ifd` supplies only minimal descriptor/BIOS bounds (no
  ME, GbE, or vendor permissions).
- femu models the AMD PSP handoff with RAM ready and answers IPMI with its BMC
  model; it does not execute PSP firmware, train host DRAM, or run host and BMC
  ELFs together.
- On X61, the ICH8 driver does not yet set `HSFS.FLOCKDN` or `GCS.BILD` at
  handoff (reported as a warning, not a failure).
- `ddr2.hex` is the first 64 bytes (with checksum) of a 1 GiB Kingston
  `9905293-014.A00LF` DIMM from an X60 (`0x50`, full 256-byte SHA-256
  `048e587645c9b78346b727c6dcde3913819e1e034fcd73ae1e961429a34d5244`,
  zero-filled past byte 64). X220 uses the Slippy Hynix `HMT425S6AFR6A` SPD.
