//! Declared types.

use std::fmt;
use std::sync::Arc;

/// The declared GraphQL type of a field: a named type under some list wrappers, with the
/// nullability of every level. Level 0 is the outermost.
///
/// Bits 0 to 7 say which levels are non-null, bits 8 to 15 are the kind, one bit each, and
/// bits 16 to 18 are the number of list wrappers. So "a leaf of one of these kinds" is one
/// mask: no wrapper, and no bit of another kind. Bits 19 to 31 say which of its plan's
/// enumerations an enum is of. For an object the first of them says whether its plan asks rules
/// about it, or about anything below it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ty(u32);

const OBJECT: u32 = 1 << 8;
const INT: u32 = 1 << 9;
const FLOAT: u32 = 1 << 10;
const STRING: u32 = 1 << 11;
const BOOLEAN: u32 = 1 << 12;
const ID: u32 = 1 << 13;
const SCALAR: u32 = 1 << 14;
const ENUM: u32 = 1 << 15;
const KINDS: u32 = 0xff << 8;
const LEVELS: u32 = 0xff;
const DEPTH: u32 = 16;
const DEPTHS: u32 = 0x7 << DEPTH;
const WHICH: u32 = 19;
/// For an object, where an enum says which it is of.
const GUARDED: u32 = 1 << WHICH;
/// What a type keeps under its list wrappers: its kind, and which enumeration it is of.
const NAMED: u32 = KINDS | !0 << WHICH;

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
    /// The leaves that the name of a value is written for.
    pub(crate) const OF_NAMES: Kinds = Kinds::of(ENUM);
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
    /// A nullable custom scalar: any leaf value is taken, integers of any size.
    pub const SCALAR: Ty = Ty(SCALAR);

    /// How many enumerations the types of one plan can tell apart.
    pub(crate) const ENUMERATIONS: usize = 1 << (32 - WHICH);

    /// A nullable enum: a leaf that is one of the names of the `which`th enumeration of its
    /// plan.
    pub(crate) const fn enumeration(which: usize) -> Ty {
        assert!(which < Self::ENUMERATIONS);
        Ty(ENUM | (which as u32) << WHICH)
    }

    /// Which of its plan's enumerations the named type is, if it is an enum.
    #[inline]
    pub(crate) fn which(self) -> Option<usize> {
        (self.0 & ENUM != 0).then_some((self.0 >> WHICH) as usize)
    }

    /// The same type, non-null at its outermost level.
    pub const fn non_null(self) -> Ty {
        Ty(self.0 | 1)
    }

    /// A nullable list of this type.
    pub const fn list(self) -> Ty {
        let depth = ((self.0 & DEPTHS) >> DEPTH) + 1;
        assert!(depth <= 7, "too many list levels");
        Ty((self.0 & LEVELS) << 1 | self.0 & NAMED | depth << DEPTH)
    }

    /// The type of this list's items.
    #[inline]
    pub(crate) fn item(self) -> Ty {
        debug_assert!(self.depth() > 0);
        Ty((self.0 & LEVELS) >> 1 | self.0 & NAMED | ((self.0 & DEPTHS) - (1 << DEPTH)))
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
        ((self.0 & DEPTHS) >> DEPTH) as u8
    }

    /// The same type, of objects that rules are asked about, or about what is below them.
    pub(crate) fn guarded(self) -> Ty {
        debug_assert!(self.is_object());
        Ty(self.0 | GUARDED)
    }

    /// The type as the field was declared, whatever its plan has made of it since.
    #[inline]
    pub(crate) fn declared(self) -> Ty {
        if self.is_guarded() { Ty(self.0 & !GUARDED) } else { self }
    }

    /// Whether a plan asks rules about the objects, or about what is below them.
    #[inline]
    pub(crate) fn is_guarded(self) -> bool {
        self.0 & (OBJECT | GUARDED) == OBJECT | GUARDED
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

impl Ty {
    /// The type as it is written, with the name of its enumeration where it is an enum of
    /// one of `enumerations`: a type says which of them it is of, and not what that one is
    /// called.
    pub(crate) fn written(self, enumerations: &[Arc<Enumeration>]) -> impl fmt::Display + '_ {
        Written { ty: self, name: self.which().and_then(|which| enumerations.get(which)).map(|enumeration| enumeration.name()) }
    }
}

/// A type with the name of its enum, if it is one and the name is known.
struct Written<'a> {
    ty: Ty,
    name: Option<&'a str>,
}

impl fmt::Display for Written<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ty = self.ty;
        let depth = ty.depth();
        for _ in 0..depth {
            f.write_str("[")?;
        }
        f.write_str(match ty.0 & KINDS {
            OBJECT => "Object",
            INT => "Int",
            FLOAT => "Float",
            STRING => "String",
            BOOLEAN => "Boolean",
            ID => "ID",
            ENUM => self.name.unwrap_or("Enum"),
            _ => "Scalar",
        })?;
        if !ty.nullable(depth) {
            f.write_str("!")?;
        }
        for level in (0..depth).rev() {
            f.write_str(if ty.nullable(level) { "]" } else { "]!" })?;
        }
        Ok(())
    }
}

/// An enum is written as `Enum`: which one it is, its plan knows.
impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Written { ty: *self, name: None }.fmt(f)
    }
}

/// An enum as a plan declares it: its name, and the names of its values.
///
/// A field of such a type is a leaf that is one of those names. A kernel writes the name as
/// a string ([`Sink::str`](crate::Sink::str)), and the sink holds it to the names the
/// enumeration has: any other is a mistake of the kernel, and an error of the field.
///
/// An enumeration is made once and shared by the plans that declare it
/// ([`PlanBuilder::enumeration`](crate::PlanBuilder::enumeration)).
///
/// ```
/// use manifold_engine::Enumeration;
///
/// let color = Enumeration::new("Color", ["RED", "GREEN"]);
/// assert!(color.has("RED") && !color.has("red"));
/// ```
#[derive(Debug)]
pub struct Enumeration {
    name: Box<str>,
    /// Sorted, and each once.
    values: Box<[Box<str>]>,
}

impl Enumeration {
    /// An enum called `name` whose values are called `values`.
    pub fn new<'v>(name: &str, values: impl IntoIterator<Item = &'v str>) -> Self {
        let mut values: Vec<Box<str>> = values.into_iter().map(Box::from).collect();
        values.sort_unstable();
        values.dedup();
        Enumeration { name: name.into(), values: values.into() }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether one of its values is called `value`.
    pub fn has(&self, value: &str) -> bool {
        self.values.binary_search_by(|known| (**known).cmp(value)).is_ok()
    }
}
