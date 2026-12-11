//! `search` and `thread.open` around a match (B6a): titles and user and assistant messages,
//! matched as a plain substring after Unicode lower-casing, newest first, only what the caller
//! may see; a page of a thread's items around one of them, or after a `seq`.
#[path = "support/rights.rs"]
mod rights;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_agents::api::{ApiCode, SearchAnswer, ThreadOpenAnswer};
use relay_agents::engine::Engine;
use relay_agents::model::{AccessMode, Agent, Caller, ItemKind, ItemStatus, NoticeLevel};
use relay_agents::provider::Provider;
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::{Imported, NewThread, Store};
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::tempdir;

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(1_765_000_000_000) };
}

/// Every write is a millisecond later than the one before.
fn tick() -> i64 {
    NOW.with(|now| {
        let next = now.get() + 1;
        now.set(next);
        next
    })
}

fn open_store(dir: &Path) -> Store {
    Store::open_with(dir, LockBy::Cli, tick).unwrap()
}

fn engine(store: Store) -> Arc<Engine> {
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::new(FakeProvider::new(Duration::ZERO)));
    rights::allowing(Engine::new(store, providers).unwrap())
}

fn new_thread(project_id: &str, title: &str) -> NewThread {
    NewThread {
        project_id: project_id.to_owned(),
        agent: Agent::Codex,
        account_id: None,
        account_name: None,
        native_id: None,
        title: title.to_owned(),
        model: None,
        effort: None,
        access: AccessMode::Ask,
    }
}

fn user(text: &str) -> ItemKind {
    ItemKind::UserMessage {
        text: text.to_owned(),
        attachments: vec![],
        client_msg_id: None,
    }
}

fn agent(text: &str) -> ItemKind {
    ItemKind::AssistantMessage {
        text: text.to_owned(),
        truncated: false,
    }
}

fn add(store: &Store, thread_id: &str, kind: ItemKind) -> String {
    store
        .append_item(thread_id, 1, kind, ItemStatus::Completed)
        .unwrap()
        .id
}

fn search(engine: &Engine, caller: &Caller, params: Value) -> Result<SearchAnswer, ApiCode> {
    engine
        .call(caller, "search", params)
        .map(|answer| serde_json::from_value(answer).unwrap())
        .map_err(|err| err.code)
}

fn find(engine: &Engine, query: &str) -> SearchAnswer {
    search(engine, &Caller::Desktop, json!({ "query": query })).unwrap()
}

fn items(answer: &SearchAnswer) -> Vec<&str> {
    answer.messages.iter().map(|m| m.item_id.as_str()).collect()
}

struct World {
    _dir: tempfile::TempDir,
    _folders: Vec<tempfile::TempDir>,
    engine: Arc<Engine>,
    desk: String,
    phone: String,
}

