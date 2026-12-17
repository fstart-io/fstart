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
use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};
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
    let imm = match insn.op1_kind() {
        OpKind::Immediate8 => insn.immediate8() as i8 as i64 as u64,
        OpKind::Immediate8to16 => insn.immediate8to16() as i64 as u64,
        OpKind::Immediate8to32 => insn.immediate8to32() as i64 as u64,
        OpKind::Immediate8to64 => insn.immediate8to64() as u64,
        OpKind::Immediate16 => insn.immediate16() as i16 as i64 as u64,
        OpKind::Immediate32 => insn.immediate32() as i32 as i64 as u64,
        OpKind::Immediate32to64 => insn.immediate32to64() as u64,
        OpKind::Immediate64 => insn.immediate64(),
        _ => return None,
    };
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

/// Extract a non-negative immediate byte count from `sub sp, imm` / `add sp, imm`.
#[cfg(not(target_arch = "wasm32"))]
fn sp_imm_delta(insn: &iced_x86::Instruction) -> Option<u64> {
    let signed: i64 = match insn.op1_kind() {
        OpKind::Immediate8 => i64::from(insn.immediate8() as i8),
        OpKind::Immediate8to16 => i64::from(insn.immediate8to16()),
        OpKind::Immediate8to32 => i64::from(insn.immediate8to32()),
        OpKind::Immediate8to64 => insn.immediate8to64(),
        OpKind::Immediate16 => i64::from(insn.immediate16() as i16),
        OpKind::Immediate32 => i64::from(insn.immediate32() as i32),
        OpKind::Immediate32to64 => insn.immediate32to64(),
        OpKind::Immediate64 => insn.immediate64() as i64,
        _ => return None,
    };
    u64::try_from(signed).ok()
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
    let mut stack_sizes = parse_stack_sizes(file)?.ok_or_else(|| {
        "missing .stack_sizes section (compile with -Zemit-stack-sizes and keep .stack_sizes in linker script)".to_string()
    })?;
    let text = file
        .section_by_name(".text")
        .ok_or_else(|| "no .text section for stack audit".to_string())?;
    let bytes = text
        .data()
        .map_err(|e| format!("failed to read .text: {e}"))?;
    let text_vma = text.address();
    let text_end = text_vma
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| "section extent overflow".to_string())?;
    let functions = collect_text_functions(file, text.index(), Some(&spec.entry_symbol));
    let func_by_addr: BTreeMap<u64, &TextFunction> =
        functions.iter().map(|f| (f.start, f)).collect();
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

    let is_64 = file.is_64();
    let bitness = if is_64 { 64 } else { 32 };
    let ret_addr_bytes = if is_64 { 8u64 } else { 4u64 };
    let native_sp = if is_64 { Register::RSP } else { Register::ESP };

    // Outgoing direct-call and tail-call edges: (callee_addr, call_push_bytes).
    let mut edges: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
    // Per-function indirect-call child slack (charged once per function as a
    // sibling of its direct callees, since sequential calls reuse the stack).
    let mut indirect_child_slack: BTreeMap<u64, u64> = BTreeMap::new();
    let mut indirect_calls = 0usize;
    let mut queue = vec![entry.start];
    let mut visited = BTreeSet::new();

    while let Some(addr) = queue.pop() {
        if !visited.insert(addr) {
            continue;
        }
        let func = func_by_addr
            .get(&addr)
            .ok_or_else(|| format!("call target {addr:#x} has no STT_FUNC symbol"))?;
        if func.start < text_vma || func.end > text_end {
            return Err(format!("function {} lies outside .text", func.name));
        }
        let start_off = (func.start - text_vma) as usize;
        let end_off = (func.end - text_vma) as usize;
        let func_bytes = &bytes[start_off..end_off];
        if let std::collections::btree_map::Entry::Vacant(slot) = stack_sizes.entry(addr) {
            if is_zero_stack_leaf(bitness, func_bytes, func.start, func.end) {
                slot.insert(0);
            } else {
                return Err(format!(
                    "reachable function {} ({addr:#x}) has no .stack_sizes entry",
                    func.name
                ));
            }
        }
        let panic_sink_slack = match spec.panic_paths {
            PanicPaths::TerminalSink { slack } if panic_sink_addrs.contains(&addr) => Some(slack),
            _ => None,
        };
        // Pre-pass: collect intra-function non-call branch targets so
        // basic-block-local outgoing argument tracking (`pending_arg_pushes`)
        // does not leak from a diverging/cold block into the next linear block.
        let mut branch_targets: BTreeSet<u64> = BTreeSet::new();
        {
            let mut pre = Decoder::with_ip(bitness, func_bytes, func.start, DecoderOptions::NONE);
            while pre.can_decode() {
                let insn = pre.decode();
                if insn.mnemonic() != Mnemonic::Call
                    && matches!(
                        insn.op0_kind(),
                        OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
                    )
                {
                    let target = insn.near_branch_target();
                    if target > func.start && target < func.end {
                        branch_targets.insert(target);
                    }
                }
            }
        }
        let mut decoder = Decoder::with_ip(bitness, func_bytes, func.start, DecoderOptions::NONE);
        let mut out = Vec::new();
        let mut align_slack = panic_sink_slack.unwrap_or(0);
        let mut in_prologue = true;
        let mut pending_arg_pushes = 0u64;
        let mut max_intra_stack = 0u64;
        while decoder.can_decode() {
            let insn = decoder.decode();
            if branch_targets.contains(&insn.ip()) {
                in_prologue = false;
                pending_arg_pushes = 0;
            }
            if insn.is_invalid() {
                return Err(format!(
                    "function {}+{:#x} contains an invalid instruction, breaking static stack-depth audit",
                    func.name,
                    insn.ip() - func.start,
                ));
            }
            if insn.mnemonic() == Mnemonic::And
                && insn.op0_kind() == OpKind::Register
                && matches!(
                    insn.op0_register(),
                    Register::RSP | Register::ESP | Register::SP | Register::SPL
                )
            {
                in_prologue = false;
                if insn.op0_register() != native_sp {
                    return Err(format!(
                        "function {}+{:#x} partially realigns the stack pointer, breaking static stack-depth proof",
                        func.name,
                        insn.ip() - func.start,
                    ));
                }
                if let Some(slack) = stack_realign_slack(&insn, is_64) {
                    align_slack = align_slack
                        .checked_add(slack)
                        .ok_or_else(|| "stack alignment slack overflow".to_string())?;
                } else {
                    return Err(format!(
                        "function {}+{:#x} dynamically realigns the stack pointer, breaking static stack-depth proof",
                        func.name,
                        insn.ip() - func.start,
                    ));
                }
                continue;
            }
            if insn.mnemonic() == Mnemonic::Push {
                if in_prologue && insn.op0_kind() == OpKind::Register {
                    continue;
                }
                in_prologue = false;
                pending_arg_pushes = pending_arg_pushes
                    .checked_add(ret_addr_bytes)
                    .ok_or_else(|| "outgoing argument push overflow".to_string())?;
                max_intra_stack = max_intra_stack.max(pending_arg_pushes);
                continue;
            }
            if matches!(
                insn.mnemonic(),
                Mnemonic::Pushf | Mnemonic::Pushfd | Mnemonic::Pushfq
            ) {
                in_prologue = false;
                pending_arg_pushes = pending_arg_pushes
                    .checked_add(ret_addr_bytes)
                    .ok_or_else(|| "outgoing flags push overflow".to_string())?;
                max_intra_stack = max_intra_stack.max(pending_arg_pushes);
                continue;
            }
            if in_prologue {
                if insn.mnemonic() == Mnemonic::Sub
                    && insn.op0_kind() == OpKind::Register
                    && insn.op0_register() == native_sp
                {
                    // Initial frame allocation is already recorded in `.stack_sizes`.
                    in_prologue = false;
                    continue;
                }
                let frame_setup = matches!(
                    insn.mnemonic(),
                    Mnemonic::Nop | Mnemonic::Endbr32 | Mnemonic::Endbr64
                ) || (insn.mnemonic() == Mnemonic::Mov
                    && insn.op0_kind() == OpKind::Register
                    && insn.op1_kind() == OpKind::Register
                    && matches!(insn.op0_register(), Register::RBP | Register::EBP)
                    && insn.op1_register() == native_sp);
                if !frame_setup {
                    in_prologue = false;
                }
            }
            if insn.mnemonic() == Mnemonic::Call {
                if matches!(
                    insn.op0_kind(),
                    OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
                ) {
                    let target = insn.near_branch_target();
                    let is_i386_pic_pair = !is_64
                        && insn.op0_kind() == OpKind::NearBranch32
                        && target == insn.next_ip()
                        && target < func.end
                        && {
                            let next_off = (target - func.start) as usize;
                            let mut peek = Decoder::with_ip(
                                32,
                                &func_bytes[next_off..],
                                target,
                                DecoderOptions::NONE,
                            );
                            let next = peek.decode();
                            next.mnemonic() == Mnemonic::Pop
                                && next.op0_kind() == OpKind::Register
                                && matches!(
                                    next.op0_register(),
                                    Register::EAX
                                        | Register::ECX
                                        | Register::EDX
                                        | Register::EBX
                                        | Register::EBP
                                        | Register::ESI
                                        | Register::EDI
                                )
                        };
                    if is_i386_pic_pair {
                        // i386 PIC `call +0; pop reg` PC materialization: pushes
                        // one return address and the next `pop reg` restores it.
                        pending_arg_pushes = pending_arg_pushes
                            .checked_add(ret_addr_bytes)
                            .ok_or_else(|| "PIC call stack overflow".to_string())?;
                        max_intra_stack = max_intra_stack.max(pending_arg_pushes);
                    } else if panic_sink_slack.is_none() {
                        let call_push = ret_addr_bytes
                            .checked_add(pending_arg_pushes)
                            .ok_or_else(|| "call stack push overflow".to_string())?;
                        out.push((target, call_push));
                        queue.push(target);
                    }
                } else if panic_sink_slack.is_none() {
                    let call_push = ret_addr_bytes
                        .checked_add(pending_arg_pushes)
                        .ok_or_else(|| "call stack push overflow".to_string())?;
                    match spec.indirect {
                        IndirectControlFlow::Forbid => {
                            return Err(format!(
                                "function {}+{:#x} performs an indirect call, breaking static stack-depth proof",
                                func.name,
                                insn.ip() - func.start,
                            ));
                        }
                        IndirectControlFlow::AllowWithSlack { per_indirect_call } => {
                            indirect_calls += 1;
                            let slack = call_push
                                .checked_add(per_indirect_call)
                                .ok_or_else(|| "indirect call slack overflow".to_string())?;
                            indirect_child_slack
                                .entry(addr)
                                .and_modify(|existing| *existing = (*existing).max(slack))
                                .or_insert(slack);
                        }
                    }
                }
            } else if insn.mnemonic() == Mnemonic::Jmp
                && !matches!(
                    insn.op0_kind(),
                    OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
                )
            {
                if panic_sink_slack.is_none() {
                    match spec.indirect {
                        IndirectControlFlow::Forbid => {
                            return Err(format!(
                                "function {}+{:#x} performs an indirect jump, breaking static stack-depth proof",
                                func.name,
                                insn.ip() - func.start,
                            ));
                        }
                        IndirectControlFlow::AllowWithSlack { per_indirect_call } => {
                            let slack = pending_arg_pushes
                                .checked_add(per_indirect_call)
                                .ok_or_else(|| "indirect jump slack overflow".to_string())?;
                            indirect_child_slack
                                .entry(addr)
                                .and_modify(|existing| *existing = (*existing).max(slack))
                                .or_insert(slack);
                        }
                    }
                }
                pending_arg_pushes = 0;
            } else if matches!(
                insn.op0_kind(),
                OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
            ) {
                let target = insn.near_branch_target();
                let is_distinct_func = target != func.start && func_by_addr.contains_key(&target);
                if is_distinct_func || target < func.start || target >= func.end {
                    // Tail call or cross-function branch: does not push a new
                    // return address, but the callee executes on this stack.
                    if panic_sink_slack.is_none() {
                        out.push((target, pending_arg_pushes));
                        queue.push(target);
                    }
                    pending_arg_pushes = 0;
                } else if insn.mnemonic() == Mnemonic::Jmp {
                    // Unconditional intra-function jump ends the linear block.
                    pending_arg_pushes = 0;
                }
            } else if matches!(
                insn.mnemonic(),
                Mnemonic::Pop | Mnemonic::Popf | Mnemonic::Popfd | Mnemonic::Popfq
            ) {
                pending_arg_pushes = pending_arg_pushes.saturating_sub(ret_addr_bytes);
            } else if insn.mnemonic() == Mnemonic::Sub
                && insn.op0_kind() == OpKind::Register
                && insn.op0_register() == native_sp
            {
                if let Some(delta) = sp_imm_delta(&insn) {
                    pending_arg_pushes = pending_arg_pushes
                        .checked_add(delta)
                        .ok_or_else(|| "stack sub delta overflow".to_string())?;
                    max_intra_stack = max_intra_stack.max(pending_arg_pushes);
                } else {
                    return Err(format!(
                        "function {}+{:#x} dynamically subtracts from the stack pointer, breaking static stack-depth audit",
                        func.name,
                        insn.ip() - func.start,
                    ));
                }
            } else if insn.mnemonic() == Mnemonic::Add
                && insn.op0_kind() == OpKind::Register
                && insn.op0_register() == native_sp
            {
                if let Some(delta) = sp_imm_delta(&insn) {
                    pending_arg_pushes = pending_arg_pushes.saturating_sub(delta);
                } else {
                    pending_arg_pushes = 0;
                }
            } else if matches!(insn.mnemonic(), Mnemonic::Leave | Mnemonic::Ret) {
                pending_arg_pushes = 0;
            }
        }
        if align_slack != 0 {
            let entry = stack_sizes.get_mut(&addr).unwrap();
            *entry = entry
                .checked_add(align_slack)
                .ok_or_else(|| "stack size overflow".to_string())?;
        }
        if max_intra_stack != 0 {
            indirect_child_slack
                .entry(addr)
                .and_modify(|existing| *existing = (*existing).max(max_intra_stack))
                .or_insert(max_intra_stack);
        }
        edges.insert(addr, out);
    }

    // DFS with cycle detection and memoization.
    let mut memo: BTreeMap<u64, (u64, Vec<(String, u64)>)> = BTreeMap::new();
    let mut active: Vec<u64> = Vec::new();

    #[expect(
        clippy::type_complexity,
        reason = "the call graph maps of one depth-first walk"
    )]
    fn dfs(
        addr: u64,
        func_by_addr: &BTreeMap<u64, &TextFunction>,
        stack_sizes: &BTreeMap<u64, u64>,
        edges: &BTreeMap<u64, Vec<(u64, u64)>>,
        indirect_child_slack: &BTreeMap<u64, u64>,
        active: &mut Vec<u64>,
        memo: &mut BTreeMap<u64, (u64, Vec<(String, u64)>)>,
    ) -> Result<(u64, Vec<(String, u64)>), String> {
        if let Some(cached) = memo.get(&addr) {
            return Ok(cached.clone());
        }
        if let Some(pos) = active.iter().position(|&a| a == addr) {
            let cycle = active[pos..]
                .iter()
                .chain(core::iter::once(&addr))
                .map(|a| func_by_addr[a].name.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(format!(
                "call graph contains recursion ({cycle}), breaking static stack-depth proof"
            ));
        }
        active.push(addr);
        let frame = stack_sizes[&addr];
        let mut worst_child = 0u64;
        let mut worst_chain = Vec::new();
        if let Some(&slack) = indirect_child_slack.get(&addr) {
            worst_child = slack;
            worst_chain = vec![("<indirect call>".to_string(), slack)];
        }
        if let Some(callees) = edges.get(&addr) {
            for &(callee, push_bytes) in callees {
                let (callee_total, callee_chain) = dfs(
                    callee,
                    func_by_addr,
                    stack_sizes,
                    edges,
                    indirect_child_slack,
                    active,
                    memo,
                )?;
                let cost = push_bytes
                    .checked_add(callee_total)
                    .ok_or_else(|| "stack cost overflow".to_string())?;
                if cost > worst_child {
                    worst_child = cost;
                    worst_chain = callee_chain;
                }
            }
        }
        active.pop();
        let total = frame
            .checked_add(worst_child)
            .ok_or_else(|| "stack total overflow".to_string())?;
        let mut chain = vec![(func_by_addr[&addr].name.clone(), frame)];
        chain.extend(worst_chain);
        memo.insert(addr, (total, chain.clone()));
        Ok((total, chain))
    }

    let (handler_worst, chain) = dfs(
        entry.start,
        &func_by_addr,
        &stack_sizes,
        &edges,
        &indirect_child_slack,
        &mut active,
        &mut memo,
    )?;
    let worst_bytes = handler_worst
        .checked_add(spec.entry_overhead)
        .ok_or_else(|| "stack total overflow".to_string())?;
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
        indirect_calls,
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
}
