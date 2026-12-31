//! Operand split for x86-64 code: a reversible reordering that a following codec
//! compresses better.
//!
//! Displacements, immediates and jump targets cut every repeated instruction
//! sequence into pieces. The split leaves prefixes, opcodes, ModRM and SIB in
//! place and moves each kind of operand to a stream of its own. Call, jump and
//! RIP-relative targets become absolute, so everybody who names the same
//! target writes the same bytes. The idea is that of Furl's `codec/exe` and
//! kkrunchy's disassembly filter, without operand models.
//!
//! What an instruction is follows from its head alone, and the head stays in
//! order, so the decoder takes the same decisions as the encoder. Bytes that
//! are no instruction only cost ratio.
//!
//! What [`Token::scan`] takes for a head or an operand is part of the format:
//! to change it takes another compression type.
//!
//! Layout: a [`Header`], the bytes in front of the code, the heads, the streams
//! in the order of [`Stream`], and the bytes behind the code. Nothing is added
//! but the header, so [`split_size`] is known without looking inside.

use zerocopy::little_endian::U32;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

/// The input is not the split form of an output of this size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitError;

const STREAMS: usize = 8;

/// Where an operand goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Stream {
    Disp8 = 1,
    Imm8,
    Rel8,
    /// Near calls and jumps, as absolute targets.
    Branch,
    /// Conditional jumps, mostly within a function: as they are.
    Jcc,
    /// RIP-relative addresses, as absolute targets.
    Address,
    Disp32,
    Imm32,
}

#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct Header {
    code_at: U32,
    code_size: U32,
    heads: U32,
    streams: [U32; STREAMS],
}

/// Size of the split form of `size` bytes.
#[must_use]
pub const fn split_size(size: u64) -> Option<u64> {
    size.checked_add(size_of::<Header>() as u64)
}

/// What follows an opcode.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Operand {
    None,
    Imm8,
    /// Two bytes with an operand-size prefix, else four.
    ImmZ,
    /// `mov r, imm`: eight bytes with REX.W.
    ImmV,
    Rel8,
    Branch,
    Jcc,
    /// `A0..=A3`: an address of eight bytes.
    Offset,
    Fixed2,
    Fixed3,
    /// `F6`/`F7`: an immediate only for TEST.
    Group3Byte,
    Group3,
}

#[derive(Clone, Copy)]
struct Opcode(u8);

impl Opcode {
    const MODRM: u8 = 0x80;

    const fn new(modrm: bool, operand: Operand) -> Self {
        Self(operand as u8 | if modrm { Self::MODRM } else { 0 })
    }
    const fn has_modrm(self) -> bool {
        self.0 & Self::MODRM != 0
    }
    #[inline(always)]
    const fn operand(self) -> Operand {
        match self.0 & !Self::MODRM {
            0 => Operand::None,
            1 => Operand::Imm8,
            2 => Operand::ImmZ,
            3 => Operand::ImmV,
            4 => Operand::Rel8,
            5 => Operand::Branch,
            6 => Operand::Jcc,
            7 => Operand::Offset,
            8 => Operand::Fixed2,
            9 => Operand::Fixed3,
            10 => Operand::Group3Byte,
            _ => Operand::Group3,
        }
    }
}

static ONE_BYTE: [Opcode; 256] = {
    let mut table = [Opcode::new(false, Operand::None); 256];
    let mut op = 0;
    while op < 256 {
        table[op] = match op {
            0x00..=0x3f => match op & 7 {
                0..=3 => Opcode::new(true, Operand::None),
                4 => Opcode::new(false, Operand::Imm8),
                5 => Opcode::new(false, Operand::ImmZ),
                _ => Opcode::new(false, Operand::None),
            },
            0x68 | 0xa9 => Opcode::new(false, Operand::ImmZ),
            0x69 | 0x81 | 0xc7 => Opcode::new(true, Operand::ImmZ),
            0x6a | 0xa8 | 0xb0..=0xb7 | 0xcd | 0xd4 | 0xd5 | 0xe4..=0xe7 => {
                Opcode::new(false, Operand::Imm8)
            }
            0x6b | 0x80 | 0x82 | 0x83 | 0xc0 | 0xc1 | 0xc6 => Opcode::new(true, Operand::Imm8),
            0x62 | 0x63 | 0x84..=0x8f | 0xc4 | 0xc5 | 0xd0..=0xd3 | 0xd8..=0xdf | 0xfe | 0xff => {
                Opcode::new(true, Operand::None)
            }
            0x70..=0x7f | 0xe0..=0xe3 | 0xeb => Opcode::new(false, Operand::Rel8),
            0xa0..=0xa3 => Opcode::new(false, Operand::Offset),
            0xb8..=0xbf => Opcode::new(false, Operand::ImmV),
            0xc2 | 0xca => Opcode::new(false, Operand::Fixed2),
            0xc8 => Opcode::new(false, Operand::Fixed3),
            0xe8 | 0xe9 => Opcode::new(false, Operand::Branch),
            0xf6 => Opcode::new(true, Operand::Group3Byte),
            0xf7 => Opcode::new(true, Operand::Group3),
            _ => Opcode::new(false, Operand::None),
        };
        op += 1;
    }
    table
};

