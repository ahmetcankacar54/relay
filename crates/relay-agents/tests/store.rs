use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use relay_agents::model::{
    AccessMode, Agent, Failure, FailureClass, Item, ItemKind, ItemStatus, MAX_OUTPUT, MAX_TEXT,
    Message, MessageState, NoticeLevel, Thread, ThreadState, TurnOptions, capped,
};
use relay_agents::store::{
    Continuation, ContinueTarget, Imported, NewThread, Store, StoreError, TurnEnding,
};
use relay_core::process_lock::LockBy;
use tempfile::tempdir;

thread_local! {
    static TEST_NOW: Cell<i64> = const { Cell::new(1_750_000_000_000) };
}

fn set_clock(ms: i64) {
    TEST_NOW.with(|cell| cell.set(ms));
}

fn advance_clock(delta_ms: i64) -> i64 {
    TEST_NOW.with(|cell| {
        let next = cell.get() + delta_ms;
        cell.set(next);
        next
    })
}

fn test_clock() -> i64 {
    TEST_NOW.with(Cell::get)
}

fn open_test_store(dir: &Path) -> Store {
    Store::open_with(dir, LockBy::Cli, test_clock).unwrap()
}

fn new_thread(project_id: &str, agent: Agent, title: &str) -> NewThread {
    NewThread {
        project_id: project_id.to_string(),
        agent,
        account_id: (agent == Agent::Claude).then(|| "acct-1".to_string()),
        account_name: (agent == Agent::Claude).then(|| "Personal".to_string()),
        native_id: None,
        title: title.to_string(),
        model: Some("model-a".to_string()),
        effort: Some("medium".to_string()),
        access: AccessMode::Edit,
    }
}

fn sample_message(id: &str, thread_id: &str, text: &str, created_at: i64) -> Message {
    Message {
        id: id.to_string(),
        thread_id: thread_id.to_string(),
        text: text.to_string(),
        attachments: vec![],
        options: TurnOptions {
            model: Some("model-a".to_string()),
            effort: None,
            access: AccessMode::Ask,
        },
        state: MessageState::Queued,
        item_id: None,
        device: None,
        created_at,
        started_at: None,
        ended_at: None,
    }
}

#[test]
fn store_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Store>();
}

#[cfg(unix)]
#[test]
fn folder_database_wal_shm_and_attachments_are_private() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("sessions-data");
    set_clock(1_750_000_000_000);
    let store = Store::open_with(&dir, LockBy::App, test_clock).unwrap();

    let proj = store.add_project("/tmp/private-proj").unwrap();
    let thread = store
        .create_thread(new_thread(&proj.id, Agent::Claude, "Secret"))
        .unwrap();
    let att = store
        .add_attachment(&thread.id, "note.txt", "text/plain", b"classified")
        .unwrap();
    let att_path = store.attachment_path(&att.id).unwrap();

    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;

    assert_eq!(mode(&dir), 0o700, "store dir must be 0700");
    assert_eq!(
        mode(&dir.join("sessions.db")),
        0o600,
        "sessions.db must be 0600"
    );
    assert_eq!(
        mode(&dir.join("owner.lock")),
        0o600,
        "owner.lock must be 0600"
    );
    for sidecar in ["sessions.db-wal", "sessions.db-shm"] {
        let path = dir.join(sidecar);
        assert!(
            path.exists(),
            "{sidecar} must exist while WAL connection is open"
        );
        assert_eq!(
            mode(&path) & 0o077,
            0,
            "{sidecar} must not be group/world accessible, got {:o}",
            mode(&path)
        );
    }
    assert_eq!(
        mode(&dir.join("attachments")),
        0o700,
        "attachments dir must be 0700"
    );
    assert_eq!(
        mode(&dir.join("attachments").join(&thread.id)),
        0o700,
        "thread attachments dir must be 0700"
    );
    assert_eq!(mode(&att_path), 0o600, "attachment file must be 0600");
}

#[test]
fn second_open_is_busy_until_first_is_dropped() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("locked");

    let first = Store::open(&dir, LockBy::App).unwrap();
    let second = Store::open(&dir, LockBy::Cli);
    assert!(
        matches!(second, Err(StoreError::Busy(_))),
        "expected Busy while first store is alive"
    );

    drop(first);

    let reopened = Store::open(&dir, LockBy::Cli).unwrap();
    assert!(reopened.projects().unwrap().is_empty());
}

#[test]
fn newer_schema_version_fails_with_newer_and_releases_lock() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("future");

    {
        let _store = open_test_store(&dir);
    }

    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute(
        "UPDATE meta SET value = '14' WHERE key = 'schema_version'",
        [],
    )
    .unwrap();
    drop(db);

    let err = Store::open_with(&dir, LockBy::Cli, test_clock)
        .err()
        .expect("expected Newer error");
    assert!(
        matches!(
            err,
            StoreError::Newer {
                found: 14,
                supported: 13
            }
        ),
        "unexpected error: {err:?}"
    );

    // Owner lock must have been released after the failed open.
    assert!(!dir.join("owner.lock").exists());
}

/// The tables as schema version 1 made them.
const SCHEMA_V1: &str = "
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE projects (
        id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
        phone INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL
    );
    CREATE TABLE threads (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        agent TEXT NOT NULL, account_id TEXT, account_name TEXT, native_id TEXT,
        title TEXT NOT NULL, model TEXT, effort TEXT, access TEXT NOT NULL, state TEXT NOT NULL,
        unread INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
        archived INTEGER NOT NULL DEFAULT 0, error_json TEXT, turn INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
    );
    CREATE INDEX idx_threads_project ON threads(project_id);
    CREATE INDEX idx_threads_updated ON threads(updated_at DESC);
    CREATE TABLE items (
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL, id TEXT NOT NULL UNIQUE, turn INTEGER NOT NULL,
        status TEXT NOT NULL, kind_type TEXT NOT NULL, kind_json TEXT NOT NULL,
        created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
        PRIMARY KEY (thread_id, seq)
    );
    CREATE TABLE messages (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        queue_pos INTEGER NOT NULL, text TEXT NOT NULL, attachments_json TEXT NOT NULL,
        options_json TEXT NOT NULL, state TEXT NOT NULL, item_id TEXT, device TEXT,
        created_at INTEGER NOT NULL, started_at INTEGER, ended_at INTEGER
    );
    CREATE INDEX idx_messages_thread_queue ON messages(thread_id, queue_pos);
    CREATE TABLE attachments (
        id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        name TEXT NOT NULL, mime TEXT NOT NULL, bytes INTEGER NOT NULL
    );
    CREATE INDEX idx_attachments_thread ON attachments(thread_id);
    INSERT INTO meta (key, value) VALUES ('schema_version', '1');
    INSERT INTO projects (id, path, name, phone, created_at) VALUES ('p1', '/tmp/old', 'old', 0, 1);
    INSERT INTO threads (id, project_id, agent, native_id, title, access, state, created_at, updated_at)
        VALUES ('t1', 'p1', 'antigravity', 'agy-session-1', 'Old thread', 'ask', 'idle', 1, 1);
    INSERT INTO messages (id, thread_id, queue_pos, text, attachments_json, options_json, state, created_at)
        VALUES ('m1', 't1', 1, 'later', '[]', '{\"access\":\"ask\"}', 'queued', 2);
";

/// Rows with attachments for a store of schema version 1 or 2: `a-sent` carried by a message that
/// ran, `a-queued` by a queued one, `a-free` by none, `a-removed` only by a removed message.
const OLD_ATTACHMENTS: &str = "
    INSERT INTO attachments (id, thread_id, name, mime, bytes) VALUES
        ('a-sent', 't1', 'sent.png', 'image/png', 4),
        ('a-queued', 't1', 'queued.png', 'image/png', 4),
        ('a-free', 't1', 'free.png', 'image/png', 4),
        ('a-removed', 't1', 'removed.png', 'image/png', 4);
    INSERT INTO messages (id, thread_id, queue_pos, text, attachments_json, options_json, state, created_at)
        VALUES ('m-sent', 't1', 2, 'look', '[\"a-sent\"]', '{\"access\":\"ask\"}', 'completed', 3),
               ('m-queued', 't1', 3, 'and this', '[\"a-queued\",\"a-sent\"]', '{\"access\":\"ask\"}', 'queued', 4);
";

