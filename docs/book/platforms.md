# Platforms and drivers

A platform has two jobs in fstart. On the build machine, it tells **fbuild** how to construct an image for a family of machines. On the target, it coordinates the **drivers** that initialize the hardware. Both jobs start from the same mainboard description.

## Building an image

Mainboards built around the same silicon usually share the same boot requirements. We describe those requirements once in the platform. Here are three examples:

![Intel platforms place host firmware in the BIOS region, AMD platforms package generation-specific PSP firmware, and Allwinner platforms prepare a checksummed boot image.](platforms.svg)

- **Intel:** From the ThinkPad X61 to the T480, the same rule applies: place the host firmware in the BIOS region defined by the Intel Flash Descriptor (IFD).
- **AMD:** Include the Platform Security Processor (PSP) firmware for the processor generation the board supports.
- **Allwinner H3:** Add the eGON header and checksum the boot ROM expects.

### How does fbuild know which recipe to use?

The board names the dependency that supplies its build plan. Here’s the relevant line from the AMD Ethanol-X board’s `Cargo.toml`:

```toml
{{#include ../../boards/amd/ethanolx/Cargo.toml:13}}
```

For the ThinkPad X200 the dependency is `fstart-platform-intel`. The build tool makes the same call in both cases. It compiles a small program for the host, with the selected crates available as `platform` and `board`. The program’s main job is this call:

```rust,ignore
platform::Plan::<board::Board>::emit(&selection);
```

The platform supplies `Plan`. The mainboard supplies `Board`. The selection comes from the command line and includes choices such as the payload. The `HostPlan` trait defines what fbuild expects back: a description of the stages to compile and the steps to assemble the image.

Adding another H3 board doesn’t require teaching fbuild about eGON again. The board selects `fstart-platform-sunxi` and inherits that recipe.

## Reusing and coordinating drivers

A driver knows how to operate a hardware block. The platform knows which blocks are present and how they need to work together. The size of a block depends on the hardware. Sometimes the boundary is a link between two chips on a mainboard. Sometimes it’s between two parts of the same die.

### Intel: coordinating two chips

On the ThinkPad X61 and X200, the memory controller is in the *northbridge*. The *southbridge* handles peripherals such as USB and SATA. The two chips communicate over a link called DMI. We need to program both ends before we can expect the link to finish negotiating.

The Intel platform defines two driver roles, `Northbridge` and `Southbridge`. Each chipset pairing supplies concrete Rust types for those roles. These lines come from the [X200’s platform](https://github.com/fstart-io/fstart/blob/4e4a2887/crates/platform-intel/src/gm45.rs#L578):

```rust,ignore
type Northbridge = IntelGm45;
type Southbridge = IntelIch9;
```

The X61 uses `IntelGm965` and `IntelIch8` instead. Both pairs implement the same driver interfaces, so the platform can use the same sequence after memory training:

```rust,ignore
{{#include ../../crates/platform-intel/src/bootblock.rs:385:388}}
```

![The platform asks the southbridge to prepare its end, the northbridge to configure the other end, then the southbridge to check negotiation.](dmi.svg)

The southbridge can’t wait for negotiation to finish in the first call. The northbridge hasn’t had its turn yet. The driver owns the register accesses and polling loop. The platform owns the dependency between the two chips.

### AMD: reusing blocks within a chip

On AMD server processors, an I/O die contains several hardware blocks that evolve independently. One is the **Data Fabric**, which routes traffic between processors, memory and I/O. Another is **NBIO**, which provides PCI Express root bridges. We organize the drivers around those blocks and their revisions.

Rome and Milan share enough of the I/O die design to use one platform recipe. Here are the two definitions:

```rust,ignore
// crates/platform-amd/src/rome.rs
{{#include ../../crates/platform-amd/src/rome.rs:12}}

// crates/platform-amd/src/milan.rs
{{#include ../../crates/platform-amd/src/milan.rs:12}}
```

`Iod` is the shared recipe. `Ssp` and `Gn` identify the silicon variants. When the [platform initializes the Data Fabric](https://github.com/fstart-io/fstart/blob/4e4a2887/crates/platform-amd/src/iod/silicon.rs#L288), it collects the memory configuration for each socket, then passes it to the driver implementation for that variant.

![Rome and Milan share the I/O die recipe. The platform selects the SSP or GN Data Fabric implementation and uses shared NBIO code.](silicon.svg)

If a register moves, the new address belongs in the driver. If the programming sequence changes, the driver can provide a revision-specific function. If another block now has to run first, that’s a change to the platform recipe.

### What if we don’t know which CPU is installed?

On the ThinkPad X200 the chipset is soldered to the board. On the Tyan S8030 you can install either a Rome or a Milan processor. We want one firmware image that boots with either CPU.

Here’s where the S8030 chooses between them. The platform identifies the CPU at boot and returns an `id` whose Rust type tells us which generation we found.

```rust,ignore
{{#include ../../boards/tyan/s8030/src/bin/stage.rs:18:24}}
```

Both branches call `flow(id)`. The type of `id` tells the compiler which drivers to use. We write the sequence once and let Rust specialize it for each processor. Where C might use a table of function pointers, the compiler can resolve these calls directly and optimize away unused code.