/// Opcodes behind `0F`.
static TWO_BYTE: [Opcode; 256] = {
    let mut table = [Opcode::new(true, Operand::None); 256];
    let mut op = 0;
    while op < 256 {
        table[op] = match op {
            0x04..=0x0c | 0x0e | 0x30..=0x37 | 0x77 | 0xa0..=0xa2 | 0xa8..=0xaa | 0xc8..=0xcf => {
                Opcode::new(false, Operand::None)
            }
            0x70..=0x73 | 0xa4 | 0xac | 0xba | 0xc2 | 0xc4..=0xc6 => {
                Opcode::new(true, Operand::Imm8)
            }
            0x80..=0x8f => Opcode::new(false, Operand::Jcc),
            _ => Opcode::new(true, Operand::None),
        };
        op += 1;
    }
    table
};

/// The longest head: four legacy prefixes, REX, three opcode bytes, ModRM, SIB
/// and eight bytes of an operand that stays in place, rounded up.
const WINDOW: usize = 24;
const MAX_PREFIXES: usize = 4;

/// An instruction as the split sees it: `head` bytes that stay, then a
/// displacement, then an immediate or target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Token {
    head: usize,
    disp: Option<Stream>,
    imm: Option<Stream>,
}

impl Stream {
    const ALL: [Self; STREAMS] = [
        Self::Disp8,
        Self::Imm8,
        Self::Rel8,
        Self::Branch,
        Self::Jcc,
        Self::Address,
        Self::Disp32,
        Self::Imm32,
    ];

    #[inline(always)]
    const fn width(self) -> usize {
        match self {
            Self::Disp8 | Self::Imm8 | Self::Rel8 => 1,
            _ => 4,
        }
    }
    /// What is added to an operand whose instruction ends at `next`.
    #[inline(always)]
    const fn base(self, next: usize) -> u32 {
        match self {
            Self::Branch | Self::Address => next as u32,
            _ => 0,
        }
    }
}

impl Token {
    #[inline(always)]
    fn size(self) -> usize {
        self.head + self.disp.map_or(0, Stream::width) + self.imm.map_or(0, Stream::width)
    }

    /// Reads the instruction that begins `bytes`. Only looks at bytes of the
    /// head, which are the same on both sides.
    #[inline(always)]
    fn scan(bytes: &[u8; WINDOW]) -> Self {
        let mut at = 0;
        let mut narrow = false;
        while at < MAX_PREFIXES {
            match bytes[at] {
                0x66 => narrow = true,
                0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 | 0x67 | 0xf0 | 0xf2 | 0xf3 => {}
                _ => break,
            }
            at += 1;
        }
        let mut wide = false;
        if bytes[at] & 0xf0 == 0x40 {
            wide = bytes[at] & 8 != 0;
            at += 1;
        }
        let first = bytes[at];
        let vector = matches!(first, 0x62 | 0xc4 | 0xc5);
        at += 1;
        let three_byte = |map: u8| match map {
            1 => None,
            3 => Some(Opcode::new(true, Operand::Imm8)),
            _ => Some(Opcode::new(true, Operand::None)),
        };
        let opcode = if vector {
            let (skip, map) = match first {
                0xc5 => (1, 1),
                0xc4 => (2, bytes[at] & 0x1f),
                _ => (3, bytes[at] & 7),
            };
            at += skip + 1;
            // Vector instructions have no targets, whatever map 1 says without VEX.
            match three_byte(map).unwrap_or(TWO_BYTE[usize::from(bytes[at - 1])]) {
                op if op.operand() == Operand::Jcc => Opcode::new(true, Operand::None),
                op => op,
            }
        } else if first == 0x0f {
            let second = bytes[at];
            at += 1;
            match second {
                0x38 | 0x3a => {
                    at += 1;
                    let imm = if second == 0x3a {
                        Operand::Imm8
                    } else {
                        Operand::None
                    };
                    Opcode::new(true, imm)
                }
                _ => TWO_BYTE[usize::from(second)],
            }
        } else {
            ONE_BYTE[usize::from(first)]
        };

        let mut disp = None;
        let mut group = 0;
        if opcode.has_modrm() {
            let modrm = bytes[at];
            at += 1;
            group = modrm >> 3 & 7;
            let (place, rm) = (modrm >> 6, modrm & 7);
            if place != 3 {
                let mut base = rm;
                if rm == 4 {
                    base = bytes[at] & 7;
                    at += 1;
                }
                disp = match place {
                    1 => Some(Stream::Disp8),
                    2 => Some(Stream::Disp32),
                    _ if base != 5 => None,
                    _ if rm == 5 => Some(Stream::Address),
                    _ => Some(Stream::Disp32),
                };
            }
        }
        let sized = |at: &mut usize| {
            if narrow {
                // Rare: stays in the head, which only works if nothing is in front.
                *at += if disp.is_none() { 2 } else { 0 };
                None
            } else {
                Some(Stream::Imm32)
            }
        };
        let imm = match opcode.operand() {
            Operand::None => None,
            Operand::Imm8 => Some(Stream::Imm8),
            Operand::ImmZ => sized(&mut at),
            Operand::ImmV if wide => {
                at += 8;
                None
            }
            Operand::ImmV => sized(&mut at),
            Operand::Rel8 => Some(Stream::Rel8),
            Operand::Branch => Some(Stream::Branch),
            Operand::Jcc => Some(Stream::Jcc),
            Operand::Offset => {
                at += 8;
                None
            }
            Operand::Fixed2 => {
                at += 2;
                None
            }
            Operand::Fixed3 => {
                at += 3;
                None
            }
            Operand::Group3Byte => (group < 2).then_some(Stream::Imm8),
            Operand::Group3 if group < 2 => sized(&mut at),
            Operand::Group3 => None,
        };
        Self {
            head: at,
            disp,
            imm,
        }
    }
}

