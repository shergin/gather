//! A schema that is several files ([`SchemaBuilder::files`]): the name of the file in an error and
//! the place in it, files that cannot be read and files with nothing in them, files beside
//! documents and code, and extensions of what nothing defines
//! ([`SchemaBuilder::extensions_define`]).

use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// What a builder makes of `files`, each a name and a text.
fn build(files: &[(&str, &str)]) -> Result<Schema, ErrorList> {
    let mut b = Schema::builder();
    b.files(files.iter().copied());
    b.build()
}

/// The schema that `b` builds.
#[track_caller]
fn built(b: SchemaBuilder) -> Schema {
    b.build().unwrap_or_else(|errors| panic!("{errors}"))
}

/// The files are refused with these errors and no others, in this order, each written with its
/// file and its place there.
#[track_caller]
fn refused(files: &[(&str, &str)], expected: &[&str]) {
    let errors = build(files).expect_err("the files are refused");
    told(&errors, files, expected);
}

/// `errors` are written as `expected`, and each is about the file that it says: by its name, by
/// its number, and by what is at its span.
#[track_caller]
fn told(errors: &ErrorList, files: &[(&str, &str)], expected: &[&str]) {
    let written: Vec<String> = errors.iter().map(Error::to_string).collect();
    assert_eq!(written, expected);
    for error in errors {
        let (Some(number), Some(span), Some(location)) = (error.document(), error.span(), error.location()) else {
            assert_eq!((error.file(), error.to_string()), (None, error.message().to_owned()));
            continue;
        };
        let (name, text) = files[number];
        assert_eq!(error.file(), Some(name), "{error}");
        assert_eq!(error.to_string(), format!("{}, in {name} at line {}, column {}", error.message(), location.line, location.column));
        assert_eq!(Location::of(text, span.start), location, "{error}");
    }
}

/// The names of the fields of the type `name`, in order.
fn fields(schema: &Schema, name: &str) -> Vec<String> {
    schema.type_named(name).expect("the type exists").fields().iter().map(|field| field.name().to_owned()).collect()
}

// ---------------------------------------------------------------------------------------
// Several files
// ---------------------------------------------------------------------------------------

/// Files say together what one text with all of them says, whatever is in which and in whatever
/// order they are given.
#[test]
fn files_are_one_schema() {
    let files = [
        ("roots.graphql", "schema { query: Root mutation: Change }"),
        ("user.graphql", "\"Who writes.\" type User implements Node @tag { id: ID! } extend type Root { user(id: ID = 1): User }"),
        ("post.graphql", "extend type User { posts(only: Status! = DONE): [Post!] } type Post { title: String } extend enum Status { DONE }"),
        ("root.graphql", "type Root { any: Node } type Change { a: Int } interface Node { id: ID! } directive @tag on OBJECT enum Status { OPEN }"),
    ];
    let whole: Schema = files.map(|(_, text)| text).join("\n").parse().unwrap();
    for turn in 0..files.len() {
        let mut turned = files;
        turned.rotate_left(turn);
        for _ in 0..2 {
            let schema = build(&turned).unwrap_or_else(|errors| panic!("{errors}"));
            assert_eq!(whole.changes_to(&schema), [], "{turned:?}");
            turned.reverse();
        }
    }
    assert_eq!(fields(&build(&files).unwrap(), "User"), ["id", "posts"]);
}

/// The files can be given in several calls, with names and texts of any kind of string.
#[test]
fn files_in_several_calls() {
    let mut b = Schema::builder();
    b.files([("a.graphql", "type Query { a: A }")]).files(vec![(String::from("b.graphql"), String::from("type A {\n  b: B\n}"))]);
    b.files(std::collections::BTreeMap::from([(std::sync::Arc::<str>::from("c.graphql"), "type C { b: B }")]));
    b.files::<&str, &str>([]);
    let errors = b.build().unwrap_err();
    assert_eq!(errors.to_string(), "type `B` is not defined, in b.graphql at line 2, column 6");
}

// ---------------------------------------------------------------------------------------
// Where an error is
// ---------------------------------------------------------------------------------------