impl World {
    /// The rows of the message index, read beside the store.
    fn index_rows(&self) -> i64 {
        let db = rusqlite::Connection::open(self._dir.path().join("sessions/sessions.db")).unwrap();
        let numbered: i64 = db
            .query_row("SELECT count(*) FROM search_items", [], |row| row.get(0))
            .unwrap();
        let matched: i64 = db
            .query_row(
                "SELECT count(*) FROM search_text WHERE search_text MATCH ?1",
                ["\"needle\""],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(numbered, matched);
        numbered
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

/// A desktop-only project and one open to phones, each with a thread.
fn world(build: impl FnOnce(&Store, &str, &str)) -> World {
    let dir = tempdir().unwrap();
    let folders = vec![tempdir().unwrap(), tempdir().unwrap()];
    let store = open_store(&dir.path().join("sessions"));
    let desk = store.add_project(folders[0].path()).unwrap().id;
    let phone = store.add_project(folders[1].path()).unwrap().id;
    store.set_project_phone(&phone, true).unwrap();
    build(&store, &desk, &phone);
    World {
        _dir: dir,
        _folders: folders,
        engine: engine(store),
        desk,
        phone,
    }
}

#[test]
fn words_in_a_title_a_message_or_both_newest_first_and_case_blind() {
    let mut ids = HashMap::new();
    let w = world(|store, desk, _| {
        let a = store
            .create_thread(new_thread(desk, "Release NOTES"))
            .unwrap();
        let b = store
            .create_thread(new_thread(desk, "Fix the build"))
            .unwrap();
        ids.insert("a", a.id.clone());
        ids.insert("b", b.id.clone());
        ids.insert(
            "a1",
            add(store, &a.id, user("Write the release notes, please")),
        );
        ids.insert("a2", add(store, &a.id, agent("The notes are done.")));
        ids.insert("b1", add(store, &b.id, user("Why does the build fail?")));
        ids.insert(
            "b2",
            add(store, &b.id, agent("A missing NOTE in the changelog.")),
        );
        // Not a message: never searched.
        store
            .append_item(
                &b.id,
                1,
                ItemKind::Notice {
                    level: NoticeLevel::Info,
                    code: "x".to_owned(),
                    text: "notes".to_owned(),
                },
                ItemStatus::Completed,
            )
            .unwrap();
    });

    // In a title and in messages: titles by their activity, messages by when they were written.
    let both = find(&w.engine, "notes");
    assert_eq!(both.threads, vec![ids["a"].clone()]);
    assert_eq!(items(&both), vec![ids["a2"].as_str(), ids["a1"].as_str()]);
    // A plain substring after lower-casing: "NOTE" is in "notes" and in "NOTE".
    let part = find(&w.engine, "NoTe");
    assert_eq!(part.threads, vec![ids["a"].clone()]);
    assert_eq!(
        items(&part),
        vec![ids["b2"].as_str(), ids["a2"].as_str(), ids["a1"].as_str()]
    );
    // Only in a message.
    let message = find(&w.engine, "BUILD FAIL");
    assert!(message.threads.is_empty());
    assert_eq!(items(&message), vec![ids["b1"].as_str()]);
    assert_eq!(message.messages[0].thread_id, ids["b"]);
    assert_eq!(message.messages[0].snippet, "Why does the build fail?");
    assert!(message.messages[0].at > 1_765_000_000_000);
    // Only in a title.
    let title = find(&w.engine, "fix the");
    assert_eq!(title.threads, vec![ids["b"].clone()]);
    assert!(title.messages.is_empty());
    // Under three characters: titles only.
    let short = find(&w.engine, "no");
    assert_eq!(short.threads, vec![ids["a"].clone()]);
    assert!(short.messages.is_empty());
    // Nothing for nothing.
    let empty = find(&w.engine, "");
    assert!(empty.threads.is_empty() && empty.messages.is_empty());
    assert!(find(&w.engine, "absent words").messages.is_empty());
}

#[test]
fn the_query_is_data_never_pattern_or_query_syntax() {
    let mut ids = HashMap::new();
    let w = world(|store, desk, _| {
        let t = store
            .create_thread(new_thread(desk, "100% done_now \"quoted\" 🧵"))
            .unwrap();
        ids.insert("t", t.id.clone());
        ids.insert("pct", add(store, &t.id, user("It is 100% done")));
        ids.insert("under", add(store, &t.id, user("call done_now() here")));
        ids.insert(
            "quote",
            add(store, &t.id, agent("He said \"ship it\" and left")),
        );
        ids.insert("apos", add(store, &t.id, agent("It's the owner's call")));
        ids.insert("emoji", add(store, &t.id, user("Pull the 🧵 THREAD")));
        ids.insert("syntax", add(store, &t.id, user("a OR b NEAR(c) col:x *")));
        // What a pattern would match, but the words do not.
        add(store, &t.id, user("100 percent doneXnow, shipit"));
    });

    let only = |query: &str| -> Vec<String> {
        items(&find(&w.engine, query))
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(only("100% done"), vec![ids["pct"].clone()]);
    assert_eq!(only("done_now"), vec![ids["under"].clone()]);
    assert_eq!(only("\"ship it\""), vec![ids["quote"].clone()]);
    assert_eq!(only("it's"), vec![ids["apos"].clone()]);
    assert_eq!(only("🧵 thr"), vec![ids["emoji"].clone()]);
    assert_eq!(only("OR b NEAR(c) col:x *"), vec![ids["syntax"].clone()]);
    assert!(only("%").is_empty(), "a lone % is under three characters");
    assert!(only("1_0").is_empty());
    assert!(only("\"\"\"").is_empty());
    // In a title, `%`, `_`, a quote and an emoji match themselves too.
    for query in ["0%", "e_n", "\"q", "🧵"] {
        assert_eq!(
            find(&w.engine, query).threads,
            vec![ids["t"].clone()],
            "{query}"
        );
    }
    assert!(find(&w.engine, "_x").threads.is_empty());
    assert!(find(&w.engine, "%%").threads.is_empty());
}

#[test]
fn at_most_fifty_of_each_or_the_limit_asked_for_and_the_query_at_most_200_characters() {
    let w = world(|store, desk, _| {
        for n in 0..60 {
            let t = store
                .create_thread(new_thread(desk, &format!("needle {n}")))
                .unwrap();
            add(store, &t.id, user(&format!("a needle, number {n}")));
        }
    });
    let all = find(&w.engine, "needle");
    assert_eq!(all.threads.len(), 50);
    assert_eq!(all.messages.len(), 50);
    assert!(all.messages[0].snippet.ends_with("number 59"));
    let some = search(
        &w.engine,
        &Caller::Desktop,
        json!({ "query": "needle", "limit": 7 }),
    )
    .unwrap();
    assert_eq!(some.threads.len(), 7);
    assert_eq!(some.messages.len(), 7);
    assert_eq!(some.messages, all.messages[..7]);

    for limit in [0, 51] {
        assert_eq!(
            search(
                &w.engine,
                &Caller::Desktop,
                json!({ "query": "needle", "limit": limit })
            ),
            Err(ApiCode::Invalid)
        );
    }
    // Characters, not bytes: 200 emoji are fine, 201 characters are not.
    assert!(
        search(
            &w.engine,
            &Caller::Desktop,
            json!({ "query": "🧵".repeat(200) })
        )
        .is_ok()
    );
    assert_eq!(
        search(
            &w.engine,
            &Caller::Desktop,
            json!({ "query": "a".repeat(201) })
        ),
        Err(ApiCode::Invalid)
    );
    assert_eq!(
        search(&w.engine, &Caller::Desktop, json!({ "words": "needle" })),
        Err(ApiCode::Invalid)
    );
}

#[test]
fn a_device_sees_only_projects_open_to_phones_before_the_limit() {
    let mut ids = HashMap::new();
    let w = world(|store, desk, phone| {
        let open = store
            .create_thread(new_thread(phone, "Shared needle"))
            .unwrap();
        ids.insert("open", open.id.clone());
        ids.insert("open1", add(store, &open.id, user("needle on the phone")));
        // Newer, and in a project a phone may not see.
        let hidden = store
            .create_thread(new_thread(desk, "Private needle"))
            .unwrap();
        ids.insert("hidden", hidden.id.clone());
        ids.insert(
            "hidden1",
            add(store, &hidden.id, user("needle on the desk")),
        );
    });
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let seen = search(&w.engine, &phone, json!({ "query": "needle", "limit": 1 })).unwrap();
    assert_eq!(seen.threads, vec![ids["open"].clone()]);
    assert_eq!(items(&seen), vec![ids["open1"].as_str()]);

    let desk = search(
        &w.engine,
        &Caller::Desktop,
        json!({ "query": "needle", "limit": 1 }),
    )
    .unwrap();
    assert_eq!(desk.threads, vec![ids["hidden"].clone()]);
    assert_eq!(items(&desk), vec![ids["hidden1"].as_str()]);

    // Closing the project to phones hides it from them at once.
    w.engine.set_project_phone(&w.phone, false).unwrap();
    let none = search(&w.engine, &phone, json!({ "query": "needle" })).unwrap();
    assert!(none.threads.is_empty() && none.messages.is_empty());
    let _ = &w.desk;
}

#[test]
fn a_search_reads_on_a_connection_of_its_own_without_the_engines_lock() {
    let w = world(|store, desk, _| {
        let thread = store
            .create_thread(new_thread(desk, "Lock needle"))
            .unwrap();
        add(store, &thread.id, user("a needle in the message"));
    });
    let searcher = w.engine.with_store(|store| Ok(store.searcher())).unwrap();

    // While the engine's lock (and with it the store) is held, the search still answers.
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let engine = Arc::clone(&w.engine);
    let holder = std::thread::spawn(move || {
        engine
            .with_store(|_| {
                held_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(800));
                Ok(())
            })
            .unwrap();
    });
    held_rx.recv().unwrap();
    let started = Instant::now();
    let hits = searcher.search("needle", 50, None, &[]).unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(hits.threads.len(), 1);
    assert_eq!(hits.messages.len(), 1);
    holder.join().unwrap();

    // And it sees what was written since, as `search` does.
    let found = find(&w.engine, "needle");
    assert_eq!(found.threads.len(), 1);
    assert_eq!(found.messages.len(), 1);
}

#[test]
fn archived_threads_are_searched_and_removed_ones_are_gone() {
    let mut ids = HashMap::new();
    let w = world(|store, desk, _| {
        let kept = store
            .create_thread(new_thread(desk, "Kept needle"))
            .unwrap();
        ids.insert("kept", kept.id.clone());
        add(store, &kept.id, user("kept needle"));
        let gone = store
            .create_thread(new_thread(desk, "Gone needle"))
            .unwrap();
        ids.insert("gone", gone.id.clone());
        add(store, &gone.id, user("gone needle"));
    });
    w.engine
        .call(
            &Caller::Desktop,
            "thread.update",
            json!({ "id": ids["kept"], "archived": true }),
        )
        .unwrap();
    let before = find(&w.engine, "needle");
    assert_eq!(before.threads.len(), 2);
    assert_eq!(before.messages.len(), 2);

    w.engine
        .call(
            &Caller::Desktop,
            "thread.remove",
            json!({ "id": ids["gone"] }),
        )
        .unwrap();
    let after = find(&w.engine, "needle");
    assert_eq!(after.threads, vec![ids["kept"].clone()]);
    assert_eq!(after.messages.len(), 1);
    assert_eq!(after.messages[0].thread_id, ids["kept"]);
    // Its index rows went with its items.
    assert_eq!(w.index_rows(), 1);

    // A whole project goes the same way.
    assert_eq!(w.index_rows(), 1);
    let project = w
        .engine
        .with_store(|store| store.thread(&ids["kept"]))
        .unwrap()
        .unwrap()
        .project_id;
    w.engine.remove_project(&project).unwrap();
    let none = find(&w.engine, "needle");
    assert!(none.threads.is_empty() && none.messages.is_empty());
    assert_eq!(w.index_rows(), 0);
}

#[test]
fn a_renamed_thread_and_an_edited_message_are_found_by_their_new_words() {
    let w = world(|_, _, _| {});
    let thread = w
        .engine
        .call(
            &Caller::Desktop,
            "thread.create",
            json!({ "projectId": w.desk, "agent": "codex", "access": "ask", "title": "Old name" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.engine
        .call(
            &Caller::Desktop,
            "thread.update",
            json!({ "id": thread, "title": "Brand NEW name" }),
        )
        .unwrap();
    assert!(find(&w.engine, "old name").threads.is_empty());
    assert_eq!(find(&w.engine, "new name").threads, vec![thread.clone()]);

    // A message that streams in is found by what it says once saved, never by what it said.
    let item = w
        .engine
        .with_store(|store| {
            let mut item =
                store.append_item(&thread, 1, agent("first draft"), ItemStatus::InProgress)?;
            item.kind = agent("final answer");
            item.status = ItemStatus::Completed;
            store.save_item(&item)
        })
        .unwrap();
    assert!(find(&w.engine, "draft").messages.is_empty());
    assert_eq!(
        items(&find(&w.engine, "final answer")),
        vec![item.id.as_str()]
    );
}

#[test]
fn imported_history_is_found_like_any_message() {
    let w = world(|store, desk, _| {
        let mut thread = new_thread(desk, "Imported");
        thread.native_id = Some("native-1".to_owned());
        let imported = store
            .import_thread(
                thread,
                vec![
                    user("an older question about lifetimes"),
                    agent("an older answer about lifetimes"),
                ],
            )
            .unwrap();
        assert!(matches!(imported, Imported::Created { .. }));
    });
    let found = find(&w.engine, "LIFETIMES");
    assert_eq!(found.messages.len(), 2);
    assert!(found.messages[0].snippet.starts_with("an older answer"));
}

fn open(engine: &Engine, params: Value) -> Result<ThreadOpenAnswer, ApiCode> {
    engine
        .call(&Caller::Desktop, "thread.open", params)
        .map(|answer| serde_json::from_value(answer).unwrap())
        .map_err(|err| err.code)
}

fn seqs(page: &ThreadOpenAnswer) -> Vec<i64> {
    page.items.iter().map(|item| item.seq).collect()
}

#[test]
fn a_thread_opens_around_a_match_or_after_a_seq() {
    let mut ids: Vec<String> = Vec::new();
    let mut thread_id = String::new();
    let mut other_item = String::new();
    let w = world(|store, desk, _| {
        let t = store.create_thread(new_thread(desk, "Ten")).unwrap();
        for n in 1..=10 {
            ids.push(add(store, &t.id, user(&format!("message {n}"))));
        }
        thread_id = t.id;
        let other = store.create_thread(new_thread(desk, "Other")).unwrap();
        other_item = add(store, &other.id, user("elsewhere"));
    });
    let around = |n: usize, limit: usize| {
        open(
            &w.engine,
            json!({ "id": thread_id, "around": ids[n - 1], "limit": limit }),
        )
        .unwrap()
    };

    // The item sits in the middle, with more on both sides.
    let page = around(5, 4);
    assert_eq!(seqs(&page), vec![4, 5, 6, 7]);
    assert!(page.more && page.more_after);
    // Near either end the page fills from the other side.
    let page = around(10, 4);
    assert_eq!(seqs(&page), vec![7, 8, 9, 10]);
    assert!(page.more && !page.more_after);
    let page = around(1, 4);
    assert_eq!(seqs(&page), vec![1, 2, 3, 4]);
    assert!(!page.more && page.more_after);
    let page = around(6, 1);
    assert_eq!(seqs(&page), vec![6]);
    assert!(page.more && page.more_after);
    let page = around(3, 200);
    assert_eq!(seqs(&page), (1..=10).collect::<Vec<_>>());
    assert!(!page.more && !page.more_after);

    // After a seq: the next page.
    let page = open(
        &w.engine,
        json!({ "id": thread_id, "after": 7, "limit": 2 }),
    )
    .unwrap();
    assert_eq!(seqs(&page), vec![8, 9]);
    assert!(page.more && page.more_after);
    let page = open(
        &w.engine,
        json!({ "id": thread_id, "after": 8, "limit": 2 }),
    )
    .unwrap();
    assert_eq!(seqs(&page), vec![9, 10]);
    assert!(page.more && !page.more_after);
    let page = open(
        &w.engine,
        json!({ "id": thread_id, "after": 0, "limit": 3 }),
    )
    .unwrap();
    assert_eq!(seqs(&page), vec![1, 2, 3]);
    assert!(!page.more && page.more_after);

    // Before a seq and the newest page are as they were, and never say `moreAfter`.
    let page = open(
        &w.engine,
        json!({ "id": thread_id, "before": 5, "limit": 2 }),
    )
    .unwrap();
    assert_eq!(seqs(&page), vec![3, 4]);
    assert!(page.more && !page.more_after);
    let page = open(&w.engine, json!({ "id": thread_id, "limit": 3 })).unwrap();
    assert_eq!(seqs(&page), vec![8, 9, 10]);
    assert!(page.more && !page.more_after);

    // An item the thread does not hold is not found; two directions at once are refused.
    for missing in [other_item.as_str(), "nope"] {
        assert_eq!(
            open(&w.engine, json!({ "id": thread_id, "around": missing })).map(|_| ()),
            Err(ApiCode::NotFound)
        );
    }
    for both in [
        json!({ "id": thread_id, "around": ids[0], "before": 3 }),
        json!({ "id": thread_id, "after": 1, "before": 3 }),
        json!({ "id": thread_id, "after": 1, "around": ids[0] }),
    ] {
        assert_eq!(open(&w.engine, both).map(|_| ()), Err(ApiCode::Invalid));
    }
}

/// 5,000 threads' titles and 200,000 message items: a search answers in under 300 ms. Run with
/// `cargo test --release -p relay-agents --test search -- --ignored --nocapture`.
#[test]
#[ignore = "builds a large store; run by hand to measure"]
fn search_over_5000_threads_and_200000_messages_answers_in_under_300_ms() {
    const THREADS: usize = 5_000;
    const PER_THREAD: usize = 40;
    let words = [
        "build", "release", "notes", "lifetime", "borrow", "query", "index", "panic", "thread",
        "window", "button", "layout", "deploy", "cache", "token", "schema", "parser", "render",
        "socket", "commit",
    ];
    let dir = tempdir().unwrap();
    let folder = tempdir().unwrap();
    let store = open_store(&dir.path().join("sessions"));
    let project = store.add_project(folder.path()).unwrap().id;
    // A phone sees one small project, written first: every other match is passed over.
    let phone_folder = tempdir().unwrap();
    let phone_project = store.add_project(phone_folder.path()).unwrap().id;
    store.set_project_phone(&phone_project, true).unwrap();
    let mut first = new_thread(&phone_project, "Phone session about the release");
    first.native_id = Some("native-phone".to_owned());
    store
        .import_thread(first, vec![user("the release notes, from the phone")])
        .unwrap();
    let built = Instant::now();
    for t in 0..THREADS {
        let mut thread = new_thread(
            &project,
            &format!("Session {t} about the {}", words[t % 20]),
        );
        thread.native_id = Some(format!("native-{t}"));
        let history = (0..PER_THREAD)
            .map(|i| {
                let n = t * PER_THREAD + i;
                let text = format!(
                    "Message {n}: the {} of the {} needs a look before the {} goes out; \
                     see item {} and the {} near line {}.",
                    words[n % 20],
                    words[(n / 3) % 20],
                    words[(n / 7) % 20],
                    n * 31 % 9973,
                    words[(n / 11) % 20],
                    n % 997,
                );
                if i % 2 == 0 {
                    user(&text)
                } else {
                    agent(&text)
                }
            })
            .collect();
        store.import_thread(thread, history).unwrap();
    }
    println!(
        "built {} items in {:?}",
        THREADS * PER_THREAD,
        built.elapsed()
    );
    let engine = engine(store);

    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    for caller in [Caller::Desktop, phone] {
        for query in [
            "release",
            "Message 123456",
            "item 4242",
            "zzzz-absent",
            "the",
            "Session 49",
        ] {
            let started = Instant::now();
            let answer = search(&engine, &caller, json!({ "query": query })).unwrap();
            let took = started.elapsed();
            println!(
                "{caller:?} {query:?}: {} titles, {} messages in {took:?}",
                answer.threads.len(),
                answer.messages.len()
            );
            assert!(took < Duration::from_millis(300), "{query:?} took {took:?}");
        }
    }
    engine.shutdown();
}
