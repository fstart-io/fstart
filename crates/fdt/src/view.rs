//! Read-only, zero-allocation Flattened Device Tree view built directly on the
//! `zerocopy` FDT wire types in this crate.

use zerocopy::FromBytes;
use zerocopy::byteorder::big_endian::{U32, U64};
use zerocopy::{Immutable, KnownLayout, Unaligned};

use crate::{
    FDT_BEGIN_NODE, FDT_END, FDT_END_NODE, FDT_HEADER_SIZE, FDT_NOP, FDT_PROP, next_after_prop,
    parse_raw_header, read_be32, read_node_name, read_prop_header,
};

/// Single entry in the FDT memory reservation block (`struct fdt_reserve_entry`).
#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct FdtReserveEntry {
    address: U64,
    size: U64,
}

/// Errors from read-only FDT parsing and property decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdtError {
    /// Input is shorter than the FDT header or the header's `totalsize`.
    TooShort,
    /// First four bytes are not `0xD00DFEED`.
    BadMagic,
    /// Unsupported header version, invalid or overlapping blocks, or corrupt
    /// structure.
    StructureCorrupt,
    /// Parent `#address-cells` / `#size-cells` is malformed or unsupported, or
    /// a `reg` property is empty or not a multiple of the cell pair size.
    InvalidReg,
}

/// A memory reservation entry from the FDT `mem_rsvmap` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReservation {
    /// Base physical address of the reserved region.
    pub address: u64,
    /// Size in bytes of the reserved region.
    pub size: u64,
}

/// A single `(address, size)` pair decoded from a node's `reg` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegEntry {
    /// Base address decoded using the parent node's `#address-cells`.
    pub address: u64,
    /// Length decoded using the parent node's `#size-cells` (0 when `#size-cells == 0`).
    pub size: u64,
}

/// Typed token yielded by [`TokenCursor`].
enum Token<'a> {
    BeginNode { name: &'a str, body_off: usize },
    EndNode,
    Prop { nameoff: usize, value: &'a [u8] },
    End { end_off: usize },
}

/// Checked cursor over a `dt_struct` slice, skipping `FDT_NOP` tokens.
#[derive(Clone, Copy)]
struct TokenCursor<'a> {
    dt_struct: &'a [u8],
    off: usize,
}

impl<'a> TokenCursor<'a> {
    const fn new(dt_struct: &'a [u8], off: usize) -> Self {
        Self { dt_struct, off }
    }

    fn next_token(&mut self) -> Result<Option<Token<'a>>, FdtError> {
        let len = self.dt_struct.len();
        while self.off < len {
            match read_be32(self.dt_struct, self.off).map_err(|_| FdtError::StructureCorrupt)? {
                FDT_NOP => self.off += 4,
                FDT_BEGIN_NODE => {
                    let (raw_name, body_off) = read_node_name(self.dt_struct, self.off + 4, len)
                        .map_err(|_| FdtError::StructureCorrupt)?;
                    let name =
                        core::str::from_utf8(raw_name).map_err(|_| FdtError::StructureCorrupt)?;
                    self.off = body_off;
                    return Ok(Some(Token::BeginNode { name, body_off }));
                }
                FDT_END_NODE => {
                    self.off += 4;
                    return Ok(Some(Token::EndNode));
                }
                FDT_PROP => {
                    let (prop_len, nameoff) = read_prop_header(self.dt_struct, self.off + 4)
                        .map_err(|_| FdtError::StructureCorrupt)?;
                    let next = next_after_prop(self.off, prop_len, len)
                        .map_err(|_| FdtError::StructureCorrupt)?;
                    let val_start = self.off + 12;
                    let value = self
                        .dt_struct
                        .get(val_start..val_start + prop_len)
                        .ok_or(FdtError::StructureCorrupt)?;
                    self.off = next;
                    return Ok(Some(Token::Prop { nameoff, value }));
                }
                FDT_END => {
                    self.off += 4;
                    return Ok(Some(Token::End { end_off: self.off }));
                }
                _ => return Err(FdtError::StructureCorrupt),
            }
        }
        Ok(None)
    }
}

