//! Declared types.

use std::fmt;

/// The declared GraphQL type of a field: a named type under some list wrappers, with the
/// nullability of every level. Level 0 is the outermost.
///
/// Bits 0 to 7 say which levels are non-null, bits 8 to 14 are the kind, one bit each, and
/// bits 16 to 18 are the number of list wrappers. So "a leaf of one of these kinds" is one
/// mask: no wrapper, and no bit of another kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ty(u32);

const OBJECT: u32 = 1 << 8;
const INT: u32 = 1 << 9;
const FLOAT: u32 = 1 << 10;
const STRING: u32 = 1 << 11;
const BOOLEAN: u32 = 1 << 12;
const ID: u32 = 1 << 13;
const SCALAR: u32 = 1 << 14;
const KINDS: u32 = 0x7f << 8;
const LEVELS: u32 = 0xff;
const DEPTH: u32 = 16;
const DEPTHS: u32 = 0x7 << DEPTH;

/// Kinds of leaf, as what a type must not have to be a leaf of one of them: a list
/// wrapper, or the bit of any other kind.
#[derive(Clone, Copy)]
pub(crate) struct Kinds(u32);

impl Kinds {
    const fn of(kinds: u32) -> Kinds {
        Kinds(DEPTHS | KINDS & !kinds)
    }

    /// The leaves that a string may be written for.
    pub(crate) const OF_STRINGS: Kinds = Kinds::of(STRING | ID | SCALAR);
    /// The leaves that an integer may be written for. For an `ID` it is written as a string.
    pub(crate) const OF_INTEGERS: Kinds = Kinds::of(INT | FLOAT | ID | SCALAR);
    pub(crate) const OF_FLOATS: Kinds = Kinds::of(FLOAT | SCALAR);
    pub(crate) const OF_BOOLEANS: Kinds = Kinds::of(BOOLEAN | SCALAR);
}

impl Ty {
    /// A nullable object.
    pub const OBJECT: Ty = Ty(OBJECT);
    /// A nullable `Int`: a signed 32-bit integer.
    pub const INT: Ty = Ty(INT);
    /// A nullable `Float`: a finite number. An integer is one.
    pub const FLOAT: Ty = Ty(FLOAT);
    /// A nullable `String`.
    pub const STRING: Ty = Ty(STRING);
    /// A nullable `Boolean`.
    pub const BOOLEAN: Ty = Ty(BOOLEAN);
    /// A nullable `ID`: a string. An integer is taken too, and written as a string.
    pub const ID: Ty = Ty(ID);
    /// A nullable custom scalar or enum: any leaf value is taken, integers of any size.
    pub const SCALAR: Ty = Ty(SCALAR);

    /// The same type, non-null at its outermost level.
    pub const fn non_null(self) -> Ty {
        Ty(self.0 | 1)
    }

    /// A nullable list of this type.
    pub const fn list(self) -> Ty {
        let depth = (self.0 >> DEPTH) + 1;
        assert!(depth <= 7, "too many list levels");
        Ty((self.0 & LEVELS) << 1 | self.0 & KINDS | depth << DEPTH)
    }

    /// The type of this list's items.
    #[inline]
    pub(crate) fn item(self) -> Ty {
        debug_assert!(self.depth() > 0);
        Ty((self.0 & LEVELS) >> 1 | self.0 & KINDS | ((self.0 & DEPTHS) - (1 << DEPTH)))
    }

    /// The type `level` list wrappers down.
    #[inline]
    pub(crate) fn at(self, level: u8) -> Ty {
        (0..level).fold(self, |ty, _| ty.item())
    }

    /// Whether this is the type of one leaf of one of `kinds`: not a list, and not of
    /// another kind.
    #[inline]
    pub(crate) fn is_leaf_of(self, kinds: Kinds) -> bool {
        self.0 & kinds.0 == 0
    }

    /// Whether wrapper level `level` may be null. Level 0 is the outermost.
    #[inline]
    pub fn nullable(self, level: u8) -> bool {
        self.0 >> level & 1 == 0
    }

    /// The number of list wrappers.
    #[inline]
    pub fn depth(self) -> u8 {
        (self.0 >> DEPTH) as u8
    }

    /// Whether the named type is an object.
    #[inline]
    pub fn is_object(self) -> bool {
        self.0 & OBJECT != 0
    }

    #[inline]
    pub(crate) fn is_int(self) -> bool {
        self.0 & INT != 0
    }

    #[inline]
    pub(crate) fn is_id(self) -> bool {
        self.0 & ID != 0
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let depth = self.depth();
        for _ in 0..depth {
            f.write_str("[")?;
        }
        f.write_str(match self.0 & KINDS {
            OBJECT => "Object",
            INT => "Int",
            FLOAT => "Float",
            STRING => "String",
            BOOLEAN => "Boolean",
            ID => "ID",
            _ => "Scalar",
        })?;
        if !self.nullable(depth) {
            f.write_str("!")?;
        }
        for level in (0..depth).rev() {
            f.write_str(if self.nullable(level) { "]" } else { "]!" })?;
        }
        Ok(())
    }
}