/// Items of a store of schema version 1 to 3: the owner's message, a tool call and the agent's
/// answer, all holding "needle"; only the two messages are searched.
const OLD_ITEMS: &str = r#"
    INSERT INTO items (thread_id, seq, id, turn, status, kind_type, kind_json, created_at, updated_at)
    VALUES
        ('t1', 1, 'i-user', 1, 'completed', 'user-message',
         '{"type":"user-message","text":"Where is the Ünïcode NEEDLE?","attachments":[]}', 10, 10),
        ('t1', 2, 'i-tool', 1, 'completed', 'tool-call',
         '{"type":"tool-call","tool":"command","title":"grep needle","truncated":false,"diffs":[]}', 11, 11),
        ('t1', 3, 'i-agent', 1, 'completed', 'assistant-message',
         '{"type":"assistant-message","text":"Found the needle.","truncated":false}', 12, 12);
"#;

fn write_old_store(dir: &Path, version: i64) {
    fs::create_dir_all(dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(SCHEMA_V1).unwrap();
    if version >= 2 {
        db.execute_batch(
            "ALTER TABLE threads ADD COLUMN native_record TEXT;
             UPDATE meta SET value = '2' WHERE key = 'schema_version';
             INSERT INTO messages (id, thread_id, queue_pos, text, attachments_json, options_json, state, created_at)
                 VALUES ('m-removed', 't1', 5, 'gone', '[\"a-removed\"]', '{\"access\":\"ask\"}', 'removed', 5);",
        )
        .unwrap();
    }
    db.execute_batch(OLD_ATTACHMENTS).unwrap();
    db.execute_batch(OLD_ITEMS).unwrap();
    if version >= 3 {
        db.execute_batch(
            "ALTER TABLE attachments ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE attachments ADD COLUMN device TEXT;
             CREATE TABLE message_attachments (
                 message_id    TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                 attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,
                 PRIMARY KEY (message_id, attachment_id)
             );
             CREATE INDEX idx_message_attachments_attachment
                 ON message_attachments(attachment_id);
             INSERT OR IGNORE INTO message_attachments (message_id, attachment_id)
                 SELECT m.id, j.value
                 FROM messages m, json_each(m.attachments_json) j
                 WHERE m.state != 'removed'
                   AND j.value IN (SELECT a.id FROM attachments a WHERE a.thread_id = m.thread_id);
             UPDATE attachments SET created_at = 1760000000000;
             UPDATE meta SET value = '3' WHERE key = 'schema_version';",
        )
        .unwrap();
    }
    drop(db);
    for id in ["a-sent", "a-queued", "a-free", "a-removed"] {
        let folder = dir.join("attachments").join("t1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(id), b"\x89PNG").unwrap();
    }
}

#[test]
fn a_store_of_every_earlier_schema_version_opens_and_keeps_its_attachments() {
    for version in [1, 2, 3] {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join(format!("v{version}"));
        write_old_store(&dir, version);
        set_clock(1_760_000_000_000);
        let store = open_test_store(&dir);

        for id in ["a-sent", "a-queued", "a-free", "a-removed"] {
            let att = store.attachment(id).unwrap().expect(id);
            assert_eq!(att.thread_id, "t1");
            assert_eq!(att.mime, "image/png");
            assert!(store.attachment_path(id).unwrap().is_file(), "{id}");
        }
        // Messages keep what they carried; one only a removed message carried is unsent.
        assert!(!store.attachment_unsent("a-sent").unwrap());
        assert!(!store.attachment_unsent("a-queued").unwrap());
        assert!(store.attachment_unsent("a-free").unwrap());
        assert!(store.attachment_unsent("a-removed").unwrap());
        assert_eq!(
            store.message("m-queued").unwrap().unwrap().attachments,
            vec!["a-queued".to_owned(), "a-sent".to_owned()]
        );
        // Every earlier image is dated to the migration: none is a day old yet.
        let cutoff = 1_760_000_000_000 - 24 * 60 * 60 * 1000;
        assert!(store.sweep_unsent(cutoff).unwrap().is_empty());
        let swept = store.sweep_unsent(1_760_000_000_001).unwrap();
        assert_eq!(swept.len(), 2, "{swept:?}");
        // A carried one cannot be removed, until its queued message is taken out.
        assert!(matches!(
            store.remove_attachment("a-queued"),
            Err(StoreError::Owned)
        ));
        store.remove_queued("t1", "m-queued").unwrap();
        assert!(store.attachment_unsent("a-queued").unwrap());
        assert!(!store.attachment_unsent("a-sent").unwrap());
        store.remove_attachment("a-queued").unwrap();

        // Earlier titles and messages are found: the messages newest first, the tool call never.
        let hits = store.search("NEEDLE", 50, None, &[]).unwrap();
        let found: Vec<&str> = hits.messages.iter().map(|m| m.item_id.as_str()).collect();
        assert_eq!(found, vec!["i-agent", "i-user"], "version {version}");
        assert_eq!(hits.messages[1].snippet, "Where is the Ünïcode NEEDLE?");
        assert_eq!(hits.messages[1].at, 10);
        assert!(hits.threads.is_empty());
        let hits = store.search("ÜNÏCODE", 50, None, &[]).unwrap();
        assert_eq!(hits.messages.len(), 1);
        assert_eq!(
            store.search("old thr", 50, None, &[]).unwrap().threads,
            vec!["t1"]
        );
        drop(store);

        let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
        let found: String = db
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, "13");
    }
}

#[test]
fn a_store_written_by_schema_version_1_opens_and_is_moved_to_the_current_version() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("v1");
    fs::create_dir_all(&dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(SCHEMA_V1).unwrap();
    drop(db);

    {
        let store = open_test_store(&dir);
        let thread = store.thread("t1").unwrap().unwrap();
        assert_eq!(thread.native_id.as_deref(), Some("agy-session-1"));
        assert_eq!(thread.title, "Old thread");
        // A thread made before version 2 has no provider record yet.
        assert_eq!(store.native_record("t1").unwrap(), None);
        store
            .set_native_record("t1", r#"{"askMode":"default"}"#)
            .unwrap();
        assert_eq!(
            store.native_record("t1").unwrap().as_deref(),
            Some(r#"{"askMode":"default"}"#)
        );
        assert!(matches!(
            store.native_record("missing"),
            Err(StoreError::NotFound(_))
        ));

        // The new message state works on the old rows.
        assert_eq!(store.queued("t1").unwrap().len(), 1);
        store.remove_queued("t1", "m1").unwrap();
        assert!(store.queued("t1").unwrap().is_empty());
        assert_eq!(
            store.message("m1").unwrap().unwrap().state,
            MessageState::Removed
        );
    }

    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    let version: String = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "13");
    drop(db);

    // Opening it again keeps everything (the migration does not run twice).
    let store = open_test_store(&dir);
    assert_eq!(
        store.native_record("t1").unwrap().as_deref(),
        Some(r#"{"askMode":"default"}"#)
    );
}

#[test]
fn add_project_deduplicates_path_and_sets_folder_name() {
    let tmp = tempdir().unwrap();
    set_clock(1_000);
    let store = open_test_store(tmp.path());

    let p1 = store.add_project("/Users/me/projects/relay").unwrap();
    assert_eq!(p1.path, "/Users/me/projects/relay");
    assert_eq!(p1.name, "relay");
    assert!(!p1.phone);
    assert_eq!(p1.created_at, 1_000);
    assert_eq!(p1.id.len(), 32);

    advance_clock(500);
    let p2 = store.add_project("/Users/me/projects/relay").unwrap();
    assert_eq!(p1, p2);

    let p2_slash = store.add_project("/Users/me/projects/relay/").unwrap();
    assert_eq!(p1, p2_slash);

    let updated = store.set_project_phone(&p1.id, true).unwrap();
    assert!(updated.phone);

    let all = store.projects().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0], updated);
}

#[test]
fn remove_project_cascades_threads_items_messages_and_attachment_files() {
    let tmp = tempdir().unwrap();
    set_clock(2_000);
    let store = open_test_store(tmp.path());

    let p1 = store.add_project("/tmp/alpha").unwrap();
    let p2 = store.add_project("/tmp/beta").unwrap();

    let t1 = store
        .create_thread(new_thread(&p1.id, Agent::Claude, "Alpha work"))
        .unwrap();
    let t2 = store
        .create_thread(new_thread(&p2.id, Agent::Codex, "Beta work"))
        .unwrap();

    let i1 = store
        .append_item(
            &t1.id,
            1,
            ItemKind::UserMessage {
                text: "hi".to_string(),
                attachments: vec![],
                client_msg_id: None,
            },
            ItemStatus::Completed,
        )
        .unwrap();
    let (m1, inserted) = store
        .enqueue(sample_message("msg-a", &t1.id, "queued", 2_100))
        .unwrap();
    assert!(inserted);
    let a1 = store
        .add_attachment(&t1.id, "img.png", "image/png", b"\x89PNG\r\n")
        .unwrap();
    let a1_path = store.attachment_path(&a1.id).unwrap();
    assert!(a1_path.is_file());
    assert_eq!(fs::read(&a1_path).unwrap(), b"\x89PNG\r\n");

    let a2 = store
        .add_attachment(&t2.id, "keep.txt", "text/plain", b"keep")
        .unwrap();
    let a2_path = store.attachment_path(&a2.id).unwrap();
    assert!(a2_path.is_file());

    store.remove_project(&p1.id).unwrap();

    assert_eq!(store.projects().unwrap(), vec![p2]);
    assert_eq!(store.thread(&t1.id).unwrap(), None);
    assert_eq!(store.item(&i1.id).unwrap(), None);
    assert!(store.items(&t1.id, None, 10).unwrap().is_empty());
    assert_eq!(store.message(&m1.id).unwrap(), None);
    assert!(store.queued(&t1.id).unwrap().is_empty());
    assert!(matches!(
        store.attachment_path(&a1.id),
        Err(StoreError::NotFound(_))
    ));
    assert!(!a1_path.exists());
    assert!(!tmp.path().join("attachments").join(&t1.id).exists());

    // Other project's data and files stay untouched.
    assert!(store.thread(&t2.id).unwrap().is_some());
    assert!(a2_path.is_file());

    // Removing a single thread also removes its attachment files.
    store.remove_thread(&t2.id).unwrap();
    assert_eq!(store.thread(&t2.id).unwrap(), None);
    assert!(!a2_path.exists());
    assert!(!tmp.path().join("attachments").join(&t2.id).exists());
}

#[test]
fn threads_order_by_updated_at_desc_and_filter_archived() {
    let tmp = tempdir().unwrap();
    set_clock(10_000);
    let store = open_test_store(tmp.path());
    let proj = store.add_project("/tmp/repo").unwrap();

    let mut t1 = store
        .create_thread(new_thread(&proj.id, Agent::Claude, "First"))
        .unwrap();
    advance_clock(1_000);
    let mut t2 = store
        .create_thread(new_thread(&proj.id, Agent::Codex, "Second"))
        .unwrap();
    advance_clock(1_000);
    let t3 = store
        .create_thread(new_thread(&proj.id, Agent::Antigravity, "Third"))
        .unwrap();

    // Initially newest first: t3, t2, t1.
    let ids: Vec<String> = store
        .threads(false)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, vec![t3.id.clone(), t2.id.clone(), t1.id.clone()]);

    // Pinning or renaming without changing updated_at preserves updated_at, created_at, and order.
    advance_clock(1_000);
    t1.title = "First renamed".to_string();
    t1.pinned = true;
    t1.created_at = 999; // must be ignored by save_thread
    let saved_t1 = store.save_thread(&t1).unwrap();
    assert_eq!(saved_t1.updated_at, 10_000);
    assert_eq!(saved_t1.created_at, 10_000);
    assert!(saved_t1.pinned);
    assert_eq!(store.thread(&t1.id).unwrap(), Some(saved_t1.clone()));
    let unchanged_order: Vec<String> = store
        .threads(false)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(
        unchanged_order,
        vec![t3.id.clone(), t2.id.clone(), t1.id.clone()]
    );

    // Updating t1 with a caller-supplied updated_at writes that exact value and reorders the list.
    t1 = saved_t1;
    t1.updated_at = 15_000;
    t1.error = Some(Failure {
        class: FailureClass::Provider,
        text: "boom".to_string(),
        resets_at: Some(99_999),
    });
    let saved_t1 = store.save_thread(&t1).unwrap();
    assert_eq!(saved_t1.updated_at, 15_000);
    assert_eq!(store.thread(&t1.id).unwrap(), Some(saved_t1.clone()));

    // Archive t2 without changing its updated_at.
    advance_clock(1_000);
    t2.archived = true;
    let saved_t2 = store.save_thread(&t2).unwrap();
    assert_eq!(saved_t2.updated_at, 11_000);

    let active_ids: Vec<String> = store
        .threads(false)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(active_ids, vec![t1.id.clone(), t3.id.clone()]);

    let all_ids: Vec<String> = store
        .threads(true)
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(all_ids, vec![t1.id, t3.id, t2.id]);
}

