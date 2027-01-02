//! The resolve phase: the driver that runs effects once per frame and releases what waited
//! for company when nothing else can run.
//!
//! One rule decides when work starts: *do everything that can be done now; then start,
//! together, everything that was waiting for company.* Rows waiting to become a frame, and
//! work waiting in a batcher, are released when the driver has nothing else to run. There
//! are no timers and no levels.
//!
//! What can be done now may be more than the driver sees. On an executor that runs a woken
//! task ahead of the others, a wake that reaches the request is the first of several that
//! are ready, and the rest are delivered only when the request's task has returned. A
//! *patient* request allows for that: when a wake has brought it to the point of starting
//! what waits, while more of it is in flight, it goes back to its executor once, and starts
//! what waits when it is polled again. A wake counts if it was waiting when the poll began:
//! what the request's own work wakes has no company behind it. A request that nothing woke,
//! or with nothing else in flight, starts what waits at once, patient or not.

use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use crate::exec::{Budget, Cut, Request, Stop};
use crate::frame::{Frame, Scope, Target, Yield};
use crate::kernel::{FieldCx, KernelSet};
use crate::observe::{Kept, Observer, Work, WorkKind, part};
use crate::owners::OwnerSet;
use crate::plan::{Field, FieldKind, Plan, Pos, Position};
use crate::row::{AnyRow, Row, RowType};
use crate::rule::ask_of;
use crate::scope::{Env, Shared};
use crate::spare::Spare;
use crate::store::{Store, Value};
use crate::tasks::{Entry, Node, Task, Tasks};

/// A task with the span of the work that it is a part of.
type Spawned<'s> = (Box<dyn Task<'s> + 's>, Kept<'s>);

/// What a scope is while it is resolved, without its tasks: this is what a kernel, a task
/// or a batcher can reach, through a [`Frame`] or a [`Scope`].
pub(crate) struct Core<'s> {
    pub(crate) plan: &'s Plan,
    pub(crate) kernels: &'s KernelSet,
    pub(crate) env: &'s Env<'s>,
    pub(crate) owners: &'s OwnerSet,
    /// The request's true conditions.
    pub(crate) bits: u64,
    pub(crate) store: Store<'s>,
    /// Positions with rows waiting to become a frame, in the order their first row arrived.
    /// A position is listed once at most.
    dirty: Vec<Pos>,
    /// Effects on a frame that have not started, because a field they need is not complete.
    deferred: Vec<Target>,
    /// Tasks that were spawned and that the driver has not taken yet, each with the span of
    /// the work that spawned it.
    pub(crate) spawned: Vec<Spawned<'s>>,
    observer: Option<&'s dyn Observer>,
    /// The span of the work that runs just now, if an observer follows it.
    pub(crate) span: Kept<'s>,
    /// How many rows the store may hold, the root among them.
    limit: usize,
    /// How many points the request may still be charged, and how many it was.
    points: u64,
    pub(crate) spent: u64,
    /// Why the request is cut short, once it is. No effect starts after that, and no batch.
    /// What has started goes on, if it was only the points that were missing.
    pub(crate) cut: Option<Cut>,
    /// Whether the request is over where it is, and not only closed for more work: no object
    /// arrives after that, no list is stored and no task goes on, and the driver ends the
    /// resolve phase when it next looks.
    pub(crate) over: bool,
}

impl Core<'_> {
    /// Whether `count` more objects may arrive. If not, the request is cut short. None may
    /// once it is, whatever room is left: the request is over.
    #[inline]
    pub(crate) fn room(&mut self, count: usize) -> bool {
        let room = !self.over && self.limit.saturating_sub(self.store.len()) >= count;
        if !room && !self.over {
            self.end(Cut::Objects);
        }
        room
    }

    /// Ends the request where it is, for `cut`. That it had run out of points before is no
    /// reason any more for what it lacks.
    fn end(&mut self, cut: Cut) {
        (self.cut, self.over) = (Some(cut), true);
    }

    /// Charges the request `points` for work that is about to start. If it has not that
    /// many left, or is cut short already, nothing is charged, the request is cut short,
    /// and the work must not start, nor any other. What has started goes on.
    pub(crate) fn charge(&mut self, points: u64) -> bool {
        let covered = self.cut.is_none() && points <= self.points;
        if covered {
            self.points -= points;
            self.spent += points;
        } else {
            self.cut.get_or_insert(Cut::Points);
        }
        covered
    }
}

