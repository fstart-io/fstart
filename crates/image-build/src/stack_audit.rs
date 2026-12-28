//! Static worst-case x86/x86-64 stack-depth audit using LLVM's `.stack_sizes`
//! metadata and `iced-x86` call-graph reconstruction.
//!
//! Shared between SMM handlers (strict: no indirect calls or jumps) and fixed-
//! stack CAR/bootstrap stages (which may allow indirect jumps for jump tables
//! or diverging stage handoffs, and charge a conservative slack for indirect
//! calls such as `core::fmt::Write`).
//!
//! Note: `.stack_sizes` records compiler-generated stack frames; hand-written
//! inline `asm!` that adjusts `rsp`/`esp` inside a Rust function is not
//! tracked by LLVM's `.stack_sizes` emission. So the audit follows the stack
//! pointer through each function's code, and charges a function at least its
//! recorded frame. Constant power-of-two stack realignment (`and rsp/esp, -N`)
//! adds `N - 1` bytes of conservative slack; anything else that sets the stack
//! pointer, and recursion cycles, are always rejected.
//! Fatal CPU exception handlers (`_exc_stub` -> `x86_exception_handler`) run
//! asynchronously on the active stack and are outside this call-graph audit.

#[cfg(not(target_arch = "wasm32"))]
use iced_x86::{
    Code, Decoder, DecoderOptions, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register,
};
#[cfg(not(target_arch = "wasm32"))]
use object::{Object, ObjectSection, ObjectSymbol, SymbolKind};
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{BTreeMap, BTreeSet};

/// Policy for indirect control transfers (`call *reg/mem` and `jmp *reg/mem`)
/// in functions reachable from the audited entry point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndirectControlFlow {
    /// Reject every indirect call or indirect jump (strict proof mode, used by
    /// SMM handlers).
    Forbid,
    /// Permit indirect jumps (LLVM switch jump tables and diverging stage
    /// handoffs) and charge `per_indirect_call` bytes as a configured child
    /// bound for any function containing an indirect `call` (e.g.
    /// `core::fmt::Write`). This is a bounded estimate for indirect sites, not
    /// a formal proof over arbitrary indirect targets.
    AllowWithSlack { per_indirect_call: u64 },
}

/// How the auditor treats the Rust `#[panic_handler]` (`rust_begin_unwind`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanicPaths {
    /// Audit panic paths normally (cycles through the panic handler are
    /// rejected). SMM handlers use this because panic symbols are forbidden.
    #[default]
    Audit,
    /// Treat `rust_begin_unwind` as a terminal sink: count its own frame plus
    /// `slack` bytes for its panic logger, without following outgoing
    /// console-logging edges back into normal code (which would otherwise form
    /// a cycle when the console writer itself has a panic edge).
    TerminalSink { slack: u64 },
}

/// Static worst-case x86/x86-64 stack-depth audit specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackAudit {
    /// `STT_FUNC` entry symbol where the audited call graph starts (e.g.
    /// `fstart_smm_handler` or `fstart_main`).
    pub entry_symbol: String,
    /// Maximum allowed worst-case stack usage in bytes.
    pub budget: u64,
    /// Conservative stack bytes consumed before `entry_symbol` is entered
    /// (alignment, return address, entry-stub frame, guard canary).
    pub entry_overhead: u64,
    /// Policy for indirect calls and jumps.
    pub indirect: IndirectControlFlow,
    /// Policy for `rust_begin_unwind` (`#[panic_handler]`) outgoing edges.
    #[serde(default)]
    pub panic_paths: PanicPaths,
}

/// Result of a passing stack-depth audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackAuditReport {
    /// Total worst-case stack usage in bytes, including `entry_overhead`.
    pub worst_bytes: u64,
    /// Worst-case call chain from `entry_symbol` as `(symbol_name, frame_bytes)`.
    pub chain: Vec<(String, u64)>,
    /// Number of reachable indirect `call` sites encountered (always 0 under
    /// [`IndirectControlFlow::Forbid`]).
    pub indirect_calls: usize,
}

/// An `STT_FUNC` symbol span inside `.text`.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone)]
pub(crate) struct TextFunction {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) name: String,
}

/// Collect `STT_FUNC` spans in `text_index`, merging aliases at the same start
/// address while preferring `preferred_entry` (or the longer span).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn collect_text_functions(
    file: &object::File<'_>,
    text_index: object::SectionIndex,
    preferred_entry: Option<&str>,
) -> Vec<TextFunction> {
    let mut by_start: BTreeMap<u64, TextFunction> = BTreeMap::new();
    for symbol in file.symbols() {
        if symbol.is_undefined()
            || symbol.section_index() != Some(text_index)
            || symbol.kind() != SymbolKind::Text
            || symbol.size() == 0
        {
            continue;
        }
        let Ok(name) = symbol.name() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let start = symbol.address();
        let Some(end) = start.checked_add(symbol.size()) else {
            continue;
        };
        by_start
            .entry(start)
            .and_modify(|existing| {
                let longer = end > existing.end;
                existing.end = existing.end.max(end);
                let is_preferred = preferred_entry == Some(name);
                let existing_preferred = preferred_entry == Some(existing.name.as_str());
                if is_preferred || (!existing_preferred && longer) {
                    existing.name = name.to_string();
                }
            })
            .or_insert_with(|| TextFunction {
                start,
                end,
                name: name.to_string(),
            });
    }
    by_start.into_values().collect()
}

#[cfg(not(target_arch = "wasm32"))]
fn read_uleb128(bytes: &[u8], cursor: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*cursor)?;
        *cursor += 1;
        let value = u64::from(byte & 0x7f);
        if shift >= 64 || (shift == 63 && value > 1) {
            return None;
        }
        result |= value << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
}

/// Parse ELF `.stack_sizes` entries: `(function_vma, frame_bytes)`.
#[cfg(not(target_arch = "wasm32"))]
fn parse_stack_sizes(file: &object::File<'_>) -> Result<Option<BTreeMap<u64, u64>>, String> {
    let Some(section) = file.section_by_name(".stack_sizes") else {
        return Ok(None);
    };
    let data = section
        .data()
        .map_err(|e| format!("failed to read .stack_sizes: {e}"))?;
    let addr_len = if file.is_64() { 8 } else { 4 };
    let mut cursor = 0usize;
    let mut map = BTreeMap::new();
    while cursor < data.len() {
        let addr_bytes = data
            .get(cursor..cursor + addr_len)
            .ok_or_else(|| format!("truncated .stack_sizes address at offset {cursor:#x}"))?;
        let addr = if file.is_64() {
            u64::from_le_bytes(addr_bytes.try_into().expect("8 bytes"))
        } else {
            u64::from(u32::from_le_bytes(addr_bytes.try_into().expect("4 bytes")))
        };
        cursor += addr_len;
        let size = read_uleb128(data, &mut cursor)
            .ok_or_else(|| format!("invalid ULEB128 in .stack_sizes at offset {cursor:#x}"))?;
        map.entry(addr)
            .and_modify(|existing: &mut u64| *existing = (*existing).max(size))
            .or_insert(size);
    }
    Ok(Some(map))
}