#[test]
fn append_item_assigns_sequential_seq_and_items_pages_oldest_first() {
    let tmp = tempdir().unwrap();
    set_clock(20_000);
    let store = open_test_store(tmp.path());
    let proj = store.add_project("/tmp/repo").unwrap();
    let t1 = store
        .create_thread(new_thread(&proj.id, Agent::Claude, "Main"))
        .unwrap();
    let t2 = store
        .create_thread(new_thread(&proj.id, Agent::Codex, "Other"))
        .unwrap();

    let mut created = Vec::new();
    for idx in 1..=5 {
        advance_clock(10);
        let item = store
            .append_item(
                &t1.id,
                1,
                ItemKind::AssistantMessage {
                    text: format!("msg {idx}"),
                    truncated: false,
                },
                ItemStatus::Completed,
            )
            .unwrap();
        assert_eq!(item.seq, idx);
        created.push(item);
    }

    // Separate thread starts its own seq at 1.
    let other_item = store
        .append_item(
            &t2.id,
            1,
            ItemKind::Reasoning {
                text: "thinking".to_string(),
                truncated: false,
            },
            ItemStatus::InProgress,
        )
        .unwrap();
    assert_eq!(other_item.seq, 1);

    // save_item updates by id and bumps updated_at.
    advance_clock(100);
    let mut edited = created[2].clone();
    edited.status = ItemStatus::Failed;
    edited.kind = ItemKind::AssistantMessage {
        text: "msg 3 edited".to_string(),
        truncated: true,
    };
    let saved = store.save_item(&edited).unwrap();
    assert_eq!(saved.updated_at, test_clock());
    assert_eq!(store.item(&saved.id).unwrap(), Some(saved));

    // Paging: last 2 of all -> [4, 5].
    let page1 = store.items(&t1.id, None, 2).unwrap();
    assert_eq!(page1.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![4, 5]);

    // Last 2 below seq 4 -> [2, 3].
    let page2 = store.items(&t1.id, Some(4), 2).unwrap();
    assert_eq!(page2.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![2, 3]);

    // Last 2 below seq 2 -> [1].
    let page3 = store.items(&t1.id, Some(2), 2).unwrap();
    assert_eq!(page3.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![1]);

    // Below seq 1 -> [].
    assert!(store.items(&t1.id, Some(1), 2).unwrap().is_empty());

    // Limit 0 -> [].
    assert!(store.items(&t1.id, None, 0).unwrap().is_empty());
}

#[test]
fn enqueue_deduplicates_id_and_preserves_queue_order() {
    let tmp = tempdir().unwrap();
    set_clock(30_000);
    let store = open_test_store(tmp.path());
    let proj = store.add_project("/tmp/repo").unwrap();
    let thread = store
        .create_thread(new_thread(&proj.id, Agent::Codex, "Queue"))
        .unwrap();

    let first = sample_message("client-1", &thread.id, "first text", 30_001);
    let (stored, inserted) = store.enqueue(first.clone()).unwrap();
    assert!(inserted);
    assert_eq!(stored, first);

    // Same id with different text returns the stored message and false.
    let dup = sample_message("client-1", &thread.id, "CHANGED TEXT", 30_999);
    let (returned, inserted_again) = store.enqueue(dup).unwrap();
    assert!(!inserted_again);
    assert_eq!(returned, first);

    let second = sample_message("client-2", &thread.id, "second text", 30_002);
    let (_, inserted2) = store.enqueue(second.clone()).unwrap();
    assert!(inserted2);

    let queued = store.queued(&thread.id).unwrap();
    assert_eq!(
        queued.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["client-1", "client-2"]
    );

    advance_clock(500);
    let started = store.mark_started("client-1", "item-abc").unwrap();
    assert_eq!(started.state, MessageState::Started);
    assert_eq!(started.item_id.as_deref(), Some("item-abc"));
    assert_eq!(started.started_at, Some(30_500));

    // Started message is no longer in queued().
    let remaining = store.queued(&thread.id).unwrap();
    assert_eq!(
        remaining.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["client-2"]
    );

    advance_clock(500);
    let ended = store
        .mark_ended("client-1", MessageState::Completed)
        .unwrap();
    assert_eq!(ended.state, MessageState::Completed);
    assert_eq!(ended.ended_at, Some(31_000));
}

