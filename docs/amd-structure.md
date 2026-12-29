# AMD silicon: IP blocks, SoCs, boards

fstart's AMD code is split along three axes. Each has one home.

| Axis | Owns | Lives in |
|---|---|---|
| IP block and its versions | registers, sequences, generated vendor tables | `crates/driver-amd` |
| SoC | which version of each block, in which order, with which constants; its place in the boot flow | `crates/platform-amd` |
| Board | policy, lanes, pads, devices, the stage `main` | `boards/*` |

## driver-amd: IP blocks

One module per IP block. Common code sits at the top of the block; a
submodule per IP version holds what the versions do differently. Versions
are named by AMD's IP number where it is public and by the die's code name
otherwise; product names (Naples, Rome, ...) do not appear.

| Block | Common | Versions |
|---|---|---|
| `df` | registers, `Df` (one node), `Fabric` (every node), `topology`, `plan`, `program`, `map`, `dram` | `v2`/`v3` layouts; `rv`, `zp`, `ssp`, `gn` init; `v4` (RS: its own `Df`, IOS, bus maps, rules; a node with fewer MMIO rules, `MmioRules`, as the Phoenix die's); `brh` (Family 1Ah SP5 roots, DRAM domains, window programming) |
| `nbio` | `iohc`, `ioapic`, `iommu`, `nbif`, `pcie`, `fuse`, `table`, `Nbio` (a root bridge's NBIO) | `rv`, `zp`, `ssp`, `phx`, `rs` (`Ios`: an IOS's NBIO), `brh` (two-bank IOHC init, IOAPIC, INTx routing, IOMMU) |
| `smu` | mailbox, thread release | `v9`, `v10`, `v11`, `v13`, `v13_0_4` (the Phoenix die), `brh` |
| `dxio` | firmware client, `wire`, `lanes`, `encode`, `ports`, `hotplug`; `mpio` (the MPIO firmware's protocol: `ask`, `ancillary`, `mailbox`, `session`); `ubm` (UBM discovery) | `rv`, `zp` (`zp::sequence`), `ssp`; `rs` (MPIO lane windows, `ports`, `strap`); `phx` (the Phoenix die's MPIO: lane mapping, straps and their lists, the PCIe registers around its phases, post-training commands); `brh` (wrappers, two-bank port remap/visibility) |
| `ccx` | MSRs, microcode, MP, cache, power, the table engine (`table`) and the vendor sequence (`init`), MCA setup and the banks' errors at boot (`mca`), MCA work in SMM: thresholds, their polling in a storm, PFEH (`ras`) | `rv`, `zp`, `rs`, `brh` (Zen 5 APIC layout and launch order); `phx` (the Phoenix die's Zen 4 cores: their silicon revisions, AP release and per-thread init); `tables::{zp, ssp, gn, rs, brh, phx}` |
| `fch` | one handle for every FCH (`FchHw`, FCH 0 as `Native`), one register set per block, the SMI dispatcher and its periodic SMI (`smi`) and sleep path (`sx`), the SP3 vendor tasks (`tasks`), the guard register and the SMU's configuration update of the FCHs whose xHCIs the SMU sets up (`usb`) | `sandstone`, `taishan`, `huashan`, `songshan`, `tacoma` (the Phoenix die: pads, UARTs, AOAC devices, the reset tasks, the USB setup) |
| `psp`, `apob` | C2P mailbox and commands, the P2C mailbox an SMM handler answers (`p2c`), the APOB (with the ABL's event log and the errors in it, `apob::event`, and what says whether the flash copy the ABL restores the memory training from is this boot's, `apob::restore`) | `psp::ras` (Rome's RAS-EINJ commands), `psp::einj` (the RS PSP's own EINJ service), `apob::rs` (the RS records that differ from Milan's), `apob::brh` (Brh core map, IOS order, memory map), `apob::phx` (the Phoenix die's core map), `apob::ddr5` (the DDR5 SPD records and the DIMM inventory of the dies that store them) |

`cpu::Silicon` (`Zp`, `Ssp`, `Gn`) is what IP code tells apart when a
sequence depends on the die; everything a SoC decides is an argument or a
policy value. What a block needs to know of the chip it is part of is the
`soc::Soc` trait, which the platform's SoCs implement, and `dxio::DxioSoc`
that of the SoCs whose SMU runs the DXIO firmware. `testing` holds the
host models of the dies.

driver-amd has no features for SoCs or IP versions: it builds every block,
and the linker keeps what a board's SoCs reach (release builds use LTO,
executables link with `--gc-sections`). Its features are for optional
dependencies only (`acpi`, `smbios`, `smm`, `spi-flash`, `testing`).
`fbuild checks` enforces this feature list, including features Cargo creates
implicitly for optional dependencies. Use `dep:` to keep an optional
dependency behind an approved capability rather than exposing it as a
separate feature.

## platform-amd: SoCs

