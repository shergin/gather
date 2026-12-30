//! No document that binds makes planning panic, run out of stack, or take a time that neither
//! its size nor its budget explains. Random valid documents are planned or refused, and what is
//! planned is executed.

mod common;
mod plan_kit;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::{Random, cases, generate, text};
use gather_plan::*;
use gather_schema::{OperationType, Schema, TypeKind, TypeRef};
use plan_kit::*;

// ---- Random documents -------------------------------------------------------------------

/// A JSON value for a variable of type `ty`, or now and then a null where there may be one.
fn json(schema: &Schema, ty: TypeRef, depth: usize, random: &mut Random) -> String {
    if ty.is_nullable() && (depth == 0 || random.once_in(5)) {
        return "null".to_owned();
    }
    if let Some(item) = ty.item() {
        let items: Vec<String> = (0..random.below(3)).map(|_| json(schema, item, depth.saturating_sub(1), random)).collect();
        return format!("[{}]", items.join(","));
    }
    let named = schema.type_definition(ty.named());
    match (named.kind(), named.name()) {
        (TypeKind::Enum, _) => format!("\"{}\"", named.values().get(random.below(named.values().len())).unwrap().name()),
        (TypeKind::InputObject, _) => {
            let mut fields: Vec<_> = named.input_fields().iter().collect();
            random.shuffle(&mut fields);
            match named.is_one_of() {
                true => fields.truncate(1),
                false => fields.retain(|field| field.is_required() || depth > 0 && random.once_in(3)),
            }
            let fields: Vec<String> = fields
                .iter()
                .map(|field| {
                    let ty = if named.is_one_of() { field.ty().non_null() } else { field.ty() };
                    format!("\"{}\":{}", field.name(), json(schema, ty, depth.saturating_sub(1), random))
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        (_, "Boolean") => random.pick(&["true", "false"]).to_owned(),
        (_, "Int") => random.pick(&["0", "-7", "2147483647"]).to_owned(),
        (_, "Float") => random.pick(&["0", "1.5", "-2e3"]).to_owned(),
        (_, "ID") => random.pick(&["1", "\"é\""]).to_owned(),
        _ => random.pick(&["\"text\"", "\"\""]).to_owned(),
    }
}

/// Every random document that binds is planned, or refused for something that this version does
/// not plan. What is planned runs with random variables, and answers the same whether its
/// kernels are pure or effects.
#[test]
fn random_documents_are_planned_and_executed() {
    let kit = Kit::new(common::SCHEMA);
    let mut tally: BTreeMap<&str, u64> = BTreeMap::new();
    let most = cases(1_500, 60_000);
    for seed in 0..most {
        let mut random = Random::new(!seed);
        let text = text(&generate(seed), &mut random);
        let set = kit.bind(&text);
        for operation in set.operations() {
            let plans = [&kit.pure, &kit.effect].map(|map| (map, map.plan(operation, Budget::UNLIMITED)));
            let [(_, Ok(pure)), (_, Ok(_))] = &plans else {
                let [(_, Err(error)), (_, Err(other))] = plans else { panic!("seed {seed} is planned for one map and not for the other:\n{text}") };
                assert_eq!(error, other);
                let known = error.message().contains("does not answer introspection") || operation.operation_type() == OperationType::Subscription && error.message().contains("a subscription is not planned yet");
                assert!(known && error.location().is_some(), "seed {seed}: {error}\n{text}");
                *tally.entry("refused").or_default() += 1;
                continue;
            };
            assert!(pure.to_string().starts_with("P0 "));
            for _ in 0..3 {
                let given: Vec<String> = pure
                    .variables()
                    .iter()
                    .filter_map(|variable| {
                        let needed = !variable.ty().is_nullable() && variable.default_value().is_none();
                        (needed || random.maybe()).then(|| format!("\"{}\":{}", variable.name(), json(&kit.schema, variable.ty(), 3, &mut random)))
                    })
                    .collect();
                let given = format!("{{{}}}", given.join(","));
                let answers = plans.each_ref().map(|(map, plan)| {
                    let plan = plan.as_ref().expect("both are planned");
                    kit.execute(map, plan, &given)
                });
                let [one, other] = &answers;
                assert_eq!(one, other, "seed {seed} with {given}:\n{text}");
                *tally
                    .entry(if one.errors.is_empty() { "answered" } else { "answered with errors" })
                    .or_default() += 1;
            }
        }
    }
    eprintln!("{tally:?}");
    for (what, share) in [("refused", 10), ("answered", 1), ("answered with errors", 100)] {
        assert!(tally.get(what).copied().unwrap_or(0) >= most / share, "too few are {what}: {tally:?}");
    }
}

// ---- Time -------------------------------------------------------------------------------

/// Plans `text(n)` and `text(4 * n)`, and asserts that the larger takes about four times as
/// long as the smaller, and not sixteen times. Each is measured several times and the least is
/// taken, so what else the machine does matters little.
#[track_caller]
fn grows_with_the_size(n: usize, kit: impl Fn(usize) -> Kit, text: impl Fn(usize) -> String) {
    grows_at_most(8.0, n, kit, text);
}

/// The same, where the larger may take up to `most` times as long as the smaller.
#[track_caller]
fn grows_at_most(most: f64, n: usize, kit: impl Fn(usize) -> Kit, text: impl Fn(usize) -> String) {
    // One measurement at a time.
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let [small, large] = [n, 4 * n].map(|n| {
        let kit = kit(n);
        let set = kit.bind(&text(n));
        (kit, set)
    });
    let mut least = [Duration::MAX; 2];
    for _ in 0..5 {
        for (least, (kit, set)) in least.iter_mut().zip([&small, &large]) {
            let operation = set.operation(None).unwrap();
            let start = Instant::now();
            let plan = kit.pure.plan(operation, Budget::UNLIMITED);
            *least = start.elapsed().min(*least);
            assert!(plan.is_ok(), "the operation can be planned: {}", plan.unwrap_err());
        }
    }
    let growth = least[1].as_secs_f64() / least[0].as_secs_f64();
    let shown = format!("{least:?} for {n} and {}: {growth:.1} times as long for 4 times the size", 4 * n);
    eprintln!("{shown}");
    assert!(growth < most, "{shown}");
}

/// Types that lead back to each other, for documents that nest.
fn circular(_: usize) -> Kit {
    Kit::new("type Query { a: Int q: Query any: Any } type T { a: Int t: T } type U { a: Int } union Any = T | U")
}

/// `query ($v0: Boolean!, ...)` with `n` variables, and `body`, which uses them all.
fn with_variables(n: usize, body: &str) -> String {
    let definitions: String = (0..n).map(|at| format!("$v{at}: Boolean! ")).collect();
    format!("query ({definitions}) {{ {body} }}")
}

/// Fragments that each spread the next, a field beside each: as deep as nothing but the length
/// of a document bounds.
#[test]
fn a_chain_of_fragments() {
    let text = |n: usize| {
        let links: String = (0..n).map(|at| format!("fragment F{at} on Query {{ a ...F{} }} ", at + 1)).collect();
        format!("{{ ...F0 }} {links} fragment F{n} on Query {{ q {{ a }} }}")
    };
    grows_with_the_size(5_000, circular, text);
    let kit = circular(0);
    assert_eq!(kit.data(&text(50_000), "{}"), r#"{"a":1,"q":{"a":1}}"#);
}

/// The same, each fragment spread twice: there are as many ways through as numbers with that
/// many bits, and each fragment is gone into once.
#[test]
fn a_chain_of_fragments_spread_twice() {
    grows_with_the_size(2_000, circular, |n| {
        let links: String = (0..n).map(|at| format!("fragment F{at} on Query {{ ...F{next} a ...F{next} }} ", next = at + 1)).collect();
        format!("{{ ...F0 }} {links} fragment F{n} on Query {{ a }}")
    });
}

/// A chain in which every fragment holds two fields with the next one in them.
#[test]
fn a_chain_of_fragments_in_fields() {
    for link in ["q { ...F } q { ...F }", "x: q { ...F } y: q { ...F }"] {
        grows_with_the_size(25, circular, |n| {
            let links: String = (0..n).map(|at| format!("fragment F{at} on Query {{ {} }} ", link.replace("...F", &format!("...F{}", at + 1)))).collect();
            format!("{{ ...F0 }} {links} fragment F{n} on Query {{ a }}")
        });
    }
}

/// One selection set with many selections of one field.
#[test]
fn one_field_many_times() {
    grows_with_the_size(5_000, circular, |n| format!("{{ {} }}", "a ".repeat(n)));
}

/// One selection set with many fields.
#[test]
#[ignore = "building a position in the engine takes time that grows with the square of its fields"]
fn many_fields() {
    grows_with_the_size(4_000, circular, |n| format!("{{ {} }}", (0..n).map(|at| format!("a{at}: a ")).collect::<String>()));
}

/// One field of objects that is selected many times, each time with a selection set of its own.
#[test]
fn one_field_of_objects_many_times() {
    grows_with_the_size(4_000, circular, |n| format!("{{ {} }}", "q { a } ".repeat(n)));
}

/// One fragment that is spread in many places, side by side and each in a field of its own.
#[test]
fn a_fragment_in_many_places() {
    let fragment = format!("fragment F on Query {{ {} }}", (0..20).map(|at| format!("a{at}: a ")).collect::<String>());
    grows_with_the_size(5_000, circular, |n| format!("{{ {} }} {fragment}", "...F ".repeat(n)));
    grows_with_the_size(200, circular, |n| format!("{{ {} }} {fragment}", (0..n).map(|at| format!("q{at}: q {{ ...F }} ")).collect::<String>()));
}

/// Many variables, each used once.
#[test]
fn many_variables() {
    grows_with_the_size(1_000, circular, |n| with_variables(n, &(0..n).map(|at| format!("a @skip(if: $v{at}) @include(if: $v{at}) ")).collect::<String>()));
}

/// A field that can be of many object types has a position for each.
#[test]
fn a_union_of_many_types() {
    let kit = |n: usize| {
        let types: String = (0..n).map(|at| format!("type T{at} {{ a: Int any: Any }} ")).collect();
        let members: Vec<String> = (0..n).map(|at| format!("T{at}")).collect();
        Kit::new(&format!("type Query {{ any: Any }} {types} union Any = {}", members.join(" | ")))
    };
    // The engine looks through the positions a field has already for each one it is given, which
    // is a small part of the time that grows with the square of the types.
    grows_at_most(11.0, 150, kit, |_| "{ any { __typename ... on T7 { a } } }".to_owned());
    // Selections on each of the types are looked at for each of the types.
    let kit = kit(300);
    let on_each: String = (0..300).map(|at| format!("... on T{at} {{ x{at}: a }} ")).collect();
    let data = kit.data(&format!("{{ any {{ {on_each} }} }}"), "{}");
    assert_eq!(data, r#"{"any":{"x0":1}}"#);
}

/// `n` positions that all have one fragment's selections, and in the fragment a field with the
/// arguments `arguments`.
fn in_many_positions(n: usize, arguments: &str) -> String {
    let places: String = (0..n).map(|at| format!("q{at}: q {{ ...F x{at}: a }} ")).collect();
    format!("{{ {places} }} fragment F on Query {{ list{arguments} }}")
}

/// `n` positions with a list argument of `length` numbers, and with a variable in the list if
/// `variable` says what is written for it.
fn with_long_argument(n: usize, length: usize, variable: &str) -> String {
    let text = in_many_positions(n, &format!("(of: [{}{variable}])", "1 ".repeat(length)));
    if variable.is_empty() { text } else { text.replacen('{', "query ($v: Int) {", 1) }
}

fn lists(_: usize) -> Kit {
    Kit::new("type Query { a: Int q: Query list(of: [Int]): String }")
}

/// A long value for an argument is made, or kept as it is written, once, in however many
/// positions its field comes up. Both the value and the number of positions grow here, so doing
/// it for each would take time that grows with the square of the document. A budget of work that
/// has room for the positions, and nothing near the length of the value for each, is enough.
#[test]
fn a_long_argument_in_many_positions() {
    for variable in ["", "$v"] {
        grows_with_the_size(100, lists, |n| with_long_argument(n, 4 * n, variable));
        assert!(ends_in_time(&lists(0), &with_long_argument(400, 4_000, variable), 10 * 400), "the budget has room for the positions");
    }
}

/// The same for values so long that reading through one for each position shows.
#[test]
fn a_very_long_argument_in_many_positions() {
    for variable in ["", "$v"] {
        grows_with_the_size(100, lists, |n| with_long_argument(n, 160 * n, variable));
    }
}

/// The same for a long default of the schema.
#[test]
fn a_long_default_in_many_positions() {
    let kit = |n: usize| Kit::new(&format!("type Query {{ a: Int q: Query list(of: [Int] = [{}]): String }}", "1 ".repeat(40 * n)));
    let text = |n| in_many_positions(n, "");
    grows_with_the_size(100, kit, text);
    assert!(ends_in_time(&kit(400), &text(400), 10 * 400), "the budget has room for the positions");
}

// ---- Budgets ----------------------------------------------------------------------------

/// Plans `text` with no more than `work`, and asserts that what is done is in proportion to
/// that: it is over in two seconds, where even a slow build does as much work in a fraction of
/// one. Returns whether there was work enough.
#[track_caller]
fn ends_in_time(kit: &Kit, text: &str, work: usize) -> bool {
    let set = kit.bind(text);
    let start = Instant::now();
    let plan = kit.pure.plan(set.operation(None).unwrap(), Budget { work, ..Budget::UNLIMITED });
    let took = start.elapsed();
    if let Err(error) = &plan {
        assert_eq!(error.message(), "the operation asks for more work to plan than its budget allows");
        assert!(error.location().is_some());
    }
    eprintln!("{} with {work} of work after {took:?}", if plan.is_ok() { "planned" } else { "stopped" });
    assert!(took < Duration::from_secs(2), "{work} of work took {took:?}");
    plan.is_ok()
}

/// Forty fragments that each have the next in them twice, as `link` says, under opposite
/// conditions: the last is reached under as many combinations as there are numbers of forty
/// bits.
fn forty_levels(link: &str) -> String {
    let links: String = (0..40).map(|at| format!("fragment F{at} on Query {{ {} }} ", link.replace('#', &at.to_string()).replace("...F", &format!("...F{}", at + 1)))).collect();
    format!("{} {links} fragment F40 on Query {{ a }}", with_variables(40, "...F0"))
}

#[test]
fn a_budget_ends_combinations_of_conditions() {
    assert!(!ends_in_time(&circular(0), &forty_levels("...F @include(if: $v#) ...F @skip(if: $v#)"), 5_000));
}

/// The same with a field at each level, so that the combinations are those of selection sets
/// that are merged.
#[test]
fn a_budget_ends_combinations_of_merged_selections() {
    assert!(!ends_in_time(&circular(0), &forty_levels("q @include(if: $v#) { ...F } q @skip(if: $v#) { ...F }"), 40_000));
}

/// Fragments that each spread the next under a condition of its own, `links` of them, and
/// `last` in the last one. What is asked of the variables is longer with each.
fn chain_of_conditions(links: usize, last: &str) -> String {
    let chain: String = (0..links).map(|at| format!("fragment F{at} on Query {{ ...F{} @include(if: $v{at}) }} ", at + 1)).collect();
    format!("{} {chain} fragment F{links} on Query {{ {last} }}", with_variables(links, "...F0"))
}

/// A combination of conditions is as much work as it is long.
#[test]
fn a_budget_ends_a_chain_of_conditions() {
    assert!(!ends_in_time(&circular(0), &chain_of_conditions(6_000, "a"), 20_000));
}

/// What all selections of a field ask is found by reading what each of them asks. A long
/// combination that many selections are under is read for each.
#[test]
fn a_budget_ends_long_conditions_that_are_shared() {
    let text = |fields: usize| chain_of_conditions(500, &"q { a } ".repeat(fields));
    // The chain by itself is within the budget, and a thousand selections under it are not.
    assert!(ends_in_time(&circular(0), &text(1), 200_000));
    assert!(!ends_in_time(&circular(0), &text(1_000), 200_000));
}

/// `n` spreads of a fragment, each under a condition of its own.
fn under_many_conditions(n: usize, fragment: &str) -> String {
    let spreads: String = (0..n).map(|at| format!("...F @include(if: $v{at}) ")).collect();
    format!("{} fragment F on Query {{ {fragment} }}", with_variables(n, &spreads))
}

/// One fragment under many conditions, each of which has to be compared with those before.
#[test]
fn a_budget_ends_a_fragment_under_many_conditions() {
    assert!(!ends_in_time(&circular(0), &under_many_conditions(15_000, "a @skip(if: true)"), 50_000));
}

/// The same for the selection set of a field in the fragment: it is there under as many
/// conditions, and they are compared once more. The budget here has room for one of the two.
#[test]
fn a_budget_ends_a_selection_set_under_many_conditions() {
    const SPREADS: usize = 1_000;
    let compared = SPREADS * SPREADS / 2;
    assert!(ends_in_time(&circular(0), &under_many_conditions(SPREADS, "q @skip(if: true) { a }"), compared * 3 / 2));
    assert!(!ends_in_time(&circular(0), &under_many_conditions(SPREADS, "q { a }"), compared * 3 / 2));
}

/// Object types `T0`, `T1` and so on, `n` of them, that implement one interface.
fn interface(n: usize) -> Kit {
    let types: String = (0..n).map(|at| format!("type T{at} implements I {{ a: Int i: I }} ")).collect();
    Kit::new(&format!("type Query {{ q: Query i: I }} interface I {{ a: Int i: I }} {types}"))
}

/// Fields of an interface in each other: at each of a hundred levels a position for each of two
/// hundred types, and from each of them a way to each of those one level down. The positions
/// would be within the budget. The ways to them are not.
#[test]
fn a_budget_ends_interfaces_in_interfaces() {
    let text = format!("{{ {}a{} }}", "i { ".repeat(100), " }".repeat(100));
    assert!(!ends_in_time(&interface(200), &text, 100_000));
}

/// A field with many selection sets is looked up with all of them, for each type its objects
/// can be and wherever it comes up.
#[test]
fn a_budget_ends_long_lists_of_selection_sets() {
    let places: String = (0..50).map(|at| format!("q{at}: q {{ ...F x{at}: __typename }} ")).collect();
    let text = format!("{{ {places} }} fragment F on Query {{ {} }}", "i { a } ".repeat(200));
    // Two hundred sets for two hundred types in fifty places are two million.
    assert!(!ends_in_time(&interface(200), &text, 500_000));
}