#[test]
fn remove_queued_removes_only_queued_message_in_matching_thread() {
    let tmp = tempdir().unwrap();
    set_clock(35_000);
    let store = open_test_store(tmp.path());
    let proj = store.add_project("/tmp/repo").unwrap();
    let t1 = store
        .create_thread(new_thread(&proj.id, Agent::Claude, "One"))
        .unwrap();
    let t2 = store
        .create_thread(new_thread(&proj.id, Agent::Codex, "Two"))
        .unwrap();

    store
        .enqueue(sample_message("q1", &t1.id, "queued one", 35_001))
        .unwrap();
    store
        .enqueue(sample_message("q2", &t1.id, "queued two", 35_002))
        .unwrap();
    store
        .enqueue(sample_message("started", &t1.id, "in flight", 35_003))
        .unwrap();
    store.mark_started("started", "item-1").unwrap();
    store
        .enqueue(sample_message("done", &t1.id, "finished", 35_004))
        .unwrap();
    store.mark_ended("done", MessageState::Completed).unwrap();
    store
        .enqueue(sample_message("other-q", &t2.id, "other thread", 35_005))
        .unwrap();

    // Missing id -> NotFound.
    assert!(matches!(
        store.remove_queued(&t1.id, "missing"),
        Err(StoreError::NotFound(_))
    ));

    // Wrong thread -> NotFound and leaves other thread's queued message intact.
    assert!(matches!(
        store.remove_queued(&t1.id, "other-q"),
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(store.queued(&t2.id).unwrap().len(), 1);

    // Non-queued messages -> NotFound and left intact.
    assert!(matches!(
        store.remove_queued(&t1.id, "started"),
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.remove_queued(&t1.id, "done"),
        Err(StoreError::NotFound(_))
    ));
    assert!(store.message("started").unwrap().is_some());
    assert!(store.message("done").unwrap().is_some());

    // Queued message in matching thread -> kept as `removed`, out of the queue.
    store.remove_queued(&t1.id, "q1").unwrap();
    let removed = store.message("q1").unwrap().unwrap();
    assert_eq!(removed.state, MessageState::Removed);
    assert!(removed.ended_at.is_some());
    // Its id is never queued again.
    let (again, inserted) = store
        .enqueue(sample_message("q1", &t1.id, "queued one", 35_006))
        .unwrap();
    assert!(!inserted);
    assert_eq!(again.state, MessageState::Removed);
    assert_eq!(
        store
            .queued(&t1.id)
            .unwrap()
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["q2"]
    );

    // Deleting again -> NotFound.
    assert!(matches!(
        store.remove_queued(&t1.id, "q1"),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn recover_interrupts_active_threads_and_started_messages_and_cancels_in_progress_items() {
    let tmp = tempdir().unwrap();
    set_clock(40_000);
    let store = open_test_store(tmp.path());
    let proj = store.add_project("/tmp/repo").unwrap();

    let all_states = [
        ThreadState::Idle,
        ThreadState::Queued,
        ThreadState::Running,
        ThreadState::WaitingApproval,
        ThreadState::WaitingInput,
        ThreadState::Failed,
        ThreadState::Interrupted,
    ];

    let mut threads_by_state = Vec::new();
    for state in all_states {
        advance_clock(100);
        let mut t = store
            .create_thread(new_thread(&proj.id, Agent::Claude, state.as_str()))
            .unwrap();
        t.state = state;
        let t = store.save_thread(&t).unwrap();
        threads_by_state.push((state, t));
    }

    let running_id = &threads_by_state[2].1.id;

    let item_in_progress = store
        .append_item(
            running_id,
            1,
            ItemKind::AssistantMessage {
                text: "partial".to_string(),
                truncated: false,
            },
            ItemStatus::InProgress,
        )
        .unwrap();
    let item_completed = store
        .append_item(
            running_id,
            1,
            ItemKind::AssistantMessage {
                text: "done".to_string(),
                truncated: false,
            },
            ItemStatus::Completed,
        )
        .unwrap();
    let item_failed = store
        .append_item(
            running_id,
            1,
            ItemKind::AssistantMessage {
                text: "err".to_string(),
                truncated: false,
            },
            ItemStatus::Failed,
        )
        .unwrap();

    store
        .enqueue(sample_message("m-started", running_id, "running", 40_001))
        .unwrap();
    store
        .mark_started("m-started", &item_in_progress.id)
        .unwrap();

    store
        .enqueue(sample_message("m-queued", running_id, "waiting", 40_002))
        .unwrap();

    store
        .enqueue(sample_message("m-done", running_id, "finished", 40_003))
        .unwrap();
    store.mark_ended("m-done", MessageState::Completed).unwrap();

    advance_clock(5_000);
    let changed = store.recover().unwrap();

    let expected_changed: HashSet<String> = [
        threads_by_state[1].1.id.clone(), // Queued
        threads_by_state[2].1.id.clone(), // Running
        threads_by_state[3].1.id.clone(), // WaitingApproval
        threads_by_state[4].1.id.clone(), // WaitingInput
    ]
    .into_iter()
    .collect();
    let actual_changed: HashSet<String> = changed.iter().cloned().collect();
    assert_eq!(actual_changed, expected_changed);
    assert_eq!(changed.len(), 4);

    // Check every thread's post-recovery state and unchanged updated_at.
    for (initial, t) in &threads_by_state {
        let after = store.thread(&t.id).unwrap().unwrap();
        let expected = match initial {
            ThreadState::Queued
            | ThreadState::Running
            | ThreadState::WaitingApproval
            | ThreadState::WaitingInput => ThreadState::Interrupted,
            other => *other,
        };
        assert_eq!(after.state, expected, "initial state {initial:?}");
        assert_eq!(
            after.updated_at, t.updated_at,
            "recover must not change updated_at for {initial:?}"
        );
    }

    // Started message -> Interrupted with ended_at set; Queued stays Queued; Completed stays Completed.
    let m_started = store.message("m-started").unwrap().unwrap();
    assert_eq!(m_started.state, MessageState::Interrupted);
    assert_eq!(m_started.ended_at, Some(test_clock()));

    let m_queued = store.message("m-queued").unwrap().unwrap();
    assert_eq!(m_queued.state, MessageState::Queued);
    assert_eq!(
        store.queued(running_id).unwrap().len(),
        1,
        "queued message must stay queued"
    );

    let m_done = store.message("m-done").unwrap().unwrap();
    assert_eq!(m_done.state, MessageState::Completed);

    // InProgress item -> Cancelled with updated_at bumped; Completed and Failed stay as-is.
    let after_in_progress = store.item(&item_in_progress.id).unwrap().unwrap();
    assert_eq!(after_in_progress.status, ItemStatus::Cancelled);
    assert_eq!(after_in_progress.updated_at, test_clock());
    let after_completed = store.item(&item_completed.id).unwrap().unwrap();
    assert_eq!(after_completed.status, ItemStatus::Completed);
    assert_eq!(after_completed.updated_at, item_completed.updated_at);
    let after_failed = store.item(&item_failed.id).unwrap().unwrap();
    assert_eq!(after_failed.status, ItemStatus::Failed);
    assert_eq!(after_failed.updated_at, item_failed.updated_at);

    // Running recover a second time is a no-op.
    assert!(store.recover().unwrap().is_empty());
}

#[test]
fn capped_cuts_on_char_boundary_and_reports_truncation() {
    assert_eq!(MAX_OUTPUT, 64 * 1024);
    assert_eq!(MAX_TEXT, 256 * 1024);

    assert_eq!(capped("hello", 10), ("hello".to_string(), false));
    assert_eq!(capped("hello", 5), ("hello".to_string(), false));
    assert_eq!(capped("hello", 3), ("hel".to_string(), true));
    assert_eq!(capped("", 0), ("".to_string(), false));
    assert_eq!(capped("a", 0), ("".to_string(), true));

    // Multi-byte UTF-8: 'a' (1) + 'ğ' (2) + '😀' (4) + '中' (3) = 10 bytes.
    let text = "ağ😀中";
    assert_eq!(text.len(), 10);
    assert_eq!(capped(text, 10), ("ağ😀中".to_string(), false));
    assert_eq!(capped(text, 9), ("ağ😀".to_string(), true));
    assert_eq!(capped(text, 7), ("ağ😀".to_string(), true));
    assert_eq!(capped(text, 6), ("ağ".to_string(), true));
    assert_eq!(capped(text, 3), ("ağ".to_string(), true));
    assert_eq!(capped(text, 2), ("a".to_string(), true));
    assert_eq!(capped(text, 1), ("a".to_string(), true));
    assert_eq!(capped("😀", 2), ("".to_string(), true));
}

#[test]
fn attachment_lookup_and_now_clock_work() {
    let tmp = tempdir().unwrap();
    set_clock(1_750_000_000_000);
    let store = open_test_store(tmp.path());
    assert_eq!(store.now(), 1_750_000_000_000);

    let proj = store.add_project("/tmp/att-proj").unwrap();
    let thread = store
        .create_thread(new_thread(&proj.id, Agent::Claude, "Files"))
        .unwrap();
    let att = store
        .add_attachment(&thread.id, "shot.png", "image/png", b"png-bytes")
        .unwrap();

    assert_eq!(store.attachment(&att.id).unwrap(), Some(att));
    assert_eq!(store.attachment("missing-attachment").unwrap(), None);

    advance_clock(5_000);
    assert_eq!(store.now(), 1_750_000_005_000);
}

/// What a turn's start and end touch: the thread, its items and the message.
fn turn_snapshot(store: &Store, thread_id: &str, message_id: &str) -> (Thread, Vec<Item>, Message) {
    (
        store.thread(thread_id).unwrap().unwrap(),
        store.items(thread_id, None, 100).unwrap(),
        store.message(message_id).unwrap().unwrap(),
    )
}

#[test]
fn a_turn_s_start_and_end_are_each_saved_whole_or_not_at_all() {
    let tmp = tempdir().unwrap();
    set_clock(1_750_000_000_000);
    let mut running = {
        let store = open_test_store(tmp.path());
        let proj = store.add_project("/tmp/turn-proj").unwrap();
        let thread = store
            .create_thread(new_thread(&proj.id, Agent::Claude, "Turns"))
            .unwrap();
        store
            .enqueue(sample_message("m1", &thread.id, "first", 1))
            .unwrap();
        thread
    };
    let thread_id = running.id.clone();
    running.state = ThreadState::Running;
    running.turn = 1;
    let user_message = ItemKind::UserMessage {
        text: "first".to_owned(),
        attachments: vec![],
        client_msg_id: Some("m1".to_owned()),
    };

    // A start that fails at any of its steps (thread, item, message, commit) leaves the store
    // as it was.
    let before = turn_snapshot(&open_test_store(tmp.path()), &thread_id, "m1");
    for step in 0..3 {
        let store = open_test_store(tmp.path());
        store.fail_steps_after(step, 1);
        assert!(
            store
                .start_turn(&running, "m1", user_message.clone())
                .is_err(),
            "step {step}"
        );
        drop(store);
        let store = open_test_store(tmp.path());
        assert_eq!(
            turn_snapshot(&store, &thread_id, "m1"),
            before,
            "step {step}"
        );
        assert_eq!(store.queued(&thread_id).unwrap().len(), 1);
    }

    // A start that succeeds saves all of it.
    let started = open_test_store(tmp.path())
        .start_turn(&running, "m1", user_message)
        .unwrap();
    let (thread, items, message) = turn_snapshot(&open_test_store(tmp.path()), &thread_id, "m1");
    assert_eq!(thread, started.thread);
    assert_eq!(thread.state, ThreadState::Running);
    assert_eq!(items, vec![started.item.clone()]);
    assert_eq!(message, started.message);
    assert_eq!(message.state, MessageState::Started);
    assert_eq!(message.item_id.as_deref(), Some(started.item.id.as_str()));
    assert!(
        open_test_store(tmp.path())
            .queued(&thread_id)
            .unwrap()
            .is_empty()
    );

    // One item streams during the turn.
    let mut streamed = open_test_store(tmp.path())
        .append_item(
            &thread_id,
            1,
            ItemKind::AssistantMessage {
                text: "hello".to_owned(),
                truncated: false,
            },
            ItemStatus::InProgress,
        )
        .unwrap();
    streamed.status = ItemStatus::Completed;
    let mut failed = started.thread.clone();
    failed.state = ThreadState::Failed;
    failed.error = Some(Failure {
        class: FailureClass::Provider,
        text: "boom".to_owned(),
        resets_at: None,
    });
    let ending = || TurnEnding {
        thread: &failed,
        turn: 1,
        message_id: "m1",
        message_state: MessageState::Failed,
        items: std::slice::from_ref(&streamed),
        appended: vec![
            ItemKind::TurnSummary {
                duration_ms: 5,
                steps: 0,
                files: vec![],
                usage: None,
            },
            ItemKind::Notice {
                level: NoticeLevel::Info,
                code: "stopped".to_owned(),
                text: "Turn stopped.".to_owned(),
            },
        ],
    };

    // An end that fails at any of its steps (one item, two new items, the message, the thread)
    // leaves the store as it was.
    let before = turn_snapshot(&open_test_store(tmp.path()), &thread_id, "m1");
    for step in 0..5 {
        let store = open_test_store(tmp.path());
        store.fail_steps_after(step, 1);
        assert!(store.end_turn(ending()).is_err(), "step {step}");
        drop(store);
        assert_eq!(
            turn_snapshot(&open_test_store(tmp.path()), &thread_id, "m1"),
            before,
            "step {step}"
        );
    }

    // An end that succeeds saves all of it.
    let ended = open_test_store(tmp.path()).end_turn(ending()).unwrap();
    let (thread, items, message) = turn_snapshot(&open_test_store(tmp.path()), &thread_id, "m1");
    assert_eq!(thread, ended.thread);
    assert_eq!(thread.state, ThreadState::Failed);
    assert_eq!(thread.error.as_ref().map(|e| e.text.as_str()), Some("boom"));
    assert_eq!(message, ended.message);
    assert_eq!(message.state, MessageState::Failed);
    assert_eq!(items.len(), 4);
    assert_eq!(ended.items, vec![items[1].clone()]);
    assert_eq!(items[1].status, ItemStatus::Completed);
    assert_eq!(ended.appended, items[2..].to_vec());
    assert!(matches!(items[2].kind, ItemKind::TurnSummary { .. }));
    assert!(matches!(items[3].kind, ItemKind::Notice { .. }));
}

#[test]
fn an_imported_conversation_is_one_thread_for_its_agent_native_id_and_account() {
    let tmp = tempdir().unwrap();
    let store = open_test_store(tmp.path());
    let project = store.add_project(tmp.path().join("p")).unwrap();
    let imported = |agent: Agent, native: &str, account: Option<&str>| NewThread {
        account_id: account.map(str::to_owned),
        account_name: account.map(str::to_owned),
        native_id: Some(native.to_owned()),
        model: None,
        effort: None,
        access: AccessMode::Ask,
        ..new_thread(&project.id, agent, "Imported")
    };
    let history = || {
        vec![
            ItemKind::UserMessage {
                text: "hi".to_owned(),
                attachments: vec![],
                client_msg_id: None,
            },
            ItemKind::Notice {
                level: NoticeLevel::Info,
                code: "imported".to_owned(),
                text: "Earlier steps are elsewhere.".to_owned(),
            },
        ]
    };

    // A thread of Relay's own that came to carry the conversation counts too.
    let own = store
        .create_thread(NewThread {
            native_id: Some("codex-1".to_owned()),
            ..new_thread(&project.id, Agent::Codex, "Own")
        })
        .unwrap();
    assert_eq!(
        store
            .thread_for_native(Agent::Codex, "codex-1", None)
            .unwrap(),
        Some(own.id.clone())
    );
    assert_eq!(
        store
            .import_thread(imported(Agent::Codex, "codex-1", None), history())
            .unwrap(),
        Imported::Exists(own.id.clone())
    );

    // Created whole: the thread at turn 0 and its items, completed, in order.
    let Imported::Created { thread, items } = store
        .import_thread(imported(Agent::Claude, "c-1", Some("acct-1")), history())
        .unwrap()
    else {
        panic!("expected a new thread");
    };
    assert_eq!((thread.turn, thread.state), (0, ThreadState::Idle));
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|i| i.turn == 0 && i.status == ItemStatus::Completed && i.thread_id == thread.id)
    );
    assert_eq!(store.items(&thread.id, None, 10).unwrap(), items);

    // For Claude the account is part of the key; the same agent and id under it is refused.
    assert_eq!(
        store
            .import_thread(imported(Agent::Claude, "c-1", Some("acct-1")), history())
            .unwrap(),
        Imported::Exists(thread.id.clone())
    );
    assert!(matches!(
        store
            .import_thread(imported(Agent::Claude, "c-1", Some("acct-2")), history())
            .unwrap(),
        Imported::Created { .. }
    ));
    // Another agent's conversation with the same id is another conversation.
    assert!(matches!(
        store
            .import_thread(imported(Agent::Antigravity, "c-1", None), history())
            .unwrap(),
        Imported::Created { .. }
    ));
    assert_eq!(store.threads(true).unwrap().len(), 4);

    // A failed write leaves nothing behind.
    store.fail_writes_after(0, 1);
    assert!(
        store
            .import_thread(imported(Agent::Codex, "codex-2", None), history())
            .is_err()
    );
    assert_eq!(
        store
            .thread_for_native(Agent::Codex, "codex-2", None)
            .unwrap(),
        None
    );
    assert_eq!(store.threads(true).unwrap().len(), 4);
}

#[test]
fn an_old_remote_session_is_brought_in_once_with_its_id_recorded_in_the_same_transaction() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    // A store of schema version 5 gets the record of old sessions when it is opened.
    {
        let store = open_test_store(&dir);
        store.add_project(tmp.path().join("p")).unwrap();
    }
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "DROP TABLE old_remote_sessions;
         UPDATE meta SET value = '5' WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(db);
    let store = open_test_store(&dir);
    let project = store.projects().unwrap().remove(0);
    let old = |native: Option<&str>| NewThread {
        native_id: native.map(str::to_owned),
        access: AccessMode::Ask,
        ..new_thread(&project.id, Agent::Codex, "Old")
    };
    let history = || {
        let hi = ItemKind::UserMessage {
            text: "hi".to_owned(),
            attachments: vec![],
            client_msg_id: None,
        };
        vec![(hi, 40)]
    };
    let times = (30, 50);

    // Without a native id (it never finished a turn) it is still a thread, kept from phones.
    let Some(Imported::Created { thread, items }) = store
        .import_old_remote_session("old-1", old(None), times, history())
        .unwrap()
    else {
        panic!("expected a new thread");
    };
    assert!(thread.not_for_phones);
    assert_eq!(thread.native_id, None);
    assert_eq!((thread.created_at, thread.updated_at), times);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].created_at, 40);
    assert_eq!(
        store.old_remote_thread("old-1").unwrap(),
        Some(thread.id.clone())
    );
    // A second time nothing is written, also when its thread was removed since.
    assert_eq!(
        store
            .import_old_remote_session("old-1", old(None), times, history())
            .unwrap(),
        None
    );
    store.remove_thread(&thread.id).unwrap();
    assert_eq!(
        store
            .import_old_remote_session("old-1", old(None), times, history())
            .unwrap(),
        None
    );
    assert!(store.threads(true).unwrap().is_empty());

    // A conversation a thread already carries is recorded for that thread, not made again.
    let own = store
        .create_thread(NewThread {
            native_id: Some("codex-1".to_owned()),
            ..new_thread(&project.id, Agent::Codex, "Own")
        })
        .unwrap();
    assert_eq!(
        store
            .import_old_remote_session("old-2", old(Some("codex-1")), times, history())
            .unwrap(),
        Some(Imported::Exists(own.id.clone()))
    );
    assert_eq!(store.old_remote_thread("old-2").unwrap(), Some(own.id));
    assert_eq!(store.threads(true).unwrap().len(), 1);

    // The thread and the record are one transaction: when the record cannot be written, no
    // thread is left behind.
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_record BEFORE INSERT ON old_remote_sessions
         BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .unwrap();
    assert!(
        store
            .import_old_remote_session("old-3", old(Some("codex-3")), times, history())
            .is_err()
    );
    assert_eq!(store.threads(true).unwrap().len(), 1);
    assert_eq!(
        store
            .thread_for_native(Agent::Codex, "codex-3", None)
            .unwrap(),
        None
    );
    db.execute_batch("DROP TRIGGER refuse_record;").unwrap();
    drop(db);
    assert!(matches!(
        store
            .import_old_remote_session("old-3", old(Some("codex-3")), times, history())
            .unwrap(),
        Some(Imported::Created { .. })
    ));
}