impl<'s> Core<'s> {
    /// Runs a part of the work that `span` is for. What is spawned meanwhile belongs to it.
    #[inline]
    fn part<R>(&mut self, span: &Kept<'s>, run: impl FnOnce(&mut Self) -> R) -> R {
        if span.is_none() {
            return run(self);
        }
        // One piece of work does not run inside another, so there was none before.
        self.span.clone_from(span);
        let result = part(span, || run(self));
        self.span = None;
        result
    }
}

impl<'s> Core<'s> {
    /// `row` arrives at `pos`, to be part of its next frame. Returns its row number. Panics
    /// if the position holds rows of another type.
    #[inline]
    #[track_caller]
    pub(crate) fn arrive(&mut self, pos: Pos, row: Row<'s>) -> u32 {
        self.arrive_at(pos, self.plan.pos(pos), row)
    }

    /// The same, for a caller that has looked the position up.
    #[inline]
    #[track_caller]
    pub(crate) fn arrive_at(&mut self, pos: Pos, position: &Position, row: Row<'s>) -> u32 {
        position.admit_row(row);
        let (number, newly_waiting) = self.store.arrive(pos, position.width, row);
        if newly_waiting {
            self.dirty.push(pos);
        }
        number
    }
}

impl<'s> Core<'s> {
    /// Like [`arrive`](Self::arrive), for objects of one type that arrive together. Returns
    /// the row number of the first; the others follow it.
    #[inline]
    #[track_caller]
    pub(crate) fn arrive_all<C: AnyRow>(&mut self, pos: Pos, objects: &'s [C]) -> u32 {
        let position = self.plan.pos(pos);
        position.admit(RowType::of::<C>());
        let (first, newly_waiting) = self.store.arrive_all(pos, position.width, objects.iter().map(|object| Row::of(object)));
        if newly_waiting {
            self.dirty.push(pos);
        }
        first
    }
}

pub(crate) struct Driver<'s> {
    pub(crate) core: Core<'s>,
    shared: &'s Shared,
    tasks: Tasks<'s>,
    /// Tasks woken, to poll in this turn.
    woken: Vec<u32>,
    /// Tasks that woke themselves during their own poll. They run again on the next poll of
    /// the request, after its task has been back to its executor, and nothing is released
    /// while any is waiting.
    yielded: Vec<u32>,
    /// Whether the request goes back to its executor before it starts what waited, when a
    /// wake brought it there ([`Request::patient`]).
    patient: bool,
    /// What stops the request from outside, and how many bytes of encoded values the
    /// resolve phase may store.
    stop: Option<&'s Stop>,
    bytes: usize,
    /// Whether the request has gone back to its executor to let company arrive, and has not
    /// been at the point of starting what waits since.
    around: bool,
    /// Tasks being taken: `spawned`, swapped out.
    admitting: Vec<Spawned<'s>>,
    /// For a root object that is resolved one field at a time: its position, and the one
    /// field this scope resolves.
    only: Option<(Pos, u16)>,
}

impl Drop for Driver<'_> {
    /// The scope's vectors are kept, emptied, for a scope that starts on this thread.
    fn drop(&mut self) {
        fn empty<T>(vector: &mut Vec<T>) -> Vec<T> {
            vector.clear();
            std::mem::take(vector)
        }
        let mut spare = Spare::default();
        self.core.store.give(&mut spare);
        spare.dirty = empty(&mut self.core.dirty);
        spare.deferred = empty(&mut self.core.deferred);
        spare.woken = empty(&mut self.woken);
        spare.yielded = empty(&mut self.yielded);
        spare.keep();
    }
}

