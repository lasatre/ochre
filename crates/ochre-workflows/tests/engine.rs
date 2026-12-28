#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use ochre_workflows::engine::{HookRequest, RunFilter, StartSpec};
use ochre_workflows::{AgentStatus, Engine, FakePlatform};
use serde_json::{Value, json};

struct Harness {
    engine: Engine,
    platform: Arc<FakePlatform>,
    dir: tempfile::TempDir,
}

const T0: i64 = 1_800_000_000_000;

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let platform = Arc::new(FakePlatform::at(T0));
        let engine = Engine::in_memory(dir.path(), platform.clone()).unwrap();
        engine.set_enabled(true);
        Self {
            engine,
            platform,
            dir,
        }
    }

    fn file(&self, name: &str, source: &str) {
        std::fs::write(self.dir.path().join(name), source).unwrap();
        self.engine.reload();
    }

    fn tick(&self) {
        self.engine.tick();
        self.engine.settle();
    }

    fn start(&self, workflow: &str, payload: Value) -> String {
        let id = self
            .engine
            .start(StartSpec {
                workflow: workflow.into(),
                payload,
                ..Default::default()
            })
            .unwrap()
            .run_id;
        self.engine.settle();
        id
    }

    fn status(&self, run: &str) -> String {
        self.engine.settle();
        self.engine.run(run).unwrap().run.status
    }

    fn detail(&self, run: &str) -> String {
        self.engine.run(run).unwrap().run.detail.unwrap_or_default()
    }
}

const COUNTER: &str = r#"
const { workflow, step, sleep, store, title } = T3;
workflow("counter", { version: 1, payload: Schema.Struct({ n: Schema.Number }), returns: Schema.Number },
  Effect.fn(function* (p: { n: number }) {
    yield* title("counter run");
    const count = store.entry("count", Schema.Number);
    yield* step("bump", { returns: Schema.Number }, Effect.gen(function* () {
      const cur = yield* count.get;
      const next = (cur._tag === "Some" ? cur.value : 0) + 1;
      yield* count.set(next);
      return next;
    }));
    yield* sleep("nap", "1 hour");
    return yield* step("again", { returns: Schema.Number }, Effect.succeed(p.n * 2));
  }));
"#;

#[test]
fn replay_does_not_repeat_finished_steps() {
    let h = Harness::new();
    h.file("counter.ts", COUNTER);
    let run = h.start("counter", json!({ "n": 21 }));
    assert_eq!(h.status(&run), "waiting");
    assert_eq!(h.detail(&run), "sleep nap");
    assert_eq!(h.engine.run(&run).unwrap().run.title, "counter run");
    // Not due yet: another tick changes nothing.
    h.platform.advance(30 * 60_000);
    h.tick();
    assert_eq!(h.status(&run), "waiting");
    h.platform.advance(31 * 60_000);
    h.tick();
    assert_eq!(h.status(&run), "completed");
    let view = h.engine.run(&run).unwrap();
    assert_eq!(view.run.result, Some(json!(42)));
    // The step that bumps the counter ran once though the body replayed twice.
    assert_eq!(
        h.engine.store_list("count").unwrap(),
        vec![("count".into(), json!(1))]
    );
}

#[test]
fn failed_step_pauses_and_resumes_after_five_twenty_eighty_minutes() {
    let h = Harness::new();
    h.file(
        "flaky.ts",
        r#"
const { workflow, step } = T3;
workflow("flaky", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const first = yield* step("first", { returns: Schema.Number }, Effect.gen(function* () {
      const e = T3.store.entry("firsts", Schema.Number);
      const cur = yield* e.get;
      const next = (cur._tag === "Some" ? cur.value : 0) + 1;
      yield* e.set(next);
      return next;
    }));
    yield* step("risky", { returns: Schema.Void }, Effect.gen(function* () {
      const e = T3.store.entry("tries", Schema.Number);
      const cur = yield* e.get;
      const n = (cur._tag === "Some" ? cur.value : 0) + 1;
      yield* e.set(n);
      if (n < 4) return yield* Effect.fail(new Error(`boom ${n}`));
    }));
    return first;
  }));
"#,
    );
    let run = h.start("flaky", json!({}));
    assert_eq!(h.status(&run), "paused");
    let view = h.engine.run(&run).unwrap();
    assert!(view.run.error.unwrap().contains("boom 1"));
    // 5 minutes.
    h.platform.advance(4 * 60_000);
    h.tick();
    assert_eq!(h.status(&run), "paused");
    h.platform.advance(60_000);
    h.tick();
    assert_eq!(h.status(&run), "paused"); // failed again (boom 2); next wait is 20 minutes
    let at = h.engine.run(&run).unwrap().run.resume_at.unwrap();
    assert_eq!(
        at - h.platform.now.load(std::sync::atomic::Ordering::SeqCst),
        20 * 60_000
    );
    h.platform.advance(20 * 60_000);
    h.tick();
    let at = h.engine.run(&run).unwrap().run.resume_at.unwrap();
    assert_eq!(
        at - h.platform.now.load(std::sync::atomic::Ordering::SeqCst),
        80 * 60_000
    );
    // The first step did not run again: only the failed step re-runs.
    assert_eq!(h.engine.store_list("firsts").unwrap()[0].1, json!(1));
    assert_eq!(h.engine.store_list("tries").unwrap()[0].1, json!(3));
    // A person resumes it at once.
    h.engine.resume(&run).unwrap();
    assert_eq!(h.status(&run), "completed");
}