/// Prove via `iced-x86` disassembly that a `.stack_sizes`-less function (such
/// as `compiler_builtins`'s naked assembly `memcpy`/`memset`/`memmove`) is a
/// pure leaf that never modifies the stack pointer and never transfers control
/// outside `[func_start, func_end)` except via plain `ret`.
#[cfg(not(target_arch = "wasm32"))]
fn is_zero_stack_leaf(bitness: u32, func_bytes: &[u8], func_start: u64, func_end: u64) -> bool {
    if func_bytes.is_empty() {
        return false;
    }
    let mut decoder = Decoder::with_ip(bitness, func_bytes, func_start, DecoderOptions::NONE);
    while decoder.can_decode() {
        let insn = decoder.decode();
        if insn.is_invalid() {
            return false;
        }
        match insn.mnemonic() {
            Mnemonic::Call
            | Mnemonic::Push
            | Mnemonic::Pusha
            | Mnemonic::Pushad
            | Mnemonic::Pushf
            | Mnemonic::Pushfd
            | Mnemonic::Pushfq
            | Mnemonic::Pop
            | Mnemonic::Popa
            | Mnemonic::Popad
            | Mnemonic::Popf
            | Mnemonic::Popfd
            | Mnemonic::Popfq
            | Mnemonic::Enter
            | Mnemonic::Leave
            | Mnemonic::Retf
            | Mnemonic::Iret
            | Mnemonic::Iretd
            | Mnemonic::Iretq
            | Mnemonic::Int
            | Mnemonic::Int1
            | Mnemonic::Int3
            | Mnemonic::Into
            | Mnemonic::Syscall
            | Mnemonic::Sysenter
            | Mnemonic::Sysexit
            | Mnemonic::Sysret
            | Mnemonic::Lss
            | Mnemonic::Ud0
            | Mnemonic::Ud1
            | Mnemonic::Ud2 => return false,
            Mnemonic::Ret if insn.op_count() != 0 => return false,
            Mnemonic::Jmp
                if !matches!(
                    insn.op0_kind(),
                    OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
                ) =>
            {
                return false;
            }
            _ => {}
        }
        for op in 0..insn.op_count() {
            match insn.op_kind(op) {
                OpKind::Register => {
                    if matches!(
                        insn.op_register(op),
                        Register::RSP | Register::ESP | Register::SP | Register::SPL
                    ) {
                        return false;
                    }
                }
                OpKind::Memory => {
                    if matches!(
                        insn.memory_base(),
                        Register::RSP | Register::ESP | Register::SP | Register::SPL
                    ) || matches!(
                        insn.memory_index(),
                        Register::RSP | Register::ESP | Register::SP | Register::SPL
                    ) {
                        return false;
                    }
                }
                OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
                    let target = insn.near_branch_target();
                    if target < func_start || target >= func_end {
                        return false;
                    }
                }
                OpKind::FarBranch16 | OpKind::FarBranch32 => return false,
                _ => {}
            }
        }
    }
    true
}

/// If `insn` is `and rsp/esp/sp, -N` with a power-of-two alignment mask `-N`,
/// returns the worst-case stack slack (`N - 1` bytes) introduced by dynamic
/// alignment. Returns `None` if the operand is not a constant power-of-two
/// alignment mask.
#[cfg(not(target_arch = "wasm32"))]
fn stack_realign_slack(insn: &iced_x86::Instruction, is_64: bool) -> Option<u64> {
    let imm = sp_immediate(insn)? as u64;
    let mask = if is_64 {
        imm
    } else {
        imm | 0xffff_ffff_0000_0000
    };
    let align = mask.wrapping_neg();
    if align >= 2 && align.is_power_of_two() && align <= 0x10000 {
        Some(align - 1)
    } else {
        None
    }
}

/// The sign-extended immediate operand of `sub`, `add` or `and sp, imm`.
#[cfg(not(target_arch = "wasm32"))]
fn sp_immediate(insn: &iced_x86::Instruction) -> Option<i64> {
    Some(match insn.op1_kind() {
        OpKind::Immediate8 => i64::from(insn.immediate8() as i8),
        OpKind::Immediate8to16 => i64::from(insn.immediate8to16()),
        OpKind::Immediate8to32 => i64::from(insn.immediate8to32()),
        OpKind::Immediate8to64 => insn.immediate8to64(),
        OpKind::Immediate16 => i64::from(insn.immediate16() as i16),
        OpKind::Immediate32 => i64::from(insn.immediate32() as i32),
        OpKind::Immediate32to64 => insn.immediate32to64(),
        OpKind::Immediate64 => insn.immediate64() as i64,
        _ => return None,
    })
}

/// What an instruction does to the depth of the stack, the bytes between the
/// stack pointer and the function's return address.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
enum StackEffect {
    Push(u64),
    Pop(u64),
    /// Back to this many below where the frame pointer points.
    BelowFramePointer(i64),
}

#[cfg(not(target_arch = "wasm32"))]
impl StackEffect {
    const NONE: Self = Self::Pop(0);

    /// The stack pointer moves by `bytes`, down if negative.
    fn moved(bytes: i64) -> Self {
        if bytes < 0 {
            Self::Push(bytes.unsigned_abs())
        } else {
            Self::Pop(bytes.unsigned_abs())
        }
    }

    /// The depth it leaves in `state`.
    fn apply(self, state: State) -> Result<u64, String> {
        const ABOVE: &str = "raises the stack pointer above the return address";
        match self {
            Self::Push(bytes) => add_bytes(state.depth, bytes),
            Self::Pop(bytes) => state.depth.checked_sub(bytes).ok_or(ABOVE.into()),
            Self::BelowFramePointer(bytes) => state
                .frame_pointer
                .ok_or("sets the stack pointer from a register that is no frame pointer")?
                .checked_add_signed(bytes)
                .ok_or(ABOVE.into()),
        }
    }
}

/// The stack at one instruction.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    depth: u64,
    /// The depth the frame pointer register points at, if it holds one.
    frame_pointer: Option<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl State {
    /// What holds whichever of the two ways led here.
    fn join(self, other: Self) -> Self {
        Self {
            depth: self.depth.max(other.depth),
            frame_pointer: self
                .frame_pointer
                .zip(other.frame_pointer)
                .map(|(one, other)| one.max(other)),
        }
    }
}

/// Audit the static worst-case stack usage of an x86/x86-64 ELF starting at
/// `spec.entry_symbol`.
#[cfg(target_arch = "wasm32")]
pub fn audit_x86_stack(
    _file: &object::File<'_>,
    _spec: &StackAudit,
) -> Result<StackAuditReport, String> {
    Err("x86 stack audit is not available on wasm32".into())
}

