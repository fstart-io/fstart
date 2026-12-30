# Building at scale

The ThinkPad X61 and X200 are laptops from two generations of Intel hardware. The X61 uses the GM965 chipset, the X200 its successor, the GM45. They share most of their firmware source. How much of the work of compiling it can they share?

## Cargo features aren’t Kconfig

If you’re coming from coreboot or U-Boot, it’s tempting to use Cargo features like Kconfig options. Kconfig lets us express a mutually exclusive choice: select one chipset for this build. Cargo features are **additive**. If two users of a library request different features in the same dependency graph, Cargo can enable both.

That distinction matters when we build boards separately, too. We used to gate each Intel chipset driver behind a feature. Here’s what we [removed](https://github.com/fstart-io/fstart/commit/1e45e095):

```diff
-#[cfg(feature = "gm45")]
 pub mod gm45;
-#[cfg(feature = "gm965")]
 pub mod gm965;
```

After building the X61, Cargo had a compiled Intel driver library on disk. It didn’t include GM45 support, so building the X200 meant compiling the library again, shared code and all.

Now we compile the drivers together. With the same target and compiler settings, the second build can reuse the library the first one left in Cargo’s `target/` directory.

![The X61 build compiles a shared Intel driver library. The X200 build reuses it from disk. Each board links a separate image with its own chipset code.](scale.svg)

Every extra feature can multiply the number of different artifacts we ask Cargo to build. Ten independent switches give us 1,024 possible combinations. Cargo only builds the combinations we request, but we have to consider boards, stages and payloads together. That’s where we ran into a **combinatorial explosion**.

## Writing code the linker can throw away

There was a catch. When we first tried enabling all the Intel chipsets together, the firmware images grew. The graphics code explained a good part of the difference.

The display driver used to check the CPU at runtime and call the appropriate implementation. From the linker’s point of view, every branch of that decision was reachable. It couldn’t know which CPU was soldered onto the mainboard.

The chipset driver already knew which graphics generation it supported. We changed it to pass that information as a Rust type. Here’s the change at the point where we call the graphics library:

```diff
- match fstart_intel_gma::init(&addresses.to_gma_resources(), &config) {
+ match fstart_intel_gma::init::<G>(&addresses.to_gma_resources(), &config) {
```

The compiler specializes `init` for the selected generation `G`. The other implementations are still available in the library, but nothing in this executable needs to call them. The linker can now discard their sections. That’s **linker garbage collection**.

The [measurements from that change](https://github.com/fstart-io/fstart/commit/84505096) compare ramstage size with all Intel chipset features enabled against a build with only the required chipset enabled:

| Graphics generation selection | Extra space in ramstage (X60, X200, X201) |
|---|---:|
| Runtime CPU check | 11–18 KiB |
| Rust type parameter | Less than 0.6 KiB |

We use this pattern throughout fstart. The AMD driver crate compiles all its hardware blocks. The Intel [postcar stage](stages.md) uses a compile-time constant to select a decompressor. A board’s ACPI builders can live alongside its early initialization code even when the bootblock never calls them.

We still use Cargo features for optional dependencies and payload selection. Before adding one, we ask whether the [platform](platforms.md) already knows the answer and can express it in the code instead.

### Why did another board’s image change?

Linker garbage collection has one surprising edge case. Suppose we add a diagnostic message to a function for one AMD SoC, and an image for a completely different SoC changes—even though the linker discarded the function.

The culprit is string merging: the linker pools string literals across a crate, so a string in a non-generic function can stay attached to strings used by another SoC. That’s why non-generic per-SoC code in `platform-amd` either avoids strings or is marked `#[inline]`.

To catch regressions like this early, CI records the size of every compiled stage for every board and posts a diff against `master` on pull requests. Accidental binary bloat shows up before code is merged.

## Where does CI keep the work?

**Cargo** can reuse an existing artifact without invoking the compiler. If Cargo does request a compilation, **sccache** can supply a matching result from an earlier CI run.

![Cargo checks the job’s target directory first. If it needs a compilation, sccache checks for a saved compiler result. Only a miss in both requires compiling the dependency.](cache.svg)

That’s why we don’t start a fresh GitHub Actions job for every board. `fbuild` groups boards by architecture and keeps platforms together when splitting larger groups. Even stage-specific linker scripts are passed only to the board package being linked. A different flash layout shouldn’t invalidate a perfectly good build of the UART driver.

When we [reorganized CI](https://github.com/fstart-io/fstart/commit/eac3e034), adding another board to a warm group took roughly **10 to 45 seconds**. Starting another runner meant paying for setup and a cold build directory all over again.

Compiling more drivers also gives us more coverage. For example, the GM45 driver used a CPU identification helper that was only available on 64-bit x86. We caught that mistake when the ThinkPad X60 build compiled the entire driver crate for 32-bit x86. The driver didn’t need to be in the final image for the compiler to check it.

## Which board is my editor looking at?

Back in [Hardware initialization](initialization.md), we noted that you can ask `rust-analyzer` to jump straight to a phase’s definition. In a single repository that holds host tools alongside bare-metal firmware for x86, ARM and RISC-V, an editor has no way to guess which board or stage you mean.

`fbuild` bridges that gap by generating a `rust-project.json` tailored to one board and stage. Pointing an editor at that file gives `rust-analyzer` the exact view the compiler sees—bringing the same jump-to-definition and type checking you expect from ordinary Rust projects to day-to-day firmware work.