impl<'s> Driver<'s> {
    /// The driver of one scope. `left` is what the scope may use of the request's budget.
    pub(crate) fn new(plan: &'s Plan, kernels: &'s KernelSet, env: &'s Env<'s>, shared: &'s Shared, owners: &'s OwnerSet, request: &Request<'s>, left: Budget) -> Self {
        let bits = env.bits;
        // The vectors of a scope that ended on this thread, if it kept any.
        let mut spare = Spare::take();
        let (store, dirty, deferred, spawned) = (Store::new(plan, &mut spare), spare.dirty, spare.deferred, Vec::new());
        // The root is a row too, and is not counted.
        let limit = left.objects.saturating_add(1);
        let core =
            Core { plan, kernels, env, owners, bits, store, dirty, deferred, spawned, observer: request.observer, span: None, limit, points: left.points, spent: 0, cut: None, over: false };
        let (woken, yielded, admitting) = (spare.woken, spare.yielded, Vec::new());
        let (patient, stop, bytes) = (request.patient, request.stop, left.bytes);
        Driver { core, shared, tasks: Tasks::default(), woken, yielded, patient, stop, bytes, around: false, admitting, only: None }
    }

    /// Makes `root` the one row of position `pos`. Its frame opens on the first poll.
    pub(crate) fn open_root(&mut self, pos: Pos, root: Row<'s>) {
        self.core.arrive(pos, root);
    }

    /// Like [`open_root`](Self::open_root), for a scope that resolves one field of the root
    /// and nothing else of it.
    pub(crate) fn open_root_for(&mut self, pos: Pos, root: Row<'s>, field: u16) {
        self.only = Some((pos, field));
        self.open_root(pos, root);
    }

