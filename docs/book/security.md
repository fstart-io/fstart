# Security

A signature is only as useful as the code that checks it. If we put the firmware, the verifier and the public key on the same replaceable SD card, someone who replaces the card can replace all three.

## Where does trust start?

Consider an Allwinner board booting from SD. The boot ROM checks the eGON checksum we saw in [Platforms and drivers](platforms.md). That catches corruption. It doesn’t establish who supplied the first stage. Without an independently trusted first step, signing the rest of the image can’t give us verified boot from reset.

On a board with hardware write protection, we can put the first stage and its trusted public keys in a protected region of flash. That region is our **root of trust**. We can replace the writable firmware without giving the update permission to choose its own verification key.

![RO verifies the signature in the selected slot. Each slot has its own boot root, manifest and file digests.](security.svg)

RO doesn’t need to know the digest of a future release. It knows which public keys may authorize one. Each slot carries its own signed boot root, so installing a new release in B doesn’t require changing RO or A.

We also plan to support hardware roots of trust such as Intel Boot Guard and AMD Platform Secure Boot. On appropriately provisioned systems, the silicon can authenticate the initial firmware before handing it control.

Hardware can also help with **recovery**. Some ASPEED systems can switch to an alternate boot flash when a watchdog expires. We want to support that alongside fstart’s [software A/B selector](flash.md). Choosing another flash chip and authenticating its contents are separate jobs.

## What does fstart verify?

The protected first stage checks the signature on the **FFS boot root**, the image family and the minimum security version. The boot root is a signed record in the image, not the root of trust. It gives us expected digests for early stages and the FFS manifest. The manifest supplies digests for individual files and segments.

For a compressed stage we check two digests. The first covers the bytes we feed to the decoder. The second covers the bytes it produces.

```rust,ignore
read(media, descriptor.offset, scratch)?
    .verify::<Sha256>(&descriptor.stored_digest, LoadError::StoredDigest)?
    .measure(measurement)
    .decompress(codec, compression, output)?
    .verify::<Sha256>(&descriptor.loaded_digest, LoadError::LoadedDigest)?
```

This is the [typestate pattern](initialization.md) again. We can’t call `decompress` on the unverified input. Once we’ve checked the bytes, the decoder reads that same buffer rather than fetching a second copy from flash. Decompression produces a new buffer, so we verify it again.

## What did we actually boot?

Two firmware releases can both have valid signatures. **Measured boot** lets us distinguish them. Each measurement extends a digest into a Platform Configuration Register (PCR) in the Trusted Platform Module (TPM). The new value depends on both the previous value and the new digest, so the order matters.

Here’s an actual [fstart CI boot](https://github.com/fstart-io/fstart/actions/runs/50014226994) on QEMU Q35 with a software TPM 2.0. fstart starts the event log, CrabEFI continues it, and GRUB and Linux add their own measurements. The OS reads the final PCR values. Our test replays the log and checks that it arrives at the same values.

| PCR | What contributed on this boot | SHA-256 prefix |
|---|---|---|
| 0 | fstart version, firmware stage and SMM code | `8f47baed5d826d75` |
| 1 | EFI handoff tables | `8814330e1bedf50b` |
| 2, 3, 6 | Separator only | `3d458cfe55cc03ea` |
| 4 | EFI applications and launch events | `6aa3e769286fd8a8` |
| 5 | GPT partition table and exit from boot services | `84feb5a43ef012a6` |
| 7 | UEFI Secure Boot policy variables | `65caf8dd1e0ea7a6` |
| 8 | GRUB commands | `006986b13ceb5f8b` |
| 9 | Files loaded by GRUB and Linux boot events | `902430c36cbdd0c2` |

## Can we predict a PCR value?

Traditionally, we boot a known-good system and read the PCRs from the TPM. If we know what will be measured and in what order, we can predict those values before booting. We plan to add tooling for this in fstart.

## When does an old signature stop being enough?

A previous release still has a valid signature after we fix a security issue. With TPM-backed rollback protection, we can raise the minimum security version the machine will accept.

On an A/B system we must keep the previous version eligible while its replacement is on trial. The read-only firmware raises the minimum to the lower version of the two slots, and only once both have booted well. So it never refuses a slot that is still our fallback.

## Where does UEFI Secure Boot fit in?

The firmware signing key authorizes fstart firmware. Once [CrabEFI](payloads.md) takes over, its Secure Boot policy determines which EFI applications it will start. You can update your distribution’s bootloader without giving the distribution permission to replace your firmware.