#[test]
fn resume_after_rests_at_least_fifteen_seconds() {
    let h = Harness::new();
    h.file(
        "quick.ts",
        r#"
const { workflow, step } = T3;
workflow("quick", { version: 1, payload: Schema.Struct({}), resumeAfter: ["1 second"] },
  Effect.fn(function* () {
    yield* step("bad", { returns: Schema.Void }, Effect.fail(new Error("boom")));
  }));
"#,
    );
    let run = h.start("quick", json!({}));
    assert_eq!(h.status(&run), "paused");
    let at = h.engine.run(&run).unwrap().run.resume_at.unwrap();
    assert_eq!(
        at - h.platform.now.load(std::sync::atomic::Ordering::SeqCst),
        15_000
    );
}

#[test]
fn ask_is_answered_and_none_on_timeout() {
    let h = Harness::new();
    h.file(
        "approve.ts",
        r#"
const { workflow, ask, stop } = T3;
workflow("approve", { version: 1, payload: Schema.Struct({ what: Schema.String }),
    asks: { release: "Release?" } },
  Effect.fn(function* (p: { what: string }) {
    const a = yield* ask("ok", { title: `Ship ${p.what}?`, kind: "release", choices: ["ship", { value: "hold", requireReason: true }], timeout: "1 day" });
    if (Option.isNone(a)) return yield* stop("no answer");
    return a.value.choice;
  }));
"#,
    );
    let run = h.start("approve", json!({ "what": "v2" }));
    assert_eq!(h.status(&run), "waiting");
    let qs = h.engine.questions(None).unwrap();
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].title, "Ship v2?");
    assert_eq!(qs[0].kind_label.as_deref(), Some("Release?"));
    assert!(h.engine.questions(Some("other")).unwrap().is_empty());
    // A choice that needs a reason, sent without one.
    let err = h
        .engine
        .signal_run(&run, "ok", json!({ "choice": "hold" }), "me")
        .unwrap_err();
    assert!(err.contains("needs a reason"), "{err}");
    assert!(
        h.engine
            .signal_run(&run, "ok", json!({ "choice": "nope" }), "me")
            .is_err()
    );
    h.engine
        .signal_run(&run, "ok", json!({ "choice": "ship" }), "me")
        .unwrap();
    assert_eq!(h.status(&run), "completed");
    assert_eq!(h.engine.run(&run).unwrap().run.result, Some(json!("ship")));

    // Unanswered, it times out as None.
    let run2 = h.start("approve", json!({ "what": "v3" }));
    assert_eq!(h.status(&run2), "waiting");
    h.platform.advance(25 * 3_600_000);
    h.tick();
    assert_eq!(h.status(&run2), "stopped");
    assert_eq!(
        h.engine.run(&run2).unwrap().run.end_reason.as_deref(),
        Some("no answer")
    );
}

#[test]
fn agent_returns_typed_data_and_is_corrected() {
    let h = Harness::new();
    h.file(
        "audit.ts",
        r#"
const { workflow, agent } = T3;
workflow("audit", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const r = yield* agent("scan", { project: "/p", brief: "list things",
      returns: Schema.Struct({ items: Schema.Array(Schema.String) }) });
    const again = yield* agent("fix", { thread: r.thread, brief: "fix them" });
    return { items: r.value.items, said: again.value };
  }));
"#,
    );
    let run = h.start("audit", json!({}));
    h.tick();
    assert_eq!(h.status(&run), "waiting");
    assert_eq!(h.detail(&run), "agent scan");
    let started = h.platform.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].brief, "list things");
    assert!(started[0].returns.is_some());
    // Finished without a result: one correction goes to the same thread.
    h.platform.set_status(
        "thread-1",
        AgentStatus::Finished {
            reply: "done".into(),
            output: None,
        },
    );
    h.tick();
    assert_eq!(h.platform.sent.lock().unwrap().len(), 1);
    // A result that does not fit: corrected again.
    h.platform.set_status(
        "thread-1",
        AgentStatus::Finished {
            reply: "done".into(),
            output: Some(json!({ "items": 3 })),
        },
    );
    h.tick();
    h.tick();
    assert_eq!(h.platform.sent.lock().unwrap().len(), 2);
    h.platform.set_status(
        "thread-1",
        AgentStatus::Finished {
            reply: "ok".into(),
            output: Some(json!({ "items": ["a", "b"] })),
        },
    );
    h.tick();
    h.tick();
    // The second step continues the thread.
    let started = h.platform.started.lock().unwrap().clone();
    assert_eq!(started.len(), 2);
    assert_eq!(started[1].thread.as_deref(), Some("thread-1"));
    h.platform.set_status(
        "thread-1",
        AgentStatus::Finished {
            reply: "fixed".into(),
            output: None,
        },
    );
    h.tick();
    h.tick();
    assert_eq!(h.status(&run), "completed");
    assert_eq!(
        h.engine.run(&run).unwrap().run.result,
        Some(json!({ "items": ["a", "b"], "said": "fixed" }))
    );
}