/// The stack conventions of the audited ELF's instruction set.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
struct Machine {
    is_64: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Machine {
    const fn bitness(self) -> u32 {
        if self.is_64 { 64 } else { 32 }
    }

    /// Bytes a push or a return address takes.
    const fn word(self) -> u64 {
        if self.is_64 { 8 } else { 4 }
    }

    const fn stack_pointer(self) -> Register {
        if self.is_64 {
            Register::RSP
        } else {
            Register::ESP
        }
    }

    fn decoder(self, bytes: &[u8], ip: u64) -> Decoder<'_> {
        Decoder::with_ip(self.bitness(), bytes, ip, DecoderOptions::NONE)
    }

    /// Whether the first operand is the full-width stack pointer.
    fn targets_stack_pointer(self, insn: &iced_x86::Instruction) -> bool {
        insn.op0_kind() == OpKind::Register && insn.op0_register() == self.stack_pointer()
    }

    const fn frame_pointer(self) -> Register {
        if self.is_64 {
            Register::RBP
        } else {
            Register::EBP
        }
    }

    /// How `insn` moves the stack pointer, or why the audit cannot tell.
    fn stack_effect(self, insn: &iced_x86::Instruction) -> Result<StackEffect, &'static str> {
        const SETS: &str = "sets the stack pointer";
        let displacement = if self.is_64 {
            insn.memory_displacement64() as i64
        } else {
            i64::from(insn.memory_displacement64() as u32 as i32)
        };
        let explicit = self.targets_stack_pointer(insn);
        Ok(match insn.mnemonic() {
            Mnemonic::Enter => return Err("enters a nested stack frame"),
            // It also takes the saved frame pointer off.
            Mnemonic::Leave if matches!(insn.code(), Code::Leaveq | Code::Leaved) => {
                StackEffect::BelowFramePointer(-(self.word() as i64))
            }
            Mnemonic::Leave => return Err(SETS),
            // The callee takes its return address off again; a return ends the
            // function.
            Mnemonic::Call | Mnemonic::Ret => StackEffect::NONE,
            Mnemonic::And if explicit => StackEffect::Push(
                stack_realign_slack(insn, self.is_64)
                    .ok_or("dynamically realigns the stack pointer")?,
            ),
            Mnemonic::And if writes(insn, Register::RSP) => {
                return Err("partially realigns the stack pointer");
            }
            Mnemonic::Sub | Mnemonic::Add if explicit => {
                let bytes = sp_immediate(insn).ok_or("dynamically moves the stack pointer")?;
                StackEffect::moved(if insn.mnemonic() == Mnemonic::Sub {
                    -bytes
                } else {
                    bytes
                })
            }
            Mnemonic::Lea if explicit && insn.memory_index() != Register::None => {
                return Err("dynamically moves the stack pointer");
            }
            Mnemonic::Lea if explicit && insn.memory_base() == self.stack_pointer() => {
                StackEffect::moved(displacement)
            }
            Mnemonic::Lea if explicit && insn.memory_base() == self.frame_pointer() => {
                StackEffect::BelowFramePointer(-displacement)
            }
            Mnemonic::Mov
                if explicit
                    && insn.op1_kind() == OpKind::Register
                    && insn.op1_register() == self.frame_pointer() =>
            {
                StackEffect::BelowFramePointer(0)
            }
            Mnemonic::Pop if insn.op0_register().full_register() == Register::RSP => {
                return Err(SETS);
            }
            _ if insn.is_stack_instruction() => {
                StackEffect::moved(insn.stack_pointer_increment().into())
            }
            _ if writes(insn, Register::RSP) => return Err(SETS),
            _ => StackEffect::NONE,
        })
    }

    fn sets_frame_pointer(self, insn: &iced_x86::Instruction) -> bool {
        insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Register
            && insn.op0_register() == self.frame_pointer()
            && insn.op1_register() == self.stack_pointer()
    }

    /// Whether `insn` clears the upper half of the frame pointer in place, as
    /// code does that comes back from 32-bit mode. Audited 64-bit stages
    /// (bootblock, postcar, SMM) place their stacks below 4 GiB, so it still
    /// points where it did.
    fn zero_extends_frame_pointer(self, insn: &iced_x86::Instruction) -> bool {
        self.is_64
            && insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Register
            && insn.op0_register() == Register::EBP
            && insn.op1_register() == Register::EBP
    }

    /// Whether `insn` and the `next` are the i386 PIC pair `call +0; pop reg`,
    /// which reads the program counter and calls nothing.
    fn is_pic_pair(
        self,
        insn: &iced_x86::Instruction,
        next: Option<&iced_x86::Instruction>,
    ) -> bool {
        !self.is_64
            && insn.mnemonic() == Mnemonic::Call
            && insn.op0_kind() == OpKind::NearBranch32
            && next.is_some_and(|next| {
                insn.near_branch_target() == next.ip()
                    && next.mnemonic() == Mnemonic::Pop
                    && next.op0_kind() == OpKind::Register
                    && next.op0_register() != Register::ESP
            })
    }
}

/// Whether `insn` may write `register`, or a part of it.
#[cfg(not(target_arch = "wasm32"))]
fn writes(insn: &iced_x86::Instruction, register: Register) -> bool {
    InstructionInfoFactory::new()
        .info(insn)
        .used_registers()
        .iter()
        .any(|used| {
            used.register().full_register() == register
                && matches!(
                    used.access(),
                    OpAccess::Write
                        | OpAccess::CondWrite
                        | OpAccess::ReadWrite
                        | OpAccess::ReadCondWrite
                )
        })
}

