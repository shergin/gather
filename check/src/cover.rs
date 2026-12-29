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
    Unplanned = "model: an object of a type its field was not planned for",
    Text = "model: a field whose values are JSON text",
    DeepText = "model: text nested about as deep as may be",
    BadText = "model: text that is blank or not JSON",
    HalfPair = "model: text with half of a surrogate pair",
    TextErrors = "model: text that may come with errors inside",
    Mistake = "model: a mistake of a kernel",
    // What came of them.
    Violated = "result: a null that a violation left",
    DataNull = "result: data is null",
    SeveralErrors = "result: two errors or more",
    // Renderings.
    PurePlan = "run: a plan in which nothing is stored",
    Gathered = "run: a pure field gathered above an effect",
    EffectBelowEffect = "run: an effect below an effect",
    SeveralRenderings = "run: several renderings compared",
    Waits = "run: a request that waited for an event",
    SeveralFrames = "run: several frames at one position",
    SpuriousPoll = "run: a request polled without a wake-up",
    NewWaker = "run: a request polled with a new waker",
    TwiceWoken = "run: a waker called twice",
    LateWake = "run: a waker called after its future ended",
    CrossWake = "run: a future that wakes another",
    Moved = "run: a request polled on another thread than before",
    Cancelled = "run: a request dropped before it was ready",
    ZeroSign = "note: the sign of a zero was lost",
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
    LoadsOne = "Loads::one",
    LoadsNone = "Loads::none",
    LoadsFail = "Loads::fail",
    LoadsGet = "Loads::get",
    LoadsOf = "Loads::of",
    LoadedFound = "Loaded::Found",
    LoadedMissing = "Loaded::Missing",
    LoadedFailed = "Loaded::Failed",
    LoaderShared = "loader: a call of a shared one",
    LoaderUnshared = "loader: a call of one that is not shared",
    LoaderJoined = "loader: a call for several fields",
    LoaderKnown = "loader: a key asked for that was sent before",
    LoaderMiscounts = "loader: a call with too few results",
    BuilderPosition = "Builder::position",
    BuilderPositionOf = "Builder::position_of",
    BuilderField = "Builder::field",
    BuilderProvided = "Builder::provided",
    BuilderAlso = "Builder::also",
    BuilderNeeds = "Builder::needs",
    BuilderFinish = "Builder::finish",
    PreparedExecute = "Prepared::execute",
    PreparedExecuteSerial = "Prepared::execute_serial",
    PreparedCheck = "Prepared::check",
    PreparedPlan = "Prepared::plan",
    PreparedKernels = "Prepared::kernels",
    Whole = "way: a whole subtree as JSON text",
    WholeErrors = "way: a whole subtree with errors inside",
    Serial = "run: a serial operation",
    Blunder = "run: a mistake that panics",
    NeedNull = "need: null",
    NeedFailed = "need: failed",
    NeedValue = "need: a value",
    NeedObject = "need: an object or a list of objects",
    Release = "batcher: something was released",
    ReleaseMany = "batcher: rows of several fields released together",
    IdleRelease = "batcher: nothing to release",
    Meddle = "batcher: an event happens while nothing is released",
    BatcherRelease = "Batcher::release",
    // The public interface.
    YieldLeaf = "Yield::leaf",
    YieldNull = "Yield::null",
    YieldFail = "Yield::fail",
    YieldOne = "Yield::one",
    YieldMany = "Yield::many",
    YieldEach = "Yield::each",
    YieldOwn = "Yield::own",
    YieldOwnMany = "Yield::own_many",
    YieldOneOf = "Yield::one_of",
    YieldOwnOf = "Yield::own_of",
    YieldManyOf = "Yield::many_of",
    YieldOwnManyOf = "Yield::own_many_of",
    YieldRaw = "Yield::raw",
    YieldRawTrusted = "Yield::raw_trusted",
    FrameLeaf = "Frame::leaf",
    FrameNull = "Frame::null",
    FrameFail = "Frame::fail",
    FrameOne = "Frame::one",
    FrameMany = "Frame::many",
    FrameItems = "Frame::items",
    FrameYieldAt = "Frame::yield_at",
    FrameOnce = "Frame::once",
    FrameEach = "Frame::each",
    FrameSpawn = "Frame::spawn",
    FrameKeep = "Frame::keep",
    FrameTarget = "Frame::target",
    FrameScope = "Frame::scope",
    FrameLen = "Frame::len",
    FrameIsEmpty = "Frame::is_empty",
    FrameRow = "Frame::row",
    FrameGet = "Frame::get",
    FrameTy = "Frame::ty",
    FrameChild = "Frame::child",
    FrameChildOf = "Frame::child_of",
    FrameWanted = "Frame::wanted",
    FrameKey = "Frame::key",
    FrameCx = "Frame::cx",
    FrameReborrow = "Frame::reborrow",
    FrameProvided = "Frame::provided",
    FrameProvidedLen = "Frame::provided_len",
    FrameNeed = "Frame::need",
    FrameFailForNeed = "Frame::fail_for_need",
    FrameOneOf = "Frame::one_of",
    FrameFile = "Frame::file",
    FrameFileAt = "Frame::file_at",
    FrameFileOf = "Frame::file_of",
    FrameRefer = "Frame::refer",
    FrameRaw = "Frame::raw",
    FrameRawTrusted = "Frame::raw_trusted",
    FrameRawWithErrors = "Frame::raw_with_errors",
    ItemsPush = "Items::push",
    ItemsPushNull = "Items::push_null",
    ItemsPushError = "Items::push_error",
    ItemsKeep = "Items::keep",
    ItemsFinish = "Items::finish",
    ItemsPushOf = "Items::push_of",
    ItemsRefer = "Items::refer",
    SinkRaw = "Sink::raw",
    SinkJson = "Sink::json",
    SinkJsonTrusted = "Sink::json_trusted",
    SinkLeaf = "Sink::leaf",
    SinkList = "Sink::list",
    SinkNull = "Sink::null",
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
    PlanFinish = "PlanBuilder::finish",
    PlanProvided = "PlanBuilder::provided",
    PlanNeeds = "PlanBuilder::needs",
    RefChild = "FieldRef::child",
    RefHidden = "FieldRef::hidden",
    RefWhen = "FieldRef::when",
    RefArgs = "FieldRef::args",
    RefArtifact = "FieldRef::artifact",
    RefId = "FieldRef::id",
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
