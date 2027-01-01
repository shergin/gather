//! The rules for the work that an observer is told of: what is said of requests that keep them, and of
//! requests that do not, told by hand.

use manifold_check::ledger::{Attention, Ledger, Wrong};
use manifold_engine::{Work, WorkKind};

use WorkKind::{Batch, Effect, Operation};

/// One thing that the ledger hears of. Pieces go by their numbers.
#[derive(Clone, Copy, Debug)]
enum Hears {
    /// The observer is told of a piece of work.
    Told(WorkKind, &'static str, usize),
    Enters(usize),
    Leaves(usize),
    Ends(usize),
    /// A kernel or a batcher starts.
    Starts(WorkKind, &'static str, usize),
    /// Something of it goes on later.
    GoesOn(WorkKind, &'static str),
    /// A future is made, and waits.
    Waits,
    /// The future that was made in this piece is polled, and is ready.
    Ready(Option<usize>),
    /// A frame is opened.
    Opens,
    /// The root field of a serial operation is over, and the next one starts.
    Next,
    /// The request was never polled.
    Unpolled,
    Over,
    OverByCut,
}

use Hears::*;

/// What is wrong with a request called `query` of which this is heard, at which step.
fn wrong(attention: Attention, heard: &[Hears]) -> Option<(usize, String)> {
    let mut ledger = Ledger::new(attention);
    let mut hears = |heard: Hears| -> Wrong {
        match heard {
            Told(kind, name, size) => ledger.tells(Work { kind, name, size }, "query").2,
            Enters(number) => ledger.enters(number),
            Leaves(number) => ledger.leaves(number),
            Ends(number) => ledger.ends(number),
            Starts(kind, name, size) => ledger.starts(kind, name, size),
            GoesOn(kind, name) => ledger.goes_on(kind, name),
            Waits => {
                ledger.flies(ledger.innermost(), true, false);
                Ok(())
            }
            Ready(within) => ledger.polled(within).map(|()| ledger.flies(within, false, false)),
            Opens => ledger.is_outside(|| "a frame was opened".to_owned()),
            Next => ledger.is_over(true, false),
            Unpolled => ledger.is_blank(),
            Over => ledger.is_over(false, false),
            OverByCut => ledger.is_over(false, true),
        }
    };
    heard.iter().enumerate().find_map(|(at, heard)| hears(*heard).err().map(|text| (at, text)))
}

const ALL: Attention = Attention([0; 8]);

/// `{ a }`, whose effect waits for a while, and asks a batcher then, which does not wait.
const GOOD: [Hears; 20] = [
    Told(Operation, "query", 1),
    Enters(0),
    Opens,
    Told(Effect, "a", 3),
    Enters(1),
    Starts(Effect, "a", 3),
    Waits,
    Leaves(1),
    Leaves(0),
    Enters(0),
    Enters(1),
    Ready(Some(1)),
    GoesOn(Effect, "a"),
    Leaves(1),
    Ends(1),
    Told(Batch, "b", 3),
    Enters(2),
    Starts(Batch, "b", 3),
    Leaves(2),
    Ends(2),
];

const END: [Hears; 3] = [Leaves(0), Ends(0), Over];

#[test]
fn a_request_that_keeps_the_rules_is_right() {
    assert_eq!(wrong(ALL, &[&GOOD[..], &END].concat()), None);
}

/// Each of these is the request above with one thing left out, added, or in place of another.
#[test]
fn a_request_that_breaks_a_rule_is_found_out() {
    let with = |at: usize, left_out: usize, added: &[Hears]| [&GOOD[..at], added, &GOOD[at + left_out..], &END].concat();
    let cases = [
        ("nobody is told of the operation", with(0, 3, &[]), "as piece number 0"),
        ("the operation has another name", with(0, 1, &[Told(Operation, "", 1)]), r#"the plan is called "query""#),
        ("there are two operations", with(3, 0, &[Told(Operation, "query", 1)]), "as piece number 1"),
        ("nobody is told of the effect", with(3, 2, &[]), "the observer was not told"),
        ("nobody is told of the batch", with(15, 2, &[]), "the observer was not told"),
        ("the effect has another name", with(3, 1, &[Told(Effect, "b", 3)]), r#"was told of Effect "b" of size 3"#),
        ("the effect has other rows", with(3, 1, &[Told(Effect, "a", 2)]), r#"was told of Effect "a" of size 2"#),
        ("the batch has other things", with(15, 1, &[Told(Batch, "b", 1)]), r#"was told of Batch "b" of size 1"#),
        ("the batch is an effect", with(15, 1, &[Told(Effect, "b", 3)]), r#"was told of Effect "b" of size 3"#),
        ("the effect is told of twice", with(3, 0, &[Told(Effect, "a", 3)]), "nothing had started"),
        ("something is told of that is not there", with(19, 1, &[Ends(2), Told(Batch, "c", 1), Ends(3)]), "and nothing started"),
        ("the kernel starts outside", with(4, 1, &[]), "ran outside of it"),
        ("the future is polled outside", with(10, 1, &[]), "was polled in"),
        ("the callback runs outside", with(11, 2, &[Ready(Some(1)), Leaves(1), GoesOn(Effect, "a"), Enters(1)]), "ran outside of it"),
        ("a batch starts inside of the effect", with(13, 2, &[]), "what ran then was"),
        ("a frame is opened inside of the effect", with(12, 0, &[Opens]), "a frame was opened, and what ran then was"),
        ("the effect ends twice", with(15, 0, &[Ends(1)]), "ended twice"),
        ("the effect does not end when it is done", with(14, 1, &[]), "left nothing behind, and did not end"),
        ("the effect runs after its end", with(15, 0, &[Enters(1)]), "ran after it had ended"),
        ("the effect ends before its future", with(8, 0, &[Ends(1)]), "ran after it had ended"),
    ];
    for (what, heard, said) in cases {
        let Some((_, text)) = wrong(ALL, &heard) else { panic!("{what}, and nothing is wrong") };
        assert!(text.contains(said), "{what}: {text}");
    }
}

/// What is found out only when all is over.
#[test]
fn what_is_left_at_the_end_is_found_out() {
    let waits = [Told(Operation, "query", 1), Enters(0), Told(Effect, "a", 1), Enters(1), Starts(Effect, "a", 1), Waits, Leaves(1)];
    let then = |more: &[Hears]| wrong(ALL, &[&waits[..], more].concat()).map(|(_, text)| text);
    assert!(then(&[Leaves(0), Ends(0)]).unwrap().contains("the operation ended before"));
    assert!(then(&[Next]).unwrap().contains("has not ended"));
    assert!(then(&[Ends(1), Leaves(0), Ends(0), Over]).unwrap().contains("ended before the futures"));
    // A cut drops the future.
    assert_eq!(then(&[Ends(1), Leaves(0), Ends(0), OverByCut]), None);
    assert_eq!(wrong(ALL, &[Unpolled]), None);
    assert!(wrong(ALL, &[Told(Operation, "query", 1), Unpolled]).unwrap().1.contains("never polled"));
    assert!(wrong(ALL, &[Over]).unwrap().1.contains("not told of an operation"));
    assert!(wrong(ALL, &[Told(Operation, "query", 1), Enters(0), Leaves(0), Over]).unwrap().1.contains("has not ended"));
}

/// Of a piece that is not followed, or whose parts the observer does not run, nobody can say when it runs.
/// What is told of it is looked at all the same.
#[test]
fn work_that_is_not_followed_is_still_to_be_told_of() {
    // The effect is piece number 1.
    for effect in [3, 5] {
        let attention = Attention([0, effect, 0, 0, 0, 0, 0, 0]);
        let told = [Told(Operation, "query", 1), Enters(0), Told(Effect, "a", 3)];
        let ends = if effect == 5 { &[Ends(1)][..] } else { &[] };
        let heard = |middle: &[Hears]| [&told[..], middle, ends, &END].concat();
        assert_eq!(wrong(attention, &heard(&[Starts(Effect, "a", 3), Waits, Ready(Some(0)), GoesOn(Effect, "a")])), None);
        assert!(wrong(attention, &heard(&[Starts(Effect, "a", 2)])).is_some());
        assert!(wrong(attention, &heard(&[])).is_some());
    }
    // One that is run twice is seen as one that is run once.
    assert_eq!(wrong(Attention([6; 8]), &[&GOOD[..], &END].concat()), None);
}