/// Whether the first operand is a direct branch target.
#[cfg(not(target_arch = "wasm32"))]
fn is_near_branch(insn: &iced_x86::Instruction) -> bool {
    matches!(
        insn.op0_kind(),
        OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn add_bytes(a: u64, b: u64) -> Result<u64, String> {
    a.checked_add(b)
        .ok_or_else(|| "stack depth overflow".to_string())
}

/// The depth of the stack before each of a function's instructions, the most
/// that any path to it leaves there.
#[cfg(not(target_arch = "wasm32"))]
struct Depths {
    before: Vec<u64>,
    deepest: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl Depths {
    /// For `insns` with branches to `targets` and a recorded frame of `frame`
    /// bytes. `diverges`: the functions that never return.
    fn of(
        machine: Machine,
        insns: &[iced_x86::Instruction],
        targets: &BTreeSet<u64>,
        frame: u64,
        diverges: &BTreeSet<u64>,
    ) -> Result<Self, (usize, String)> {
        let effects = insns
            .iter()
            .enumerate()
            .map(|(at, insn)| {
                // The `pop reg` takes the return address off again.
                if machine.is_pic_pair(insn, insns.get(at + 1)) {
                    return Ok(StackEffect::Push(machine.word()));
                }
                machine
                    .stack_effect(insn)
                    .map_err(|what| (at, format!("{what}, breaking static stack-depth proof")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        // LLVM records a frame without the slack of a realignment and the save
        // of the frame pointer.
        let framed = insns.iter().any(|insn| machine.sets_frame_pointer(insn));
        let save = if framed { machine.word() } else { 0 };
        let slack =
            insns
                .iter()
                .zip(&effects)
                .map(|(insn, effect)| match (insn.mnemonic(), effect) {
                    (Mnemonic::And, StackEffect::Push(slack)) => *slack,
                    _ => 0,
                });
        Walk {
            machine,
            insns,
            targets,
            frame: slack.fold(frame.saturating_add(save), u64::saturating_add),
            diverges,
            effects,
        }
        .depths()
    }
}

/// One function's instructions, for [`Depths`].
#[cfg(not(target_arch = "wasm32"))]
struct Walk<'a> {
    machine: Machine,
    insns: &'a [iced_x86::Instruction],
    targets: &'a BTreeSet<u64>,
    /// The recorded frame with what the record leaves out.
    frame: u64,
    diverges: &'a BTreeSet<u64>,
    effects: Vec<StackEffect>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Walk<'_> {
    fn depths(&self) -> Result<Depths, (usize, String)> {
        // No path without a loop gets deeper than all pushes together.
        let bound = self
            .effects
            .iter()
            .fold(self.frame, |sum, effect| match *effect {
                StackEffect::Push(bytes) => sum.saturating_add(bytes),
                StackEffect::BelowFramePointer(bytes) => sum.saturating_add_signed(bytes.max(0)),
                StackEffect::Pop(_) => sum,
            });
        let refuse =
            |at: usize, what: &str| (at, format!("{what}, breaking static stack-depth proof"));
        let mut before: Vec<Option<State>> = vec![None; self.insns.len()];
        let mut deepest = 0;
        // The entry, then code that no named path leads to: the targets of a
        // jump table, which has the whole frame. Compiled code has one depth at
        // each instruction, so a target that a branch reaches too has the
        // branch's.
        let mut dispatch: Option<State> = None;
        let entry = State {
            depth: 0,
            frame_pointer: None,
        };
        while let Some(start) = before.iter().position(Option::is_none) {
            let state = if start == 0 {
                entry
            } else {
                State {
                    depth: self.frame,
                    frame_pointer: dispatch.and_then(|state| state.frame_pointer),
                }
            };
            let mut work = vec![(start, state)];
            while let Some((at, state)) = work.pop() {
                let joined = before[at].map_or(state, |known| known.join(state));
                if before[at] == Some(joined) {
                    continue;
                }
                before[at] = Some(joined);
                let insn = &self.insns[at];
                let depth = self.effects[at]
                    .apply(joined)
                    .map_err(|error| refuse(at, &error))?;
                if depth > bound {
                    return Err(refuse(at, "pushes in a loop"));
                }
                deepest = deepest.max(depth);
                let left = State {
                    depth,
                    frame_pointer: if self.machine.sets_frame_pointer(insn) {
                        Some(depth)
                    } else if writes(insn, Register::RBP)
                        && !self.machine.zero_extends_frame_pointer(insn)
                    {
                        None
                    } else {
                        joined.frame_pointer
                    },
                };
                let near = is_near_branch(insn);
                let target = insn.near_branch_target();
                let falls_through = match insn.mnemonic() {
                    Mnemonic::Jmp if !near => {
                        if depth > self.frame {
                            return Err(refuse(at, "jumps indirectly with arguments pushed"));
                        }
                        let seen = dispatch.map_or(left, |seen| seen.join(left));
                        // The targets were given what the earlier jumps have.
                        if start != 0
                            && dispatch.is_none_or(|old| old.frame_pointer != seen.frame_pointer)
                            && (dispatch.is_some() || seen.frame_pointer.is_some())
                        {
                            return Err(refuse(at, "jumps indirectly with another frame pointer"));
                        }
                        dispatch = Some(seen);
                        false
                    }
                    Mnemonic::Jmp | Mnemonic::Ret | Mnemonic::Ud2 => false,
                    Mnemonic::Call => !(near && self.diverges.contains(&target)),
                    _ => true,
                };
                if near && insn.mnemonic() != Mnemonic::Call && self.targets.contains(&target) {
                    let Ok(target) = self.insns.binary_search_by_key(&target, |insn| insn.ip())
                    else {
                        return Err(refuse(at, "branches into an instruction"));
                    };
                    work.push((target, left));
                }
                if falls_through && at + 1 < self.insns.len() {
                    work.push((at + 1, left));
                }
            }
        }
        Ok(Depths {
            before: before
                .into_iter()
                .flatten()
                .map(|state| state.depth)
                .collect(),
            deepest,
        })
    }
}

/// The functions that never return, such as panics: they have no `ret`, and
/// neither jump to nor end in a call of a function that may return. One whose
/// end is no jump, trap or call counts as returning: it runs into the next.
#[cfg(not(target_arch = "wasm32"))]
fn diverging_functions<'a>(
    machine: Machine,
    functions: impl Iterator<Item = (&'a TextFunction, &'a [u8])>,
) -> BTreeSet<u64> {
    // Where each function without a way out of its own jumps to.
    let mut candidates: BTreeMap<u64, Vec<u64>> = functions
        .filter_map(|(func, code)| {
            let insns: Vec<_> = machine.decoder(code, func.start).into_iter().collect();
            let last = insns
                .iter()
                .rfind(|insn| !matches!(insn.mnemonic(), Mnemonic::Int3 | Mnemonic::Nop))?;
            let leaves = |insn: &iced_x86::Instruction| {
                insn.is_invalid()
                    || (insn.mnemonic() == Mnemonic::Jmp && !is_near_branch(insn))
                    || matches!(
                        insn.mnemonic(),
                        Mnemonic::Ret
                            | Mnemonic::Retf
                            | Mnemonic::Iret
                            | Mnemonic::Iretd
                            | Mnemonic::Iretq
                            | Mnemonic::Sysret
                            | Mnemonic::Sysexit
                    )
            };
            let ends = matches!(
                last.mnemonic(),
                Mnemonic::Jmp | Mnemonic::Ud2 | Mnemonic::Call
            );
            let ends = ends && (last.mnemonic() != Mnemonic::Call || is_near_branch(last));
            (ends && !insns.iter().any(leaves)).then(|| {
                let jumps = insns
                    .iter()
                    .filter(|insn| {
                        is_near_branch(insn)
                            && (insn.mnemonic() != Mnemonic::Call || insn.ip() == last.ip())
                    })
                    .map(|insn| insn.near_branch_target())
                    .filter(|target| {
                        last.mnemonic() == Mnemonic::Call && *target == last.near_branch_target()
                            || !(func.start..func.end).contains(target)
                    })
                    .collect();
                (func.start, jumps)
            })
        })
        .collect();
    loop {
        let known: BTreeSet<u64> = candidates.keys().copied().collect();
        candidates.retain(|_, jumps| jumps.iter().all(|jump| known.contains(jump)));
        if candidates.len() == known.len() {
            return known;
        }
    }
}

/// What one function puts on the stack.
///
/// Everything but the frame reuses the same stack below it, so the function
/// costs its frame plus the deepest of the rest.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct FunctionSummary {
    /// The `.stack_sizes` frame with its panic-sink slack.
    frame: u64,
    /// Direct calls and tail calls: the callee and what is pushed before
    /// it runs.
    callees: Vec<(u64, u64)>,
    /// The charge for the deepest indirect call or jump, if there is one.
    indirect: Option<u64>,
    indirect_calls: usize,
    /// The deepest the function gets below its recorded frame.
    arguments: u64,
}

/// The audited code, as [`analyse_function`] sees it.
#[cfg(not(target_arch = "wasm32"))]
struct Program<'a> {
    machine: Machine,
    policy: IndirectControlFlow,
    /// Tells tail calls from branches within a function.
    functions: BTreeMap<u64, &'a TextFunction>,
    /// The functions that never return.
    diverges: BTreeSet<u64>,
}

/// Analyse `func`, whose code is `bytes` and whose recorded frame is `frame`
/// bytes. For a `panic_sink`, calls and jumps are not followed.
#[cfg(not(target_arch = "wasm32"))]
fn analyse_function(
    program: &Program<'_>,
    func: &TextFunction,
    bytes: &[u8],
    frame: u64,
    panic_sink: bool,
) -> Result<FunctionSummary, String> {
    let Program {
        machine,
        policy,
        ref functions,
        ref diverges,
    } = *program;
    let insns: Vec<_> = machine.decoder(bytes, func.start).into_iter().collect();
    let refuse = |at: usize, what: &str| {
        format!(
            "function {}+{:#x} {what}",
            func.name,
            insns[at].ip() - func.start
        )
    };
    if let Some(at) = insns.iter().position(iced_x86::Instruction::is_invalid) {
        return Err(refuse(
            at,
            "contains an invalid instruction, breaking static stack-depth audit",
        ));
    }
    let mut summary = FunctionSummary {
        frame,
        ..Default::default()
    };
    let targets = branch_targets(func, &insns);
    let depths = Depths::of(machine, &insns, &targets, frame, diverges)
        .map_err(|(at, what)| refuse(at, &what))?;
    summary.arguments = depths.deepest.saturating_sub(frame);
    if panic_sink {
        return Ok(summary);
    }
    for (at, insn) in insns.iter().enumerate() {
        // What is on the stack beyond the recorded frame, which is charged whole.
        let pending = depths.before[at].saturating_sub(frame);
        let near = is_near_branch(insn);
        match insn.mnemonic() {
            Mnemonic::Call if machine.is_pic_pair(insn, insns.get(at + 1)) => {}
            Mnemonic::Call if near => {
                let cost = add_bytes(machine.word(), pending)?;
                summary.callees.push((insn.near_branch_target(), cost));
            }
            Mnemonic::Call => {
                let IndirectControlFlow::AllowWithSlack { per_indirect_call } = policy else {
                    return Err(refuse(
                        at,
                        "performs an indirect call, breaking static stack-depth proof",
                    ));
                };
                let call = add_bytes(machine.word(), pending)?;
                summary.indirect_calls += 1;
                summary.indirect = summary
                    .indirect
                    .max(Some(add_bytes(call, per_indirect_call)?));
            }
            Mnemonic::Jmp if !near => {
                let IndirectControlFlow::AllowWithSlack { per_indirect_call } = policy else {
                    return Err(refuse(
                        at,
                        "performs an indirect jump, breaking static stack-depth proof",
                    ));
                };
                summary.indirect = summary
                    .indirect
                    .max(Some(add_bytes(pending, per_indirect_call)?));
            }
            _ if near => {
                let target = insn.near_branch_target();
                let other_function = target != func.start && functions.contains_key(&target);
                if other_function || !(func.start..func.end).contains(&target) {
                    // A tail call pushes no return address, but the callee
                    // runs on this stack.
                    summary.callees.push((target, pending));
                }
            }
            _ => {}
        }
    }
    Ok(summary)
}

/// Where branches within `func` land.
#[cfg(not(target_arch = "wasm32"))]
fn branch_targets(func: &TextFunction, insns: &[iced_x86::Instruction]) -> BTreeSet<u64> {
    insns
        .iter()
        .filter(|insn| insn.mnemonic() != Mnemonic::Call && is_near_branch(insn))
        .map(|insn| insn.near_branch_target())
        .filter(|target| (func.start..func.end).contains(target))
        .collect()
}

/// The functions reachable from the entry symbol, by address.
#[cfg(not(target_arch = "wasm32"))]
type CallGraph<'a> = BTreeMap<u64, (&'a TextFunction, FunctionSummary)>;

/// A depth-first search for the deepest call chain of a [`CallGraph`].
#[cfg(not(target_arch = "wasm32"))]
struct DeepestChain<'a> {
    graph: &'a CallGraph<'a>,
    /// The functions of the chain being followed.
    active: Vec<u64>,
    /// Finished functions: their depth and the chain that reaches it.
    done: BTreeMap<u64, (u64, Vec<(String, u64)>)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl DeepestChain<'_> {
    fn below(&mut self, addr: u64) -> Result<(u64, Vec<(String, u64)>), String> {
        if let Some(done) = self.done.get(&addr) {
            return Ok(done.clone());
        }
        if let Some(pos) = self.active.iter().position(|&a| a == addr) {
            let cycle = self.active[pos..]
                .iter()
                .chain(core::iter::once(&addr))
                .map(|a| self.graph[a].0.name.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(format!(
                "call graph contains recursion ({cycle}), breaking static stack-depth proof"
            ));
        }
        self.active.push(addr);
        let (func, summary) = &self.graph[&addr];
        let mut worst = 0;
        let mut worst_chain = Vec::new();
        let arguments = (summary.arguments != 0).then_some(summary.arguments);
        for (what, bytes) in [
            ("<indirect call>", summary.indirect),
            ("<outgoing arguments>", arguments),
        ] {
            if let Some(bytes) = bytes.filter(|&bytes| worst_chain.is_empty() || bytes > worst) {
                worst = bytes;
                worst_chain = vec![(what.to_string(), bytes)];
            }
        }
        for &(callee, pushed) in &summary.callees {
            let (depth, chain) = self.below(callee)?;
            let cost = add_bytes(pushed, depth)?;
            if cost > worst {
                worst = cost;
                worst_chain = chain;
            }
        }
        self.active.pop();
        let mut chain = vec![(func.name.clone(), summary.frame)];
        chain.extend(worst_chain);
        let deepest = (add_bytes(summary.frame, worst)?, chain);
        self.done.insert(addr, deepest.clone());
        Ok(deepest)
    }
}

/// Audit the static worst-case stack usage of an x86/x86-64 ELF starting at
/// `spec.entry_symbol`.
#[cfg(not(target_arch = "wasm32"))]
pub fn audit_x86_stack(
    file: &object::File<'_>,
    spec: &StackAudit,
) -> Result<StackAuditReport, String> {
    if !matches!(
        file.architecture(),
        object::Architecture::I386 | object::Architecture::X86_64
    ) {
        return Err(format!(
            "stack audit only supports x86/x86-64 ELFs (got {:?})",
            file.architecture()
        ));
    }
    let machine = Machine {
        is_64: file.is_64(),
    };
    let stack_sizes = parse_stack_sizes(file)?.ok_or_else(|| {
        "missing .stack_sizes section (compile with -Zemit-stack-sizes and keep .stack_sizes in linker script)".to_string()
    })?;
    let text = file
        .section_by_name(".text")
        .ok_or_else(|| "no .text section for stack audit".to_string())?;
    let bytes = text
        .data()
        .map_err(|e| format!("failed to read .text: {e}"))?;
    let functions = collect_text_functions(file, text.index(), Some(&spec.entry_symbol));
    // Resolve `rust_begin_unwind` (`#[panic_handler]`) addresses directly from
    // the raw symbol table before alias collapsing.
    let panic_sink_addrs: BTreeSet<u64> = file
        .symbols()
        .filter(|s| {
            !s.is_undefined()
                && s.section_index() == Some(text.index())
                && s.kind() == SymbolKind::Text
                && s.name().is_ok_and(|name| {
                    name == "rust_begin_unwind" || name.ends_with("17rust_begin_unwind")
                })
        })
        .map(|s| s.address())
        .collect();
    let entry = functions
        .iter()
        .find(|f| f.name == spec.entry_symbol)
        .ok_or_else(|| {
            format!(
                "{} STT_FUNC symbol not found for stack audit",
                spec.entry_symbol
            )
        })?;

    let code_of = |func: &TextFunction| {
        func.start
            .checked_sub(text.address())
            .zip(func.end.checked_sub(text.address()))
            .and_then(|(start, end)| bytes.get(start as usize..end as usize))
    };
    let diverges = diverging_functions(
        machine,
        functions
            .iter()
            .filter_map(|func| Some((func, code_of(func)?))),
    );

    let program = Program {
        machine,
        policy: spec.indirect,
        functions: functions.iter().map(|f| (f.start, f)).collect(),
        diverges,
    };

    let mut graph = CallGraph::new();
    let mut queue = vec![entry.start];
    while let Some(addr) = queue.pop() {
        if graph.contains_key(&addr) {
            continue;
        }
        let func = *program
            .functions
            .get(&addr)
            .ok_or_else(|| format!("call target {addr:#x} has no STT_FUNC symbol"))?;
        let code =
            code_of(func).ok_or_else(|| format!("function {} lies outside .text", func.name))?;
        let frame = match stack_sizes.get(&addr) {
            Some(&frame) => frame,
            None if is_zero_stack_leaf(machine.bitness(), code, func.start, func.end) => 0,
            None => {
                return Err(format!(
                    "reachable function {} ({addr:#x}) has no .stack_sizes entry",
                    func.name
                ));
            }
        };
        let sink_slack = match spec.panic_paths {
            PanicPaths::TerminalSink { slack } if panic_sink_addrs.contains(&addr) => Some(slack),
            _ => None,
        };
        let mut summary = analyse_function(&program, func, code, frame, sink_slack.is_some())?;
        summary.frame = add_bytes(summary.frame, sink_slack.unwrap_or(0))?;
        queue.extend(summary.callees.iter().map(|&(callee, _)| callee));
        graph.insert(addr, (func, summary));
    }

    let (depth, chain) = DeepestChain {
        graph: &graph,
        active: Vec::new(),
        done: BTreeMap::new(),
    }
    .below(entry.start)?;
    let worst_bytes = add_bytes(depth, spec.entry_overhead)?;
    if worst_bytes > spec.budget {
        let trace = chain
            .iter()
            .map(|(name, frame)| format!("{name} ({frame}B)"))
            .collect::<Vec<_>>()
            .join(" -> ");
        return Err(format!(
            "worst-case stack {worst_bytes}B (entry overhead {}B + {trace}) exceeds stack_size budget {}B",
            spec.entry_overhead, spec.budget
        ));
    }
    Ok(StackAuditReport {
        worst_bytes,
        chain,
        indirect_calls: graph.values().map(|(_, s)| s.indirect_calls).sum(),
    })
}

#[cfg(all(
    test,
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "x86")
))]
mod tests {
    use super::*;
    use std::process::Command;

