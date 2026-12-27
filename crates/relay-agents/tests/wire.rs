use std::fs;
use std::path::PathBuf;

use relay_agents::api::{
    AttachmentAnswer, AttachmentDataAnswer, ExternalEntry, ExternalListAnswer, LimitsGetAnswer,
    PairAnswer, PairedDevice, SearchAnswer, SearchMessage, ThreadImportAnswer, ThreadOpenAnswer,
};
use relay_agents::changes::{ChangeStatus, ChangedFile, Changes, ChangesSummary};
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, ApprovalOption, Attachment,
    Capabilities, Cursor, Enforcer, Envelope, Failure, FailureClass, FileDiff, Item, ItemKind,
    ItemStatus, LimitHit, LimitSource, LimitWindow, Limits, Message, MessageState, Model,
    ModelVariant, NoticeLevel, Op, PlanEntry, PlanStatus, Project, Thread, ThreadRestore,
    ThreadState, ThreadWorktree, ToolKind, TurnOptions, TurnUsage,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSamples {
    agents: Vec<Agent>,
    access_modes: Vec<AccessMode>,
    thread_states: Vec<ThreadState>,
    failure_classes: Vec<FailureClass>,
    item_statuses: Vec<ItemStatus>,
    tool_kinds: Vec<ToolKind>,
    plan_statuses: Vec<PlanStatus>,
    approval_choices: Vec<ApprovalChoice>,
    notice_levels: Vec<NoticeLevel>,
    message_states: Vec<MessageState>,
    enforcers: Vec<Enforcer>,
    append_fields: Vec<AppendField>,
    failure_full: Failure,
    failure_minimal: Failure,
    project: Project,
    thread_full: Thread,
    thread_minimal: Thread,
    file_diff: FileDiff,
    plan_entry: PlanEntry,
    approval_option: ApprovalOption,
    turn_usage_full: TurnUsage,
    turn_usage_minimal: TurnUsage,
    item_kinds: Vec<ItemKind>,
    items: Vec<Item>,
    turn_options_full: TurnOptions,
    turn_options_minimal: TurnOptions,
    message_full: Message,
    message_minimal: Message,
    attachment: Attachment,
    access_offer: AccessOffer,
    capabilities: Capabilities,
    model_variant: ModelVariant,
    model_full: Model,
    model_minimal: Model,
    cursor: Cursor,
    ops: Vec<Op>,
    envelopes: Vec<Envelope>,
    changes: Changes,
    changes_summary: ChangesSummary,
    attachment_add: AttachmentAnswer,
    attachment_get: AttachmentDataAnswer,
    external_list: ExternalListAnswer,
    thread_import: ThreadImportAnswer,
    limits_get: LimitsGetAnswer,
    search: SearchAnswer,
    thread_open_around: ThreadOpenAnswer,
    pair: PairAnswer,
}