/// Read-only, zero-allocation view over a validated v17+ Flattened Device Tree.
///
/// Trailing bytes after the header's `totalsize` (such as FIT external data)
/// are permitted and excluded from the view.
#[derive(Clone, Copy)]
pub struct FdtView<'a> {
    total_size: usize,
    rsvmap: &'a [u8],
    dt_struct: &'a [u8],
    strings: &'a [u8],
    root_body_off: usize,
}

impl<'a> FdtView<'a> {
    /// Validate and borrow an FDT blob from `buf`.
    ///
    /// Checks the magic, v17+ header, disjoint block bounds (regardless of
    /// block order), `mem_rsvmap` termination within its own region, ASCII
    /// strings table, and balanced structure block ending in `FDT_END`.
    pub fn new(buf: &'a [u8]) -> Result<Self, FdtError> {
        let raw = parse_raw_header(buf)?;
        let bytes = buf.get(..raw.totalsize).ok_or(FdtError::TooShort)?;

        let struct_end = raw
            .off_struct
            .checked_add(raw.size_struct)
            .ok_or(FdtError::StructureCorrupt)?;
        let strings_end = raw
            .off_strings
            .checked_add(raw.size_strings)
            .ok_or(FdtError::StructureCorrupt)?;

        if raw.off_rsvmap < FDT_HEADER_SIZE
            || !raw.off_rsvmap.is_multiple_of(8)
            || raw
                .off_rsvmap
                .checked_add(16)
                .is_none_or(|e| e > raw.totalsize)
            || raw.off_struct < FDT_HEADER_SIZE
            || !raw.off_struct.is_multiple_of(4)
            || !raw.size_struct.is_multiple_of(4)
            || struct_end > raw.totalsize
            || raw.off_strings < FDT_HEADER_SIZE
            || strings_end > raw.totalsize
        {
            return Err(FdtError::StructureCorrupt);
        }

        // dt_struct and dt_strings must not overlap, regardless of order.
        if ranges_overlap(raw.off_struct, struct_end, raw.off_strings, strings_end) {
            return Err(FdtError::StructureCorrupt);
        }

        // Bound the mem_rsvmap scan to end before any block that starts at or
        // after off_rsvmap, and reject any earlier block that runs into it.
        let mut rsvmap_limit = raw.totalsize;
        for &(start, end) in &[(raw.off_struct, struct_end), (raw.off_strings, strings_end)] {
            if start < raw.off_rsvmap && end > raw.off_rsvmap {
                return Err(FdtError::StructureCorrupt);
            }
            if start >= raw.off_rsvmap {
                rsvmap_limit = rsvmap_limit.min(start);
            }
        }

        let rsvmap_window = bytes
            .get(raw.off_rsvmap..rsvmap_limit)
            .ok_or(FdtError::StructureCorrupt)?;
        let rsvmap_len = measure_rsvmap(rsvmap_window)?;
        let rsvmap = &rsvmap_window[..rsvmap_len];

        let dt_struct = bytes
            .get(raw.off_struct..struct_end)
            .ok_or(FdtError::StructureCorrupt)?;
        let strings = bytes
            .get(raw.off_strings..strings_end)
            .ok_or(FdtError::StructureCorrupt)?;

        // Per DTSpec §2.2.4, property names in dt_strings are ASCII. Checking
        // once here guarantees O(1) UTF-8/NUL validation per property.
        if !strings.is_ascii() {
            return Err(FdtError::StructureCorrupt);
        }
        let last_nul = strings.iter().rposition(|&b| b == 0);

        let root_body_off = validate_structure(dt_struct, strings, last_nul)?;

        Ok(Self {
            total_size: raw.totalsize,
            rsvmap,
            dt_struct,
            strings,
            root_body_off,
        })
    }

    /// Total size in bytes reported by the FDT header.
    #[must_use]
    pub const fn total_size(&self) -> usize {
        self.total_size
    }