#[test]
fn agent_try_returns_a_failure_as_data_and_agent_pauses_held() {
    let h = Harness::new();
    h.file(
        "tryit.ts",
        r#"
const { workflow, agent } = T3;
workflow("tryit", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const r = yield* agent.try("a", { project: "/p", brief: "x" });
    return r.outcome;
  }));
workflow("hard", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () { yield* agent("a", { project: "/p", brief: "x" }); }));
"#,
    );
    let run = h.start("tryit", json!({}));
    h.tick();
    h.platform.set_status(
        "thread-1",
        AgentStatus::Stopped("a person stopped it".into()),
    );
    h.tick();
    h.tick();
    assert_eq!(h.status(&run), "completed");
    assert_eq!(
        h.engine.run(&run).unwrap().run.result,
        Some(json!("failed"))
    );
    let hard = h.start("hard", json!({}));
    h.tick();
    h.platform
        .set_status("thread-2", AgentStatus::Stopped("stopped".into()));
    h.tick();
    h.tick();
    assert_eq!(h.status(&hard), "paused");
    let r = h.engine.run(&hard).unwrap().run;
    assert!(r.held);
    assert!(r.resume_at.is_none());
}

#[test]
fn a_retried_step_does_not_send_its_signal_twice() {
    let h = Harness::new();
    h.file(
        "gate.ts",
        r#"
const { workflow, wait } = T3;
workflow("gate", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const v = yield* wait("go", { returns: Schema.Struct({ n: Schema.Number }), channel: "c", timeout: "1 hour" });
    return Option.isSome(v) ? v.value.n : -1;
  }));
workflow("sender", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    yield* T3.step("send", { returns: Schema.Void, retry: { times: 1 } }, Effect.gen(function* () {
      yield* T3.signal({ workflow: "gate", channel: "c" }, { n: 1 });
      const e = T3.store.entry("tries", Schema.Number);
      const cur = yield* e.get;
      const n = (cur._tag === "Some" ? cur.value : 0) + 1;
      yield* e.set(n);
      if (n < 2) return yield* Effect.fail(new Error("again"));
    }));
  }));
"#,
    );
    let a = h.start("gate", json!({}));
    assert_eq!(h.status(&a), "waiting");
    let s = h.start("sender", json!({}));
    assert_eq!(h.status(&s), "completed");
    assert_eq!(h.status(&a), "completed");
    assert_eq!(h.engine.store_list("tries").unwrap()[0].1, json!(2));
    // The retry's signal was the same one: nothing is buffered for a later wait.
    let b = h.start("gate", json!({}));
    assert_eq!(h.status(&b), "waiting");
}

#[test]
fn a_failed_store_transaction_undoes_its_writes_and_lets_go() {
    let h = Harness::new();
    h.file(
        "tx.ts",
        r#"
const { workflow } = T3;
workflow("tx", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    yield* T3.step("t", { returns: Schema.Void }, T3.store.transaction(Effect.gen(function* () {
      const e = T3.store.entry("v", Schema.Number);
      yield* e.set(1);
      return yield* Effect.fail(new Error("undo"));
    })));
  }));
"#,
    );
    let r = h.start("tx", json!({}));
    assert_eq!(h.status(&r), "paused");
    assert!(h.engine.store_list("v").unwrap().is_empty());
    // The failed transaction let go of the store.
    assert!(h.engine.store_set("w", json!(1)).is_ok());
}

#[test]
fn wait_signal_and_channels() {
    let h = Harness::new();
    h.file(
        "gate.ts",
        r#"
const { workflow, wait } = T3;
workflow("gate", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const v = yield* wait("go", { returns: Schema.Struct({ n: Schema.Number }), channel: "main-green", timeout: "1 hour" });
    return Option.isSome(v) ? v.value.n : -1;
  }));
"#,
    );
    // Buffered before the wait opens.
    assert_eq!(
        h.engine
            .signal_channel(Some("gate"), "main-green", json!({ "n": 7 }))
            .unwrap(),
        "buffered"
    );
    let a = h.start("gate", json!({}));
    assert_eq!(h.status(&a), "completed");
    assert_eq!(h.engine.run(&a).unwrap().run.result, Some(json!(7)));
    let b = h.start("gate", json!({}));
    assert_eq!(h.status(&b), "waiting");
    assert_eq!(
        h.engine
            .signal_channel(Some("gate"), "main-green", json!({ "n": 9 }))
            .unwrap(),
        "delivered"
    );
    assert_eq!(h.status(&b), "completed");
    // By run and wait name.
    let c = h.start("gate", json!({}));
    assert_eq!(h.status(&c), "waiting");
    h.engine
        .signal_run(&c, "go", json!({ "n": 1 }), "cli")
        .unwrap();
    assert_eq!(h.status(&c), "completed");
    // Timeout reads as None.
    let d = h.start("gate", json!({}));
    assert_eq!(h.status(&d), "waiting");
    h.platform.advance(2 * 3_600_000);
    h.tick();
    assert_eq!(h.engine.run(&d).unwrap().run.result, Some(json!(-1)));
}

