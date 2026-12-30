# Building and distributing firmware

If you want to run fstart on your machine, you shouldn’t have to set up a firmware development environment first. You should be able to pick your board in a browser, configure it and download an image ready to flash.

That goal shaped how we designed **fbuild**, our build tool. We split the work into two parts: **compiling** firmware for a board and **assembling** an image for a particular user. We can do the first part once and let everyone do the second on their own machine.

## What do we build every night?

Our nightly workflow on GitHub Actions uses fbuild to compile the firmware stages for each board and payload we publish. The platform supplies the build plan, including which stages the board needs, where they run in memory and how to assemble the image.

We publish the compiled stages, redistributable files and assembly instructions together as a **bundle** on GitHub Releases. The bundle also describes the settings the user can change and any files they need to supply.

![GitHub Actions publishes bundles every night. Users choose a board and configure it in the Web UI. The browser combines the bundle with local inputs using the same Rust assembler as the command line.](build.svg)

## Why not just publish a finished image?

We can, but two people with the same board may want different settings and different signing keys. A bundle lets both start with the same compiled firmware and make those choices themselves.

![The fstart Web UI showing the Ethanol-X and Onyx boards in a nightly release.](web-boards.png)

Take the AMD Ethanol-X. We can’t redistribute the firmware for its Platform Security Processor, so the [Web UI](../../build/) asks for a vendor BIOS—or offers a verified link to the vendor’s own download—and extracts the parts it needs locally.

![The Ethanol-X assembler asks for a vendor BIOS and offers a choice of signing key.](web-inputs.png)

You can rekey the image with your own firmware signing key or create one in the browser. Keep that key if you want to sign matching updates later. Neither the private key nor the vendor BIOS leaves your machine.

You can also choose how the board splits its PCIe lanes or what it does when power returns after an outage. These settings go into the image without recompiling the stages.

![Firmware settings for Ethanol-X, including console verbosity, power recovery and PCIe lane configuration.](web-options.png)

## What if we already have a copy of the flash?

On an Intel machine, the BIOS is only one region of the SPI flash chip alongside the Flash Descriptor, Management Engine and Ethernet firmware. Most people don’t want to rebuild those regions from scratch; they want to replace the BIOS while leaving the rest of the chip alone.

If you give the assembler a full backup of your flash, it checks that the backup’s layout matches the board, splices the new BIOS region into a fresh output file and leaves every other byte—and your original backup—untouched.

Before assembling any image, the assembler also checks every bundle member against the digests in `manifest.json` and writes a report recording the hash of every input and output, so you can trace exactly what went into the file you flash.

## What runs in the browser?

Rust supports **WebAssembly** as a compilation target. We compile the same Rust assembly code for the command line and the browser. The Web UI supplies files in memory instead of reading them from disk. It doesn’t need its own implementation of the flash layout, FFS or signing.

## How does this compare with U-Boot?

U-Boot’s [binman](https://docs.u-boot.org/en/latest/develop/package/binman.html) also separates packaging from compilation. It reads a layout from a device tree and places the compiled components where the hardware expects them.

In fstart, the platform computes the layout in Rust. We ship the resulting assembly plan alongside the binaries so the owner can finish the image without checking out the source tree. We maintain one assembler for both the command line and the Web UI.