/// The next [`WINDOW`] bytes, with zeros behind the end.
#[inline(always)]
fn window(bytes: &[u8], at: usize) -> [u8; WINDOW] {
    if let Some(all) = bytes.get(at..).and_then(|rest| rest.first_chunk()) {
        return *all;
    }
    let mut padded = [0; WINDOW];
    let rest = bytes.get(at..).unwrap_or(&[]);
    padded[..rest.len()].copy_from_slice(rest);
    padded
}

/// Undo [`split`]. `output` must have exactly the size of the original.
pub fn join(input: &[u8], output: &mut [u8]) -> Result<(), SplitError> {
    let (header, _) = Header::ref_from_prefix(input).map_err(|_| SplitError)?;
    if input.len() - size_of::<Header>() != output.len() {
        return Err(SplitError);
    }
    let code_at = header.code_at.get() as usize;
    let code_end = code_at
        .checked_add(header.code_size.get() as usize)
        .filter(|&end| end <= output.len())
        .ok_or(SplitError)?;
    let before = size_of::<Header>() + code_at;
    let after = size_of::<Header>() + code_end;
    output[..code_at].copy_from_slice(&input[size_of::<Header>()..before]);
    output[code_end..].copy_from_slice(&input[after..]);

    let heads_end = before
        .checked_add(header.heads.get() as usize)
        .filter(|&end| end <= after)
        .ok_or(SplitError)?;
    let mut streams = [0; SLOTS];
    let mut ends = [0; SLOTS];
    let mut end = heads_end;
    for (i, size) in header.streams.iter().enumerate() {
        streams[i + 1] = end;
        end = end
            .checked_add(size.get() as usize)
            .filter(|&end| end <= after)
            .ok_or(SplitError)?;
        ends[i + 1] = end;
    }
    let mut joiner = Joiner {
        input,
        heads: before..heads_end,
        streams,
    };
    joiner.run(&mut output[..code_end], code_at)?;
    if end != after || !joiner.heads.is_empty() || joiner.streams != ends {
        return Err(SplitError);
    }
    Ok(())
}

/// Room for every value of [`STREAM`].
const SLOTS: usize = 16;

/// Puts the instructions together. Positions are only compared with the
/// ends of their streams once all of them are complete: until then a
/// damaged stream gives wrong bytes, as it also does for what it says.
struct Joiner<'a> {
    input: &'a [u8],
    heads: core::ops::Range<usize>,
    /// Positions by [`Stream`]; the first one stands for no operand.
    streams: [usize; SLOTS],
}

