<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logos/fstart-dark.svg">
    <img src="docs/assets/logos/fstart.svg" width="420" alt="fstart — PCB crab logo">
  </picture>
</p>

# fstart

A firmware framework in Rust with Rust board crates, fixed handwritten stage
flow, and step-based hardware initialization.

Supports RISC-V 64, AArch64, ARMv7, and x86. Boots Linux, UEFI (CrabEFI),
crabios, and coreboot payloads (SeaBIOS).

**Experimental.** Internals, APIs, and board formats may change without notice.

## Quick start

Install [Rust via rustup](https://rustup.rs/) and QEMU (on macOS, `brew install qemu`).
Run commands from the repository root so rustup selects the pinned nightly.
The `halt` payload boots without external payload files; look for
`ramstage: ready for payload` and exit QEMU with `Ctrl-A`, then `X`.

```bash
# Run a board in QEMU
cargo fbuild qemu --board qemu-riscv64 --payload halt
cargo fbuild qemu --board qemu-aarch64 --payload halt

# Build without running
cargo fbuild build --board qemu-riscv64 --payload halt

# Run QEMU boot tests with Nix-built guests and firmware
nix build .#boot-assets
cargo fbuild boot-test --assets result qemu-q35

# Assemble a signed firmware image (omitting --signing-key uses a throwaway key)
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -out signing.pem
cargo fbuild assemble --board qemu-riscv64 --payload halt --signing-key signing.pem
```

Other common commands:
- `cargo fbuild build-boards BOARD...` — build release stages and run board host tests.
- `cargo fbuild boot-test [--list] [--test NAME] [--logs DIR] BOARD...` — run QEMU boot scenarios.
- `cargo fbuild check-acpi [BOARD...]` — validate ACPI tables and address decode rules on the host with ACPICA (`iasl` and `acpiexec`); see [docs/resources.md](docs/resources.md).

`fbuild` runs on the host: if Cargo targets `wasm32-wasip1`, clear
`CARGO_BUILD_TARGET` or `build.target`. Building x86 firmware requires x86 ELF
tools; use RISC-V or AArch64 for the macOS quick start.
