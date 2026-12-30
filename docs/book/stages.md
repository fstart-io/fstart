# Stages and memory

Most programs take a few things for granted. There’s somewhere to put a stack, somewhere to keep data and, usually, a heap we can allocate from. Firmware may have to set all of that up for itself.

The tricky part is that the answers change *during* a boot. Code that initializes main memory can’t depend on having main memory. It would be a shame to impose that restriction on everything that runs afterwards.

## When do we need another stage?

We split the firmware into separate executables, called **stages**, when different parts of the boot need different execution environments. That lets us build each stage for the memory it can actually use.

![With DRAM available at entry, a single stage can suffice. Starting in SRAM requires a small first stage. Using CPU cache for temporary storage also requires a transition to a new stack.](stages.svg)

On AMD systems where the Platform Security Processor (PSP) has already initialized DRAM, fstart can run as a single stage. On many Allwinner chips, we start with a small amount of on-chip SRAM. Only the code needed to get DRAM working and load the next stage has to fit there.

This also changes how we write shared code. Recall that we can [read firmware options](options.md) before DRAM is available. Looking up one setting doesn’t require a heap. Building a setup menu for all the settings can wait until we have one.

## Where does the stage recipe live?

The mainboard supplies a Rust entry point for each stage in `boards/<vendor>/<board>/src/bin/`. The [platform’s host code](platforms.md) tells `fbuild` how to turn those files into executables. They’re ordinary Cargo binaries in the same board crate, each with its own linker script.

