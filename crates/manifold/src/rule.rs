//! Rules: who may read what.
//!
//! A rule is a question with a yes or a no for an answer, asked before something is read. It does not
//! see what is read, and does not change it. It is written as a resolver is, and its form is read from
//! its signature:
//!
//! | Written as | Asks about | Is asked |
//! |---|---|---|
//! | `fn(&Viewer, ..)` | the request | once at a field, before anything is done for it |
//! | `fn(&Reader, &Viewer, ..)` | the object | for each object |
//!
//! * **It takes** context values by reference ([`Resource`]), up to four, after the object if it asks
//!   about one. A rule that a directive stands for also takes the directive's arguments, as one value
//!   ([`Args`]).
//!   A type that is a row is not also the one who asks: if a `User` is both, the compiler cannot tell which a
//!   `&User` is meant to be, and says that it needs a type. The context value is then a type of its own,
//!   `struct Viewer(User)`.
//! * **It returns** whether it says yes: a `bool`, or a `Result` of one or of nothing, whose error says
//!   why not. Only a yes lets anything through, so an error that says that the question could not be
//!   answered is a no too.
//!
//! A rule is given to a field with `#[graphql(rule = ..)]` on a member of a struct or on a method, and to
//! a type with the same on the struct. A builder is told of one with [`FieldBuilder::rule`] and
//! [`SchemaBuilder::rule`]. Several are a list, `rule = [signed_in, own]`, and all have to say yes.
//!
//! ```
//! use manifold::{Context, ErrorKind, Object, Reply, Request, Resource, Schema, resolvers};
//!
//! /// Who is asking.
//! struct Viewer { id: i32, librarian: bool }
//!
//! impl Resource for Viewer {}
//!
//! /// For readers themselves, and for librarians.
//! fn own(reader: &Reader, viewer: &Viewer) -> bool {
//!     viewer.librarian || viewer.id == reader.id
//! }
//!
//! fn librarian(viewer: &Viewer) -> Result<(), &'static str> {
//!     if viewer.librarian { Ok(()) } else { Err("for librarians") }
//! }
//!
//! #[derive(Object)]
//! struct Reader {
//!     id: i32,
//!     #[graphql(rule = own)]
//!     email: Option<String>,
//! }
//!
//! #[derive(Object)]
//! struct Query { #[graphql(skip)] readers: Vec<Reader> }
//!
//! #[resolvers]
//! impl Query {
//!     fn reader(&self, id: i32) -> Option<&Reader> {
//!         self.readers.iter().find(|reader| reader.id == id)
//!     }
//!
//!     #[graphql(rule = librarian)]
//!     fn count(&self) -> Option<i32> {
//!         Some(self.readers.len() as i32)
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut b = Schema::builder();
//! b.register::<Query>();
//! let reader = |id, email: &str| Reader { id, email: Some(email.into()) };
//! let service = b.build()?.serve().query(Query { readers: vec![reader(1, "ada@example.com"), reader(2, "bo@example.com")] }).build()?;
//!
//! let context = Context::new().with(Viewer { id: 1, librarian: false });
//! let document = "{ mine: reader(id: 1) { email } other: reader(id: 2) { id email } count }";
//! let Reply::Answered(response) = pollster(service.execute(document, None, None, Request::new(&context))) else { panic!() };
//! assert_eq!(String::from_utf8(response.data)?, r#"{"mine":{"email":"ada@example.com"},"other":{"id":2,"email":null},"count":null}"#);
//! assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Denied));
//! assert_eq!(response.errors[1].message, "for librarians");
//! # Ok(())
//! # }
//! #
//! # fn pollster<F: std::future::Future>(future: F) -> F::Output {
//! #     let mut future = std::pin::pin!(future);
//! #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
//! #     loop {
//! #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
//! #             return value;
//! #         }
//! #     }
//! # }
//! ```
//!
//! # What is answered
//!
//! What a rule says no to is null, with an error of kind [`ErrorKind::Denied`](crate::ErrorKind) whose
//! source is what the rule failed with. Where null may not be it moves up, as any error does, so a field
//! that a rule stands before is best nullable.
//!
//! # A rule on a type
//!
//! It is asked about each object of the type, however one is reached: as a field, in a list, as one of an
//! interface or a union, from a load, as an event of a subscription, as an entity of a federated graph, or
//! as the object that an operation starts at. An object that it says no to is not there, and neither its
//! id nor its `__typename` is told. On an interface it holds for each object type that implements it.
//!
//! One that asks about the request is asked before the fields that return the type too, so that nothing is
//! looked up in vain, and then again for each object. A field of an interface or a union may return several
//! types. It is asked before such a field if it stands before all of them.
//!
//! A rule is about reading. What a mutation has done is done, whoever may see the result: what must not
//! happen takes a rule on the mutation's field. And a rule never makes a list shorter: to leave out what
//! somebody may not see is the work of the query that finds the list.
//!
//! # A directive that is a rule
//!
//! [`SchemaBuilder::directive`] says what a directive means, and then it holds wherever the schema applies
//! it, in files too.
//!
//! [`FieldBuilder::rule`]: crate::FieldBuilder::rule
//! [`SchemaBuilder::rule`]: crate::SchemaBuilder::rule
//! [`SchemaBuilder::directive`]: crate::SchemaBuilder::directive