One module per SoC: `picasso`, `zeppelin`, `naples`, `rome`, `milan`,
`genoa`, `siena`, `turin`, `phoenix`, and Matisse and Vermeer in `am4`.
A SoC module says which IP versions it runs, in which order
(`soc::Init`), with which constants (ECAM, layout, APOB, packages), and
what the flow needs of it beyond the silicon (`flow::Soc`). SoCs that share
their steps share a module: `silicon` holds the context of the steps of the
SoCs on the DF planner and what does not depend on the socket; `iod` the
steps of the SoCs of an I/O die and CCDs, which take their die as a type
(`iod::Variant`): the cores and CPPC of all of them, and the rest of Rome and
Milan; `am4` those of the client I/O die, with the chipset; and `rs` those of Genoa and
Siena, the SoCs of the RS I/O die (`rs::Variant`: the IOS a part has, its
DRAM layout, its SMU and PM base); `turin` is Turin, the SoC of the
Breithorn I/O die (`turin::Brh`); `noncar` what the SoCs made of dies
share; `server` the memory map and boot media of the server SoCs (SP3, SP5,
SP6); `sp3` what else the SoCs of the SP3 socket share (the flow's services
for the socket).

The flow (`flow`) is the same for every SoC, and so are its services, each
of which takes the SoC's data: the reset layout (`layout`), the memory map
(`memory`), the boot media (`media`), MP (`mp` with the driver's
`ccx::mp::Fam17hCpu`), the fabric (`soc::Fabric`: the PCI segment and the
DF plan's root bridges, the PCI roots), legacy VGA (one display, chosen
once: the one behind the port the SoC names, Picasso its GPU's bridge,
or a board's lanes attach its onboard display to, else the first
VGA-compatible one; only the bridges to it forward the ranges, the SoC
routes the DF's VGA window to its root bridge, `Init::route_legacy_vga`,
and a video ROM is posted on it), SMM installation (`tseg`) and its
handler (`smm`: one SMRAM configuration and installer, the handler on the
driver's SMI dispatcher, which a SoC with SMM work of its own extends, as
`sp3::smm`, `rs::smm`, `phoenix::smm` and `am4::smm` do, what the PSP needs of SMM
for the SoCs that register with it, `smm::psp` and `smm::PspLink`, and the machine-check handler of the
SoCs that run one, `smm::ras`), options (`options`), measured boot
(`tpm`), memory context restore (`restore`: the ABL's training kept in the
flash's APOB NV entry and signed off in CMOS, for the SoCs whose ABL then
skips training, the RS SoCs, Turin, and Phoenix), the ACPI tables (`acpi::install`, from what the SoC gathers; the
HEST and the BERT of the last boot's machine checks and of the ABL's
errors, `acpi::apei`) and the SMBIOS
builder, and the host build plan (`host`, with the image kinds
`host::packed`, a 16 MiB flash half per SoC, and `host::vendor`, the image
that keeps a vendor image's PSP firmware, for Phoenix and AM4).

A board implements `board::Board`: its name, the SoCs it carries, its CPU
ceiling, its TPM and BMC hooks, its RAS policy (whether its BMC channel
is the OS's too) and the function that reports a RAS event to its BMC. Its stage `main` matches the SoC
`flow::start` returns and enters that SoC's flow with its configuration
of it; the SoCs it does not handle halt, and only the flows it calls are
linked. platform-amd has no SoC features either.

## The flash of a server board

A server board's flash is a 16 MiB half per SoC in `Board::SOCS`, in the order
the boot ROMs search: each half has the SoC's PSP firmware, the FFS, the
settings store if the SoC has one, and the reset image. A CPU sees its own
half alone, at the same addresses whichever half it is, so nothing at runtime
asks which SoCs share the flash. A donor with firmware of only some of the
SoCs makes an image of those halves.

To write to its half, a CPU has to find it in the part: `server::locate` compares
the EFS of both halves with the one it sees. An image of one half written twice
into a 32 MiB part leaves that open, so nothing is saved there: neither settings
nor the memory training.

The reset image and the APOB are where the SoC's layout has them, unless the
board's APCBs put them elsewhere (`Board::PLACEMENTS`). Halves that place them
apart have a stage each, and each `main` matches its half's SoC alone.

`server::map` builds the memory map from what the SoC read of its APOB, places
TSEG, starts measured boot and mounts the FFS.

## Adding a SoC

1. In driver-amd, add the IP versions that are new (a `df::v4`, an
   `nbio::rs`, ...), next to the existing ones. Existing versions do not
   change.
2. In platform-amd, add the SoC's module: its `Soc` and `Init`, its layout
   and its `flow::Soc`, and its `board::SocId`.
3. In the board, list the SoC in `Board::SOCS` and call its flow from the
   stage `main`.

A server SoC has no flash or memory map code of its own: its values go into
`host::server`, and its `flow::Soc::map` hands its APOB to `server::map`.

## Rules

- driver-amd never names a SoC: no product names in modules, types or
  matches, no SoC features.
- A difference between versions is data if it is a number, address or
  table, and a function in the version's module if it is a sequence.
- Common code is the default; a version module exists only where two
  versions differ.
- Every register has one typed definition (`register_bitfields!`, see
  `AGENTS.md`).
- Generated vendor tables are checked in as Rust with their provenance;
  their generators are not part of the tree.
- A SoC's code in platform-amd that is not generic over the SoC holds no
  string (no log, `expect` or panic message), or is `#[inline]`: the
  linker keeps a crate's merged strings with the ones another SoC uses, so
  such a string changes every other board's image. Driver code is not
  affected the same way, but keep new IP versions in their own module.