Take the two-stage [Allwinner build plan](https://github.com/fstart-io/fstart/blob/4e4a2887/crates/platform-sunxi/src/host.rs#L122). The first stage is called `bootblock`, the second `main`. Here are the relevant fields from their descriptions, with the rest omitted:

```rust,ignore
StageConfig {
    name: hstr("bootblock"),
    load_addr: facts.sram_base,
    stack_size: BOOTBLOCK_STACK_SIZE,
    heap_size: None,
    // ...
},
StageConfig {
    name: hstr("main"),
    load_addr: MAINSTAGE_LOAD_ADDR,
    stack_size: MAINSTAGE_STACK_SIZE,
    heap_size: Some(MAINSTAGE_HEAP_SIZE),
    // ...
},
```

The bootblock has a stack but no heap. The main stage has both. `fbuild` asks Cargo to build `--bin bootblock` and `--bin main` separately. The platform uses the main stage’s load address twice: once to tell the linker where the code will run and again to tell the assembler which address to put in the signed boot root.

![The platform plan supplies separate linker scripts for bootblock and main. fbuild builds and checks both executables. The assembler records where to load main in the signed boot root.](stage-build.svg)

### How do we keep a stage heapless?

A driver might use the heap to build ACPI tables but need no allocations to initialize the hardware. We’d like to use the same driver in the bootblock without having to compile out its ACPI support.

We let the linker enforce that rule. In a heapless stage, the allocator calls a function we deliberately never define:

```rust,ignore
{{#include ../../crates/stage/src/no_heap.rs:7}}
```

If the bootblock only uses the initialization code, the linker discards the unused ACPI code along with the reference to that function. If a call to the allocator survives, the stage fails to link.

## What if the stack itself disappears?

Some x86 platforms use the CPU cache as temporary RAM (**CAR**). Once DRAM is ready, we want to use the cache as a cache again. But if we call a function to discard its contents, we also discard the stack holding the return address.

On Intel we use a small stage called **postcar** to make the switch. Its entry code tears down CAR and sets up a new stack in DRAM. Execution continues there without ever returning to the old program.

Rust can check how long a reference lives within a program. It can’t tell us when the processor is going to discard the physical storage behind it. A separate executable gives us a clean break.

For the details, see my article [A gentle introduction to Cache-as-RAM on x86](https://blog.aheymans.xyz/post/car/).

## What changes with A/B updates?

There’s another reason to start a new executable: we want to replace part of the firmware while keeping the code that [selects and verifies the update](flash.md) protected.

![On Intel the selected stage runs directly from flash before DRAM is ready. On AMD SP3 the selector can load it into DRAM.](stage-slots.svg)

Where we make that cut determines **what we can update**. On the Intel path above, the selected image includes memory initialization. It has to run before DRAM is ready, so it executes directly from flash. On AMD SP3, the selector can load the chosen image into DRAM, but the firmware that initialized DRAM falls outside the update.

### How can the same image run at two addresses?

Slot A and slot B live at different physical addresses in flash. If we link an execute-in-place stage for slot A, why should the [same signed update](flash.md) still work when we install it in slot B?

On x86-64, we give the stage one fixed virtual address in both cases. A small read-only prolog sets up page tables that map that virtual address read-only onto whichever physical slot we selected. The stage itself never has to know which copy it’s running from.

## What crosses a stage boundary?

The next stage already knows which board we built it for. It does need to know what we discovered at boot, such as how much memory is installed. For a direct handoff we can leave a small record in reserved RAM and pass its address to the next stage.

Other information has to survive several stages. We keep it in the **firmware store**, a reserved area of RAM with tagged entries. For instance, once the read-only firmware has selected an update slot, later stages need to know which one they’re running from. We can keep that decision in the store rather than repeat it.

### Surviving suspend-to-RAM

On machines that support suspend-to-RAM, the store can even outlive a boot. While the operating system sleeps, its memory must remain intact—but flash could be updated before the machine wakes up. Resuming a sleeping OS with a mismatched stage from flash is asking for trouble.

During a cold boot, we copy the verified compressed bytes of each stage we need for resume into the firmware store without reading flash a second time. On resume, the loader verifies and runs that cached copy instead of trusting flash. If caching fails on cold boot, we withhold suspend-to-RAM altogether; if a cached entry is missing or corrupt on resume, we reset to a cold boot rather than run a mixed image.

## Persistent code and how to not blow your feet off

Not every stage finishes before the operating system starts. On x86 machines that use **System Management Mode (SMM)**, a hardware event such as a power button or thermal interrupt can fire after the operating system has taken control, sending the CPU into SMM to run firmware out of hardware-protected memory (SMRAM).

We build the SMM handler as its own standalone position-independent stage (`crates/smm`). Because the operating system can pass a communication buffer into an SMI handler, the handler validates every buffer address before touching it so the OS cannot trick SMM into reading or overwriting SMRAM.

A panic inside SMM is far worse than a panic during early boot: the operating system is already running, there is no recovery path, and hanging inside SMM freezes the machine. To keep SMM handlers panic-free, we reuse the same linker trick that keeps early stages heapless. The SMM panic handler calls a symbol we deliberately never define:

```rust,ignore
{{#include ../../crates/smm/src/stage.rs:188:198}}
```

If the optimizer proves every bounds check and unwrap unreachable, the linker discards the panic handler and the image links cleanly. If any panic path survives, the build fails instead of shipping a handler that could hang in SMM.

## Is the payload just another stage?

Look at which features the Allwinner build plan adds to the **last** stage:

```rust,ignore
{{#include ../../crates/platform-sunxi/src/host.rs:327:332}}
```

Selecting Linux compiles the code that knows how to launch Linux. It doesn’t compile the kernel. We can supply the kernel as a file later, when we [assemble the image](build.md). With UEFI, we link CrabEFI into the final stage itself.

The distinction is in the handoff. Between fstart stages we control both sides. To boot Linux we have to present the machine in the form the kernel expects. We’ll look at those interfaces in the payloads chapter.

## Why not use the same stages everywhere?

Coreboot organizes initialization around a standard set of stages. That gives you familiar landmarks when you move between boards. On a PC where romstage brings up DRAM and ramstage uses it, the names even tell you what changed.

The distinction gets awkward when DRAM is ready before the first x86 instruction. On AMD’s PSP-booted systems, coreboot still has a romstage path that prepares the memory map and hands off to ramstage. There’s useful work to do, but the memory environment no longer gives us a reason to split it across two executables.

Coreboot can combine or omit some stages. In fstart we start from the other direction: assume one executable and split it where the hardware or the update policy calls for a boundary. That’s why we borrowed coreboot’s postcar design for Intel, yet can boot an AMD server in a single fstart stage.

On machines with only SRAM at reset, our bootblock serves much the same purpose as U-Boot’s Secondary Program Loader (SPL).

## What about the handoff format?

Our firmware store serves a similar purpose to coreboot’s CBMEM. It uses the same **Firmware Handoff transfer list** format as U-Boot’s [bloblist](https://docs.u-boot.org/en/latest/develop/bloblist.html). That gives both projects a common way to walk the list, though each still defines its own private entries. The small record passed directly between fstart stages is separate from that list.
