//! How deep and how large a default comes out once the defaults of the fields it leaves out
//! are filled in, and theirs: the limits a schema is held to when it is built, and the time
//! it takes to find out.

mod common;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::read;
use manifold_schema::*;

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The line that every text here starts with, so that what follows starts at line 2.
const QUERY: &str = "type Query { a: Int }\n";

/// Input objects `T0`, `T1` and so on, a line each. Each but the last has the next one as the
/// default of its field `x`, written `{}`, and the last is `T{links}`.
fn chain(links: usize) -> String {
    let links_of: String = (0..links).map(|number| format!("input T{number} {{ x: T{} = {{}} }}\n", number + 1)).collect();
    format!("{links_of}input T{links} {{ x: Int = 1 }}\n")
}

/// The same with the next one as the default of two fields.
fn fan(links: usize) -> String {
    let links_of: String = (0..links).map(|number| format!("input T{number} {{ x: T{0} = {{}} y: T{0} = {{}} }}\n", number + 1)).collect();
    format!("{links_of}input T{links} {{ x: Int = 1 }}\n")
}

/// The errors of a text that is no schema: the line and the column of each, and its message.
#[track_caller]
fn refused(text: &str) -> Vec<(u32, u32, String)> {
    let Err(errors) = text.parse::<Schema>() else { panic!("this is a schema:\n{}", text.chars().take(2_000).collect::<String>()) };
    errors.iter().map(|error| error.location().map(|at| (at.line, at.column, error.message().to_owned())).expect("a location")).collect()
}

/// What is made of `value` for the type named `name`.
fn make(schema: &Schema, value: &Value, name: &str) -> Value {
    let ty = TypeRef::new(schema.type_named(name).unwrap().id());
    schema.coerce(value, ty, &|_| None).map_err(|mismatch| mismatch.problem).unwrap().unwrap()
}

/// The number of values that `value` is made of, with itself.
fn count(value: &Value) -> usize {
    match value {
        Value::List(items) => 1 + items.iter().map(count).sum::<usize>(),
        Value::Object(fields) => 1 + fields.iter().map(|(_, value)| count(value)).sum::<usize>(),
        _ => 1,
    }
}

/// `count` ones, as the items of a list are written.
fn ones(count: usize) -> String {
    "1 ".repeat(count)
}

/// Runs `work` on a thread of its own, with the stack that a thread gets by default, and
/// fails if it does not end in far longer than it takes.
#[track_caller]
fn ends<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new().stack_size(2 * 1024 * 1024).spawn(move || sender.send(work())).unwrap();
    receiver.recv_timeout(Duration::from_secs(20)).expect("the work ends, and does not panic")
}

/// The time that reading a text of size `size` takes grows no faster than the text: four times
/// the size takes about four times as long, and would take sixteen if every part were
/// looked at for every other. The least of a few runs is taken, since a machine that is
/// busy with something else only makes them longer.
#[track_caller]
fn in_proportion(size: usize, text_of: fn(usize) -> String) {
    let time = |size: usize| {
        let text = text_of(size);
        let run = || {
            let started = Instant::now();
            let _ = text.parse::<Schema>();
            started.elapsed()
        };
        (0..4).map(|_| run()).min().expect("a run")
    };
    let (once, four_times) = (time(size), time(4 * size));
    assert!(four_times < once * 9, "{once:?} for a size of {size}, and {four_times:?} for four times that");
}

// ---------------------------------------------------------------------------------------
// Depth
// ---------------------------------------------------------------------------------------

/// A chain of defaults is as long as a value may be deep. The first default that comes out
/// deeper is refused where its field is, and each that is not too deep by itself is not.
#[test]
fn a_chain_of_defaults() {
    let schema = read(&format!("{QUERY}{}", chain(Value::MAX_DEPTH)));
    let made = make(&schema, &Value::Object(Vec::new()), "T1");
    assert_eq!(count(&made), Value::MAX_DEPTH + 1);

    for more in [1, 2, 30] {
        let errors = refused(&format!("{QUERY}{}", chain(Value::MAX_DEPTH + more)));
        let expected: Vec<(u32, u32, String)> = (0..more)
            .map(|number| {
                (
                    number as u32 + 2,
                    "input T0 { x".len() as u32 + u32::from(number > 9),
                    format!("the default of input field `T{number}.x` cannot be filled in: the value nests deeper than 128 levels"),
                )
            })
            .collect();
        assert_eq!(errors.len(), more);
        for ((line, column, message), expected) in errors.iter().zip(&expected) {
            assert_eq!((line, column), (&expected.0, &expected.1), "{message}");
            assert!(message.starts_with(&expected.2), "{message}");
        }
    }
}