#[test]
fn invoke_runs_a_child_and_cancel_reaches_it() {
    let h = Harness::new();
    h.file(
        "parent.ts",
        r#"
const { workflow, invoke, ask, stop } = T3;
const child = workflow("child", { version: 1, payload: Schema.Struct({ x: Schema.Number }), returns: Schema.Number },
  Effect.fn(function* (p: { x: number }) {
    const a = yield* ask("go", { title: "go?", choices: ["yes"] });
    return p.x + 1;
  }));
workflow("parent", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const ended = yield* invoke("kid", child, { x: 41 });
    if (ended.outcome !== "completed") return yield* stop(`child ${ended.outcome}`);
    return ended.value;
  }));
"#,
    );
    let run = h.start("parent", json!({}));
    assert_eq!(h.status(&run), "waiting");
    let kids = h
        .engine
        .list(&RunFilter {
            workflow: Some("child".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(kids.len(), 1);
    h.engine
        .signal_run(&kids[0].id, "go", json!({ "choice": "yes" }), "me")
        .unwrap();
    assert_eq!(h.status(&run), "completed");
    assert_eq!(h.engine.run(&run).unwrap().run.result, Some(json!(42)));

    // Cancelling the parent cancels the child, and the parent's step hears nothing more.
    let run2 = h.start("parent", json!({}));
    assert_eq!(h.status(&run2), "waiting");
    h.engine.cancel(&run2, "no longer needed", "me").unwrap();
    let kids = h
        .engine
        .list(&RunFilter {
            workflow: Some("child".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        kids.iter()
            .all(|k| k.status == "completed" || k.status == "cancelled")
    );
    assert_eq!(h.engine.run(&run2).unwrap().run.status, "cancelled");
}

#[test]
fn pools_serve_in_order_and_concurrency_queues_runs() {
    let h = Harness::new();
    h.file(
        "locks.ts",
        r#"
const { workflow, within, step, ask } = T3;
workflow("locked", { version: 1, payload: Schema.Struct({ n: Schema.Number }), concurrency: 5 },
  Effect.fn(function* (p: { n: number }) {
    yield* within("lock", { limit: 1 }, ask(`hold-${p.n}`, { title: "hold", choices: ["release"] }));
  }));
workflow("capped", { version: 1, payload: Schema.Struct({}), concurrency: 1 },
  Effect.fn(function* () { yield* ask("a", { title: "t", choices: ["x"] }); }));
"#,
    );
    let a = h.start("locked", json!({ "n": 1 }));
    let b = h.start("locked", json!({ "n": 2 }));
    assert_eq!(h.status(&a), "waiting");
    assert_eq!(h.detail(&a), "question hold-1");
    assert_eq!(h.status(&b), "waiting");
    assert_eq!(h.detail(&b), "queue lock");
    h.engine
        .signal_run(&a, "hold-1", json!({ "choice": "release" }), "me")
        .unwrap();
    assert_eq!(h.status(&a), "completed");
    assert_eq!(h.detail(&b), "question hold-2");
    h.engine
        .signal_run(&b, "hold-2", json!({ "choice": "release" }), "me")
        .unwrap();
    assert_eq!(h.status(&b), "completed");

    let c1 = h.start("capped", json!({}));
    let c2 = h.start("capped", json!({}));
    assert_eq!(h.detail(&c2), "queue capped");
    assert_eq!(h.status(&c1), "waiting");
    h.engine
        .signal_run(&c1, "a", json!({ "choice": "x" }), "me")
        .unwrap();
    assert_eq!(h.status(&c1), "completed");
    h.engine.settle();
    assert_eq!(h.detail(&c2), "question a");
}

#[test]
fn on_end_runs_once_and_skipped_runs_are_kept_to_the_limit() {
    let h = Harness::new();
    h.file(
        "tidy.ts",
        r#"
const { workflow, skip, store, step } = T3;
workflow("tidy", { version: 1, payload: Schema.Struct({ n: Schema.Number }),
    onEnd: (p: { n: number }, end: { id: string; outcome: string }) => Effect.gen(function* () {
      const e = store.entry(`ended/${end.id}`, Schema.String);
      yield* e.set(end.outcome);
    }) },
  Effect.fn(function* (p: { n: number }) {
    return yield* skip(`not for ${p.n}`);
  }));
"#,
    );
    h.engine.set_skipped_kept(2);
    let mut ids = Vec::new();
    for n in 0..4 {
        ids.push(h.start("tidy", json!({ "n": n })));
        h.engine.settle();
        h.platform.advance(1000);
    }
    h.engine.settle();
    let shown = h.engine.list(&RunFilter::default()).unwrap();
    assert!(shown.is_empty());
    let all = h
        .engine
        .list(&RunFilter {
            include_skipped: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(all.len(), 2);
    let ended = h.engine.store_list("ended/").unwrap();
    assert_eq!(ended.len(), 4);
    assert!(ended.iter().all(|(_, v)| v == "skipped"));
}

#[test]
fn runs_are_read_a_page_at_a_time() {
    let h = Harness::new();
    h.file(
        "pages.ts",
        r#"
const { workflow, step, runs } = T3;
workflow("tiny", { version: 1, payload: Schema.Struct({ n: Schema.Number }) },
  Effect.fn(function* (p: { n: number }) { return p.n; }));
workflow("count", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    return yield* step("all", { returns: Schema.Number }, Effect.gen(function* () {
      let seen = 0;
      let before: string | undefined;
      while (true) {
        const page = yield* runs({ workflow: "tiny", limit: 2, ...(before ? { before } : {}) });
        seen += page.length;
        if (page.length < 2) return seen;
        before = page[page.length - 1].id;
      }
    }));
  }));
workflow("bad", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    return yield* step("one", { returns: Schema.Unknown }, runs({ limit: 501 }));
  }));
"#,
    );
    let ids: Vec<String> = (0..5).map(|n| h.start("tiny", json!({ "n": n }))).collect();
    let page = |before: Option<&str>| {
        h.engine.list(&RunFilter {
            limit: Some(2),
            before: before.map(str::to_owned),
            ..Default::default()
        })
    };
    let first: Vec<String> = page(None).unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(first, [ids[4].clone(), ids[3].clone()]);
    let next: Vec<String> = page(Some(&first[1]))
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(next, [ids[2].clone(), ids[1].clone()]);
    assert!(page(Some("wfr_none")).unwrap_err().contains("wfr_none"));
    let count = h.start("count", json!({}));
    assert_eq!(h.engine.run(&count).unwrap().run.result, Some(json!(5)));
    let bad = h.start("bad", json!({}));
    let error = h.engine.run(&bad).unwrap().run.error.unwrap_or_default();
    assert!(error.contains("from 1 to 500"), "{error}");
}

#[test]
fn schedule_triggers_fire_with_a_fake_clock() {
    let h = Harness::new();
    h.file(
        "sched.ts",
        r#"
const { workflow, every, daily, Tick, step } = T3;
workflow("hourly", { version: 1, payload: Tick, triggers: [every("1 hour")] },
  Effect.fn(function* (tick: { scheduledAt: string }) { return tick.scheduledAt; }));
workflow("morning", { version: 1, payload: Tick, triggers: [daily("09:00", { weekdays: [1,2,3,4,5] })] },
  Effect.fn(function* (tick: { scheduledAt: string }) { return tick.scheduledAt; }));
"#,
    );
    h.tick(); // first sight: nothing runs, the clock starts.
    assert!(h.engine.list(&RunFilter::default()).unwrap().is_empty());
    assert!(h.engine.waits_for_later());
    h.platform.advance(59 * 60_000);
    h.tick();
    assert!(h.engine.list(&RunFilter::default()).unwrap().is_empty());
    h.platform.advance(2 * 60_000);
    h.tick();
    let runs = h
        .engine
        .list(&RunFilter {
            workflow: Some("hourly".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(runs.len(), 1);
    // A long downtime is one run, not one per missed hour.
    h.platform.advance(10 * 3_600_000);
    h.tick();
    let runs = h
        .engine
        .list(&RunFilter {
            workflow: Some("hourly".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(runs.len(), 2);
    // The daily one: T0 + days passes several 09:00s; a late one (hours late) is skipped, a
    // timely one fires. 1_800_000_000_000 ms is 2027-01-15 08:00 UTC, a Friday.
    let morning = h
        .engine
        .list(&RunFilter {
            workflow: Some("morning".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(morning.len(), 1);
    assert_eq!(morning[0].result, Some(json!("2027-01-15T09:00:00.000Z")));
}

#[test]
fn webhook_starts_a_run_and_dedupes_deliveries() {
    let h = Harness::new();
    h.file(
        "hook.ts",
        r#"
const { workflow, webhook, WebhookRequest } = T3;
workflow("react", { version: 1, payload: WebhookRequest, triggers: [webhook("gh")] },
  Effect.fn(function* (req: { method: string; body: string; headers: Record<string,string> }) {
    return `${req.method} ${req.body} ${req.headers["x-event"]}`;
  }));
"#,
    );
    let hooks = h.engine.hooks();
    assert_eq!(hooks.len(), 1);
    let path = hooks[0].path.clone();
    let parts: Vec<&str> = path.trim_start_matches("/api/hooks/").split('/').collect();
    let request = HookRequest {
        method: "POST".into(),
        headers: vec![
            ("X-Event".into(), "push".into()),
            ("X-GitHub-Delivery".into(), "abc".into()),
        ],
        query: String::new(),
        body: b"hello".to_vec(),
    };
    assert_eq!(h.engine.webhook(parts[0], "wrong", &request).status, 404);
    let ok = h.engine.webhook(parts[0], parts[1], &request);
    assert_eq!(ok.status, 202);
    h.engine.settle();
    let again = h.engine.webhook(parts[0], parts[1], &request);
    assert_eq!(again.outcome, "duplicate");
    let runs = h.engine.list(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].result, Some(json!("POST hello push")));
    let big = HookRequest {
        body: vec![b'x'; (1 << 20) + 1],
        ..request.clone()
    };
    assert_eq!(h.engine.webhook(parts[0], parts[1], &big).status, 413);
}

#[test]
fn pull_request_trigger_ignores_what_was_there_and_starts_new_ones() {
    let h = Harness::new();
    h.file(
        "prs.ts",
        r#"
const { workflow, pullRequests, PullRequest } = T3;
workflow("review", { version: 1, payload: PullRequest, triggers: [pullRequests.opened({ project: "/p" })] },
  Effect.fn(function* (pr: { number: number; title: string }) { return pr.title; }));
"#,
    );
    let pr = |n: u64| json!({ "projectId": "p", "host": "github.com", "repository": "o/r", "number": n, "title": format!("PR {n}"), "url": "u", "state": "open" });
    h.platform.answer_forge("pullRequests.list", json!([pr(1)]));
    h.tick();
    assert!(h.engine.list(&RunFilter::default()).unwrap().is_empty());
    h.platform.advance(61_000);
    h.platform
        .answer_forge("pullRequests.list", json!([pr(2), pr(1)]));
    h.tick();
    let runs = h.engine.list(&RunFilter::default()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].result, Some(json!("PR 2")));
}

#[test]
fn bad_files_keep_the_last_good_version() {
    let h = Harness::new();
    h.file("a.ts", COUNTER);
    assert_eq!(h.engine.definition_files()[0].workflows.len(), 1);
    // A broken edit: the old one stays loaded and the error shows.
    h.file("a.ts", "workflow(");
    assert!(h.engine.definition_files()[0].error.is_some());
    assert!(
        h.engine
            .start(StartSpec {
                workflow: "counter".into(),
                payload: json!({ "n": 1 }),
                ..Default::default()
            })
            .is_ok()
    );
    // A step name used twice is a defect that pauses with its message.
    h.file(
        "b.ts",
        r#"
const { workflow, step } = T3;
workflow("twice", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    yield* step("x", { returns: Schema.Number }, Effect.succeed(1));
    yield* step("x", { returns: Schema.Number }, Effect.succeed(2));
  }));
"#,
    );
    let run = h.start("twice", json!({}));
    assert_eq!(h.status(&run), "paused");
    assert!(
        h.engine
            .run(&run)
            .unwrap()
            .run
            .error
            .unwrap()
            .contains("are named \"x\"")
    );
    // A payload that does not fit is refused at the start.
    let err = h
        .engine
        .start(StartSpec {
            workflow: "counter".into(),
            payload: json!({ "n": "x" }),
            ..Default::default()
        })
        .unwrap_err();
    assert!(err.contains("payload"), "{err}");
}

#[test]
fn workflows_off_refuses() {
    let h = Harness::new();
    h.engine.set_enabled(false);
    let err = h
        .engine
        .start(StartSpec {
            workflow: "x".into(),
            ..Default::default()
        })
        .unwrap_err();
    assert!(err.starts_with("Workflows are off"), "{err}");
}

fn runs_of(h: &Harness, workflow: &str) -> Vec<ochre_workflows::db::Run> {
    h.engine
        .list(&RunFilter {
            workflow: Some(workflow.into()),
            ..Default::default()
        })
        .unwrap()
}

#[test]
fn an_old_issue_that_is_commented_on_is_not_a_new_one() {
    let h = Harness::new();
    h.file(
        "triage.ts",
        r#"
const { workflow, issues, Issue } = T3;
workflow("triage", { version: 1, payload: Schema.Json, triggers: [issues.opened({ project: "/p" })] },
  Effect.fn(function* (issue: { key: string }) { return issue.key; }));
"#,
    );
    let issue = |n: i64, created: i64| {
        json!({ "host": "github.com", "scope": "o/r", "key": n.to_string(),
            "createdAt": chrono::DateTime::from_timestamp_millis(created).unwrap().to_rfc3339() })
    };
    let day = 24 * 3_600_000;
    h.platform
        .answer_forge("issues.list", json!([issue(80, T0 - day)]));
    h.tick();
    // Issue 3 was not among the newest 50; now it is listed.
    h.platform.advance(61_000);
    h.platform.answer_forge(
        "issues.list",
        json!([
            issue(81, T0 + 30_000),
            issue(3, T0 - 90 * day),
            issue(80, T0 - day)
        ]),
    );
    h.tick();
    let results: Vec<_> = runs_of(&h, "triage")
        .into_iter()
        .filter_map(|r| r.result)
        .collect();
    assert_eq!(results, [json!("81")]);
    let calls = h.platform.forge_calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .all(|(op, args)| op != "issues.list" || args["sort"] == "created"),
        "{calls:?}"
    );
}

#[test]
fn an_old_pull_request_that_comes_into_view_is_not_a_new_one() {
    let h = Harness::new();
    h.file(
        "prs.ts",
        r#"
const { workflow, pullRequests } = T3;
workflow("review", { version: 1, payload: Schema.Json, triggers: [pullRequests.opened({ project: "/p" })] },
  Effect.fn(function* (pr: { number: number }) { return pr.number; }));
"#,
    );
    let pr = |n: u64| json!({ "host": "gitlab.com", "repository": "o/r", "number": n });
    h.platform
        .answer_forge("pullRequests.list", json!([pr(60), pr(59)]));
    h.tick();
    h.platform.advance(61_000);
    h.platform
        .answer_forge("pullRequests.list", json!([pr(4), pr(61), pr(59)]));
    h.tick();
    let results: Vec<_> = runs_of(&h, "review")
        .into_iter()
        .filter_map(|r| r.result)
        .collect();
    assert_eq!(results, [json!(61)]);
}

#[test]
fn a_run_cancelled_while_its_agent_starts_leaves_no_agent() {
    let h = Harness::new();
    h.file(
        "work.ts",
        r#"
const { workflow, agent } = T3;
workflow("work", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () { yield* agent("a", { project: "/p", brief: "x" }); }));
"#,
    );
    let run = h
        .engine
        .start(StartSpec {
            workflow: "work".into(),
            payload: json!({}),
            ..Default::default()
        })
        .unwrap()
        .run_id;
    let (engine, id) = (h.engine.clone(), run.clone());
    *h.platform.on_start.lock().unwrap() = Some(Box::new(move || {
        engine.cancel(&id, "not needed", "me").unwrap();
    }));
    h.engine.settle();
    h.tick();
    assert_eq!(h.status(&run), "cancelled");
    assert_eq!(h.platform.started.lock().unwrap().len(), 1);
    assert_eq!(*h.platform.stopped.lock().unwrap(), ["thread-1"]);
}

#[test]
fn a_step_that_throws_is_retried() {
    let h = Harness::new();
    h.file(
        "throws.ts",
        r#"
const { workflow, step, store } = T3;
workflow("throws", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    return yield* step("s", { returns: Schema.Number, retry: { times: 2 } }, Effect.gen(function* () {
      const e = store.entry("tries", Schema.Number);
      const cur = yield* e.get;
      const n = (cur._tag === "Some" ? cur.value : 0) + 1;
      yield* e.set(n);
      if (n < 3) throw new Error(`thrown ${n}`);
      return n;
    }));
  }));
"#,
    );
    let run = h.start("throws", json!({}));
    assert_eq!(h.status(&run), "completed");
    assert_eq!(h.engine.run(&run).unwrap().run.result, Some(json!(3)));
}

#[test]
fn an_endless_sleep_is_an_error_and_an_endless_signal_stays() {
    let h = Harness::new();
    h.file(
        "forever.ts",
        r#"
const { workflow, sleep, step, signal, wait } = T3;
workflow("nap", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () { yield* sleep("forever", "Infinity"); return "woke"; }));
workflow("sender", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    yield* step("send", {}, signal({ workflow: "gate", channel: "kept" }, 1, { ttl: "Infinity" }));
    yield* step("gone", {}, signal({ workflow: "gate", channel: "dropped" }, 1, { ttl: "-Infinity" }));
  }));
workflow("gate", { version: 1, payload: Schema.Struct({ channel: Schema.String }) },
  Effect.fn(function* (p: { channel: string }) {
    const v = yield* wait("go", { returns: Schema.Number, channel: p.channel, timeout: "1 hour" });
    return Option.isSome(v);
  }));
"#,
    );
    let nap = h.start("nap", json!({}));
    assert_eq!(h.status(&nap), "paused");
    let error = h.engine.run(&nap).unwrap().run.error.unwrap();
    assert!(error.contains("needs a finite duration"), "{error}");
    let sent = h.start("sender", json!({}));
    assert_eq!(h.status(&sent), "completed");
    h.platform.advance(30 * 24 * 3_600_000);
    h.tick();
    let kept = h.start("gate", json!({ "channel": "kept" }));
    assert_eq!(h.status(&kept), "completed");
    let dropped = h.start("gate", json!({ "channel": "dropped" }));
    assert_eq!(h.status(&dropped), "waiting");
}