#[test]
fn a_store_of_version_6_folds_its_search_text_again_by_the_one_rule() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    let (thread_id, item_id) = {
        let store = open_test_store(&dir);
        let project = store.add_project(tmp.path().join("p")).unwrap();
        let thread = store
            .create_thread(new_thread(&project.id, Agent::Codex, "İmage notes"))
            .unwrap();
        let item = store
            .append_item(
                &thread.id,
                1,
                ItemKind::UserMessage {
                    text: "Bir IŞIK yandı".to_string(),
                    attachments: vec![],
                    client_msg_id: None,
                },
                ItemStatus::Completed,
            )
            .unwrap();
        (thread.id, item.id)
    };
    // As version 6 kept them: lower case only.
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    let rowid: i64 = db
        .query_row(
            "SELECT id FROM search_items WHERE item_id = ?1",
            [&item_id],
            |row| row.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE threads SET title_search = ?2 WHERE id = ?1",
        rusqlite::params![thread_id, "İmage notes".to_lowercase()],
    )
    .unwrap();
    db.execute("DELETE FROM search_text WHERE rowid = ?1", [rowid])
        .unwrap();
    db.execute(
        "INSERT INTO search_text (rowid, body) VALUES (?1, ?2)",
        rusqlite::params![rowid, "Bir IŞIK yandı".to_lowercase()],
    )
    .unwrap();
    db.execute(
        "UPDATE meta SET value = '6' WHERE key = 'schema_version'",
        [],
    )
    .unwrap();
    drop(db);

    let store = open_test_store(&dir);
    for query in ["image", "IMAGE", "ımage", "İmage"] {
        assert_eq!(
            store.search(query, 50, None, &[]).unwrap().threads,
            vec![thread_id.clone()],
            "{query}"
        );
    }
    for query in ["ışık", "IŞIK", "işik"] {
        let hits = store.search(query, 50, None, &[]).unwrap();
        let found: Vec<&str> = hits.messages.iter().map(|m| m.item_id.as_str()).collect();
        assert_eq!(found, vec![item_id.as_str()], "{query}");
        assert_eq!(hits.messages[0].snippet, "Bir IŞIK yandı");
    }
    // Only the dotless i is read as `i`: the cedilla stays.
    assert!(
        store
            .search("isik", 50, None, &[])
            .unwrap()
            .messages
            .is_empty()
    );
}

