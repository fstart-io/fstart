# Firmware storage and updates

## Where is everything in flash?

Each **fstart firmware filesystem (FFS)** image has its own **manifest**, called the *directory* in the source code. It lists the files in the image, their locations and their digests. Each file can have several segments. The manifest records where to load each segment and whether it’s uncompressed, LZ4 or LZMA.

The write-protected region (**RO**) contains a complete recovery image. The slot table in RO tells us where the writable images start.

![The RO recovery image and writable slots A and B each contain a signed boot root and a manifest. Arrows connect manifest entries to their files.](boot-root.svg)

Offsets are relative to the slot, so the same signed update can go into A or B. With **RO/A/B**, we can try an update while keeping the previous image. With **RO/A**, we save flash space and rely on RO for recovery.

## How do we install an update?

For the first installation, we assemble a full ROM image. On some machines we need an external programmer to write it. Once fstart is installed, we can replace just the writable firmware and leave RO and the machine’s settings alone.

Both fbuild and the Web UI can produce a writable slot image or package it in a UEFI capsule. The difference is who writes the flash:

- **Direct in-band update.** On Linux, `fbuild update` checks the slot image against the running firmware's ACPI update table. With `--apply` it writes the inactive slot through the machine's flash controller.
- **UEFI Capsule-on-Disk.** The OS places a signed update package on the EFI System Partition and requests an update. On reboot, CrabEFI checks the capsule and installs it. The OS never needs write access to the firmware regions.

With **RO/A** there is no inactive slot while A runs. On a protected machine, run `fbuild recover` in Linux to request RO once. Reboot to deliver the capsule, or start Linux from RO and install the raw update there. A normal reset after recovery tries the new A. If you did not install anything, it returns to the old A.

## When do we lock the flash?

On supported Intel controllers, RO programs a protected range and locks the controller configuration before entering a slot. The running firmware checks the protection again before offering field updates. It closes its own writer before handing control to external code. **A and B remain writable from Linux.** The variable store has a separate policy.

An OS with flash access can erase both slots. RO must be able to recover without either of them. A signature keeps the OS from inventing a release, but only a rollback floor can rule out a previously signed one.

Slot boot and protected installation are separate capabilities. The AMD ROM mapping alone does not establish write protection through the SPI command engine. A system without verified protection can boot signed images and confirm a working slot without offering field updates. QEMU emulates installation without hardware protection.

## What if the update fails?

Suppose we’re running A. CrabEFI writes B and reads it back. Its signed boot root goes in last, so a power cut leaves no half-written image that looks complete. A valid signature doesn’t guarantee that B can initialize memory, so RO counts each attempt **before** starting B.

![RO records each attempt before trying B. Confirmation selects B; exhausting the attempts sends the machine back to A.](trial.svg)

Slot selection never writes flash. On x86, RO counts the attempts in battery-backed CMOS, three for each new image. If B hangs on every attempt, RO falls back to A. If the count is lost, RO starts A, which has already proved that it works. With RO/A, it boots the recovery image instead.

Once the trial reaches CrabEFI’s confirmation point, the running firmware writes a small **mark** into B’s first sector. RO starts the slot that was marked last. Until then, rollback protection must still allow the working version in A.

## Why keep the metadata together?

The signed boot root gives the manifest’s offset, length and SHA-256 digest. We copy the manifest into RAM, verify that copy and use it for subsequent lookups. Even if flash changes afterwards, we’re still using the metadata we checked. The loader verifies file contents separately.

In coreboot, the flash map (**FMAP**) gives the offset and size of each named region. On the UP Squared, the RO/A/B layout puts a separate **coreboot filesystem (CBFS)** in each of the three firmware regions.

![Three FMAP entries point to the RO, A and B filesystems. Each writable image has its own verification block.](fmap.svg)

Inside one CBFS region, the files form a chain. There’s no explicit pointer to the next header. We calculate its address from the current file’s data offset, length and alignment.

![Looking for data.vbt: skip the stage and payload by jumping from header to header, then read the VBT bytes.](cbfs.svg)

On memory-mapped flash, we could walk that chain directly in assembly. On many Arm systems the boot medium isn’t memory-mapped. We have to ask a storage controller to read each successive header before we know where to look next.

To compute the CBFS metadata hash, coreboot walks all the headers and attributes. It can then cache the verified records in RAM. In fstart we don’t need the assembly walk, so we store the metadata together, in the form we want to use in RAM.
