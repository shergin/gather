//! Whether the code of a server fits a schema that is files ([`SchemaBuilder::build_as`]), held
//! against what is known otherwise: random schemas in random files, with random code for them.
//!
//! - The code says what the schema says, but for edits of which each is known to leave code that
//!   fits, or to leave so many misfits. So it is with the directives that the schema applies, of which
//!   the code says that they do nothing, that it has a rule for them, or that the rule is missing.
//! - Or it is the schema after random changes, and then it fits exactly if the differences between
//!   the two ([`Schema::changes_to`]) are all of kinds that a client of the files cannot tell.
//!
//! And of whatever fits, nothing breaks a client of the schema: none of the differences does, and
//! every operation that is valid for the schema is valid for the code.
//!
//! A case that fails says its seed. `FIT_SEED=17 cargo test -p manifold-plan --test fit replay --
//! --nocapture` runs that case alone, and `FIT_CASES=100000` runs as many in place of the usual
//! number.

mod changes_kit;
mod common;
mod reference;

use std::collections::BTreeMap;

use changes_kit::*;
use common::{Random, cases, parse};
use manifold_plan::{Budget, OperationSet};
use manifold_schema::{Change, ErrorList, Impact, OperationType, Schema, TypeKind};

// ---- Helpers ----------------------------------------------------------------------------

#[derive(Default)]
struct Tally(BTreeMap<String, usize>);

impl Tally {
    fn count(&mut self, what: impl Into<String>) {
        *self.0.entry(what.into()).or_default() += 1;
    }

    #[track_caller]
    fn has(&self, what: &str, least: u64) {
        let of = self.0.get(what).copied().unwrap_or(0);
        assert!(of as u64 >= least, "there are {of} of `{what}`, and should be {least}: {:#?}", self.0);
    }
}

/// How many cases there are: `debug` in a debug build and `release` in a release build, if the
/// environment does not say another number.
fn most(debug: u64, release: u64) -> u64 {
    std::env::var("FIT_CASES").map_or(cases(debug, release), |cases| cases.parse().expect("the number of cases is a number"))
}

/// Says which case it is that panics, whoever panics.
struct Case<'a> {
    seed: u64,
    /// The kinds of edit.
    edits: String,
    file: &'a File,
    code: &'a Code,
}

impl Drop for Case<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let Case { seed, edits, file, code } = self;
            eprintln!("in the case of FIT_SEED={seed}, {edits}:\n{}\nand the code:\n{}\nwithout {:?}, and with {:?}", file.outline, code.outline, code.missing, code.behind);
        }
    }
}

/// A random schema.
fn file(random: &mut Random) -> File {
    let (outline, schema) = Outline::random(random);
    File { outline, schema }
}

/// Holds the code to the files. What is handed out is the schema of the files, whatever the code
/// says, and every misfit that has a place has it in them.
fn hold(file: &File, code: &Code, random: &mut Random) -> Result<(), ErrorList> {
    let files = file.outline.files(random);
    let builder = || {
        let mut b = Schema::builder();
        b.files(files.iter().enumerate().map(|(number, text)| (format!("{number}.graphql"), text)));
        b
    };
    let (contract, mut own) = (builder(), Schema::builder());
    contract.names().for_each(|name| _ = own.named(name));
    own.document(&parse(&code.outline.to_string()));
    for (name, behind) in &code.behind {
        let directive = own.directive_named(name);
        match behind {
            Behind::Ignored if random.maybe() => _ = own.ignore(name),
            Behind::Ignored => _ = own.ignore(&format!("@{name}")),
            Behind::Rule => _ = own.enforce(directive, None),
            Behind::Rules(types) => types.iter().for_each(|ty| {
                let ty = own.named(ty);
                own.enforce(directive, Some(ty));
            }),
        }
    }
    match own.build_as(contract, &code.missing) {
        Ok(schema) => {
            assert_eq!(file.schema.changes_to(&schema), [], "the schema is that of the files");
            if random.once_in(8) {
                assert_eq!(schema.to_string(), builder().build().expect("the files are a schema").to_string());
            }
            Ok(())
        }
        Err(errors) => {
            for error in &errors {
                assert!(error.message().contains('`'), "it names what does not fit: {error}");
                let Some(span) = error.span() else { continue };
                let text = &files[error.document().expect("it is in a text")];
                let at = &text[span.start as usize..span.end as usize];
                // A directive where it is applied is there with its arguments.
                let named = if at.starts_with('@') { at.split('(').next() } else { at.split([' ', ':']).next_back() };
                assert!(error.message().contains(named.unwrap()), "it is at what it names: {error}, and that is {at}");
                assert_eq!(error.file(), Some(&*format!("{}.graphql", error.document().unwrap())));
            }
            Err(errors)
        }
    }
}