/// A `limits.get` answer: a Claude account with both windows, one model's own and a hit naming its
/// renewal, a signed-out one, Codex before any turn, and Antigravity's own groups read long ago.
fn limits_sample() -> LimitsGetAnswer {
    LimitsGetAnswer {
        limits: vec![
            Limits {
                agent: Agent::Claude,
                source: LimitSource::Account,
                account_id: Some("acct-1".to_string()),
                name: Some("Personal".to_string()),
                signed_in: Some(true),
                windows: vec![
                    LimitWindow {
                        id: "five-hour".to_string(),
                        label: "five_hour".to_string(),
                        used_percent: 62.5,
                        resets_at: Some(1_765_200_000_000),
                        model: None,
                    },
                    LimitWindow {
                        id: "weekly".to_string(),
                        label: "seven_day".to_string(),
                        used_percent: 0.0,
                        resets_at: None,
                        model: None,
                    },
                    LimitWindow {
                        id: "seven_day_fable".to_string(),
                        label: "Fable (weekly)".to_string(),
                        used_percent: 88.0,
                        resets_at: None,
                        model: Some("fable".to_string()),
                    },
                ],
                as_of: Some(1_765_190_000_000),
                stale: false,
                hit: Some(LimitHit {
                    at: 1_765_195_000_000,
                    resets_at: Some(1_765_200_000_000),
                }),
            },
            Limits {
                agent: Agent::Claude,
                source: LimitSource::Account,
                account_id: Some("acct-2".to_string()),
                name: Some("Work".to_string()),
                signed_in: Some(false),
                windows: vec![],
                as_of: Some(1_765_000_000_000),
                stale: true,
                hit: None,
            },
            Limits::empty(Agent::Codex, LimitSource::Cli, None),
            Limits {
                agent: Agent::Antigravity,
                source: LimitSource::Cli,
                account_id: None,
                name: None,
                signed_in: Some(true),
                windows: vec![LimitWindow {
                    id: "agy-gemini-models-weekly".to_string(),
                    label: "Gemini Models (weekly)".to_string(),
                    used_percent: 70.0,
                    resets_at: Some(1_765_582_302_000),
                    model: None,
                }],
                as_of: Some(1_765_100_000_000),
                stale: true,
                hit: Some(LimitHit {
                    at: 1_765_150_000_000,
                    resets_at: None,
                }),
            },
        ],
    }
}

