//! A few thousand cases from fixed seeds. `GATHER_CHECK_CASES` sets another number for each
//! seed.

use gather_check::choices::bytes_for;
use gather_check::cover::{Cover, Point, counted};
use gather_check::runner::{Mode, check, describe, shrink_case};

/// Runs the cases of `seed`, and fails with the smallest case found for the first failure.
#[track_caller]
fn run_cases(seed: u64) -> Cover {
    let usual = if cfg!(miri) { 12 } else { 2500 };
    let cases = std::env::var("GATHER_CHECK_CASES").map_or(usual, |cases| cases.parse().expect("GATHER_CHECK_CASES is a number"));
    for index in 0..cases {
        let bytes = bytes_for(seed, index);
        if let Err(fault) = check(&bytes) {
            // Shrinking takes thousands of runs.
            let bytes = if cfg!(miri) { bytes } else { shrink_case(&bytes, Mode::Plain, fault.class) };
            panic!("seed {seed} case {index}: {:?}\n{}", fault.class, describe(&bytes));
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
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_the_model_and_every_way_to_report() {
    use Point::*;
    let cover = run_cases(3);
    let points = [
        NestedObject,
        ObjectList,
        ObjectLists,
        SharedPosition,
        LeafList,
        NestedList,
        LongList,
        DeepType,
        NonNull,
        NullOutcome,
        ErrorOutcome,
        ErrorItem,
        Needs,
        Provided,
        Shared,
        Unwritten,
        Abstract,
        AbstractLists,
        Unplanned,
        IntRange,
        NotFinite,
        IdInteger,
        FloatInteger,
        MisfitString,
        MisfitInteger,
        MisfitFloat,
        MisfitBoolean,
        LeafForList,
        LeafForObject,
        ObjectForList,
        ListForObject,
        TextItem,
        ManyNodes,
        ArgumentConstant,
        ArgumentVariable,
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
        WentAround,
        AroundWoken,
        AroundQuiet,
        AroundJoined,
        AroundAlone,
        AroundTwice,
        AroundOver,
        NotPatient,
        WokenYield,
        YieldAgain,
        YieldCompany,
        YieldNoNews,
        SpuriousPoll,
        NewWaker,
        TwiceWoken,
        LateWake,
        CrossWake,
        Cancelled,
        OtherVariables,
        ArgumentMade,
        ArgumentAgain,
        ArgumentAnew,
        ArgumentProvided,
        ArgumentReplaced,
        Serial,
        Blunder,
        LackedVariables,
        MistypedRecipe,
        StartedAnyway,
        Unused,
        Whole,
        WholeErrors,
        TypedBatch,
        TypedLoad,
        TypedGet,
        TypedTriedItems,
        TypedRows,
        BadText,
        HalfPair,
        Mistake,
        WayPure,
        WaySync,
        WayOnce,
        WayEach,
        WayPerRow,
        WayTask,
        WayChain,
        WayBatch,
        WayLateBatch,
        NeedNull,
        NeedFailed,
        NeedValue,
        NeedObject,
        ReleaseMany,
        Meddle,
        BatcherWaiting,
        YieldKeep,
        YieldList,
        YieldRaw,
        ItemObject,
        ItemKept,
        ItemNull,
        ItemFail,
        ItemLeaf,
        ItemList,
        ItemText,
        ItemTextErrors,
        UnusedFirst,
        UnusedMiddle,
        UnusedLast,
        LeavesByItem,
        ObjectFromRow,
        ObjectFromId,
        ObjectOf,
        RawTrusted,
        RawError,
        Unnamed,
        FailedForNeed,
        Wasted,
        Deaf,
        StoredRows,
        StoredEmpty,
        SwitchFirst,
        SwitchMiddle,
        SwitchBetween,
        SwitchLast,
        ExtendNone,
        ExtendOne,
        ExtendMany,
        ExtendUnnamed,
        KindFailed,
        KindNull,
        KindUnrepresentable,
        KindMistake,
        ErrorKept,
        ErrorsShare,
        KeptYield,
        KeptStored,
        KeptItem,
        KeptSink,
        KeptRaw,
        KeptTyped,
        KeptTypedItem,
        KeptTypedBatch,
        KeptLoad,
        KeptLookup,
        FailureKind,
        RawKind,
        LoaderMiscounts,
        BatchMiscounts,
        KeptWasted,
        KeptAgain,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}
