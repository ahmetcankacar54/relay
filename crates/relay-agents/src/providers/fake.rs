//! A scripted provider driven by the lines of the prompt, used for tests and UI trials without a
//! real CLI.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use relay_core::clock::now_ms;

use crate::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, ApprovalOption, Capabilities,
    Enforcer, Failure, FailureClass, FileDiff, ItemKind, ItemStatus, Model, ToolKind,
};
use crate::provider::{
    Provider, ProviderEvent, Reply, ReplyReceiver, Sink, Stop, TurnEnd, TurnRequest,
};

/// Scripted provider whose behavior is determined line-by-line by `request.text`.
pub struct FakeProvider {
    agent: Agent,
    step: Duration,
    next_id: AtomicU64,
    /// The largest image it takes; 0 (the default) when it takes none.
    image_max_bytes: u64,
}

impl FakeProvider {
    pub fn new(step: Duration) -> Self {
        Self::for_agent(Agent::Claude, step)
    }

    pub fn for_agent(agent: Agent, step: Duration) -> Self {
        Self {
            agent,
            step,
            next_id: AtomicU64::new(0),
            image_max_bytes: 0,
        }
    }

    /// The same provider, taking images of at most `max_bytes` (capped at the engine's limit).
    /// It reads none of them.
    pub fn with_images(mut self, max_bytes: u64) -> Self {
        self.image_max_bytes = max_bytes.min(crate::images::MAX_IMAGE_BYTES);
        self
    }

    fn wait_step(&self, stop: &Stop) -> bool {
        if stop.is_set() {
            return true;
        }
        if !self.step.is_zero() && stop.wait(self.step) {
            return true;
        }
        stop.is_set()
    }
}