    fn assemble_elf(is_64: bool, assembly: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("fixture.s");
        let obj = dir.path().join("fixture.o");
        let elf = dir.path().join("fixture.elf");
        std::fs::write(&src, assembly).unwrap();

        let as_flag = if is_64 { "--64" } else { "--32" };
        let ld_emu = if is_64 { "elf_x86_64" } else { "elf_i386" };
        let status = Command::new("as")
            .args([as_flag, "-o"])
            .arg(&obj)
            .arg(&src)
            .status()
            .unwrap();
        assert!(status.success(), "as failed");
        let status = Command::new("ld")
            .args([
                "-m",
                ld_emu,
                "-nostdlib",
                "--no-warn-rwx-segments",
                "-e",
                "fstart_main",
                "-o",
            ])
            .arg(&elf)
            .arg(&obj)
            .status()
            .unwrap();
        assert!(status.success(), "ld failed");
        std::fs::read(&elf).unwrap()
    }

    fn base_spec() -> StackAudit {
        StackAudit {
            entry_symbol: "fstart_main".into(),
            budget: 4096,
            entry_overhead: 0,
            indirect: IndirectControlFlow::Forbid,
            panic_paths: PanicPaths::Audit,
        }
    }

    #[test]
    fn direct_call_chain_within_and_over_budget() {
        let elf = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                call leaf
                ret
            .size fstart_main, .-fstart_main

            .type leaf, @function
            leaf:
                ret
            .size leaf, .-leaf

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 128
            .quad leaf
            .uleb128 256
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        let spec = StackAudit {
            budget: 512,
            entry_overhead: 64,
            ..base_spec()
        };
        // 64 (overhead) + 128 (entry) + 8 (ret addr) + 256 (leaf) = 456
        let report = audit_x86_stack(&file, &spec).unwrap();
        assert_eq!(report.worst_bytes, 456);
        assert_eq!(report.indirect_calls, 0);

        let tight = StackAudit {
            budget: 455,
            ..spec
        };
        let err = audit_x86_stack(&file, &tight).unwrap_err();
        assert!(err.contains("456B"), "{err}");
        assert!(err.contains("fstart_main (128B) -> leaf (256B)"), "{err}");
    }