    /// One poll of the request's resolve phase.
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        // The request's task has been back to its executor since these tasks yielded.
        self.woken.append(&mut self.yielded);
        // Whether a wake brought the request here: one was waiting for a task of its when
        // this poll began. What the request's own work wakes during the poll is not news.
        let (mut news, mut began) = (false, false);
        loop {
            if self.is_over() {
                return Poll::Ready(());
            }
            if let Some(signal) = self.shared.signal_if_any() {
                news |= signal.drain(&mut self.woken) && !began;
            }
            began = true;
            if !self.woken.is_empty() {
                let mut next = 0;
                while let Some(&id) = self.woken.get(next) {
                    next += 1;
                    self.poll_task(id);
                }
                self.woken.clear();
                continue;
            }
            if !self.yielded.is_empty() {
                // A task that woke itself is runnable, so the request is not quiescent. Let
                // the executor run other tasks first, as the task asked.
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            // Quiescent: nothing can run. An effect whose needs are met waits for nothing.
            if self.start_deferred() {
                continue;
            }
            // What waited for company starts now: rows as frames, then whatever the batchers
            // hold. But a wake that brought the request here may have company behind it that
            // the executor has not delivered: a patient request lets it, once.
            let around = std::mem::take(&mut self.around);
            if self.patient && news && !around && self.tasks.live > 0 && self.waits() {
                self.around = true;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            // Something started, or a batcher found the request without the points for what
            // it held and cut it short: either way there is more to look at.
            let closed = self.core.cut.is_some();
            if self.open_frames() || self.release() || self.core.cut.is_some() != closed {
                news = false;
                continue;
            }
            if self.tasks.live == 0 {
                // Nothing is left that could report what a waiting effect needs. It starts as
                // it is, and reads a failure where the needed field was never reported.
                if let Some(target) = self.take_stranded() {
                    self.start(target);
                    continue;
                }
                return Poll::Ready(());
            }
            // A stop that comes from here on wakes the request.
            if self.stop.is_some_and(|stop| stop.listen(cx.waker())) {
                continue;
            }
            match self.shared.signal_if_any() {
                Some(signal) if !signal.park(cx.waker()) => continue,
                _ => return Poll::Pending,
            }
        }
    }

    /// Whether the request is over: it was stopped, an object arrived that it had no room for,
    /// or it has stored more bytes than its response may have. If so, the resolve phase ends
    /// here: what was in flight is dropped, and nothing that waited starts.
    fn is_over(&mut self) -> bool {
        if !self.core.over {
            if self.stop.is_some_and(Stop::is_set) {
                // With nothing in flight, and no object that arrived and was not looked at yet, a
                // request that had run out of points loses nothing by being stopped: what it
                // lacks, it lacks for the points.
                let spent = self.core.cut.filter(|_| self.tasks.live == 0 && self.core.dirty.is_empty());
                self.core.end(spent.unwrap_or(Cut::Stop));
            } else if self.core.store.encoder.out.len() > self.bytes {
                self.core.end(Cut::Bytes);
            } else {
                return false;
            }
        }
        self.tasks = Tasks::default();
        self.woken.clear();
        self.yielded.clear();
        self.core.spawned.clear();
        self.core.deferred.clear();
        self.core.dirty.clear();
        true
    }

    fn poll_task(&mut self, id: u32) {
        // Nothing goes on once the request is over.
        if self.core.over {
            return;
        }
        let Some(entry) = self.tasks.slab.get_mut(id as usize).and_then(Option::as_mut) else {
            // A wake for a task that has finished since.
            return;
        };
        entry.node.begin_poll();
        let Entry { task, waker, span, .. } = entry;
        let poll = self.core.part(span, |core| task.poll(&mut Context::from_waker(waker), &mut Scope { core }));
        let yielded = entry.node.end_poll(poll.is_ready());
        match poll {
            Poll::Ready(()) => {
                self.tasks.slab[id as usize] = None;
                self.tasks.live -= 1;
            }
            Poll::Pending if yielded => self.yielded.push(id),
            Poll::Pending => {}
        }
        self.admit();
    }

    /// Takes the tasks that were spawned. Each gets a waker of its own and is polled with it
    /// at once: whatever it was polled with before, if anything, will wake nobody.
    fn admit(&mut self) {
        while !self.core.spawned.is_empty() {
            std::mem::swap(&mut self.core.spawned, &mut self.admitting);
            for (task, span) in self.admitting.drain(..) {
                // Dropped before the span: what a future holds goes before its work has ended.
                let mut task = task;
                // Spawned before the request was over, and dropped as it is.
                if self.core.over {
                    continue;
                }
                let id = u32::try_from(self.tasks.slab.len()).expect("too many tasks in one scope");
                let node = Node::new(Arc::clone(self.shared.signal()), id);
                let waker = Waker::from(Arc::clone(&node));
                let poll = self.core.part(&span, |core| task.poll(&mut Context::from_waker(&waker), &mut Scope { core }));
                let yielded = node.end_poll(poll.is_ready());
                if poll.is_pending() {
                    self.tasks.slab.push(Some(Entry { task, node, waker, span }));
                    self.tasks.live += 1;
                    if yielded {
                        self.yielded.push(id);
                    }
                }
            }
        }
    }

    /// Opens a frame at every position that has rows waiting, and starts its work. Returns
    /// whether there was any.
    fn open_frames(&mut self) -> bool {
        if self.core.dirty.is_empty() {
            return false;
        }
        // Starting work may bring rows to further positions. They are listed after these,
        // and wait for the next time nothing else can run.
        let (plan, waiting) = (self.core.plan, self.core.dirty.len());
        for at in 0..waiting {
            if self.core.over {
                break;
            }
            let pos = self.core.dirty[at];
            let (first, len) = self.core.store.open(pos);
            if let Some(observer) = self.core.observer {
                observer.frame(pos, len as usize);
            }
            let position = plan.pos(pos);
            for &field in &position.work {
                let planned = &position.fields[usize::from(field)];
                if !planned.start.on(self.core.bits) || self.only.is_some_and(|(root, only)| root == pos && only != field) {
                    continue;
                }
                let target = Target { pos, first, len, field, effect: field };
                if planned.needs.is_empty() {
                    self.start(target);
                } else {
                    self.core.deferred.push(target);
                }
            }
        }
        self.core.dirty.drain(..waiting);
        true
    }

    /// Starts the work of one field on one frame: an effect, or a pure field whose results
    /// are stored.
    fn start(&mut self, target: Target) {
        if self.core.over {
            return;
        }
        let (plan, kernels, env) = (self.core.plan, self.core.kernels, self.core.env);
        let field = &plan.pos(target.pos).fields[usize::from(target.field)];
        // No effect starts once the request is cut short. A pure field is no work of its own,
        // and is computed for what comes of the work that goes on.
        if self.core.cut.is_some() && matches!(field.kind, FieldKind::Effect(_)) {
            return;
        }
        let cx = FieldCx { field, env };
        // A field whose arguments could not be made for this request fails for every row, at
        // everything its effect would have reported. Its kernel is not called, and nothing
        // is paid for it. One call of an effect answers the fields it provides too, so the
        // arguments of each of those that the request wants are its arguments as well.
        let fields = &plan.pos(target.pos).fields;
        let provided = || field.provides.iter().map(|index| &fields[usize::from(*index)]).filter(|provided| provided.run.on(env.bits));
        let failed = cx.failed().or_else(|| provided().find_map(|field| FieldCx { field, env }.failed()));
        if let Some(failure) = failed {
            let mut frame = Frame { core: &mut self.core, target };
            frame.fail_all(failure);
            for index in 0..field.provides.len() {
                frame.provided(index).fail_all(failure);
            }
            self.admit();
            return;
        }
        let target = match field.asks_of.is_empty() {
            true => target,
            false => match self.let_in(target, field) {
                Some(target) => target,
                None => return,
            },
        };
        match field.kind {
            FieldKind::Effect(kernel) => {
                // An effect is paid for before it starts: so much for every parent.
                if field.cost != 0 && !self.core.charge(u64::from(field.cost) * u64::from(target.len)) {
                    return;
                }
                let mut frame = Frame { core: &mut self.core, target };
                if !field.needs.is_empty() {
                    // A row for which a needed field failed fails here, at every field of
                    // the effect, and the kernel leaves it alone.
                    frame.fail_for_needs();
                    for index in 0..field.provides.len() {
                        frame.provided(index).fail_for_needs();
                    }
                }
                let span = self.core.observer.and_then(|observer| observer.work(Work { kind: WorkKind::Effect, name: field.called(), size: target.len as usize }));
                self.core.part(&span, |core| kernels.effect_at(kernel).start(&mut Frame { core, target }, cx));
            }
            FieldKind::Pure(kernel) => {
                let kernel = kernels.pure_at(kernel);
                for index in 0..target.len {
                    if self.core.over {
                        break;
                    }
                    let (row, _) = self.core.store.row(self.core.store.framed(target.first + index));
                    // Whatever goes wrong is stored with the row, and raised when it is written.
                    let _ = kernel.resolve(row, cx, Yield::file(Frame { core: &mut self.core, target }, index as usize));
                    // A kernel that yielded nothing gets the answer it would get from the writer.
                    // Not once the request is over: what it yields then is not taken.
                    let mut frame = Frame { core: &mut self.core, target };
                    if frame.unset(index as usize) && !frame.core.over {
                        frame.no_value(index as usize);
                    }
                }
            }
            FieldKind::Provided => unreachable!("a provided field has no work of its own"),
        }
        self.admit();
    }

    /// Asks the rules of `field` about each object of a frame. One that is told no fails, at
    /// everything that the field's effect would have reported for it. Returns the frame of the
    /// others, for the kernel to be given and for the request to be charged for, or nothing if
    /// there are none.
    #[inline(never)]
    fn let_in(&mut self, target: Target, field: &Field) -> Option<Target> {
        let mut let_in = Vec::with_capacity(target.len as usize);
        for index in 0..target.len {
            let number = self.core.store.framed(target.first + index);
            let (row, _) = self.core.store.row(number);
            let Err(failure) = ask_of(&field.asks_of, row, self.core.env.context) else {
                let_in.push(number);
                continue;
            };
            let mut frame = Frame { core: &mut self.core, target };
            for provided in 0..field.provides.len() {
                let _ = frame.provided(provided).at(index as usize).fail(failure.clone());
            }
            let _ = frame.at(index as usize).fail(failure);
        }
        match let_in.len() as u32 {
            0 => None,
            all if all == target.len => Some(target),
            len => Some(Target { first: self.core.store.part(&let_in), len, ..target }),
        }
    }

    /// Starts every waiting effect whose needed columns are complete. Returns whether any
    /// started.
    fn start_deferred(&mut self) -> bool {
        // None will, once the request is cut short.
        if self.core.cut.is_some() {
            self.core.deferred.clear();
        }
        let mut started = false;
        let mut at = 0;
        while let Some(&target) = self.core.deferred.get(at) {
            let field = &self.core.plan.pos(target.pos).fields[usize::from(target.field)];
            let store = &self.core.store;
            let complete = |col: &usize| (0..target.len).all(|row| store.slot(store.framed(target.first + row), *col).value != Value::Unset);
            if field.need_cols.iter().all(complete) {
                self.core.deferred.swap_remove(at);
                self.start(target);
                started = true;
            } else {
                at += 1;
            }
        }
        started
    }

    /// Takes a waiting effect that no other waiting effect could still help: none of the
    /// fields it needs is reported by an effect that waits on the same frame. Such an effect
    /// goes first, so that the ones behind it read what it reports and not a failure that
    /// is not one. Needs form no circle, so if any effect waits, one of them is taken.
    fn take_stranded(&mut self) -> Option<Target> {
        let core = &self.core;
        let behind_another = |target: &Target| {
            let fields = &core.plan.pos(target.pos).fields;
            let reports = |other: &Target, needed: &u16| other.first == target.first && (other.field == *needed || fields[usize::from(other.field)].provides.contains(needed));
            fields[usize::from(target.field)].needs.iter().any(|needed| core.deferred.iter().any(|other| reports(other, needed)))
        };
        let at = core.deferred.iter().position(|target| !behind_another(target))?;
        Some(self.core.deferred.remove(at))
    }

    /// Whether anything waits for company: rows to become a frame, or work in a batcher.
    fn waits(&self) -> bool {
        !self.core.dirty.is_empty() || self.shared.waiting()
    }

    /// Lets every batcher start what it holds. Returns whether any did. Once the request is
    /// cut short none does, and each is told that what it holds will not start.
    fn release(&mut self) -> bool {
        if self.core.cut.is_some() {
            return self.refuse();
        }
        let mut started = false;
        for batcher in self.shared.batchers() {
            // What one batcher started may have cut the request short: the rest keep what
            // they hold.
            if self.core.cut.is_some() {
                break;
            }
            let span = self.core.observer.and_then(|observer| match batcher.waiting() {
                // Nothing will start.
                0 => None,
                size => observer.work(Work { kind: WorkKind::Batch, name: batcher.name(), size }),
            });
            started |= self.core.part(&span, |core| batcher.release(&mut Scope { core }));
        }
        self.admit();
        started
    }

    /// Tells every batcher that holds something that it will not be started, so that whoever
    /// waits for it in a future goes on without. Returns whether any held something.
    fn refuse(&mut self) -> bool {
        let mut refused = false;
        for batcher in self.shared.batchers().filter(|batcher| batcher.waiting() > 0) {
            refused = true;
            batcher.refuse(&mut Scope { core: &mut self.core });
            // One that holds it still has told nobody. Which of the tasks in flight wait for
            // it is not known, and they would for ever: the request ends where it is.
            self.core.over |= batcher.waiting() > 0;
            // So it does where one that was told has answered with more objects than there is
            // room for. Nobody is left then to tell the others for.
            if self.core.over {
                break;
            }
        }
        self.admit();
        refused
    }
}
