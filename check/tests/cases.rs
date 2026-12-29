//! A few thousand cases from fixed seeds. `GATHER_CHECK_CASES` sets another number for each
//! seed.

use gather_check::choices::bytes_for;
use gather_check::cover::{Cover, Point, counted};
use gather_check::runner::{check, describe, shrink_case};

/// Runs the cases of `seed`, and fails with the smallest case found for the first failure.
#[track_caller]
fn run_cases(seed: u64) -> Cover {
    let cases = std::env::var("GATHER_CHECK_CASES").map_or(2500, |cases| cases.parse().expect("GATHER_CHECK_CASES is a number"));
    for index in 0..cases {
        let bytes = bytes_for(seed, index);
        if let Err(fault) = check(&bytes) {
            panic!("seed {seed} case {index}: {:?}\n{}", fault.class, describe(&shrink_case(&bytes, fault.class)));
        }
    }
    counted()
}

#[test]
fn the_engine_agrees_with_the_reference_on_seed_1() {
    run_cases(1);
}

#[test]
fn the_engine_agrees_with_the_reference_on_seed_2() {
    run_cases(2);
}

/// The generator still reaches what the checker is for.
#[test]
fn the_cases_of_a_seed_cover_the_model_and_every_way_to_report() {
    use Point::*;
    let cover = run_cases(3);
    let points = [
        NestedObject,
        ObjectList,
        SharedPosition,
        LeafList,
        NestedList,
        LongList,
        DeepType,
        NonNull,
        NullOutcome,
        ErrorOutcome,
        ErrorItem,
        IntRange,
        NotFinite,
        ManyNodes,
        Conditional,
        Repeated,
        Hidden,
        Excluded,
        Violated,
        DataNull,
        SeveralErrors,
        PurePlan,
        Gathered,
        EffectBelowEffect,
        SeveralRenderings,
        Waits,
        SeveralFrames,
        SpuriousPoll,
        NewWaker,
        TwiceWoken,
        LateWake,
        CrossWake,
        Cancelled,
        WayPure,
        WaySync,
        WayOnce,
        WayEach,
        WayPerRow,
        WayTask,
        WayChain,
        YieldEach,
        YieldOwnMany,
        FrameItems,
        ItemsPushError,
        ItemsKeep,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}
