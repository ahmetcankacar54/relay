#[path = "support/reopen.rs"]
mod reopen;
#[path = "support/rights.rs"]
mod rights;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use relay_agents::engine::{
    Engine, EngineError, FLUSH_EVERY, FORGET_WAIT, MAX_QUEUED_PER_THREAD, MAX_RUNNING,
    MODELS_CACHE_TTL, NewMessage, NewThread, Replay, STOP_GRACE, SUBSCRIPTION_QUEUE, Subscription,
    SubscriptionEnded, ThreadPatch,
};
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, Caller, Capabilities, Cursor,
    Enforcer, Envelope, FailureClass, FileDiff, ItemKind, ItemStatus, MAX_OUTPUT, MAX_TEXT,
    MessageState, Model, ModelVariant, NoticeLevel, Op, ThreadState, ToolKind, TurnOptions,
    TurnUsage,
};
use relay_agents::provider::{
    ApprovalAnswer, Provider, ProviderEvent, Reply, Sink, Stop, TurnEnd, TurnRequest,
};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::fs_util::real_path;
use relay_core::process_lock::LockBy;
use tempfile::tempdir;

const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

fn fake_providers() -> HashMap<Agent, Arc<dyn Provider>> {
    let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    map.insert(
        Agent::Claude,
        Arc::new(FakeProvider::new(Duration::from_millis(5))),
    );
    map
}

fn new_engine(dir: &Path) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    rights::allowing(Engine::new(store, fake_providers()).unwrap())
}

fn new_thread(project_id: &str, title: &str) -> NewThread {
    NewThread {
        project_id: project_id.to_owned(),
        agent: Agent::Claude,
        account_id: None,
        account_name: None,
        native_id: None,
        title: title.to_owned(),
        model: Some("fake-pro".to_owned()),
        effort: Some("medium".to_owned()),
        access: AccessMode::Edit,
    }
}

fn msg(id: &str, text: &str) -> NewMessage {
    NewMessage {
        id: id.to_owned(),
        text: text.to_owned(),
        attachments: vec![],
        options: None,
        device: None,
    }
}

fn recv_until(
    sub: &Subscription,
    timeout: Duration,
    mut pred: impl FnMut(&Envelope) -> bool,
) -> Vec<Envelope> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("timed out waiting for expected envelope; received {seen:#?}");
        };
        match sub.recv_timeout(remaining) {
            Ok(env) => {
                let done = pred(&env);
                seen.push(env);
                if done {
                    return seen;
                }
            }
            Err(err) => {
                panic!("subscription failed ({err:?}) before predicate matched; received {seen:#?}")
            }
        }
    }
}

fn assert_monotone_order(envelopes: &[Envelope], expected_epoch: &str, start_seq: u64) {
    for (idx, env) in envelopes.iter().enumerate() {
        assert_eq!(env.epoch, expected_epoch);
        assert_eq!(env.seq, start_seq + idx as u64);
    }
}

#[test]
fn constants_match_spec() {
    assert_eq!(MAX_RUNNING, 4);
    assert_eq!(STOP_GRACE, Duration::from_secs(10));
    assert_eq!(FLUSH_EVERY, Duration::from_secs(2));
}

#[test]
fn exact_op_sequence_of_simple_say_turn_and_one_order() {
    let tmp1 = tempdir().unwrap();
    let engine = new_engine(tmp1.path());
    let cursor0 = engine.cursor();
    assert_eq!(cursor0.seq, 0);
    assert!(!cursor0.epoch.is_empty());

    // A second engine has a distinct random epoch.
    let tmp2 = tempdir().unwrap();
    let other_engine = new_engine(tmp2.path());
    assert_ne!(cursor0.epoch, other_engine.cursor().epoch);
    other_engine.shutdown();

    let sub = engine.subscribe(Caller::Desktop);
    let proj_dir = tmp1.path().join("workspace");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let project = engine.add_project(&proj_dir).unwrap();
    let thread = engine.create_thread(new_thread(&project.id, "")).unwrap();

    let sent = engine
        .send(&thread.id, msg("m-say-1", "say hello world"))
        .unwrap();
    assert!(!sent.queued);
    assert_eq!(sent.message.id, "m-say-1");
    assert_eq!(sent.message.state, MessageState::Started);

    let envs = recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1
        )
    });
    assert_monotone_order(&envs, &cursor0.epoch, 1);
    assert_eq!(engine.cursor().seq, envs.last().unwrap().seq);

    // Exact operation sequence:
    // 1. ProjectUpsert
    // 2. ThreadUpsert (created Idle turn=0)
    // 3. ThreadUpsert (turn start: Running turn=1)
    // 4. ItemUpsert (UserMessage Completed, client_msg_id="m-say-1")
    // 5. ThreadUpsert (NativeId "fake-1")
    // 6. ItemUpsert (AssistantMessage InProgress, text="")
    // 7. ItemAppend (Text, "hello")
    // 8. ItemAppend (Text, " world")
    // 9. ItemUpsert (AssistantMessage Completed, text="hello world")
    // 10. ItemUpsert (TurnSummary Completed)
    // 11. ThreadUpsert (turn end: Idle, unread=true)
    assert_eq!(envs.len(), 11, "unexpected ops: {envs:#?}");

    assert!(matches!(&envs[0].op, Op::ProjectUpsert { project: p } if p.id == project.id));
    assert!(matches!(
        &envs[1].op,
        Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 0
    ));
    assert!(matches!(
        &envs[2].op,
        Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Running && t.turn == 1 && t.error.is_none()
    ));

    let user_item_id = match &envs[3].op {
        Op::ItemUpsert { item } => {
            assert_eq!(item.seq, 1);
            assert_eq!(item.turn, 1);
            assert_eq!(item.status, ItemStatus::Completed);
            assert_eq!(
                item.kind,
                ItemKind::UserMessage {
                    text: "say hello world".to_owned(),
                    attachments: vec![],
                    client_msg_id: Some("m-say-1".to_owned()),
                }
            );
            item.id.clone()
        }
        other => panic!("expected UserMessage ItemUpsert, got {other:?}"),
    };

    assert!(matches!(
        &envs[4].op,
        Op::ThreadUpsert { thread: t } if t.native_id.as_deref() == Some("fake-1")
    ));

    let assistant_item_id = match &envs[5].op {
        Op::ItemUpsert { item } => {
            assert_eq!(item.seq, 2);
            assert_eq!(item.turn, 1);
            assert_eq!(item.status, ItemStatus::InProgress);
            assert_eq!(
                item.kind,
                ItemKind::AssistantMessage {
                    text: String::new(),
                    truncated: false,
                }
            );
            item.id.clone()
        }
        other => panic!("expected AssistantMessage start, got {other:?}"),
    };

    assert_eq!(
        envs[6].op,
        Op::ItemAppend {
            thread_id: thread.id.clone(),
            item_id: assistant_item_id.clone(),
            field: AppendField::Text,
            chunk: "hello".to_owned(),
        }
    );
    assert_eq!(
        envs[7].op,
        Op::ItemAppend {
            thread_id: thread.id.clone(),
            item_id: assistant_item_id.clone(),
            field: AppendField::Text,
            chunk: " world".to_owned(),
        }
    );
    assert!(matches!(
        &envs[8].op,
        Op::ItemUpsert { item }
            if item.id == assistant_item_id
                && item.status == ItemStatus::Completed
                && item.kind == ItemKind::AssistantMessage { text: "hello world".to_owned(), truncated: false }
    ));
    assert!(matches!(
        &envs[9].op,
        Op::ItemUpsert { item }
            if item.seq == 3
                && item.status == ItemStatus::Completed
                && matches!(&item.kind, ItemKind::TurnSummary { steps: 0, files, usage: None, .. } if files.is_empty())
    ));
    assert!(matches!(
        &envs[10].op,
        Op::ThreadUpsert { thread: t }
            if t.id == thread.id && t.state == ThreadState::Idle && t.unread && t.error.is_none()
    ));

    // Verify store agrees with the stream.
    let stored_thread = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_thread.state, ThreadState::Idle);
    assert!(stored_thread.unread);
    assert_eq!(stored_thread.turn, 1);
    assert_eq!(stored_thread.native_id.as_deref(), Some("fake-1"));

    let stored_items = engine
        .with_store(|s| s.items(&thread.id, None, 20))
        .unwrap();
    assert_eq!(stored_items.len(), 3);
    assert_eq!(stored_items[0].id, user_item_id);
    assert_eq!(stored_items[1].id, assistant_item_id);
    assert!(matches!(stored_items[2].kind, ItemKind::TurnSummary { .. }));

    let stored_msg = engine
        .with_store(|s| s.message("m-say-1"))
        .unwrap()
        .unwrap();
    assert_eq!(stored_msg.state, MessageState::Completed);
    assert_eq!(stored_msg.item_id.as_deref(), Some(user_item_id.as_str()));
    assert!(stored_msg.started_at.is_some());
    assert!(stored_msg.ended_at.is_some());

    engine.shutdown();
}

#[test]
fn duplicate_send_with_same_id_changes_nothing_and_returns_first_message() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Dup"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    // Start a waiting turn and wait until FakeProvider emitted NativeId and is parked in `wait`.
    let first = engine.send(&thread.id, msg("m-wait", "wait")).unwrap();
    assert!(!first.queued);
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.native_id.is_some()),
    );

    // Duplicate of a started message changes nothing.
    let cursor_before_dup_started = engine.cursor();
    let dup_started = engine
        .send(&thread.id, msg("m-wait", "different text"))
        .unwrap();
    assert!(!dup_started.queued);
    assert_eq!(dup_started.message.text, "wait");
    assert_eq!(engine.cursor().seq, cursor_before_dup_started.seq);

    // Queue a second message, then send the same id again with different text.
    let queued_first = engine.send(&thread.id, msg("m-q", "say original")).unwrap();
    assert!(queued_first.queued);
    // Every page learns that it waits.
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::QueueUpsert { message } if message.id == "m-q"),
    );

    let cursor_before_dup_queued = engine.cursor();
    let queued_dup = engine
        .send(&thread.id, msg("m-q", "say overwritten"))
        .unwrap();
    assert!(queued_dup.queued);
    assert_eq!(queued_dup.message, queued_first.message);
    assert_eq!(engine.cursor().seq, cursor_before_dup_queued.seq);

    let queued = engine.with_store(|s| s.queued(&thread.id)).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].id, "m-q");
    assert_eq!(queued[0].text, "say original");

    assert_eq!(
        sub.recv_timeout(Duration::from_millis(50)),
        Err(RecvTimeoutError::Timeout)
    );

    engine.shutdown();
}

#[test]
fn fifth_and_sixth_threads_wait_for_slot_and_start_oldest_first() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();

    let mut threads = Vec::new();
    for i in 0..6 {
        threads.push(
            engine
                .create_thread(new_thread(&project.id, &format!("T{i}")))
                .unwrap(),
        );
    }

    let sub = engine.subscribe(Caller::Desktop);

    // Fill all MAX_RUNNING (4) slots with `wait`.
    for (i, t) in threads.iter().take(4).enumerate() {
        let sent = engine.send(&t.id, msg(&format!("w-{i}"), "wait")).unwrap();
        assert!(!sent.queued);
    }
    let mut running_seen = 0usize;
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        if matches!(&env.op, Op::ThreadUpsert { thread } if thread.state == ThreadState::Running) {
            running_seen += 1;
        }
        running_seen == 4
    });

    // 5th and 6th threads wait as Queued.
    let s5 = engine
        .send(&threads[4].id, msg("m-5", "say fifth"))
        .unwrap();
    assert!(s5.queued);
    let s6 = engine
        .send(&threads[5].id, msg("m-6", "say sixth"))
        .unwrap();
    assert!(s6.queued);

    assert_eq!(
        engine
            .with_store(|s| s.thread(&threads[4].id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::Queued
    );
    assert_eq!(
        engine
            .with_store(|s| s.thread(&threads[5].id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::Queued
    );

    // Free one slot by stopping thread 0 -> thread 4 (oldest queued) must start before thread 5.
    engine.stop(&threads[0].id).unwrap();

    let mut start_order = Vec::new();
    let mut done_t4 = false;
    let mut done_t5 = false;
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        if let Op::ThreadUpsert { thread } = &env.op {
            if thread.state == ThreadState::Running
                && (thread.id == threads[4].id || thread.id == threads[5].id)
                && !start_order.contains(&thread.id)
            {
                start_order.push(thread.id.clone());
            }
            if thread.id == threads[4].id && thread.state == ThreadState::Idle && thread.turn == 1 {
                done_t4 = true;
            }
            if thread.id == threads[5].id && thread.state == ThreadState::Idle && thread.turn == 1 {
                done_t5 = true;
            }
        }
        done_t4 && done_t5
    });

    assert_eq!(
        start_order,
        vec![threads[4].id.clone(), threads[5].id.clone()]
    );
    engine.shutdown();
}

#[test]
fn scripted_think_run_edit_and_fallback_populate_turn_summary() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Steps"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    let prompt = "think deep thought\nrun echo hi\nedit src/main.rs\nplain fallback";
    engine.send(&thread.id, msg("m-steps", prompt)).unwrap();

    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1),
    );

    let run_output_chunks: Vec<&str> = envs
        .iter()
        .filter_map(|e| match &e.op {
            Op::ItemAppend {
                field: AppendField::Output,
                chunk,
                ..
            } => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert!(!run_output_chunks.is_empty() && run_output_chunks.len() <= 3);
    assert_eq!(run_output_chunks.concat(), "$ echo hi\nrunning...\ndone\n");

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 20))
        .unwrap();
    // UserMessage, Reasoning, ToolCall(Command), ToolCall(Edit), AssistantMessage, TurnSummary
    assert_eq!(items.len(), 6, "items: {items:#?}");
    assert!(matches!(
        &items[1].kind,
        ItemKind::Reasoning { text, truncated: false } if text == "deep thought"
    ));
    assert!(matches!(
        &items[2].kind,
        ItemKind::ToolCall {
            tool: ToolKind::Command,
            exit_code: Some(0),
            output: Some(_),
            ..
        }
    ));
    assert!(matches!(
        &items[3].kind,
        ItemKind::ToolCall { tool: ToolKind::Edit, diffs, .. } if diffs.len() == 1 && diffs[0].path == "src/main.rs"
    ));
    assert!(matches!(
        &items[4].kind,
        ItemKind::AssistantMessage { text, truncated: false } if text == "plain fallback"
    ));
    assert!(matches!(
        &items[5].kind,
        ItemKind::TurnSummary { steps: 2, files, usage: None, .. } if files == &vec!["src/main.rs".to_owned()]
    ));

    engine.shutdown();
}

#[test]
fn output_cap_with_big_100_suppresses_chunks_past_cut_and_sets_truncated() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Big"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-big", "big 100")).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1),
    );

    let appended_bytes: usize = envs
        .iter()
        .filter_map(|e| match &e.op {
            Op::ItemAppend {
                field: AppendField::Output,
                chunk,
                ..
            } => Some(chunk.len()),
            _ => None,
        })
        .sum();
    assert_eq!(appended_bytes, MAX_OUTPUT);

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    let tool = items
        .iter()
        .find(|i| matches!(i.kind, ItemKind::ToolCall { .. }))
        .unwrap();
    assert_eq!(tool.status, ItemStatus::Completed);
    match &tool.kind {
        ItemKind::ToolCall {
            output: Some(out),
            truncated,
            ..
        } => {
            assert_eq!(out.len(), MAX_OUTPUT);
            assert!(*truncated);
        }
        other => panic!("unexpected tool item: {other:?}"),
    }

    engine.shutdown();
}

struct CustomEventsProvider;

impl Provider for CustomEventsProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        // First title applies only if thread title is empty; second title must be ignored.
        sink.event(ProviderEvent::Title("Auto Title".to_owned()));
        sink.event(ProviderEvent::Title("Should Be Ignored".to_owned()));

        // Unknown keys in Append and Updated must be ignored.
        sink.event(ProviderEvent::Append {
            key: "ghost".to_owned(),
            field: AppendField::Text,
            chunk: "nope".to_owned(),
        });
        sink.event(ProviderEvent::Updated {
            key: "ghost".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: "nope".to_owned(),
                truncated: false,
            },
            status: ItemStatus::Completed,
        });

        // Stream past MAX_TEXT on a multi-byte UTF-8 boundary.
        sink.event(ProviderEvent::Started {
            key: "big-text".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: String::new(),
                truncated: false,
            },
        });
        sink.event(ProviderEvent::Append {
            key: "big-text".to_owned(),
            field: AppendField::Text,
            chunk: "a".repeat(MAX_TEXT - 2),
        });
        // "b😀" is 1 + 4 = 5 bytes; only "b" fits in remaining 2 bytes.
        sink.event(ProviderEvent::Append {
            key: "big-text".to_owned(),
            field: AppendField::Text,
            chunk: "b😀".to_owned(),
        });
        // Past the cut: must not be sent.
        sink.event(ProviderEvent::Append {
            key: "big-text".to_owned(),
            field: AppendField::Text,
            chunk: "after-cut".to_owned(),
        });

        sink.event(ProviderEvent::Usage(TurnUsage {
            input_tokens: Some(120),
            output_tokens: Some(45),
            context_used: Some(165),
            context_size: Some(200_000),
        }));
        TurnEnd::Completed
    }
}