impl Provider for FakeProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent: self.agent,
            access: vec![
                AccessOffer {
                    mode: AccessMode::Read,
                    by: Enforcer::None,
                },
                AccessOffer {
                    mode: AccessMode::Ask,
                    by: Enforcer::None,
                },
                AccessOffer {
                    mode: AccessMode::Edit,
                    by: Enforcer::None,
                },
                AccessOffer {
                    mode: AccessMode::Auto,
                    by: Enforcer::None,
                },
                AccessOffer {
                    mode: AccessMode::Full,
                    by: Enforcer::None,
                },
                AccessOffer {
                    mode: AccessMode::Refuse,
                    by: Enforcer::None,
                },
            ],
            images: self.image_max_bytes > 0,
            image_max_bytes: self.image_max_bytes,
            questions: true,
            interrupt: true,
            steer: false,
            resume: true,
            import: false,
            accounts: false,
        }
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        vec![
            Model {
                id: "fake-pro".to_owned(),
                name: "Fake Pro".to_owned(),
                note: Some("Scripted test model with reasoning efforts".to_owned()),
                efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                default_effort: Some("medium".to_owned()),
                is_default: true,
                variants: vec![],
                ..Model::default()
            },
            Model {
                id: "fake-fast".to_owned(),
                name: "Fake Fast".to_owned(),
                note: Some("Scripted test model without efforts".to_owned()),
                efforts: vec![],
                default_effort: None,
                is_default: false,
                variants: vec![],
                ..Model::default()
            },
        ]
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        let native_id = request.thread.native_id.clone().unwrap_or_else(|| {
            let n = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
            format!("fake-{n}")
        });
        sink.event(ProviderEvent::NativeId(native_id));

        for (idx, raw_line) in request.text.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if self.wait_step(stop) {
                return TurnEnd::Interrupted;
            }
            let key = format!("step-{idx}");

            if line == "wait" {
                while !stop.wait(Duration::from_secs(60)) {}
                return TurnEnd::Interrupted;
            } else if let Some(rest) = line.strip_prefix("say ") {
                if stream_text(sink, stop, &key, rest, false) {
                    return TurnEnd::Interrupted;
                }
            } else if let Some(rest) = line.strip_prefix("think ") {
                if stream_text(sink, stop, &key, rest, true) {
                    return TurnEnd::Interrupted;
                }
            } else if let Some(cmd) = line.strip_prefix("run ") {
                let cmd = cmd.trim();
                sink.event(ProviderEvent::Started {
                    key: key.clone(),
                    kind: ItemKind::ToolCall {
                        tool: ToolKind::Command,
                        title: cmd.to_owned(),
                        input: Some(cmd.to_owned()),
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                });
                let chunks = [
                    format!("$ {cmd}\n"),
                    "running...\n".to_owned(),
                    "done\n".to_owned(),
                ];
                let mut full_output = String::new();
                for chunk in chunks {
                    if stop.is_set() {
                        return TurnEnd::Interrupted;
                    }
                    full_output.push_str(&chunk);
                    sink.event(ProviderEvent::Append {
                        key: key.clone(),
                        field: AppendField::Output,
                        chunk,
                    });
                }
                sink.event(ProviderEvent::Updated {
                    key,
                    kind: ItemKind::ToolCall {
                        tool: ToolKind::Command,
                        title: cmd.to_owned(),
                        input: Some(cmd.to_owned()),
                        output: Some(full_output),
                        truncated: false,
                        exit_code: Some(0),
                        diffs: vec![],
                    },
                    status: ItemStatus::Completed,
                });
            } else if let Some(path) = line.strip_prefix("edit ") {
                let path = path.trim();
                sink.event(ProviderEvent::Started {
                    key: key.clone(),
                    kind: ItemKind::ToolCall {
                        tool: ToolKind::Edit,
                        title: format!("edit {path}"),
                        input: Some(path.to_owned()),
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                });
                let diff = FileDiff {
                    path: path.to_owned(),
                    patch: format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-old\n+new\n"),
                    added: 1,
                    removed: 1,
                    exact: false,
                };
                sink.event(ProviderEvent::Updated {
                    key,
                    kind: ItemKind::ToolCall {
                        tool: ToolKind::Edit,
                        title: format!("edit {path}"),
                        input: Some(path.to_owned()),
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![diff],
                    },
                    status: ItemStatus::Completed,
                });
            } else if let Some(tool) = line.strip_prefix("ask ") {
                let tool = tool.trim();
                let (reply, rx) = Reply::pair();
                sink.event(ProviderEvent::Approval {
                    key,
                    tool: tool.to_owned(),
                    detail: format!("Allow {tool}?"),
                    diffs: vec![],
                    options: vec![
                        ApprovalOption {
                            id: "allow-once".to_owned(),
                            choice: ApprovalChoice::AllowOnce,
                        },
                        ApprovalOption {
                            id: "allow-session".to_owned(),
                            choice: ApprovalChoice::AllowSession,
                        },
                        ApprovalOption {
                            id: "deny".to_owned(),
                            choice: ApprovalChoice::Deny,
                        },
                    ],
                    reply,
                });
                match wait_reply(&rx, stop) {
                    Some(answer) if answer.choice == ApprovalChoice::Deny => {
                        return TurnEnd::Failed(Failure {
                            class: FailureClass::Permission,
                            text: format!("Permission denied for {tool}"),
                            resets_at: None,
                        });
                    }
                    Some(_) => {}
                    None => return TurnEnd::Interrupted,
                }
            } else if let Some(prompt) = line.strip_prefix("question ") {
                let prompt = prompt.trim();
                let (reply, rx) = Reply::pair();
                sink.event(ProviderEvent::Question {
                    key: key.clone(),
                    prompt: prompt.to_owned(),
                    choices: vec!["yes".to_owned(), "no".to_owned()],
                    reply,
                });
                match wait_reply(&rx, stop) {
                    Some(answer) => {
                        let echo_key = format!("{key}-answer");
                        if stream_text(sink, stop, &echo_key, &answer, false) {
                            return TurnEnd::Interrupted;
                        }
                    }
                    None => return TurnEnd::Interrupted,
                }
            } else if let Some((tool, arguments)) = line
                .strip_prefix("call ")
                .and_then(|rest| rest.trim().split_once(' '))
            {
                // `call delegate {"to":"codex","task":"say hello"}`: one of Relay's own tools,
                // with the step a CLI shows for it.
                sink.event(ProviderEvent::Started {
                    key: format!("{key}-call"),
                    kind: ItemKind::ToolCall {
                        tool: ToolKind::Mcp,
                        title: format!("{}.{tool}", crate::calls::SERVER),
                        input: Some(arguments.to_owned()),
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                });
                let Some(agents) = &request.agents else {
                    return TurnEnd::Failed(build_failure("no other agents"));
                };
                let call = crate::calls::Call {
                    tool: tool.to_owned(),
                    arguments: serde_json::from_str(arguments).unwrap_or_default(),
                };
                let never = std::sync::atomic::AtomicBool::new(false);
                let said = crate::calls::call(&agents.dir, &call, &never, &|| stop.is_set())
                    .map_or_else(|why| why, |report| report.to_string());
                if stream_text(sink, stop, &key, &said, false) {
                    return TurnEnd::Interrupted;
                }
            } else if let Some(class_name) = line.strip_prefix("fail ") {
                return TurnEnd::Failed(build_failure(class_name.trim()));
            } else if let Some(kib_str) = line.strip_prefix("big ")
                && let Ok(kib) = kib_str.trim().parse::<usize>()
            {
                sink.event(ProviderEvent::Started {
                    key: key.clone(),
                    kind: ItemKind::ToolCall {
                        tool: ToolKind::Command,
                        title: format!("big {kib}"),
                        input: Some(format!("big {kib}")),
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                });
                let chunk_block = "x".repeat(1024);
                for _ in 0..kib {
                    if stop.is_set() {
                        return TurnEnd::Interrupted;
                    }
                    sink.event(ProviderEvent::Append {
                        key: key.clone(),
                        field: AppendField::Output,
                        chunk: chunk_block.clone(),
                    });
                }
            } else if stream_text(sink, stop, &key, line, false) {
                return TurnEnd::Interrupted;
            }
        }

        TurnEnd::Completed
    }
}

/// Streams `text` word by word as either an `AssistantMessage` or `Reasoning` item.
/// Returns `true` if interrupted by `stop`.
fn stream_text(sink: &dyn Sink, stop: &Stop, key: &str, text: &str, reasoning: bool) -> bool {
    let empty_kind = if reasoning {
        ItemKind::Reasoning {
            text: String::new(),
            truncated: false,
        }
    } else {
        ItemKind::AssistantMessage {
            text: String::new(),
            truncated: false,
        }
    };
    sink.event(ProviderEvent::Started {
        key: key.to_owned(),
        kind: empty_kind,
    });

    let mut joined = String::new();
    for (i, word) in text.split_whitespace().enumerate() {
        if stop.is_set() {
            return true;
        }
        let chunk = if i == 0 {
            word.to_owned()
        } else {
            format!(" {word}")
        };
        joined.push_str(&chunk);
        sink.event(ProviderEvent::Append {
            key: key.to_owned(),
            field: AppendField::Text,
            chunk,
        });
    }

    let final_kind = if reasoning {
        ItemKind::Reasoning {
            text: joined,
            truncated: false,
        }
    } else {
        ItemKind::AssistantMessage {
            text: joined,
            truncated: false,
        }
    };
    sink.event(ProviderEvent::Updated {
        key: key.to_owned(),
        kind: final_kind,
        status: ItemStatus::Completed,
    });
    false
}

fn wait_reply<T>(rx: &ReplyReceiver<T>, stop: &Stop) -> Option<T> {
    loop {
        if stop.is_set() {
            return None;
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(value) => return Some(value),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => continue,
        }
    }
}

fn build_failure(class_name: &str) -> Failure {
    match class_name {
        "usage-limit" => Failure {
            class: FailureClass::UsageLimit,
            text: "Usage limit reached".to_owned(),
            resets_at: Some(now_ms() + 3_600_000),
        },
        "signed-out" => Failure {
            class: FailureClass::SignedOut,
            text: "Signed out".to_owned(),
            resets_at: None,
        },
        "provider" => Failure {
            class: FailureClass::Provider,
            text: "Provider error".to_owned(),
            resets_at: None,
        },
        "transport" => Failure {
            class: FailureClass::Transport,
            text: "Transport error".to_owned(),
            resets_at: None,
        },
        "permission" => Failure {
            class: FailureClass::Permission,
            text: "Permission denied".to_owned(),
            resets_at: None,
        },
        "validation" => Failure {
            class: FailureClass::Validation,
            text: "Validation error".to_owned(),
            resets_at: None,
        },
        _ => Failure {
            class: FailureClass::Unknown,
            text: format!("Failed: {class_name}"),
            resets_at: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_and_models_match_spec() {
        let provider = FakeProvider::new(Duration::from_millis(5));
        let caps = provider.capabilities();
        let modes: Vec<AccessMode> = caps.access.iter().map(|o| o.mode).collect();
        assert_eq!(
            modes,
            vec![
                AccessMode::Read,
                AccessMode::Ask,
                AccessMode::Edit,
                AccessMode::Auto,
                AccessMode::Full,
                AccessMode::Refuse,
            ]
        );
        assert!(!caps.images);
        assert!(caps.questions);
        assert!(caps.interrupt);
        assert!(!caps.steer);
        assert!(caps.resume);
        assert!(!caps.import);
        assert!(!caps.accounts);

        let models = provider.models(None);
        assert_eq!(models.len(), 2);
        assert!(models.iter().any(|m| !m.efforts.is_empty()));
        assert!(models.iter().any(|m| m.efforts.is_empty()));
    }
}