/// Nothing of what the code serves breaks a client of the schema, and every operation that is
/// valid for the schema is valid for it.
fn holds_for_clients(file: &File, code: &Code, random: &mut Random, tally: &mut Tally) {
    let served = code.served(file);
    let Ok(served) = served.to_string().parse::<Schema>() else { return tally.count("code that is no schema") };
    tally.count("code that is a schema");
    let changes = file.schema.changes_to(&served);
    let breaking: Vec<&Change> = changes.iter().filter(|change| change.impact() == Impact::Breaking).collect();
    assert!(breaking.is_empty(), "the code fits, and this breaks a client: {breaking:#?}");
    for number in 0..2 {
        let seed = random.next();
        let text = match number {
            0 if file.schema.root(OperationType::Subscription).is_some() => reference::subscription(&file.schema, seed),
            _ => reference::document(&file.schema, seed),
        };
        let text = if random.maybe() { decorated(&file.schema, &text, random) } else { text };
        let document = parse(&text);
        if OperationSet::bind(&file.schema, &document, Budget::UNLIMITED).is_err() {
            tally.count("operation that is not valid");
            continue;
        }
        match OperationSet::bind(&served, &document, Budget::UNLIMITED) {
            Ok(_) => tally.count("operation that is valid for the code"),
            // Two fields have one key, and the code says of one of them that it is never null.
            // That is true of what it answers, and is told to nobody.
            Err(errors) if errors.iter().all(|error| error.message().contains(" cannot be merged: one is of type ")) => tally.count("operation with two fields of one key"),
            Err(errors) => panic!("the code fits, and refuses an operation that is valid for the schema:\n{text}\n{errors}"),
        }
    }
}

// ---- Edits that are known ---------------------------------------------------------------

/// The code after those of some edits that can be made: first of kinds that leave it fitting, and
/// then of one that does not, if there is one. By their numbers in the lists of kinds.
fn edited(seed: u64, file: &File, fitting: &[usize], misfitting: Option<usize>, random: &mut Random, tally: &mut Tally) {
    let (mut code, mut names) = (Code::of(file), Vec::new());
    for (name, edit) in fitting.iter().map(|at| FITTING[*at]) {
        if edit(&mut code, file, random).is_some() {
            names.push(name);
        }
    }
    let mut expected = Misfits::Exactly(0);
    if let Some((name, edit)) = misfitting.map(|at| MISFITTING[at]) {
        let Some(misfits) = edit(&mut code, file, random) else { return };
        expected = misfits;
        names.push(name);
    }
    if names.is_empty() {
        return;
    }
    let _case = Case { seed, edits: names.join("; "), file, code: &code };
    let found = hold(file, &code, random);
    match (&found, expected) {
        (Ok(()), Misfits::Exactly(0)) => holds_for_clients(file, &code, random, tally),
        (Ok(()), _) => panic!("the code fits, and there should be {expected:?}"),
        (Err(_), Misfits::Several) => {}
        (Err(errors), Misfits::Exactly(count)) => assert_eq!(errors.len(), count, "{errors}"),
    }
    let fits = if found.is_ok() { "it fits" } else { "it does not fit" };
    tally.count(fits);
    match names[..] {
        [name] => tally.count(name),
        _ => tally.count(format!("several edits, and {fits}")),
    }
}