/// An error says the name of its file, and the line and the column in that one, whatever comes
/// before it. So do several errors in several files, in whatever order they are found.
#[test]
fn errors_in_files() {
    refused(
        &[
            ("graph/query.graphqls", "type Query {\n  a: Int\n}\n"),
            ("graph/user.graphqls", "# Users.\n\ntype User {\n  \"é🦀\" id: ID  team: Team\n}\ntype User { a: Int }"),
            ("graph/post.graphqls", "type Post {\n  by: User\n  by: User\n}\nextend type Query { post(a: Post): Post }"),
        ],
        &[
            "type `User` is defined twice, in graph/user.graphqls at line 6, column 6",
            "argument `Query.post(a:)` is of type `Post`, an object type: a value can be given only for a scalar, an enum or an input object, in graph/post.graphqls at line 5, column 26",
            "type `Team` is not defined, in graph/user.graphqls at line 4, column 22",
            "field `Post.by` is defined twice, in graph/post.graphqls at line 3, column 3",
        ],
    );
}

/// A line ends as the language has it: with a line feed, a carriage return, or both together.
#[test]
fn lines_of_every_kind() {
    for (end, name) in [("\n", "lf"), ("\r\n", "crlf"), ("\r", "cr")] {
        let text = ["type Query {", "", "  a: Int", "  b: Missing", "}"].join(end);
        refused(&[("first", "scalar S\r\n\r\n\r\n"), (name, &text)], &[&format!("type `Missing` is not defined, in {name} at line 4, column 6")]);
        let unread = ["type Query {", "  a: Int", "  é", "}"].join(end);
        let syntax = unread.parse::<Document>().unwrap_err();
        refused(&[("first", "scalar S\r\n\r\n\r\n"), (name, &unread)], &[&format!("{}, in {name} at line 3, column 3", syntax.message())]);
    }
}

/// A name is only for who reads the errors: it can be anything, and two files can have the same.
#[test]
fn names_of_files() {
    refused(
        &[("", "type Query { a: A }"), ("", "scalar S"), ("with space `é`", "type T { b: B }")],
        &["type `A` is not defined, in  at line 1, column 17", "type `B` is not defined, in with space `é` at line 1, column 13"],
    );
    assert_eq!(build(&[("same", "type Query { a: Int }"), ("same", "scalar S")]).unwrap().query_type().name(), "Query");
    refused(&[("same", "type Query { a: Int }"), ("same", "\nscalar Query")], &["type `Query` is defined twice, in same at line 2, column 8"]);
}

/// Files, documents and code can be given to one builder. An error in a document has no name of a
/// file, and one in code has no place, and each is told from the others by the number of its text.
#[test]
fn files_beside_documents_and_code() {
    let mut b = Schema::builder();
    b.files([("one.graphql", "type Query { a: A }")]);
    b.document(&"scalar S\n type B { c: C }".parse().unwrap());
    b.files([("two.graphql", "type D {\n\n e: E }")]);
    b.define(TypeKind::Object, "F").field("g", TypeRef::new(TypeId::INT).list()).argument("h", TypeRef::new(TypeId::INT)).default_value("x");
    let errors = b.build().unwrap_err();
    let written: Vec<_> = errors.iter().map(|error| (error.to_string(), error.file(), error.document())).collect();
    let expected = [
        ("type `A` is not defined, in one.graphql at line 1, column 17", Some("one.graphql"), Some(0)),
        ("type `C` is not defined, at line 2, column 14", None, Some(1)),
        ("type `E` is not defined, in two.graphql at line 3, column 5", Some("two.graphql"), Some(2)),
        ("the default of argument `F.g(h:)` is `\"x\"`, which is not a value of `Int`: a string is not a value of `Int`", None, None),
    ];
    assert_eq!(written, expected.map(|(text, file, document)| (text.to_owned(), file, document)));

    // Together they are one schema as well.
    let mut b = Schema::builder();
    b.define(TypeKind::Object, "Query").field("a", TypeRef::new(TypeId::INT));
    b.files([("one.graphql", "extend type Query { b: User }")]);
    b.document(&"type User { a: Int }".parse().unwrap());
    let user = b.named("User");
    b.ty(user).field("b", TypeRef::new(TypeId::INT));
    let schema = built(b);
    assert_eq!((fields(&schema, "Query"), fields(&schema, "User")), (vec!["a".to_owned(), "b".to_owned()], vec!["a".to_owned(), "b".to_owned()]));
}

/// What a layer above asks of a schema has no place in a file, and neither does what it refuses.
#[test]
fn errors_of_a_layer_above() {
    let mut b = Schema::builder();
    b.files([("one.graphql", "type Query { a: Int }")]);
    b.verify(|_| vec!["it is too small".to_owned()]);
    told(&b.build().unwrap_err(), &[], &["it is too small"]);

    let mut b = Schema::builder();
    b.files([("one.graphql", "type Query { a: A }")]).refuse("it is not wanted");
    told(&b.build().unwrap_err(), &[("one.graphql", "type Query { a: A }")], &["it is not wanted", "type `A` is not defined, in one.graphql at line 1, column 17"]);
}

