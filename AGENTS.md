# AGENTS.md — fstart firmware framework

## Code I don't like
- Use an existing register block or `fstart_core::mmio::MmioWindow` for mapped regions instead of reinventing MMIO helpers. Put register definitions and programming sequences in the driver that owns the hardware, not in each platform that uses it.
- Quick solutions in the wrong dir. So we have drivers, platforms and mainboards. Think deeply about the reusability of the scope. See what is already out there as example first
- Use `fstart_pci` (`EcamDevice`, `ConfigRegister`) for config registers and capability walks. Pass `&pci`; do not clone a backend or wrap its accessors. Put new config backends in `crates/pci`.
- Cargo features per SoC or per IP version in drivers. Drivers build every block; the platform and the board pick what is linked. AMD: see `docs/amd-structure.md` (IP blocks in driver-amd, SoCs in platform-amd).

## Register formatting
Formatting a `register_bitfields!` block is not a hand job: run `cargo ffmt --fix` (`tools/ffmt`), which puts one field and one enum variant per line. CI runs `cargo ffmt --check`.
What it cannot know is the comment: name each register's offset and width (or its SPD byte) in a doc comment.

## Code I do like
- Prefer an existing PAC (Peripheral Access Crate) and/or HAL (Hardware Abstraction Layer) for the hardware over defining registers or drivers ourselves. Reuse these directly rather than rewriting them with tock-registers or adding boilerplate wrappers.
- When no suitable PAC or HAL is available, use tock-registers to define registers and per-register bitfields.
  This is not only for MMIO registers. For mailboxes or staged offset + data writes (common in Super I/O), implement the tock-registers access traits so the same register definitions and bitfields can be used.

## Verifying a change
- `cargo fbuild verify` before asking for review: formatting, Clippy, host tests and `fbuild checks`, as CI runs them.
- `cargo fbuild verify full` when you touch `unsafe`, SMM, the FFS/loader path or anything with a Kani proof: it adds `fbuild miri` and `fbuild kani`.
- `cargo fbuild fuzz` when you change a parser of user input (donor images, AMD directories, APCBs, device trees); add a target under `fuzz/` for a new one.
- The boards you touched: `cargo fbuild build-boards BOARD...`, then `cargo fbuild boot-test BOARD...` for those QEMU boots.
