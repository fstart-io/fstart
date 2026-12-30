# Describing the machine to the OS

ACPI, device trees and SMBIOS are standard interfaces between firmware and the operating system. We use the same formats as other firmware projects. Where fstart differs is in how we produce and test them.

For **SMBIOS**, we assemble an inventory from board information and what we discovered at boot. For a **flattened device tree (FDT)**, we often start with a tree supplied by the previous boot environment or packaged in FFS. We patch it in place with information such as the memory size and kernel command line.

**ACPI** is particularly interesting because some of its tables contain programs the operating system will execute.

## Traditional ACPI tooling

In coreboot and EDK II, a common way to build the **DSDT** (Differentiated System Description Table) is to write ACPI Source Language (ASL), run it through the C preprocessor (CPP), then compile the result to ACPI Machine Language (AML) with `iasl`. Additional tables called **SSDTs** can extend the same namespace.

For example, the ThinkPad X200’s embedded controller reports a brightness-up key press as event `_Q14`. The method that increases the brightness belongs to the graphics device. In coreboot, the board supplies the path to that method and the shared embedded controller code calls it. CPP brings the two files together through `#include` directives:

```c
// Board: dsdt.asl
#define BRIGHTNESS_UP \_SB.PCI0.GFX0.INCB

// Shared embedded controller: ec.asl
Method (_Q14, 0, NotSerialized)
{
    BRIGHTNESS_UP ()
}
```

By the time `iasl` sees the method, CPP has replaced `BRIGHTNESS_UP` with the full path. The board supplies the name, and the shared code handles the key press. For information that only becomes available at boot, coreboot can also generate AML from C using `acpigen`.

## Writing ACPI inline in Rust

In fstart, ACPI methods live in the driver’s Rust source, right next to the code that decides whether to include them. Take the physical wireless switch fitted to some ThinkPads. The OS can read its position by calling an ACPI method named `WLSW`. On a model without the switch, we leave the method out entirely.

Here’s the code from the Lenovo embedded controller driver:

```rust,ignore
{{#include ../../crates/driver-lenovo/src/h8_acpi.rs:127:136}}
```

Both `if` statements are ordinary Rust. The first decides whether to add `WLSW`; the second adds a separate set of battery methods. The `acpi_dsl!` macro encodes the switch method as AML at compile time. The driver appends those bytes when it builds the table.

The `Return` belongs to the ACPI method. It runs when the OS asks for the switch position, so it reads the **current** state from the controller’s `GSTS` bit, not the position we saw at boot.

### Using a Rust value inside an ACPI method

Back to the brightness key. The platform already supplies the ACPI path of its integrated graphics device as `N::IGD`. Here’s the ThinkPad driver’s brightness code, shortened to show just the brightness-up method:

```rust,ignore
let brightness = acpi_dsl! {
    Scope("\\") {
        Method("BRTU", 0, NotSerialized) {
            If (CondRefOf(#{const path 4 N::IGD.child("INCB")})) {
                #{const path 4 N::IGD.child("INCB")}();
            }
        }
    }
};
let mut aml = crate::h8_acpi::dsdt_aml_with_brightness::<N>(h8, &brightness);
```

The expression between `#{` and `}` brings Rust into the ACPI fragment. Rust appends `INCB` to the graphics path at compile time. The macro encodes the resulting four-part name where CPP previously substituted text. When the OS runs the method, `CondRefOf` checks that the graphics method exists before calling it.

## Who owns this address range?

Consider the chipset’s ECAM configuration window. If the PCI allocator accidentally assigned that range to a device BAR, or if ACPI told the OS that the root bridge forwards it to PCI devices, the machine would fall over. Conversely, a normal PCI memory window *should* be forwarded in `_CRS` and handed out to devices, while a TPM on LPC is forwarded yet kept by firmware as a `PNP0C02` motherboard resource.

Writing those three views separately—what the bridge forwards (`_CRS`), what the PCI allocator may assign, and what firmware reserves as `PNP0C02`—invites drift. In `fstart-pci`, a root bridge declares each range once with a `PciRole`:

| Role | Forwarded (`_CRS`) | PCI allocator | `PNP0C02` resource | Example |
|---|---|---|---|---|
| `Window` | Yes | Yes | No | PCI device BAR space |
| `Forwarded` | Yes | No | No | Broad decode covering fixed devices |
| `Fixed` | Yes | Never | No | Fixed decode with its own ACPI device |
| `Kept` | Yes | Never | Yes | TPM on LPC |
| `Own` | Never | Never | Yes | Chipset ECAM window |

Ranges may overlap, which is why `Forwarded` and `Fixed` both exist even though their table rows look identical. Putting a `Window` inside a `Forwarded` range gives PCI devices their slice of a broader decode. Putting a `Fixed`, `Kept` or `Own` range inside a `Window` carves a hole out of the allocator automatically—with `Fixed` leaving the range to its own ACPI device instead of emitting a conflicting `PNP0C02` claim, and `Own` removing chipset-owned ranges from `_CRS` as well.

## Why we still use `iasl`

`iasl` is the industry-standard ACPI compiler and disassembler. We want to keep its checks even though we no longer need it to generate our AML.

Consider the wireless switch again. One fragment defines `GSTS` and another reads it. Checking either fragment in isolation tells us little about whether those names resolve when the board and driver contributions come together.

![The same Rust builders assemble ACPI tables at boot and on the development machine. On the host, iasl and acpiexec check the assembled tables.](tables.svg)

We use the same trick as in [firmware options](options.md): run the firmware’s Rust code on the build host. The ThinkPad driver’s [unit test](https://github.com/fstart-io/fstart/blob/4e4a2887/crates/driver-lenovo/src/h8_acpi.rs#L1780) builds the AML twice, with and without a wireless switch, and checks that `WLSW` appears only in the first case.

To check complete table sets, we supply representative hardware configurations to the platform builders:

```sh
cargo fbuild check-acpi
```

For each configuration, `fbuild` checks the table layout and checksums, asks `iasl` to disassemble and recompile the AML, then loads the tables together in `acpiexec`.

This gives us an independent check on the output of our own AML encoder, including the parts the firmware puts together at boot.