#[test]
fn title_only_when_empty_unknown_keys_ignored_text_cap_and_usage() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(CustomEventsProvider));
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    let project = engine.add_project(tmp.path()).unwrap();
    let empty_title = engine.create_thread(new_thread(&project.id, "")).unwrap();
    let preset_title = engine
        .create_thread(new_thread(&project.id, "Keep Me"))
        .unwrap();

    let sub = engine.subscribe(Caller::Desktop);
    engine.send(&empty_title.id, msg("m-1", "go")).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == empty_title.id && thread.state == ThreadState::Idle && thread.turn == 1),
    );

    // No chunk past MAX_TEXT was sent.
    let chunks: Vec<&str> = envs
        .iter()
        .filter_map(|e| match &e.op {
            Op::ItemAppend { chunk, .. } => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].len(), MAX_TEXT - 2);
    assert_eq!(chunks[1], "b");

    let stored_t1 = engine
        .with_store(|s| s.thread(&empty_title.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_t1.title, "Auto Title");

    let items = engine
        .with_store(|s| s.items(&empty_title.id, None, 10))
        .unwrap();
    assert_eq!(items.len(), 3); // UserMessage, AssistantMessage, TurnSummary
    match &items[1].kind {
        ItemKind::AssistantMessage { text, truncated } => {
            assert_eq!(text.len(), MAX_TEXT - 1);
            assert!(*truncated);
        }
        other => panic!("unexpected assistant item: {other:?}"),
    }
    match &items[2].kind {
        ItemKind::TurnSummary { usage, .. } => {
            assert_eq!(usage.as_ref().and_then(|u| u.input_tokens), Some(120));
            assert_eq!(usage.as_ref().and_then(|u| u.output_tokens), Some(45));
        }
        other => panic!("unexpected summary: {other:?}"),
    }

    // Thread with existing title must NOT have its title replaced.
    engine.send(&preset_title.id, msg("m-2", "go")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == preset_title.id && thread.state == ThreadState::Idle && thread.turn == 1),
    );
    let stored_t2 = engine
        .with_store(|s| s.thread(&preset_title.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_t2.title, "Keep Me");

    engine.shutdown();
}

struct StreamingHoldProvider;

impl Provider for StreamingHoldProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        sink.event(ProviderEvent::Started {
            key: "stream".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: String::new(),
                truncated: false,
            },
        });
        sink.event(ProviderEvent::Append {
            key: "stream".to_owned(),
            field: AppendField::Text,
            chunk: "flushed while streaming".to_owned(),
        });
        while !stop.wait(Duration::from_secs(60)) {}
        TurnEnd::Interrupted
    }
}

#[test]
fn streaming_item_flushes_to_store_within_flush_interval() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(StreamingHoldProvider));
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_flush_every(Duration::from_millis(50));

    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Flush"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-flush", "go")).unwrap();
    let envs = recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(&env.op, Op::ItemAppend { .. })
    });
    let item_id = match &envs.last().unwrap().op {
        Op::ItemAppend { item_id, .. } => item_id.clone(),
        _ => unreachable!(),
    };

    // Wait for the periodic flush without fixed sleep: poll store with short deadline.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let item = engine.with_store(|s| s.item(&item_id)).unwrap().unwrap();
        if matches!(
            &item.kind,
            ItemKind::AssistantMessage { text, .. } if text == "flushed while streaming"
        ) {
            assert_eq!(item.status, ItemStatus::InProgress);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "streaming item was not flushed to store in time: {item:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    engine.shutdown();
}

#[test]
fn approval_allow_and_answering_finished_approval_returns_not_waiting() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Approve"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine
        .send(&thread.id, msg("m-ask", "ask bash\nsay approved ok"))
        .unwrap();

    let wait_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingApproval),
    );
    let approval_item_id = wait_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                assert_eq!(item.status, ItemStatus::InProgress);
                Some(item.id.clone())
            }
            _ => None,
        })
        .expect("approval item not emitted");

    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::WaitingApproval
    );

    engine
        .answer_approval(&thread.id, &approval_item_id, ApprovalChoice::AllowOnce)
        .unwrap();

    let rest = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    assert!(rest.iter().any(|e| matches!(
        &e.op,
        Op::ItemUpsert { item }
            if item.id == approval_item_id
                && item.status == ItemStatus::Completed
                && matches!(item.kind, ItemKind::Approval { decision: Some(ApprovalChoice::AllowOnce), .. })
    )));
    assert!(rest.iter().any(|e| matches!(
        &e.op,
        Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running
    )));

    // Answering the already-finished approval must return NotWaiting and change nothing.
    let cursor_before = engine.cursor();
    let err = engine
        .answer_approval(&thread.id, &approval_item_id, ApprovalChoice::Deny)
        .unwrap_err();
    assert!(matches!(err, EngineError::NotWaiting));
    assert_eq!(engine.cursor().seq, cursor_before.seq);

    let stored_approval = engine
        .with_store(|s| s.item(&approval_item_id))
        .unwrap()
        .unwrap();
    assert!(matches!(
        stored_approval.kind,
        ItemKind::Approval {
            decision: Some(ApprovalChoice::AllowOnce),
            ..
        }
    ));

    engine.shutdown();
}

#[test]
fn approval_deny_fails_turn_with_permission_class() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Deny"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine
        .send(&thread.id, msg("m-deny", "ask rm\nsay should not run"))
        .unwrap();

    let wait_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingApproval),
    );
    let approval_item_id = wait_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    engine
        .answer_approval(&thread.id, &approval_item_id, ApprovalChoice::Deny)
        .unwrap();

    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Failed),
    );

    let stored_thread = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_thread.state, ThreadState::Failed);
    assert_eq!(
        stored_thread.error.as_ref().map(|f| f.class),
        Some(FailureClass::Permission)
    );
    let stored_msg = engine.with_store(|s| s.message("m-deny")).unwrap().unwrap();
    assert_eq!(stored_msg.state, MessageState::Failed);

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    assert!(
        !items
            .iter()
            .any(|i| matches!(i.kind, ItemKind::AssistantMessage { .. }))
    );

    engine.shutdown();
}

#[test]
fn question_waits_for_input_and_echoes_answer() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine.create_thread(new_thread(&project.id, "Q")).unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine
        .send(&thread.id, msg("m-q", "question proceed?"))
        .unwrap();
    let wait_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingInput),
    );
    let question_id = wait_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item }
                if matches!(
                    &item.kind,
                    ItemKind::Question { prompt, choices, answer: None }
                        if prompt == "proceed?" && choices == &vec!["yes".to_owned(), "no".to_owned()]
                ) =>
            {
                Some(item.id.clone())
            }
            _ => None,
        })
        .expect("question item not found");

    engine
        .answer_question(&thread.id, &question_id, "yes")
        .unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    // Answering again returns NotWaiting.
    assert!(matches!(
        engine.answer_question(&thread.id, &question_id, "no"),
        Err(EngineError::NotWaiting)
    ));

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::Question { answer: Some(a), .. } if a == "yes" && i.status == ItemStatus::Completed
    )));
    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::AssistantMessage { text, .. } if text == "yes"
    )));

    engine.shutdown();
}

#[test]
fn queued_message_starts_after_completed_turn_and_pauses_after_failed_or_stopped() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Queue"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    // 1. After a completed turn, next queued message auto-starts.
    engine
        .send(&thread.id, msg("m-1", "question first?"))
        .unwrap();
    let wait_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingInput),
    );
    let q1_id = wait_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    let s2 = engine.send(&thread.id, msg("m-2", "say second")).unwrap();
    assert!(s2.queued);

    engine.answer_question(&thread.id, &q1_id, "yes").unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-2"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Completed
    );

    // 2. After a failed turn, queued messages do NOT auto-start until resume / remove_queued.
    engine
        .send(
            &thread.id,
            msg("m-3", "question fail-gate?\nfail usage-limit"),
        )
        .unwrap();
    let wait_envs2 = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingInput && t.turn == 3),
    );
    let q2_id = wait_envs2
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    assert!(
        engine
            .send(&thread.id, msg("m-4", "say drop-me"))
            .unwrap()
            .queued
    );
    assert!(
        engine
            .send(&thread.id, msg("m-5", "say resume-me"))
            .unwrap()
            .queued
    );

    engine.answer_question(&thread.id, &q2_id, "yes").unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Failed && t.turn == 3),
    );

    // Verify failure has resets_at and queued messages stay queued (turn stays 3).
    let failed_thread = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    let failure = failed_thread.error.expect("expected failure");
    assert_eq!(failure.class, FailureClass::UsageLimit);
    assert!(failure.resets_at.is_some());

    assert_eq!(
        sub.recv_timeout(Duration::from_millis(80)),
        Err(RecvTimeoutError::Timeout)
    );
    let queued = engine.with_store(|s| s.queued(&thread.id)).unwrap();
    assert_eq!(queued.len(), 2);
    assert_eq!(queued[0].id, "m-4");
    assert_eq!(queued[1].id, "m-5");

    // Remove m-4, then resume -> m-5 runs and clears error.
    engine.remove_queued(&thread.id, "m-4").unwrap();
    assert!(matches!(
        engine.remove_queued(&thread.id, "m-4"),
        Err(EngineError::NotFound)
    ));

    engine.resume(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 4),
    );
    let after_resume = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert!(after_resume.error.is_none());
    assert_eq!(
        engine
            .with_store(|s| s.message("m-5"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Completed
    );

    // 3. After a stopped turn, queued messages also stay queued until resume.
    engine.send(&thread.id, msg("m-6", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running && t.turn == 5),
    );
    assert!(
        engine
            .send(&thread.id, msg("m-7", "say after-stop"))
            .unwrap()
            .queued
    );
    engine.stop(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 5),
    );
    assert_eq!(
        sub.recv_timeout(Duration::from_millis(80)),
        Err(RecvTimeoutError::Timeout)
    );
    assert_eq!(
        engine.with_store(|s| s.queued(&thread.id)).unwrap().len(),
        1
    );

    engine.resume(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 6),
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-7"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Completed
    );

    engine.shutdown();
}

#[test]
fn stop_during_wait_and_approval_cancels_items_and_adds_stopped_notice() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Stop"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    // Stop during `wait`.
    engine.send(&thread.id, msg("m-wait", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running && t.turn == 1),
    );
    engine.stop(&thread.id).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    assert!(envs.iter().any(|e| matches!(
        &e.op,
        Op::ItemUpsert { item }
            if matches!(&item.kind, ItemKind::Notice { level: NoticeLevel::Info, code, .. } if code == "stopped")
    )));
    assert_eq!(
        engine
            .with_store(|s| s.message("m-wait"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Interrupted
    );

    // Stop during pending approval cancels the approval item and drops its Reply.
    engine.send(&thread.id, msg("m-ask", "ask bash")).unwrap();
    let wait_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingApproval),
    );
    let approval_id = wait_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    engine.stop(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
    );
    let cancelled_approval = engine
        .with_store(|s| s.item(&approval_id))
        .unwrap()
        .unwrap();
    assert_eq!(cancelled_approval.status, ItemStatus::Cancelled);

    engine.shutdown();
}

struct StubbornProvider {
    release: Arc<(Mutex<bool>, Condvar)>,
    finished: Arc<(Mutex<bool>, Condvar)>,
}

impl Provider for StubbornProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        sink.event(ProviderEvent::Started {
            key: "stuck".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: String::new(),
                truncated: false,
            },
        });
        // Completely ignore `stop` and wait for test gate.
        let (lock, cv) = &*self.release;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cv.wait(released).unwrap();
        }
        // Emit late events after the engine already gave up.
        sink.event(ProviderEvent::Title("Late Title".to_owned()));
        sink.event(ProviderEvent::Append {
            key: "stuck".to_owned(),
            field: AppendField::Text,
            chunk: "late-chunk".to_owned(),
        });
        sink.event(ProviderEvent::Started {
            key: "late-item".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: "should not appear".to_owned(),
                truncated: false,
            },
        });
        let (flock, fcv) = &*self.finished;
        *flock.lock().unwrap() = true;
        fcv.notify_all();
        TurnEnd::Completed
    }
}

#[test]
fn provider_ignoring_stop_is_ended_after_grace_and_late_events_ignored() {
    let tmp = tempdir().unwrap();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let finished = Arc::new((Mutex::new(false), Condvar::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(StubbornProvider {
            release: Arc::clone(&release),
            finished: Arc::clone(&finished),
        }),
    );

    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_stop_grace(Duration::from_millis(80));

    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine.create_thread(new_thread(&project.id, "")).unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine
        .send(&thread.id, msg("m-stuck", "ignore stop"))
        .unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ItemUpsert { item } if matches!(item.kind, ItemKind::AssistantMessage { .. })),
    );

    engine.stop(&thread.id).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    assert!(envs.iter().any(|e| matches!(
        &e.op,
        Op::ItemUpsert { item }
            if matches!(&item.kind, ItemKind::Notice { level: NoticeLevel::Info, code, .. } if code == "stopped")
    )));
    let cursor_after_grace = engine.cursor();

    // Release the stubborn provider so it fires late events and returns Completed.
    {
        let (lock, cv) = &*release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    {
        let (flock, fcv) = &*finished;
        let mut done = flock.lock().unwrap();
        while !*done {
            let (guard, res) = fcv.wait_timeout(done, WAIT_TIMEOUT).unwrap();
            assert!(!res.timed_out(), "stubborn provider did not finish");
            done = guard;
        }
    }

    // Give a brief window for any stray return handling; nothing may be emitted or stored.
    assert_eq!(
        sub.recv_timeout(Duration::from_millis(80)),
        Err(RecvTimeoutError::Timeout)
    );
    assert_eq!(engine.cursor().seq, cursor_after_grace.seq);

    let stored_thread = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    // First turn took the fallback title; late ProviderEvent::Title after grace was ignored.
    assert_eq!(stored_thread.title, "ignore stop");
    assert_eq!(stored_thread.state, ThreadState::Idle);
    assert_eq!(
        engine
            .with_store(|s| s.message("m-stuck"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Interrupted
    );
    let items = engine
        .with_store(|s| s.items(&thread.id, None, 20))
        .unwrap();
    assert!(
        items
            .iter()
            .any(|i| matches!(i.kind, ItemKind::AssistantMessage { ref text, .. } if text.is_empty() && i.status == ItemStatus::Cancelled))
    );
    assert!(
        !items
            .iter()
            .any(|i| matches!(i.kind, ItemKind::AssistantMessage { ref text, .. } if text == "should not appear"))
    );

    engine.shutdown();
}

#[test]
fn recovery_after_dropping_engine_mid_turn() {
    let tmp = tempdir().unwrap();

    let (thread_id, approval_item_id) = {
        let engine1 = new_engine(tmp.path());
        let project = engine1.add_project(tmp.path()).unwrap();
        let thread = engine1
            .create_thread(new_thread(&project.id, "Crash"))
            .unwrap();
        let sub = engine1.subscribe(Caller::Desktop);

        engine1
            .send(&thread.id, msg("m-started", "ask bash"))
            .unwrap();
        let envs = recv_until(
            &sub,
            WAIT_TIMEOUT,
            |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingApproval),
        );
        let approval_id = envs
            .iter()
            .find_map(|e| match &e.op {
                Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                    Some(item.id.clone())
                }
                _ => None,
            })
            .expect("approval item");
        assert!(
            engine1
                .send(&thread.id, msg("m-queued", "say after crash"))
                .unwrap()
                .queued
        );

        // Simulate crash: drop engine1 WITHOUT calling shutdown().
        drop(sub);
        drop(engine1);
        (thread.id, approval_id)
    };

    // A new engine on the same store recovers the mid-turn thread and runs nothing by itself.
    let engine2 =
        rights::allowing(Engine::new(reopen::store(tmp.path()), fake_providers()).unwrap());
    let recovered = engine2
        .with_store(|s| s.thread(&thread_id))
        .unwrap()
        .unwrap();
    assert_eq!(recovered.state, ThreadState::Interrupted);
    assert_eq!(recovered.turn, 1);

    let recovered_approval = engine2
        .with_store(|s| s.item(&approval_item_id))
        .unwrap()
        .unwrap();
    assert_eq!(recovered_approval.status, ItemStatus::Cancelled);

    let m_started = engine2
        .with_store(|s| s.message("m-started"))
        .unwrap()
        .unwrap();
    assert_eq!(m_started.state, MessageState::Interrupted);

    let queued = engine2.with_store(|s| s.queued(&thread_id)).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].id, "m-queued");

    let sub2 = engine2.subscribe(Caller::Desktop);
    assert_eq!(
        sub2.recv_timeout(Duration::from_millis(80)),
        Err(RecvTimeoutError::Timeout)
    );

    // `resume` runs ONLY the queued message; the started message is never sent again.
    engine2.resume(&thread_id).unwrap();
    recv_until(
        &sub2,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread_id && t.state == ThreadState::Idle && t.turn == 2),
    );

    assert_eq!(
        engine2
            .with_store(|s| s.message("m-started"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Interrupted
    );
    assert_eq!(
        engine2
            .with_store(|s| s.message("m-queued"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Completed
    );

    let items = engine2
        .with_store(|s| s.items(&thread_id, None, 20))
        .unwrap();
    let user_msgs: Vec<&str> = items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::UserMessage {
                client_msg_id: Some(id),
                ..
            } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(user_msgs, vec!["m-started", "m-queued"]);

    engine2.shutdown();
}

#[test]
fn remove_thread_stops_running_turn_then_removes_and_emits_thread_remove() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Remove"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-wait", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );

    engine.remove_thread(&thread.id).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadRemove { id } if id == &thread.id),
    );
    assert!(matches!(
        envs.last().unwrap().op,
        Op::ThreadRemove { ref id } if id == &thread.id
    ));
    assert!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sub.recv_timeout(Duration::from_millis(80)),
        Err(RecvTimeoutError::Timeout)
    );

    engine.shutdown();
}

struct ShutdownSpyProvider {
    inner: FakeProvider,
    shutdown_called: Arc<AtomicBool>,
}

impl Provider for ShutdownSpyProvider {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.inner.run_turn(request, sink, stop)
    }

    fn shutdown(&self) {
        self.shutdown_called.store(true, Ordering::SeqCst);
    }
}

#[test]
fn shutdown_stops_running_turns_calls_provider_shutdown_and_releases_store() {
    let tmp = tempdir().unwrap();
    let shutdown_called = Arc::new(AtomicBool::new(false));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(ShutdownSpyProvider {
            inner: FakeProvider::new(Duration::from_millis(5)),
            shutdown_called: Arc::clone(&shutdown_called),
        }),
    );

    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Shut"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-wait", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );

    // Keep `engine` alive while shutting down to verify `shutdown` releases the store itself.
    engine.shutdown();
    assert!(shutdown_called.load(Ordering::SeqCst));

    // Reopening the store while `engine` Arc is still alive proves `owner.lock` was released.
    let reopened = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let stored = reopened.thread(&thread.id).unwrap().unwrap();
    assert_eq!(stored.state, ThreadState::Idle);
    assert_eq!(
        reopened.message("m-wait").unwrap().unwrap().state,
        MessageState::Interrupted
    );
    drop(engine);
}

static ACTIVITY_NOW: AtomicI64 = AtomicI64::new(1_750_000_000_000);