// ---------------------------------------------------------------------------------------
// Files that cannot be read, and files with nothing in them
// ---------------------------------------------------------------------------------------

/// Every file that cannot be read is an error, the one that reading it alone gives. What else is
/// wrong with the schema may follow from that, so that nothing else is told.
#[test]
fn files_that_cannot_be_read() {
    let files = [
        ("good.graphql", "type Query { a: Missing } type Query { b: Int } extend type Nothing { a: Int } { a }"),
        ("open.graphql", "type User {\n  name: String\n"),
        ("deep.graphql", "extend type Query {\n\n  c(d: ): Int\n}"),
        ("blank.graphql", "# nothing"),
        ("string.graphql", "\"open"),
    ];
    let messages: Vec<String> = [1, 2, 4].map(|at| files[at].1.parse::<Document>().unwrap_err().message().to_owned()).into();
    let expected = [
        format!("{}, in open.graphql at line 3, column 1", messages[0]),
        format!("{}, in deep.graphql at line 3, column 8", messages[1]),
        format!("{}, in string.graphql at line 1, column 1", messages[2]),
    ];
    refused(&files, &expected.each_ref().map(|text| &**text));

    // Neither is what a layer above has to say of it: it would be asked of half a schema.
    let mut b = Schema::builder();
    b.files(files).refuse("it is not wanted").verify(|_| panic!("there is no schema to look at"));
    b.document(&"type A { b: Nowhere }".parse().unwrap());
    b.define(TypeKind::Object, "C").field("d", TypeRef::new(TypeId::INT)).argument("e", TypeRef::new(TypeId::INT)).default_value("x");
    told(&b.build().unwrap_err(), &files, &expected.each_ref().map(|text| &**text));
}

/// The error of a file that cannot be read is at the place that reading it alone gives.
#[test]
fn a_file_that_cannot_be_read_is_told_as_by_itself() {
    for text in
        ["{", "type", "type Query { a: Int } }", "scalar S\n\n  \"é\" ?", "type Query {\r\n  a: [Int\r\n}", "\u{feff}type 1", "\"\"", "\"\"\" \n", "# a\n$", "type Query { a: Int } \u{b}"]
    {
        let alone = text.parse::<Document>().unwrap_err();
        let errors = build(&[("first", "type Query { a: Int }"), ("it", text)]).unwrap_err();
        assert_eq!(errors.len(), 1, "{text:?}: {errors}");
        assert_eq!((errors[0].message(), errors[0].span(), errors[0].location()), (alone.message(), Some(alone.span()), Some(alone.location())), "{text:?}");
        assert_eq!((errors[0].file(), errors[0].document()), (Some("it"), Some(1)));
    }
}

/// A file with nothing in it but blanks, commas and comments is a file, and is counted as one. By
/// itself it is no document.
#[test]
fn files_with_nothing_in_them() {
    for blank in ["", " ", "\n", "\r\n\r\n", "\t,,\r,", "# type Query { a: B }", "# one\n# two # three\r\n  # four", "\u{feff}# a", "#", "#\"\"\"\n", "# é🦀 } {\n\u{feff}"] {
        assert!(blank.parse::<Document>().is_err(), "{blank:?}");
        let files = [("blank", blank), ("query", "type Query { a: Int }"), ("blank", blank)];
        assert_eq!(build(&files).unwrap_or_else(|errors| panic!("{blank:?}: {errors}")).query_type().fields().len(), 1);
        refused(&[("blank", blank), ("query", "type Query {\na: A }"), ("blank", blank)], &["type `A` is not defined, in query at line 2, column 4"]);
    }
    // Nothing of a schema is a schema that is not there.
    let errors = build(&[("blank", "# nothing")]).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors}");
    assert_eq!(errors.to_string(), Schema::builder().build().unwrap_err().to_string());
}

/// What is not blank is read, however little it is.
#[test]
fn files_with_little_in_them() {
    for text in ["#\n}", "# a\r}", "!", "\u{b}", "\u{a0}", "\u{2028}", "a", "\"\""] {
        let errors = build(&[("query", "type Query { a: Int }"), ("little", text)]).expect_err(text);
        assert_eq!((errors.len(), errors[0].file()), (1, Some("little")), "{text:?}: {errors}");
    }
}