/// A continuation a phone asked for that runs the waiting message `m-1` with full access
/// confirmed.
fn continuation(thread_id: &str) -> Continuation {
    Continuation {
        thread_id: thread_id.to_string(),
        at: 1_750_000_600_000,
        by: Some("phone-1".to_string()),
        target: ContinueTarget::Waiting("m-1".to_string()),
        full: true,
    }
}

#[test]
fn a_store_of_version_7_keeps_no_commands_and_no_continuation_until_told() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    set_clock(1_750_000_000_000);
    let thread_id = {
        let store = open_test_store(&dir);
        let project = store.add_project(tmp.path().join("p")).unwrap();
        store
            .create_thread(new_thread(&project.id, Agent::Codex, "Old thread"))
            .unwrap()
            .id
    };
    // As version 7 kept a thread: without the three columns, nor the three of version 9.
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE threads DROP COLUMN background_commands;
         ALTER TABLE threads DROP COLUMN continue_at;
         ALTER TABLE threads DROP COLUMN continue_by;
         ALTER TABLE threads DROP COLUMN continue_message;
         ALTER TABLE threads DROP COLUMN continue_retry;
         ALTER TABLE threads DROP COLUMN continue_full;
         UPDATE meta SET value = '7' WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(db);

    {
        let store = open_test_store(&dir);
        let thread = store.thread(&thread_id).unwrap().unwrap();
        assert_eq!(thread.background_commands, 0);
        assert_eq!(thread.continue_at, None);
        assert!(store.continuations().unwrap().is_empty());

        // Each is kept by its own setter; saving the thread changes neither.
        let counted = store.set_background_commands(&thread_id, 2).unwrap();
        assert_eq!(counted.background_commands, 2);
        let waiting = store
            .set_continuation(&thread_id, Some(&continuation(&thread_id)))
            .unwrap();
        assert_eq!(waiting.continue_at, Some(1_750_000_600_000));
        let mut renamed = waiting.clone();
        renamed.title = "Renamed".to_string();
        renamed.background_commands = 0;
        renamed.continue_at = None;
        let saved = store.save_thread(&renamed).unwrap();
        assert_eq!(saved.title, "Renamed");
        assert_eq!(saved.background_commands, 2);
        assert_eq!(saved.continue_at, Some(1_750_000_600_000));
        assert!(matches!(
            store.set_continuation("missing", None),
            Err(StoreError::NotFound(_))
        ));
    }

    // The continuation survives a restart, with who asked for it and what it runs; the commands
    // ended with the agents' processes.
    let store = open_test_store(&dir);
    store.recover().unwrap();
    assert_eq!(
        store.continuations().unwrap(),
        vec![continuation(&thread_id)]
    );
    assert_eq!(
        store.continuation(&thread_id).unwrap(),
        Some(continuation(&thread_id))
    );
    let thread = store.thread(&thread_id).unwrap().unwrap();
    assert_eq!(thread.background_commands, 0);
    assert_eq!(thread.continue_at, Some(1_750_000_600_000));
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    let version: String = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "13");
    drop(db);

    // A turn that starts takes both away, in the same step.
    store
        .enqueue(sample_message("m-1", &thread_id, "go on", 1))
        .unwrap();
    store.set_background_commands(&thread_id, 1).unwrap();
    let mut running = thread.clone();
    running.state = ThreadState::Running;
    running.turn = 1;
    let started = store
        .start_turn(
            &running,
            "m-1",
            ItemKind::UserMessage {
                text: "go on".to_string(),
                attachments: vec![],
                client_msg_id: Some("m-1".to_string()),
            },
        )
        .unwrap();
    assert_eq!(started.thread.continue_at, None);
    assert_eq!(started.thread.background_commands, 0);
    assert!(store.continuations().unwrap().is_empty());
    assert_eq!(
        store.last_started(&thread_id).unwrap().map(|m| m.id),
        Some("m-1".to_string())
    );
}