/// One edit of each kind.
fn case_of_one_edit(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(seed);
    let file = file(&mut random);
    (0..FITTING.len()).for_each(|at| edited(seed, &file, &[at], None, &mut random, tally));
    (0..MISFITTING.len()).for_each(|at| edited(seed, &file, &[], Some(at), &mut random, tally));
}

/// Several edits that leave the code fitting, and as often one more that does not.
fn case_of_several_edits(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(seed ^ (1 << 32));
    let file = file(&mut random);
    for number in 0..16 {
        let fitting: Vec<usize> = (0..2 + random.below(5)).map(|_| random.below(FITTING.len())).collect();
        let misfitting = (number % 2 == 1).then(|| random.below(MISFITTING.len()));
        edited(seed, &file, &fitting, misfitting, &mut random, tally);
    }
}

/// The code fits after an edit that only says more of null where that does no harm, or what is
/// not looked at, or what is missing and named. After one of any other kind it does not, and is
/// told of it as often as there are mistakes.
#[test]
fn edits_of_every_kind() {
    let (mut tally, most) = (Tally::default(), most(24, 3_000));
    for seed in 0..most {
        case_of_one_edit(seed, &mut tally);
    }
    eprintln!("one edit: {:#?}", tally.0);
    for (name, _) in FITTING.iter().chain(&MISFITTING) {
        tally.has(name, most / 4);
    }
    for (what, least) in [("it fits", most * 11), ("it does not fit", most * 30), ("code that is a schema", most * 10), ("operation that is valid for the code", most * 15)] {
        tally.has(what, least);
    }
}

/// The same of several edits together: none makes up for another.
#[test]
fn several_edits() {
    let (mut tally, most) = (Tally::default(), most(60, 6_000));
    for seed in 0..most {
        case_of_several_edits(seed, &mut tally);
    }
    eprintln!("several edits: {:#?}", tally.0);
    for (what, least) in
        [("several edits, and it fits", most * 7), ("several edits, and it does not fit", most * 6), ("code that is a schema", most * 6), ("operation that is valid for the code", most * 9)]
    {
        tally.has(what, least);
    }
}

/// Of a type that the code does not have and that nothing in it leads to, nothing has to be said: neither
/// that it is missing, nor that it has no rule.
#[test]
#[ignore = "the directives of a type that is out of reach are held against the code's rules unless the type is said to be missing"]
fn a_type_out_of_reach_needs_no_rule() {
    let directive = "directive @own on FIELD_DEFINITION";
    let mut contract = Schema::builder();
    contract.files([("files.graphql", format!("{directive} type Query {{ a: Int @own }} type Lost {{ b: Int @own }}"))]);
    let mut code = Schema::builder();
    contract.names().for_each(|name| _ = code.named(name));
    code.document(&parse(&format!("{directive} type Query {{ a: Int }}")));
    let (own, query) = (code.directive_named("own"), code.named("Query"));
    code.enforce(own, Some(query));
    let nothing: [&str; 0] = [];
    if let Err(errors) = code.build_as(contract, nothing) {
        panic!("{errors}");
    }
}

// ---- Changes that are not ---------------------------------------------------------------