fn activity_clock() -> i64 {
    ACTIVITY_NOW.load(Ordering::SeqCst)
}

#[test]
fn activity_time_updates_on_lifecycle_and_not_on_update_thread() {
    let tmp = tempdir().unwrap();
    ACTIVITY_NOW.store(1_000, Ordering::SeqCst);
    let store = Store::open_with(tmp.path(), LockBy::Cli, activity_clock).unwrap();
    let engine = rights::allowing(Engine::new(store, fake_providers()).unwrap());

    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Orig"))
        .unwrap();
    assert_eq!(thread.updated_at, 1_000);

    // `update_thread` (title, pinned, archived, unread) MUST leave updated_at alone.
    ACTIVITY_NOW.store(2_000, Ordering::SeqCst);
    let patched = engine
        .update_thread(
            &thread.id,
            ThreadPatch {
                title: Some("Renamed".to_owned()),
                pinned: Some(true),
                archived: Some(false),
                unread: Some(true),
                not_for_phones: None,
            },
        )
        .unwrap();
    assert_eq!(patched.title, "Renamed");
    assert!(patched.pinned);
    assert!(patched.unread);
    assert_eq!(patched.updated_at, 1_000);
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .updated_at,
        1_000
    );

    let sub = engine.subscribe(Caller::Desktop);

    // Starting a turn updates updated_at to 3_000.
    ACTIVITY_NOW.store(3_000, Ordering::SeqCst);
    engine
        .send(&thread.id, msg("m-1", "question hold?"))
        .unwrap();
    let start_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingInput),
    );
    let q_id = start_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .updated_at,
        3_000
    );

    // Queueing a message updates updated_at to 4_000.
    ACTIVITY_NOW.store(4_000, Ordering::SeqCst);
    assert!(
        engine
            .send(&thread.id, msg("m-2", "say next"))
            .unwrap()
            .queued
    );
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .updated_at,
        4_000
    );

    // Answering question changes state back to Running (5_000), then turn ends.
    ACTIVITY_NOW.store(5_000, Ordering::SeqCst);
    engine.answer_question(&thread.id, &q_id, "yes").unwrap();
    let end_envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
    );
    assert!(end_envs.iter().any(|e| matches!(
        &e.op,
        Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running && t.updated_at == 5_000
    )));
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .updated_at,
        5_000
    );

    engine.shutdown();
}

struct CaptureRequestProvider {
    captured: Arc<Mutex<Option<TurnRequest>>>,
}

impl Provider for CaptureRequestProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent: Agent::Claude,
            access: vec![AccessOffer {
                mode: AccessMode::Ask,
                by: Enforcer::None,
            }],
            images: true,
            image_max_bytes: 10 * 1024 * 1024,
            questions: false,
            interrupt: true,
            steer: false,
            resume: false,
            import: false,
            accounts: false,
        }
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, request: &TurnRequest, _sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        *self.captured.lock().unwrap() = Some(request.clone());
        TurnEnd::Completed
    }
}

#[test]
fn turn_request_carries_folder_options_and_attachment_files_and_missing_provider_errors() {
    let tmp = tempdir().unwrap();
    let captured = Arc::new(Mutex::new(None));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(CaptureRequestProvider {
            captured: Arc::clone(&captured),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    let folder = tmp.path().join("my-repo");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap();

    // Unregistered agent returns NoProvider.
    let mut codex_thread = new_thread(&project.id, "Codex");
    codex_thread.agent = Agent::Codex;
    assert!(matches!(
        engine.create_thread(codex_thread),
        Err(EngineError::NoProvider)
    ));

    let thread = engine
        .create_thread(new_thread(&project.id, "Files"))
        .unwrap();
    let att = engine
        .with_store(|s| s.add_attachment(&thread.id, "spec.png", "image/png", b"pngdata"))
        .unwrap();
    let expected_path = engine.with_store(|s| s.attachment_path(&att.id)).unwrap();

    let sub = engine.subscribe(Caller::Desktop);
    let override_opts = TurnOptions {
        model: Some("custom-model".to_owned()),
        effort: Some("high".to_owned()),
        access: AccessMode::Full,
    };
    engine
        .send(
            &thread.id,
            NewMessage {
                id: "m-files".to_owned(),
                text: "look at this".to_owned(),
                attachments: vec![att.id.clone()],
                options: Some(override_opts.clone()),
                device: None,
            },
        )
        .unwrap();

    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    let req = captured.lock().unwrap().clone().expect("request captured");
    // The folder as it was resolved and checked when the turn started.
    assert_eq!(req.folder, real_path(&folder).unwrap());
    assert_eq!(req.text, "look at this");
    assert_eq!(req.options, override_opts);
    assert_eq!(req.files.len(), 1);
    assert_eq!(req.files[0].path, expected_path);
    assert_eq!(req.files[0].name, "spec.png");
    assert_eq!(req.files[0].mime, "image/png");

    engine.shutdown();
}

struct UnansweredApprovalProvider {
    dropped_without_answer: Arc<AtomicBool>,
}

impl Provider for UnansweredApprovalProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let (reply, rx) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "orphan-approval".to_owned(),
            tool: "bash".to_owned(),
            detail: "Never waited on".to_owned(),
            diffs: vec![],
            options: vec![relay_agents::model::ApprovalOption {
                id: "allow-once".to_owned(),
                choice: ApprovalChoice::AllowOnce,
            }],
            reply,
        });
        let flag = Arc::clone(&self.dropped_without_answer);
        std::thread::spawn(move || {
            if rx.recv().is_none() {
                flag.store(true, Ordering::SeqCst);
            }
        });
        TurnEnd::Completed
    }
}

#[test]
fn unanswered_approval_is_cancelled_and_reply_dropped_at_turn_end() {
    let tmp = tempdir().unwrap();
    let dropped_flag = Arc::new(AtomicBool::new(false));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(UnansweredApprovalProvider {
            dropped_without_answer: Arc::clone(&dropped_flag),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Orphan"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-orphan", "go")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    let approval = items
        .iter()
        .find(|i| matches!(i.kind, ItemKind::Approval { .. }))
        .unwrap();
    assert_eq!(approval.status, ItemStatus::Cancelled);

    let deadline = Instant::now() + WAIT_TIMEOUT;
    while !dropped_flag.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "Reply was not dropped at turn end"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    engine.shutdown();
}

#[test]
fn removing_last_queued_message_of_queued_thread_returns_it_to_idle() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();

    let mut threads = Vec::new();
    for i in 0..5 {
        threads.push(
            engine
                .create_thread(new_thread(&project.id, &format!("Q{i}")))
                .unwrap(),
        );
    }
    let sub = engine.subscribe(Caller::Desktop);

    for (i, t) in threads.iter().take(4).enumerate() {
        engine
            .send(&t.id, msg(&format!("busy-{i}"), "wait"))
            .unwrap();
    }
    let mut running = 0usize;
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        if matches!(&env.op, Op::ThreadUpsert { thread } if thread.state == ThreadState::Running) {
            running += 1;
        }
        running == 4
    });

    let sent = engine
        .send(&threads[4].id, msg("m-cancel-queued", "say never"))
        .unwrap();
    assert!(sent.queued);
    assert_eq!(
        engine
            .with_store(|s| s.thread(&threads[4].id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::Queued
    );

    engine
        .remove_queued(&threads[4].id, "m-cancel-queued")
        .unwrap();
    assert_eq!(
        engine
            .with_store(|s| s.thread(&threads[4].id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::Idle
    );

    engine.shutdown();
}

struct ApprovalSafetyProvider {
    answers: Arc<Mutex<Vec<Option<relay_agents::provider::ApprovalAnswer>>>>,
}

impl Provider for ApprovalSafetyProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let options = || {
            vec![
                relay_agents::model::ApprovalOption {
                    id: "accept".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "decline".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ]
        };

        // 1. Empty after trimming -> engine must deny automatically without showing a card.
        let (reply_empty, rx_empty) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr-empty".to_owned(),
            tool: "Shell".to_owned(),
            detail: "   \t\n   ".to_owned(),
            diffs: vec![],
            options: options(),
            reply: reply_empty,
        });
        let ans_empty = rx_empty.recv();
        self.answers.lock().unwrap().push(ans_empty);

        // 2. Over-long detail (> engine::MAX_APPROVAL_SHOWN bytes) -> engine must deny
        //    automatically.
        let (reply_long, rx_long) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr-long".to_owned(),
            tool: "Shell".to_owned(),
            detail: "x".repeat(relay_agents::engine::MAX_APPROVAL_SHOWN + 1),
            diffs: vec![],
            options: options(),
            reply: reply_long,
        });
        let ans_long = rx_long.recv();
        self.answers.lock().unwrap().push(ans_long);

        // 3. Valid detail containing hidden control & bidirectional override characters ->
        //    must be shown with control characters escaped via approval::visible.
        let (reply_bidi, rx_bidi) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr-bidi".to_owned(),
            tool: "Shell".to_owned(),
            detail: "echo ok\u{202E}rm -rf /\x07\u{2066}".to_owned(),
            diffs: vec![],
            options: options(),
            reply: reply_bidi,
        });
        let ans_bidi = rx_bidi.recv();
        self.answers.lock().unwrap().push(ans_bidi);

        // Turn continues after the refused approvals and finishes normally.
        sink.event(ProviderEvent::Started {
            key: "msg-after".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: "Turn kept going.".to_owned(),
                truncated: false,
            },
        });
        sink.event(ProviderEvent::Updated {
            key: "msg-after".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: "Turn kept going.".to_owned(),
                truncated: false,
            },
            status: ItemStatus::Completed,
        });
        TurnEnd::Completed
    }
}

#[test]
fn approval_safety_escapes_control_chars_and_auto_denies_empty_or_overlong_details() {
    let tmp = tempdir().unwrap();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(ApprovalSafetyProvider {
            answers: Arc::clone(&answers),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Safety"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-safety", "go")).unwrap();

    // Only the third approval (escaped bidi/control chars) must appear as an Approval card.
    let events = recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. })
        )
    });
    let Op::ItemUpsert {
        item: approval_item,
    } = events.into_iter().last().unwrap().op
    else {
        unreachable!();
    };
    let ItemKind::Approval { detail, .. } = &approval_item.kind else {
        unreachable!();
    };
    assert_eq!(detail, r"echo ok\u{202E}rm -rf /\u{0007}\u{2066}");
    assert!(!detail.contains('\u{202E}'));
    assert!(!detail.contains('\u{2066}'));
    assert!(!detail.contains('\x07'));

    engine
        .answer_approval(&thread.id, &approval_item.id, ApprovalChoice::AllowOnce)
        .unwrap();

    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 20))
        .unwrap();
    let approval_cards: Vec<_> = items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Approval { .. }))
        .collect();
    assert_eq!(
        approval_cards.len(),
        1,
        "empty and over-long approvals must never produce approval cards"
    );

    let notices: Vec<_> = items
        .iter()
        .filter(|i| {
            matches!(
                &i.kind,
                ItemKind::Notice {
                    level: NoticeLevel::Warning,
                    code,
                    text,
                } if code == "approval-not-shown" && !text.trim().is_empty()
            )
        })
        .collect();
    assert_eq!(
        notices.len(),
        2,
        "expected two warning notices with code approval-not-shown"
    );

    assert!(items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::AssistantMessage { text, .. } if text == "Turn kept going."
    )));

    let recorded = answers.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    assert_eq!(
        recorded[0],
        Some(relay_agents::provider::ApprovalAnswer {
            option_id: "decline".to_owned(),
            choice: ApprovalChoice::Deny,
        })
    );
    assert_eq!(
        recorded[1],
        Some(relay_agents::provider::ApprovalAnswer {
            option_id: "decline".to_owned(),
            choice: ApprovalChoice::Deny,
        })
    );
    assert_eq!(
        recorded[2],
        Some(relay_agents::provider::ApprovalAnswer {
            option_id: "accept".to_owned(),
            choice: ApprovalChoice::AllowOnce,
        })
    );

    engine.shutdown();
}

/// Sends approvals with diffs: one of 60 KiB (asked), one of 70 KiB (refused), one with nothing
/// (refused), one with hidden characters and a tab in a diff (asked), and one exactly at the
/// limit that the turn leaves waiting when it ends.
struct DiffApprovalProvider {
    answers: Arc<Mutex<Vec<Option<relay_agents::provider::ApprovalAnswer>>>>,
}

fn sized_diff(path: &str, bytes: usize) -> FileDiff {
    let line = "+0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
    let mut patch = String::with_capacity(bytes);
    while patch.len() + line.len() <= bytes {
        patch.push_str(line);
    }
    patch.push_str(&"y".repeat(bytes - patch.len()));
    FileDiff {
        path: path.to_owned(),
        patch,
        added: 1,
        removed: 0,
        exact: false,
    }
}

impl Provider for DiffApprovalProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let options = || {
            vec![
                relay_agents::model::ApprovalOption {
                    id: "accept".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "decline".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ]
        };
        let ask = |key: &str, detail: String, diffs: Vec<FileDiff>, wait: bool| {
            let (reply, rx) = relay_agents::provider::Reply::pair();
            sink.event(ProviderEvent::Approval {
                key: key.to_owned(),
                tool: "Edit".to_owned(),
                detail,
                diffs,
                options: options(),
                reply,
            });
            if wait {
                let answer = rx.recv();
                self.answers.lock().unwrap().push(answer);
            }
        };
        // 20 KiB of text and two diffs of 20 KiB together with their paths: 60 KiB.
        let kib = 1024;
        ask(
            "apr-60",
            "d".repeat(20 * kib),
            vec![
                sized_diff("a.txt", 20 * kib - "a.txt".len()),
                sized_diff("b.txt", 20 * kib - "b.txt".len()),
            ],
            true,
        );
        ask(
            "apr-70",
            "d".repeat(30 * kib),
            vec![
                sized_diff("a.txt", 20 * kib - "a.txt".len()),
                sized_diff("b.txt", 20 * kib - "b.txt".len()),
            ],
            true,
        );
        ask("apr-nothing", String::new(), Vec::new(), true);
        ask(
            "apr-hidden",
            "{}".to_owned(),
            vec![FileDiff {
                path: "ev\u{202E}il.txt".to_owned(),
                patch: "--- /dev/null\n+++ b/x\n@@ -0,0 +1,1 @@\n+a\tb\u{0007}\r\n".to_owned(),
                added: 1,
                removed: 0,
                exact: false,
            }],
            true,
        );
        // Exactly the limit: shown, and left waiting when the turn ends.
        let detail = "e".repeat(1000);
        let rest = relay_agents::engine::MAX_APPROVAL_SHOWN - detail.len() - "edge.txt".len();
        ask(
            "apr-edge",
            detail,
            vec![sized_diff("edge.txt", rest)],
            false,
        );
        TurnEnd::Completed
    }
}

#[test]
fn an_approval_is_shown_whole_up_to_its_limit_and_refused_past_it() {
    let tmp = tempdir().unwrap();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(DiffApprovalProvider {
            answers: Arc::clone(&answers),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Diffs"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    engine.send(&thread.id, msg("m-diffs", "go")).unwrap();

    let next_approval = |sub: &Subscription| {
        let events = recv_until(sub, WAIT_TIMEOUT, |env| {
            matches!(&env.op, Op::ItemUpsert { item }
                if item.status == ItemStatus::InProgress
                    && matches!(item.kind, ItemKind::Approval { decision: None, .. }))
        });
        let Op::ItemUpsert { item } = events.into_iter().last().unwrap().op else {
            unreachable!();
        };
        item
    };

    // 60 KiB: asked, whole.
    let first = next_approval(&sub);
    let ItemKind::Approval { detail, diffs, .. } = &first.kind else {
        unreachable!();
    };
    assert_eq!(detail.len(), 20 * 1024);
    assert_eq!(diffs.len(), 2);
    assert_eq!(
        detail.len()
            + diffs
                .iter()
                .map(|d| d.path.len() + d.patch.len())
                .sum::<usize>(),
        60 * 1024
    );
    engine
        .answer_approval(&thread.id, &first.id, ApprovalChoice::AllowOnce)
        .unwrap();

    // 70 KiB and nothing at all are refused without a card; the next card is the hidden one.
    let hidden = next_approval(&sub);
    let ItemKind::Approval { diffs, .. } = &hidden.kind else {
        unreachable!();
    };
    assert_eq!(diffs[0].path, r"ev\u{202E}il.txt");
    assert_eq!(
        diffs[0].patch,
        "--- /dev/null\n+++ b/x\n@@ -0,0 +1,1 @@\n+a⇥b\\u{0007}\\u{000D}\n"
    );
    // Nothing hidden is left in what is shown.
    assert!(!diffs[0].patch.chars().any(|c| c.is_control() && c != '\n'));
    engine
        .answer_approval(&thread.id, &hidden.id, ApprovalChoice::Deny)
        .unwrap();

    // Exactly at the limit: reaches the stream byte for byte.
    let edge = next_approval(&sub);
    let ItemKind::Approval {
        detail: edge_detail,
        diffs: edge_diffs,
        ..
    } = &edge.kind
    else {
        unreachable!();
    };
    assert_eq!(edge_detail, &"e".repeat(1000));
    let expected = sized_diff(
        "edge.txt",
        relay_agents::engine::MAX_APPROVAL_SHOWN - 1000 - "edge.txt".len(),
    );
    assert_eq!(edge_diffs, &vec![expected.clone()]);

    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 50))
        .unwrap();
    let cards: Vec<_> = items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Approval { .. }))
        .collect();
    assert_eq!(cards.len(), 3, "only the three that fit are cards");
    // The one the turn left waiting is cancelled, and still shows all it asked, byte for byte.
    let stored_edge = cards.iter().find(|i| i.id == edge.id).unwrap();
    assert_eq!(stored_edge.status, ItemStatus::Cancelled);
    assert!(matches!(
        &stored_edge.kind,
        ItemKind::Approval { detail, diffs, decision: None, .. }
            if detail == edge_detail && diffs == &vec![expected.clone()]
    ));
    let stored_first = cards.iter().find(|i| i.id == first.id).unwrap();
    assert_eq!(stored_first.kind, {
        let mut kind = first.kind.clone();
        if let ItemKind::Approval { decision, .. } = &mut kind {
            *decision = Some(ApprovalChoice::AllowOnce);
        }
        kind
    });

    let notices: Vec<&str> = items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::Notice { code, text, .. } if code == "approval-not-shown" => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect();
    // One sentence for the action too large to show, another for the one with nothing to show.
    assert_eq!(
        notices,
        vec![
            "The agent asked to do something too large to show in full, so Relay refused it without asking. Choose \u{201c}Can edit\u{201d} for a message to let it make large changes without asking.",
            "The agent asked for permission without saying what for, so Relay refused it without asking.",
        ]
    );

    let recorded = answers.lock().unwrap();
    let choices: Vec<_> = recorded
        .iter()
        .map(|a| a.as_ref().map(|a| (a.option_id.as_str(), a.choice)))
        .collect();
    assert_eq!(
        choices,
        vec![
            Some(("accept", ApprovalChoice::AllowOnce)),
            Some(("decline", ApprovalChoice::Deny)),
            Some(("decline", ApprovalChoice::Deny)),
            Some(("decline", ApprovalChoice::Deny)),
        ]
    );

    engine.shutdown();
}

