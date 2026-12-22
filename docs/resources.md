# Address ranges: who decodes what, and how it is checked

An address may have one decoder, and the OS must be told about it. This is how
fstart checks both for I/O ports and memory, and what it cannot check.

## One description

`fstart_pci::PciRoot` lists a root bridge's ranges once, each with a `PciRole`.
The PCI allocator, the host bridge's `_CRS` and the `PNP0C02` motherboard
device are all views of it. On Intel boards the rest is added in one place,
`platform-intel/src/pci.rs`, from the southbridge driver: its fixed BARs, its PM
and GPIO blocks, and the generic I/O windows it opens to LPC. An embedded
controller or a dock is behind such a window. The board lists the window once,
to have it opened, and need not reserve what is behind it. The ramstage allocates from the result. `fbuild check-acpi` builds the same
allocator on the host and compares the emitted tables with it.

## Proved

`cargo fbuild kani` proves these steps for all 64-bit bases, ends, sizes and
addresses:

| Step | Result |
|---|---|
| `window::outside` | A range without a hole keeps each address outside the hole, once, and no other. |
| `touches`, `hull` | Ranges that touch merge into their exact union. Others share no address. |
| `ResourceRange::slot` | A slot is in its free range, aligned, and the lowest that fits. No slot means none fits. |
| `fixed_bars_overlap` | True exactly if two valid fixed BARs share an address of one space. |

`PciRoot::new` and the allocator's pools apply these steps range by range. So
a range that is reserved is in no free range, and a range that is allocated was
free. That last step, from the proved arithmetic to the loops over the lists,
is by reading the loops. Kani runs out of memory on the lists themselves. The
bridge window search is not proved either: `PciEcam::validate_plan` checks its
result at boot, before any BAR is written.

## Checked on emitted tables

`cargo fbuild check-acpi` runs in CI for every board. ACPICA evaluates each
`_CRS` in the assembled namespace, so methods are covered and the decoder is
not fstart's encoder. A `_CRS` that is missing from the output, a descriptor
the check does not know, or a relocatable range is an error.

For every board with ACPI tables:

* Two devices do not claim one address. A motherboard device may reserve a
  range that holds a device's whole range, or nest with another reservation.
  It may not cover a device in part.
* A device claims every I/O port range the AML opens an operation region on.
* Two host bridges do not forward one address. A host bridge's windows contain
  devices, so a device inside one is no conflict.

For Intel boards, against the allocator:

* The host bridge has the platform's buses and describes exactly what it
  forwards. The motherboard device claims exactly what the chipset keeps.
* Chipset ranges, the southbridge's PM and GPIO blocks, its LPC windows and
  fixed BARs do not overlap.
* A device claims all of the PM and GPIO blocks, and neither covers another
  device's ports. The chipset decodes them, so a device below one is hidden:
  a 128-byte GPIO block at 0x480 hides the ELCR at 0x4d0.
* No ACPI device and no fixed decode is where the allocator may place a BAR,
  and everything it may use is in a window of the host bridge.
* A device claims all of every LPC window. The southbridge's motherboard device
  does, around the devices behind it.

## Assumed

None of this looks at hardware.

* The platform's list is right: each base and size is what the chipset
  decodes, and the registers were programmed with it. That needs register
  readback on the target.
* A decode nobody lists is not found: a device at a port no LPC window covers,
  or a window for generic memory.
* The memory map is a stand-in. Baselines use 2 GiB of RAM where the chipset
  bounds PCI memory by it. Ironlake, Haswell and Bay Trail use their driver's
  host value or have no window below 4 GiB.
* BARs the allocator places are known only at boot. The check covers where
  they may go, `validate_plan` where they went.
* Skylake reads which fixed BARs exist from the PCH, so its model has none.
* AMD baselines describe a made-up root bridge. Only the first list of rules
  runs. QEMU and device tree boards emit no ACPI tables of their own.
* Operation regions that a method opens while it runs, and those in memory, are
  not checked.
* `_STA` is not evaluated, so every device counts as present. A `_CRS` method
  that reads hardware gets what `acpiexec` simulates.
