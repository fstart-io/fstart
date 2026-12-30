# Talking to hardware

So far we’ve looked at how a board describes its hardware and how a platform orders the phases that initialize it. Somewhere below those calls, a driver has to read and write hardware registers. What does that look like in Rust?

## What does a register access look like?

Take one of the first things a firmware image does: bringing up a serial console so we can see what happens next. On an ARM machine with a PL011 UART, configuring 8-bit words, turning on the FIFO and enabling transmit and receive means writing specific bits into two memory-mapped registers:

```rust,ignore
{{#include ../../crates/driver-uart/src/pl011.rs:142:144}}
```

We use `tock-registers` to give each register’s bitfields Rust types. `LCR_H::WLEN::Bits8` can only be written to a line-control register; trying to pass it to `regs.cr()` is a compile error. Unlike a bare bitmask in C, the compiler checks that the fields belong to the register we’re modifying.

A small tool in the tree, `cargo ffmt`, keeps `register_bitfields!` blocks formatted with one field and one enum variant per line, so register definitions stay readable without hand-formatting.

## Who describes the registers?

Writing register definitions from a datasheet is tedious and error-prone. When a chip already has a maintained Rust Peripheral Access Crate (PAC) or Hardware Abstraction Layer (HAL), we don’t rewrite its registers at all. On ASPEED BMC platforms, for example, we use `aspeed-pac` and `aspeed-hal` directly rather than maintaining our own register structs. Only when no suitable crate exists do we define the registers ourselves.

## Why isn’t a volatile write enough?

Suppose a driver prepares a descriptor in RAM and then writes a hardware register to tell a device to read it. A volatile write (`write_volatile`) stops the *compiler* from reordering the two stores, not the *processor*. On weakly ordered CPUs, the device can still observe the register write before the RAM writes are visible.

For that reason, we wrap our register types with memory barriers around every access—the same belt-and-suspenders model used by coreboot and U-Boot. Rather than relying on code review to catch a stray `write_volatile` or unbarriered `tock-registers` type, we enforce this across the workspace with Clippy.

## What if a register isn’t memory-mapped?

Not every register sits in memory. On x86, legacy peripherals such as a serial port (COM1 at `0x3F8`) or an SMBus controller live in a separate I/O port space reached with dedicated `in` and `out` instructions.

Rather than falling back to raw `inb`/`outb` calls and manual bitmasks, we implement `tock-registers`’s `Readable` and `Writeable` traits for a small `PioRegister` wrapper (`crates/core/src/pio.rs`):

```rust,ignore
{{#include ../../crates/core/src/pio.rs:134:154}}
```

With those two traits in place, port-I/O registers get the exact same typed bitfield API as the memory-mapped UART above. A port-I/O UART can check `lsr.is_set(LSR::THRE)` or write `lcr.write(LCR::DLAB::SET)` without touching raw shifts, and larger port blocks like Intel’s I801 SMBus controller can be declared as a struct just like MMIO registers (`crates/driver-intel/src/southbridge/smbus.rs`):

```rust,ignore
{{#include ../../crates/driver-intel/src/southbridge/smbus.rs:46:59}}
```

The same trait pattern stretches one step further to index/data register pairs (CMOS, Super I/O, the x86 IOAPIC and AMD’s indirect SMN windows): a small `Indexed` wrapper selects the register index and then reads or writes the data register, so drivers express bitfield operations the same way regardless of how the bus reaches the hardware.

## What about data already in memory?

Hardware registers aren’t the only low-level data firmware touches. It also parses and patches binary structures already sitting in memory—like a Flattened Device Tree, which is always big-endian even when firmware runs on a little-endian CPU.

Instead of casting raw pointers or assuming alignment, we use `zerocopy` directly over byte slices:

```rust,ignore
{{#include ../../crates/fdt/src/lib.rs:22:36}}
```

Each field uses an explicit big-endian `U32`, bounds are checked when slicing the buffer, and patching `/chosen/bootargs` or `/memory` happens in place with no heap allocations.
