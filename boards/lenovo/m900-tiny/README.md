# Lenovo ThinkCentre M700 / M900 Tiny

Skylake / Kaby Lake desktop with Sunrise Point-H PCH and NCT6687D Super I/O
(native DDR4/SA/PCH init, no FSP). Cold and cached memory training are not yet
qualified across DIMM populations.

```sh
cargo fbuild assemble --board lenovo-m900-tiny --release --payload uefi
```

Requires CPU microcode (`3rdparty/intel-microcode/`) and the board's `data.vbt`.
The output is a 16 MiB image: **flash only the BIOS region** over the machine's
own descriptor, ME, and GbE regions, or merge into a verified backup with
`fbuild compose-bundle --intel-flash BACKUP`.

- Console: COM1 (`0x3f8`, 115200 8N1) on the optional serial header; POST codes
  on port `0x80`.
- Warm reset and S3 are not supported (cold boot only).
- Display uses native Gen9 modesetting on the DP/HDMI ports (no FSP GOP or
  VBIOS). No LVDS or analog VGA DAC; optional VGA module and DP MST are
  unqualified.
