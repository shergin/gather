//! Counters of what the cases exercised: features of models and schedules, and calls of the
//! engine's public interface. Each thread counts for itself.

use std::cell::RefCell;

macro_rules! points {
    ($($name:ident = $text:literal,)*) => {
        /// Something that a case can exercise.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Point { $($name),* }

        /// The points in order: how a summary names them.
        pub const NAMES: &[&str] = &[$($text),*];
    };
}

points! {
    // Models.
    NestedObject = "model: an object below the root",
    ObjectList = "model: a list of objects",
    ObjectLists = "model: a list of lists of objects",
    SharedPosition = "model: a position with several parent fields",
    LeafList = "model: a list of leaves",
    NestedList = "model: a list in a list",
    LongList = "model: a list of 17 items or more",
    DeepType = "model: a type with 4 to 7 list levels",
    NonNull = "model: a non-null level",
    NullOutcome = "model: a null",
    ErrorOutcome = "model: an error",
    ErrorItem = "model: a failed list item",
    IntRange = "model: an integer outside the 32-bit range",
    NotFinite = "model: a float that is not finite",
    IdInteger = "model: an integer for an ID",
    FloatInteger = "model: an integer for a Float",
    MisfitString = "model: a string for a leaf of another kind",
    MisfitInteger = "model: an integer for a leaf of another kind",
    MisfitFloat = "model: a float for a leaf of another kind",
    MisfitBoolean = "model: a boolean for a leaf of another kind",
    LeafForList = "model: a leaf where a list is declared",
    LeafForObject = "model: a leaf where an object is declared",
    ObjectForList = "model: an object where a list of objects is declared",
    ListForObject = "model: a list of objects where one is declared",
    ManyNodes = "model: 100 objects or more",
    Conditional = "model: a conditional occurrence",
    Repeated = "model: a field with several occurrences",
    Hidden = "model: a hidden field",
    Excluded = "model: a field that does not run",
    Needs = "model: an effect that needs a field",
    Provided = "model: a field that another one's effect provides",
    Shared = "model: an object with several parents",
    Unwritten = "model: an object that is filed and not written",
    Abstract = "model: a field of an abstract type",
    AbstractLists = "model: a list of lists of an abstract type",
    Unplanned = "model: an object of a type its field was not planned for",
    Text = "model: a field whose values are JSON text",
    TextItem = "model: text for an item of a list of objects",
    DeepText = "model: text nested about as deep as may be",
    BadText = "model: text that is blank or not JSON",
    HalfPair = "model: text with half of a surrogate pair",
    TextErrors = "model: text that may come with errors inside",
    Unnamed = "model: an object that does not say its type",
    Mistake = "model: a mistake of a kernel",
    ArgumentConstant = "model: a field with an argument that the plan holds",
    ArgumentVariable = "model: a field with an argument from a variable",
    SharedKey = "model: an object that loaders know by the key of another",
    // What came of them.
    Violated = "result: a null that a violation left",
    KindFailed = "result: an error of a kernel that failed",
    KindNull = "result: an error for a null",
    KindUnrepresentable = "result: an error for a leaf out of range",
    KindMistake = "result: an error for a mistake",
    KindCut = "result: an error of a request that was cut short",
    ErrorKept = "result: an error that keeps a value",
    ErrorsShare = "result: errors that keep one value together",
    DataNull = "result: data is null",
    SeveralErrors = "result: two errors or more",
    // Renderings.
    PurePlan = "run: a plan in which nothing is stored",
    Gathered = "run: a pure field gathered above an effect",
    EffectBelowEffect = "run: an effect below an effect",
    SeveralRenderings = "run: several renderings compared",
    Waits = "run: a request that waited for an event",
    SeveralFrames = "run: several frames at one position",
    WentAround = "run: a request that went around",
    AroundWoken = "run: a request woken again before the poll after it went around",
    AroundQuiet = "run: a request not woken again before the poll after it went around",
    AroundJoined = "run: going around brought company to what waited",
    AroundAlone = "run: going around brought no company",
    AroundTwice = "run: a request that went around several times",
    AroundOver = "run: a request that went around and has its response",
    NotPatient = "run: a request that would have gone around, and is not patient",
    WokenYield = "run: a request woken before the poll after a future yielded",
    YieldAgain = "run: a future that yielded, woken again from outside",
    YieldCompany = "run: a task that yielded, woken from outside for another of its futures",
    YieldNoNews = "run: a request that did not go around for a wake of a task that had yielded",
    SpuriousPoll = "run: a request polled without a wake-up",
    NewWaker = "run: a request polled with a new waker",
    TwiceWoken = "run: a waker called twice",
    LateWake = "run: a waker called after its future ended",
    CrossWake = "run: a future that wakes another",
    OtherVariables = "run: a plan run again with other variables",
    ArgumentMade = "run: an argument made for a request",
    ArgumentAgain = "run: an argument asked for that was made before",
    ArgumentAnew = "run: an argument made again for another root field",
    ArgumentProvided = "run: an argument from a variable, of a provided field",
    ArgumentReplaced = "way: an argument given in place of another",
    Moved = "run: a request polled on another thread than before",
    Cancelled = "run: a request dropped before it was ready",
    ZeroSign = "note: the sign of a zero was lost",
    // Limits.
    LimitErrors = "limits: a request with a budget of errors",
    LimitBytes = "limits: a request with a budget of bytes",
    LimitObjects = "limits: a request with a budget of objects",
    LimitStop = "limits: a request that was stopped",
    LimitPoints = "limits: a request with a budget of points",
    LimitPointsAnd = "limits: a request with a budget of points and another limit",
    LimitSeveral = "limits: a request with several limits",
    LimitKept = "limits: a request that kept within its budgets",
    CutStop = "cut: a response that lacks something for a stop",
    CutObjects = "cut: a response that lacks something for the budget of objects",
    CutBytes = "cut: a response refused for its size",
    CutPoints = "cut: a response that lacks something for the budget of points",
    CutViolated = "cut: an error of kind Cut at a non-null field",
    CutSerial = "cut: a serial operation with root fields left",
    CutSerialPure = "cut: a pure root field that did not run",
    CutTaken = "cut: a field whose fate was taken from the response",
    StopFirst = "stop: before the first poll",
    StopBetween = "stop: between two polls",
    StopInside = "stop: while the request worked",
    StopWriting = "stop: while the response was written",
    StopElsewhere = "stop: from another thread",
    StopDone = "stop: nothing of the response was missing",
    ObjectsOne = "objects: a single one refused",
    ObjectsExtend = "objects: refused by ItemList::extend",
    ObjectsItem = "objects: refused in a list built item by item",
    ObjectsFile = "objects: refused by Frame::file",
    ObjectsLoaded = "objects: refused to a loader",
    ObjectsLater = "objects: a single one refused after another refusal",
    OnceDropped = "objects: a future given to Scope::once after a refusal",
    ObjectsUnshown = "objects: one refused, and nothing of the response was missing",
    BytesWriter = "bytes: too many where an object starts",
    BytesStored = "bytes: too many stored values",
    BytesRoot = "bytes: too many after a root field of a serial operation",
    BytesEnd = "bytes: too many at the end",
    Unlisted = "errors: some were not listed",
    // Points.
    PlanCosts = "points: a plan with costs",
    PointsSpent = "points: some were spent, and `spent` is exact",
    PointsStart = "points: refused to an effect that needs nothing",
    PointsDeferred = "points: refused to an effect that needs other fields",
    PointsLoader = "points: refused to the call of a loader",
    PointsKernel = "points: refused to a kernel by Scope::charge",
    PointsTask = "points: refused to a task by Scope::charge",
    PointsBatcher = "points: refused to a batcher that returns false",
    PointsBatcherTrue = "points: refused to a batcher that returns true",
    PointsAfterCut = "points: refused for a request that another limit cut short",
    PointsInFlight = "points: refused while futures were in flight",
    PointsSerial = "points: refused after an earlier root field spent some",
    PointsRoot = "points: refused to the effect of a root field of a serial operation",
    PointsExact = "points: just enough",
    PointsUnshown = "points: some refused, and nothing of the response was missing",
    PointsUnsure = "points: some may have been refused before the request ended otherwise",
    PointsSchedule = "points: as many spent by a serial operation",
    // How fields report.
    WayPure = "way: pure",
    WaySync = "way: an effect that reports at once",
    WayOnce = "way: one future per frame",
    Unused = "way: a pure kernel that does not use its yield",
    StartedAnyway = "run: an effect started without all that it needs",
    WayEach = "way: one future per row",
    WayPerRow = "way: a future per row in tasks of their own",
    WayTask = "way: a task written by hand",
    WayChain = "way: a future started by a callback",
    WayBatch = "way: a batcher",
    WayLateBatch = "way: a batcher that each row asks when its future is ready",
    TypedPure = "typed: fn(&P) -> T",
    TypedEach = "typed: async fn(&P) -> T",
    TypedBatch = "typed: async fn(Vec<&P>) -> Vec<T>",
    TypedTried = "typed: async fn(Vec<&P>) -> Result<Vec<T>, E>",
    TypedBatchError = "typed: one error for a frame",
    TypedLoad = "typed: fn(&P) -> Load<L>",
    TypedGet = "typed: async fn(&P) that awaits a load",
    TypedTriedItems = "typed: a list with items that failed",
    TypedRows = "typed: a list of lists of objects",
    LoadsOne = "Lookup::one",
    LoadsNone = "Lookup::none",
    LoadsFail = "Lookup::fail",
    LoadsGet = "Lookup::get",
    LoadsOf = "Lookup::of",
    LoadedFound = "Loaded::Found",
    LoadedMissing = "Loaded::Missing",
    LoadedFailed = "Loaded::Failed",
    LoaderShared = "loader: a call of a shared one",
    LoaderUnshared = "loader: a call of one that is not shared",
    LoaderJoined = "loader: a call for several fields",
    LoaderKnown = "loader: a key asked for that was sent before",
    LoaderFirstOther = "loader: a key that was a row at the loader's first position became one at another",
    LoaderOtherFirst = "loader: a key that was a row at another position became one at the loader's first",
    LoaderOneFrame = "loader: a key became rows at two positions for fields of one frame",
    LoaderTwoFrames = "loader: a key became rows at two positions for fields of different frames",
    LoaderOthers = "loader: a key became rows at two positions besides the loader's first",
    LoaderMiscounts = "loader: a call with a wrong number of results",
    BatchMiscounts = "typed: a batch with a wrong number of results",
    BuilderPosition = "OperationBuilder::position",
    BuilderPositionOf = "OperationBuilder::position_of",
    BuilderField = "OperationBuilder::field",
    BuilderProvided = "OperationBuilder::provided",
    BuilderAlso = "OperationBuilder::also",
    BuilderNeeds = "OperationBuilder::needs",
    BuilderBuild = "OperationBuilder::build",
    OperationExecute = "Operation::execute",
    OperationExecuteSerial = "Operation::execute_serial",
    OperationCheck = "Operation::check",
    OperationPlan = "Operation::plan",
    OperationKernels = "Operation::kernels",
    Whole = "way: a whole subtree as JSON text",
    WholeErrors = "way: a whole subtree with errors inside",
    Serial = "run: a serial operation",
    Blunder = "run: a mistake that panics",
    LackedVariables = "run: a request refused for the variables it lacks",
    MistypedRecipe = "run: a plan refused for a recipe of another type",
    FailedForNeed = "need: a row that the engine failed",
    Wasted = "way: something yielded for a field that is not wanted",
    LeavesByItem = "way: a list of leaves given item by item",
    Deaf = "way: a list whose kernel does not look at what its items return",
    StoredRows = "list: stored, and nothing but new rows",
    StoredEmpty = "list: stored, and empty",
    SwitchFirst = "list: stored, and its first item is no new row",
    SwitchMiddle = "list: stored, new rows and then something else",
    SwitchBetween = "list: stored, new rows, something else, and new rows again",
    SwitchLast = "list: stored, and only its last item is no new row",
    NeedNull = "need: null",
    NeedFailed = "need: failed",
    NeedValue = "need: a value",
    NeedObject = "need: an object or a list of objects",
    Release = "batcher: something was released",
    ReleaseMany = "batcher: rows of several fields released together",
    IdleRelease = "batcher: nothing to release",
    Meddle = "batcher: an event happens while nothing is released",
    BatcherWaiting = "Batcher::waiting",
    BatcherRelease = "Batcher::release",
    // The public interface.
    YieldLeaf = "Yield::leaf",
    YieldNull = "Yield::null",
    YieldFail = "Yield::fail",
    YieldOne = "Yield::one",
    YieldList = "Yield::list",
    YieldRaw = "Yield::raw",
    YieldKeep = "Yield::keep",
    ItemObject = "ItemList::item: an object",
    ItemKept = "ItemList::item: an object that is kept",
    ItemNull = "ItemList::item: a null",
    ItemFail = "ItemList::item: a failure",
    ItemLeaf = "ItemList::item: a leaf",
    ItemList = "ItemList::item: a list",
    ItemText = "ItemList::item: text",
    ItemTextErrors = "ItemList::item: text with errors inside",
    UnusedFirst = "ItemList::item: not given, before the first item",
    UnusedMiddle = "ItemList::item: not given, between two items",
    UnusedLast = "ItemList::item: not given, after the last item",
    ExtendNone = "ItemList::extend by nothing",
    ExtendOne = "ItemList::extend by one object",
    ExtendMany = "ItemList::extend by several objects",
    ExtendUnnamed = "ItemList::extend by an object that does not say its type",
    ObjectFromRef = "Object::from a reference",
    ObjectFromRow = "Object::from a Row",
    ObjectFromId = "Object::from a RowId",
    ObjectOf = "Object::of",
    RawFrom = "Raw::from text",
    RawNew = "Raw::new",
    RawTrusted = "Raw::trusted",
    RawError = "Raw::error",
    FrameLen = "Frame::len",
    FrameRow = "Frame::row",
    FrameAt = "Frame::at",
    FrameCx = "Frame::cx",
    FrameWanted = "Frame::wanted",
    FrameNeed = "Frame::need",
    FrameProvided = "Frame::provided",
    FrameFile = "Frame::file",
    FrameChild = "Frame::child",
    FrameTarget = "Frame::target",
    FrameScope = "Frame::scope",
    FrameOnce = "Frame::once",
    FrameEach = "Frame::each",
    SinkJson = "Sink::json",
    SinkJsonTrusted = "Sink::json_trusted",
    SinkLeaf = "Sink::leaf",
    SinkList = "Sink::list",
    SinkNull = "Sink::null",
    KeptYield = "a value kept by Yield::fail",
    KeptStored = "a value kept by Yield::fail in a frame",
    KeptItem = "a value kept by a failed item",
    KeptSink = "a value kept by Sink::error",
    KeptRaw = "a value kept by Raw::error",
    KeptTyped = "a value kept by a typed resolver",
    KeptTypedItem = "a value kept by an item of a typed list",
    KeptTypedBatch = "a value kept by a typed batch",
    KeptLoad = "a value kept by Loaded::Failed",
    KeptLookup = "a value kept by Lookup::fail",
    FailureKind = "Failure::kind: not Failed",
    RawKind = "Failure::kind: not Failed, with raw text",
    KeptWasted = "a value kept for a field that is not wanted",
    KeptAgain = "a failure cloned",
    SinkError = "Sink::error",
    SinkTy = "Sink::ty",
    SinkStr = "Sink::str",
    SinkInt = "Sink::int",
    SinkFloat = "Sink::float",
    SinkBool = "Sink::bool",
    ScopeFrame = "Scope::frame",
    ScopeSpawn = "Scope::spawn",
    ScopeOnce = "Scope::once",
    ScopeKeep = "Scope::keep",
    ScopeKeepWithId = "Scope::keep_with_id",
    ScopeKept = "Scope::kept",
    ScopeContext = "Scope::context",
    ScopeBatcher = "Scope::batcher",
    ScopeCharge = "Scope::charge",
    LoaderCost = "Loader::COST",
    CxArgs = "FieldCx::args",
    CxArtifact = "FieldCx::artifact",
    CxContext = "FieldCx::context",
    CxTy = "FieldCx::ty",
    CxHolds = "FieldCx::holds",
    CxKey = "FieldCx::key",
    CxKept = "FieldCx::kept",
    CxBatcher = "FieldCx::batcher",
    PlanPosition = "PlanBuilder::position",
    PlanField = "PlanBuilder::field",
    PlanAlso = "PlanBuilder::also",
    PlanBuild = "PlanBuilder::build",
    PlanProvided = "PlanBuilder::provided",
    PlanNeeds = "PlanBuilder::needs",
    RefChild = "FieldRef::child",
    RefHidden = "FieldRef::hidden",
    RefWhen = "FieldRef::when",
    RefArgs = "FieldRef::args",
    RefArgsFrom = "FieldRef::args_from",
    RefArtifact = "FieldRef::artifact",
    RefId = "FieldRef::id",
    RefCost = "FieldRef::cost",
}