// ---------------------------------------------------------------------------------------
// What a builder says of itself
// ---------------------------------------------------------------------------------------

/// The names of a builder are those of every type that was named, in the order of the numbers:
/// what every schema has first, and then each as it is defined, referred to or extended.
#[test]
fn names_of_types() {
    let mut b = Schema::builder();
    let built_in: Vec<String> = b.names().map(str::to_owned).collect();
    assert_eq!(built_in[..5], ["String", "Int", "Float", "Boolean", "ID"]);
    assert!(built_in[5..].iter().all(|name| name.starts_with("__")), "{built_in:?}");

    b.files([("a", "extend type D { a: C } type B { a: C b: E } scalar A"), ("b", "type Query { a: F }")]);
    let last = b.named("Last");
    let expected: Vec<&str> = built_in.iter().map(String::as_str).chain(["B", "A", "C", "E", "D", "Query", "F", "Last"]).collect();
    assert_eq!(b.names().collect::<Vec<_>>(), expected);
    assert_eq!((b.names().len(), last.index()), (expected.len(), expected.len() - 1));
    for (number, name) in expected.iter().enumerate() {
        assert_eq!(b.named(name).index(), number, "{name}");
    }
    // To ask for what is there adds nothing.
    assert_eq!(b.names().len(), expected.len());
}

/// The texts of a builder are those that it was given, as they were, in their order: files,
/// documents, blank ones and those that cannot be read.
#[test]
fn texts_of_a_builder() {
    let mut b = Schema::builder();
    assert_eq!(b.texts().len(), 0);
    b.files([("a", "type Query { a: Int } # the one\r\n"), ("b", "# nothing"), ("c", "type {")]);
    b.document(&" scalar S\n".parse().unwrap());
    b.define(TypeKind::Object, "T").field("a", TypeRef::new(TypeId::INT));
    b.files([("d", "")]);
    assert_eq!(b.texts().len(), 5);
    assert_eq!(b.texts().collect::<Vec<_>>(), ["type Query { a: Int } # the one\r\n", "# nothing", "type {", " scalar S\n", ""]);
}

// ---------------------------------------------------------------------------------------
// Extensions of what nothing defines
// ---------------------------------------------------------------------------------------

/// An extension of each kind, and the definition that it stands for.
const EXTENSIONS: [(&str, &str); 6] = [
    ("extend scalar T @d", "scalar T @d"),
    ("extend type T implements I @d { a: Int }", "type T implements I @d { a: Int }"),
    ("extend interface T implements I { a: Int }", "interface T implements I { a: Int }"),
    ("extend union T = Query", "union T = Query"),
    ("extend enum T { A }", "enum T { A }"),
    ("extend input T @d { a: Int = 1 }", "input T @d { a: Int = 1 }"),
];

/// What a type that is only extended is: its definition where that is asked for, before or after
/// the texts are read, and an error at the extension otherwise, also if that is said last.
#[test]
fn extensions_that_define() {
    let others = "type Query { a: Int } interface I { a: Int } directive @d on SCALAR | OBJECT | INPUT_OBJECT";
    for (extension, definition) in EXTENSIONS {
        let given = |says: &dyn Fn(&mut SchemaBuilder, bool)| {
            let mut b = Schema::builder();
            says(&mut b, false);
            b.files([("others", others), ("it", &format!("\n{extension}"))]);
            says(&mut b, true);
            b.build()
        };
        let expected: Schema = format!("{others} {definition}").parse().unwrap();
        let before = given(&|b, read| {
            if !read {
                _ = b.extensions_define(true)
            }
        });
        let after = given(&|b, read| {
            if read {
                _ = b.extensions_define(true)
            }
        });
        let other_mind = given(&|b, read| _ = b.extensions_define(read));
        for schema in [before, after, other_mind] {
            assert_eq!(schema.unwrap_or_else(|errors| panic!("{extension}: {errors}")).to_string(), expected.to_string());
        }
        let never = given(&|_, _| {});
        let off = given(&|b, read| _ = b.extensions_define(!read));
        let column = extension.find('T').unwrap() + 1;
        for errors in [never, off] {
            let expected = format!("type `T` is extended, and is not defined: define it, or let extensions define (`extensions_define`), in it at line 2, column {column}");
            assert_eq!(errors.expect_err(extension).to_string(), expected);
        }
    }
}