use std::any::type_name;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use manifold_engine::{Context, Failure, Manifest, ObjectRule, RequestRule, Row, RowType, RuleKernel};
use manifold_plan::{ArgumentSet, KernelMapBuilder};
use manifold_schema::{self as data, TypeDefinition, TypeId, TypeKind};

use crate::param::{Args, Resource, Takes};
use crate::schema::{ArgumentList, Arguments, SchemaBuilder};

// ---------------------------------------------------------------------------------------
// What a rule returns.
// ---------------------------------------------------------------------------------------

/// What a rule says: yes, or no and why.
#[diagnostic::on_unimplemented(message = "`{Self}` is no answer of a rule", note = "a rule returns `bool`, `Result<(), E>` or `Result<bool, E>`, and is no `async` function")]
pub trait Ruling {
    fn ruled(self) -> Result<(), Failure>;
}

impl Ruling for bool {
    fn ruled(self) -> Result<(), Failure> {
        if self { Ok(()) } else { Err("not allowed".into()) }
    }
}

impl<E: Into<Failure>> Ruling for Result<(), E> {
    fn ruled(self) -> Result<(), Failure> {
        self.map_err(Into::into)
    }
}

impl<E: Into<Failure>> Ruling for Result<bool, E> {
    fn ruled(self) -> Result<(), Failure> {
        self.map_err(Into::into).and_then(Ruling::ruled)
    }
}

// ---------------------------------------------------------------------------------------
// What a rule takes.
// ---------------------------------------------------------------------------------------

/// Something that a rule takes besides the object, found by its type: a context value, or the
/// arguments of the directive that stands for the rule.
#[diagnostic::on_unimplemented(
    message = "a rule does not take `{Self}`",
    note = "after the object, if it asks about one, a rule takes references to context values, `&Viewer`, and if it stands behind a directive the directive's arguments, `Args<A>`"
)]
pub trait RuleParam {
    type Item<'a>;
    /// What is kept with the rule for this: the arguments, once they are read.
    type Kept: Send + Sync + 'static;
    /// Whether it is the arguments of a directive.
    const IS_ARGUMENTS: bool;

    /// Says what the arguments are, if it is those.
    fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList);

    /// Reads what is kept from the arguments that the directive is applied with.
    fn read(arguments: &ArgumentSet) -> Result<Self::Kept, String>;

    /// Records what it needs from a request.
    fn describe(manifest: &mut Manifest);

    /// The parameter's value for one call.
    fn fetch<'a>(kept: &'a Self::Kept, context: &'a Context) -> Self::Item<'a>;
}