#[test]
fn an_imported_thread_and_its_items_keep_the_times_given() {
    let tmp = tempdir().unwrap();
    set_clock(1_750_000_000_000);
    let store = open_test_store(&tmp.path().join("store"));
    let project = store.add_project(tmp.path().join("p")).unwrap();
    let mut new = new_thread(&project.id, Agent::Codex, "Elsewhere");
    new.account_id = None;
    new.account_name = None;
    new.native_id = Some("codex-1".to_string());
    let imported = store
        .import_thread_at(
            new,
            (1_000, 3_000),
            vec![
                (
                    ItemKind::UserMessage {
                        text: "first".to_string(),
                        attachments: vec![],
                        client_msg_id: None,
                    },
                    1_000,
                ),
                (
                    ItemKind::AssistantMessage {
                        text: "second".to_string(),
                        truncated: false,
                    },
                    3_000,
                ),
            ],
        )
        .unwrap();
    let Imported::Created { thread, items } = imported else {
        panic!("not created");
    };
    assert_eq!((thread.created_at, thread.updated_at), (1_000, 3_000));
    let stored = store.thread(&thread.id).unwrap().unwrap();
    assert_eq!((stored.created_at, stored.updated_at), (1_000, 3_000));
    let times: Vec<(i64, i64)> = items.iter().map(|i| (i.created_at, i.updated_at)).collect();
    assert_eq!(times, vec![(1_000, 1_000), (3_000, 3_000)]);
    let read: Vec<i64> = store
        .items(&thread.id, None, 10)
        .unwrap()
        .iter()
        .map(|i| i.created_at)
        .collect();
    assert_eq!(read, vec![1_000, 3_000]);
}

#[test]
fn a_continuation_that_sends_a_message_again_queues_it_and_runs_it_in_one_step() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    set_clock(1_750_000_000_000);
    let store = open_test_store(&dir);
    let project = store.add_project(tmp.path().join("p")).unwrap();
    let thread_id = store
        .create_thread(new_thread(&project.id, Agent::Codex, "Limited"))
        .unwrap()
        .id;
    let retry = Continuation {
        thread_id: thread_id.clone(),
        at: 1_750_000_600_000,
        by: None,
        target: ContinueTarget::Retry("m-failed".to_string()),
        full: false,
    };
    store.set_continuation(&thread_id, Some(&retry)).unwrap();

    // Another time, or another target, is not this continuation: nothing is written.
    let again = sample_message("m-again", &thread_id, "go on", 0);
    assert_eq!(
        store
            .take_retry_continuation(&thread_id, 1, "m-failed", again.clone())
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .take_retry_continuation(&thread_id, retry.at, "m-other", again.clone())
            .unwrap(),
        None
    );
    assert!(store.queued(&thread_id).unwrap().is_empty());

    // A failure inside the step leaves both as they were.
    store.fail_steps_after(0, 1);
    assert!(
        store
            .take_retry_continuation(&thread_id, retry.at, "m-failed", again.clone())
            .is_err()
    );
    assert!(store.queued(&thread_id).unwrap().is_empty());
    assert_eq!(store.continuation(&thread_id).unwrap(), Some(retry.clone()));

    // The message is queued, and the continuation runs it from then on: a restart runs it once.
    let queued = store
        .take_retry_continuation(&thread_id, retry.at, "m-failed", again)
        .unwrap()
        .unwrap();
    assert_eq!(queued.id, "m-again");
    drop(store);
    let store = open_test_store(&dir);
    assert_eq!(
        store
            .queued(&thread_id)
            .unwrap()
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["m-again"]
    );
    assert_eq!(
        store.continuation(&thread_id).unwrap(),
        Some(Continuation {
            target: ContinueTarget::Waiting("m-again".to_string()),
            ..retry
        })
    );
}

#[test]
fn a_continuation_kept_by_version_8_says_nothing_of_what_it_runs_and_is_taken_away() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    set_clock(1_750_000_000_000);
    let thread_id = {
        let store = open_test_store(&dir);
        let project = store.add_project(tmp.path().join("p")).unwrap();
        store
            .create_thread(new_thread(&project.id, Agent::Codex, "Old thread"))
            .unwrap()
            .id
    };
    // As version 8 kept a continuation: a time and who asked, nothing of what it runs.
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE threads DROP COLUMN continue_message;
         ALTER TABLE threads DROP COLUMN continue_retry;
         ALTER TABLE threads DROP COLUMN continue_full;
         UPDATE meta SET value = '8' WHERE key = 'schema_version';",
    )
    .unwrap();
    db.execute(
        "UPDATE threads SET continue_at = 1750000600000, continue_by = 'phone-1' WHERE id = ?1",
        [&thread_id],
    )
    .unwrap();
    drop(db);

    let store = open_test_store(&dir);
    assert!(store.continuations().unwrap().is_empty());
    assert_eq!(store.thread(&thread_id).unwrap().unwrap().continue_at, None);
}

