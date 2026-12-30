# Describing hardware

Like coreboot and U-Boot, we want to support a wide range of machines in a single source tree. We’re designing fstart for hundreds of platforms and thousands of mainboards. At that scale, even a few lines of boilerplate per board become a maintenance problem. Change a default in the wrong place and you have a thousand copies to update.

## Where does a hardware description belong?

We divide it among three layers, according to what the hardware has in common.

- A **mainboard** is a particular product, such as a ThinkPad T480. Its description tells us which components are fitted, how they’re wired and which defaults to use for that product.
- A **platform** describes a combination of silicon that several products share. It brings together the right drivers and defines the configuration it expects from a board.
- A **driver** implements support for a hardware block, such as a memory controller. It defines the settings that block understands. A new chip that reuses the block can reuse its driver too.

![Two Lenovo boards select the same Intel platform. The platform uses the configurations defined by the Skylake and Sunrise Point drivers. The diagram shows where each lives in the source tree.](hardware.svg)

## What differs between two boards?

Take the memory slots on the two machines above. Each memory module has a small chip containing its **Serial Presence Detect (SPD)** data, which describes the module. The memory controller driver knows how to use that information. The address at which to find it depends on the board wiring.

Here’s the same field from the two board descriptions. Each row represents a memory channel. A zero means there’s no slot wired at that position.

```rust,ignore
// ThinkCentre M900 Tiny
{{#include ../../boards/lenovo/m900-tiny/src/profile.rs:79}}

// ThinkPad T480
{{#include ../../boards/lenovo/t480/src/profile.rs:88}}
```

Both boards pass their addresses to the same driver. Neither needs a separate implementation of memory initialization.

## Who checks the wiring?

On this Intel platform, the processor’s memory controller is part of what the code calls the `northbridge`. The platform requires at least one SPD address in its configuration. Its configuration constructor is a Rust `const fn`, so it can check that requirement while the compiler builds the board’s static configuration.

```rust,ignore
{{#include ../../crates/platform-intel/src/skylake.rs:24:28}}
```

Leave every address at zero and the build fails. Enter `0x51` instead of `0x52` and the build succeeds. The compiler can check the platform’s rules, but it can’t read the schematic.

The board can use `const fn` for its own checks too. On the T480, the reset line for the discrete GPU is wired to pin 22 of GPIO group E. The board uses this helper to check that the pin exists on its particular chipset:

```rust,ignore
{{#include ../../boards/lenovo/t480/src/gpio.rs:11:16}}

{{#include ../../boards/lenovo/t480/src/gpio.rs:22}}
```

Because `GPIO_GPU_RST` is a constant, an invalid pin triggers the `panic!` during compilation, not when someone boots the laptop.

## How do we avoid repeating defaults?

The Skylake driver defines a default policy for processor power limits. The T480 uses it unchanged. The M900 Tiny overrides just the short-term power limit. With the driver’s `Policy` type imported, that choice reads:

```rust,ignore
pub const PACKAGE_POWER: Policy = Policy {
    pl2_watts: core::num::NonZeroU16::new(65),
    ..Policy::NATIVE
};
```

The last line takes every other field from the driver’s default. If we add a setting with a sensible default, neither board needs to change. If we change an existing default, we need to consider every board that inherits it.

## Why describe hardware in Rust?

Rust’s type system lets a board use the driver’s configuration directly. As we saw with the power limits, the board can inherit a whole set of defaults and change one field. There’s no second configuration structure to keep in sync and no translation code to write.

These are the kinds of *zero-cost abstractions* that make Rust useful in firmware. In a `const` or `static` initializer, the compiler runs the configuration code at build time, including checks like the one on the SPD addresses. The firmware gets the result without having to run the constructor at boot. We can also compile support for a whole family of chips and let the optimizer and linker discard code the selected board never uses. More on that in [Building at scale](scale.md).

Coreboot’s `sconfig` turns `devicetree.cb` into C structures. U-Boot’s `dtoc` can do much the same for a device tree when building with `OF_PLATDATA`. For hardware known at build time, we get a similar result using the Rust compiler alone.

Early versions of fstart used Rusty Object Notation (RON) to describe boards. The files were short, but we still had to write and maintain a generator to turn them into Rust. We’d moved the complexity rather than removed it.