#[test]
fn editing_a_helper_reloads_the_workflows_that_import_it() {
    let h = Harness::new();
    let lib = h.dir.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let helper = lib.join("names.ts");
    std::fs::write(&helper, "export const name = \"first\";\n").unwrap();
    std::fs::write(lib.join("deep.ts"), "export { name } from \"./names\";\n").unwrap();
    h.file(
        "uses.ts",
        r#"
import { name } from "./lib/deep";
const { workflow } = T3;
workflow(name, { version: 1, payload: Schema.Struct({}) }, Effect.fn(function* () { return name; }));
"#,
    );
    let names = |h: &Harness| -> Vec<String> {
        h.engine.definition_files()[0]
            .workflows
            .iter()
            .map(|w| w.name.clone())
            .collect()
    };
    assert_eq!(names(&h), ["first"]);
    std::fs::write(&helper, "export const name = \"second\";\n").unwrap();
    h.engine.reload();
    assert_eq!(names(&h), ["second"]);
    // A helper that breaks shows the error, and mending it alone clears it.
    std::fs::write(&helper, "export const nam = \"second\";\n").unwrap();
    h.engine.reload();
    assert!(h.engine.definition_files()[0].error.is_some());
    std::fs::write(&helper, "export const name = \"the-third\";\n").unwrap();
    h.engine.reload();
    assert_eq!(h.engine.definition_files()[0].error, None);
    assert_eq!(names(&h), ["the-third"]);
    std::fs::remove_file(&helper).unwrap();
    h.engine.reload();
    assert!(h.engine.definition_files()[0].error.is_some());
}

