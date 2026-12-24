# OCP Tioga Pass

Experimental: two Skylake-SP sockets with a C621 PCH and an AST2500 BMC, on
Intel's FSP. The bootblock runs FSP-T and FSP-M, which train both sockets'
memory. The ramstage runs FSP-S and gives the PCI devices behind all eight root
bridges their resources. It stops there: the other processors, SMM and ACPI are
not implemented, so it boots no payload.

```sh
cargo fbuild assemble --board ocp-tiogapass --blobs DIR
```

`DIR` holds the FSP as `skylake-sp-fsp.fd`: FSP-T, FSP-M and FSP-S in one
file, with FSP-T linked to `0xffef0000` and FSP-M to `0xffc00000`. fstart does
not ship it. The FIT needs the CPU microcode (`intel-microcode/`).

FSP-T and FSP-M run before the bootblock can verify anything, so they are part
of the boot root like the bootblock itself: the manifest lists their digests,
but no boot checks them. FSP-S runs in place too, after the ramstage has
checked it.

The output is the whole 32 MiB flash; write only its upper half, the BIOS
region, over the board's own descriptor and ME.

The console is the BMC's virtual UART at 0x3f8 (57600 8N1), which OpenBMC shows
with `obmc-console-client`. POST codes on port 0x80 cover the time before it.
