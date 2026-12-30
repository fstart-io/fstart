# Payloads

Coreboot pioneered an idea we borrowed for fstart: separate the job of initializing the hardware from the decision of what to boot next. We call the program that takes over the **payload**.

For an appliance, we might put Linux in flash and start the kernel directly. On a laptop, I’d rather let my distribution update the kernel on disk without touching the firmware. I’d also like to boot an installer from a USB stick. For that, we can build fstart with **CrabEFI**, our implementation of UEFI services.

![Three x86 boot paths: Linux from flash, CrabEFI for EFI applications, or SeaBIOS for legacy boot.](payloads.svg)

## What does the payload need to know?

The platform has already worked out how much RAM is installed, which parts are reserved and what devices are present. It collects those facts in a Rust structure called `Description`. A **launcher** translates them into the form the payload expects.

Even when the payload is Linux, the handoff depends on the architecture:

- **x86:** We pass the kernel a block of boot parameters called the *zero page*. It includes the memory map and a pointer to the ACPI tables.
- **Arm and RISC-V:** On the boards we support, we typically pass a *flattened device tree* (FDT). This is a binary description of the machine. We can start with a tree supplied by the previous boot environment or load one from FFS, then update it with the memory we found and the kernel command line.

The processor may also need to change privilege levels. On RISC-V, for example, we can start OpenSBI in machine mode. It stays resident to provide services to software running in supervisor mode, including Linux. Its memory has to be reserved in the device tree.

## Why link CrabEFI into the last stage?

CrabEFI and fstart were designed together. Although we call CrabEFI a payload, we currently link it into the [last firmware stage](stages.md) as a Rust library. That lets us pass it something more useful than a description of a device: a working driver.

Consider booting from an SD card. On a PC, CrabEFI can discover storage controllers on the PCI bus. On many systems the SD or eMMC controller is built into the SoC and doesn’t show up on PCI at all. The platform knows where it is, how to turn on its clocks and which pins to use. It may have just loaded fstart from that very card.

![An EFI application uses UEFI Block I/O. CrabEFI calls the block device supplied by fstart, which uses the existing SD controller driver.](crabefi-io.svg)

CrabEFI and fstart each define a trait called `BlockDevice`. CrabEFI asks for blocks, while fstart’s driver reads at byte offsets. To bridge the two, fstart implements CrabEFI’s trait on a small adapter and passes CrabEFI a mutable reference to it.

The adapter borrows the existing driver. On Allwinner that’s `SunxiMmc`, which implements fstart’s trait and talks to the physical controller. The EFI bootloader sees an ordinary UEFI disk.

If we built the two programs independently, we’d have to agree on a binary interface (ABI) for calling back into the driver. Linking them together lets the Rust compiler check both sides of that interface. We only need to provide the standard UEFI interface to the EFI application.

The [setup menu](options.md) works on the same principle. We pass CrabEFI both the form describing the settings and access to the store that holds them.

## What about older PCs?

For now, we keep a small coreboot compatibility layer so we can run SeaBIOS on older x86 machines that need legacy BIOS support. It writes coreboot tables and starts SeaBIOS in 32-bit protected mode.

SeaBIOS normally looks for additional files in CBFS. We pass them in RAM instead, using an extra table record that our [SeaBIOS fork](https://github.com/fstart-io/seabios) understands. We may retire this shim as the need for legacy boot diminishes.