impl<T: Resource> RuleParam for &T {
    type Item<'a> = &'a T;
    type Kept = ();
    const IS_ARGUMENTS: bool = false;

    fn declare(_: &mut SchemaBuilder, _: &mut ArgumentList) {}

    fn read(_: &ArgumentSet) -> Result<(), String> {
        Ok(())
    }

    fn describe(manifest: &mut Manifest) {
        manifest.context::<T>();
    }

    fn fetch<'a>(_: &'a (), context: &'a Context) -> &'a T {
        // A request that lacks it does not run.
        context.get().unwrap_or_else(|| panic!("no context value of type `{}`", type_name::<T>()))
    }
}

impl<A: Arguments> RuleParam for Args<'_, A> {
    type Item<'a> = Args<'a, A>;
    type Kept = A;
    const IS_ARGUMENTS: bool = true;

    fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList) {
        A::declare(schema, arguments);
    }

    fn read(arguments: &ArgumentSet) -> Result<A, String> {
        A::read(arguments)
    }

    fn describe(_: &mut Manifest) {}

    fn fetch<'a>(kept: &'a A, _: &'a Context) -> Args<'a, A> {
        Args(kept)
    }
}

/// What a rule takes, as a tuple of [`RuleParam`]s.
pub trait RuleParamList {
    type Kept: Send + Sync + 'static;
    /// How many of them are the arguments of a directive.
    const ARGUMENTS: usize;

    fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList);
    fn read(arguments: &ArgumentSet) -> Result<Self::Kept, String>;
    fn describe(manifest: &mut Manifest);
}

/// A function of an object and of what a rule takes.
pub trait AskOf<'a, P: 'a, Params: RuleParamList>: Send + Sync {
    type Out;
    fn ask(&self, object: &'a P, kept: &'a Params::Kept, context: &'a Context) -> Self::Out;
}

/// A function of what a rule takes, and of no object.
pub trait Ask<'a, Params: RuleParamList>: Send + Sync {
    type Out;
    fn ask(&self, kept: &'a Params::Kept, context: &'a Context) -> Self::Out;
}

/// A function that can be called with `Given`, a tuple, and what comes of it.
pub trait Called<Given>: Send + Sync {
    type Out;
    fn called(&self, given: Given) -> Self::Out;
}

