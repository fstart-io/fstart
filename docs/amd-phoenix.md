# Native AMD Phoenix and Hawk Point

`framework-lotus` and `gmktec-k11` use the same Phoenix boot flow. The
Framework Laptop 16 has a Framework EC and a removable expansion bay. The
K11 has fixed PCIe wiring and switches slot power with GPIOs. Start with
the K11 for a board without an EC, or Lotus for a laptop. Neither board
needs its own PCI enumerator, SMU mailbox or controller register definitions.

The supported CPU packages are the ones accepted by `smu::v13_0_4::plan`.
Family 19h model 70h identification alone does not imply AM5 support.

## Porting a board

1. Describe the board in `boards/<vendor>/<board>`. Set `Board::SOCS`,
   `MAX_CPUS`, SMBIOS identity and `Board::PHOENIX = Some(&CONFIG)`.
   Select the Phoenix SoC
   in the board's Cargo metadata and enter its flow in `src/bin/stage.rs`.
2. Fill in `phoenix::Config`. `pm_profile` is the FADT's preferred profile.
   `sleep` says how the board sleeps: `Sleep::S0Idle` publishes S0
   low-power idle and the PEP, and is for a board whose devices can all
   reach the state S0i3 needs; `Sleep::PowerOff` leaves S4 and S5. The
   FCH section selects the console, ACPI
   ports, eSPI decodes, IRQ routes, early pads, what is on each I2C
   controller (`I2c`: off, powered, or described to the OS with its bus)
   and USB wiring. `board::i2c::Device` describes peripherals on each bus.
   Supply DDI routing, and `Audio`: what the ACP's pads carry (`AudioPads`)
   and the programs of the HD Audio codecs, if the board has any.
3. Set `smu::v13_0_4::power::Config` from the board's electrical and
   thermal limits. The driver applies the same milliwatt values to the
   BIOS interface table and the post-CCX commands. The configured table
   version is a fallback if PMFW cannot report its version. The K11 donor
   uses 15 and the Lotus donor uses 18.
4. Describe each PCIe port in package lanes, with its requested device and
   function and its clock request. State a CLKREQ line only
   from the schematic or the vendor's firmware: the NBIO's crossbar, the
   FCH's clock outputs, L1 substates and the slot's ACPI power resource are
   programmed from it. `ClockRequest::Unknown` leaves all of them alone.
   Give each port its slot power limit. Pass `phoenix::mpio::Lanes` to
   `train_dxio`, with how the slots leave reset (`SlotReset`): the power
   GPIOs of slots whose power the board switches, the reset lines that are
   pads of the board's own, and the FCH's PERST# lines to release. For a
   removable module, prepare its power and select the lane plan after
   `init_fch`, when the EC is accessible. Lotus uses the result of that
   step for ACPI too. If the GPU never asserts PWROK, the bay stays off and
   the OS sees neither its GPU nor its thermal zones or USB-C connector.
5. Supply board ACPI devices. `emit_tables` uses the board's fixed
   contribution. `emit_tables_with` accepts a contribution built from the
   effective board configuration and the trained SoC state. The host ACPI
   check also needs a deterministic description of the fitted hardware:
   `Board::acpi_bridges` gives it the bridges of the lane plan's ports
   that have a device (`phoenix::acpi::baseline_bridges`), where the stage
   reads the bridges back from the IOHC.
   Do not read the EC or PCI config space in the host path.

## What the platform owns

`crates/platform-amd/src/phoenix` selects the IP versions and orders the
steps of `soc::Init` and `flow::Soc`. See [AMD structure](amd-structure.md).

* `dxio::mpio` owns the mailbox, ASK records and DMA session. `dxio::phx`
  maps lanes and runs the Phoenix phases. The final ASK transfer returns
  the same mailbox for reset policy, S0i3 endpoint registration and clock
  gating. A transport timeout cannot be bypassed by opening another one.
* `phoenix::mpio::Trained` keeps each board port's physical wrapper and
  local port. PCI enumeration supplies the children of each bridge. MPIO
  can describe a directly attached NVMe function, not an arbitrary device
  behind a switch. `phoenix::acpi::storage` uses the physical port for the
  training hold register, the logical PCI address for link control, and
  the board's reset pin and CLKREQ line for D3cold.
* `fch::tacoma::usb::Policy` controls controller visibility, USB4 PCIe
  tunnels, hotplug and the ACPI devices and wake targets. The board owns
  connector locations and matching `_PLD` group tokens. The Framework EC
  driver implements the UCSI mailbox and event protocol. AMD mobile ACPI
  supplies AC/DC and thermal profile methods through named hooks.
* `fstart-driver-hda` owns the standard controller and codec verbs, and
  `fstart_driver_amd::hda` what the die's controller does differently (the
  link reset, the acknowledge of a response). The platform finds the
  controller's assigned BAR. A board states a codec's program as an
  ordered verb stream. Intel-specific PCI link setup stays in the Intel
  driver.

## Flash and DRAM

The composer keeps the donor's PSP firmware, A/B directories, APCB
and nonvolatile data. It places the uncompressed reset image in a free
range, preferring the top of flash, and updates the BIOS directory entries.
The flash offset can differ between donors.

Where the PSP puts the stage and the APOB in DRAM is the board's, from its
donor's BIOS directory: `phoenix::Placement::new` takes the reset image's
region and the APOB's address. Both current boards have the image at
`0x09a7ffe0..0x0a000000` and the APOB at `0x0a200000`. The placement
reserves the firmware's DRAM below the image, including a separate buffer
for deferred EFI variable writes.

`phoenix::Flash::new` takes the part's size, a lower-page offset, FFS size
and variable store size in bytes. Both current boards have a 32 MiB part
and use `0xa44000`, `0x10000` and `0x30000`. Check the free ranges in a new
donor rather than copying these values. The platform identifies the lower page by its EFS in ROM2 or ROM3.
Assembly, SPI probing, FFS mounting and variable writes must agree on those
windows. The composer rejects overlaps with retained firmware.

## Verification

```sh
cargo fbuild build-boards framework-lotus gmktec-k11
cargo fbuild check-acpi framework-lotus gmktec-k11 google-vilboz
cargo test --lib -p fstart-board-framework-lotus -p fstart-board-gmktec-k11
cargo fbuild assemble -r -b framework-lotus --payload halt --blobs <lotus-blobs>
cargo fbuild assemble -r -b gmktec-k11 --payload halt --donor <k11-dump>
```

The Lotus blob set must include the GPU video ROM as well as the donor
and microcode. Install `iasl` and `acpiexec` to run the AML checks. In
femu use `--machine fw16` or `--machine k11`, `--cores 8`, `--no-trace`,
`--event-log <file>` and `--expect-serial 'starting the payload'` with the
assembled image. This checks boot through payload handoff, not sleep.

For Lotus, verify cold boot, USB4, UCSI, audio, and two consecutive s2idle
cycles on hardware. Check `amd_pmc` residency, NVMe link recovery and I/O
on each resume.
