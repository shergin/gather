//! A few thousand cases from fixed seeds. `MANIFOLD_CHECK_CASES` sets another number for each
//! seed.

use manifold_check::choices::bytes_for;
use manifold_check::cover::{Cover, Point, counted};
use manifold_check::ledger::Attention;
use manifold_check::model::{Kind, Outcome};
use manifold_check::render::{self, Way};
use manifold_check::runner::{Case, Mode, check, describe, shrink_case};

/// Runs the cases of `seed`, and fails with the smallest case found for the first failure.
#[track_caller]
fn run_cases(seed: u64) -> Cover {
    run_cases_that(seed, |_| true)
}

/// Like [`run_cases`], for the cases of `seed` that `count` says yes to.
#[track_caller]
fn run_cases_that(seed: u64, count: impl Fn(&[u8]) -> bool) -> Cover {
    run_so_many_that(seed, 2500, count)
}

/// Like [`run_cases_that`], for `usual` cases if nothing sets another number.
#[track_caller]
fn run_so_many_that(seed: u64, usual: usize, count: impl Fn(&[u8]) -> bool) -> Cover {
    let usual = if cfg!(miri) { 12 } else { usual };
    let cases = std::env::var("MANIFOLD_CHECK_CASES").map_or(usual, |cases| cases.parse().expect("MANIFOLD_CHECK_CASES is a number"));
    for (index, bytes) in (0..).map(|index| (index, bytes_for(seed, index))).filter(|(_, bytes)| count(bytes)).take(cases) {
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
    let cover = run_so_many_that(3, 3000, |_| true);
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
        KindCut,
        LimitErrors,
        LimitBytes,
        LimitObjects,
        LimitStop,
        LimitSeveral,
        LimitKept,
        CutStop,
        CutObjects,
        CutBytes,
        CutViolated,
        CutSerial,
        CutSerialPure,
        StopFirst,
        StopBetween,
        StopInside,
        StopWriting,
        StopDone,
        ObjectsOne,
        ObjectsExtend,
        ObjectsItem,
        ObjectsFile,
        ObjectsLoaded,
        BytesWriter,
        BytesStored,
        BytesRoot,
        BytesEnd,
        Unlisted,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And what comes of arguments that cannot be made. A case in twenty or so has a recipe that fails, so
/// more cases are looked at.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_field_without_arguments() {
    use Point::*;
    let refuses = |bytes: &[u8]| Case::read(bytes).model.positions.iter().flat_map(|position| &position.fields).any(|field| field.refuses.is_some());
    let cover = run_cases_that(6, refuses);
    let points = [
        RecipeRefuses,
        RefusedPure,
        RefusedStored,
        RefusedEffect,
        RefusedTypedPure,
        RefusedTypedEach,
        RefusedTypedBatch,
        RefusedTypedLoad,
        RefusedTypedGet,
        RefusedNonNull,
        RefusedProvides,
        RefusedUnwanted,
        RefusedByProvided,
        RefusedNotAsked,
        UnmadeAsked,
        RefusedNeeds,
        RefusedNeedFailed,
        RefusedNeeded,
        RefusedCost,
        RefusedRows,
        RefusedLater,
        RefusedSerial,
        RefusedOnce,
        RefusedLacks,
        RefusedCut,
        KeptRecipe,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And enums. A case in nine or so has some, so more cases are looked at.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_enums() {
    use Point::*;
    let cover = run_cases_that(9, |bytes| !Case::read(bytes).model.enums.is_empty());
    let points = [
        EnumField,
        EnumList,
        EnumLists,
        SeveralEnums,
        EnumName,
        EnumLacks,
        EnumLacksLong,
        EnumMisfit,
        EnumProvided,
        EnumNeeded,
        EnumWritten,
        EnumStored,
        EnumTyped,
        PlanEnumeration,
        BuilderEnumeration,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And what costs points. A case in five or so has a budget of them, so more cases are looked at.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_way_to_spend_points() {
    use Point::*;
    let cover = run_cases_that(5, |bytes| Case::read(bytes).limits.points.is_some());
    let points = [
        LimitPoints,
        LimitPointsAnd,
        CutPoints,
        PlanCosts,
        PointsSpent,
        PointsStart,
        PointsDeferred,
        PointsLoader,
        PointsKernel,
        PointsTask,
        PointsBatcher,
        PointsBatcherTrue,
        PointsAfterCut,
        PointsInFlight,
        PointsSerial,
        PointsRoot,
        PointsExact,
        PointsUnshown,
        PointsUnsure,
        PointsSchedule,
        ScopeCharge,
        LoaderCost,
        RefCost,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And what an observer is told of work. A case in six or so has an observer that leaves something out, or
/// runs without one as well, so more cases are looked at.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_kind_of_work() {
    use Point::*;
    let cover = run_cases_that(10, |bytes| {
        let case = Case::read(bytes);
        case.unwatched || case.attention != Attention::default()
    });
    let points = [
        WorkFollowed,
        WorkLeftOut,
        WorkNotRun,
        WorkRunTwice,
        WorkParts,
        WorkBatch,
        WorkLoad,
        WorkRefused,
        WorkDropped,
        WorkPanicked,
        WorkCut,
        Unwatched,
        UnwatchedCut,
        UnwatchedSerial,
        UnwatchedPatient,
        PlanName,
        RefName,
        BatcherName,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And what goes on when the points have run out, and how it ends. Much of it takes another limit as well, or
/// a batcher or a loader, so still more cases are looked at.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_end_of_a_closed_request() {
    use Point::*;
    let cover = run_so_many_that(11, 3500, |bytes| {
        let case = Case::read(bytes);
        let other = case.limits.halt.is_some() || case.limits.objects.is_some();
        let asks = |way: &Way| matches!(way.mode, render::Mode::Batch | render::Mode::LateBatch | render::Mode::TypedGet | render::Mode::TypedLoad);
        case.limits.points.is_some() && (other || case.renderings[0].ways.iter().flatten().any(asks))
    });
    let points = [
        BatcherRefuse,
        RefusedLeaves,
        RefusedFails,
        RefusedAnswers,
        RefusedAgain,
        RefusedHolds,
        RefusedHoldsSome,
        RefusedInFlight,
        LoadRefused,
        GetRefused,
        GetRefusedAgain,
        GetPassedOn,
        GetHandled,
        ClosedGoesOn,
        ClosedFrame,
        ClosedTakes,
        ClosedPure,
        ClosedEnds,
        ClosedHeld,
        ClosedStop,
        ClosedStopUnshown,
        ClosedObjects,
        ClosedBytes,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And an object at a field that has no position for one, in every way to hand it over, or a row of
/// another position. A case in two hundred or so has one, so fewer are run.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_object_without_a_position() {
    use Point::*;
    let homeless = |outcome: &Outcome| *outcome == Outcome::Mistake(manifold_check::model::Mistake::Object);
    let elsewhere = |outcome: &Outcome| matches!(outcome, Outcome::Mistake(manifold_check::model::Mistake::Elsewhere(_)));
    let cover = run_so_many_that(8, 1000, |bytes| {
        let model = Case::read(bytes).model;
        let mut fields = model.catalog.iter().flat_map(|node| node.outcomes.iter().enumerate().map(|(field, outcome)| (model.positions[node.position].fields[field].ty.kind, outcome)));
        fields.any(|(kind, outcome)| has(outcome, &elsewhere) || kind == Kind::Whole && has(outcome, &homeless))
    });
    let points = [
        Homeless,
        HomelessWritten,
        HomelessStored,
        HomelessItemWritten,
        HomelessItemStored,
        HomelessExtendWritten,
        HomelessExtendStored,
        HomelessExtendMany,
        HomelessFile,
        Elsewhere,
        RowElsewhere,
        RowElsewhereItem,
        RowNowhere,
        RowNowhereItem,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// And rules. A case in ten or so has some, and few have a request that is short of points, or whose objects
/// are in frames that nobody sees, so more cases are looked at.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_way_to_meet_a_rule() {
    use Point::*;
    let cover = run_so_many_that(12, 6000, |bytes| Case::read(bytes).model.has_rules());
    let points = [
        RuledField,
        RuledPosition,
        SeveralRules,
        KindDenied,
        RuleRoot,
        RuleRootSerial,
        RuleOneWritten,
        RuleOneStored,
        RuleItemWritten,
        RuleItemStored,
        RuleExtendWritten,
        RuleExtendStored,
        RuleFiled,
        RuleLoaded,
        RuleAbstract,
        RuleNeeded,
        RuleText,
        RuleWhole,
        RuleBeforePure,
        RuleBeforeStored,
        RuleBeforeEffect,
        RuleBeforeProvided,
        RuleBeforeTyped,
        RuleBeforeRecipe,
        RuleOfPure,
        RuleOfStored,
        RuleOfEffect,
        RuleOfProvides,
        RuleOfTyped,
        RuleOfNeeds,
        RuleOfNeeded,
        RuleOfCost,
        RuleOfVague,
        RuleSomeLeft,
        RuleNoneLeft,
        RuleNoPoints,
        RuleStop,
        RuleNotAsked,
        RuleOtherViewer,
        RuleReplaced,
        ObjectsRuled,
        KeptRule,
        LackedViewer,
        PlanRules,
        RefRules,
        RefRulesAgain,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}

/// Whether `is` says yes to `outcome` or to something in it.
fn has(outcome: &Outcome, is: &impl Fn(&Outcome) -> bool) -> bool {
    is(outcome) || matches!(outcome, Outcome::List(items) if items.iter().any(|item| has(item, is)))
}

/// And one key that finds objects at several positions.
#[test]
#[cfg_attr(miri, ignore = "needs more cases than Miri has time for")]
fn the_cases_of_a_seed_cover_every_way_to_share_a_key() {
    use Point::*;
    let cover = run_cases_that(17, |bytes| Case::read(bytes).model.shares_keys());
    let points = [
        SharedKey,
        TypedLoad,
        TypedLoadList,
        TypedGet,
        LoaderKnown,
        LoaderJoined,
        LoaderFirstOther,
        LoaderOtherFirst,
        LoaderOneFrame,
        LoaderTwoFrames,
        LoaderOthers,
        LoaderSharedOne,
        LoaderSharedList,
        LoaderSharedAlike,
        LoaderListTwice,
        Abstract,
    ];
    let missed: Vec<Point> = points.into_iter().filter(|point| !cover.has(*point)).collect();
    assert_eq!(missed, []);
}
