# Tyan S5549

S5549GM4NE-D43-4F: Xeon D-2100 (Skylake-D) with its PCH, AST2500 BMC.

Untested on hardware. It uses the FSP of the [Tioga Pass](../../ocp/tiogapass),
which is for Skylake-SP. Nobody has shown that it trains a Xeon D's memory.

```sh
cargo fbuild assemble --board tyan-s5549 --blobs DIR
```

`DIR` holds `skylake-sp-fsp.fd`, as the Tioga Pass README describes.

Write only the upper half, the BIOS region. The lower half has the ME and the
X722's MAC addresses, which belong to the one board.