#[test]
fn an_interval_trigger_does_not_drift_with_a_late_sweep() {
    let h = Harness::new();
    h.file(
        "tick.ts",
        r#"
const { workflow, every, Tick } = T3;
workflow("hourly", { version: 1, payload: Tick, triggers: [every("1 hour")] },
  Effect.fn(function* (tick: { scheduledAt: string }) { return tick.scheduledAt; }));
"#,
    );
    h.tick();
    // Each sweep comes 40 seconds after the time it was due; one skips two slots.
    for late in [3_600_000 + 40_000, 3_600_000, 3 * 3_600_000, 3_600_000] {
        h.platform.advance(late);
        h.tick();
    }
    let mut due: Vec<_> = runs_of(&h, "hourly")
        .into_iter()
        .filter_map(|r| r.result)
        .collect();
    due.reverse();
    assert_eq!(
        due,
        [
            json!("2027-01-15T09:00:00.000Z"),
            json!("2027-01-15T10:00:00.000Z"),
            json!("2027-01-15T11:00:00.000Z"),
            json!("2027-01-15T14:00:00.000Z"),
        ]
    );
}

#[test]
fn a_missed_daily_time_does_not_skip_the_one_that_is_due_now() {
    let h = Harness::new();
    h.file(
        "day.ts",
        r#"
const { workflow, daily, Tick } = T3;
workflow("daily", { version: 1, payload: Tick, triggers: [daily("09:00")] },
  Effect.fn(function* (tick: { scheduledAt: string }) { return tick.scheduledAt; }));
"#,
    );
    h.tick();
    // Off from 08:00 until two days later at 09:03.
    h.platform.advance(2 * 24 * 3_600_000 + 63 * 60_000);
    h.tick();
    h.tick();
    let results: Vec<_> = runs_of(&h, "daily")
        .into_iter()
        .filter_map(|r| r.result)
        .collect();
    assert_eq!(results, [json!("2027-01-17T09:00:00.000Z")]);
}