impl Joiner<'_> {
    fn run(&mut self, output: &mut [u8], mut at: usize) -> Result<(), SplitError> {
        while at < output.len() {
            at = self.step(output, at)?;
        }
        Ok(())
    }

    /// The instruction at `at`. Returns where the next one begins.
    #[inline(always)]
    fn step(&mut self, output: &mut [u8], at: usize) -> Result<usize, SplitError> {
        match self.common(output, at) {
            Some(next) => Ok(next),
            None => self.any(output, at),
        }
    }

    /// An instruction that [`Quick`] knows, far from the end: without branches
    /// that depend on what it is.
    #[inline(always)]
    fn common(&mut self, output: &mut [u8], at: usize) -> Option<usize> {
        let room = output.get_mut(at..)?.first_chunk_mut()?;
        // Also reads what stands behind the last heads. An instruction only
        // takes its own bytes, unless the heads are damaged: then they end
        // elsewhere than they should.
        let head = u64::from_le_bytes(*self.input.get(self.heads.start..)?.first_chunk()?);
        self.put_quick(room, at, head, Quick::scan(head)?)
    }

    /// Writes an instruction that belongs at `at` to `room`. Returns where the
    /// next one begins, or `None` with nothing moved.
    #[inline(always)]
    fn put_quick(
        &mut self,
        room: &mut [u8; WINDOW],
        at: usize,
        head: u64,
        Quick {
            head: disp_at,
            disp,
            imm,
        }: Quick,
    ) -> Option<usize> {
        let imm_at = disp_at + usize::from(WIDTHS[disp]);
        let next = at + imm_at + usize::from(WIDTHS[imm]);

        // Nothing moves before both are read: `any` starts over from here.
        let stored = |stream: usize| {
            let bytes = self.input.get(self.streams[stream]..)?.first_chunk()?;
            Some(u32::from_le_bytes(*bytes).wrapping_sub(next as u32 & BASES[stream]))
        };
        let (disp_value, imm_value) = (stored(disp)?, stored(imm)?);
        room[..8].copy_from_slice(&head.to_le_bytes());
        for (stream, to, value) in [(disp, disp_at, disp_value), (imm, imm_at, imm_value)] {
            // At most 5 + 4; the mask says so to the compiler.
            room[to & 15..][..4].copy_from_slice(&value.to_le_bytes());
            self.streams[stream] += usize::from(WIDTHS[stream]);
        }
        self.heads.start += disp_at;
        Some(next)
    }

    /// Any instruction, and the last ones.
    #[cold]
    #[inline(never)]
    fn any(&mut self, output: &mut [u8], at: usize) -> Result<usize, SplitError> {
        let heads = self.input.get(self.heads.clone()).ok_or(SplitError)?;
        let bytes = window(heads, 0);
        let token = Token::scan(&bytes);
        let room = &mut output[at..];
        if token.size() <= room.len() {
            return self.put(room, at, &bytes, token);
        }
        // The code ends within an instruction, which was left alone.
        if heads.len() != room.len() {
            return Err(SplitError);
        }
        room.copy_from_slice(heads);
        self.heads.start = self.heads.end;
        Ok(output.len())
    }

    /// Writes an instruction that belongs at `at` to `room`, which it fits.
    /// Returns where the next one begins.
    #[inline(always)]
    fn put(
        &mut self,
        room: &mut [u8],
        at: usize,
        head: &[u8; WINDOW],
        token: Token,
    ) -> Result<usize, SplitError> {
        let next = at + token.size();
        room[..token.head].copy_from_slice(&head[..token.head]);
        self.heads.start += token.head;
        let mut to = token.head;
        for stream in [token.disp, token.imm].into_iter().flatten() {
            let position = &mut self.streams[stream as usize];
            let width = stream.width();
            let operand = position
                .checked_add(width)
                .and_then(|end| self.input.get(*position..end))
                .ok_or(SplitError)?;
            if let &[a, b, c, d] = operand {
                let value = u32::from_le_bytes([a, b, c, d]).wrapping_sub(stream.base(next));
                room[to..to + 4].copy_from_slice(&value.to_le_bytes());
            } else {
                room[to] = operand[0];
            }
            *position += width;
            to += width;
        }
        Ok(next)
    }
}

/// What [`Token::scan`] says about an instruction without legacy prefixes and
/// with a common opcode, from its first eight bytes and without branches.
#[derive(Clone, Copy)]
struct Quick {
    head: usize,
    /// Each a [`Stream`], or 0.
    disp: usize,
    imm: usize,
}