struct ChangingModelsProvider {
    responses: Mutex<std::collections::VecDeque<Vec<Model>>>,
    calls: Arc<AtomicI64>,
}

impl Provider for ChangingModelsProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default()
    }

    fn run_turn(&self, _request: &TurnRequest, _sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        TurnEnd::Completed
    }
}

#[test]
fn model_cache_skips_empty_answers_and_refreshes_after_ttl() {
    assert_eq!(MODELS_CACHE_TTL, Duration::from_secs(10 * 60));

    let model = |id: &str| Model {
        id: id.to_owned(),
        name: id.to_owned(),
        note: None,
        efforts: vec![],
        default_effort: None,
        is_default: true,
        variants: vec![],
        ..Model::default()
    };

    let calls = Arc::new(AtomicI64::new(0));
    let provider = Arc::new(ChangingModelsProvider {
        responses: Mutex::new(std::collections::VecDeque::from([
            vec![],
            vec![model("m-v1")],
            vec![model("m-v2")],
        ])),
        calls: Arc::clone(&calls),
    });

    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, provider);
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_models_ttl(Duration::from_millis(60));

    // 1. Empty answer is returned and NOT cached.
    let r1 = engine
        .call(
            &Caller::Desktop,
            "models.get",
            serde_json::json!({ "agent": "claude" }),
        )
        .unwrap();
    assert_eq!(r1["models"], serde_json::json!([]));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 2. Immediate next call asks the provider again because the empty answer was not kept.
    let r2 = engine
        .call(
            &Caller::Desktop,
            "models.get",
            serde_json::json!({ "agent": "claude" }),
        )
        .unwrap();
    assert_eq!(r2["models"][0]["id"], "m-v1");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // 3. Within TTL, the kept non-empty list is served from cache.
    let r3 = engine
        .call(
            &Caller::Desktop,
            "models.get",
            serde_json::json!({ "agent": "claude" }),
        )
        .unwrap();
    assert_eq!(r3["models"][0]["id"], "m-v1");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // 4. After TTL expires, the provider is asked again and the new list replaces the old one.
    std::thread::sleep(Duration::from_millis(90));
    let r4 = engine
        .call(
            &Caller::Desktop,
            "models.get",
            serde_json::json!({ "agent": "claude" }),
        )
        .unwrap();
    assert_eq!(r4["models"][0]["id"], "m-v2");
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // 5. The refreshed list is cached again until the next TTL expiry.
    let r5 = engine
        .call(
            &Caller::Desktop,
            "models.get",
            serde_json::json!({ "agent": "claude" }),
        )
        .unwrap();
    assert_eq!(r5["models"][0]["id"], "m-v2");
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    engine.shutdown();
}

/// Lists an account's own model, nothing while that account is `busy`, and without an account what
/// every account takes.
struct BusyAccountProvider {
    busy: Arc<AtomicBool>,
}

impl Provider for BusyAccountProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        let id = match account_id {
            Some(_) if self.busy.load(Ordering::SeqCst) => return Vec::new(),
            Some(_) => "own",
            None => "short",
        };
        vec![Model {
            id: id.to_owned(),
            name: id.to_owned(),
            note: None,
            efforts: vec!["high".to_owned()],
            default_effort: None,
            is_default: false,
            variants: vec![],
            ..Model::default()
        }]
    }

    fn run_turn(&self, _request: &TurnRequest, _sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        TurnEnd::Completed
    }
}

#[test]
fn an_account_that_cannot_be_read_now_is_offered_what_every_account_takes_until_it_can() {
    let tmp = tempdir().unwrap();
    let busy = Arc::new(AtomicBool::new(true));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(BusyAccountProvider {
            busy: Arc::clone(&busy),
        }),
    );
    let store = Store::open(&tmp.path().join("store"), LockBy::Cli).unwrap();
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let listed = || {
        let params = serde_json::json!({ "agent": "claude", "accountId": "acct-1" });
        let answer = engine.call(&Caller::Desktop, "models.get", params).unwrap();
        answer["models"][0]["id"].as_str().unwrap().to_owned()
    };
    assert_eq!(listed(), "short");
    // Never kept for the account: its own list is read as soon as it can be, and that one is.
    busy.store(false, Ordering::SeqCst);
    assert_eq!(listed(), "own");
    busy.store(true, Ordering::SeqCst);
    assert_eq!(listed(), "own");
    engine.shutdown();
}

/// Lists models none of which is the default, and says at the start of each turn which one it
/// chose by itself.
struct OwnModelProvider {
    chosen: Arc<Mutex<&'static str>>,
}

impl Provider for OwnModelProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        let model = |id: &str, variants: Vec<ModelVariant>| Model {
            id: id.to_owned(),
            name: id.to_owned(),
            note: None,
            efforts: variants.iter().map(|v| v.effort.clone()).collect(),
            default_effort: None,
            is_default: false,
            variants,
            ..Model::default()
        };
        let level = |effort: &str| ModelVariant {
            effort: effort.to_owned(),
            id: format!("deep-{effort}"),
        };
        vec![
            model("quick", vec![]),
            model("deep", vec![level("low"), level("high")]),
        ]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        sink.event(ProviderEvent::DefaultModel(
            (*self.chosen.lock().unwrap()).to_owned(),
        ));
        TurnEnd::Completed
    }
}

#[test]
fn the_model_an_agent_chose_by_itself_is_marked_in_its_list_for_its_account_and_kept() {
    let tmp = tempdir().unwrap();
    let chosen = Arc::new(Mutex::new("quick"));
    let engine_on = |dir: &Path| {
        let provider = OwnModelProvider {
            chosen: Arc::clone(&chosen),
        };
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(Agent::Claude, Arc::new(provider));
        let store = Store::open(dir, LockBy::Cli).unwrap();
        rights::allowing(Engine::new(store, providers).unwrap())
    };
    let marked = |engine: &Engine, account: Option<&str>| -> Vec<(String, Option<String>)> {
        let mut params = serde_json::json!({ "agent": "claude" });
        if let Some(account) = account {
            params["accountId"] = account.into();
        }
        let answer = engine.call(&Caller::Desktop, "models.get", params).unwrap();
        let models: Vec<Model> = serde_json::from_value(answer["models"].clone()).unwrap();
        models
            .into_iter()
            .filter(|m| m.is_default)
            .map(|m| (m.id, m.default_effort))
            .collect()
    };

    let engine = engine_on(&tmp.path().join("store"));
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Own"))
        .unwrap();
    // Read, and so held, before the agent says anything.
    assert_eq!(marked(&engine, None), vec![]);

    let sub = engine.subscribe(Caller::Desktop);
    let run =
        |id: &str| -> usize {
            engine.send(&thread.id, msg(id, "go")).unwrap();
            recv_until(&sub, WAIT_TIMEOUT, |env| {
            matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle)
        })
        .iter()
        .filter(|env| env.op == Op::AgentsChanged)
        .count()
        };
    // The pages are told once, and the list held is let go of.
    assert_eq!(run("m-1"), 1);
    assert_eq!(marked(&engine, None), vec![("quick".to_owned(), None)]);
    assert_eq!(run("m-2"), 0);
    // Another choice; by a level, where the level is part of the model's name.
    *chosen.lock().unwrap() = "deep-high";
    assert_eq!(run("m-3"), 1);
    let deep = vec![("deep".to_owned(), Some("high".to_owned()))];
    assert_eq!(marked(&engine, None), deep);
    // It was the choice of a session without an account, and says nothing of one with an account.
    assert_eq!(marked(&engine, Some("acct-1")), vec![]);
    // What is no model's name is not kept.
    *chosen.lock().unwrap() = "--flag";
    assert_eq!(run("m-4"), 0);
    engine.shutdown();

    let engine = engine_on(&tmp.path().join("store"));
    assert_eq!(marked(&engine, None), deep);
    engine.shutdown();
}

#[test]
fn a_project_whose_folder_went_away_says_so_until_it_is_back() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(&tmp.path().join("store"));
    let folder = tmp.path().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap();
    assert!(!project.missing);
    let missing = || {
        let state = engine
            .call(&Caller::Desktop, "state.get", serde_json::json!({}))
            .unwrap();
        // Said only when it is so: a page without the field reads a project as it did.
        state["projects"][0].get("missing").cloned()
    };
    assert_eq!(missing(), None);

    std::fs::remove_dir(&folder).unwrap();
    // Phone access goes by the last look: closing it never waits for a disk that does not answer.
    assert!(!engine.set_project_phone(&project.id, true).unwrap().missing);
    assert!(
        !engine
            .set_project_phone(&project.id, false)
            .unwrap()
            .missing
    );
    assert_eq!(missing(), Some(serde_json::json!(true)));
    // A project that changes meanwhile does not lose the mark.
    assert!(engine.set_project_phone(&project.id, true).unwrap().missing);
    assert!(
        engine
            .set_project_phone(&project.id, false)
            .unwrap()
            .missing
    );

    std::fs::create_dir(&folder).unwrap();
    assert_eq!(missing(), None);
    engine.shutdown();
}

struct WithdrawSingleProvider {
    withdraw_gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
    finish_gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
    reply_dropped: Arc<AtomicBool>,
}

impl Provider for WithdrawSingleProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let (reply, rx) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr-1".to_owned(),
            tool: "Bash".to_owned(),
            detail: "echo wait".to_owned(),
            diffs: vec![],
            options: vec![
                relay_agents::model::ApprovalOption {
                    id: "allow".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "deny".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ],
            reply,
        });

        let (lock, cv) = &*self.withdraw_gate;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
        drop(ready);

        // Unknown key must be ignored.
        sink.event(ProviderEvent::ApprovalWithdrawn {
            key: "unknown-key".to_owned(),
        });
        // Withdraw the pending approval.
        sink.event(ProviderEvent::ApprovalWithdrawn {
            key: "apr-1".to_owned(),
        });
        if rx.recv().is_none() {
            self.reply_dropped.store(true, Ordering::SeqCst);
        }

        let (lock, cv) = &*self.finish_gate;
        let mut done = lock.lock().unwrap();
        while !*done {
            done = cv.wait(done).unwrap();
        }
        TurnEnd::Completed
    }
}

#[test]
fn withdrawn_approval_cancels_item_returns_thread_to_running_and_refuses_late_answer() {
    let tmp = tempdir().unwrap();
    let withdraw_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let finish_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let reply_dropped = Arc::new(AtomicBool::new(false));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(WithdrawSingleProvider {
            withdraw_gate: Arc::clone(&withdraw_gate),
            finish_gate: Arc::clone(&finish_gate),
            reply_dropped: Arc::clone(&reply_dropped),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Withdraw One"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-w1", "go")).unwrap();

    // Wait until approval is shown and thread enters WaitingApproval.
    let opened = recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::WaitingApproval
        )
    });
    let apr_id = opened
        .iter()
        .find_map(|env| match &env.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    // Let provider withdraw the approval.
    {
        let (lock, cv) = &*withdraw_gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    // Item becomes Cancelled (with decision: None) and thread returns to Running.
    let after_withdraw = recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Running
        )
    });
    assert!(after_withdraw.iter().any(|env| matches!(
        &env.op,
        Op::ItemUpsert { item }
            if item.id == apr_id
                && item.status == ItemStatus::Cancelled
                && matches!(item.kind, ItemKind::Approval { decision: None, .. })
    )));

    // Reply was dropped.
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while !reply_dropped.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "reply was not dropped on withdraw"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // Stored item and thread reflect Cancelled + Running.
    let stored_thread = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_thread.state, ThreadState::Running);
    let stored_items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    let stored_apr = stored_items.iter().find(|i| i.id == apr_id).unwrap();
    assert_eq!(stored_apr.status, ItemStatus::Cancelled);
    assert!(matches!(
        stored_apr.kind,
        ItemKind::Approval { decision: None, .. }
    ));

    // Late answer is refused just like any closed approval.
    let late = engine.answer_approval(&thread.id, &apr_id, ApprovalChoice::AllowOnce);
    assert!(matches!(late, Err(EngineError::NotWaiting)), "{late:?}");

    // Let turn complete.
    {
        let (lock, cv) = &*finish_gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1
        )
    });

    engine.shutdown();
}

struct WithdrawOneOfTwoProvider {
    withdraw_first_gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl Provider for WithdrawOneOfTwoProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let options = || {
            vec![
                relay_agents::model::ApprovalOption {
                    id: "allow".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "deny".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ]
        };
        let (reply1, rx1) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr-a".to_owned(),
            tool: "Bash".to_owned(),
            detail: "first command".to_owned(),
            diffs: vec![],
            options: options(),
            reply: reply1,
        });
        let (reply2, rx2) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr-b".to_owned(),
            tool: "Bash".to_owned(),
            detail: "second command".to_owned(),
            diffs: vec![],
            options: options(),
            reply: reply2,
        });

        let (lock, cv) = &*self.withdraw_first_gate;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
        drop(ready);

        sink.event(ProviderEvent::ApprovalWithdrawn {
            key: "apr-a".to_owned(),
        });
        assert!(rx1.recv().is_none());

        // Wait for the owner to answer the second approval, then send a redundant withdraw for it
        // (must be ignored because it was already answered).
        let ans2 = rx2.recv().expect("second approval answered");
        assert_eq!(ans2.choice, ApprovalChoice::AllowOnce);
        sink.event(ProviderEvent::ApprovalWithdrawn {
            key: "apr-b".to_owned(),
        });
        TurnEnd::Completed
    }
}

#[test]
fn withdrawing_one_of_two_pending_approvals_leaves_thread_waiting() {
    let tmp = tempdir().unwrap();
    let withdraw_first_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(WithdrawOneOfTwoProvider {
            withdraw_first_gate: Arc::clone(&withdraw_first_gate),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Withdraw One Of Two"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-w2", "go")).unwrap();

    // Wait until both approvals have been inserted.
    let mut apr_ids: Vec<(String, String)> = Vec::new();
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        if let Op::ItemUpsert { item } = &env.op
            && let ItemKind::Approval { detail, .. } = &item.kind
            && !apr_ids.iter().any(|(id, _)| id == &item.id)
        {
            apr_ids.push((item.id.clone(), detail.clone()));
        }
        apr_ids.len() == 2
    });
    let first_id = apr_ids
        .iter()
        .find(|(_, d)| d == "first command")
        .unwrap()
        .0
        .clone();
    let second_id = apr_ids
        .iter()
        .find(|(_, d)| d == "second command")
        .unwrap()
        .0
        .clone();

    // Withdraw the first approval.
    {
        let (lock, cv) = &*withdraw_first_gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    // First approval becomes Cancelled, and thread stays WaitingApproval.
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ItemUpsert { item } if item.id == first_id && item.status == ItemStatus::Cancelled
        )
    });
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::WaitingApproval
        )
    });
    let stored_thread = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_thread.state, ThreadState::WaitingApproval);
    assert!(matches!(
        engine.answer_approval(&thread.id, &first_id, ApprovalChoice::AllowOnce),
        Err(EngineError::NotWaiting)
    ));

    // Answering the second approval lets the turn complete, and the redundant withdraw after
    // answering does not overwrite its Completed status or decision.
    engine
        .answer_approval(&thread.id, &second_id, ApprovalChoice::AllowOnce)
        .unwrap();
    recv_until(&sub, WAIT_TIMEOUT, |env| {
        matches!(
            &env.op,
            Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1
        )
    });

    let stored_items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    let item1 = stored_items.iter().find(|i| i.id == first_id).unwrap();
    assert_eq!(item1.status, ItemStatus::Cancelled);
    assert!(matches!(
        item1.kind,
        ItemKind::Approval { decision: None, .. }
    ));
    let item2 = stored_items.iter().find(|i| i.id == second_id).unwrap();
    assert_eq!(item2.status, ItemStatus::Completed);
    assert!(matches!(
        item2.kind,
        ItemKind::Approval {
            decision: Some(ApprovalChoice::AllowOnce),
            ..
        }
    ));

    engine.shutdown();
}

