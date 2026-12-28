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
//! tracked by LLVM's `.stack_sizes` emission. Constant power-of-two stack
//! realignment (`and rsp/esp, -N`) adds `N - 1` bytes of conservative slack;
//! non-constant stack realignment and recursion cycles are always rejected.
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

/// What an instruction does to the stack pointer.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
enum StackEffect {
    Push(u64),
    Pop(u64),
    /// Back to where the frame pointer points, or a fixed distance from it.
    BelowFramePointer,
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
                StackEffect::BelowFramePointer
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
                StackEffect::BelowFramePointer
            }
            Mnemonic::Mov
                if explicit
                    && insn.op1_kind() == OpKind::Register
                    && insn.op1_register() == self.frame_pointer() =>
            {
                StackEffect::BelowFramePointer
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

    /// An instruction compilers put between the prologue's register saves
    /// and its frame allocation.
    fn is_frame_setup(self, insn: &iced_x86::Instruction) -> bool {
        matches!(
            insn.mnemonic(),
            Mnemonic::Nop | Mnemonic::Endbr32 | Mnemonic::Endbr64
        ) || (insn.mnemonic() == Mnemonic::Mov
            && insn.op0_kind() == OpKind::Register
            && insn.op1_kind() == OpKind::Register
            && matches!(insn.op0_register(), Register::RBP | Register::EBP)
            && insn.op1_register() == self.stack_pointer())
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

/// Bytes a function has pushed below its recorded frame, tracked per linear
/// block, and the deepest they get.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct OutgoingArguments {
    pending: u64,
    deepest: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl OutgoingArguments {
    fn push(&mut self, bytes: u64) -> Result<(), String> {
        self.pending = add_bytes(self.pending, bytes)?;
        self.deepest = self.deepest.max(self.pending);
        Ok(())
    }

    fn pop(&mut self, bytes: u64) {
        self.pending = self.pending.saturating_sub(bytes);
    }

    /// The linear block ends here.
    fn reset(&mut self) {
        self.pending = 0;
    }
}

/// What one function puts on the stack.
///
/// Everything but the frame reuses the same stack below it, so the function
/// costs its frame plus the deepest of the rest.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct FunctionSummary {
    /// The `.stack_sizes` frame with its realignment and panic-sink slack.
    frame: u64,
    /// Direct calls and tail calls: the callee and what is pushed before
    /// it runs.
    callees: Vec<(u64, u64)>,
    /// The charge for the deepest indirect call or jump, if there is one.
    indirect: Option<u64>,
    indirect_calls: usize,
    /// The deepest outgoing argument area.
    arguments: u64,
}

/// The audited code, as [`analyse_function`] sees it.
#[cfg(not(target_arch = "wasm32"))]
struct Program<'a> {
    machine: Machine,
    policy: IndirectControlFlow,
    /// Tells tail calls from branches within a function.
    functions: BTreeMap<u64, &'a TextFunction>,
}