/// Whether a difference between the schema and the code, which is a schema as well, is one that
/// the code may have.
fn may_be(change: &Change, file: &File, code: &Schema) -> bool {
    let (at, message) = (change.coordinate().unwrap_or(""), change.message());
    let owner = at.split('.').next().expect("there is a first part");
    let is_interface = |schema: &Schema| schema.type_named(owner).is_some_and(|ty| ty.kind() == TypeKind::Interface);
    let says = |parts: &[&str]| parts.iter().any(|part| message.contains(part));
    let ends = |parts: &[&str]| parts.iter().any(|part| message.ends_with(part));
    // What only readers are told.
    if ends(&["has a description now", "has another description", "has no description any more", "has other directives applied to it"]) || says(&[" deprecated "]) {
        return true;
    }
    if at.starts_with('@') || says(&["is specified by", "say any more where it is specified"]) {
        return true;
    }
    // What an interface has, and which interfaces it implements itself.
    if at.contains('.') && is_interface(&file.schema) && is_interface(code) || message.starts_with("interface ") && says(&["` implements `", " does not implement `"]) {
        return true;
    }
    // A default that is not said, and an input object that takes more.
    if says(&["has no default any more", "has to be given, and was"]) || ends(&["is given any number of fields, and was given exactly one"]) {
        return true;
    }
    if says(&[" is of type `"]) {
        return change.impact() == Impact::Safe;
    }
    // Operations of which the code says nothing, if it has the type that they start at.
    let roots = [(OperationType::Mutation, "mutations"), (OperationType::Subscription, "subscriptions")];
    if let Some((operation, _)) = roots.iter().find(|(_, called)| message == format!("there are no {called} any more")) {
        return code.type_named(file.schema.root(*operation).expect("there were some").name()).is_some();
    }
    // A type that is not there. A field that it was of would be told of by itself, and so would
    // be operations that start at it. What it was listed in is not.
    if ends(&["` is gone"]) && !at.contains('.') {
        let listed = |ty: manifold_schema::TypeDefinition<'_>| {
            ty.is_abstract() && code.type_named(ty.name()).is_some_and(|own| own.kind() == ty.kind()) && ty.possible_types().iter().any(|object| object.name() == at)
        };
        return !file.schema.types().iter().any(listed);
    }
    false
}

/// The code after changes of any kind.
fn case_of_changes(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(!seed);
    let file = file(&mut random);
    for count in [1, 1, 1, 1, 2, 3, 5] {
        // Most of the changes are misfits, so that often none is made that would be.
        let gentle = count > 1 && random.maybe();
        let (outline, schema) = file.outline.changed(count, &mut random, |schema| !gentle || file.schema.changes_to(schema).iter().all(|change| may_be(change, &file, schema)));
        let code = Code { outline, ..Code::of(&file) };
        let _case = Case { seed, edits: format!("{count} changes"), file: &file, code: &code };
        let changes = file.schema.changes_to(&schema);
        let misfits: Vec<&Change> = changes.iter().filter(|change| !may_be(change, &file, &schema)).collect();
        match hold(&file, &code, &mut random) {
            Ok(()) => {
                assert!(misfits.is_empty(), "the code fits, and should not for {misfits:#?}");
                tally.count(if changes.is_empty() { "nothing changed, and it fits" } else { "changed, and it fits" });
                holds_for_clients(&file, &code, &mut random, tally);
            }
            Err(errors) => {
                assert!(!misfits.is_empty(), "the code should fit for {changes:#?}, and does not:\n{errors}");
                tally.count("changed, and it does not fit");
            }
        }
    }
}

/// Code that is a schema as well fits exactly if none of the differences is one that it may not
/// have.
#[test]
fn changes_of_any_kind() {
    let (mut tally, most) = (Tally::default(), most(70, 7_000));
    for seed in 0..most {
        case_of_changes(seed, &mut tally);
    }
    eprintln!("changes: {:#?}", tally.0);
    for (what, least) in [("changed, and it fits", most), ("changed, and it does not fit", most * 2), ("operation that is valid for the code", most)] {
        tally.has(what, least);
    }
}

/// The one case that `FIT_SEED` says, if it says one.
#[test]
fn replay() {
    let Ok(seed) = std::env::var("FIT_SEED") else { return };
    let seed = seed.parse().expect("the seed is a number");
    let mut tally = Tally::default();
    case_of_one_edit(seed, &mut tally);
    case_of_several_edits(seed, &mut tally);
    case_of_changes(seed, &mut tally);
    eprintln!("the cases of {seed} hold: {:#?}", tally.0);
}
