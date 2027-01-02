//! Who is asking, and who may read what: the rules that `schema` gives its types and fields.
//!
//! What they come to, for each type and each field, is written out in `tests/rules.txt`, and a test
//! holds the schema to that.

use std::sync::Arc;

use manifold::{Args, Arguments, Directive, Enum, Id, Resource};

use crate::schema::{Loan, Problem, Reader};

/// The reader who sent the request, if it says who that is.
pub struct Viewer(pub Option<Arc<Reader>>);

impl Resource for Viewer {}

impl Viewer {
    pub fn known(&self) -> Result<&Reader, Problem> {
        self.0.as_deref().ok_or(Problem::Unauthenticated)
    }

    /// Whether what is about the reader with this id is theirs to see. Librarians see what is about
    /// anybody.
    fn sees(&self, reader: &Id) -> Result<(), Problem> {
        let asking = self.known()?;
        if asking.id == *reader || asking.librarian { Ok(()) } else { Err(Problem::Forbidden("this is not for you to see")) }
    }
}

// ---- About the request ------------------------------------------------------------------

pub fn librarian(viewer: &Viewer) -> Result<(), Problem> {
    if viewer.known()?.librarian { Ok(()) } else { Err(Problem::Forbidden("this is for librarians")) }
}

/// What somebody is to the library. A librarian is a reader too.
#[derive(Enum, Clone, Copy)]
pub enum Role {
    Reader,
    Librarian,
}

#[derive(Arguments)]
pub struct HasRole {
    role: Role,
}

/// What `@hasRole` stands for. Each mutation has it, so that the schema itself says who it is for.
pub fn has_role(Args(asked): Args<HasRole>, viewer: &Viewer) -> Result<(), Problem> {
    match asked.role {
        Role::Reader => viewer.known().map(|_| ()),
        Role::Librarian => librarian(viewer),
    }
}

/// `@hasRole(role: ..)`, for a field to be given.
pub fn for_role(role: Role) -> Directive {
    Directive::new("hasRole").argument("role", role)
}

// ---- About an object --------------------------------------------------------------------

/// For the reader, and for librarians.
pub fn own(reader: &Reader, viewer: &Viewer) -> Result<(), Problem> {
    viewer.sees(&reader.id)
}

/// For the reader who has the book, and for librarians.
pub fn borrower(loan: &Loan, viewer: &Viewer) -> Result<(), Problem> {
    viewer.sees(&loan.reader_id)
}