#[test]
fn prev_chains_on_desktop_filtered_device_since_and_resubscribe_after_lag() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let hidden_dir = tmp.path().join("hidden");
    let phone_dir = tmp.path().join("phone");
    std::fs::create_dir_all(&hidden_dir).unwrap();
    std::fs::create_dir_all(&phone_dir).unwrap();

    let desktop_sub = engine.subscribe(Caller::Desktop);
    let device = Caller::Device {
        id: "dev-1".to_owned(),
    };
    let device_sub = engine.subscribe(device.clone());

    let p_hidden = engine.add_project(&hidden_dir).unwrap();
    let p_phone = engine.add_project(&phone_dir).unwrap();
    engine.set_project_phone(&p_phone.id, true).unwrap();

    let t_hidden = engine
        .create_thread(new_thread(&p_hidden.id, "Hidden"))
        .unwrap();
    let t_phone = engine
        .create_thread(new_thread(&p_phone.id, "Phone"))
        .unwrap();

    let cursor_mid = engine.cursor();

    // Interleave hidden and phone updates so device skips seq numbers.
    engine
        .update_thread(
            &t_hidden.id,
            ThreadPatch {
                title: Some("Hidden 2".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    engine
        .update_thread(
            &t_phone.id,
            ThreadPatch {
                title: Some("Phone 2".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    engine
        .update_thread(
            &t_hidden.id,
            ThreadPatch {
                title: Some("Hidden 3".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    engine
        .update_thread(
            &t_phone.id,
            ThreadPatch {
                title: Some("Phone 3".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();

    // 1. Desktop stream: unbroken chain starting at 0, each prev == previous seq.
    let desktop_envs = recv_until(
        &desktop_sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == t_phone.id && thread.title == "Phone 3"),
    );
    assert!(desktop_envs.len() >= 9);
    let mut expected_prev = 0u64;
    for env in &desktop_envs {
        assert_eq!(env.prev, expected_prev);
        assert!(env.seq > expected_prev);
        expected_prev = env.seq;
    }

    // 2. Device stream: skips hidden seqs, yet prev chain is unbroken starting at 0.
    let device_envs = recv_until(
        &device_sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == t_phone.id && thread.title == "Phone 3"),
    );
    assert_eq!(device_envs.len(), 4); // ProjectUpsert(phone), ThreadUpsert(Phone), Phone 2, Phone 3
    let mut jumped = false;
    let mut expected_prev = 0u64;
    for env in &device_envs {
        assert_eq!(env.prev, expected_prev);
        if expected_prev > 0 && env.seq > expected_prev + 1 {
            jumped = true;
        }
        expected_prev = env.seq;
    }
    assert!(
        jumped,
        "expected device seq numbers to skip hidden ops: {device_envs:#?}"
    );

    // 3. `since` chains from the given cursor for both desktop and filtered device.
    let Replay::Events(since_desktop) = engine.since(&Caller::Desktop, &cursor_mid) else {
        panic!("expected Replay::Events for desktop");
    };
    assert_eq!(since_desktop.len(), 4);
    let mut expected_prev = cursor_mid.seq;
    for env in &since_desktop {
        assert_eq!(env.prev, expected_prev);
        expected_prev = env.seq;
    }

    let Replay::Events(since_device) = engine.since(&device, &cursor_mid) else {
        panic!("expected Replay::Events for device");
    };
    assert_eq!(since_device.len(), 2);
    assert_eq!(since_device[0].prev, cursor_mid.seq);
    assert!(since_device[0].seq > cursor_mid.seq + 1);
    assert_eq!(since_device[1].prev, since_device[0].seq);
    assert!(since_device[1].seq > since_device[0].seq + 1);

    // 4. Resubscribing after lagging starts prev from 0.
    let lagging_sub = engine.subscribe(Caller::Desktop);
    for i in 0..=SUBSCRIPTION_QUEUE {
        engine
            .update_thread(
                &t_phone.id,
                ThreadPatch {
                    title: Some(format!("Lag {i}")),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    assert_eq!(lagging_sub.recv(), Err(SubscriptionEnded::Lagged));

    let fresh_sub = engine.subscribe(Caller::Desktop);
    engine
        .update_thread(
            &t_phone.id,
            ThreadPatch {
                title: Some("After lag 1".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    engine
        .update_thread(
            &t_phone.id,
            ThreadPatch {
                title: Some("After lag 2".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    let first = fresh_sub.recv_timeout(WAIT_TIMEOUT).unwrap();
    let second = fresh_sub.recv_timeout(WAIT_TIMEOUT).unwrap();
    assert_eq!(first.prev, 0);
    assert!(first.seq > SUBSCRIPTION_QUEUE as u64);
    assert_eq!(second.prev, first.seq);

    // Also verify `since` with seq 0 chains from 0 when still inside replay window.
    let tmp2 = tempdir().unwrap();
    let engine2 = new_engine(tmp2.path());
    let p2 = engine2.add_project(tmp2.path()).unwrap();
    let _t2 = engine2.create_thread(new_thread(&p2.id, "Zero")).unwrap();
    let Replay::Events(from_zero) = engine2.since(
        &Caller::Desktop,
        &Cursor {
            epoch: engine2.cursor().epoch,
            seq: 0,
        },
    ) else {
        panic!("expected Replay::Events from 0");
    };
    assert_eq!(from_zero.len(), 2);
    assert_eq!(from_zero[0].prev, 0);
    assert_eq!(from_zero[0].seq, 1);
    assert_eq!(from_zero[1].prev, 1);
    assert_eq!(from_zero[1].seq, 2);

    engine2.shutdown();
    engine.shutdown();
}

struct GatedTitleProvider {
    gate: Arc<(Mutex<bool>, Condvar)>,
    entered: Arc<(Mutex<bool>, Condvar)>,
    titles: Vec<String>,
}

impl Provider for GatedTitleProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        {
            let (lock, cv) = &*self.entered;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        {
            let (lock, cv) = &*self.gate;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
        }
        for title in &self.titles {
            sink.event(ProviderEvent::Title(title.clone()));
        }
        TurnEnd::Completed
    }
}

#[test]
fn thread_auto_title_fallback_provider_replacement_and_owner_rename() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    // 1. Fallback takes first line, trimmed, cut at word boundary <= 80 chars.
    let long_first_line = format!(
        "{} wordboundary extra words here\nsecond line ignored",
        "a".repeat(72)
    );
    let t_word = engine.create_thread(new_thread(&project.id, "")).unwrap();
    engine
        .send(&t_word.id, msg("m-word", &long_first_line))
        .unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == t_word.id && t.state == ThreadState::Idle && t.turn == 1),
    );
    let stored_word = engine
        .with_store(|s| s.thread(&t_word.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_word.title, "a".repeat(72));
    assert!(stored_word.title.chars().count() <= 80);

    // Hard cut at 80 characters when there is no whitespace in the first 80 characters.
    let no_spaces = "é".repeat(95);
    let t_hard = engine.create_thread(new_thread(&project.id, "")).unwrap();
    engine.send(&t_hard.id, msg("m-hard", &no_spaces)).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == t_hard.id && t.state == ThreadState::Idle && t.turn == 1),
    );
    let stored_hard = engine
        .with_store(|s| s.thread(&t_hard.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored_hard.title, "é".repeat(80));
    assert_eq!(stored_hard.title.chars().count(), 80);
    engine.shutdown();

    // 2. Provider title replaces the fallback once; a second provider title is ignored.
    let tmp2 = tempdir().unwrap();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(GatedTitleProvider {
            gate: Arc::clone(&gate),
            entered: Arc::clone(&entered),
            titles: vec![
                "Provider Title".to_owned(),
                "Second Provider Title".to_owned(),
            ],
        }),
    );
    let store2 = Store::open(tmp2.path(), LockBy::Cli).unwrap();
    let engine2 = rights::allowing(Engine::new(store2, providers).unwrap());
    let project2 = engine2.add_project(tmp2.path()).unwrap();
    let sub2 = engine2.subscribe(Caller::Desktop);

    let t_replace = engine2.create_thread(new_thread(&project2.id, "")).unwrap();
    engine2
        .send(
            &t_replace.id,
            msg("m-rep", "Initial fallback line\nsecond line"),
        )
        .unwrap();
    // Wait until turn has started; fallback title is already stored.
    {
        let (lock, cv) = &*entered;
        let mut started = lock.lock().unwrap();
        while !*started {
            started = cv.wait(started).unwrap();
        }
    }
    let mid = engine2
        .with_store(|s| s.thread(&t_replace.id))
        .unwrap()
        .unwrap();
    assert_eq!(mid.title, "Initial fallback line");

    // Release provider to emit two titles.
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    recv_until(
        &sub2,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == t_replace.id && t.state == ThreadState::Idle && t.turn == 1),
    );
    let after = engine2
        .with_store(|s| s.thread(&t_replace.id))
        .unwrap()
        .unwrap();
    assert_eq!(after.title, "Provider Title");
    engine2.shutdown();

    // 3. Owner rename while running prevents a later provider title from overwriting it.
    let tmp3 = tempdir().unwrap();
    let gate3 = Arc::new((Mutex::new(false), Condvar::new()));
    let entered3 = Arc::new((Mutex::new(false), Condvar::new()));
    let mut providers3: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers3.insert(
        Agent::Claude,
        Arc::new(GatedTitleProvider {
            gate: Arc::clone(&gate3),
            entered: Arc::clone(&entered3),
            titles: vec!["Late Provider Title".to_owned()],
        }),
    );
    let store3 = Store::open(tmp3.path(), LockBy::Cli).unwrap();
    let engine3 = rights::allowing(Engine::new(store3, providers3).unwrap());
    let project3 = engine3.add_project(tmp3.path()).unwrap();
    let sub3 = engine3.subscribe(Caller::Desktop);

    let t_renamed = engine3.create_thread(new_thread(&project3.id, "")).unwrap();
    engine3
        .send(&t_renamed.id, msg("m-ren", "Original first message"))
        .unwrap();
    {
        let (lock, cv) = &*entered3;
        let mut started = lock.lock().unwrap();
        while !*started {
            started = cv.wait(started).unwrap();
        }
    }
    // Owner renames the thread before the provider reports a title.
    let renamed = engine3
        .update_thread(
            &t_renamed.id,
            ThreadPatch {
                title: Some("Owner Chosen Title".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(renamed.title, "Owner Chosen Title");

    {
        let (lock, cv) = &*gate3;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    recv_until(
        &sub3,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == t_renamed.id && t.state == ThreadState::Idle && t.turn == 1),
    );
    let final_thread = engine3
        .with_store(|s| s.thread(&t_renamed.id))
        .unwrap()
        .unwrap();
    assert_eq!(final_thread.title, "Owner Chosen Title");
    engine3.shutdown();
}

/// Records every turn request; a turn whose text is `wait` runs until it is stopped.
struct RecordRequestsProvider {
    requests: Arc<Mutex<Vec<TurnRequest>>>,
}

impl Provider for RecordRequestsProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, request: &TurnRequest, _sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.requests.lock().unwrap().push(request.clone());
        if request.text == "wait" {
            while !stop.wait(Duration::from_secs(60)) {}
            return TurnEnd::Interrupted;
        }
        TurnEnd::Completed
    }
}

fn record_requests_engine(dir: &Path, requests: &Arc<Mutex<Vec<TurnRequest>>>) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(RecordRequestsProvider {
            requests: Arc::clone(requests),
        }),
    );
    rights::allowing(Engine::new(store, providers).unwrap())
}

fn full_options() -> Option<TurnOptions> {
    Some(TurnOptions {
        model: None,
        effort: None,
        access: AccessMode::Full,
    })
}

#[test]
fn full_access_lasts_one_message_also_after_a_restart_and_resume_asks_again() {
    let tmp = tempdir().unwrap();
    let data = tmp.path().join("data");
    let requests = Arc::new(Mutex::new(Vec::new()));

    let engine = record_requests_engine(&data, &requests);
    let project = engine.add_project(tmp.path()).unwrap();

    // A thread created with full keeps the agent's ask mode, through either door.
    let mut direct = new_thread(&project.id, "Direct");
    direct.access = AccessMode::Full;
    assert_eq!(
        engine.create_thread(direct).unwrap().access,
        AccessMode::Ask
    );
    let created = engine
        .call(
            &Caller::Desktop,
            "thread.create",
            serde_json::json!({ "projectId": project.id, "agent": "claude", "access": "full" }),
        )
        .unwrap();
    assert_eq!(created["thread"]["access"], "ask");
    let thread_id = created["thread"]["id"].as_str().unwrap().to_owned();

    // The first message runs with full access; the thread does not keep it.
    let sub = engine.subscribe(Caller::Desktop);
    engine
        .send(
            &thread_id,
            NewMessage {
                options: full_options(),
                ..msg("m-full", "first")
            },
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    assert_eq!(requests.lock().unwrap()[0].options.access, AccessMode::Full);
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread_id))
            .unwrap()
            .unwrap()
            .access,
        AccessMode::Ask
    );
    engine.shutdown();
    drop(sub);
    drop(engine);

    // After a restart, a message without options runs in the stored ask mode.
    let engine = record_requests_engine(&data, &requests);
    let sub = engine.subscribe(Caller::Desktop);
    engine.send(&thread_id, msg("m-plain", "second")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
    );
    assert_eq!(requests.lock().unwrap()[1].options.access, AccessMode::Ask);

    // A thread an earlier version stored with full runs a message without options in ask.
    let mut legacy = engine
        .with_store(|s| s.thread(&thread_id))
        .unwrap()
        .unwrap();
    legacy.access = AccessMode::Full;
    engine.with_store(|s| s.save_thread(&legacy)).unwrap();

    // A waiting message that asks for full runs on resume only when the call confirms it.
    engine.send(&thread_id, msg("m-wait", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running && t.turn == 3),
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-wait"))
            .unwrap()
            .unwrap()
            .options
            .access,
        AccessMode::Ask
    );
    let queued = engine
        .send(
            &thread_id,
            NewMessage {
                options: full_options(),
                ..msg("m-full-queued", "third")
            },
        )
        .unwrap();
    assert!(queued.queued);
    engine.stop(&thread_id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 3),
    );

    let refused = engine
        .call(
            &Caller::Desktop,
            "thread.resume",
            serde_json::json!({ "id": thread_id }),
        )
        .unwrap_err();
    assert_eq!(refused.code, relay_agents::api::ApiCode::Invalid);
    assert!(refused.message.contains("full access"), "{refused:?}");
    assert!(matches!(
        engine.resume(&thread_id),
        Err(EngineError::Invalid(_))
    ));
    assert_eq!(
        engine
            .with_store(|s| s.message("m-full-queued"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Queued
    );
    assert_eq!(requests.lock().unwrap().len(), 3);
    assert_eq!(requests.lock().unwrap()[2].options.access, AccessMode::Ask);

    // `full` alone confirms nothing; with the id of the waiting message it runs it.
    let refused = engine
        .call(
            &Caller::Desktop,
            "thread.resume",
            serde_json::json!({ "id": thread_id, "full": true }),
        )
        .unwrap_err();
    assert_eq!(refused.code, relay_agents::api::ApiCode::Invalid);
    assert!(refused.message.contains("full access"), "{refused:?}");
    engine
        .call(
            &Caller::Desktop,
            "thread.resume",
            serde_json::json!({ "id": thread_id, "full": true, "messageId": "m-full-queued" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 4),
    );
    assert_eq!(requests.lock().unwrap()[3].options.access, AccessMode::Full);
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread_id))
            .unwrap()
            .unwrap()
            .access,
        AccessMode::Ask
    );

    engine.shutdown();
}

/// Waits for Stop, then reports that the turn completed anyway.
struct CompletesAfterStopProvider;

impl Provider for CompletesAfterStopProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, request: &TurnRequest, _sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if request.text == "race" {
            while !stop.wait(Duration::from_secs(60)) {}
        }
        TurnEnd::Completed
    }
}

#[test]
fn an_accepted_stop_wins_over_a_late_completion_and_the_queue_waits() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(CompletesAfterStopProvider));
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Race"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-race", "race")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running && t.turn == 1),
    );
    assert!(
        engine
            .send(&thread.id, msg("m-next", "next"))
            .unwrap()
            .queued
    );

    engine.stop(&thread.id).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    assert!(envs.iter().any(|e| matches!(
        &e.op,
        Op::ItemUpsert { item }
            if matches!(&item.kind, ItemKind::Notice { code, .. } if code == "stopped")
    )));
    assert_eq!(
        engine
            .with_store(|s| s.message("m-race"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Interrupted
    );

    // The next queued message has not started.
    assert_eq!(
        sub.recv_timeout(Duration::from_millis(150)),
        Err(RecvTimeoutError::Timeout)
    );
    let stored = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.turn, 1);
    assert_eq!(
        engine
            .with_store(|s| s.message("m-next"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Queued
    );

    engine.shutdown();
}

#[test]
fn a_new_message_never_starts_an_older_waiting_message_that_asks_for_full_access() {
    let tmp = tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let engine = record_requests_engine(tmp.path(), &requests);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Full queue"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let turn_ended = |turn: i64| move |env: &Envelope| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == turn);

    // A full message waits behind a running turn that is then stopped.
    engine.send(&thread.id, msg("m-wait", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );
    let full = NewMessage {
        options: full_options(),
        ..msg("m-full", "full")
    };
    assert!(engine.send(&thread.id, full).unwrap().queued);
    engine.stop(&thread.id).unwrap();
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(1));

    // Any new message is refused, through either door, and nothing is queued.
    assert!(matches!(
        engine.send(&thread.id, msg("m-new", "new")),
        Err(EngineError::Invalid(_))
    ));
    let refused = engine
        .call(
            &Caller::Desktop,
            "thread.send",
            serde_json::json!({ "id": thread.id, "clientMsgId": "m-new-2", "text": "new" }),
        )
        .unwrap_err();
    assert_eq!(refused.code, relay_agents::api::ApiCode::Invalid);
    assert!(refused.message.contains("full access"), "{refused:?}");
    for id in ["m-new", "m-new-2"] {
        assert_eq!(engine.with_store(|s| s.message(id)).unwrap(), None);
    }
    let waiting: Vec<String> = engine
        .with_store(|s| s.queued(&thread.id))
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(waiting, vec!["m-full"]);
    assert_eq!(requests.lock().unwrap().len(), 1);

    // Confirming it again runs it.
    engine
        .call(
            &Caller::Desktop,
            "thread.resume",
            serde_json::json!({ "id": thread.id, "full": true, "messageId": "m-full" }),
        )
        .unwrap();
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(2));
    assert_eq!(requests.lock().unwrap()[1].text, "full");
    assert_eq!(requests.lock().unwrap()[1].options.access, AccessMode::Full);

    // A full message sent to an idle thread starts at once, as the owner just confirmed it.
    let now = NewMessage {
        options: full_options(),
        ..msg("m-full-now", "now")
    };
    assert!(!engine.send(&thread.id, now).unwrap().queued);
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(3));
    assert_eq!(requests.lock().unwrap()[2].options.access, AccessMode::Full);

    engine.shutdown();
}

fn resume_call(
    engine: &Engine,
    params: serde_json::Value,
) -> Result<(), relay_agents::api::ApiError> {
    engine
        .call(&Caller::Desktop, "thread.resume", params)
        .map(|_| ())
}

#[test]
fn full_access_is_confirmed_for_one_waiting_message_and_a_halted_queue_asks_for_each() {
    let tmp = tempdir().unwrap();
    let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
    let engine = hold_engine(tmp.path(), &gate);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Full per message"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let turn_ended = |turn: i64| move |env: &Envelope| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == turn);
    let state_of = |id: &str| engine.with_store(|s| s.message(id)).unwrap().unwrap().state;

    // Two messages that ask for full access wait behind a turn that is then stopped.
    engine.send(&thread.id, msg("m-hold", "hold")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );
    for (id, text) in [("m-full-a", "a"), ("m-full-b", "b")] {
        let full = NewMessage {
            options: full_options(),
            ..msg(id, text)
        };
        assert!(engine.send(&thread.id, full).unwrap().queued);
    }
    engine.stop(&thread.id).unwrap();
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(1));

    // A confirmation names the first waiting message, or it is refused and nothing starts.
    for (params, sentence) in [
        (
            serde_json::json!({ "id": thread.id, "full": true, "messageId": "m-full-b" }),
            "The waiting message changed; look at it again.",
        ),
        (
            serde_json::json!({ "id": thread.id, "full": true, "messageId": "m-gone" }),
            "The waiting message changed; look at it again.",
        ),
        (
            serde_json::json!({ "id": thread.id, "full": true }),
            "The next message asks for full access. Confirm full access again to run it.",
        ),
        (
            serde_json::json!({ "id": thread.id, "messageId": "m-full-a" }),
            "The next message asks for full access. Confirm full access again to run it.",
        ),
    ] {
        let refused = resume_call(&engine, params.clone()).unwrap_err();
        assert_eq!(
            refused.code,
            relay_agents::api::ApiCode::Invalid,
            "{params}"
        );
        assert_eq!(refused.message, sentence, "{params}");
    }
    assert_eq!(state_of("m-full-a"), MessageState::Queued);
    assert_eq!(state_of("m-full-b"), MessageState::Queued);

    // Confirming the first runs it alone: the second waited across the Stop as well, so it
    // waits for a confirmation of its own when the first completes.
    resume_call(
        &engine,
        serde_json::json!({ "id": thread.id, "full": true, "messageId": "m-full-a" }),
    )
    .unwrap();
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(2));
    assert_eq!(
        sub.recv_timeout(Duration::from_millis(200))
            .ok()
            .filter(|env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running)),
        None
    );
    assert_eq!(state_of("m-full-a"), MessageState::Completed);
    assert_eq!(state_of("m-full-b"), MessageState::Queued);
    assert!(matches!(
        engine.send(&thread.id, msg("m-new", "new")),
        Err(EngineError::Invalid(_))
    ));
    resume_call(
        &engine,
        serde_json::json!({ "id": thread.id, "full": true, "messageId": "m-full-b" }),
    )
    .unwrap();
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(3));
    assert_eq!(state_of("m-full-b"), MessageState::Completed);

    // A message the owner just chose full access for, queued behind a running turn, starts by
    // itself when that turn completes.
    engine.send(&thread.id, msg("m-hold-2", "hold")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running && t.turn == 4),
    );
    let full = NewMessage {
        options: full_options(),
        ..msg("m-full-c", "c")
    };
    assert!(engine.send(&thread.id, full).unwrap().queued);
    open_gate(&gate);
    recv_until(&sub, WAIT_TIMEOUT, turn_ended(5));
    assert_eq!(state_of("m-full-c"), MessageState::Completed);

    engine.shutdown();
}

