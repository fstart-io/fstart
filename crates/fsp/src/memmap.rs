// SPDX-License-Identifier: MIT OR Apache-2.0
//! Half-open physical address interval math for FSP resource HOBs.

/// Error returned by interval math on fixed-capacity FSP memory maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    Overflow,
    Full,
}

/// Non-empty half-open physical address interval `[start, end)` with
/// `start < end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    start: u64,
    end: u64,
}

impl Range {
    /// Construct `[start, start + length)`, returning `None` for zero-length
    /// spans and [`RangeError::Overflow`] on overflow.
    pub fn from_span(start: u64, length: u64) -> Result<Option<Self>, RangeError> {
        if length == 0 {
            return Ok(None);
        }
        let end = start.checked_add(length).ok_or(RangeError::Overflow)?;
        Ok(Some(Self { start, end }))
    }

    /// Construct `[start, end)`, returning `None` when `start >= end`.
    #[must_use]
    pub const fn from_bounds(start: u64, end: u64) -> Option<Self> {
        if start < end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    #[must_use]
    pub const fn start(self) -> u64 {
        self.start
    }

    #[must_use]
    pub const fn end(self) -> u64 {
        self.end
    }

    #[must_use]
    pub const fn size(self) -> u64 {
        self.end - self.start
    }
}

pub type RangeVec<const N: usize> = heapless::Vec<Range, N>;

/// Sort and merge overlapping or adjacent intervals in place.
pub fn merge_ranges<const N: usize>(ranges: &mut RangeVec<N>) -> Result<(), RangeError> {
    ranges.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged = RangeVec::<N>::new();
    for cur in ranges.iter().copied() {
        if let Some(last) = merged.last_mut()
            && cur.start <= last.end
        {
            last.end = last.end.max(cur.end);
        } else {
            merged.push(cur).map_err(|_| RangeError::Full)?;
        }
    }
    *ranges = merged;
    Ok(())
}

/// Whether `needed` is completely contained in the merged `ranges`.
#[must_use]
pub fn covers(ranges: &[Range], needed: Range) -> bool {
    ranges
        .iter()
        .any(|r| r.start <= needed.start && needed.end <= r.end)
}

/// Subtract `cut` from every interval in `ranges`.
pub fn subtract_range<const N: usize>(
    ranges: &mut RangeVec<N>,
    cut: Range,
) -> Result<(), RangeError> {
    let mut out = RangeVec::<N>::new();
    for r in ranges.iter().copied() {
        if cut.end <= r.start || cut.start >= r.end {
            out.push(r).map_err(|_| RangeError::Full)?;
            continue;
        }
        if r.start < cut.start {
            out.push(Range {
                start: r.start,
                end: cut.start,
            })
            .map_err(|_| RangeError::Full)?;
        }
        if cut.end < r.end {
            out.push(Range {
                start: cut.end,
                end: r.end,
            })
            .map_err(|_| RangeError::Full)?;
        }
    }
    *ranges = out;
    Ok(())
}
