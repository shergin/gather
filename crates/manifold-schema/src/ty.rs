//! Numbers for the things of a schema, and a type where it is referred to.

/// Declares the number of one kind of thing in its schema.
macro_rules! id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub(crate) u32);

        impl $name {
            /// The number itself, for a table kept beside the schema. Numbers start at 0
            /// and have no gaps.
            pub fn index(self) -> usize {
                self.0 as usize
            }

            #[allow(dead_code)]
            pub(crate) fn new(index: usize) -> Self {
                $name(u32::try_from(index).expect("a schema has fewer than 2^32 things of a kind"))
            }
        }
    };
}

id! {
    /// A named type of a schema: a scalar, an object, an interface, a union, an enum or an
    /// input object.
    ///
    /// A builder gives a type its number when the type is first named, and the schema that
    /// is built keeps it. A number means nothing to another schema.
    TypeId
}

id! {
    /// A field of an object or interface type. Given by a built schema, not by its builder.
    FieldId
}

id! {
    /// An argument of a field or of a directive, or a field of an input object. Given by a
    /// built schema, not by its builder.
    InputValueId
}

id! {
    /// A value of an enum. Given by a built schema, not by its builder.
    EnumValueId
}

id! {
    /// A directive that a schema defines. A builder gives a directive its number when the
    /// directive is first named, and the schema that is built keeps it.
    DirectiveId
}

/// A type where it is referred to: a named type under some list wrappers, each level of it
/// nullable or not. `[Int!]` is `Int`, one list deep, non-null at level 1.
///
/// Level 0 is the outermost, and level [`depth`](TypeRef::depth) is the named type. Two of
/// these are equal if they are the same type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeRef {
    named: TypeId,
    depth: u8,
    /// Bit `n` says that level `n` is non-null.
    non_null: u64,
}

impl TypeRef {
    /// The most list wrappers a type may have.
    pub const MAX_DEPTH: u8 = 63;

    /// The named type itself, nullable.
    pub const fn new(named: TypeId) -> TypeRef {
        TypeRef { named, depth: 0, non_null: 0 }
    }

    /// The same type, non-null at its outermost level.
    pub const fn non_null(self) -> TypeRef {
        TypeRef { non_null: self.non_null | 1, ..self }
    }

    /// The same type, nullable at its outermost level.
    pub const fn or_null(self) -> TypeRef {
        TypeRef { non_null: self.non_null & !1, ..self }
    }

    /// A nullable list of this type.
    ///
    /// # Panics
    ///
    /// If the type has [`MAX_DEPTH`](TypeRef::MAX_DEPTH) list wrappers already.
    pub const fn list(self) -> TypeRef {
        assert!(self.depth < TypeRef::MAX_DEPTH, "too many list wrappers");
        TypeRef { named: self.named, depth: self.depth + 1, non_null: self.non_null << 1 }
    }

    /// The type of this list's items, or `None` if this is not a list.
    pub const fn item(self) -> Option<TypeRef> {
        if self.depth == 0 {
            return None;
        }
        Some(TypeRef { named: self.named, depth: self.depth - 1, non_null: self.non_null >> 1 })
    }

    /// The named type inside every wrapper.
    pub const fn named(self) -> TypeId {
        self.named
    }

    /// The number of list wrappers.
    pub const fn depth(self) -> u8 {
        self.depth
    }

    pub const fn is_list(self) -> bool {
        self.depth > 0
    }

    /// Whether level `level` may be null. There is no level past the named type, and
    /// nothing is non-null there.
    pub const fn nullable(self, level: u8) -> bool {
        level >= 64 || self.non_null >> level & 1 == 0
    }

    /// Whether a variable of type `variable` may stand where this type is expected: whether
    /// it is the same type, or one that is non-null where this one need not be.
    pub const fn takes(self, variable: TypeRef) -> bool {
        // Every level of the variable has to be non-null where this one is, and beyond that
        // the two have to be the same.
        self.named.0 == variable.named.0 && self.depth == variable.depth && self.non_null & !variable.non_null == 0
    }

    /// Whether `other` has the same list wrappers, null and non-null at the same levels,
    /// whatever its named type is.
    pub(crate) const fn same_wrappers(self, other: TypeRef) -> bool {
        self.depth == other.depth && self.non_null == other.non_null
    }

    /// Whether the type may be null at its outermost level.
    pub const fn is_nullable(self) -> bool {
        self.non_null & 1 == 0
    }
}

impl TypeId {
    /// The built-in scalar `String`.
    pub const STRING: TypeId = TypeId(0);
    /// The built-in scalar `Int`.
    pub const INT: TypeId = TypeId(1);
    /// The built-in scalar `Float`.
    pub const FLOAT: TypeId = TypeId(2);
    /// The built-in scalar `Boolean`.
    pub const BOOLEAN: TypeId = TypeId(3);
    /// The built-in scalar `ID`.
    pub const ID: TypeId = TypeId(4);
}

impl DirectiveId {
    /// The built-in directive `@include`.
    pub const INCLUDE: DirectiveId = DirectiveId(0);
    /// The built-in directive `@skip`.
    pub const SKIP: DirectiveId = DirectiveId(1);
    /// The built-in directive `@deprecated`.
    pub const DEPRECATED: DirectiveId = DirectiveId(2);
    /// The built-in directive `@specifiedBy`.
    pub const SPECIFIED_BY: DirectiveId = DirectiveId(3);
    /// The built-in directive `@oneOf`.
    pub const ONE_OF: DirectiveId = DirectiveId(4);
}