impl Quick {
    #[inline(always)]
    fn scan(head: u64) -> Option<Self> {
        let rex = u64::from(head & 0xf0 == 0x40);
        let mut rest = head >> (8 * rex);
        let escaped = u64::from(rest & 0xff == 0x0f);
        rest >>= 8 * escaped;
        let opcode = COMMON[((escaped << 8) | (rest & 0xff)) as usize];
        let modrm = MODRM[(rest >> 8 & 0xff) as usize] & 0u8.wrapping_sub(opcode >> 7);
        if opcode & RARE != 0 || (opcode & WIDENS != 0 && rex != 0 && head & 8 != 0) {
            return None;
        }
        let mut disp = usize::from(modrm & STREAM);
        if modrm & SIB_ALONE != 0 && rest >> 16 & 7 == 5 {
            disp = Stream::Disp32 as usize;
        }
        Some(Self {
            head: (rex + escaped + 1) as usize + usize::from(modrm >> 4 & 3),
            disp,
            imm: usize::from(opcode & STREAM),
        })
    }
}

/// The lower bits of [`COMMON`] and [`MODRM`]: a [`Stream`], or 0.
const STREAM: u8 = 0x0f;
const HAS_MODRM: u8 = 0x80;
/// Left to [`Token::scan`].
const RARE: u8 = 0x40;
/// Has a longer immediate with REX.W.
const WIDENS: u8 = 0x20;
/// ModRM with a SIB byte, whose base may stand for a displacement alone.
const SIB_ALONE: u8 = 0x80;

/// [`Stream::width`] by stream, 0 for no operand.
static WIDTHS: [u8; SLOTS] = {
    let mut table = [0; SLOTS];
    let mut i = 0;
    while i < STREAMS {
        table[Stream::ALL[i] as usize] = Stream::ALL[i].width() as u8;
        i += 1;
    }
    table
};

/// [`Stream::base`] by stream, as a mask for the address it takes.
static BASES: [u32; SLOTS] = {
    let mut table = [0; SLOTS];
    let mut i = 0;
    while i < STREAMS {
        table[Stream::ALL[i] as usize] = Stream::ALL[i].base(u32::MAX as usize);
        i += 1;
    }
    table
};

/// What follows an opcode, those behind `0F` in the second half.
static COMMON: [u8; 512] = {
    let mut table = [RARE; 512];
    let mut i = 0;
    while i < 512 {
        let (escaped, op) = (i >= 256, i & 255);
        let opcode = if escaped { TWO_BYTE[op] } else { ONE_BYTE[op] };
        let special = if escaped {
            matches!(op, 0x38 | 0x3a)
        } else {
            matches!(
                op,
                0x0f | 0x26 | 0x2e | 0x36 | 0x3e | 0x62 | 0x64
                    ..=0x67 | 0xc4 | 0xc5 | 0xf0 | 0xf2 | 0xf3
            )
        };
        let operand = match opcode.operand() {
            Operand::None => Some(0),
            Operand::Imm8 => Some(Stream::Imm8 as u8),
            Operand::ImmZ => Some(Stream::Imm32 as u8),
            Operand::ImmV => Some(Stream::Imm32 as u8 | WIDENS),
            Operand::Rel8 => Some(Stream::Rel8 as u8),
            Operand::Branch => Some(Stream::Branch as u8),
            Operand::Jcc => Some(Stream::Jcc as u8),
            _ => None,
        };
        if let Some(operand) = operand
            && !special
        {
            table[i] = operand | if opcode.has_modrm() { HAS_MODRM } else { 0 };
        }
        i += 1;
    }
    table
};

/// A stream, how many bytes ModRM and SIB have << 4, [`SIB_ALONE`].
static MODRM: [u8; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let (place, rm) = (i >> 6, i & 7);
        let sib = place != 3 && rm == 4;
        let stream = match place {
            0 if rm == 5 => Stream::Address as u8,
            1 => Stream::Disp8 as u8,
            2 => Stream::Disp32 as u8,
            _ => 0,
        };
        table[i] = stream
            | if sib { 2 << 4 } else { 1 << 4 }
            | if sib && place == 0 { SIB_ALONE } else { 0 };
        i += 1;
    }
    table
};

#[cfg(any(feature = "std", kani))]
impl Token {
    /// The operands of this instruction, which `text` begins with and which
    /// ends at `next`, as they go to their streams: in as many bytes as those
    /// are wide.
    fn operands(self, text: &[u8], next: usize) -> [Option<(Stream, [u8; 4])>; 2] {
        let mut from = self.head;
        [self.disp, self.imm].map(|stream| {
            let stream = stream?;
            let mut bytes = [0; 4];
            bytes[..stream.width()].copy_from_slice(&text[from..from + stream.width()]);
            from += stream.width();
            // Nothing is added to an operand of one byte.
            let value = u32::from_le_bytes(bytes).wrapping_add(stream.base(next));
            Some((stream, value.to_le_bytes()))
        })
    }
}

