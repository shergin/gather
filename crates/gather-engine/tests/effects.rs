//! Effects: how they report, when frames open, and how many there are.

mod common;

use std::sync::Arc;
use std::task::Poll;

use common::*;
use gather_engine::*;

struct Item {
    id: i64,
    gate: Arc<Gate>,
    log: Log,
}

struct Root {
    items: Vec<Item>,
    gate: Arc<Gate>,
    log: Log,
}

fn root(ids: impl IntoIterator<Item = i64>) -> Root {
    let (gate, log) = (Gate::new(), Log::default());
    let items = ids.into_iter().map(|id| Item { id, gate: gate.clone(), log: log.clone() }).collect();
    Root { items, gate, log }
}

impl Item {
    fn child(&self, id: i64) -> Item {
        Item { id, gate: self.gate.clone(), log: self.log.clone() }
    }
}

/// `{ items { <fields> } }`, `items` pure.
fn items_plan(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos, Pos) {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.items[..])).child(item);
    fields(&mut schema, item);
    (schema.finish(), query, item)
}

/// `id`, as an effect that logs every row it runs for.
fn logged_id() -> impl EffectKernel {
    effect_leaf(|item: &Item, s| {
        item.log.push(item.id);
        s.int(item.id)
    })
}

/// `id` after the gate of the row opens.
fn slow_id() -> impl EffectKernel {
    effect(|frame, _| {
        frame.each(
            |row| {
                let item: &Item = row.get();
                async move {
                    item.gate.wait(item.id).await;
                    item.id
                }
            },
            |frame, row, id| drop(frame.at(row).leaf(|s| s.int(id))),
        );
    })
    .on::<Item>()
}

// ---- Leaves -----------------------------------------------------------------------------