    #[test]
    fn recursion_is_rejected() {
        let elf = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                call fstart_main
                ret
            .size fstart_main, .-fstart_main

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 32
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        let err = audit_x86_stack(&file, &base_spec()).unwrap_err();
        assert!(err.contains("recursion"), "{err}");
    }

    #[test]
    fn indirect_call_forbid_vs_slack() {
        let elf = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                call *%rax
                call *%rbx
                jmp *%rax
            .size fstart_main, .-fstart_main

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 100
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        let err = audit_x86_stack(&file, &base_spec()).unwrap_err();
        assert!(err.contains("indirect call"), "{err}");

        let slack = StackAudit {
            indirect: IndirectControlFlow::AllowWithSlack {
                per_indirect_call: 512,
            },
            ..base_spec()
        };
        // Two sequential indirect calls share the stack: 100 + 8 + 512 = 620
        let report = audit_x86_stack(&file, &slack).unwrap();
        assert_eq!(report.worst_bytes, 620);
        assert_eq!(report.indirect_calls, 2);
    }

    #[test]
    fn stack_realign_adds_slack_and_rejects_partial_width() {
        let elf = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                andq $-32, %rsp
                subq $64, %rsp
                ret
            .size fstart_main, .-fstart_main

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 64
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        // 64 + 31 (alignment slack for 32-byte alignment) = 95
        assert_eq!(
            audit_x86_stack(&file, &base_spec()).unwrap().worst_bytes,
            95
        );

        let partial = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                andl $-32, %esp
                ret
            .size fstart_main, .-fstart_main

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 64
            "#,
        );
        let file = object::File::parse(partial.as_slice()).unwrap();
        let err = audit_x86_stack(&file, &base_spec()).unwrap_err();
        assert!(err.contains("partially realigns"), "{err}");