#[test]
fn a_send_either_fails_with_no_message_or_succeeds_with_its_message_whatever_write_fails() {
    // `skip` writes succeed, then `count` fail. On an idle thread a send writes the message
    // (0), its start (1) and, when that fails, the failed start (2); on a busy thread, or one
    // that waits for a slot, the message (0) and the thread (1).
    #[derive(Clone, Copy, Debug)]
    enum Shape {
        Idle,
        Running,
        NoSlot,
    }
    for shape in [Shape::Idle, Shape::Running, Shape::NoSlot] {
        for skip in 0..3 {
            for count in [1, usize::MAX] {
                let case = format!("{shape:?} skip {skip} count {count}");
                let tmp = tempdir().unwrap();
                let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
                let engine = hold_engine(tmp.path(), &gate);
                let project = engine.add_project(tmp.path()).unwrap();
                let sub = engine.subscribe(Caller::Desktop);
                let busy = match shape {
                    Shape::Idle => 0,
                    Shape::Running => 1,
                    Shape::NoSlot => MAX_RUNNING,
                };
                let mut threads = Vec::new();
                for n in 0..busy {
                    let t = engine
                        .create_thread(new_thread(&project.id, &format!("Busy {n}")))
                        .unwrap();
                    engine
                        .send(&t.id, msg(&format!("m-busy-{n}"), "hold"))
                        .unwrap();
                    recv_until(
                        &sub,
                        WAIT_TIMEOUT,
                        |env| matches!(&env.op, Op::ItemUpsert { item } if item.thread_id == t.id && matches!(item.kind, ItemKind::AssistantMessage { .. })),
                    );
                    threads.push(t);
                }
                let target = match shape {
                    Shape::Running => threads[0].clone(),
                    _ => engine
                        .create_thread(new_thread(&project.id, "Target"))
                        .unwrap(),
                };

                engine
                    .with_store(|s| {
                        s.fail_writes_after(skip, count);
                        Ok(())
                    })
                    .unwrap();
                let sent = engine.send(&target.id, msg("m-sent", "next"));
                engine
                    .with_store(|s| {
                        s.fail_writes_after(0, 0);
                        Ok(())
                    })
                    .unwrap();
                let stored = engine.with_store(|s| s.message("m-sent")).unwrap();
                match sent {
                    Err(_) => assert_eq!(stored, None, "{case}"),
                    Ok(sent) => {
                        let stored = stored
                            .clone()
                            .unwrap_or_else(|| panic!("{case}: not stored"));
                        assert_eq!(sent.message.id, "m-sent", "{case}");
                        assert_eq!(
                            sent.queued,
                            sent.message.state == MessageState::Queued,
                            "{case}"
                        );
                        // What the answer says is what was stored then; a started message may
                        // have run on since.
                        if sent.message.state != MessageState::Started {
                            assert_eq!(sent.message.state, stored.state, "{case}");
                        }
                    }
                }
                if skip == 0 {
                    assert_eq!(
                        stored, None,
                        "{case}: the message itself could not be saved"
                    );
                }
                if matches!(shape, Shape::NoSlot) && skip > 0 {
                    // It waits for a slot even when its thread could not be saved.
                    open_gate(&gate);
                    recv_until(
                        &sub,
                        WAIT_TIMEOUT,
                        |env| matches!(&env.op, Op::ItemUpsert { item } if item.thread_id == target.id && matches!(&item.kind, ItemKind::UserMessage { client_msg_id: Some(id), .. } if id == "m-sent")),
                    );
                }
                open_gate(&gate);
                engine.shutdown();
            }
        }
    }
}

#[test]
fn a_thread_holds_at_most_fifty_waiting_messages() {
    let tmp = tempdir().unwrap();
    let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
    let engine = hold_engine(tmp.path(), &gate);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Long queue"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-hold", "hold")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );
    assert_eq!(MAX_QUEUED_PER_THREAD, 50);
    for n in 0..MAX_QUEUED_PER_THREAD {
        assert!(
            engine
                .send(&thread.id, msg(&format!("m-{n}"), "wait"))
                .unwrap()
                .queued
        );
    }
    let refused = engine
        .call(
            &Caller::Desktop,
            "thread.send",
            serde_json::json!({ "id": thread.id, "clientMsgId": "m-51", "text": "one more" }),
        )
        .unwrap_err();
    assert_eq!(refused.code, relay_agents::api::ApiCode::Invalid);
    assert_eq!(
        refused.message,
        "A session can hold at most 50 waiting messages. Wait for some of them to run, or remove some."
    );
    assert_eq!(engine.with_store(|s| s.message("m-51")).unwrap(), None);

    // One taken out of the queue makes room again; the same id sent again is still its own.
    engine.remove_queued(&thread.id, "m-0").unwrap();
    assert!(
        engine
            .send(&thread.id, msg("m-51", "one more"))
            .unwrap()
            .queued
    );

    open_gate(&gate);
    engine.shutdown();
}

#[test]
fn the_images_of_a_message_that_never_runs_are_let_go() {
    let tmp = tempdir().unwrap();
    let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
    let engine = hold_engine(tmp.path(), &gate);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Images"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let add = |name: &str| {
        engine
            .with_store(|s| s.add_attachment(&thread.id, name, "image/png", b"made-up bytes"))
            .unwrap()
            .id
    };
    let unsent = |id: &str| engine.with_store(|s| s.attachment_unsent(id)).unwrap();

    // A message from a paired device waits behind a running turn; the device is removed before
    // its turn would come, so it fails without running.
    engine.send(&thread.id, msg("m-hold", "hold")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );
    let refused_image = add("refused.png");
    let from_device = NewMessage {
        attachments: vec![refused_image.clone()],
        device: Some("phone-1".to_owned()),
        ..msg("m-device", "from a phone")
    };
    assert!(engine.send(&thread.id, from_device).unwrap().queued);
    assert!(!unsent(&refused_image));

    struct NoDevice;
    impl relay_agents::engine::DeviceRights for NoDevice {
        fn allowed(&self, _device_id: &str) -> bool {
            false
        }
    }
    engine.set_device_rights(Arc::new(NoDevice));
    open_gate(&gate);
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ItemUpsert { item } if matches!(&item.kind, ItemKind::Notice { code, .. } if code == "sender-gone")),
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-device"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Failed
    );
    assert!(unsent(&refused_image));

    // A message whose start failed (its start could not be saved) lets its image go too.
    let failed_image = add("failed.png");
    engine
        .with_store(|s| {
            s.fail_writes_after(1, 1);
            Ok(())
        })
        .unwrap();
    let sent = engine
        .send(
            &thread.id,
            NewMessage {
                attachments: vec![failed_image.clone()],
                ..msg("m-failed", "fails to start")
            },
        )
        .unwrap();
    assert_eq!(sent.message.state, MessageState::Failed);
    assert!(unsent(&failed_image));

    // A message that ran keeps its image: the owner's message in the thread shows it.
    let kept_image = add("kept.png");
    engine
        .send(
            &thread.id,
            NewMessage {
                attachments: vec![kept_image.clone()],
                ..msg("m-ran", "runs")
            },
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
    );
    assert!(!unsent(&kept_image));

    // The sweep takes the images let go, and only those.
    let swept = engine.with_store(|s| s.sweep_unsent(i64::MAX)).unwrap();
    assert_eq!(swept.len(), 2, "{swept:?}");
    engine.shutdown();
}

/// Asks one approval and waits for its answer, then reports that the CLI never got it and fails.
struct UndeliveredProvider;

const UNDELIVERED_TEXT: &str = "The CLI did not get the answer.";

impl Provider for UndeliveredProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        let (reply, rx) = Reply::<ApprovalAnswer>::pair();
        sink.event(ProviderEvent::Approval {
            key: "approval:1".to_owned(),
            tool: "Shell".to_owned(),
            detail: "touch made.txt".to_owned(),
            diffs: vec![],
            options: vec![
                relay_agents::model::ApprovalOption {
                    id: "allow".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "deny".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ],
            reply,
        });
        loop {
            if stop.is_set() {
                return TurnEnd::Interrupted;
            }
            if rx.recv_timeout(Duration::from_millis(20)).is_ok() {
                break;
            }
        }
        sink.event(ProviderEvent::ApprovalNotDelivered {
            key: "approval:1".to_owned(),
        });
        TurnEnd::Failed(relay_agents::model::Failure {
            class: FailureClass::Transport,
            text: UNDELIVERED_TEXT.to_owned(),
            resets_at: None,
        })
    }
}

#[test]
fn an_allow_the_cli_never_got_is_not_left_as_allowed_and_the_turn_fails_with_the_reason() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(UndeliveredProvider));
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Undelivered"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m1", "go")).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. })),
    );
    let Op::ItemUpsert { item } = &envs.last().unwrap().op else {
        unreachable!();
    };
    let approval_id = item.id.clone();
    engine
        .answer_approval(&thread.id, &approval_id, ApprovalChoice::AllowOnce)
        .unwrap();

    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Failed),
    );
    // The card was first shown as allowed, then as not decided.
    let last_card = envs
        .iter()
        .rev()
        .find_map(|env| match &env.op {
            Op::ItemUpsert { item } if item.id == approval_id => Some(item.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(last_card.status, ItemStatus::Cancelled);
    assert!(matches!(
        last_card.kind,
        ItemKind::Approval { decision: None, .. }
    ));

    let stored = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap()
        .into_iter()
        .find(|i| i.id == approval_id)
        .unwrap();
    assert_eq!(stored.status, ItemStatus::Cancelled);
    assert!(matches!(
        stored.kind,
        ItemKind::Approval { decision: None, .. }
    ));
    let failed = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(
        failed.error.as_ref().map(|e| e.text.as_str()),
        Some(UNDELIVERED_TEXT)
    );
    engine.shutdown();
}

#[test]
fn a_removed_message_stays_removed_when_it_is_sent_again() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Remove"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-busy", "wait")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );
    assert!(
        engine
            .send(&thread.id, msg("m-gone", "say never"))
            .unwrap()
            .queued
    );
    engine
        .call(
            &Caller::Desktop,
            "queue.remove",
            serde_json::json!({ "threadId": thread.id, "messageId": "m-gone" }),
        )
        .unwrap();

    // A late retry with the same id answers the removed message and queues nothing.
    let again = engine.send(&thread.id, msg("m-gone", "say never")).unwrap();
    assert!(!again.queued);
    assert_eq!(again.message.state, MessageState::Removed);
    assert!(
        engine
            .with_store(|s| s.queued(&thread.id))
            .unwrap()
            .is_empty()
    );
    let opened = engine
        .call(
            &Caller::Desktop,
            "thread.open",
            serde_json::json!({ "id": thread.id }),
        )
        .unwrap();
    assert_eq!(opened["queued"], serde_json::json!([]));

    // Removing it again finds nothing waiting.
    assert!(matches!(
        engine.remove_queued(&thread.id, "m-gone"),
        Err(EngineError::NotFound)
    ));

    engine.stop(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    assert_eq!(
        sub.recv_timeout(Duration::from_millis(100)),
        Err(RecvTimeoutError::Timeout)
    );
    engine.shutdown();
}

/// Shows one approval and one question, then lets their receivers go without telling the engine,
/// as a CLI that stopped waiting does, and says so to the test through `gone`; the turn then runs
/// until it is stopped.
struct GoneReceiverProvider {
    gone: Mutex<std::sync::mpsc::Sender<()>>,
}

impl Provider for GoneReceiverProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        let (approval_reply, approval_rx) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: "apr".to_owned(),
            tool: "Bash".to_owned(),
            detail: "echo gone".to_owned(),
            diffs: vec![],
            options: vec![
                relay_agents::model::ApprovalOption {
                    id: "allow".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                relay_agents::model::ApprovalOption {
                    id: "deny".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ],
            reply: approval_reply,
        });
        let (question_reply, question_rx) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Question {
            key: "q".to_owned(),
            prompt: "Which one?".to_owned(),
            choices: vec!["a".to_owned(), "b".to_owned()],
            reply: question_reply,
        });
        drop(approval_rx);
        drop(question_rx);
        let _ = self.gone.lock().unwrap().send(());
        while !stop.wait(Duration::from_secs(60)) {}
        TurnEnd::Interrupted
    }
}

#[test]
fn an_answer_nobody_waits_for_is_never_saved_as_the_decision() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    let (gone, let_go) = std::sync::mpsc::channel();
    providers.insert(
        Agent::Claude,
        Arc::new(GoneReceiverProvider {
            gone: Mutex::new(gone),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Gone"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-gone", "go")).unwrap();
    let envs = recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::WaitingInput),
    );
    let item_id = |want_question: bool| {
        envs.iter()
            .find_map(|e| match &e.op {
                Op::ItemUpsert { item } => match item.kind {
                    ItemKind::Question { .. } if want_question => Some(item.id.clone()),
                    ItemKind::Approval { .. } if !want_question => Some(item.id.clone()),
                    _ => None,
                },
                _ => None,
            })
            .unwrap()
    };
    let approval_id = item_id(false);
    let question_id = item_id(true);
    // The question is shown a moment before anybody stops waiting for it.
    let_go.recv_timeout(WAIT_TIMEOUT).unwrap();

    let refused = engine
        .call(
            &Caller::Desktop,
            "approval.answer",
            serde_json::json!({ "threadId": thread.id, "itemId": approval_id, "choice": "allow-once" }),
        )
        .unwrap_err();
    assert_eq!(refused.code, relay_agents::api::ApiCode::Invalid);
    assert_eq!(refused.message, "This question is no longer open.");
    let stored = engine
        .with_store(|s| s.item(&approval_id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, ItemStatus::Cancelled);
    assert!(matches!(
        stored.kind,
        ItemKind::Approval { decision: None, .. }
    ));
    // Only the question is still shown as waiting.
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::WaitingInput
    );

    let refused = engine
        .answer_question(&thread.id, &question_id, "a")
        .unwrap_err();
    assert!(
        matches!(&refused, EngineError::Invalid(text) if text == "This question is no longer open."),
        "{refused:?}"
    );
    let stored = engine
        .with_store(|s| s.item(&question_id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, ItemStatus::Cancelled);
    assert!(matches!(
        stored.kind,
        ItemKind::Question { answer: None, .. }
    ));
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::Running
    );

    engine.stop(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    engine.shutdown();
}

/// Withdraws its question before the owner answers it.
struct WithdrawQuestionProvider;

impl Provider for WithdrawQuestionProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        let (reply, rx) = relay_agents::provider::Reply::pair();
        sink.event(ProviderEvent::Question {
            key: "q-w".to_owned(),
            prompt: "Still there?".to_owned(),
            choices: vec![],
            reply,
        });
        sink.event(ProviderEvent::QuestionWithdrawn {
            key: "q-w".to_owned(),
        });
        drop(rx);
        while !stop.wait(Duration::from_secs(60)) {}
        TurnEnd::Interrupted
    }
}

