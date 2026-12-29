# ADLINK Ampere Altra Developer Platform

fstart takes the place of EDK2 as BL33. Ampere's TF-A, which trains the DRAM,
the management processors' firmware and the board's settings stay the ones in
your board's flash.

Read the whole 32 MiB flash with an external programmer, with the board off.
Read it twice, compare, and keep a copy: it is also what brings the board back.

```sh
cargo fbuild assemble --board adlink-alva --release --payload uefi \
  --input flash=dump.rom
```

`adlink-alva.rom` is an image of the whole flash for that one board. TF-A only
starts a signed BL33. Without `--signing-key` the build signs it with a key it
does not keep. With one, use an RSA key of at most 4096 bits.

| Flash | Content |
| --- | --- |
| `0x000000..0x600000` | as in the dump: variables, TF-A, board settings |
| `0x600000..` | fstart and its certificate, in a FIP |
| the rest | erased |

UEFI variables set before the OS starts are kept in the flash. If TF-A offers no
place for them, the log says so and they last until a reset. The OS can read
variables but not set any that should last: that returns an error.