#[test]
fn one_future_for_a_frame_that_is_ready_at_once() {
    let (ready, query, item) = items_plan(|schema, item| {
        let n = effect(|frame, _| {
            let len = frame.len();
            frame.once(async move { len as i64 }, |frame, n| (0..frame.len()).for_each(|row| drop(frame.at(row).leaf(|s| s.int(n + row as i64)))));
        });
        schema.effect(item, "n", Ty::INT, n);
    });
    let (root, frames) = (root([5, 6]), Frames::default());
    let Poll::Ready(response) = Stepped::new(ready.execute(query, &root, Request::default().observer(&frames))).poll() else {
        panic!("nothing has to wait");
    };
    check(&response, r#"{"items":[{"n":2},{"n":3}]}"#, &[]);
    assert_eq!((frames.at(query), frames.at(item)), (vec![1], vec![2]));
}

#[test]
fn one_future_for_a_frame_that_waits_and_is_woken() {
    let (ready, query, _) = items_plan(|schema, item| {
        let n = effect(|frame, _| {
            let items: Vec<&Item> = (0..frame.len()).map(|row| frame.row(row).get()).collect();
            frame.once(
                async move {
                    items[0].gate.wait(1).await;
                    items.iter().map(|item| item.id).sum::<i64>()
                },
                |frame, sum| (0..frame.len()).for_each(|row| drop(frame.at(row).leaf(|s| s.int(sum)))),
            );
        });
        schema.effect(item, "n", Ty::INT, n);
    });
    let root = root([5, 6]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
    request.expect_parked();
    assert!(!request.is_woken());
    root.gate.open(1);
    check(&request.expect_done(), r#"{"items":[{"n":11},{"n":11}]}"#, &[]);
}

#[test]
fn rows_that_finish_at_different_times_are_written_in_order() {
    let (ready, query, _) = items_plan(|schema, item| {
        schema.effect(item, "id", Ty::INT, slow_id());
    });
    for order in [[1, 2, 3], [3, 2, 1], [2, 3, 1]] {
        let root = root([1, 2, 3]);
        let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
        for name in order {
            request.expect_parked();
            root.gate.open(name);
        }
        check(&request.expect_done(), r#"{"items":[{"id":1},{"id":2},{"id":3}]}"#, &[]);
    }
}

#[test]
fn rows_that_are_ready_at_once_mix_with_rows_that_wait() {
    let (ready, query, _) = items_plan(|schema, item| {
        schema.effect(item, "id", Ty::INT, slow_id());
    });
    let root = root([1, 2, 3, 4]);
    root.gate.open(1);
    root.gate.open(3);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
    request.expect_parked();
    root.gate.open(4);
    request.expect_parked();
    root.gate.open(2);
    check(&request.expect_done(), r#"{"items":[{"id":1},{"id":2},{"id":3},{"id":4}]}"#, &[]);
}

#[test]
fn a_row_that_fails_does_not_touch_the_others() {
    let (ready, query, _) = items_plan(|schema, item| {
        let v = effect(|frame, _| {
            frame.each(
                |row| {
                    let id = row.get::<Item>().id;
                    async move {
                        yield_times(2).await;
                        if id == 2 { Err("boom") } else { Ok(id) }
                    }
                },
                |frame, row, result| match result {
                    Ok(id) => drop(frame.at(row).leaf(|s| s.int(id))),
                    Err(error) => drop(frame.at(row).fail(error)),
                },
            );
        });
        schema.effect(item, "v", Ty::INT, v);
    });
    check(&ready.run(query, &root([1, 2, 3])), r#"{"items":[{"v":1},{"v":null},{"v":3}]}"#, &[r#"boom @ ["items",1,"v"]"#]);
}

/// A future woken only through its own waker is polled again, and nothing else is.
#[test]
fn a_poll_without_a_wake_up_polls_no_row() {
    let polls = Log::default();
    let count = polls.clone();
    let (ready, query, _) = items_plan(|schema, item| {
        let v = effect(move |frame, _| {
            let polls = count.clone();
            frame.each(
                move |row| {
                    let (item, polls) = (row.get::<Item>(), polls.clone());
                    async move {
                        let mut wait = std::pin::pin!(item.gate.wait(item.id));
                        std::future::poll_fn(|cx| {
                            polls.push(item.id);
                            wait.as_mut().poll(cx)
                        })
                        .await
                    }
                },
                |frame, row, ()| drop(frame.at(row).leaf(|s| s.bool(true))),
            );
        });
        schema.effect(item, "v", Ty::BOOLEAN, v);
    });
    let root = root([1, 2]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default()));
    assert!(request.poll().is_pending());
    assert_eq!(polls.get(), [1, 2, 1, 2], "once with a waker that wakes nobody, once with its own");
    assert!(request.poll().is_pending());
    assert_eq!(polls.get().len(), 4);
    root.gate.open(2);
    request.expect_parked();
    assert_eq!(polls.get()[4..], [2]);
    root.gate.open(1);
    check(&request.expect_done(), r#"{"items":[{"v":true},{"v":true}]}"#, &[]);
}

// ---- Objects ----------------------------------------------------------------------------

/// `child` is made by an effect that keeps it, `grandchildren` by an effect on it, and `id` by
/// an effect on those: one frame per position, whatever the number of rows.
#[test]
fn nested_effects_open_one_frame_per_position() {
    for yields in [0, 3] {
        let mut below = None;
        let (ready, query, item) = items_plan(|schema, item| {
            let (child, grandchild) = (schema.position::<Item>(), schema.position::<Item>());
            below = Some((child, grandchild));
            let one = effect(move |frame, _| {
                frame.each(
                    move |row| {
                        let item: &Item = row.get();
                        async move {
                            yield_times(yields).await;
                            item.child(item.id * 10)
                        }
                    },
                    |frame, row, child| {
                        let child = frame.scope().keep(child);
                        let _ = frame.at(row).one(child);
                    },
                );
            });
            schema.effect(item, "child", Ty::OBJECT, one.on::<Item>().yields::<Item>()).child(child);
            let many = effect(|frame, _| {
                for row in 0..frame.len() {
                    let item = frame.row(row).get::<Item>();
                    // The second row has no children.
                    let count = if item.id == 20 { 0 } else { 2 };
                    let children = frame.scope().keep((0..count).map(|n| item.child(item.id + n)).collect::<Vec<_>>());
                    let _ = all(frame.at(row), children);
                }
            });
            schema.effect(child, "list", Ty::OBJECT.list(), many.on::<Item>().yields::<Item>()).child(grandchild);
            schema.effect(grandchild, "id", Ty::INT, logged_id());
        });
        let (child, grandchild) = below.unwrap();
        let root = root([1, 2, 3]);
        let (response, frames) = ready.run_observed(query, &root);
        let expected = concat!(
            r#"{"items":[{"child":{"list":[{"id":10},{"id":11}]}},{"child":{"list":[]}},"#,
            r#"{"child":{"list":[{"id":30},{"id":31}]}}]}"#
        );
        check(&response, expected, &[]);
        assert_eq!(root.log.get(), [10, 11, 30, 31]);
        assert_eq!([query, item, child, grandchild].map(|pos| frames.at(pos)), [vec![1], vec![3], vec![3], vec![4]]);
    }
}

#[test]
fn a_slow_row_does_not_delay_the_children_of_a_fast_row() {
    let mut child = None;
    let (ready, query, _) = items_plan(|schema, item| {
        let pos = *child.insert(schema.position::<Item>());
        let one = effect(|frame, _| {
            frame.each(
                |row| {
                    let item: &Item = row.get();
                    async move {
                        item.gate.wait(item.id).await;
                        item.child(item.id * 10)
                    }
                },
                |frame, row, child| {
                    let child = frame.scope().keep(child);
                    let _ = frame.at(row).one(child);
                },
            );
        });
        schema.effect(item, "child", Ty::OBJECT, one).child(pos);
        schema.effect(pos, "id", Ty::INT, logged_id());
    });
    let (root, frames) = (root([1, 2, 3]), Frames::default());
    root.gate.open(2);
    let mut request = Stepped::new(ready.execute(query, &root, Request::default().observer(&frames)));
    request.expect_parked();
    assert_eq!(root.log.get(), [20], "the effect on the fast row's child has run");
    root.gate.open(1);
    root.gate.open(3);
    check(&request.expect_done(), r#"{"items":[{"child":{"id":10}},{"child":{"id":20}},{"child":{"id":30}}]}"#, &[]);
    assert_eq!(root.log.get(), [20, 10, 30]);
    assert_eq!(frames.at(child.unwrap()), [1, 2]);
}

/// Row numbers continue from frame to frame, and each list is written where its parent is.
#[test]
fn lists_that_arrive_in_waves_are_written_where_they_belong() {
    let mut child = None;
    let (ready, query, _) = items_plan(|schema, item| {
        let pos = *child.insert(schema.position::<Item>());
        let many = effect(|frame, _| {
            frame.each(
                |row| {
                    let item: &Item = row.get();
                    async move {
                        item.gate.wait(item.id).await;
                        (0..item.id).map(|n| item.child(item.id * 10 + n)).collect::<Vec<_>>()
                    }
                },
                |frame, row, children| {
                    let children = frame.scope().keep(children);
                    let _ = all(frame.at(row), children);
                },
            );
        });
        schema.effect(item, "list", Ty::OBJECT.list(), many).child(pos);
        schema.effect(pos, "id", Ty::INT, logged_id());
    });
    let (root, frames) = (root([0, 1, 2]), Frames::default());
    let mut request = Stepped::new(ready.execute(query, &root, Request::default().observer(&frames)));
    request.expect_parked();
    root.gate.open(2);
    request.expect_parked();
    // No children, so no frame.
    root.gate.open(0);
    request.expect_parked();
    root.gate.open(1);
    check(&request.expect_done(), r#"{"items":[{"list":[]},{"list":[{"id":10}]},{"list":[{"id":20},{"id":21}]}]}"#, &[]);
    assert_eq!(frames.at(child.unwrap()), [2, 1]);
}

// ---- Pure fields above effects ----------------------------------------------------------

#[test]
fn a_pure_list_above_an_effect_is_gathered_into_one_frame() {
    let (ready, query, item) = items_plan(|schema, item| {
        schema.pure(item, "plain", Ty::INT, leaf(|item: &Item, s| s.int(-item.id)));
        schema.effect(item, "id", Ty::INT, logged_id());
    });
    let root = root([1, 2, 3]);
    let (response, frames) = ready.run_observed(query, &root);
    check(&response, r#"{"items":[{"plain":-1,"id":1},{"plain":-2,"id":2},{"plain":-3,"id":3}]}"#, &[]);
    assert_eq!(frames.at(item), [3]);
}

/// One kernel, two plans: it writes in place where nothing below it is stored.
#[test]
fn the_same_pure_kernel_writes_in_place_when_nothing_below_is_stored() {
    let mut kernels = Kernels::new();
    let items = kernels.pure(list(|r: &Root| &r.items[..]));
    let pure_id = kernels.pure(leaf(|item: &Item, s| s.int(item.id)));
    let effect_id = kernels.effect(logged_id());
    for (id, gathered) in [(pure_id, false), (effect_id, true)] {
        let mut plan = PlanBuilder::new();
        let query = plan.position(ObjectId(0), RowType::of::<Root>());
        let item = plan.position(ObjectId(1), RowType::of::<Item>());
        plan.field(&kernels, query, "items", Ty::OBJECT.list(), items).child(item);
        plan.field(&kernels, item, "id", Ty::INT, id);
        let (plan, frames, root) = (plan.finish(), Frames::default(), root([1, 2]));
        let response = block_on(execute(&kernels, &plan, query, &root, Request::default().observer(&frames)));
        check(&response, r#"{"items":[{"id":1},{"id":2}]}"#, &[]);
        assert_eq!(frames.at(item), if gathered { vec![2] } else { vec![] });
    }
}

/// Objects a pure kernel returns by value are kept when they are gathered.
#[test]
fn objects_returned_by_value_are_kept_when_gathered() {
    let (ready, query, _) = items_plan(|schema, item| {
        let child = schema.position::<Item>();
        schema.pure(item, "one", Ty::OBJECT, pure_fn(|item: &Item, _, out| owned(out, item.child(item.id + 1)))).child(child);
        let many = pure_fn(|item: &Item, _, out| all_owned(out, (0..item.id).map(|n| item.child(n)).collect()));
        schema.pure(item, "many", Ty::OBJECT.list(), many).child(child);
        schema.effect(child, "id", Ty::INT, logged_id());
    });
    let expected = r#"{"items":[{"one":{"id":1},"many":[]},{"one":{"id":3},"many":[{"id":0},{"id":1}]}]}"#;
    check(&ready.run(query, &root([0, 2])), expected, &[]);
}

#[test]
fn an_effect_can_report_through_a_yield() {
    let (ready, query, _) = items_plan(|schema, item| {
        let v = effect(|frame, _| {
            for row in 0..frame.len() {
                let id = frame.row(row).get::<Item>().id;
                let _ = frame.at(row).leaf(|s| s.int(id));
            }
        });
        schema.effect(item, "v", Ty::INT, v);
    });
    check(&ready.run(query, &root([4])), r#"{"items":[{"v":4}]}"#, &[]);
}

// ---- Tasks ------------------------------------------------------------------------------

/// A task written by hand, which finds its frame again through a `Target`.
#[test]
fn a_task_written_by_hand_reports_through_its_target() {
    struct Countdown(usize, Target);
    impl<'s> Task<'s> for Countdown {
        fn poll(&mut self, cx: &mut std::task::Context<'_>, scope: &mut Scope<'_, 's>) -> Poll<()> {
            if self.0 > 0 {
                self.0 -= 1;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let _ = scope.frame(self.1).at(0).leaf(|s| s.str("done"));
            Poll::Ready(())
        }
    }
    let (ready, query, _) = items_plan(|schema, item| {
        let v = effect(|frame, _| {
            let target = frame.target();
            frame.scope().spawn(Box::new(Countdown(3, target)));
        });
        schema.effect(item, "v", Ty::STRING, v);
    });
    check(&ready.run(query, &root([1])), r#"{"items":[{"v":"done"}]}"#, &[]);
}

/// The callback of a future may start another one.
#[test]
fn a_callback_may_start_another_future() {
    let (ready, query, _) = items_plan(|schema, item| {
        let v = effect(|frame, _| {
            frame.once(yield_times(2), |frame, ()| {
                frame.once(
                    async {
                        yield_times(2).await;
                        9
                    },
                    |frame, v| drop(frame.at(0).leaf(|s| s.int(v))),
                );
            });
        });
        schema.effect(item, "v", Ty::INT, v);
    });
    check(&ready.run(query, &root([1])), r#"{"items":[{"v":9}]}"#, &[]);
}

#[test]
fn a_kept_value_is_found_again_by_number() {
    let (ready, query, _) = items_plan(|schema, item| {
        let v = effect(|frame, cx| {
            let (id, kept) = frame.scope().keep_with_id(41i64);
            assert_eq!((*kept, *cx.kept::<i64>(id)), (41, 41));
            let kept = *frame.scope().kept::<i64>(id);
            let _ = frame.at(0).leaf(|s| s.int(kept + 1));
        });
        schema.effect(item, "v", Ty::INT, v);
    });
    check(&ready.run(query, &root([1])), r#"{"items":[{"v":42}]}"#, &[]);
}