/// With a definition, in whatever text, it makes no difference whether extensions define.
#[test]
fn extensions_that_need_not_define() {
    for define in [false, true] {
        for files in [[("a", "extend type Query { b: Int }"), ("b", "type Query { a: Int }")], [("a", "type Query { b: Int }"), ("b", "extend type Query { a: Int }")]] {
            let mut b = Schema::builder();
            b.extensions_define(define).files(files);
            assert_eq!(fields(&built(b), "Query"), ["b", "a"]);
        }
        let mut b = Schema::builder();
        b.extensions_define(define).files([("a", "type Query { a: T }")]);
        assert_eq!(b.build().unwrap_err().to_string(), "type `T` is not defined, in a at line 1, column 17", "to refer to a type is not to extend it");
    }
}

/// A schema of nothing but extensions, as some tools have it: every file adds to the types that
/// operations start at, and the types come to be in the order in which they are named.
#[test]
fn a_schema_of_extensions() {
    let mut b = Schema::builder();
    b.extensions_define(true);
    b.files([
        ("user.graphqls", "extend type Query { user: User } type User { id: ID! }"),
        ("post.graphqls", "extend type Query { post: Post } extend type Mutation { post: Post } type Post { id: ID! }"),
        ("like.graphqls", "extend type Mutation { like(post: ID!): Post } extend type Post { likes: Int }"),
    ]);
    let schema = built(b);
    assert_eq!((fields(&schema, "Query"), fields(&schema, "Mutation")), (vec!["user".to_owned(), "post".to_owned()], vec!["post".to_owned(), "like".to_owned()]));
    assert_eq!(schema.root(OperationType::Mutation).map(TypeDefinition::name), Some("Mutation"));
    assert_eq!(schema.root(OperationType::Subscription).map(TypeDefinition::name), None);
    assert_eq!(schema.type_named("Post").unwrap().fields().len(), 2);
}

/// Where extensions define, what is wrong with them is what is wrong with a definition, at the
/// first of them. There is one error for a type that is not defined, whatever refers to it.
#[test]
fn what_is_wrong_with_an_extension_that_defines() {
    let refused = |define: bool, files: &[(&str, &str)], expected: &[&str]| {
        let mut b = Schema::builder();
        b.files(files.iter().copied()).extensions_define(define);
        told(&b.build().expect_err("the files are refused"), files, expected);
    };
    let query = ("query", "type Query { a: T b(t: P): [T] }");
    refused(true, &[query, ("t", "extend type T { a: Int }"), ("p", "extend input P @d"), ("d", "directive @d on INPUT_OBJECT")], &["type `P` has no fields, in p at line 1, column 14"]);
    refused(
        false,
        &[query, ("t", "extend type T { a: Int }"), ("t2", "\nextend type T { b: Int }"), ("p", "extend input P { a: Int }")],
        &[
            "type `T` is extended, and is not defined: define it, or let extensions define (`extensions_define`), in t at line 1, column 13",
            "type `P` is extended, and is not defined: define it, or let extensions define (`extensions_define`), in p at line 1, column 14",
        ],
    );
    // Two extensions have to be of one kind, which the first one says.
    refused(
        true,
        &[("query", "type Query { a: Int }"), ("t", "extend union T = Query"), ("t2", "extend input T { a: Int }")],
        &["type `T` is a union, and cannot be extended as an input object, in t2 at line 1, column 14"],
    );
}

/// A definition that comes after an extension has to be of the kind that the extension is for.
/// What does not fit is the extension, wherever the definition is: in a later file, or in code.
#[test]
fn an_extension_of_another_kind_than_a_later_definition() {
    let extension = ("extension", "type Query { a: Int }\nextend union T @d\ndirective @d on UNION | SCALAR | ENUM");
    refused(&[extension, ("definition", "\n\nenum T { A }")], &["type `T` is an enum, and cannot be extended as a union, in extension at line 2, column 14"]);
    refused(&[("definition", "\n\nenum T { A }"), extension], &["type `T` is an enum, and cannot be extended as a union, in extension at line 2, column 14"]);
    let mut b = Schema::builder();
    b.extensions_define(true).files([extension]);
    b.define(TypeKind::Scalar, "T");
    told(&b.build().unwrap_err(), &[extension], &["type `T` is a scalar, and cannot be extended as a union, in extension at line 2, column 14"]);
    // One of the same kind is not told of.
    let mut b = Schema::builder();
    b.files([extension]);
    let query = b.named("Query");
    b.define(TypeKind::Union, "T").member(query);
    assert_eq!(built(b).type_named("T").unwrap().directives().len(), 1);
}