#[test]
fn a_withdrawn_question_is_cancelled_and_refuses_a_late_answer() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(WithdrawQuestionProvider));
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Withdraw question"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-qw", "go")).unwrap();
    let mut question_id = None;
    recv_until(&sub, WAIT_TIMEOUT, |env| match &env.op {
        Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
            question_id = Some(item.id.clone());
            item.status == ItemStatus::Cancelled
        }
        _ => false,
    });
    let question_id = question_id.unwrap();
    assert!(matches!(
        engine.answer_question(&thread.id, &question_id, "yes"),
        Err(EngineError::NotWaiting)
    ));
    assert_eq!(
        engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap()
            .state,
        ThreadState::Running
    );

    engine.stop(&thread.id).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );
    engine.shutdown();
}

const STORAGE_ERROR: &str = "Relay could not save this session.";

type Gate = Arc<(Mutex<bool>, Condvar)>;

/// A turn whose text is `hold` shows one streaming item, then waits until the gate opens (or the
/// turn is stopped) and completes; any other turn completes at once.
struct HoldProvider {
    gate: Gate,
}

impl Provider for HoldProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if request.text == "hold" {
            sink.event(ProviderEvent::Started {
                key: "a".to_owned(),
                kind: ItemKind::AssistantMessage {
                    text: "partial".to_owned(),
                    truncated: false,
                },
            });
            let (lock, cv) = &*self.gate;
            let mut open = lock.lock().unwrap();
            while !*open && !stop.is_set() {
                open = cv.wait_timeout(open, Duration::from_millis(20)).unwrap().0;
            }
        }
        TurnEnd::Completed
    }
}

fn hold_engine(dir: &Path, gate: &Gate) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(HoldProvider {
            gate: Arc::clone(gate),
        }),
    );
    rights::allowing(Engine::new(store, providers).unwrap())
}

fn open_gate(gate: &Gate) {
    let (lock, cv) = &**gate;
    *lock.lock().unwrap() = true;
    cv.notify_all();
}

/// The ids of the owner's messages shown in a thread's timeline, in order.
fn shown_messages(engine: &Engine, thread_id: &str) -> Vec<String> {
    engine
        .with_store(|s| s.items(thread_id, None, 100))
        .unwrap()
        .into_iter()
        .filter_map(|item| match item.kind {
            ItemKind::UserMessage {
                client_msg_id: Some(id),
                ..
            } => Some(id),
            _ => None,
        })
        .collect()
}

/// Every envelope that arrives until the stream is quiet for a moment.
fn drain(sub: &Subscription) -> Vec<Envelope> {
    let mut seen = Vec::new();
    while let Ok(env) = sub.recv_timeout(Duration::from_millis(150)) {
        seen.push(env);
    }
    seen
}

#[test]
fn a_crash_at_any_step_of_a_turn_s_start_leaves_the_message_waiting_once_with_no_item() {
    for step in 0..3 {
        let tmp = tempdir().unwrap();
        let gate: Gate = Arc::new((Mutex::new(true), Condvar::new()));
        let engine = hold_engine(tmp.path(), &gate);
        let project = engine.add_project(tmp.path()).unwrap();
        let thread = engine
            .create_thread(new_thread(&project.id, "Start"))
            .unwrap();
        let sub = engine.subscribe(Caller::Desktop);

        // The message is queued (write 0); its start (write 1) fails at `step`, and nothing is
        // saved after it, as when Relay ends right there.
        engine
            .with_store(|s| {
                s.fail_steps_after(step, 1);
                s.fail_writes_after(2, usize::MAX);
                Ok(())
            })
            .unwrap();
        // The message is stored, so the send succeeds and says that it waits.
        let sent = engine.send(&thread.id, msg("m1", "first")).unwrap();
        assert_eq!(sent.message.state, MessageState::Queued, "step {step}");
        assert!(sent.queued, "step {step}");
        for env in drain(&sub) {
            assert!(
                !matches!(&env.op, Op::ItemUpsert { .. })
                    && !matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
                "step {step}: half a start was published: {env:?}"
            );
        }
        drop(sub);
        drop(engine);

        let engine = hold_engine(tmp.path(), &gate);
        let queued: Vec<String> = engine
            .with_store(|s| s.queued(&thread.id))
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(queued, vec!["m1"], "step {step}");
        assert!(
            engine
                .with_store(|s| s.items(&thread.id, None, 100))
                .unwrap()
                .is_empty(),
            "step {step}"
        );
        let stored = engine
            .with_store(|s| s.thread(&thread.id))
            .unwrap()
            .unwrap();
        assert_eq!(
            (stored.state, stored.turn),
            (ThreadState::Idle, 0),
            "step {step}"
        );

        // Continuing runs it once.
        let sub = engine.subscribe(Caller::Desktop);
        engine.resume(&thread.id).unwrap();
        recv_until(
            &sub,
            WAIT_TIMEOUT,
            |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
        );
        assert_eq!(
            shown_messages(&engine, &thread.id),
            vec!["m1"],
            "step {step}"
        );
        engine.shutdown();
    }
}

#[test]
fn a_failed_turn_end_is_saved_whole_or_not_at_all_and_never_published_half_done() {
    // The end of a completed turn has four steps: its streaming item, the turn summary, the
    // message and the thread.
    for step in 0..4 {
        for crash in [true, false] {
            let tmp = tempdir().unwrap();
            let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
            let engine = hold_engine(tmp.path(), &gate);
            let project = engine.add_project(tmp.path()).unwrap();
            let thread = engine
                .create_thread(new_thread(&project.id, "End"))
                .unwrap();
            let sub = engine.subscribe(Caller::Desktop);

            engine.send(&thread.id, msg("m1", "hold")).unwrap();
            recv_until(
                &sub,
                WAIT_TIMEOUT,
                |env| matches!(&env.op, Op::ItemUpsert { item } if matches!(item.kind, ItemKind::AssistantMessage { .. })),
            );
            assert!(engine.send(&thread.id, msg("m2", "next")).unwrap().queued);
            drain(&sub);

            // The end fails at `step`. Without a crash the turn then fails with the store
            // sentence; with one, nothing more is saved.
            engine
                .with_store(|s| {
                    s.fail_steps_after(step, 1);
                    if crash {
                        s.fail_writes_after(1, usize::MAX);
                    }
                    Ok(())
                })
                .unwrap();
            open_gate(&gate);
            let envs = recv_until(
                &sub,
                WAIT_TIMEOUT,
                |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Failed),
            );
            let failed = envs
                .iter()
                .find_map(|env| match &env.op {
                    Op::ThreadUpsert { thread } => Some(thread.clone()),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                failed.error.as_ref().map(|e| e.text.as_str()),
                Some(STORAGE_ERROR),
                "step {step}"
            );
            let published: Vec<ItemStatus> = envs
                .iter()
                .filter_map(|env| match &env.op {
                    Op::ItemUpsert { item } => Some(item.status),
                    _ => None,
                })
                .collect();
            if crash {
                assert!(published.is_empty(), "step {step}: {envs:?}");
            } else {
                // The failed end: the streaming item cancelled, then the summary.
                assert_eq!(
                    published,
                    vec![ItemStatus::Cancelled, ItemStatus::Completed],
                    "step {step}: {envs:?}"
                );
                let stored = engine
                    .with_store(|s| s.thread(&thread.id))
                    .unwrap()
                    .unwrap();
                assert_eq!(stored.state, ThreadState::Failed);
                assert_eq!(
                    stored.error.as_ref().map(|e| e.text.as_str()),
                    Some(STORAGE_ERROR)
                );
                assert_eq!(
                    engine
                        .with_store(|s| s.message("m1"))
                        .unwrap()
                        .unwrap()
                        .state,
                    MessageState::Failed
                );
            }
            // Nothing else follows: no completed end, and a failed turn never starts the next
            // message by itself.
            assert!(drain(&sub).is_empty(), "step {step}");
            drop(sub);

            let engine = if crash {
                drop(engine);
                let engine = hold_engine(tmp.path(), &gate);
                let stored = engine
                    .with_store(|s| s.thread(&thread.id))
                    .unwrap()
                    .unwrap();
                assert_eq!(stored.state, ThreadState::Interrupted, "step {step}");
                assert_eq!(
                    engine
                        .with_store(|s| s.message("m1"))
                        .unwrap()
                        .unwrap()
                        .state,
                    MessageState::Interrupted,
                    "step {step}"
                );
                let kinds: Vec<&'static str> = engine
                    .with_store(|s| s.items(&thread.id, None, 100))
                    .unwrap()
                    .iter()
                    .map(|item| item.kind.tag())
                    .collect();
                assert_eq!(
                    kinds,
                    vec!["user-message", "assistant-message"],
                    "step {step}"
                );
                engine
            } else {
                engine
            };

            // Continuing runs the next message once; the first one is never shown again.
            let queued: Vec<String> = engine
                .with_store(|s| s.queued(&thread.id))
                .unwrap()
                .into_iter()
                .map(|m| m.id)
                .collect();
            assert_eq!(queued, vec!["m2"], "step {step}");
            let sub = engine.subscribe(Caller::Desktop);
            engine.resume(&thread.id).unwrap();
            recv_until(
                &sub,
                WAIT_TIMEOUT,
                |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
            );
            assert_eq!(
                shown_messages(&engine, &thread.id),
                vec!["m1", "m2"],
                "step {step}"
            );
            engine.shutdown();
        }
    }
}

/// One tool call with a long input and three long diffs.
struct LongToolProvider;

impl Provider for LongToolProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        let patch = "+".repeat(99) + "\n";
        let diff = |path: &str| relay_agents::model::FileDiff {
            path: path.to_owned(),
            patch: patch.repeat(2_000),
            added: 2_000,
            removed: 0,
            exact: false,
        };
        let kind = ItemKind::ToolCall {
            tool: ToolKind::Edit,
            title: "Edit".to_owned(),
            input: Some("i".repeat(MAX_OUTPUT * 2)),
            output: None,
            truncated: false,
            exit_code: None,
            diffs: vec![diff("a.txt"), diff("b.txt"), diff("c.txt")],
        };
        sink.event(ProviderEvent::Started {
            key: "t".to_owned(),
            kind: kind.clone(),
        });
        sink.event(ProviderEvent::Updated {
            key: "t".to_owned(),
            kind,
            status: ItemStatus::Completed,
        });
        TurnEnd::Completed
    }
}

#[test]
fn a_tool_call_s_input_and_diffs_are_capped_and_its_file_list_kept() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(LongToolProvider));
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Long tool"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    engine.send(&thread.id, msg("m-long", "go")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 1),
    );

    let items = engine
        .with_store(|s| s.items(&thread.id, None, 10))
        .unwrap();
    let ItemKind::ToolCall {
        input,
        truncated,
        diffs,
        ..
    } = &items
        .iter()
        .find(|i| matches!(i.kind, ItemKind::ToolCall { .. }))
        .unwrap()
        .kind
    else {
        unreachable!()
    };
    assert!(*truncated);
    assert_eq!(input.as_ref().unwrap().len(), MAX_OUTPUT);
    let paths: Vec<&str> = diffs.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt", "b.txt", "c.txt"]);
    assert!(diffs.iter().all(|d| d.added == 2_000));
    let total: usize = diffs.iter().map(|d| d.patch.len()).sum();
    assert!(total <= 256 * 1024, "{total}");
    assert_eq!(diffs[0].patch.len(), 200_000);
    assert!(diffs[1].patch.len() < 200_000 && diffs[1].patch.ends_with('\n'));
    assert_eq!(diffs[2].patch, "");
    let summary_files = items.iter().find_map(|i| match &i.kind {
        ItemKind::TurnSummary { files, .. } => Some(files.clone()),
        _ => None,
    });
    assert_eq!(
        summary_files.unwrap(),
        vec!["a.txt".to_owned(), "b.txt".to_owned(), "c.txt".to_owned()]
    );
    engine.shutdown();
}

#[test]
fn a_waiting_full_message_starts_by_itself_after_a_turn_that_completes() {
    let tmp = tempdir().unwrap();
    let gate: Gate = Arc::new((Mutex::new(false), Condvar::new()));
    let engine = hold_engine(tmp.path(), &gate);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Full after"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread.id, msg("m-hold", "hold")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Running),
    );
    let full = NewMessage {
        options: full_options(),
        ..msg("m-full", "full")
    };
    assert!(engine.send(&thread.id, full).unwrap().queued);
    open_gate(&gate);
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.state == ThreadState::Idle && t.turn == 2),
    );
    let ran = engine.with_store(|s| s.message("m-full")).unwrap().unwrap();
    assert_eq!(ran.state, MessageState::Completed);
    assert_eq!(ran.options.access, AccessMode::Full);
    assert_eq!(
        shown_messages(&engine, &thread.id),
        vec!["m-hold", "m-full"]
    );
    engine.shutdown();
}

/// What a [`ForgetSpy`] does when asked to forget a thread, after recording the call.
#[derive(Clone, Copy)]
enum ForgetThen {
    Return,
    Panic,
    Block(Duration),
}

/// Each `forget_thread` call: the native id, and whether a turn was running then.
type Forgotten = Arc<Mutex<Vec<(String, bool)>>>;

/// A fake provider that records `forget_thread` calls and whether a turn was running then.
struct ForgetSpy {
    inner: FakeProvider,
    in_turn: AtomicBool,
    forgotten: Forgotten,
    then: ForgetThen,
}

impl Provider for ForgetSpy {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.in_turn.store(true, Ordering::SeqCst);
        let end = self.inner.run_turn(request, sink, stop);
        self.in_turn.store(false, Ordering::SeqCst);
        end
    }

    fn forget_thread(&self, native_id: &str) {
        self.forgotten
            .lock()
            .unwrap()
            .push((native_id.to_owned(), self.in_turn.load(Ordering::SeqCst)));
        match self.then {
            ForgetThen::Return => {}
            ForgetThen::Panic => panic!("forget_thread failed on purpose"),
            ForgetThen::Block(how_long) => std::thread::sleep(how_long),
        }
    }
}

fn forget_spy_engine(dir: &Path, then: ForgetThen) -> (Arc<Engine>, Forgotten) {
    let forgotten: Forgotten = Arc::new(Mutex::new(Vec::new()));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(ForgetSpy {
            inner: FakeProvider::new(Duration::from_millis(5)),
            in_turn: AtomicBool::new(false),
            forgotten: Arc::clone(&forgotten),
            then,
        }),
    );
    let store = Store::open(dir, LockBy::Cli).unwrap();
    (
        rights::allowing(Engine::new(store, providers).unwrap()),
        forgotten,
    )
}

/// Starts a turn that runs until it is stopped, and returns the thread's native id.
fn start_waiting_turn(engine: &Engine, sub: &Subscription, thread_id: &str) -> String {
    engine.send(thread_id, msg("m-wait", "wait")).unwrap();
    recv_until(
        sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread_id && t.state == ThreadState::Running),
    );
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        let native = engine
            .with_store(|s| s.thread(thread_id))
            .unwrap()
            .and_then(|t| t.native_id);
        if let Some(native) = native {
            return native;
        }
        assert!(
            Instant::now() < deadline,
            "the turn never reported its native id"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn removing_a_thread_asks_its_provider_to_forget_it_once_after_its_turn_ended() {
    let tmp = tempdir().unwrap();
    let (engine, forgotten) = forget_spy_engine(tmp.path(), ForgetThen::Return);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Forget"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    let native = start_waiting_turn(&engine, &sub, &thread.id);

    engine.remove_thread(&thread.id).unwrap();
    assert_eq!(*forgotten.lock().unwrap(), vec![(native, false)]);

    // A thread that never ran a turn has no native id: there is nothing to forget.
    let fresh = engine
        .create_thread(new_thread(&project.id, "Fresh"))
        .unwrap();
    engine.remove_thread(&fresh.id).unwrap();
    assert_eq!(forgotten.lock().unwrap().len(), 1);

    // Removing a project forgets each of its threads.
    let other = engine
        .create_thread(new_thread(&project.id, "In project"))
        .unwrap();
    let other_native = start_waiting_turn(&engine, &sub, &other.id);
    engine.remove_project(&project.id).unwrap();
    assert_eq!(forgotten.lock().unwrap()[1], (other_native, false));
    assert_eq!(forgotten.lock().unwrap().len(), 2);
    engine.shutdown();
}

#[test]
fn a_provider_that_panics_or_blocks_in_forget_thread_never_fails_or_holds_the_removal() {
    for then in [
        ForgetThen::Panic,
        ForgetThen::Block(Duration::from_secs(20)),
    ] {
        let tmp = tempdir().unwrap();
        let (engine, forgotten) = forget_spy_engine(tmp.path(), then);
        let project = engine.add_project(tmp.path()).unwrap();
        let thread = engine
            .create_thread(new_thread(&project.id, "Forget"))
            .unwrap();
        let sub = engine.subscribe(Caller::Desktop);
        start_waiting_turn(&engine, &sub, &thread.id);

        let started = Instant::now();
        engine.remove_thread(&thread.id).unwrap();
        let took = started.elapsed();
        assert!(
            took < FORGET_WAIT + Duration::from_secs(2),
            "the removal took {took:?}"
        );
        assert_eq!(forgotten.lock().unwrap().len(), 1);
        assert!(
            engine
                .with_store(|s| s.thread(&thread.id))
                .unwrap()
                .is_none()
        );
        recv_until(
            &sub,
            WAIT_TIMEOUT,
            |env| matches!(&env.op, Op::ThreadRemove { id } if id == &thread.id),
        );
        engine.shutdown();
    }
}

// ---- What the engine holds in memory has a byte budget (G6b) ----

/// A provider whose turn runs `done` tool calls to their end (each with 60 KB of output and a
/// file changed), changes the first of them once more, then starts `open` more that it leaves
/// running.
struct BulkyProvider {
    done: usize,
    open: usize,
}

fn bulky_call(n: usize, output: &str) -> ItemKind {
    ItemKind::ToolCall {
        tool: ToolKind::Edit,
        title: format!("Edit file {n}"),
        input: None,
        output: Some(output.to_owned()),
        truncated: false,
        exit_code: None,
        diffs: vec![FileDiff {
            path: format!("file-{n}.txt"),
            patch: "--- a\n+++ b\n@@ -1 +1 @@\n-a\n+b\n".to_owned(),
            added: 1,
            removed: 1,
            exact: false,
        }],
    }
}

impl Provider for BulkyProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        let output = "o".repeat(60_000);
        for n in 0..self.done {
            let key = format!("done-{n}");
            sink.event(ProviderEvent::Started {
                key: key.clone(),
                kind: bulky_call(n, ""),
            });
            sink.event(ProviderEvent::Updated {
                key,
                kind: bulky_call(n, &output),
                status: ItemStatus::Completed,
            });
        }
        if self.done > 0 {
            // The first one, long let go of, changes once more.
            sink.event(ProviderEvent::Updated {
                key: "done-0".to_owned(),
                kind: bulky_call(0, "changed after it was done"),
                status: ItemStatus::Completed,
            });
        }
        for n in 0..self.open {
            sink.event(ProviderEvent::Started {
                key: format!("open-{n}"),
                kind: bulky_call(1_000 + n, &output),
            });
        }
        if stop.is_set() {
            TurnEnd::Interrupted
        } else {
            TurnEnd::Completed
        }
    }
}

