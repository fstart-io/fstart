# Options

Users override a board's configuration through `fstart-options`
(`crates/options`): typed knobs, stored values read by name, and the
setup menu of the UEFI payload (CrabEFI's CFR firmware settings).

## Knobs

A `Knob<C>` is one field of a configuration `C`: its key, menu form,
label, legal values (`Kind`), how to read and set it, and whether the
running machine lets the user change it (`Availability`). The code that
consumes a field defines its knob; a board only picks the knobs it offers.

| Knobs | Owner | Configuration |
|---|---|---|
| `fstart_log::option::KNOBS` (`debug_level`) | log | console level, CrabEFI's too |
| `southbridge::options` (`power_on_after_fail`, `sata_mode`, `nmi`) | ICH7/8/9, Ibex Peak | `IntelSouthbridgeDriver::Options` |
| `igd::options` (`gfx_uma_size`, `tft_brightness`) | i945, Pineview, GM965, GM45, Ironlake | `IntelNorthbridgeDriver::Options` |
| `fstart_driver_lenovo::options` (`wlan`, `bluetooth`, `trackpoint`, `volume`, ...) | H8 EC, PMH7 | the ThinkPad's `EC_KNOBS` |
| `board::knob::POWER_FAIL`, `lanes::Bifurcation::knob` | SP3 FCH, DXIO | `Policy`, the board's lane map |

Keys and values follow coreboot's option names where coreboot has the
option; sizes are in MiB rather than coreboot's per-chipset indices.

## What a build offers

A build lists its own options: `fbuild options <board>` prints each
option's key, form, label, help, legal values and the board's value as
JSON, and where the board keeps stored values (the CMOS window or the
flash variable store). Tools that work on a finished build (the web
assembler's settings form, image presets, an OS tool) read that list.

Nothing but the board's Rust describes the options. A knob set and the
board's values of its configuration are one `OptionSet`, which the stage
resolves and the board lists:

```rust
pub static EC: OptionSet<lenovo::Options> = OptionSet {
    knobs: &[BLUETOOTH, WLAN, VOLUME],
    board: lenovo::Options::DEFAULT,
};
// board facts
const OPTIONS: &'static [&'static dyn Describe] = &[&mainboard::EC];
// ramstage
let ec = rs.resolve_set(&mainboard::EC, |_| Ok(()));
```

Intel boards list theirs in `IntelBoardFacts::OPTIONS`, AMD boards in
`Board::OPTION_SETS`; an SP3 board lists the policy knobs of its `Config`
there too (`PolicyOptions`). The platform's plan, which fbuild already
runs on the host for every build, walks the list: the console level, the
chipset drivers' `KNOBS` over `board_options(config)` (Intel), then the
board's sets. It fails the build on what
would otherwise only show on the board: a key offered twice, a board
value its option does not take, two keys with one CMOS record name, or
more options than the CMOS window holds when every one is changed.

A board that detects part of a configuration at boot gives the set what
its fixed hardware offers (Ethanol-X: its four slots, Auto); the boot
resolves from what it detected and withholds what the machine lacks.

## Resolution

`resolve_each` applies the stored values of a knob set to its
configuration, runs the consumer's whole-set check (for example the DXIO
lane validation) and drops every override of the set if it fails, so a bad
combination boots the board's values. It hands each knob's outcome to the
caller and allocates nothing: pre-DRAM stages use it.
`fstart_log::option::resolve` logs it. With the `alloc` feature,
`resolve_checked` keeps the outcomes in a `Report`, which the stage hands
to the payload as a CFR form for its menu; a knob whose key is already in
the report is skipped and logged.

## Stores

A `Source` reads stored values by key; `Layered` reads one before another.

- **Flash variable store** (`varstore` feature): CrabEFI's EDK2 variable
  store, one variable per option under coreboot's CFR GUID holding a
  little-endian `u32`. Every payload's boot reads it through the ROM
  window; CrabEFI's menu writes it, and an image can start with values in
  it (`--setting`, the web assembler's settings). SP3 keeps it at the top
  of the FFS window, and an Intel board with
  `BoardFacts::with_variable_storage` in the 256 KiB `varstore` region at
  the start of its BIOS window, after the memory cache: the GM45, Ironlake,
  Sandy Bridge and Skylake ThinkPads, the M900 Tiny and MinnowMax. The T61
  and X61 keep CMOS: their UEFI builds do not fit the store.
- **CMOS** (`cmos`, the other Intel CAR boards): a window of RTC RAM bank 0 the
  platform leaves free (`platform-intel` uses `0x40`..`0x7f`). An override
  is a record of its key's 16-bit hash and its value, so nothing about the
  options is declared and later firmware reads the same records. An on/off
  or a choice takes three bytes; the window holds 20 of them. It only has
  room for what differs from the board's values: the menu removes the
  record of an option that is set back to the board's value. The window's
  last two bytes hold its byte sum; while it does not match (new board,
  dead battery, cleared CMOS) the board's values boot. Tests check that a
  board's keys have distinct hashes (`cmos::collision`).

## Stages on the Intel CAR platforms

The chipset drivers declare `Options` and `KNOBS`; the platform applies
them in the stages that run the driver, before its early init, reading
the board's store (`platform_intel::options::store`) without allocating:

| Stage | Knobs |
|---|---|
| bootblock | `debug_level`, northbridge (stolen memory is reserved in raminit), southbridge (SATA mode) |
| postcar | none: the bootblock hands it its console level in the post-CAR stash |
| ramstage | the same, into the report; board knobs through `Ramstage::resolve_options` (the ThinkPads' EC knobs) |

With the UEFI payload the ramstage hands CrabEFI the CFR form and the
board's store, the flash variable store or CMOS; the menu writes the
options there and they apply at the next boot. Options in flash do not
reset with CMOS: a setting that stops the boot is undone in the menu or by
flashing an image without it. A board that moved from CMOS to flash boots
its board's values once after the update, since its overrides in CMOS are
not read again: set them in the new image or in the menu.

## The UEFI payload's own settings

CrabEFI logs at `debug_level`: the stage hands it the level it resolved,
within the build's `FSTART_LOG_LEVEL`, as the platform's level
(`crabefi::logger::set_platform_level`), so CrabEFI's own log level
variable and its menu entry are gone. One setting covers both.

CrabEFI keeps Secure Boot in the flash variable store: the key databases
(PK, KEK, db, dbx) and whether Secure Boot is on (`SecureBootEnable`).
Without them it enrolls its default keys (Microsoft's) on first boot and
leaves Secure Boot off. A build whose payload keeps them there (`uefi` and
`uefi-ui` over a flash store; `secure_boot` in the plan's options) can start
with them (`fstart_image_build::secure_boot`):

```sh
# On, with CrabEFI's default keys written out:
cargo fbuild assemble --board tyan-s8030 --payload uefi --secure-boot on
# With your own keys (off, to turn it on in the setup menu later):
cargo fbuild assemble --board tyan-s8030 --payload uefi --secure-boot off \
  --secure-boot-pk PK.crt --secure-boot-kek KEK.crt --secure-boot-db db.pem \
  --secure-boot-dbx dbxupdate.bin
```

A key file is a DER or PEM certificate (a PEM file may hold several), an
EFI signature list (`.esl`) or a signed one (`.auth`, e.g. Microsoft's dbx
update). The PK is one certificate; PK, KEK and db certificates must be
ones CrabEFI verifies with (sha256WithRSAEncryption, RSA up to 4096 bits).
The web assembler offers the same as a Secure Boot section.