fn samples() -> WireSamples {
    let failure_full = Failure {
        class: FailureClass::UsageLimit,
        text: "Rate limit reached".to_string(),
        resets_at: Some(1_760_000_000_000),
    };
    let failure_minimal = Failure {
        class: FailureClass::Unknown,
        text: "Unexpected error".to_string(),
        resets_at: None,
    };
    let project = Project {
        id: "0123456789abcdef0123456789abcdef".to_string(),
        path: "/Users/me/workspace/relay".to_string(),
        name: "relay".to_string(),
        phone: true,
        created_at: 1_750_000_000_000,
        missing: false,
    };
    let thread_full = Thread {
        id: "11111111222222223333333344444444".to_string(),
        project_id: project.id.clone(),
        agent: Agent::Claude,
        account_id: Some("acct-1".to_string()),
        account_name: Some("Personal".to_string()),
        native_id: Some("sess_abc123".to_string()),
        title: "Refactor store".to_string(),
        model: Some("claude-sonnet-4-5".to_string()),
        effort: Some("high".to_string()),
        access: AccessMode::Edit,
        state: ThreadState::WaitingApproval,
        unread: true,
        pinned: true,
        archived: false,
        error: Some(failure_full.clone()),
        turn: 3,
        created_at: 1_750_000_001_000,
        updated_at: 1_750_000_009_000,
        not_for_phones: true,
        background_commands: 2,
        continue_at: Some(1_750_000_020_000),
        worktree: Some(ThreadWorktree {
            path: "/Users/me/Relay Worktrees/relay/refactor-store".to_string(),
            branch: "relay/refactor-store".to_string(),
            base: "0123456789abcdef0123456789abcdef01234567".to_string(),
            removed: true,
        }),
        restore: Some(ThreadRestore {
            turn: 2,
            at: 1_750_000_008_000,
            partial: true,
        }),
        parent_id: Some("thread-parent".to_string()),
    };
    let thread_minimal = Thread {
        id: "55555555666666667777777788888888".to_string(),
        project_id: project.id.clone(),
        agent: Agent::Codex,
        account_id: None,
        account_name: None,
        native_id: None,
        title: "Quick check".to_string(),
        model: None,
        effort: None,
        access: AccessMode::Read,
        state: ThreadState::Idle,
        unread: false,
        pinned: false,
        archived: true,
        error: None,
        turn: 0,
        created_at: 1_750_000_002_000,
        updated_at: 1_750_000_002_000,
        not_for_phones: false,
        background_commands: 0,
        continue_at: None,
        worktree: None,
        restore: None,
        parent_id: None,
    };
    let file_diff = FileDiff {
        path: "src/lib.rs".to_string(),
        patch: "@@ -1,1 +1,2 @@\n pub mod model;\n+pub mod store;\n".to_string(),
        added: 1,
        removed: 0,
        exact: false,
    };
    let plan_entry = PlanEntry {
        text: "Write wire fixture".to_string(),
        status: PlanStatus::InProgress,
    };
    let approval_option = ApprovalOption {
        id: "opt-allow-once".to_string(),
        choice: ApprovalChoice::AllowOnce,
    };
    let turn_usage_full = TurnUsage {
        input_tokens: Some(1200),
        output_tokens: Some(450),
        context_used: Some(18_500),
        context_size: Some(200_000),
    };
    let turn_usage_minimal = TurnUsage {
        input_tokens: None,
        output_tokens: None,
        context_used: None,
        context_size: None,
    };

    let item_kinds = vec![
        ItemKind::UserMessage {
            text: "Please run the test suite".to_string(),
            attachments: vec!["att001".to_string()],
            client_msg_id: Some("msg001".to_string()),
        },
        ItemKind::UserMessage {
            text: "Follow-up without client id".to_string(),
            attachments: vec![],
            client_msg_id: None,
        },
        ItemKind::AssistantMessage {
            text: "All tests pass.".to_string(),
            truncated: false,
        },
        ItemKind::Reasoning {
            text: "Checking edge cases...".to_string(),
            truncated: true,
        },
        ItemKind::ToolCall {
            tool: ToolKind::Command,
            title: "cargo test".to_string(),
            input: Some("cargo test -p relay-agents".to_string()),
            output: Some("test result: ok.".to_string()),
            truncated: false,
            exit_code: Some(0),
            diffs: vec![file_diff.clone()],
        },
        ItemKind::ToolCall {
            tool: ToolKind::Read,
            title: "Read model.rs".to_string(),
            input: None,
            output: None,
            truncated: false,
            exit_code: None,
            diffs: vec![],
        },
        ItemKind::Plan {
            entries: vec![
                plan_entry.clone(),
                PlanEntry {
                    text: "Run clippy".to_string(),
                    status: PlanStatus::Pending,
                },
            ],
        },
        ItemKind::Approval {
            tool: "bash".to_string(),
            detail: "rm -rf target/tmp".to_string(),
            diffs: vec![],
            options: vec![
                approval_option.clone(),
                ApprovalOption {
                    id: "opt-deny".to_string(),
                    choice: ApprovalChoice::Deny,
                },
            ],
            decision: Some(ApprovalChoice::AllowOnce),
        },
        ItemKind::Approval {
            tool: "edit".to_string(),
            detail: "{\n  \"file_path\": \"Cargo.toml\",\n  \"replace_all\": false\n}".to_string(),
            diffs: vec![FileDiff {
                path: "Cargo.toml".to_string(),
                patch: "--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,2 +1,2 @@\n [package]\n-version = \"0.1.0\"\n\\ Ends with a line break\n+version = \"0.2.0\"\n\\ Ends with a line break\n".to_string(),
                added: 1,
                removed: 1,
                exact: false,
            }],
            options: vec![ApprovalOption {
                id: "opt-session".to_string(),
                choice: ApprovalChoice::AllowSession,
            }],
            decision: None,
        },
        ItemKind::Question {
            prompt: "Which target should be built?".to_string(),
            choices: vec!["debug".to_string(), "release".to_string()],
            answer: Some("debug".to_string()),
        },
        ItemKind::Question {
            prompt: "Proceed with cleanup?".to_string(),
            choices: vec!["yes".to_string(), "no".to_string()],
            answer: None,
        },
        ItemKind::Notice {
            level: NoticeLevel::Warning,
            code: "context-high".to_string(),
            text: "Context window is 85% full.".to_string(),
        },
        ItemKind::TurnSummary {
            duration_ms: 4200,
            steps: 5,
            files: vec!["crates/relay-agents/src/model.rs".to_string()],
            usage: Some(turn_usage_full.clone()),
        },
        ItemKind::TurnSummary {
            duration_ms: 150,
            steps: 1,
            files: vec![],
            usage: None,
        },
        ItemKind::Delegation {
            child_id: "99999999888888887777777766666666".to_string(),
            agent: Agent::Codex,
            title: "Cart summary".to_string(),
            task: "Merge the summary box. Run its tests and say what you changed.".to_string(),
            continued: true,
            model: Some("gpt-6.3-astra".to_string()),
            effort: Some("high".to_string()),
            answer: Some("Merged; 12 tests pass.".to_string()),
            truncated: false,
        },
        ItemKind::Delegation {
            child_id: "99999999888888887777777766666667".to_string(),
            agent: Agent::Antigravity,
            title: "Empty cart drawing".to_string(),
            task: "Draw the empty cart.".to_string(),
            continued: false,
            model: None,
            effort: None,
            answer: None,
            truncated: false,
        },
    ];

    let items: Vec<Item> = item_kinds
        .iter()
        .enumerate()
        .map(|(idx, kind)| Item {
            id: format!("aaaa0000bbbb0000cccc0000dddd{:04}", idx + 1),
            thread_id: thread_full.id.clone(),
            seq: (idx + 1) as i64,
            turn: 1,
            status: match idx % 4 {
                0 => ItemStatus::Completed,
                1 => ItemStatus::InProgress,
                2 => ItemStatus::Failed,
                _ => ItemStatus::Cancelled,
            },
            kind: kind.clone(),
            created_at: 1_750_000_010_000 + (idx as i64) * 100,
            updated_at: 1_750_000_010_050 + (idx as i64) * 100,
        })
        .collect();

    let turn_options_full = TurnOptions {
        model: Some("gpt-5-codex".to_string()),
        effort: Some("medium".to_string()),
        access: AccessMode::Auto,
    };
    let turn_options_minimal = TurnOptions {
        model: None,
        effort: None,
        access: AccessMode::Ask,
    };
    let message_full = Message {
        id: "msg00000000000000000000000000001".to_string(),
        thread_id: thread_full.id.clone(),
        text: "Ship it".to_string(),
        attachments: vec!["att00000000000000000000000000001".to_string()],
        options: turn_options_full.clone(),
        state: MessageState::Completed,
        item_id: Some(items[0].id.clone()),
        device: Some("iphone-16".to_string()),
        created_at: 1_750_000_020_000,
        started_at: Some(1_750_000_020_500),
        ended_at: Some(1_750_000_025_000),
    };
    let message_minimal = Message {
        id: "msg00000000000000000000000000002".to_string(),
        thread_id: thread_minimal.id.clone(),
        text: "Queued from desktop".to_string(),
        attachments: vec![],
        options: turn_options_minimal.clone(),
        state: MessageState::Queued,
        item_id: None,
        device: None,
        created_at: 1_750_000_030_000,
        started_at: None,
        ended_at: None,
    };
    let attachment = Attachment {
        id: "att00000000000000000000000000001".to_string(),
        thread_id: thread_full.id.clone(),
        name: "screenshot.png".to_string(),
        mime: "image/png".to_string(),
        bytes: 4096,
    };
    let access_offer = AccessOffer {
        mode: AccessMode::Edit,
        by: Enforcer::Sandbox,
    };
    let capabilities = Capabilities {
        agent: Agent::Antigravity,
        access: vec![
            access_offer.clone(),
            AccessOffer {
                mode: AccessMode::Read,
                by: Enforcer::PlanMode,
            },
        ],
        images: true,
        image_max_bytes: 5 * 1024 * 1024,
        questions: true,
        interrupt: true,
        steer: false,
        resume: true,
        import: false,
        accounts: false,
    };
    let model_variant = ModelVariant {
        effort: "high".to_string(),
        id: "agy-pro-high".to_string(),
    };
    let model_full = Model {
        id: "agy-pro".to_string(),
        name: "Antigravity Pro".to_string(),
        note: Some("Recommended for coding".to_string()),
        efforts: vec!["low".to_string(), "high".to_string()],
        default_effort: Some("high".to_string()),
        is_default: true,
        variants: vec![model_variant.clone()],
        ..Model::default()
    };
    let model_minimal = Model {
        id: "agy-fast".to_string(),
        name: "Antigravity Fast".to_string(),
        note: None,
        efforts: vec![],
        default_effort: None,
        is_default: false,
        variants: vec![],
        ..Model::default()
    };
    let cursor = Cursor {
        epoch: "ep000000000000000000000000000001".to_string(),
        seq: 42,
    };

    let ops = vec![
        Op::ThreadUpsert {
            thread: thread_full.clone(),
        },
        Op::ThreadRemove {
            id: thread_minimal.id.clone(),
        },
        Op::ProjectUpsert {
            project: Project {
                missing: true,
                ..project.clone()
            },
        },
        Op::ProjectRemove {
            id: project.id.clone(),
        },
        Op::ItemUpsert {
            item: items[4].clone(),
        },
        Op::ItemAppend {
            thread_id: thread_full.id.clone(),
            item_id: items[2].id.clone(),
            field: AppendField::Text,
            chunk: " more text".to_string(),
        },
        Op::ItemRemove {
            thread_id: thread_full.id.clone(),
            item_id: items[1].id.clone(),
        },
        Op::AgentsChanged,
        Op::LimitsChanged {
            limits: limits_sample().limits[0].clone(),
            removed: false,
        },
        // An entry that is gone: it is only named.
        Op::LimitsChanged {
            limits: Limits::empty(
                Agent::Claude,
                LimitSource::Account,
                Some("acc-removed".to_string()),
            ),
            removed: true,
        },
        // A message waits in its thread's queue, then leaves it.
        Op::QueueUpsert {
            message: message_full.clone(),
        },
        Op::QueueRemove {
            thread_id: message_full.thread_id.clone(),
            message_id: message_full.id.clone(),
        },
    ];

    let envelopes: Vec<Envelope> = ops
        .iter()
        .enumerate()
        .map(|(idx, op)| Envelope {
            epoch: cursor.epoch.clone(),
            seq: (idx + 1) as u64,
            prev: idx as u64,
            op: op.clone(),
        })
        .collect();

    // `search`: a title, and two messages newest first, each with its snippet on one line.
    let search = SearchAnswer {
        threads: vec![thread_full.id.clone()],
        messages: vec![
            SearchMessage {
                thread_id: thread_full.id.clone(),
                item_id: items[1].id.clone(),
                snippet: "Streaming the answer: the needle is in src/lib.rs".to_string(),
                at: items[1].created_at,
            },
            SearchMessage {
                thread_id: thread_minimal.id.clone(),
                item_id: "eeee0000ffff00001111000022220001".to_string(),
                snippet: "where is the needle? 100% sure it was here_".to_string(),
                at: 1_750_000_002_500,
            },
        ],
    };
    // `thread.open { around }`: the page that holds the match, with more on either side.
    let thread_open_around = ThreadOpenAnswer {
        thread: thread_full.clone(),
        items: items[..2].to_vec(),
        queued: vec![],
        more: true,
        more_after: true,
        cursor: cursor.clone(),
    };

    WireSamples {
        agents: vec![Agent::Claude, Agent::Codex, Agent::Antigravity],
        access_modes: vec![
            AccessMode::Read,
            AccessMode::Ask,
            AccessMode::Edit,
            AccessMode::Auto,
            AccessMode::Full,
            AccessMode::Refuse,
        ],
        thread_states: vec![
            ThreadState::Idle,
            ThreadState::Queued,
            ThreadState::Running,
            ThreadState::WaitingApproval,
            ThreadState::WaitingInput,
            ThreadState::Failed,
            ThreadState::Interrupted,
        ],
        failure_classes: vec![
            FailureClass::UsageLimit,
            FailureClass::SignedOut,
            FailureClass::Provider,
            FailureClass::Transport,
            FailureClass::Permission,
            FailureClass::Validation,
            FailureClass::Unknown,
        ],
        item_statuses: vec![
            ItemStatus::InProgress,
            ItemStatus::Completed,
            ItemStatus::Failed,
            ItemStatus::Cancelled,
        ],
        tool_kinds: vec![
            ToolKind::Command,
            ToolKind::Edit,
            ToolKind::Read,
            ToolKind::Search,
            ToolKind::Fetch,
            ToolKind::Mcp,
            ToolKind::Subagent,
            ToolKind::Think,
            ToolKind::Other,
        ],
        plan_statuses: vec![
            PlanStatus::Pending,
            PlanStatus::InProgress,
            PlanStatus::Completed,
        ],
        approval_choices: vec![
            ApprovalChoice::AllowOnce,
            ApprovalChoice::AllowSession,
            ApprovalChoice::Deny,
        ],
        notice_levels: vec![NoticeLevel::Info, NoticeLevel::Warning, NoticeLevel::Error],
        message_states: vec![
            MessageState::Queued,
            MessageState::Started,
            MessageState::Completed,
            MessageState::Failed,
            MessageState::Interrupted,
            MessageState::Removed,
        ],
        enforcers: vec![
            Enforcer::PlanMode,
            Enforcer::Sandbox,
            Enforcer::Prompts,
            Enforcer::Classifier,
            Enforcer::None,
        ],
        append_fields: vec![AppendField::Text, AppendField::Output],
        failure_full,
        failure_minimal,
        project,
        thread_full,
        thread_minimal,
        file_diff,
        plan_entry,
        approval_option,
        turn_usage_full,
        turn_usage_minimal,
        item_kinds,
        items,
        turn_options_full,
        turn_options_minimal,
        message_full,
        message_minimal,
        attachment_add: AttachmentAnswer {
            attachment: attachment.clone(),
        },
        attachment_get: AttachmentDataAnswer {
            attachment: attachment.clone(),
            // A 1 x 1 PNG's first bytes, base64.
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ".to_string(),
        },
        attachment,
        access_offer,
        capabilities,
        model_variant,
        model_full,
        model_minimal,
        cursor,
        ops,
        envelopes,
        changes: changes_sample(),
        // `changes.summary` of the same folder.
        changes_summary: ChangesSummary {
            repository: true,
            branch: Some("fix/renames".to_string()),
            files: 4,
            untracked: 1,
            added: 5,
            removed: 5,
            truncated: false,
        },
        external_list: ExternalListAnswer {
            sessions: vec![
                ExternalEntry {
                    agent: Agent::Codex,
                    native_id: "019a2b3c-4d5e-7f60-8a9b-0c1d2e3f4a5b".to_string(),
                    title: "Fix the flaky test on Windows".to_string(),
                    updated_at: 1_750_000_020_000,
                    account_id: None,
                    account_name: None,
                    live: true,
                    thread_id: None,
                },
                ExternalEntry {
                    agent: Agent::Claude,
                    native_id: "6f1c2d3e-4a5b-4c6d-8e7f-90a1b2c3d4e5".to_string(),
                    title: "Tidy the release notes".to_string(),
                    updated_at: 1_750_000_010_000,
                    account_id: Some("acct-1".to_string()),
                    account_name: Some("Personal".to_string()),
                    live: false,
                    thread_id: Some("99999999aaaaaaaabbbbbbbbcccccccc".to_string()),
                },
            ],
            failed: vec![Agent::Antigravity],
        },
        thread_import: ThreadImportAnswer {
            thread: Thread {
                id: "99999999aaaaaaaabbbbbbbbcccccccc".to_string(),
                project_id: "proj-wire".to_string(),
                agent: Agent::Claude,
                account_id: Some("acct-1".to_string()),
                account_name: Some("Personal".to_string()),
                native_id: Some("6f1c2d3e-4a5b-4c6d-8e7f-90a1b2c3d4e5".to_string()),
                title: "Tidy the release notes".to_string(),
                model: None,
                effort: None,
                access: AccessMode::Ask,
                state: ThreadState::Idle,
                unread: false,
                pinned: false,
                archived: false,
                error: None,
                turn: 0,
                created_at: 1_750_000_030_000,
                updated_at: 1_750_000_030_000,
                not_for_phones: false,
                background_commands: 0,
                continue_at: None,
                worktree: None,
                restore: None,
                parent_id: None,
            },
        },
        limits_get: limits_sample(),
        search,
        thread_open_around,
        // `POST /api/v2/pair`; the cookie comes in `Set-Cookie` only.
        pair: PairAnswer {
            device: PairedDevice {
                id: "a1b2c3d4".to_string(),
                name: "iPhone".to_string(),
            },
        },
    }
}