    /// Return the root node (`/`).
    #[must_use]
    pub const fn root(&self) -> FdtNode<'a> {
        FdtNode {
            view: *self,
            body_off: self.root_body_off,
            name: "",
            // Root has no parent; defaults per DT spec §2.3.5.
            parent_cells: Some((2, 1)),
        }
    }

    /// Look up a node by absolute path (e.g. `"/"`, `"/images"`, `"/reserved-memory"`).
    #[must_use]
    pub fn node(&self, path: &str) -> Option<FdtNode<'a>> {
        let rest = path.strip_prefix('/')?;
        let mut current = self.root();
        if rest.is_empty() {
            return Some(current);
        }
        for segment in rest.split('/') {
            if segment.is_empty() {
                return None;
            }
            current = current.children().find(|child| child.name() == segment)?;
        }
        Some(current)
    }

    /// Iterate over the entries in the FDT memory reservation block.
    #[must_use]
    pub const fn memory_reservations(&self) -> MemoryReservations<'a> {
        MemoryReservations { rem: self.rsvmap }
    }
}

const fn ranges_overlap(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> bool {
    a_start < b_end && b_start < a_end
}

/// Find the `(0, 0)` terminator within `window` and return the byte length of
/// the reservation table including the terminator.
fn measure_rsvmap(window: &[u8]) -> Result<usize, FdtError> {
    let mut rem = window;
    let mut len = 0usize;
    loop {
        let (entry, rest) =
            FdtReserveEntry::read_from_prefix(rem).map_err(|_| FdtError::StructureCorrupt)?;
        len += core::mem::size_of::<FdtReserveEntry>();
        if entry.address.get() == 0 && entry.size.get() == 0 {
            return Ok(len);
        }
        rem = rest;
    }
}

/// Verify balanced tree structure, valid UTF-8 node names (empty root,
/// non-empty children), valid property name offsets, and trailing `FDT_END`.
/// Returns the byte offset of the first token inside the root node.
fn validate_structure(
    dt_struct: &[u8],
    strings: &[u8],
    last_nul: Option<usize>,
) -> Result<usize, FdtError> {
    let mut cursor = TokenCursor::new(dt_struct, 0);
    let mut depth: u32 = 0;
    let mut after_child = false;
    let mut root_body_off: Option<usize> = None;

    while let Some(tok) = cursor.next_token()? {
        match tok {
            Token::BeginNode { name, body_off } => {
                if depth == 0 {
                    if root_body_off.is_some() || !name.is_empty() {
                        return Err(FdtError::StructureCorrupt);
                    }
                    root_body_off = Some(body_off);
                } else if name.is_empty() {
                    return Err(FdtError::StructureCorrupt);
                }
                depth = depth.checked_add(1).ok_or(FdtError::StructureCorrupt)?;
                after_child = false;
            }
            Token::EndNode => {
                depth = depth.checked_sub(1).ok_or(FdtError::StructureCorrupt)?;
                after_child = true;
            }
            Token::Prop { nameoff, .. } => {
                // Per DTSpec §5.4.1, properties must appear before child nodes.
                if depth == 0
                    || after_child
                    || last_nul.is_none_or(|last| nameoff > last)
                    || strings.get(nameoff) == Some(&0)
                {
                    return Err(FdtError::StructureCorrupt);
                }
            }
            Token::End { end_off } => {
                if depth != 0 || end_off != dt_struct.len() {
                    return Err(FdtError::StructureCorrupt);
                }
                return root_body_off.ok_or(FdtError::StructureCorrupt);
            }
        }
    }
    Err(FdtError::StructureCorrupt)
}

/// A borrowed node inside an [`FdtView`].
#[derive(Clone, Copy)]
pub struct FdtNode<'a> {
    view: FdtView<'a>,
    body_off: usize,
    name: &'a str,
    /// Parent's decoded `(#address-cells, #size-cells)`, or `None` if either
    /// property on the parent was present but malformed.
    parent_cells: Option<(u32, u32)>,
}

