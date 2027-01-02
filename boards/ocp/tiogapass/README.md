# OCP Tioga Pass

Experimental: two Skylake-SP sockets with a C621 PCH and an AST2500 BMC, on
Intel's FSP. It boots Linux from flash, and that Linux boots others with kexec.

The slot behind the second socket is untested, and its root port stays hidden
while it is empty: the FSP takes no lane layout for that socket. Riser IOU1 is
fixed to x8x8 (GPIO straps are not read yet). Of the payloads, only Linux has
been booted.

```sh
cargo fbuild assemble --board ocp-tiogapass --blobs DIR
```

`DIR` holds the FSP as `skylake-sp-fsp.fd`: FSP-T, FSP-M and FSP-S in one
file, with FSP-T linked to `0xffef0000`. FSP-M and FSP-S are placed inside each
slot's FFS and rebased in place at assembly time. fstart does not ship it. The
FIT needs the CPU microcode (`3rdparty/intel-microcode/`).

FSP-T runs before cache-as-RAM and before the bootblock can verify anything, so
it stays fixed in immutable RO beside the reset prolog. The bootblock verifies
FSP-M in place from the selected slot's authenticated FFS before calling
`FspMemoryInit`, and the ramstage verifies FSP-S in place from the mounted slot
FFS before calling `FspSiliconInit`.

The output is the whole 32 MiB flash; write only its upper half, the BIOS
region, over the board's own descriptor and ME.

The console is the BMC's virtual UART at 0x3f8 (57600 8N1), which OpenBMC shows
with `obmc-console-client`. POST codes on port 0x80 cover the time before it.