/// Analyse `func`, whose code is `bytes`. For a `panic_sink`, calls and jumps
/// are not followed.
#[cfg(not(target_arch = "wasm32"))]
fn analyse_function(
    program: &Program<'_>,
    func: &TextFunction,
    bytes: &[u8],
    panic_sink: bool,
) -> Result<FunctionSummary, String> {
    let Program {
        machine,
        policy,
        ref functions,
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
    let blocks = branch_targets(func, &insns);
    let mut summary = FunctionSummary::default();
    let mut pushed = OutgoingArguments::default();
    let mut in_prologue = true;
    for (at, insn) in insns.iter().enumerate() {
        if blocks.contains(&insn.ip()) {
            in_prologue = false;
            pushed.reset();
        }
        let effect = machine
            .stack_effect(insn)
            .map_err(|what| refuse(at, &format!("{what}, breaking static stack-depth proof")))?;
        match insn.mnemonic() {
            // The slack of a realignment is part of the frame.
            Mnemonic::And if machine.targets_stack_pointer(insn) => {
                in_prologue = false;
                if let StackEffect::Push(slack) = effect {
                    summary.frame = add_bytes(summary.frame, slack)?;
                }
                continue;
            }
            // The prologue's register saves are in the recorded frame.
            Mnemonic::Push if in_prologue && insn.op0_kind() == OpKind::Register => continue,
            // So is the initial frame allocation.
            Mnemonic::Sub | Mnemonic::Add
                if in_prologue
                    && machine.targets_stack_pointer(insn)
                    && matches!(effect, StackEffect::Push(_)) =>
            {
                in_prologue = false;
                continue;
            }
            _ => in_prologue = in_prologue && machine.is_frame_setup(insn),
        }
        match insn.mnemonic() {
            Mnemonic::Call if is_near_branch(insn) => {
                if machine.is_pic_pair(insn, insns.get(at + 1)) {
                    // The `pop reg` takes the return address off again.
                    pushed.push(machine.word())?;
                } else if !panic_sink {
                    let cost = add_bytes(machine.word(), pushed.pending)?;
                    summary.callees.push((insn.near_branch_target(), cost));
                }
            }
            Mnemonic::Call if !panic_sink => {
                let IndirectControlFlow::AllowWithSlack { per_indirect_call } = policy else {
                    return Err(refuse(
                        at,
                        "performs an indirect call, breaking static stack-depth proof",
                    ));
                };
                let call = add_bytes(machine.word(), pushed.pending)?;
                let cost = add_bytes(call, per_indirect_call)?;
                summary.indirect_calls += 1;
                summary.indirect = summary.indirect.max(Some(cost));
            }
            Mnemonic::Call => {}
            Mnemonic::Jmp if !is_near_branch(insn) => {
                if !panic_sink {
                    let IndirectControlFlow::AllowWithSlack { per_indirect_call } = policy else {
                        return Err(refuse(
                            at,
                            "performs an indirect jump, breaking static stack-depth proof",
                        ));
                    };
                    let cost = add_bytes(pushed.pending, per_indirect_call)?;
                    summary.indirect = summary.indirect.max(Some(cost));
                }
                pushed.reset();
            }
            _ if is_near_branch(insn) => {
                let target = insn.near_branch_target();
                let other_function = target != func.start && functions.contains_key(&target);
                if other_function || target < func.start || target >= func.end {
                    // A tail call pushes no return address, but the callee
                    // runs on this stack.
                    if !panic_sink {
                        summary.callees.push((target, pushed.pending));
                    }
                    pushed.reset();
                } else if insn.mnemonic() == Mnemonic::Jmp {
                    pushed.reset();
                }
            }
            Mnemonic::Ret => pushed.reset(),
            _ => match effect {
                StackEffect::Push(bytes) => pushed.push(bytes)?,
                StackEffect::Pop(bytes) => pushed.pop(bytes),
                // The frame pointer is where the frame starts.
                StackEffect::BelowFramePointer => pushed.reset(),
            },
        }
    }
    summary.arguments = pushed.deepest;
    Ok(summary)
}

/// Where branches within `func` land. Outgoing arguments are tracked per
/// linear block, so a diverging block's do not count towards the next one.
#[cfg(not(target_arch = "wasm32"))]
fn branch_targets(func: &TextFunction, insns: &[iced_x86::Instruction]) -> BTreeSet<u64> {
    insns
        .iter()
        .filter(|insn| insn.mnemonic() != Mnemonic::Call && is_near_branch(insn))
        .map(|insn| insn.near_branch_target())
        .filter(|target| (func.start + 1..func.end).contains(target))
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

    let program = Program {
        machine,
        policy: spec.indirect,
        functions: functions.iter().map(|f| (f.start, f)).collect(),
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
        let code = func
            .start
            .checked_sub(text.address())
            .zip(func.end.checked_sub(text.address()))
            .and_then(|(start, end)| bytes.get(start as usize..end as usize))
            .ok_or_else(|| format!("function {} lies outside .text", func.name))?;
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
        let mut summary = analyse_function(&program, func, code, sink_slack.is_some())?;
        summary.frame = add_bytes(summary.frame, add_bytes(frame, sink_slack.unwrap_or(0))?)?;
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
            .uleb128 100
            .long leaf
            .uleb128 32
            "#,
        );
        let file = object::File::parse(elf.as_slice()).unwrap();
        // 100 (frame) + 12 (3 arg pushes) + 4 (ret addr) + 32 (leaf) = 148
        assert_eq!(
            audit_x86_stack(&file, &base_spec()).unwrap().worst_bytes,
            148
        );

        // Post-prologue `subl $8, %esp` call-site padding + pushes, and leading
        // `pushl $imm` before any prologue register save.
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
            .uleb128 16
            .long leaf
            .uleb128 0
            "#,
        );
        let file = object::File::parse(padded.as_slice()).unwrap();
        // 16 (frame) + 8 (2 imm pushes) + 8 (subl $8) + 4 (pushl %eax) + 4 (ret addr) = 40
        assert_eq!(
            audit_x86_stack(&file, &base_spec()).unwrap().worst_bytes,
            40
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

    #[test]
    fn what_moves_the_stack_pointer_is_counted_or_refused() {
        let audit = |body: &str| {
            let elf = assemble_elf(
                true,
                &format!(
                    r#"
                    .text
                    .globl fstart_main
                    .type fstart_main, @function
                    fstart_main:
                        cltq
                        {body}
                        ret
                    .size fstart_main, .-fstart_main

                    .section .stack_sizes,"",@progbits
                    .quad fstart_main
                    .uleb128 0
                    "#
                ),
            );
            let file = object::File::parse(elf.as_slice()).unwrap();
            audit_x86_stack(&file, &base_spec()).map(|report| report.worst_bytes)
        };
        for (bytes, body) in [
            (2, "pushw $1; popw %cx"),
            (8, "pushq $1; popq %rcx"),
            (128, "addq $-128, %rsp; subq $-128, %rsp"),
            (24, "leaq -24(%rsp), %rsp; leaq 24(%rsp), %rsp"),
        ] {
            assert_eq!(audit(body), Ok(bytes), "{body}");
        }
        for (why, body) in [
            ("sets the stack pointer", "movq %rax, %rsp"),
            ("sets the stack pointer", "xchgq %rax, %rsp"),
            ("sets the stack pointer", "mulx %rcx, %rsp, %rax"),
            ("sets the stack pointer", "subl $64, %esp"),
            ("dynamically moves", "subq %rax, %rsp"),
            ("nested stack frame", "enter $64, $0; leave"),
        ] {
            let error = audit(body).unwrap_err();
            assert!(error.contains(why), "{body}: {error}");
        }
    }
}
