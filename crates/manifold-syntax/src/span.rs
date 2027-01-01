//! Where things are in the source text.

/// A range of bytes of the source text: the offset of its first byte, and the offset after
/// its last.
///
/// A document refers to its text by spans and copies none of it. A source text is at most
/// 4 GiB long, so an offset fits 32 bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(start: u32, end: u32) -> Span {
        Span { start, end }
    }

    /// The number of bytes.
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start) as usize
    }

    pub const fn is_empty(self) -> bool {
        self.end <= self.start
    }

    /// From the start of `self` to the end of `end`.
    pub(crate) const fn to(self, end: Span) -> Span {
        Span { start: self.start, end: end.end }
    }

    /// The text this span covers in `source`. For a span that was not made for `source`, and
    /// does not fit it, the text is empty.
    pub fn text(self, source: &str) -> &str {
        source.get(self.start as usize..self.end as usize).unwrap_or_default()
    }
}

/// A place in the source text as a person counts it: a line and a column, both from 1.
///
/// A line ends at a line feed, at a carriage return, or at the two together. A column is a
/// number of Unicode scalar values, not of bytes and not of UTF-16 code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub line: u32,
    pub column: u32,
}

impl Location {
    /// The location of the byte at `offset` in `source`. An offset inside a character is the
    /// location of that character, and an offset past the end is the location of the end.
    ///
    /// This reads the text from its start, so it is for diagnostics, where there are few.
    pub fn of(source: &str, offset: u32) -> Location {
        let bytes = source.as_bytes();
        let mut offset = (offset as usize).min(bytes.len());
        while !source.is_char_boundary(offset) {
            offset -= 1;
        }
        let (mut line, mut line_start) = (1u32, 0);
        for (at, &byte) in bytes[..offset].iter().enumerate() {
            // A carriage return before a line feed is the first half of one terminator, and
            // the line feed counts for both.
            let ends = byte == b'\n' || byte == b'\r' && bytes.get(at + 1) != Some(&b'\n');
            if ends {
                line = line.saturating_add(1);
                line_start = at + 1;
            }
        }
        // Every scalar value has one byte that is not a continuation byte.
        let column = bytes[line_start..offset].iter().filter(|&&byte| byte & 0xc0 != 0x80).count();
        Location { line, column: u32::try_from(column).unwrap_or(u32::MAX).saturating_add(1) }
    }
}