const POINTS: usize = NAMES.len();

/// Counts of one thread, or of several added together.
#[derive(Clone)]
pub struct Cover {
    /// How often each point was hit.
    pub hits: [u64; POINTS],
    /// How many cases hit it.
    pub cases: [u64; POINTS],
    /// The last case that hit it, so that a case is counted once.
    last: [u64; POINTS],
    case: u64,
}

impl Default for Cover {
    fn default() -> Self {
        Cover { hits: [0; POINTS], cases: [0; POINTS], last: [0; POINTS], case: 0 }
    }
}

impl Cover {
    pub fn add(&mut self, other: &Cover) {
        for at in 0..POINTS {
            self.hits[at] += other.hits[at];
            self.cases[at] += other.cases[at];
        }
    }

    /// Whether `point` was hit.
    pub fn has(&self, point: Point) -> bool {
        self.hits[point as usize] > 0
    }
}

thread_local! {
    static COVER: RefCell<Cover> = RefCell::default();
}

/// Starts another case.
pub fn next_case() {
    COVER.with_borrow_mut(|cover| cover.case += 1);
}

pub fn hit(point: Point) {
    COVER.with_borrow_mut(|cover| {
        let at = point as usize;
        cover.hits[at] += 1;
        if cover.last[at] != cover.case {
            cover.last[at] = cover.case;
            cover.cases[at] += 1;
        }
    });
}

/// What this thread counted so far.
pub fn counted() -> Cover {
    COVER.with_borrow(Cover::clone)
}