impl<'a> FdtNode<'a> {
    /// Node name (empty string for the root node).
    #[must_use]
    pub const fn name(&self) -> &'a str {
        self.name
    }

    /// Iterate over this node's immediate properties.
    #[must_use]
    pub const fn properties(&self) -> Properties<'a> {
        Properties {
            cursor: TokenCursor::new(self.view.dt_struct, self.body_off),
            strings: self.view.strings,
        }
    }

    /// Look up an immediate property by name.
    #[must_use]
    pub fn property(&self, name: &str) -> Option<FdtProp<'a>> {
        self.properties().find(|prop| prop.name() == name)
    }

    /// Iterate over this node's immediate child nodes.
    #[must_use]
    pub fn children(&self) -> Children<'a> {
        let child_cells = self.decode_child_cells();
        Children {
            view: self.view,
            cursor: TokenCursor::new(self.view.dt_struct, self.body_off),
            depth: 0,
            child_cells,
        }
    }

    /// Decode this node's `reg` property using the parent node's
    /// `#address-cells` and `#size-cells`.
    ///
    /// Returns `Ok(None)` if the node has no `reg` property, or
    /// `Err(FdtError::InvalidReg)` if the parent cell counts are malformed or
    /// unsupported, or the `reg` property is empty or not a multiple of the
    /// entry size.
    pub fn reg(&self) -> Result<Option<RegIter<'a>>, FdtError> {
        let Some(prop) = self.property("reg") else {
            return Ok(None);
        };
        let (addr_cells, size_cells) = self.parent_cells.ok_or(FdtError::InvalidReg)?;
        if !(1..=2).contains(&addr_cells) || size_cells > 2 {
            return Err(FdtError::InvalidReg);
        }
        let entry_bytes = ((addr_cells + size_cells) as usize) * 4;
        if prop.value().is_empty() || !prop.value().len().is_multiple_of(entry_bytes) {
            return Err(FdtError::InvalidReg);
        }
        Ok(Some(RegIter {
            rem: prop.value(),
            addr_cells,
            size_cells,
        }))
    }

    fn decode_child_cells(&self) -> Option<(u32, u32)> {
        let addr_cells = match self.property("#address-cells") {
            None => 2,
            Some(prop) => prop.as_u32()?,
        };
        let size_cells = match self.property("#size-cells") {
            None => 1,
            Some(prop) => prop.as_u32()?,
        };
        Some((addr_cells, size_cells))
    }
}

/// A borrowed property of an [`FdtNode`].
#[derive(Clone, Copy)]
pub struct FdtProp<'a> {
    name: &'a str,
    value: &'a [u8],
}

impl<'a> FdtProp<'a> {
    /// Property name from the FDT strings block.
    #[must_use]
    pub const fn name(&self) -> &'a str {
        self.name
    }

    /// Raw property value bytes.
    #[must_use]
    pub const fn value(&self) -> &'a [u8] {
        self.value
    }

    /// Decode a single NUL-terminated UTF-8 string property.
    ///
    /// Rejects missing trailing NUL, embedded NULs (use [`Self::as_str_list`]
    /// for stringlist properties), and invalid UTF-8.
    #[must_use]
    pub fn as_str(&self) -> Option<&'a str> {
        let body = self.value.strip_suffix(&[0])?;
        if body.contains(&0) {
            return None;
        }
        core::str::from_utf8(body).ok()
    }

    /// Iterate over NUL-terminated UTF-8 strings in a stringlist property.
    #[must_use]
    pub const fn as_str_list(&self) -> StrList<'a> {
        StrList { rem: self.value }
    }

    /// Decode an exact 4-byte big-endian `u32` cell.
    #[must_use]
    pub fn as_u32(&self) -> Option<u32> {
        if self.value.len() != 4 {
            return None;
        }
        U32::read_from_bytes(self.value).ok().map(U32::get)
    }

    /// Decode an exact 8-byte big-endian `u64` cell pair.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        if self.value.len() != 8 {
            return None;
        }
        U64::read_from_bytes(self.value).ok().map(U64::get)
    }
}

