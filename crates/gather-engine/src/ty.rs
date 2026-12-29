//! Declared types.

use std::fmt;

/// The declared GraphQL type of a field: a named type under some list wrappers, with the
/// nullability of every level. Level 0 is the outermost.
///
/// Bits 0 to 7 say which levels are non-null, bits 8 to 11 are the kind, and the number of
/// list wrappers is above them: a leaf type is one range of values.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ty(u32);

const KIND_OBJECT: u32 = 0;
const KIND_INT: u32 = 1;
const KIND_FLOAT: u32 = 2;
const KIND_OTHER: u32 = 3;

impl Ty {
    /// A nullable object.
    pub const OBJECT: Ty = Ty(KIND_OBJECT << 8);
    /// A nullable `Int`: a signed 32-bit integer.
    pub const INT: Ty = Ty(KIND_INT << 8);
    /// A nullable `Float`.
    pub const FLOAT: Ty = Ty(KIND_FLOAT << 8);
    pub const STRING: Ty = Ty(KIND_OTHER << 8);
    pub const BOOLEAN: Ty = Ty(KIND_OTHER << 8);
    pub const ID: Ty = Ty(KIND_OTHER << 8);
    /// A nullable custom scalar. Integers of any size are accepted.
    pub const SCALAR: Ty = Ty(KIND_OTHER << 8);

    /// The same type, non-null at its outermost level.
    pub const fn non_null(self) -> Ty {
        Ty(self.0 | 1)
    }

    /// A nullable list of this type.
    pub const fn list(self) -> Ty {
        let levels = (self.0 & 0xff) << 1;
        let depth = (self.0 >> 12) + 1;
        assert!(depth <= 7, "too many list levels");
        Ty(levels | depth << 12 | self.0 & 0xf00)
    }

    /// The type of this list's items.
    #[inline]
    pub(crate) fn item(self) -> Ty {
        debug_assert!(self.depth() > 0);
        Ty((self.0 & 0xff) >> 1 | (self.0 & !0xff).wrapping_sub(1 << 12))
    }

    /// Whether this is the type of one leaf: neither a list nor an object.
    #[inline]
    pub(crate) fn is_leaf(self) -> bool {
        (1 << 8..1 << 12).contains(&self.0)
    }

    /// Whether wrapper level `level` may be null. Level 0 is the outermost.
    #[inline]
    pub fn nullable(self, level: u8) -> bool {
        self.0 >> level & 1 == 0
    }

    /// The number of list wrappers.
    #[inline]
    pub fn depth(self) -> u8 {
        (self.0 >> 12) as u8
    }

    /// Whether the named type is an object.
    pub fn is_object(self) -> bool {
        self.kind() == KIND_OBJECT
    }

    #[inline]
    pub(crate) fn is_int(self) -> bool {
        self.kind() == KIND_INT
    }

    #[inline]
    fn kind(self) -> u32 {
        self.0 >> 8 & 0xf
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let depth = self.depth();
        for _ in 0..depth {
            f.write_str("[")?;
        }
        f.write_str(match self.kind() {
            KIND_OBJECT => "Object",
            KIND_INT => "Int",
            KIND_FLOAT => "Float",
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
