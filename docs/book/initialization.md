# Hardware initialization

Every board built on a given platform has a core sequence of initialization steps to run. The interesting part is what happens *between* those steps. One board may need to turn on a power rail before a device is accessible. Another may have the rail wired permanently on.

We want to write the common sequence once, leave room for board-specific work and still be able to check that a board hasn’t skipped a required step.

## Who controls the sequence?

The platform divides initialization into **phases**. It implements each phase and defines which phases can follow it. The mainboard calls them from the `main` function of each firmware stage, in `boards/<vendor>/<board>/src/bin/`. Between calls, control is back with the board.

A *stage* is a separate executable. A *phase* is a step within it. Different platforms need different steps. On QEMU’s AArch64 virtual machine, for example, RAM is available at entry. On the Intel machines from the [previous chapter](platforms.md), getting RAM working is a large part of the first stage, the **bootblock**.

## One platform sequence, two mainboards

The ThinkPad X200 and X61 both need to connect a shared bus to the memory modules so the firmware can read their SPD data. Afterwards they switch the bus back to a small memory chip called an EEPROM. On the X61, a clock generator sits on the same branch as the memory modules. On a cold boot we need to program it before switching away.

![The X200 and X61 run the same Intel phases. Both switch the bus before and after memory initialization. The X61 also programs its clock generator before reconnecting the EEPROM.](initialization.svg)

Here’s the part of the X61 bootblock where the two boards differ. `bb` holds the platform state. The board borrows the platform’s bus controller through `bb.smbus()` to program the clock generator. It skips that operation when resuming from sleep.

```rust,ignore
{{#include ../../boards/lenovo/x61/src/bin/bootblock.rs:30:37}}
```

On the X200 the clock generator call is absent. Neither the shared Intel code nor the X200 needs to know that the X61 has a clock generator on that bus.

## How does the platform enforce the order?

Look again at `bb.train_memory().post_dram()`. The first call trains the memory controller. The second completes the chipset setup we saw in the previous chapter. Both return a bootblock, but the **type changes at each step**.

| Call | State required | State returned |
|---|---|---|
| `train_memory()` | `Console` | `Trained` |
| `post_dram()` | `Trained` | `Dram` |
| `load_postcar()` | `Dram` | Transfers control to the next stage |

The last row is the important one. The platform defines `load_postcar()` only for a bootblock in the `Dram` state. Try leaving out the chipset setup:

```rust,ignore
// Won’t compile: Trained has no load_postcar() method.
bb.train_memory().load_postcar()
```

Each transition takes ownership of the old value, so the board can’t keep using it to train memory a second time either. This way of representing a state machine in Rust’s type system is called **typestate**.

The platform enforces the sequence it knows about. The compiler would still let us omit the X61’s clock generator call. That requirement belongs to the board.

## Two ways to express a state machine

One idea we kept from coreboot is to divide initialization into well-defined states. What differs is how you find out which code runs at each transition.

In coreboot’s **ramstage**, a driver can register a callback to run on entry to a state or on exit from it. That’s convenient when several independent drivers need to do something just before device initialization. Each driver registers its own function without having to edit the common boot sequence.

![At link time, coreboot collects callback registrations from several modules. At boot, ramstage schedules the callbacks at the requested state boundaries.](callbacks.svg)

There’s a neat linker trick behind this. The `BOOT_STATE_INIT_ENTRY` macro puts a pointer to each registration in a section called `.bs_init`. The linker script collects those pointers into a list. At boot, ramstage walks the list and schedules the callbacks. To see everything that runs on a particular board, you need to know which registrations made it into the build.

In Rust, we can keep the state machine and express the transitions as ordinary function calls. The platform’s types tell the compiler which calls are legal next.

That’s a natural fit for Rust and easier for us mere mortals to follow. If I want to know what happens next, I can read the next line in the board’s `main`. If I want to know how it works, I can ask `rust-analyzer` to jump to the definition. Neither of us has to figure out what the linker put in a table.