/// Iterator over an [`FdtNode`]'s immediate properties.
pub struct Properties<'a> {
    cursor: TokenCursor<'a>,
    strings: &'a [u8],
}

impl<'a> Iterator for Properties<'a> {
    type Item = FdtProp<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.cursor.next_token().ok()?? {
            Token::Prop { nameoff, value } => {
                let rest = self.strings.get(nameoff..)?;
                let nul = rest.iter().position(|&b| b == 0)?;
                let name = core::str::from_utf8(&rest[..nul]).ok()?;
                Some(FdtProp { name, value })
            }
            // Per DTSpec §5.4.1, all properties of a node precede its subnodes.
            Token::BeginNode { .. } | Token::EndNode | Token::End { .. } => {
                self.cursor.off = self.cursor.dt_struct.len();
                None
            }
        }
    }
}

/// Iterator over an [`FdtNode`]'s immediate child nodes.
pub struct Children<'a> {
    view: FdtView<'a>,
    cursor: TokenCursor<'a>,
    depth: u32,
    child_cells: Option<(u32, u32)>,
}

impl<'a> Iterator for Children<'a> {
    type Item = FdtNode<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(tok) = self.cursor.next_token().ok()? {
            match tok {
                Token::BeginNode { name, body_off } => {
                    if self.depth == 0 {
                        self.depth = 1;
                        return Some(FdtNode {
                            view: self.view,
                            body_off,
                            name,
                            parent_cells: self.child_cells,
                        });
                    }
                    self.depth += 1;
                }
                Token::EndNode => {
                    if self.depth == 0 {
                        self.cursor.off = self.cursor.dt_struct.len();
                        return None;
                    }
                    self.depth -= 1;
                }
                Token::Prop { .. } => {}
                Token::End { .. } => {
                    self.cursor.off = self.cursor.dt_struct.len();
                    return None;
                }
            }
        }
        None
    }
}

/// Iterator over NUL-terminated UTF-8 strings in a Devicetree stringlist
/// property. Stops at the first unterminated tail or invalid UTF-8 entry.
pub struct StrList<'a> {
    rem: &'a [u8],
}

impl<'a> Iterator for StrList<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let pos = self.rem.iter().position(|&b| b == 0)?;
        let part = &self.rem[..pos];
        let Ok(s) = core::str::from_utf8(part) else {
            self.rem = &[];
            return None;
        };
        self.rem = &self.rem[pos + 1..];
        Some(s)
    }
}

/// Iterator over `(address, size)` pairs from a node's `reg` property.
pub struct RegIter<'a> {
    rem: &'a [u8],
    addr_cells: u32,
    size_cells: u32,
}

impl Iterator for RegIter<'_> {
    type Item = RegEntry;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rem.is_empty() {
            return None;
        }
        let (address, rest) = read_cells(self.rem, self.addr_cells)?;
        let (size, rest) = read_cells(rest, self.size_cells)?;
        self.rem = rest;
        Some(RegEntry { address, size })
    }
}

fn read_cells(bytes: &[u8], cells: u32) -> Option<(u64, &[u8])> {
    match cells {
        0 => Some((0, bytes)),
        1 => {
            let (val, rest) = U32::read_from_prefix(bytes).ok()?;
            Some((u64::from(val.get()), rest))
        }
        2 => {
            let (val, rest) = U64::read_from_prefix(bytes).ok()?;
            Some((val.get(), rest))
        }
        _ => None,
    }
}

/// Iterator over the FDT memory reservation entries (`mem_rsvmap`).
pub struct MemoryReservations<'a> {
    rem: &'a [u8],
}

impl Iterator for MemoryReservations<'_> {
    type Item = MemoryReservation;

    fn next(&mut self) -> Option<Self::Item> {
        let (entry, rest) = FdtReserveEntry::read_from_prefix(self.rem).ok()?;
        let address = entry.address.get();
        let size = entry.size.get();
        if address == 0 && size == 0 {
            self.rem = &[];
            return None;
        }
        self.rem = rest;
        Some(MemoryReservation { address, size })
    }
}