/// Reorder `data`, whose bytes in `code` are instructions.
#[cfg(feature = "std")]
#[must_use]
pub fn split(data: &[u8], code: core::ops::Range<usize>) -> std::vec::Vec<u8> {
    use std::vec::Vec;

    let text = &data[..code.end];
    let mut heads = Vec::new();
    let mut streams: [Vec<u8>; STREAMS] = Default::default();
    let mut at = code.start;
    while at < text.len() {
        let token = Token::scan(&window(text, at));
        let next = at + token.size();
        if next > text.len() {
            heads.extend_from_slice(&text[at..]);
            break;
        }
        heads.extend_from_slice(&text[at..at + token.head]);
        for (stream, bytes) in token.operands(&text[at..], next).into_iter().flatten() {
            streams[stream as usize - 1].extend_from_slice(&bytes[..stream.width()]);
        }
        at = next;
    }
    let size = |n: usize| U32::new(u32::try_from(n).expect("code of 4 GiB or more"));
    let header = Header {
        code_at: size(code.start),
        code_size: size(code.len()),
        heads: size(heads.len()),
        streams: streams.each_ref().map(|s| size(s.len())),
    };
    let mut out = header.as_bytes().to_vec();
    out.extend_from_slice(&data[..code.start]);
    out.extend_from_slice(&heads);
    streams.iter().for_each(|s| out.extend_from_slice(s));
    out.extend_from_slice(&data[code.end..]);
    out
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use object::{Object, ObjectSection};

    fn round_trip(data: &[u8], code: core::ops::Range<usize>) {
        let packed = split(data, code);
        assert_eq!(Some(packed.len() as u64), split_size(data.len() as u64));
        let mut back = std::vec![0xa5; data.len()];
        assert_eq!(join(&packed, &mut back), Ok(()));
        assert_eq!(back, data);
    }

    /// The code of this test, then short pieces of it: they cut instructions
    /// at every place and leave the last operands at the end of the split form.
    #[test]
    fn whatever_was_split_comes_back() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let exe = object::File::parse(&*exe).unwrap();
        let code = exe.section_by_name(".text").unwrap().data().unwrap();
        // Miri would take minutes for all of it.
        let code = &code[..code.len().min(if cfg!(miri) { 4 << 10 } else { 1 << 20 })];
        round_trip(code, 1000..code.len() - 77);
        for piece in code.windows(64).step_by(7) {
            round_trip(piece, 0..piece.len());
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    // `split` and `join` walk the code from its begin to its end, one
    // instruction at a time. Proven for one instruction, whatever its bytes:
    //
    // - `step` restores it from what `split` writes for it, also if the code
    //   ends within it, then stands at what was written for the next one, and
    //   leaves alone what is in front (`verify_step_restores_what_was_split`).
    // - From any state, also one that only damaged input leads to, `step` does
    //   not panic, and gets further or fails
    //   (`verify_step_is_safe_and_goes_on`).
    // - `join` does not panic on any header, whatever `run` leaves behind
    //   (`verify_join_is_safe_on_any_header`).
    //
    // These have slices of a few dozen bytes. The others take the parts of
    // `step` at any place in a slice, as targets are counted from there: `scan`
    // never looks behind the head it returns
    // (`verify_scan_depends_on_the_head_alone`), `Quick` says the same or
    // nothing (`verify_quick_agrees_with_scan`), `put` undoes `operands`
    // (`verify_put_undoes_operands`), and `put_quick` does the same to the
    // instruction, or nothing at all (`verify_put_quick_does_what_put_does`).
    //
    // Not proven, but argued:
    //
    // - Longer slices. A step reads `WINDOW` bytes of heads and four of each
    //   operand, and only compares positions with the ends of slices.
    // - All of the code, by induction: `run` does nothing but `step`. What
    //   `put_quick` writes behind an instruction is in the room of the next
    //   ones, which write all of their bytes later.
    //
    // Neither: that `split` and `join` agree on where heads and streams stand in
    // the file. The test and the fuzz target cover that.

    /// Room for both operands of an instruction side by side, and one more byte.
    const INPUT: usize = 9;

    fn any_stream() -> Option<Stream> {
        let i: usize = kani::any_where(|&i| i <= STREAMS);
        i.checked_sub(1).map(|i| Stream::ALL[i])
    }

    /// Anything within what `verify_scan_depends_on_the_head_alone` shows.
    fn any_token() -> Token {
        let token = Token {
            head: kani::any_where(|&n| n >= 1 && n <= WINDOW),
            disp: any_stream(),
            imm: any_stream(),
        };
        kani::assume(may_be_scanned(token));
        token
    }
    fn may_be_scanned(token: Token) -> bool {
        token.head >= 1
            && token.size() <= WINDOW
            && (token.disp.is_none() || token.disp != token.imm)
    }

    fn quick(token: Token) -> Quick {
        let slot = |stream: Option<Stream>| stream.map_or(0, |s| s as usize);
        Quick {
            head: token.head,
            disp: slot(token.disp),
            imm: slot(token.imm),
        }
    }

    /// Any place in a slice.
    fn any_at() -> usize {
        kani::any_where(|&at| at <= isize::MAX as usize)
    }

    fn any_joiner(input: &[u8]) -> Joiner<'_> {
        Joiner {
            input,
            heads: any_at()..kani::any(),
            streams: kani::any(),
        }
    }

    /// Eight bytes at a time, as every loop here raises the bound of all.
    fn assume_same_start(a: &[u8; WINDOW], b: &[u8; WINDOW], len: usize) {
        for i in 0..WINDOW / 8 {
            let word =
                |all: &[u8; WINDOW]| u64::from_le_bytes(*all[8 * i..].first_chunk().unwrap());
            let same = len.saturating_sub(8 * i).min(8) as u32;
            kani::assume((word(a) ^ word(b)).trailing_zeros() >= 8 * same);
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_scan_depends_on_the_head_alone() {
        let bytes: [u8; WINDOW] = kani::any();
        let token = Token::scan(&bytes);
        assert!(may_be_scanned(token));
        // Any one byte behind the head, and with it any number of them.
        let mut other = bytes;
        let i: usize = kani::any_where(|&i| i >= token.head && i < WINDOW);
        other[i] = kani::any();
        assert!(Token::scan(&other) == token);
        kani::cover!(token.head == 14, "long head");
        kani::cover!(token.disp.is_some() && token.imm.is_some(), "two operands");
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_quick_agrees_with_scan() {
        let bytes: [u8; WINDOW] = kani::any();
        let head = u64::from_le_bytes(*bytes.first_chunk().unwrap());
        if let Some(seen) = Quick::scan(head) {
            let expected = quick(Token::scan(&bytes));
            assert!(seen.head == expected.head && seen.head <= 5);
            assert!(seen.disp == expected.disp && seen.imm == expected.imm);
            kani::cover!(seen.disp != 0 && seen.imm != 0, "two operands");
        } else {
            kani::cover!(true, "left to `any`");
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_put_undoes_operands() {
        let text: [u8; WINDOW] = kani::any();
        let token = any_token();
        let at = any_at();
        let next = at + token.size();

        let input: [u8; INPUT] = kani::any();
        let mut joiner = any_joiner(&input);
        let start = joiner.heads.start;
        let mut after = joiner.streams;
        for (stream, bytes) in token.operands(&text, next).into_iter().flatten() {
            let position = &mut after[stream as usize];
            kani::assume(*position <= INPUT - stream.width());
            for i in 0..stream.width() {
                kani::assume(input[*position + i] == bytes[i]);
            }
            *position += stream.width();
        }

        // Of the head only its own bytes are sure to be there.
        let head: [u8; WINDOW] = kani::any();
        assume_same_start(&head, &text, token.head);
        let mut room: [u8; WINDOW] = kani::any();
        let end = token.size();
        assert!(joiner.put(&mut room[..end], at, &head, token) == Ok(next));
        let i: usize = kani::any_where(|&i| i < end);
        assert!(room[i] == text[i]);
        assert!(joiner.heads.start == start + token.head);
        let i: usize = kani::any_where(|&i| i < SLOTS);
        assert!(joiner.streams[i] == after[i]);
        if let (Some(disp), Some(imm)) = (token.disp, token.imm) {
            let apart = after[disp as usize] <= after[imm as usize] - imm.width();
            kani::cover!(
                disp.width() == 4 && imm.width() == 4 && apart,
                "side by side"
            );
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_put_quick_does_what_put_does() {
        let head: [u8; WINDOW] = kani::any();
        // Anything within what `verify_quick_agrees_with_scan` shows.
        let token = any_token();
        kani::assume(token.head <= 5);
        let quick = quick(token);
        let at = any_at();
        let input: [u8; INPUT] = kani::any();
        let mut joiner = any_joiner(&input);
        let mut slow = Joiner {
            input: &input,
            heads: joiner.heads.clone(),
            streams: joiner.streams,
        };
        let before: [u8; WINDOW] = kani::any();
        let (mut room, mut slow_room) = (before, before);

        let first = u64::from_le_bytes(*head.first_chunk().unwrap());
        let done = joiner.put_quick(&mut room, at, first, quick);
        if done.is_some() {
            assert!(slow.put(&mut slow_room, at, &head, token).ok() == done);
            let i: usize = kani::any_where(|&i| i < token.size());
            assert!(room[i] == slow_room[i]);
            kani::cover!(quick.disp != 0 && quick.imm != 0, "two operands");
        } else {
            let i: usize = kani::any_where(|&i| i < WINDOW);
            assert!(room[i] == before[i]);
            kani::cover!(true, "nothing moved");
        }
        assert!(joiner.heads == slow.heads);
        let i: usize = kani::any_where(|&i| i < SLOTS);
        assert!(joiner.streams[i] == slow.streams[i]);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_put_is_safe_anywhere() {
        let token = any_token();
        let at = any_at();
        let input: [u8; INPUT] = kani::any();
        let mut joiner = any_joiner(&input);
        let mut room = [0; WINDOW];
        let size = token.size();
        match joiner.put(&mut room[..size], at, &kani::any(), token) {
            Ok(next) => assert!(next == at + size && next > at),
            Err(SplitError) => kani::cover!(true, "a stream ends too soon"),
        }
    }

    /// Longer than the room `common` asks for, so both ways are open.
    const TEXT: usize = WINDOW + 2;

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_step_restores_what_was_split() {
        let text: [u8; TEXT] = kani::any();
        let text = &text[..kani::any_where(|&n| n <= TEXT)];
        let at: usize = kani::any_where(|&at| at < text.len());
        // As in `split`.
        let token = Token::scan(&window(text, at));
        let next = at + token.size();
        let cut = next > text.len();
        let head = if cut { text.len() - at } else { token.head };

        let input: [u8; TEXT] = kani::any();
        let start: usize = kani::any_where(|&start| start <= TEXT - head);
        assume_same_start(&window(&input, start), &window(text, at), head);
        let heads = start..kani::any_where(|&end| end >= start + head && end <= TEXT);
        kani::assume(!cut || heads.end == start + head);
        let mut joiner = Joiner {
            input: &input,
            heads: heads.clone(),
            streams: kani::any(),
        };
        let mut after = joiner.streams;
        if !cut {
            for (stream, bytes) in token.operands(&text[at..], next).into_iter().flatten() {
                let position = &mut after[stream as usize];
                kani::assume(*position <= TEXT - stream.width());
                for i in 0..stream.width() {
                    kani::assume(input[*position + i] == bytes[i]);
                }
                *position += stream.width();
            }
        }

        let before: [u8; TEXT] = kani::any();
        let mut output = before;
        let end = if cut { text.len() } else { next };
        assert!(joiner.step(&mut output[..text.len()], at) == Ok(end));
        let i: usize = kani::any_where(|&i| i < end);
        assert!(output[i] == if i < at { before[i] } else { text[i] });
        assert!(joiner.heads == (start + head..heads.end));
        let i: usize = kani::any_where(|&i| i < SLOTS);
        assert!(joiner.streams[i] == after[i]);
        kani::cover!(cut && head > 8, "cut");
        kani::cover!(!cut && text.len() - at >= WINDOW, "room for `common`");
        kani::cover!(!cut && next == text.len(), "last instruction");
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_step_is_safe_and_goes_on() {
        let input: [u8; TEXT] = kani::any();
        let input = &input[..kani::any_where(|&n| n <= TEXT)];
        let mut output = [0; TEXT];
        let output = &mut output[..kani::any_where(|&n| n <= TEXT)];
        let at: usize = kani::any_where(|&at| at < output.len());
        let mut joiner = Joiner {
            input,
            heads: kani::any()..kani::any(),
            streams: kani::any(),
        };
        if let Ok(next) = joiner.step(output, at) {
            assert!(next > at && next <= output.len());
            kani::cover!(joiner.heads.start > joiner.heads.end, "past the heads");
        }
    }

    impl Joiner<'_> {
        /// Any end of [`Self::run`], whose steps have proofs of their own.
        fn any_run(&mut self, output: &mut [u8], at: usize) -> Result<(), SplitError> {
            assert!(at <= output.len());
            assert!(self.heads.start <= self.heads.end && self.heads.end <= self.input.len());
            self.heads.start = kani::any();
            self.streams = kani::any();
            if kani::any() { Ok(()) } else { Err(SplitError) }
        }
    }

    #[kani::proof]
    #[kani::unwind(10)]
    #[kani::stub(Joiner::run, Joiner::any_run)]
    fn verify_join_is_safe_on_any_header() {
        const DATA: usize = 3;
        let input: [u8; size_of::<Header>() + DATA] = kani::any();
        let input = &input[..kani::any_where(|&n| n <= size_of::<Header>() + DATA)];
        let mut output = [0; DATA];
        let output = &mut output[..kani::any_where(|&n| n <= DATA)];
        kani::cover!(join(input, output).is_ok(), "accepted");
    }
}