#[test]
fn a_store_of_version_9_keeps_every_thread_and_none_has_a_working_copy() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    set_clock(1_750_000_000_000);
    let (project_id, ids) = {
        let store = open_test_store(&dir);
        let project = store.add_project(tmp.path().join("p")).unwrap();
        let ids: Vec<String> = ["One", "Two"]
            .iter()
            .map(|title| {
                store
                    .create_thread(new_thread(&project.id, Agent::Codex, title))
                    .unwrap()
                    .id
            })
            .collect();
        (project.id, ids)
    };
    // As version 9 kept its threads: no working copy columns.
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE threads DROP COLUMN worktree_path;
         ALTER TABLE threads DROP COLUMN worktree_branch;
         ALTER TABLE threads DROP COLUMN worktree_base;
         ALTER TABLE threads DROP COLUMN worktree_removed;
         ALTER TABLE threads DROP COLUMN worktree_real_path;
         UPDATE meta SET value = '9' WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(db);

    let store = open_test_store(&dir);
    let threads = store.threads(true).unwrap();
    let mut kept: Vec<&str> = threads.iter().map(|t| t.id.as_str()).collect();
    kept.sort();
    let mut expected: Vec<&str> = ids.iter().map(String::as_str).collect();
    expected.sort();
    assert_eq!(kept, expected);
    assert!(threads.iter().all(|t| t.worktree.is_none()));
    assert_eq!(store.worktree_real_path(&ids[0]).unwrap(), None);
    let version: String = rusqlite::Connection::open(dir.join("sessions.db"))
        .unwrap()
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "13");

    // A thread with a working copy keeps it, and where it resolved; only the mark changes it.
    let copy = relay_agents::store::NewWorktree {
        path: "/copies/p/work".to_owned(),
        branch: "relay/work".to_owned(),
        base: "a".repeat(40),
        real_path: "/private/copies/p/work".to_owned(),
        record: "/private/p/.git/worktrees/work".to_owned(),
    };
    let made = store
        .create_thread_in(new_thread(&project_id, Agent::Codex, "Copy"), &copy)
        .unwrap();
    let worktree = made.worktree.clone().unwrap();
    assert_eq!(
        (
            worktree.path.as_str(),
            worktree.branch.as_str(),
            worktree.removed
        ),
        ("/copies/p/work", "relay/work", false)
    );
    assert_eq!(store.thread(&made.id).unwrap().unwrap(), made);
    assert_eq!(
        store.worktree_real_path(&made.id).unwrap().as_deref(),
        Some("/private/copies/p/work")
    );
    let mut renamed = made.clone();
    renamed.title = "Renamed".to_owned();
    renamed.worktree = None;
    assert_eq!(store.save_thread(&renamed).unwrap().worktree, made.worktree);
    let marked = store.set_worktree_removed(&made.id).unwrap();
    assert!(marked.worktree.unwrap().removed);
    assert!(matches!(
        store.set_worktree_removed(&ids[0]),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn a_sub_session_is_kept_under_its_thread_and_goes_with_it() {
    let tmp = tempdir().unwrap();
    set_clock(1_750_000_000_000);
    let store = open_test_store(&tmp.path().join("store"));
    let project = store.add_project(tmp.path().join("p")).unwrap().id;
    let mut parent = store
        .create_thread(new_thread(&project, Agent::Claude, "Parent"))
        .unwrap();
    parent.not_for_phones = true;
    let parent = store.save_thread(&parent).unwrap();
    let mut subs = Vec::new();
    for (at, title) in ["First", "Second"].into_iter().enumerate() {
        set_clock(1_750_000_000_010 + at as i64);
        let new = new_thread(&project, Agent::Codex, title);
        subs.push(store.create_sub_thread(new, &parent.id).unwrap());
    }
    assert!(
        subs.iter().all(|sub| {
            sub.parent_id.as_deref() == Some(parent.id.as_str()) && sub.not_for_phones
        })
    );
    // Saved again it stays where it belongs, and in the order it was made.
    let mut first = subs[0].clone();
    first.updated_at += 1_000;
    first.parent_id = None;
    subs[0] = store.save_thread(&first).unwrap();
    assert!(subs[0].parent_id.is_some());
    assert_eq!(store.sub_threads(&parent.id).unwrap(), subs);
    assert!(store.sub_threads(&subs[0].id).unwrap().is_empty());
    assert_eq!(store.threads(true).unwrap().len(), 3);

    // What the owner last used with an agent never is a sub-session.
    assert_eq!(store.last_used(&project, Agent::Codex).unwrap(), None);
    let own = store
        .create_thread(new_thread(&project, Agent::Codex, "Own"))
        .unwrap();
    assert_eq!(store.last_used(&project, Agent::Codex).unwrap(), Some(own));

    let give = |child_id: &str, title: &str| {
        let kind = ItemKind::Delegation {
            child_id: child_id.to_owned(),
            agent: Agent::Codex,
            title: title.to_owned(),
            task: "Look".to_owned(),
            continued: false,
            model: None,
            effort: None,
            answer: None,
            truncated: false,
        };
        store
            .append_item(&parent.id, 1, kind, ItemStatus::InProgress)
            .unwrap()
    };
    give(&subs[0].id, "one");
    let second = give(&subs[0].id, "two");
    give(&subs[1].id, "three");
    let last = store.last_delegation(&parent.id, &subs[0].id).unwrap();
    assert_eq!(last, Some(second));
    assert_eq!(store.last_delegation(&parent.id, "none").unwrap(), None);
    let say = |turn: i64, text: &str| {
        let kind = ItemKind::AssistantMessage {
            text: text.to_owned(),
            truncated: false,
        };
        store
            .append_item(&subs[0].id, turn, kind, ItemStatus::Completed)
            .unwrap();
    };
    for (turn, text) in [(1, "Looking."), (1, "Done."), (1, "  "), (2, "More.")] {
        say(turn, text);
    }
    let words = |turn: i64| store.last_words(&subs[0].id, turn).unwrap();
    assert_eq!(words(1).as_deref(), Some("Done."));
    assert_eq!(words(3), None);

    store.remove_thread(&parent.id).unwrap();
    assert!(store.thread(&subs[0].id).unwrap().is_none());
}

#[test]
fn a_store_of_version_10_keeps_every_thread_and_none_has_restore_points() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("store");
    set_clock(1_750_000_000_000);
    let copy = relay_agents::store::NewWorktree {
        path: "/copies/p/work".to_owned(),
        branch: "relay/work".to_owned(),
        base: "a".repeat(40),
        real_path: "/private/copies/p/work".to_owned(),
        record: "/private/p/.git/worktrees/work".to_owned(),
    };
    let (project_id, plain, with_copy) = {
        let store = open_test_store(&dir);
        let project = store.add_project(tmp.path().join("p")).unwrap();
        let plain = store
            .create_thread(new_thread(&project.id, Agent::Codex, "Plain"))
            .unwrap();
        let with_copy = store
            .create_thread_in(new_thread(&project.id, Agent::Codex, "Copy"), &copy)
            .unwrap();
        (project.id, plain, with_copy)
    };
    // As version 10 kept its threads: no restore columns, no restore points.
    let db = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "DROP TABLE restore_points;
         ALTER TABLE threads DROP COLUMN restore_turn;
         ALTER TABLE threads DROP COLUMN restore_at;
         ALTER TABLE threads DROP COLUMN restore_dropped;
         UPDATE meta SET value = '10' WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(db);

    let store = open_test_store(&dir);
    let mut kept = store.threads(true).unwrap();
    kept.sort_by(|a, b| a.title.cmp(&b.title));
    assert_eq!(kept, vec![with_copy.clone(), plain.clone()]);
    assert!(kept.iter().all(|t| t.restore.is_none()));
    assert_eq!(
        store.worktree_real_path(&with_copy.id).unwrap().as_deref(),
        Some("/private/copies/p/work")
    );
    assert!(store.restore_points(&with_copy.id).unwrap().is_empty());
    assert_eq!(store.restore_dropped(&with_copy.id).unwrap(), 0);
    let version: String = rusqlite::Connection::open(dir.join("sessions.db"))
        .unwrap()
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "13");

    // Points are kept by thread, turn and kind; a second one of the same turn and kind replaces
    // the first.
    use relay_agents::restore::{PointKind, PointState};
    use relay_agents::store::RestorePoint;
    let point = |turn: i64, kind: PointKind, state: PointState| RestorePoint {
        thread_id: with_copy.id.clone(),
        turn,
        kind,
        commit: (state == PointState::Made).then(|| format!("{turn:040}")),
        state,
        at: 1_750_000_000_000 + turn,
    };
    store
        .save_restore_point(&point(1, PointKind::End, PointState::Failed))
        .unwrap();
    store
        .save_restore_point(&point(1, PointKind::Start, PointState::Made))
        .unwrap();
    store
        .save_restore_point(&point(2, PointKind::Start, PointState::TooLarge))
        .unwrap();
    store
        .save_restore_point(&point(1, PointKind::End, PointState::Made))
        .unwrap();
    assert_eq!(
        store.restore_points(&with_copy.id).unwrap(),
        vec![
            point(1, PointKind::Start, PointState::Made),
            point(1, PointKind::End, PointState::Made),
            point(2, PointKind::Start, PointState::TooLarge),
        ]
    );
    assert_eq!(
        store
            .restore_point(&with_copy.id, 2, PointKind::Start)
            .unwrap(),
        Some(point(2, PointKind::Start, PointState::TooLarge))
    );
    assert_eq!(
        store
            .restore_point(&with_copy.id, 2, PointKind::End)
            .unwrap(),
        None
    );
    assert!(matches!(
        store.save_restore_point(&RestorePoint {
            thread_id: "nope".to_owned(),
            ..point(1, PointKind::Start, PointState::Made)
        }),
        Err(StoreError::NotFound(_))
    ));

    // Old ones are let go of, and remembered as let go of.
    assert_eq!(store.drop_restore_points(&with_copy.id, 1).unwrap(), 2);
    assert_eq!(store.restore_dropped(&with_copy.id).unwrap(), 1);
    assert_eq!(store.drop_restore_points(&with_copy.id, 0).unwrap(), 0);
    assert_eq!(store.restore_dropped(&with_copy.id).unwrap(), 1);

    // The restore that can be undone is kept apart from the rest of the thread.
    let partial = relay_agents::model::ThreadRestore {
        turn: 2,
        at: 1_750_000_000_400,
        partial: true,
    };
    assert_eq!(
        store
            .set_thread_restore(&with_copy.id, Some(partial))
            .unwrap()
            .restore,
        Some(partial)
    );
    let restore = relay_agents::model::ThreadRestore {
        turn: 2,
        at: 1_750_000_000_500,
        partial: false,
    };
    let restored = store
        .set_thread_restore(&with_copy.id, Some(restore))
        .unwrap();
    assert_eq!(restored.restore, Some(restore));
    let mut renamed = restored.clone();
    renamed.title = "Renamed".to_owned();
    renamed.restore = None;
    assert_eq!(store.save_thread(&renamed).unwrap().restore, Some(restore));
    assert_eq!(
        store
            .set_thread_restore(&with_copy.id, None)
            .unwrap()
            .restore,
        None
    );
    store
        .set_thread_restore(&with_copy.id, Some(restore))
        .unwrap();

    // Deleting the copy lets go of its points and of the restore.
    let marked = store.set_worktree_removed(&with_copy.id).unwrap();
    assert!(marked.worktree.unwrap().removed);
    assert_eq!(marked.restore, None);
    assert!(store.restore_points(&with_copy.id).unwrap().is_empty());

    // Removing a thread removes its points.
    let other = store
        .create_thread_in(new_thread(&project_id, Agent::Codex, "Other"), &copy)
        .unwrap();
    store
        .save_restore_point(&RestorePoint {
            thread_id: other.id.clone(),
            ..point(1, PointKind::Start, PointState::Made)
        })
        .unwrap();
    store.remove_thread(&other.id).unwrap();
    let left: i64 = rusqlite::Connection::open(dir.join("sessions.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM restore_points", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
}