fn bulky_engine(dir: &Path, done: usize, open: usize) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(BulkyProvider { done, open }));
    rights::allowing(Engine::new(store, providers).unwrap())
}

#[test]
fn a_turn_lets_go_of_items_that_are_done_past_its_byte_budget_and_keeps_them_whole() {
    let tmp = tempdir().unwrap();
    let engine = bulky_engine(&tmp.path().join("store"), 40, 0);
    // About eight finished items' worth: most of the forty are let go of as the turn runs.
    engine.set_memory_budgets(64 << 20, 64 << 20, 500_000);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Bulky"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    engine.send(&thread.id, msg("m-bulky", "go")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.turn == 1 && t.state != ThreadState::Running),
    );
    let stored = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, ThreadState::Idle, "{:?}", stored.error);

    // Every item is in the store whole, the one changed after it was let go of as changed.
    let items = engine
        .with_store(|s| s.items(&thread.id, None, 100))
        .unwrap();
    let calls: Vec<_> = items
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::ToolCall { .. }))
        .collect();
    assert_eq!(calls.len(), 40);
    for (n, item) in calls.iter().enumerate() {
        let ItemKind::ToolCall { output, .. } = &item.kind else {
            unreachable!()
        };
        let expected = if n == 0 {
            "changed after it was done".to_owned()
        } else {
            "o".repeat(60_000)
        };
        assert_eq!(output.as_deref(), Some(expected.as_str()), "call {n}");
        assert_eq!(item.status, ItemStatus::Completed, "call {n}");
    }
    // The summary still counts every step and every file.
    let (steps, files) = items
        .iter()
        .find_map(|item| match &item.kind {
            ItemKind::TurnSummary { steps, files, .. } => Some((*steps, files.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(steps, 40);
    assert_eq!(
        files,
        (0..40).map(|n| format!("file-{n}.txt")).collect::<Vec<_>>()
    );
    engine.shutdown();
}

#[test]
fn a_turn_whose_unfinished_items_alone_are_past_its_byte_budget_fails_with_the_reason() {
    let tmp = tempdir().unwrap();
    let engine = bulky_engine(&tmp.path().join("store"), 0, 20);
    engine.set_memory_budgets(64 << 20, 64 << 20, 500_000);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Open"))
        .unwrap();
    let sub = engine.subscribe(Caller::Desktop);
    engine.send(&thread.id, msg("m-open", "go")).unwrap();
    recv_until(
        &sub,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Failed),
    );
    let stored = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    let error = stored.error.expect("the turn says why it failed");
    assert_eq!(error.class, FailureClass::Provider);
    assert_eq!(
        error.text,
        "The agent kept more unfinished output going at once than Relay holds, so the turn was stopped."
    );
    // What it had started is saved, and ended.
    let items = engine
        .with_store(|s| s.items(&thread.id, None, 100))
        .unwrap();
    let calls: Vec<_> = items
        .iter()
        .filter(|item| matches!(item.kind, ItemKind::ToolCall { .. }))
        .collect();
    assert!(!calls.is_empty() && calls.len() < 20, "{}", calls.len());
    assert!(
        calls
            .iter()
            .all(|item| item.status != ItemStatus::InProgress)
    );
    engine.shutdown();
}

#[test]
fn a_subscriber_holding_more_bytes_than_its_budget_is_ended_and_replay_keeps_its_budget() {
    let tmp = tempdir().unwrap();
    let engine = bulky_engine(&tmp.path().join("store"), 30, 0);
    // Room for about ten of the calls' upserts unread, and as many kept for replay.
    engine.set_memory_budgets(700_000, 700_000, 64 << 20);
    let project = engine.add_project(tmp.path()).unwrap();
    let thread = engine
        .create_thread(new_thread(&project.id, "Lag"))
        .unwrap();
    let reading = engine.subscribe(Caller::Desktop);
    let idle = engine.subscribe(Caller::Desktop);
    engine.send(&thread.id, msg("m-lag", "go")).unwrap();

    // One that reads keeps up; one that does not is ended for lagging, by its bytes long before
    // its count ([`SUBSCRIPTION_QUEUE`]) is reached.
    let seen = recv_until(
        &reading,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.turn == 1 && t.state == ThreadState::Idle),
    );
    assert!(seen.len() < SUBSCRIPTION_QUEUE);
    assert!(idle.lagged());
    assert!(matches!(
        idle.recv_timeout(Duration::from_millis(200)),
        Err(RecvTimeoutError::Disconnected)
    ));

    // Replay keeps only the newest envelopes within its budget: from before the turn it says
    // resync, from just before the end it answers.
    let first = Cursor {
        epoch: seen[0].epoch.clone(),
        seq: seen[0].seq - 1,
    };
    assert_eq!(engine.since(&Caller::Desktop, &first), Replay::Resync);
    let last = seen.last().unwrap();
    let near_end = Cursor {
        epoch: last.epoch.clone(),
        seq: last.seq - 1,
    };
    assert!(
        matches!(engine.since(&Caller::Desktop, &near_end), Replay::Events(events) if events.len() == 1)
    );
    engine.shutdown();
}

// ---- The commands a turn left running: a failed listing, a slow one, and stopCommands ----

/// The fake agent, whose threads' commands are listed and ended as the test says: each listing
/// takes the next answer of `answers` (`None`: it fails), the last one again once they run out;
/// a thread whose turn's text holds "slow" is listed only after `slow`; `stop_commands` waits for
/// `release` while `ending` is set, and answers `stop_answer`. A turn that starts while commands are
/// ended is counted in `started_while_ending`.
struct CommandsAgent {
    inner: FakeProvider,
    answers: Mutex<std::collections::VecDeque<Option<usize>>>,
    last: Mutex<Option<usize>>,
    listed: Mutex<Vec<(String, Instant)>>,
    texts: Arc<Mutex<HashMap<String, String>>>,
    slow: Duration,
    ending: AtomicBool,
    started_ending: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    stop_answer: Mutex<Result<(), String>>,
    started_while_ending: std::sync::atomic::AtomicUsize,
}

impl CommandsAgent {
    fn new(answers: Vec<Option<usize>>) -> Self {
        Self {
            inner: FakeProvider::new(Duration::from_millis(1)),
            answers: Mutex::new(answers.into()),
            last: Mutex::new(Some(0)),
            listed: Mutex::new(Vec::new()),
            texts: Arc::new(Mutex::new(HashMap::new())),
            slow: Duration::from_secs(2),
            ending: AtomicBool::new(false),
            started_ending: Mutex::new(None),
            release: Mutex::new(None),
            stop_answer: Mutex::new(Ok(())),
            started_while_ending: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn listed(&self) -> Vec<(String, Instant)> {
        self.listed.lock().unwrap().clone()
    }
}

/// Remembers the native id a turn gets, with the turn's text.
struct NativeOf<'a> {
    sink: &'a dyn Sink,
    text: String,
    texts: Arc<Mutex<HashMap<String, String>>>,
}

impl Sink for NativeOf<'_> {
    fn event(&self, event: ProviderEvent) {
        if let ProviderEvent::NativeId(id) = &event {
            self.texts
                .lock()
                .unwrap()
                .insert(id.clone(), self.text.clone());
        }
        self.sink.event(event);
    }
}

impl Provider for CommandsAgent {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if self.ending.load(Ordering::SeqCst) {
            self.started_while_ending.fetch_add(1, Ordering::SeqCst);
        }
        let native = NativeOf {
            sink,
            text: request.text.clone(),
            texts: Arc::clone(&self.texts),
        };
        self.inner.run_turn(request, &native, stop)
    }

    fn background_commands(
        &self,
        native_id: &str,
    ) -> Option<Vec<relay_agents::model::BackgroundCommand>> {
        let slow = self
            .texts
            .lock()
            .unwrap()
            .get(native_id)
            .is_some_and(|text| text.contains("slow"));
        if slow {
            std::thread::sleep(self.slow);
        }
        self.listed
            .lock()
            .unwrap()
            .push((native_id.to_owned(), Instant::now()));
        let answer = {
            let mut answers = self.answers.lock().unwrap();
            match answers.pop_front() {
                Some(answer) => {
                    *self.last.lock().unwrap() = answer;
                    answer
                }
                None => *self.last.lock().unwrap(),
            }
        };
        answer.map(|count| {
            (0..count)
                .map(|n| relay_agents::model::BackgroundCommand {
                    command: format!("server {n}"),
                    cwd: "/tmp".to_owned(),
                })
                .collect()
        })
    }

    fn stop_commands(&self, _native_id: &str) -> Result<(), String> {
        self.ending.store(true, Ordering::SeqCst);
        if let Some(started) = self.started_ending.lock().unwrap().take() {
            let _ = started.send(());
        }
        let release = self.release.lock().unwrap().take();
        if let Some(release) = release {
            let _ = release.recv_timeout(WAIT_TIMEOUT);
        }
        self.ending.store(false, Ordering::SeqCst);
        self.stop_answer.lock().unwrap().clone()
    }
}

fn commands_engine(dir: &Path, agent: &Arc<CommandsAgent>) -> (Arc<Engine>, String) {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::clone(agent) as Arc<dyn Provider>);
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let folder = dir.join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap().id;
    (engine, project)
}

fn commands_of(env: &Envelope, thread: &str) -> Option<u32> {
    match &env.op {
        Op::ThreadUpsert { thread: t } if t.id == thread => Some(t.background_commands),
        _ => None,
    }
}

/// A listing that fails keeps the count known before and is tried again, each time a little
/// later; only a complete listing changes the count, and none left ends the reading.
#[test]
fn a_failed_listing_keeps_the_count_and_is_read_again_later() {
    let tmp = tempdir().unwrap();
    let agent = Arc::new(CommandsAgent::new(vec![Some(2), None, None, None, Some(0)]));
    let (engine, project) = commands_engine(tmp.path(), &agent);
    engine.set_commands_every(Duration::from_millis(100));
    let desk = engine.subscribe(Caller::Desktop);
    let thread = engine.create_thread(new_thread(&project, "T")).unwrap().id;
    engine.send(&thread, msg("m-1", "say hi")).unwrap();

    let seen = recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(2)
    });
    assert!(
        seen.iter()
            .all(|env| commands_of(env, &thread) != Some(2) || env == seen.last().unwrap())
    );
    // Through the failed listings the count stays; the complete one that finds none ends it.
    let seen = recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(0)
    });
    let changes: Vec<u32> = seen
        .iter()
        .filter_map(|env| commands_of(env, &thread))
        .filter(|count| *count != 2)
        .collect();
    assert_eq!(changes, [0], "{seen:#?}");
    let listed = agent.listed();
    assert_eq!(listed.len(), 5, "{listed:?}");
    // The waits after failed listings grow: 100, 200, 400 ms (and the first one 100 ms).
    let gaps: Vec<Duration> = listed.windows(2).map(|w| w[1].1 - w[0].1).collect();
    assert!(gaps[1] >= Duration::from_millis(90), "{gaps:?}");
    assert!(gaps[2] >= Duration::from_millis(190), "{gaps:?}");
    assert!(gaps[3] >= Duration::from_millis(390), "{gaps:?}");
    // None left: no more reading.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(agent.listed().len(), 5);
    let saved = engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(saved.background_commands, 0);
    engine.shutdown();
}

/// A thread whose listing is slow never holds up the listing of another thread.
#[test]
fn a_slow_listing_does_not_hold_up_another_threads() {
    let tmp = tempdir().unwrap();
    let agent = Arc::new(CommandsAgent::new(vec![Some(1)]));
    let (engine, project) = commands_engine(tmp.path(), &agent);
    let desk = engine.subscribe(Caller::Desktop);
    let slow = engine
        .create_thread(new_thread(&project, "Slow"))
        .unwrap()
        .id;
    let fast = engine
        .create_thread(new_thread(&project, "Fast"))
        .unwrap()
        .id;

    engine.send(&slow, msg("m-1", "say slow")).unwrap();
    recv_until(
        &desk,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == slow && thread.turn == 1 && thread.state == ThreadState::Idle),
    );
    // The slow listing has started (it waits two seconds) when the other thread's turn ends.
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    engine.send(&fast, msg("m-2", "say fast")).unwrap();
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &fast) == Some(1)
    });
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the fast thread waited {:?}",
        started.elapsed()
    );
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &slow) == Some(1)
    });
    engine.shutdown();
}

/// While `thread.stopCommands` ends a thread's commands, a turn of that thread never starts: a
/// message sent then waits until they are ended. A clean the agent could not do is said so.
#[test]
fn no_turn_starts_while_stop_commands_ends_the_threads_commands() {
    let tmp = tempdir().unwrap();
    let agent = Arc::new(CommandsAgent::new(vec![Some(1)]));
    let (engine, project) = commands_engine(tmp.path(), &agent);
    let desk = engine.subscribe(Caller::Desktop);
    let thread = engine.create_thread(new_thread(&project, "T")).unwrap().id;
    engine.send(&thread, msg("m-1", "say one")).unwrap();
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(1)
    });

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *agent.started_ending.lock().unwrap() = Some(started_tx);
    *agent.release.lock().unwrap() = Some(release_rx);
    let stopping = {
        let engine = Arc::clone(&engine);
        let thread = thread.clone();
        std::thread::spawn(move || {
            engine.call(
                &Caller::Desktop,
                "thread.stopCommands",
                serde_json::json!({ "id": thread }),
            )
        })
    };
    started_rx.recv_timeout(WAIT_TIMEOUT).unwrap();

    // A message sent while the commands are ended waits.
    let sent = engine.send(&thread, msg("m-2", "say two")).unwrap();
    assert!(sent.queued);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(agent.started_while_ending.load(Ordering::SeqCst), 0);
    let waiting = engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(waiting.state, ThreadState::Queued);
    assert_eq!(waiting.turn, 1);

    // Once they are ended, it runs.
    release_tx.send(()).unwrap();
    assert_eq!(stopping.join().unwrap().unwrap(), serde_json::json!({}));
    recv_until(
        &desk,
        WAIT_TIMEOUT,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.turn == 2 && t.state == ThreadState::Idle),
    );
    assert_eq!(agent.started_while_ending.load(Ordering::SeqCst), 0);

    // An agent that could not end them says so; the count stays.
    *agent.stop_answer.lock().unwrap() = Err("The agent could not end them.".to_owned());
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(1)
    });
    let err = engine
        .call(
            &Caller::Desktop,
            "thread.stopCommands",
            serde_json::json!({ "id": thread }),
        )
        .unwrap_err();
    assert_eq!(err.message, "The agent could not end them.");
    let saved = engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(saved.background_commands, 1);
    engine.shutdown();
}

/// The commands a thread left on a provider that was replaced while another turn runs on it are
/// still counted, and `thread.stopCommands` ends them there too.
#[test]
fn a_replaced_provider_that_still_runs_is_asked_for_the_commands_it_holds() {
    let tmp = tempdir().unwrap();
    let old = Arc::new(CommandsAgent::new(vec![Some(1)]));
    let (engine, project) = commands_engine(tmp.path(), &old);
    engine.set_commands_every(Duration::from_millis(50));
    let desk = engine.subscribe(Caller::Desktop);
    let busy = engine.create_thread(new_thread(&project, "A")).unwrap().id;
    engine.send(&busy, msg("m-1", "wait")).unwrap();
    let thread = engine.create_thread(new_thread(&project, "B")).unwrap().id;
    engine.send(&thread, msg("m-2", "say hi")).unwrap();
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(1)
    });

    let new = Arc::new(CommandsAgent::new(vec![Some(0)]));
    engine.set_provider(Agent::Claude, Some(Arc::clone(&new) as Arc<dyn Provider>));
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while new.listed().len() < 3 {
        assert!(Instant::now() < deadline, "the new provider was not asked");
        std::thread::sleep(Duration::from_millis(10));
    }
    let count = || {
        engine
            .with_store(|s| s.thread(&thread))
            .unwrap()
            .unwrap()
            .background_commands
    };
    assert_eq!(count(), 1);

    // Stop succeeds only when every provider ended them.
    let stop = || {
        engine.call(
            &Caller::Desktop,
            "thread.stopCommands",
            serde_json::json!({ "id": thread }),
        )
    };
    *old.stop_answer.lock().unwrap() = Err("The agent could not end them.".to_owned());
    assert_eq!(stop().unwrap_err().message, "The agent could not end them.");
    assert_eq!(count(), 1);
    *old.stop_answer.lock().unwrap() = Ok(());
    *old.last.lock().unwrap() = Some(0);
    stop().unwrap();
    assert_eq!(count(), 0);
    engine.shutdown();
}

/// An agent taken away took its commands with it: the count goes to none, and Stop does not fail.
#[test]
fn a_removed_provider_leaves_no_commands_behind() {
    let tmp = tempdir().unwrap();
    let agent = Arc::new(CommandsAgent::new(vec![Some(1)]));
    let (engine, project) = commands_engine(tmp.path(), &agent);
    engine.set_commands_every(Duration::from_millis(100));
    let desk = engine.subscribe(Caller::Desktop);
    let thread = engine.create_thread(new_thread(&project, "T")).unwrap().id;
    engine.send(&thread, msg("m-1", "say hi")).unwrap();
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(1)
    });

    engine.set_provider(Agent::Claude, None);
    recv_until(&desk, WAIT_TIMEOUT, |env| {
        commands_of(env, &thread) == Some(0)
    });
    engine
        .call(
            &Caller::Desktop,
            "thread.stopCommands",
            serde_json::json!({ "id": thread }),
        )
        .unwrap();
    engine.shutdown();
}