/// The defaults of arguments are measured as those of input fields are, whether the argument
/// is of a field, of an interface's field or of a directive.
#[test]
fn defaults_of_arguments() {
    let uses = |ty: &str| {
        format!(
            "type A implements I {{ f(a: {ty} = {{}}): Int }}
interface I {{ f(a: {ty} = {{}}): Int }}
directive @d(a: {ty} = {{}}) on FIELD
{}",
            chain(Value::MAX_DEPTH)
        )
    };
    // `{}` for `T1` is made of 128 levels, and for `T0` of one more.
    read(&format!("{QUERY}{}", uses("T1")));
    let mut errors = refused(&format!("{QUERY}{}", uses("T0")));
    errors.sort();
    let places: Vec<(u32, u32)> = errors.iter().map(|(line, column, _)| (*line, *column)).collect();
    assert_eq!(places, [(2, 25), (3, 17), (4, 14)], "{errors:?}");
    for ((_, _, message), subject) in errors.iter().zip(["`A.f(a:)`", "`I.f(a:)`", "`@d(a:)`"]) {
        assert!(message.contains(subject) && message.contains("cannot be filled in") && message.contains("deeper than 128 levels"), "{message}");
    }
}

/// The lists that one value is taken as count: these defaults are deep in nothing that is
/// written.
#[test]
fn a_default_that_is_deep_by_its_lists() {
    let text = |lists: usize| {
        let wrapped = |name: &str, lists: usize| format!("{}{name}{}", "[".repeat(lists), "]".repeat(lists));
        format!("{QUERY}input A {{ a: {} = {{}} }}\ninput B {{ b: {} = {{}} }}\ninput C {{ c: {} = 1 }}", wrapped("B", 63), wrapped("C", 62), wrapped("Int", lists))
    };
    // 63 lists, an object, 62 lists, an object, and the lists of the last.
    read(&text(1));
    let errors = refused(&text(2));
    assert_eq!(errors.len(), 1, "{errors:?}");
    let (line, column, message) = &errors[0];
    assert_eq!((*line, *column), (2, 11), "{message}");
    assert!(message.starts_with("the default of input field `A.a` cannot be filled in: ") && message.contains("deeper than 128 levels"), "{message}");
}

/// A default that is right by itself is measured where another fills it in, whichever of the
/// two is defined first.
#[test]
fn the_order_of_definitions() {
    let backwards = |links: usize| chain(links).lines().rev().map(|line| format!("{line}\n")).collect::<String>();
    read(&format!("{QUERY}{}", backwards(Value::MAX_DEPTH)));
    let errors = refused(&format!("{QUERY}{}", backwards(Value::MAX_DEPTH + 1)));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].2.contains("`T0.x`") && errors[0].2.contains("deeper than 128 levels"), "{errors:?}");
}

/// What is given for an argument of an applied directive is held to the same depth, with the
/// defaults filled in of the fields it leaves out.
#[test]
fn an_argument_of_an_applied_directive() {
    let text = |ty: &str| format!("{QUERY}directive @d(a: {ty}) on OBJECT\ntype A @d(a: {{}}) {{ a: Int }}\n{}", chain(Value::MAX_DEPTH));
    read(&text("T1"));
    let errors = refused(&text("T0"));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].2.contains("deeper than 128 levels"), "{errors:?}");
}

// ---------------------------------------------------------------------------------------
// Size
// ---------------------------------------------------------------------------------------