/// A `changes.get` answer with a renamed, an added, a deleted, an untracked and a binary file.
fn changes_sample() -> Changes {
    let file = |path: &str, status, counts: Option<(u32, u32)>| ChangedFile {
        path: path.to_string(),
        old_path: None,
        status,
        added: counts.map(|(added, _)| added),
        removed: counts.map(|(_, removed)| removed),
    };
    Changes {
        repository: true,
        hidden: false,
        branch: Some("fix/renames".to_string()),
        files: vec![
            ChangedFile {
                old_path: Some("src/old name.rs".to_string()),
                ..file("src/new name.rs", ChangeStatus::Renamed, Some((2, 1)))
            },
            file("src/added.rs", ChangeStatus::Added, Some((3, 0))),
            file("docs/gone.md", ChangeStatus::Deleted, Some((0, 4))),
            file("notes.txt", ChangeStatus::Untracked, None),
            file("assets/logo.png", ChangeStatus::Modified, None),
        ],
        diff: "diff --git a/src/added.rs b/src/added.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/added.rs\n@@ -0,0 +1,3 @@\n+fn main() {\n+    println!(\"hi\");\n+}\n".to_string(),
        truncated: false,
    }
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wire.json")
}

#[test]
fn wire_samples_match_fixture_and_round_trip() {
    let expected = samples();
    let json = format!("{}\n", serde_json::to_string_pretty(&expected).unwrap());
    let path = fixture_path();

    if std::env::var("RELAY_UPDATE_FIXTURES").as_deref() == Ok("1") {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, &json).unwrap();
    } else {
        let on_disk = fs::read_to_string(&path).unwrap_or_else(|err| {
            panic!(
                "missing wire fixture at {} ({err}); run with RELAY_UPDATE_FIXTURES=1 to generate",
                path.display()
            )
        });
        assert_eq!(
            on_disk.replace("\r\n", "\n"),
            json,
            "wire fixture out of date; run with RELAY_UPDATE_FIXTURES=1 to update"
        );
    }

    let raw = fs::read_to_string(&path).unwrap();
    let decoded: WireSamples = serde_json::from_str(&raw).unwrap();
    assert_eq!(decoded, expected);

    // None options must be omitted from the wire JSON.
    let tree: Value = serde_json::from_str(&raw).unwrap();
    let minimal_thread = tree["threadMinimal"].as_object().unwrap();
    for absent in [
        "accountId",
        "accountName",
        "nativeId",
        "model",
        "effort",
        "error",
        "notForPhones",
    ] {
        assert!(
            !minimal_thread.contains_key(absent),
            "threadMinimal unexpectedly included {absent}"
        );
    }
    // A thread kept from phones says so; one that is not leaves the flag out.
    assert_eq!(tree["threadFull"]["notForPhones"], true);
    let minimal_usage = tree["turnUsageMinimal"].as_object().unwrap();
    assert!(minimal_usage.is_empty());
    // A conversation with no account and no thread leaves both out.
    let external = tree["externalList"]["sessions"][0].as_object().unwrap();
    for absent in ["accountId", "accountName", "threadId"] {
        assert!(
            !external.contains_key(absent),
            "unexpectedly included {absent}"
        );
    }
    assert_eq!(tree["externalList"]["failed"][0], "antigravity");

    // Flattened Item and Envelope keep their tags at top level.
    assert_eq!(tree["items"][0]["type"], "user-message");
    assert_eq!(tree["envelopes"][4]["op"], "item-upsert");
    assert_eq!(tree["envelopes"][4]["item"]["type"], "tool-call");
    // An operation without a payload is its tag alone.
    assert_eq!(
        tree["ops"][7],
        serde_json::json!({ "op": "agents-changed" })
    );
    assert_eq!(
        tree["envelopes"][7],
        serde_json::json!({
            "epoch": "ep000000000000000000000000000001",
            "seq": 8,
            "prev": 7,
            "op": "agents-changed"
        })
    );
    // A limits entry: the operation carries it whole; what is unknown is left out.
    assert_eq!(tree["ops"][8]["op"], "limits-changed");
    assert_eq!(tree["ops"][8]["limits"], tree["limitsGet"]["limits"][0]);
    assert!(!tree["ops"][8].as_object().unwrap().contains_key("removed"));
    // An entry that is gone: `removed`, and the entry only named.
    assert_eq!(
        tree["ops"][9],
        serde_json::json!({
            "op": "limits-changed",
            "limits": {
                "agent": "claude",
                "source": "account",
                "accountId": "acc-removed",
                "windows": [],
                "stale": false
            },
            "removed": true
        })
    );
    assert_eq!(tree["limitsGet"]["limits"][0]["source"], "account");
    assert_eq!(
        tree["limitsGet"]["limits"][0]["hit"]["resetsAt"],
        1_765_200_000_000i64
    );
    let codex = tree["limitsGet"]["limits"][2].as_object().unwrap();
    assert_eq!(
        codex.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["agent", "source", "windows", "stale"]
    );
    assert_eq!(tree["limitsGet"]["limits"][2]["source"], "cli");
    // `search` and a page around a match; a page always says whether later items exist.
    assert_eq!(
        tree["search"]["messages"][0]["itemId"],
        tree["items"][1]["id"]
    );
    assert_eq!(tree["threadOpenAround"]["moreAfter"], true);
    let weekly = tree["limitsGet"]["limits"][0]["windows"][1]
        .as_object()
        .unwrap();
    assert!(!weekly.contains_key("resetsAt"));
}

#[test]
fn flattened_item_and_envelope_round_trip_negative_exit_code() {
    let env = Envelope {
        epoch: "ep1".to_string(),
        seq: 99,
        prev: 98,
        op: Op::ItemUpsert {
            item: Item {
                id: "item-neg".to_string(),
                thread_id: "thread-neg".to_string(),
                seq: 1,
                turn: 1,
                status: ItemStatus::Failed,
                kind: ItemKind::ToolCall {
                    tool: ToolKind::Command,
                    title: "false".to_string(),
                    input: Some("exit -1".to_string()),
                    output: Some("failed".to_string()),
                    truncated: false,
                    exit_code: Some(-1),
                    diffs: vec![],
                },
                created_at: 100,
                updated_at: 200,
            },
        },
    };
    let encoded = serde_json::to_string(&env).unwrap();
    let decoded: Envelope = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, env);
}