/// Calls `f` through an explicit `Fn` bound, where it has two: the compiler would not know which is
/// meant.
macro_rules! through {
    ($f:expr; $($given:expr => $X:ident),* $(,)?) => {{
        fn through<$($X,)* R>(f: &impl Fn($($X),*) -> R, $(#[allow(non_snake_case)] $X: $X),*) -> R {
            f($($X),*)
        }
        through($f, $($given),*)
    }};
}

macro_rules! shapes {
    ($(($($X:ident $at:tt),*))*) => {$(
        impl<$($X: RuleParam,)*> RuleParamList for ($($X,)*) {
            type Kept = ($($X::Kept,)*);
            const ARGUMENTS: usize = 0 $(+ $X::IS_ARGUMENTS as usize)*;

            fn declare(schema: &mut SchemaBuilder, arguments: &mut ArgumentList) {
                let _ = (&schema, &arguments);
                $($X::declare(schema, arguments);)*
            }

            fn read(arguments: &ArgumentSet) -> Result<Self::Kept, String> {
                let _ = arguments;
                Ok(($($X::read(arguments)?,)*))
            }

            fn describe(manifest: &mut Manifest) {
                let _ = &manifest;
                $($X::describe(manifest);)*
            }
        }

        impl<'a, 'p, P, F, R, $($X: RuleParam,)*> AskOf<'a, P, ($($X,)*)> for F
        where
            P: 'a + 'p,
            F: Takes<(&'p P, $($X,)*)> + Fn(&'a P, $($X::Item<'a>),*) -> R + Send + Sync,
        {
            type Out = R;

            fn ask(&self, object: &'a P, kept: &'a <($($X,)*) as RuleParamList>::Kept, context: &'a Context) -> R {
                let _ = (kept, context);
                through!(self; object => Z, $($X::fetch(&kept.$at, context) => $X),*)
            }
        }
    )*};
}

/// The same without an object. The one `Fn` bound names the function's own signature, in one list with
/// `RuleParam`. Through [`Takes`], as `AskOf` has it, the compiler does not see in time that a
/// `&Reader` is no context value, and cannot choose between the two. That it takes the parameters at the
/// lifetime of a call goes through [`Called`]: two `Fn` bounds in one list, each with what it returns,
/// are more than rustdoc 1.101 can write down.
macro_rules! shapes_without {
    ($(($($X:ident $at:tt),+))*) => {$(
        #[allow(non_snake_case)]
        impl<F, R, $($X),+> Called<($($X,)+)> for F
        where
            F: Fn($($X),+) -> R + Send + Sync,
        {
            type Out = R;

            fn called(&self, ($($X,)+): ($($X,)+)) -> R {
                self($($X),+)
            }
        }

        impl<'a, F, R, $($X,)+> Ask<'a, ($($X,)+)> for F
        where
            F: Fn($($X),+) -> R,
            $($X: RuleParam,)+
            F: Called<($($X::Item<'a>,)+)>,
        {
            type Out = <F as Called<($($X::Item<'a>,)+)>>::Out;

            fn ask(&self, kept: &'a <($($X,)+) as RuleParamList>::Kept, context: &'a Context) -> Self::Out {
                self.called(($($X::fetch(&kept.$at, context),)+))
            }
        }
    )*};
}

shapes! { () (A 0) (A 0, B 1) (A 0, B 1, C 2) (A 0, B 1, C 2, D 3) }
shapes_without! { (A 0) (A 0, B 1) (A 0, B 1, C 2) (A 0, B 1, C 2, D 3) }

// ---------------------------------------------------------------------------------------
// Rules.
// ---------------------------------------------------------------------------------------

/// The forms of a rule. Like a resolver's [`form`](crate::resolve::form), never written out and always
/// inferred.
pub mod form {
    use std::marker::PhantomData;

    /// `fn(&Viewer, ..)`.
    pub struct OfRequest<Params>(PhantomData<fn() -> Params>);
    /// `fn(&P, &Viewer, ..)`.
    pub struct OfObject<Params>(PhantomData<fn() -> Params>);
}

/// A rule as it is written, for what has rows of the type `P`: a function of a `&P` and of context
/// values, or of context values alone. Where there is no object to ask about, at a directive or at an
/// interface whose object types have rows of their own, `P` is `()`.
///
/// [The module](crate::rule) says what one may take and return.
#[diagnostic::on_unimplemented(
    message = "this is not a rule about a `{P}`",
    label = "not a rule here",
    note = "a rule is a function that takes a `&{P}` first and then up to four references to context values, or those alone, returns `bool` or a `Result`, and is not `async`",
    note = "a context value is of a type that implements `Resource`",
    note = "about a `()` is where no one object type is known, and only the request can be asked about: a directive is given a rule about an object with `SchemaBuilder::directive_on`, and an interface by its object types"
)]
pub trait Rule<P, Form> {
    /// The rule as a builder keeps it.
    fn recipe(self) -> RuleRecipe;
}

/// Makes what the engine asks, for the arguments of a directive.
type Make = dyn Fn(&ArgumentSet) -> Result<RuleKernel, String>;

/// A rule whose form is no longer known: how what the engine asks is made of it, once for each place that
/// it stands before.
pub struct RuleRecipe {
    /// What the list of rules calls it.
    pub(crate) name: Box<str>,
    /// How many of its parameters are the arguments of a directive.
    pub(crate) arguments: usize,
    pub(crate) declare: fn(&mut SchemaBuilder, &mut ArgumentList),
    make: Box<Make>,
}

impl RuleRecipe {
    /// The rule, where a directive stands for it that is applied with `arguments`.
    pub(crate) fn make(&self, arguments: &ArgumentSet) -> Result<RuleKernel, String> {
        (self.make)(arguments)
    }
}

impl<P, Params, F> Rule<P, form::OfRequest<Params>> for F
where
    Params: RuleParamList + 'static,
    F: for<'a> Ask<'a, Params> + 'static,
    for<'a> <F as Ask<'a, Params>>::Out: Ruling,
{
    fn recipe(self) -> RuleRecipe {
        let rule = Arc::new(self);
        RuleRecipe {
            name: type_name::<F>().into(),
            arguments: Params::ARGUMENTS,
            declare: Params::declare,
            make: Box::new(move |arguments| Ok(RuleKernel::request(OfRequest::<Params, F> { rule: rule.clone(), kept: Params::read(arguments)? }))),
        }
    }
}

impl<P, Params, F> Rule<P, form::OfObject<Params>> for F
where
    P: 'static,
    Params: RuleParamList + 'static,
    F: for<'a> AskOf<'a, P, Params> + 'static,
    for<'a> <F as AskOf<'a, P, Params>>::Out: Ruling,
{
    fn recipe(self) -> RuleRecipe {
        let rule = Arc::new(self);
        RuleRecipe {
            name: type_name::<F>().into(),
            arguments: Params::ARGUMENTS,
            declare: Params::declare,
            make: Box::new(move |arguments| Ok(RuleKernel::object(OfObject::<P, Params, F> { rule: rule.clone(), kept: Params::read(arguments)?, rows: PhantomData }))),
        }
    }
}

struct OfRequest<Params: RuleParamList, F> {
    rule: Arc<F>,
    kept: Params::Kept,
}

impl<Params, F> RequestRule for OfRequest<Params, F>
where
    Params: RuleParamList,
    F: for<'a> Ask<'a, Params>,
    for<'a> <F as Ask<'a, Params>>::Out: Ruling,
{
    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
    }

    fn ask(&self, context: &Context) -> Result<(), Failure> {
        self.rule.ask(&self.kept, context).ruled()
    }
}

struct OfObject<P, Params: RuleParamList, F> {
    rule: Arc<F>,
    kept: Params::Kept,
    rows: PhantomData<fn() -> P>,
}

impl<P, Params, F> ObjectRule for OfObject<P, Params, F>
where
    P: 'static,
    Params: RuleParamList,
    F: for<'a> AskOf<'a, P, Params>,
    for<'a> <F as AskOf<'a, P, Params>>::Out: Ruling,
{
    fn row_type(&self) -> RowType {
        RowType::of::<P>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
    }

    fn ask(&self, row: Row<'_>, context: &Context) -> Result<(), Failure> {
        self.rule.ask(row.get::<P>(), &self.kept, context).ruled()
    }
}

/// Keeps what a directive that has no code yet stands before from everybody.
struct Closed(Box<str>);

impl RequestRule for Closed {
    fn ask(&self, _: &Context) -> Result<(), Failure> {
        Err(format!("nothing enforces `@{}` yet", self.0).into())
    }
}

// ---------------------------------------------------------------------------------------
// Where they stand.
// ---------------------------------------------------------------------------------------

/// A rule that stands before something: what the list of rules calls it, and what the engine asks.
#[derive(Clone)]
pub(crate) struct Standing {
    name: Box<str>,
    kernel: RuleKernel,
}

impl RuleRecipe {
    /// The rule as it stands where it was given in code, with no directive whose arguments it could take.
    pub(crate) fn standing(self) -> Result<Standing, String> {
        match self.arguments {
            0 => Ok(Standing { kernel: self.make(&ArgumentSet::default())?, name: self.name }),
            _ => Err(format!("rule `{}` takes the arguments of a directive, and is given where there is none", self.name)),
        }
    }
}

/// The rule that a directive stands for.
pub(crate) struct DirectiveRule {
    /// The directive, without the `@`.
    pub(crate) name: Box<str>,
    /// The object type that it is for, with its fields. For all of them if it is none.
    pub(crate) on: Option<TypeId>,
    pub(crate) recipe: RuleRecipe,
}

/// Every rule that a schema was given, until it is known what the schema has.
#[derive(Default)]
pub(crate) struct Given {
    /// Those of a type: an object type, or an interface for those that implement it.
    pub(crate) types: Vec<(TypeId, Standing)>,
    /// Those of a field, by the type that has it and its name.
    pub(crate) fields: HashMap<(TypeId, Box<str>), Vec<Standing>>,
    pub(crate) directives: Vec<DirectiveRule>,
    /// The directives that have no code yet, without the `@`.
    pub(crate) missing: Vec<Box<str>>,
}

impl Given {
    /// Tells `map` of every rule that stands before an object type or a field of one, in the order in which
    /// they are asked: what an interface has before what the type has, and what is applied before what is
    /// given in code. Returns the list of them.
    pub(crate) fn give(&self, map: &mut KernelMapBuilder, schema: &data::Schema) -> RuleList {
        let mut made = HashMap::new();
        for (ty, _) in &self.types {
            let ty = schema.type_definition(*ty);
            if !matches!(ty.kind(), TypeKind::Object | TypeKind::Interface) {
                map.refuse(format!("a rule is given for `{}`, which is no object type and no interface: it stands before the fields that return it, or before its object types", ty.name()));
            }
        }
        let mut entries = Vec::new();
        for ty in schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in()) {
            let mut of_type = Vec::new();
            for from in ty.interfaces().iter().chain([ty]) {
                self.applied(map, schema, &mut made, from.directives(), ty, ty.name(), &mut of_type);
                of_type.extend(self.types.iter().filter(|(on, _)| *on == from.id()).map(|(_, rule)| rule.clone()));
            }
            of_type.iter().for_each(|rule| _ = map.type_rule(ty.id(), rule.kernel.clone()));
            if !of_type.is_empty() {
                entries.push(Entry::new(ty.name().to_owned(), &of_type, &[]));
            }
            for field in ty.fields() {
                let coordinate = format!("{}.{}", ty.name(), field.name());
                let mut of_field = Vec::new();
                for from in ty.interfaces().iter().chain([ty]) {
                    let Some(field) = from.field(field.name()) else { continue };
                    self.applied(map, schema, &mut made, field.directives(), ty, &coordinate, &mut of_field);
                    of_field.extend(self.fields.get(&(from.id(), field.name().into())).into_iter().flatten().cloned());
                }
                of_field.iter().for_each(|rule| _ = map.field_rule(field.id(), rule.kernel.clone()));
                entries.push(Entry { is_field: true, ..Entry::new(coordinate, &of_type, &of_field) });
            }
        }
        RuleList { entries }
    }

    /// Adds to `rules` what `directives` stand for where they are applied to `object`, or to a field of it.
    /// What is the same wherever it is applied is `made` once, and is then known to be one rule.
    #[allow(clippy::too_many_arguments)]
    fn applied(
        &self,
        map: &mut KernelMapBuilder,
        schema: &data::Schema,
        made: &mut HashMap<Box<str>, RuleKernel>,
        directives: data::List<'_, data::Directive<'_>>,
        object: TypeDefinition<'_>,
        what: &str,
        rules: &mut Vec<Standing>,
    ) {
        for applied in directives.iter().filter(|applied| !applied.definition().is_built_in()) {
            let name = applied.to_string().into_boxed_str();
            // What an interface applies, its object types are often written with too.
            if rules.iter().any(|known| known.name == name) {
                continue;
            }
            if let Some(kernel) = made.get(&name) {
                rules.push(Standing { name, kernel: kernel.clone() });
                continue;
            }
            let rule = self.directives.iter().find(|rule| *rule.name == *applied.name() && rule.on.is_none_or(|on| on == object.id()));
            let kernel = match rule {
                Some(rule) => match arguments_of(schema, applied).and_then(|arguments| rule.recipe.make(&arguments)) {
                    Ok(kernel) => kernel,
                    Err(wrong) => {
                        map.refuse(format!("`{name}` on `{what}`: {wrong}"));
                        continue;
                    }
                },
                None if self.missing.iter().any(|missing| **missing == *applied.name()) => RuleKernel::request(Closed(applied.name().into())),
                // A remark for who reads the schema.
                None => continue,
            };
            if rule.is_none_or(|rule| rule.on.is_none()) {
                made.insert(name.clone(), kernel.clone());
            }
            rules.push(Standing { name, kernel });
        }
    }
}

/// What the arguments of a directive are where it is applied, with its defaults.
fn arguments_of(schema: &data::Schema, applied: data::Directive<'_>) -> Result<ArgumentSet, String> {
    let given = applied.definition().arguments().iter().filter_map(|argument| {
        let value = applied.argument(argument.name()).or(argument.default_value())?;
        let made = schema.coerce(value, argument.ty(), &|_| None).map_err(|mismatch| format!("argument `{}`: {}", argument.name(), mismatch.problem));
        made.transpose().map(|made| Ok((Box::from(argument.name()), made?)))
    });
    given.collect()
}

/// Who may read what: for each object type and each of its fields, the rules that hold for it.
///
/// It is what a review reads, and what a test can hold: written with `{}` it is a line for each, as a file
/// has them, and a field that no rule stands before is `open`. So a field that somebody adds and gives no rule shows up in
/// the test as open, which is the moment to ask whether it is meant to be.
///
/// ```
/// use manifold::{Context, Directive, Object, Resource, Schema, resolvers};
///
/// struct Viewer { librarian: bool }
/// impl Resource for Viewer {}
///
/// #[derive(Object)]
/// #[graphql(directives = Directive::new("staff"))]
/// struct Loan { book: String }
///
/// #[derive(Object)]
/// struct Query { books: i32, loans: Option<Vec<Loan>> }
///
/// let mut b = Schema::builder();
/// b.directive("staff", |viewer: &Viewer| viewer.librarian);
/// b.register::<Query>();
/// let schema = b.build()?;
/// assert_eq!(schema.rules().to_string(), "\
/// Query.books: open
/// Query.loans: open
/// Loan: @staff
/// Loan.book: @staff
/// ");
/// assert_eq!(schema.rules().open().collect::<Vec<_>>(), ["Query.books", "Query.loans"]);
/// # Ok::<(), manifold::SchemaError>(())
/// ```
///
/// A rule is called by its directive as it is applied, or by the path of its function. What a field returns
/// is not said at the field: `Query.loans` above is open, and a `Loan` is not. Nor is what somebody else
/// enforces, as a router does with `@authenticated`.
#[derive(Clone, Debug, Default)]
pub struct RuleList {
    entries: Vec<Entry>,
}

#[derive(Clone, Debug)]
struct Entry {
    /// `Type` or `Type.field`.
    coordinate: String,
    is_field: bool,
    rules: Vec<Box<str>>,
}

impl Entry {
    fn new(coordinate: String, of_type: &[Standing], own: &[Standing]) -> Self {
        Entry { coordinate, is_field: false, rules: of_type.iter().chain(own).map(|rule| rule.name.clone()).collect() }
    }
}

impl RuleList {
    /// Each object type that rules stand before, by its name, and each field of every object type, as
    /// `Type.field`, with the names of the rules that hold for it: those of its type, and then its own, each
    /// in the order they were given. (At a field those about the request are asked first.)
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[Box<str>])> {
        self.entries.iter().map(|entry| (&*entry.coordinate, &*entry.rules))
    }

    /// The fields that no rule stands before, and none before their types.
    pub fn open(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter(|entry| entry.is_field && entry.rules.is_empty()).map(|entry| &*entry.coordinate)
    }
}

impl fmt::Display for RuleList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (coordinate, rules) in self.iter() {
            writeln!(f, "{coordinate}: {}", if rules.is_empty() { "open".to_owned() } else { rules.join(", ") })?;
        }
        Ok(())
    }
}
