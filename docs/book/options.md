# Firmware options

Should a server turn itself back on after a power outage? That’s a decision for whoever runs the server. They shouldn’t need to recompile the firmware to change their mind.

In the [Web UI](build.md) we saw three choices for the AMD Ethanol-X: *Power off*, *Power on* and *Last state*. The same choices appear in the setup menu of CrabEFI, our UEFI services implementation co-designed with fstart. We’ll cover CrabEFI in more detail in the chapter on payloads.

Both interfaces are generic. The Web UI reads the board’s option descriptions from the release bundle, while CrabEFI gets them from fstart at boot.

![The Web UI shows three options for restoring power on the Ethanol-X.](web-power.png)

## Where do those choices come from?

The AMD chipset driver defines what the hardware can do. Here’s how it represents the three possible settings:

```rust,ignore
{{#include ../../crates/driver-amd/src/fch/tasks/env.rs:15:22}}
```

The platform already has a configuration field of this type. To let the user change it, the platform defines a **knob**. A knob describes one adjustable field, including how to read it and how to set it.

Here’s the definition for the SP3 platform. `Policy` is the configuration shared by SP3 boards. The last two lines of the definition connect the menu choice to the field the driver uses.

```rust,ignore
{{#include ../../crates/platform-amd/src/sp3/board.rs:13:23}}
```

The board decides which knobs to offer. For the Ethanol-X, the list of adjustable power settings is one item long:

```rust,ignore
{{#include ../../boards/amd/ethanolx/src/lib.rs:68}}
```

## How does the assembler know the default?

Notice what’s missing from the knob definition: the default value. We’ve already chosen it in the board’s configuration. If we wrote it down again for the menu, we’d have to remember to change it in both places.

The trick is to **run part of the firmware code on the build machine**. At boot, the firmware calls each knob’s getter to read a value from the machine’s configuration. At build time, `fbuild` compiles that same getter for the host and calls it on the board’s default configuration:

```rust,ignore
{{#include ../../crates/options/src/lib.rs:119:127}}
```

`C` stands for whatever configuration the knob operates on. For our power setting it’s the AMD platform’s `Policy`. The result, `Entry`, is the same for every driver: a description, a default and whether the option is available.

We’ll use the same trick again with ACPI. By supplying representative hardware data, we can run the firmware’s table builders on the host and check their output without booting a board.

`fbuild` writes the option entries into the bundle’s `manifest.json`. The Web UI reads the list to draw the form. If you choose *Power on*, the assembler writes `power_on_after_fail = 1` into the image’s UEFI variable store.

![The build host reads board defaults into the bundle. Firmware resolves the same options at boot and sends a CFR form to CrabEFI.](options.svg)

## How does CrabEFI get the same menu?

CrabEFI never sees the release bundle. At boot, fstart starts with the board’s configuration, accounts for the hardware it detects and applies saved values through each knob’s setter. If a combination fails validation, fstart drops the overrides for that set of options.

As it goes, fstart records which options were available, which values it used and why it rejected any overrides. It turns that report into a **Coreboot Form Representation (CFR)** record and hands it to CrabEFI. The setup menu can now explain why an option is unavailable on this particular machine, something the Web UI couldn’t know at assembly time.

![CrabEFI’s Firmware tab showing processor options and help for the selected setting.](web-crabefi.png)

*Try the [CrabEFI setup menu in your browser](https://arthurheymans.github.io/CrabEFI/). Press `F` for Firmware. The demo uses simulated settings.*

We use coreboot’s form format and, where possible, the same option keys and values. The two menus get their information at different times, but both come from the Rust definitions we used to configure the hardware.

## When options have to agree

Choosing what to do after a power failure is straightforward: it doesn’t interact with any other setting. PCIe lane bifurcation is harder to consider in isolation. On the Ethanol-X, four slots each have their own bifurcation knob, and individually legal choices can still produce a lane map the processor rejects:

```rust,ignore
{{#include ../../boards/amd/ethanolx/src/dxio.rs:191:202}}
```

Grouping related knobs into an `OptionSet` lets firmware validate the combined result before applying it. If the resulting lane map fails validation, fstart drops the overrides for the whole set and boots with the board’s defaults.

## Where are the overrides stored?

On the Ethanol-X, *Power on* lands in CrabEFI’s flash variable store, which firmware reads through the ROM window. On Intel platforms that start in Cache-as-RAM, early stages need settings such as console verbosity, stolen graphics memory and SATA mode before DRAM is available—and without a heap.

Those platforms keep overrides in a 64-byte window of battery-backed RTC CMOS. Because 64 bytes is tight, we only store what differs from the board’s defaults, keyed by a hash of the option name; setting an option back to its default deletes the record. If the battery dies or CMOS is cleared, the checksum fails and the board boots its defaults cleanly. During the build, the platform’s host plan checks that a board’s option names don’t collide and that every override still fits in those 64 bytes.