        let partial_spl = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                andb $-16, %spl
                ret
            .size fstart_main, .-fstart_main

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 64
            "#,
        );
        let file = object::File::parse(partial_spl.as_slice()).unwrap();
        let err = audit_x86_stack(&file, &base_spec()).unwrap_err();
        assert!(err.contains("partially realigns"), "{err}");
    }

    #[test]
    fn panic_sink_breaks_panic_logging_cycle() {
        let elf = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                call rust_begin_unwind
                ret
            .size fstart_main, .-fstart_main

            .type rust_begin_unwind, @function
            rust_begin_unwind:
                call fstart_main
                ret
            .size rust_begin_unwind, .-rust_begin_unwind

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 128
            .quad rust_begin_unwind
            .uleb128 64
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        assert!(
            audit_x86_stack(&file, &base_spec())
                .unwrap_err()
                .contains("recursion")
        );

        let sink_spec = StackAudit {
            panic_paths: PanicPaths::TerminalSink { slack: 256 },
            ..base_spec()
        };
        // 128 (fstart_main) + 8 (ret addr) + 64 (rust_begin_unwind) + 256 (slack) = 456
        assert_eq!(audit_x86_stack(&file, &sink_spec).unwrap().worst_bytes, 456);
    }

    #[test]
    fn i386_outgoing_arg_pushes_and_pic_get_pc_pair() {
        let elf = assemble_elf(
            false,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                pushl %ebx
                subl $16, %esp
                call 1f
            1:
                popl %ebx
                pushl %eax
                pushl %ecx
                pushl %edx
                call leaf
                addl $12, %esp
                ret
            .size fstart_main, .-fstart_main

            .type leaf, @function
            leaf:
                ret
            .size leaf, .-leaf

            .section .stack_sizes,"",@progbits
            .long fstart_main
            .uleb128 20
            .long leaf
            .uleb128 32
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        // 20 (frame) + 12 (3 arg pushes) + 4 (ret addr) + 32 (leaf) = 68
        assert_eq!(
            audit_x86_stack(&file, &base_spec()).unwrap().worst_bytes,
            68
        );

        // `subl $8, %esp` call-site padding + pushes, and leading
        // `pushl $imm`.
        let padded = assemble_elf(
            false,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                pushl $1
                pushl $2
                subl $8, %esp
                pushl %eax
                call leaf
                addl $20, %esp
                ret
            .size fstart_main, .-fstart_main

            .type leaf, @function
            leaf:
                ret
            .size leaf, .-leaf

            .section .stack_sizes,"",@progbits
            .long fstart_main
            .uleb128 0
            .long leaf
            .uleb128 0
            "#,
        );
        let file = object::File::parse(padded.as_slice()).unwrap();
        // 8 (2 imm pushes) + 8 (subl $8) + 4 (pushl %eax) + 4 (ret addr) = 24
        assert_eq!(
            audit_x86_stack(&file, &base_spec()).unwrap().worst_bytes,
            24
        );
    }

    #[test]
    fn indirect_jump_charges_slack_in_allow_mode() {
        let elf = assemble_elf(
            true,
            r#"
            .text
            .globl fstart_main
            .type fstart_main, @function
            fstart_main:
                jmp *%rax
            .size fstart_main, .-fstart_main

            .section .stack_sizes,"",@progbits
            .quad fstart_main
            .uleb128 16
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        let spec = StackAudit {
            indirect: IndirectControlFlow::AllowWithSlack {
                per_indirect_call: 512,
            },
            ..base_spec()
        };
        assert_eq!(audit_x86_stack(&file, &spec).unwrap().worst_bytes, 528);
    }

    /// `body` as the entry with a `frame`-byte frame. It may call `leaf`,
    /// which has 32 bytes, and `stop`, which does not return.
    fn audit_body(frame: u64, body: &str) -> Result<u64, String> {
        let elf = assemble_elf(
            true,
            &format!(
                r#"
                .text
                .globl fstart_main
                .type fstart_main, @function
                fstart_main:
                    {body}
                .size fstart_main, .-fstart_main

                .type tail, @function
                tail:
                    call leaf
                .size tail, .-tail

                .type leaf, @function
                leaf:
                    ret
                .size leaf, .-leaf

                .type stop, @function
                stop:
                    hlt
                    jmp stop
                .size stop, .-stop

                .section .stack_sizes,"",@progbits
                .quad fstart_main
                .uleb128 {frame}
                .quad leaf
                .uleb128 32
                .quad stop
                .uleb128 0
                .quad tail
                .uleb128 0
                "#
            ),
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        audit_x86_stack(&file, &base_spec()).map(|report| report.worst_bytes)
    }

    #[test]
    fn pushes_follow_branches() {
        for (frame, pushed, body) in [
            // Pushed before the branch, still there at its target.
            (
                0,
                8,
                "pushq $1; test %eax, %eax; je 1f; nop; 1: call leaf; popq %rcx; ret",
            ),
            // `leaf` returns to the block that the branch also reaches.
            (
                0,
                8,
                "test %eax, %eax; je 1f; pushq $1; call leaf; 1: call leaf; ret",
            ),
            // `stop` does not: its argument is not on the stack there.
            (
                0,
                0,
                "test %eax, %eax; je 1f; pushq $1; call stop; 1: call leaf; ret",
            ),
            (
                0,
                8,
                "pushq $1; call leaf; 1: call leaf; test %eax, %eax; jne 1b; ret",
            ),
            // Three depths meet, without a loop.
            (
                0,
                16,
                "test %eax, %eax; je 1f; pushq $1; je 1f; pushq $1; 1: call leaf; nop; ret",
            ),
            (0, 2, "cltq; pushw $1; call leaf; popw %cx; ret"),
            (
                0,
                128,
                "cltq; addq $-128, %rsp; call leaf; subq $-128, %rsp; ret",
            ),
            (
                0,
                24,
                "cltq; leaq -24(%rsp), %rsp; call leaf; leaq 24(%rsp), %rsp; ret",
            ),
            // The frame allocation itself.
            (128, 0, "addq $-128, %rsp; call leaf; subq $-128, %rsp; ret"),
            // Two saves above the frame pointer and 32 below it, 16 recorded.
            (
                16,
                32,
                "pushq %rbx; pushq %rbp; movq %rsp, %rbp; leaq -32(%rbp), %rsp; call leaf; leave; popq %rbx; ret",
            ),
            // The frame set up behind an early exit is the recorded one.
            (
                16,
                0,
                "test %eax, %eax; je 1f; pushq %rbx; subq $8, %rsp; call leaf; addq $8, %rsp; popq %rbx; 1: ret",
            ),
            // `tail` ends in a call that returns into the function after it.
            (
                0,
                24,
                "test %eax, %eax; je 1f; pushq $1; call tail; 1: pushq $1; pushq $1; call leaf; ret",
            ),
            // Below the frame pointer: 8 for its save and 128, 16 recorded.
            (
                16,
                120,
                "pushq %rbp; movq %rsp, %rbp; leaq -128(%rbp), %rsp; call leaf; leave; ret",
            ),
            // Back from 32-bit mode the frame pointer is zero-extended first.
            (
                16,
                24,
                "pushq %rbp; movq %rsp, %rbp; movl %ebp, %ebp; movq %rbp, %rsp; subq $32, %rsp; call leaf; leave; ret",
            ),
        ] {
            // The return address and the leaf's 32 bytes come on top.
            assert_eq!(audit_body(frame, body), Ok(frame + pushed + 40), "{body}");
        }
        for (why, body) in [
            (
                "sets the stack pointer",
                "cltq; movq %rax, %rsp; call leaf; ret",
            ),
            (
                "sets the stack pointer",
                "cltq; movq %rbp, %rsp; call leaf; ret",
            ),
            (
                "sets the stack pointer",
                "cltq; xchgq %rax, %rsp; call leaf; ret",
            ),
            (
                "sets the stack pointer",
                "cltq; subl $64, %esp; call leaf; ret",
            ),
            (
                "sets the stack pointer",
                "cltq; mulx %rcx, %rsp, %rax; call leaf; ret",
            ),
            (
                "sets the stack pointer",
                "pushq %rbp; movq %rsp, %rbp; movq %rax, %rbp; leave; ret",
            ),
            ("dynamically moves", "subq %rax, %rsp; call leaf; ret"),
            ("nested stack frame", "enter $64, $0; call leaf; leave; ret"),
            (
                "in a loop",
                "cltq; 1: pushq $1; test %eax, %eax; jne 1b; ret",
            ),
            // The frame pointer register holds something else by then.
            (
                "no frame pointer",
                "pushq %rbp; movq %rsp, %rbp; pushq $1; popq %rbp; leaq -16(%rbp), %rsp; call leaf; ret",
            ),
            (
                "no frame pointer",
                "pushq %rbp; movq %rsp, %rbp; movl %eax, %ebp; movq %rbp, %rsp; call leaf; ret",
            ),
            (
                "no frame pointer",
                "pushq %rbp; movq %rsp, %rbp; leave; leaq -16(%rbp), %rsp; call leaf; ret",
            ),
            (
                "no frame pointer",
                "test %eax, %eax; je 1f; pushq %rbp; movq %rsp, %rbp; call leaf; 1: leave; ret",
            ),
            (
                "above the return address",
                "addq $16, %rsp; pushq $1; call leaf; ret",
            ),
            (
                "above the return address",
                "pushq %rbp; movq %rsp, %rbp; leaq 64(%rbp), %rsp; call leaf; ret",
            ),
            (
                "sets the stack pointer",
                "pushq %rbp; movq %rsp, %rbp; .byte 0x66, 0xc9; ret",
            ),
        ] {
            let error = audit_body(0, body).unwrap_err();
            assert!(error.contains(why), "{body}: {error}");
        }
    }

    #[test]
    fn indirect_jumps_have_the_recorded_frame() {
        let audit = |frame: u64, body: &str| {
            let elf = assemble_elf(
                true,
                &format!(
                    r#"
                    .text
                    .globl fstart_main
                    .type fstart_main, @function
                    fstart_main:
                        {body}
                    .size fstart_main, .-fstart_main

                    .section .stack_sizes,"",@progbits
                    .quad fstart_main
                    .uleb128 {frame}
                    "#
                ),
            );
            let file = object::File::parse(elf.as_slice()).unwrap();
            let spec = StackAudit {
                indirect: IndirectControlFlow::AllowWithSlack {
                    per_indirect_call: 0,
                },
                ..base_spec()
            };
            audit_x86_stack(&file, &spec).map(|report| report.worst_bytes)
        };
        // Two dispatches, each to code that pushes and pops.
        assert_eq!(
            audit(
                16,
                "subq $16, %rsp; jmp *%rax; pushq $1; popq %rcx; jmp *%rdx; pushq $1; popq %rcx; addq $16, %rsp; ret"
            ),
            Ok(24)
        );
        // As LLVM records it: 16 bytes, without the save of the frame pointer
        // and the 15 of slack.
        assert_eq!(
            audit(
                16,
                "pushq %rbp; movq %rsp, %rbp; andq $-16, %rsp; subq $16, %rsp; jmp *%rax; pushq $1; popq %rcx; leave; ret"
            ),
            Ok(47)
        );
        let error = audit(0, "pushq $1; jmp *%rax").unwrap_err();
        assert!(error.contains("with arguments pushed"), "{error}");
    }
}