#[test]
fn runs_that_start_together_are_listed_newest_first() {
    let h = Harness::new();
    h.file(
        "ask.ts",
        r#"
const { workflow, ask } = T3;
workflow("ask", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () { yield* ask("a", { title: "t", choices: ["x"] }); }));
"#,
    );
    let mut started: Vec<String> = (0..12).map(|_| h.start("ask", json!({}))).collect();
    started.reverse();
    let listed: Vec<String> = runs_of(&h, "ask").into_iter().map(|r| r.id).collect();
    assert_eq!(listed, started);
}

#[test]
fn triggers_keep_the_labels_they_were_given_and_options_must_be_objects() {
    let h = Harness::new();
    h.file(
        "labels.ts",
        r#"
const { workflow, issues } = T3;
const labels = ["bug"];
const trigger = issues.opened({ project: "/p", labels });
labels.push("later");
workflow("l", { version: 1, payload: Schema.Json, triggers: [trigger] }, Effect.fn(function* () {}));
"#,
    );
    h.platform.answer_forge("issues.list", json!([]));
    h.tick();
    let calls = h.platform.forge_calls.lock().unwrap().clone();
    assert_eq!(calls[0].1["labels"], json!(["bug"]));
    for call in [r#"daily("09:00", 1)"#, r#"daily("09:00", [1])"#] {
        h.file(
            "bad.ts",
            &format!(
                "const {{ workflow, daily, Tick }} = T3;\nworkflow(\"bad\", {{ version: 1, payload: Tick, triggers: [{call}] }}, Effect.fn(function* () {{}}));\n"
            ),
        );
        let errors = h.engine.load_errors();
        assert!(
            errors
                .iter()
                .any(|(_, e)| e.contains("options must be an object")),
            "{call}: {errors:?}"
        );
    }
}

#[test]
fn a_file_the_engine_has_not_read_yet_can_be_started() {
    let h = Harness::new();
    std::fs::write(h.dir.path().join("counter.ts"), COUNTER).unwrap();
    let run = h.start("counter", json!({ "n": 1 }));
    // It ran as far as its sleep.
    assert_eq!(h.status(&run), "waiting");
}