/// A default is made of no more than `Schema::MAX_DEFAULT_SIZE` values, all of them written
/// here. A list is a value too.
#[test]
fn the_largest_default_that_is_written() {
    let text = |items: usize| format!("{QUERY}input A {{ a: [Int] = [{}] }}", ones(items));
    let schema = read(&text(Schema::MAX_DEFAULT_SIZE - 1));
    assert_eq!(count(make(&schema, &Value::Object(Vec::new()), "A").get("a").unwrap()), Schema::MAX_DEFAULT_SIZE);
    let message = "the default of input field `A.a` is made of more than 65536 values, with the defaults filled in of the fields it leaves out";
    assert_eq!(refused(&text(Schema::MAX_DEFAULT_SIZE)), [(2, 11, message.to_owned())]);
}

/// What is filled in counts, and so does a list that one value is taken as. The defaults that
/// are filled in are small enough by themselves.
#[test]
fn the_largest_default_that_is_filled_in() {
    let text = |items: usize| format!("{QUERY}input A {{ b: [B] = {{}} }}\ninput B {{ list: [Int] = [{}] c: [Int] = 1 }}", ones(items));
    // The list and the object of `b`, the list of `list` with its items, and `c` with its one.
    let items = Schema::MAX_DEFAULT_SIZE - 5;
    let schema = read(&text(items));
    assert_eq!(count(make(&schema, &Value::Object(Vec::new()), "A").get("b").unwrap()), Schema::MAX_DEFAULT_SIZE);
    let errors = refused(&text(items + 1));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!((errors[0].0, errors[0].1), (2, 11));
    assert!(errors[0].2.starts_with("the default of input field `A.b` is made of more than 65536 values"), "{errors:?}");
}

/// What is written for a custom scalar is one value, however much is in it.
#[test]
fn a_large_default_for_a_custom_scalar() {
    read(&format!("{QUERY}scalar Any input A {{ a: Any = [{}] }}", ones(Schema::MAX_DEFAULT_SIZE + 10)));
}

// ---------------------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------------------

/// Defaults that lead along two ways each to the next come to more values than can be
/// counted one by one. Each that is too large is refused, and at once.
#[test]
fn a_fan_of_defaults() {
    for links in [64, 120] {
        // A default of the last type but `n` is made of 3 * 2^n - 1 values.
        let errors = ends(move || refused(&format!("{QUERY}{}", fan(links))));
        assert_eq!(errors.len(), 2 * (links - 15));
        assert!(errors.iter().all(|(_, _, message)| message.contains("is made of more than 65536 values")), "{errors:?}");
    }
    // One that is deeper than it may be is refused as that.
    let errors = ends(|| refused(&format!("{QUERY}{}", fan(Value::MAX_DEPTH + 1))));
    assert_eq!(errors.iter().filter(|(_, _, message)| message.contains("deeper than 128 levels")).count(), 2, "{errors:?}");
}

/// A chain far longer than a value is deep is refused, each default by itself, in time that
/// is in proportion to its length.
#[test]
fn a_long_chain_of_defaults() {
    let errors = ends(|| refused(&format!("{QUERY}{}", chain(10_000))));
    assert_eq!(errors.len(), 10_000 - Value::MAX_DEPTH);
    assert!(errors.iter().all(|(_, _, message)| message.contains("deeper than 128 levels")));
    in_proportion(1_000, |links| format!("{QUERY}{}", chain(links)));
}

/// A default with many items, and as many fields whose defaults fill it in.
fn filled_in_often(size: usize, deep: &str) -> String {
    let fields: String = (0..size).map(|number| format!("f{number}: B = {{}} ")).collect();
    format!("{QUERY}{}input W {{ w: [Int] d: T0 }} input B {{ b: W = {{ w: [{}] d: {deep} }} }} input A {{ {fields} }}", chain(Value::MAX_DEPTH), ones(size))
}

/// A default that many others fill in is walked once.
#[test]
fn a_default_that_is_filled_in_often() {
    in_proportion(500, |size| filled_in_often(size, "null"));
}

/// The same where that default is too deep: it is not to be walked again for each of those
/// that fill it in.
#[test]
fn a_default_that_is_too_deep_and_filled_in_often() {
    in_proportion(500, |size| filled_in_often(size, "{}"));
}
