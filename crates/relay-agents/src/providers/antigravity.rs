//! Antigravity provider backed by per-thread `agy acp` (Agent Client Protocol) processes.
//!
//! Protocol verified against `agy 1.5.26` (`Antigravity ACP Server 1.5.26`, ACP protocolVersion 1)
//! and the Agent Client Protocol schema (`agentclientprotocol.com`).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use relay_core::clock::now_ms;
use serde_json::{Map, Value, json};

use crate::agy_acp;
use crate::codex_app::one_line;
use crate::delegate::{Listed, end, is_model, is_session_id, spawn_piped};
use crate::env::Env;
use crate::external;
use crate::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, ApprovalOption, Capabilities,
    Enforcer, Failure, FailureClass, FileDiff, ItemKind, ItemStatus, Limits, MAX_OUTPUT, MAX_TEXT,
    Model, ModelVariant, PlanEntry, PlanStatus, ToolKind, TurnUsage, capped,
};
use crate::provider::{
    AgentsServer, ApprovalAnswer, CapabilitiesChanged, ExternalMessage, ExternalSession,
    LimitsChanged, Provider, ProviderEvent, Reply, ReplyReceiver, Sink, Stop, TurnEnd, TurnFile,
    TurnRequest,
};
use crate::providers::agy_usage::UsageReader;
pub use crate::providers::agy_usage::{USAGE_EVERY, USAGE_WAIT};
pub use crate::providers::diff::build_file_diff;
use crate::providers::diff::{REPLACES_FILE, TextKind, exact_file_diff, may_replace_file};
use crate::providers::push_kept;
use crate::providers::rpc::{Dialect, Incoming, RpcClient, RpcError, stop_cuts_writes};

/// ACP protocol version spoken by this provider.
const PROTOCOL_VERSION: u64 = 1;
/// JSON-RPC error code for an unsupported method.
const METHOD_NOT_FOUND: i64 = -32601;
/// ACP JSON-RPC error code for missing authentication.
const AUTH_REQUIRED: i64 = -32000;
/// How long `initialize` may take on a newly started `agy acp` process.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `session/new`, `session/resume`, `session/load`, `session/set_mode`,
/// or `session/set_model` may take.
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `agy models` may take to list models.
const MODELS_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for `session/prompt` to answer after sending `session/cancel`.
pub const DEFAULT_CANCEL_TIMEOUT: Duration = Duration::from_secs(8);
/// How long an idle per-thread `agy acp` process is kept before being ended.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Polling interval inside the turn loop and setup waits.
const LOOP_POLL: Duration = Duration::from_millis(10);
/// Maximum length (in characters) of a tool call's raw input to show as `ItemKind::ToolCall::input`.
const SHORT_INPUT_MAX_CHARS: usize = 1024;

/// Effort suffixes recognized when grouping `agy models` entries, in canonical display order.
const EFFORT_ORDER: &[&str] = &["low", "medium", "high", "xhigh", "max"];

const LIST_FAILED_TEXT: &str = "Antigravity could not list its sessions.";
const READ_FAILED_TEXT: &str = "Antigravity could not read this session.";
const NOT_IN_FOLDER_TEXT: &str = "Antigravity keeps no such session for this folder.";
const TRANSPORT_ENDED_TEXT: &str = "Antigravity stopped unexpectedly before the turn finished.";
const SIGNED_OUT_TEXT: &str =
    "Antigravity is not signed in. Sign in with `agy` on this computer and try again.";
const MODE_MISMATCH_TEXT: &str = "Antigravity did not switch to the access mode you chose.";
const UNKNOWN_ASK_MODE_TEXT: &str =
    "Relay could not tell which Antigravity mode asks before acting, so the turn did not start.";
const MODE_UNCONFIRMED_TEXT: &str = "Antigravity did not say that it switched to the access mode you chose, so the turn did not start.";
/// How long the notice of the mode a successful `session/set_mode` switched to is waited for
/// once more when it did not come with the answer.
const MODE_NOTICE_WAIT: Duration = Duration::from_secs(2);
/// The modes Relay sets for the other accesses (see [`target_mode_id`]): none of them asks before
/// everything, so none is taken for `ask`.
const NOT_ASKING_MODES: &[&str] = &["plan", "accept-edits", "auto"];

/// Capabilities advertised by the agent in `initialize`.
#[derive(Clone, Debug, Default)]
struct HandshakeInfo {
    prompt_image: bool,
    can_load_session: bool,
    can_resume_session: bool,
}

/// Mutable protocol state tracked for one `agy acp` process.
#[derive(Default)]
struct SessionState {
    handshake: HandshakeInfo,
    session_id: Option<String>,
    /// The mode that stands for `ask` (and `full`'s mode) in the held session: the mode the agent
    /// named when the session was created, as kept with the thread. Never taken from a resume.
    ask_mode: Option<String>,
    /// The mode the agent marks as its default in the last session it opened, if it marks one.
    default_mode: Option<String>,
    current_mode: Option<String>,
    current_model: Option<String>,
    available_modes: Vec<String>,
    available_models: Vec<String>,
}

/// One live `agy acp` process belonging to a single Relay thread.
struct ProcessHandle {
    rpc: RpcClient,
    full_access: bool,
    folder: PathBuf,
    state: Mutex<SessionState>,
}

impl ProcessHandle {
    fn close(&self) {
        self.rpc.close();
    }
}

struct ThreadSlot {
    handle: Arc<ProcessHandle>,
    active: bool,
    idle_since: Option<Instant>,
}

struct ProviderState {
    threads: HashMap<String, ThreadSlot>,
    shutting_down: bool,
}

struct ProviderShared {
    state: Mutex<ProviderState>,
    cv: Condvar,
    idle_timeout: Duration,
}

impl ProviderShared {
    fn remove_if_same(
        &self,
        thread_id: &str,
        target: &Arc<ProcessHandle>,
    ) -> Option<Arc<ProcessHandle>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let matches = state
            .threads
            .get(thread_id)
            .is_some_and(|slot| Arc::ptr_eq(&slot.handle, target));
        if matches {
            state.threads.remove(thread_id).map(|slot| slot.handle)
        } else {
            None
        }
    }
}

/// Marks a thread's process idle (or cleans it up if broken/shutting down) when a turn ends.
struct TurnSlotGuard {
    shared: Arc<ProviderShared>,
    thread_id: String,
    handle: Arc<ProcessHandle>,
    invalidate: bool,
}

impl TurnSlotGuard {
    fn invalidate(&mut self) {
        self.invalidate = true;
    }
}

impl Drop for TurnSlotGuard {
    fn drop(&mut self) {
        let drop_handle = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            let matches = state
                .threads
                .get(&self.thread_id)
                .is_some_and(|slot| Arc::ptr_eq(&slot.handle, &self.handle));
            if !matches {
                None
            } else if self.invalidate || state.shutting_down || self.handle.rpc.is_closed() {
                state
                    .threads
                    .remove(&self.thread_id)
                    .map(|slot| slot.handle)
            } else if let Some(slot) = state.threads.get_mut(&self.thread_id) {
                slot.active = false;
                slot.idle_since = Some(Instant::now());
                self.shared.cv.notify_all();
                None
            } else {
                None
            }
        };
        if let Some(handle) = drop_handle {
            handle.close();
        }
    }
}

/// Provider running Antigravity threads over per-thread `agy acp` processes.
pub struct AntigravityProvider {
    exe: PathBuf,
    env: Env,
    cancel_timeout: Duration,
    shared: Arc<ProviderShared>,
    reaper: Mutex<Option<JoinHandle<()>>>,
    /// What the last `initialize` said about images in prompts: [`IMAGES_UNKNOWN`] until an
    /// `agy acp` process has answered, then [`IMAGES_YES`] or [`IMAGES_NO`].
    prompt_image: AtomicU8,
    /// Told when a handshake changes what [`Provider::capabilities`] says about images.
    capabilities_changed: Mutex<Option<CapabilitiesChanged>>,
    /// `agy usage`, run with this provider's CLI and child environment when asked.
    usage: Arc<UsageReader>,
}

const IMAGES_UNKNOWN: u8 = 0;
const IMAGES_YES: u8 = 1;
const IMAGES_NO: u8 = 2;

/// The largest image an Antigravity turn takes. The ACP `initialize` answer says only whether
/// prompts take images, not how large, so the figure is a guess still to be checked live. Seen
/// live (agy 1.5.26, 2026-12-09): its `initialize` says prompts take images, and a small blue PNG
/// sent as an image block was read ("Blue").
const ANTIGRAVITY_IMAGE_MAX_BYTES: u64 = 5 * 1024 * 1024;

impl AntigravityProvider {
    pub fn new(exe: PathBuf, env: Env) -> Self {
        Self::with_timeouts(exe, env, DEFAULT_CANCEL_TIMEOUT, DEFAULT_IDLE_TIMEOUT)
    }

    /// Creates a provider with custom cancel and idle timeouts (primarily for tests).
    pub fn with_timeouts(
        exe: PathBuf,
        env: Env,
        cancel_timeout: Duration,
        idle_timeout: Duration,
    ) -> Self {
        let usage = UsageReader::new(exe.clone(), env.clone(), USAGE_EVERY, USAGE_WAIT);
        Self {
            exe,
            env,
            cancel_timeout,
            shared: Arc::new(ProviderShared {
                state: Mutex::new(ProviderState {
                    threads: HashMap::new(),
                    shutting_down: false,
                }),
                cv: Condvar::new(),
                idle_timeout,
            }),
            reaper: Mutex::new(None),
            prompt_image: AtomicU8::new(IMAGES_UNKNOWN),
            capabilities_changed: Mutex::new(None),
            usage,
        }
    }

    /// The same provider, running `agy usage` at most every `every` and ending it after `wait`
    /// (defaults [`USAGE_EVERY`] and [`USAGE_WAIT`]). Intended for tests.
    pub fn with_usage_timing(mut self, every: Duration, wait: Duration) -> Self {
        self.usage = UsageReader::new(self.exe.clone(), self.env.clone(), every, wait);
        self
    }

    fn ensure_reaper_started(&self) {
        let mut slot = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return;
        }
        let shared = Arc::clone(&self.shared);
        if let Ok(handle) = thread::Builder::new()
            .name("relay-agy-idle".to_owned())
            .spawn(move || idle_reaper_loop(shared))
        {
            *slot = Some(handle);
        }
    }

    fn acquire_process(
        &self,
        thread_id: &str,
        folder: &Path,
        full_access: bool,
        stop: &Stop,
    ) -> Result<(Arc<ProcessHandle>, TurnSlotGuard), AcquireError> {
        let old = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.shutting_down {
                return Err(AcquireError::Failed(Failure {
                    class: FailureClass::Transport,
                    text: "Antigravity provider is shut down.".to_owned(),
                    resets_at: None,
                }));
            }
            let reusable = state.threads.get(thread_id).is_some_and(|slot| {
                !slot.active
                    && !slot.handle.rpc.is_closed()
                    && slot.handle.full_access == full_access
                    && slot.handle.folder == folder
            });
            if reusable {
                let slot = state.threads.get_mut(thread_id).unwrap();
                slot.active = true;
                slot.idle_since = None;
                let handle = Arc::clone(&slot.handle);
                return Ok((
                    Arc::clone(&handle),
                    TurnSlotGuard {
                        shared: Arc::clone(&self.shared),
                        thread_id: thread_id.to_owned(),
                        handle,
                        invalidate: false,
                    },
                ));
            }
            state.threads.remove(thread_id).map(|slot| slot.handle)
        };

        if let Some(previous) = old {
            previous.close();
        }

        if stop.is_set() {
            return Err(AcquireError::Stopped);
        }

        let handle = self.start_process(folder, full_access, stop)?;
        self.ensure_reaper_started();

        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutting_down {
            drop(state);
            handle.close();
            return Err(AcquireError::Failed(Failure {
                class: FailureClass::Transport,
                text: "Antigravity provider is shut down.".to_owned(),
                resets_at: None,
            }));
        }
        let replaced = state.threads.insert(
            thread_id.to_owned(),
            ThreadSlot {
                handle: Arc::clone(&handle),
                active: true,
                idle_since: None,
            },
        );
        drop(state);
        if let Some(old_slot) = replaced {
            old_slot.handle.close();
        }

        Ok((
            Arc::clone(&handle),
            TurnSlotGuard {
                shared: Arc::clone(&self.shared),
                thread_id: thread_id.to_owned(),
                handle,
                invalidate: false,
            },
        ))
    }

    fn start_process(
        &self,
        folder: &Path,
        full_access: bool,
        stop: &Stop,
    ) -> Result<Arc<ProcessHandle>, AcquireError> {
        let access_flag = if full_access {
            "--dangerously-skip-permissions"
        } else {
            "--sandbox"
        };
        let args = vec!["acp".to_owned(), access_flag.to_owned()];
        let rpc = RpcClient::spawn(
            &self.exe,
            &args,
            folder,
            self.env.clone(),
            Dialect::JsonRpc2,
        )
        .map_err(|err| {
            AcquireError::Failed(Failure {
                class: FailureClass::Transport,
                text: format!("Could not start Antigravity (`agy acp`): {err}"),
                resets_at: None,
            })
        })?;

        let init_params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
            "clientInfo": {
                "name": "relay",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });

        let init_result = match call_while_draining(
            &rpc,
            "initialize",
            init_params,
            HANDSHAKE_TIMEOUT,
            Some(stop),
            None,
        ) {
            Ok(res) => res,
            Err(CallAbort::Stopped) => {
                rpc.close();
                return Err(AcquireError::Stopped);
            }
            Err(CallAbort::Rpc(err)) => {
                rpc.close();
                return Err(AcquireError::Failed(classify_rpc_error(
                    err,
                    "Antigravity handshake failed.",
                )));
            }
        };

        let proto = init_result.get("protocolVersion").and_then(Value::as_u64);
        if proto != Some(PROTOCOL_VERSION) {
            rpc.close();
            return Err(AcquireError::Failed(Failure {
                class: FailureClass::Provider,
                text: format!(
                    "Antigravity answered with unsupported ACP protocol version ({}).",
                    proto.map_or_else(|| "missing".to_owned(), |v| v.to_string())
                ),
                resets_at: None,
            }));
        }

        let handshake = parse_handshake(&init_result);
        // The handshake's answer is what `capabilities()` says about images from now on; when
        // that changes, whoever holds this provider is told (no lock of the provider is held).
        let said = if handshake.prompt_image {
            IMAGES_YES
        } else {
            IMAGES_NO
        };
        let before = self.prompt_image.swap(said, Ordering::AcqRel);
        if (before == IMAGES_NO) != (said == IMAGES_NO) {
            let notify = self
                .capabilities_changed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(notify) = notify {
                notify();
            }
        }
        let mut session_state = SessionState {
            handshake,
            ..SessionState::default()
        };
        update_modes_and_models(&mut session_state, &init_result, false);

        Ok(Arc::new(ProcessHandle {
            rpc,
            full_access,
            folder: folder.to_path_buf(),
            state: Mutex::new(session_state),
        }))
    }

    /// The agent's conversations whose folder is `folder`, newest first, at most `limit`.
    fn listed_in(&self, folder: &Path, limit: usize) -> Option<Vec<Listed>> {
        if self
            .shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutting_down
        {
            return None;
        }
        agy_acp::list(
            &self.exe,
            self.env.clone(),
            &|row| is_session_id(&row.id) && external::same_folder(&row.folder, folder),
            limit,
        )
    }

    fn reset_process(
        &self,
        thread_id: &str,
        handle: &Arc<ProcessHandle>,
        guard: &mut TurnSlotGuard,
    ) {
        guard.invalidate();
        if let Some(removed) = self.shared.remove_if_same(thread_id, handle) {
            removed.close();
        } else {
            handle.close();
        }
    }

    fn fail_rpc(
        &self,
        thread_id: &str,
        handle: &Arc<ProcessHandle>,
        guard: &mut TurnSlotGuard,
        err: RpcError,
        fallback: &str,
    ) -> TurnEnd {
        match err {
            RpcError::Server {
                code,
                message,
                data,
            } => TurnEnd::Failed(classify_server_error(
                code,
                &message,
                data.as_ref(),
                fallback,
            )),
            // A write the turn's Stop cut short leaves a message that may still be written: the
            // process is not used again.
            RpcError::Closed(_) | RpcError::Io(_) | RpcError::Timeout(_) | RpcError::Stopped => {
                self.reset_process(thread_id, handle, guard);
                TurnEnd::Failed(Failure {
                    class: FailureClass::Transport,
                    text: TRANSPORT_ENDED_TEXT.to_owned(),
                    resets_at: None,
                })
            }
        }
    }
}

impl Drop for AntigravityProvider {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Provider for AntigravityProvider {
    fn on_capabilities_changed(&self, notify: CapabilitiesChanged) {
        *self
            .capabilities_changed
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    /// What `agy usage` said last; nothing until it was asked to run ([`Provider::refresh_limits`]).
    fn limits(&self) -> Option<Limits> {
        Some(self.usage.entry())
    }

    fn refresh_limits(&self) {
        self.usage.refresh();
    }

    fn on_limits_changed(&self, notify: LimitsChanged) {
        self.usage.set_notify(notify);
    }

    fn capabilities(&self) -> Capabilities {
        // Offered until a handshake says prompts take no images (and again once a later one says
        // they do): a turn that carries images on a process that said no fails with a sentence.
        let images = self.prompt_image.load(Ordering::Acquire) != IMAGES_NO;
        Capabilities {
            agent: Agent::Antigravity,
            access: vec![
                AccessOffer {
                    mode: AccessMode::Read,
                    by: Enforcer::PlanMode,
                },
                AccessOffer {
                    mode: AccessMode::Ask,
                    by: Enforcer::Prompts,
                },
                AccessOffer {
                    mode: AccessMode::Edit,
                    by: Enforcer::Prompts,
                },
                AccessOffer {
                    mode: AccessMode::Auto,
                    by: Enforcer::Classifier,
                },
                AccessOffer {
                    mode: AccessMode::Full,
                    by: Enforcer::None,
                },
            ],
            images,
            image_max_bytes: if images {
                ANTIGRAVITY_IMAGE_MAX_BYTES
            } else {
                0
            },
            questions: true,
            interrupt: true,
            steer: false,
            resume: true,
            import: true,
            accounts: false,
        }
    }

    /// Read with an `agy acp` of its own, started in an empty folder and ended at once: the
    /// processes holding threads are not asked.
    fn external_sessions(
        &self,
        folder: &Path,
        limit: usize,
    ) -> Result<Vec<ExternalSession>, String> {
        let listed = self
            .listed_in(folder, limit)
            .ok_or_else(|| LIST_FAILED_TEXT.to_owned())?;
        let mut sessions = external::of_folder(listed, folder, now_ms());
        external::newest_first(&mut sessions, limit);
        Ok(sessions)
    }

    fn external_session(
        &self,
        folder: &Path,
        native_id: &str,
        account_id: Option<&str>,
    ) -> Result<Option<ExternalSession>, String> {
        if account_id.is_some() || !is_session_id(native_id) {
            return Ok(None);
        }
        let listed = self
            .listed_in(folder, usize::MAX)
            .ok_or_else(|| LIST_FAILED_TEXT.to_owned())?;
        let found = listed
            .into_iter()
            .filter(|row| row.id == native_id)
            .collect();
        Ok(external::of_folder(found, folder, now_ms()).pop())
    }

    fn external_messages(
        &self,
        folder: &Path,
        native_id: &str,
        account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ExternalMessage>, String> {
        // Read only when the agent's own list puts it in this folder.
        if self
            .external_session(folder, native_id, account_id)?
            .is_none()
        {
            return Err(NOT_IN_FOLDER_TEXT.to_owned());
        }
        let said = agy_acp::transcript_last(
            &self.exe,
            self.env.clone(),
            native_id,
            limit,
            external::IMPORT_MESSAGE_CHARS,
        )
        .ok_or_else(|| READ_FAILED_TEXT.to_owned())?;
        // The transcript names no time for its messages (nor the listing a start): an imported
        // thread is created and last active at the listing's last change, and its messages take
        // that time (`engine::external::import_times`).
        Ok(said
            .into_iter()
            .map(|(role, text)| ExternalMessage {
                from_owner: role == "user",
                text,
                at: None,
            })
            .collect())
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        let args = vec!["models".to_owned()];
        let cwd = std::env::temp_dir();
        let Ok(mut child) = spawn_piped(&self.exe, &args, &cwd, self.env.clone()) else {
            return Vec::new();
        };
        drop(child.stdin.take());
        let Some(mut stdout) = child.stdout.take() else {
            end(&mut child);
            return Vec::new();
        };
        let stderr = child.stderr.take();

        let out_handle = thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        });
        let err_handle = stderr.map(|mut err| {
            thread::spawn(move || {
                let mut sink = [0u8; 4096];
                while matches!(err.read(&mut sink), Ok(n) if n > 0) {}
            })
        });

        let deadline = Instant::now() + MODELS_TIMEOUT;
        let success = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) => {
                    let shutting_down = self
                        .shared
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .shutting_down;
                    if shutting_down || Instant::now() >= deadline {
                        end(&mut child);
                        break false;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => {
                    end(&mut child);
                    break false;
                }
            }
        };

        let stdout_text = out_handle.join().unwrap_or_default();
        if let Some(h) = err_handle {
            let _ = h.join();
        }
        if !success {
            return Vec::new();
        }
        parse_models(&stdout_text)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if stop.is_set() {
            return TurnEnd::Interrupted;
        }
        // Every write this turn makes to its `agy acp` stops waiting at Stop.
        let _writes = stop_cuts_writes(stop);

        if request.options.access == AccessMode::Refuse {
            return TurnEnd::Failed(Failure {
                class: FailureClass::Validation,
                text: "Antigravity does not support refuse access mode.".to_owned(),
                resets_at: None,
            });
        }

        let need_full = request.options.access == AccessMode::Full;
        let (handle, mut slot_guard) =
            match self.acquire_process(&request.thread.id, &request.folder, need_full, stop) {
                Ok(pair) => pair,
                Err(AcquireError::Stopped) => return TurnEnd::Interrupted,
                Err(AcquireError::Failed(failure)) => return TurnEnd::Failed(failure),
            };

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        // A process whose handshake said its prompts take no images gets no turn that carries
        // some: it fails here, before anything is sent for it, and the images stay with the
        // message.
        if !request.files.is_empty() {
            let takes_images = handle
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .handshake
                .prompt_image;
            if !takes_images {
                return TurnEnd::Failed(no_images_failure());
            }
        }

        let folder = request.folder.to_string_lossy().into_owned();
        let existing_native = request
            .thread
            .native_id
            .as_deref()
            .filter(|s| !s.is_empty());

        // 1. Ensure this process holds the thread's session (`session/new` or `session/resume`).
        let (session_id, handshake) = {
            let st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.session_id.clone(), st.handshake.clone())
        };

        let session_id = match (existing_native, session_id) {
            (Some(want), Some(held)) if held == want => held,
            (Some(want), _) => {
                let params = json!({
                    "sessionId": want,
                    "cwd": folder,
                    "mcpServers": tool_servers(request),
                });
                let use_load_directly = !handshake.can_resume_session && handshake.can_load_session;
                let primary_method = if use_load_directly {
                    "session/load"
                } else {
                    "session/resume"
                };
                let mut mode_seen: Option<String> = None;
                let opened = match call_while_draining(
                    &handle.rpc,
                    primary_method,
                    params.clone(),
                    SESSION_TIMEOUT,
                    Some(stop),
                    Some(&mut mode_seen),
                ) {
                    Err(CallAbort::Rpc(RpcError::Server { code, .. }))
                        if !use_load_directly
                            && code == METHOD_NOT_FOUND
                            && handshake.can_load_session =>
                    {
                        call_while_draining(
                            &handle.rpc,
                            "session/load",
                            params,
                            SESSION_TIMEOUT,
                            Some(stop),
                            Some(&mut mode_seen),
                        )
                    }
                    other => other,
                };
                let result = match opened {
                    Ok(res) => res,
                    Err(CallAbort::Stopped) => {
                        self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                        return TurnEnd::Interrupted;
                    }
                    Err(CallAbort::Rpc(err)) => {
                        return self.fail_rpc(
                            &request.thread.id,
                            &handle,
                            &mut slot_guard,
                            err,
                            "Antigravity could not resume this session.",
                        );
                    }
                };
                let id = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(want)
                    .to_owned();
                let mut st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
                st.session_id = Some(id.clone());
                // What a resumed session reports is its current mode, not its ask mode.
                st.ask_mode = None;
                update_modes_and_models(&mut st, &result, true);
                if let Some(m) = mode_seen {
                    st.current_mode = Some(m);
                }
                id
            }
            (None, _) => {
                let params = json!({
                    "cwd": folder,
                    "mcpServers": tool_servers(request),
                });
                let mut mode_seen: Option<String> = None;
                let result = match call_while_draining(
                    &handle.rpc,
                    "session/new",
                    params,
                    SESSION_TIMEOUT,
                    Some(stop),
                    Some(&mut mode_seen),
                ) {
                    Ok(res) => res,
                    Err(CallAbort::Stopped) => {
                        self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                        return TurnEnd::Interrupted;
                    }
                    Err(CallAbort::Rpc(err)) => {
                        return self.fail_rpc(
                            &request.thread.id,
                            &handle,
                            &mut slot_guard,
                            err,
                            "Antigravity could not start a new session.",
                        );
                    }
                };
                let Some(id) = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    return TurnEnd::Failed(Failure {
                        class: FailureClass::Provider,
                        text: "Antigravity did not return a session id.".to_owned(),
                        resets_at: None,
                    });
                };
                let id = id.to_owned();
                // The model a new session starts on is the agent's own choice: none was named yet.
                let own_model;
                {
                    let mut st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.session_id = Some(id.clone());
                    update_modes_and_models(&mut st, &result, true);
                    own_model = st.current_model.clone();
                    // The mode a new session starts in stands for `ask` only when the agent's own
                    // list says it is its asking mode ([`asking_mode`]); else the one it marks as
                    // default is taken below, or none.
                    let starting = st.current_mode.clone().or_else(|| mode_seen.clone());
                    st.ask_mode =
                        starting.filter(|mode| asking_mode(mode, st.default_mode.as_deref()));
                    if let Some(m) = mode_seen {
                        st.current_mode = Some(m);
                    }
                }
                sink.event(ProviderEvent::NativeId(id.clone()));
                if let Some(model) = own_model {
                    sink.event(ProviderEvent::DefaultModel(model));
                }
                id
            }
        };

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        // 2. Mode: the ask mode comes from the thread's record; a thread without one (made
        // before the record existed) takes the mode the agent marks as default.
        let recorded_ask = request.native_record.as_deref().and_then(parse_ask_mode);
        let ask_mode = {
            let mut st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
            let marked = st
                .default_mode
                .clone()
                .filter(|mode| asking_mode(mode, Some(mode)));
            let ask = recorded_ask
                .clone()
                .or_else(|| st.ask_mode.clone())
                .or(marked);
            st.ask_mode.clone_from(&ask);
            ask
        };
        if recorded_ask.is_none()
            && let Some(mode) = ask_mode.as_deref()
        {
            sink.event(ProviderEvent::NativeRecord(ask_mode_record(mode)));
        }
        let Some(mode_id) = target_mode_id(request.options.access, ask_mode.as_deref()) else {
            return TurnEnd::Failed(Failure {
                class: FailureClass::Provider,
                text: UNKNOWN_ASK_MODE_TEXT.to_owned(),
                resets_at: None,
            });
        };

        // Before every prompt the session is put in the turn's mode, and what the agent reports
        // back must be that mode. Notifications left from before are read first so they are not
        // taken for the answer; what they say is still the mode the agent was last in.
        let mut stale_mode: Option<String> = None;
        drain_setup_queue(&handle.rpc, Some(&mut stale_mode));
        let reported_before = {
            let mut st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = stale_mode {
                st.current_mode = Some(m);
            }
            st.current_mode.clone()
        };
        let mut mode_seen: Option<String> = None;
        let params = json!({
            "sessionId": session_id,
            "modeId": mode_id,
        });
        match call_while_draining(
            &handle.rpc,
            "session/set_mode",
            params,
            SESSION_TIMEOUT,
            Some(stop),
            Some(&mut mode_seen),
        ) {
            Ok(_) => {
                let seen = match mode_seen {
                    Some(seen) => Some(seen),
                    // The agent last said it is in that mode, and may say nothing when it stays.
                    None if reported_before.as_deref() == Some(mode_id.as_str()) => {
                        Some(mode_id.clone())
                    }
                    // Otherwise its notice is waited for once more.
                    None => match wait_for_mode_notice(&handle.rpc, MODE_NOTICE_WAIT, stop) {
                        Ok(seen) => seen,
                        Err(CallAbort::Stopped) => {
                            self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                            return TurnEnd::Interrupted;
                        }
                        Err(CallAbort::Rpc(err)) => {
                            return self.fail_rpc(
                                &request.thread.id,
                                &handle,
                                &mut slot_guard,
                                err,
                                "Antigravity refused the requested access mode.",
                            );
                        }
                    },
                };
                let mut st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
                match seen {
                    Some(seen) if seen == mode_id => st.current_mode = Some(seen),
                    Some(seen) => {
                        st.current_mode = Some(seen);
                        return TurnEnd::Failed(mode_mismatch());
                    }
                    None => {
                        return TurnEnd::Failed(Failure {
                            class: FailureClass::Provider,
                            text: MODE_UNCONFIRMED_TEXT.to_owned(),
                            resets_at: None,
                        });
                    }
                }
            }
            Err(CallAbort::Stopped) => {
                self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                return TurnEnd::Interrupted;
            }
            Err(CallAbort::Rpc(err)) => {
                return self.fail_rpc(
                    &request.thread.id,
                    &handle,
                    &mut slot_guard,
                    err,
                    "Antigravity refused the requested access mode.",
                );
            }
        }

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        // 3. Model: switch with `session/set_model` only when set and different from current model.
        let requested_model = request
            .options
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| request.thread.model.as_deref().filter(|s| !s.is_empty()));
        let requested_effort = request
            .options
            .effort
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| request.thread.effort.as_deref().filter(|s| !s.is_empty()));

        let model_to_set = if let Some(raw_model) = requested_model {
            let st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
            let resolved = resolve_model_variant(raw_model, requested_effort, &st.available_models);
            if st.current_model.as_deref() == Some(resolved.as_str()) {
                None
            } else {
                Some(resolved)
            }
        } else {
            None
        };
        if let Some(model_id) = model_to_set {
            let params = json!({
                "sessionId": session_id,
                "modelId": model_id,
            });
            match call_while_draining(
                &handle.rpc,
                "session/set_model",
                params,
                SESSION_TIMEOUT,
                Some(stop),
                None,
            ) {
                Ok(_) => {
                    let mut st = handle.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.current_model = Some(model_id);
                }
                Err(CallAbort::Stopped) => {
                    self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                    return TurnEnd::Interrupted;
                }
                Err(CallAbort::Rpc(err)) => {
                    return self.fail_rpc(
                        &request.thread.id,
                        &handle,
                        &mut slot_guard,
                        err,
                        "Antigravity refused the requested model.",
                    );
                }
            }
        }

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        // 4. Build prompt blocks: owner's text unchanged, plus image blocks when allowed.
        let blocks =
            match build_prompt_blocks(&request.text, &request.files, handshake.prompt_image) {
                Ok(blocks) => blocks,
                Err(failure) => return TurnEnd::Failed(failure),
            };

        // Drain any trailing setup notifications (e.g. available_commands_update / current_mode_update)
        // before sending `session/prompt`.
        let mut pre_mode: Option<String> = None;
        drain_setup_queue(&handle.rpc, Some(&mut pre_mode));
        if let Some(m) = pre_mode {
            let mismatch = m != mode_id;
            handle
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_mode = Some(m);
            if mismatch {
                return TurnEnd::Failed(mode_mismatch());
            }
        }

        let prompt_params = json!({
            "sessionId": session_id,
            "prompt": blocks,
        });
        let mut prompt_pending = match handle.rpc.start_request("session/prompt", prompt_params) {
            Ok(pending) => pending,
            Err(RpcError::Stopped) => {
                self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                return TurnEnd::Interrupted;
            }
            Err(err) => {
                return self.fail_rpc(
                    &request.thread.id,
                    &handle,
                    &mut slot_guard,
                    err,
                    "Antigravity could not start the turn.",
                );
            }
        };

        // 5-9. Stream updates and handle agent requests until `session/prompt` answers.
        let mut turn_state = TurnState::new(session_id.clone(), request);
        let mut cancel_deadline: Option<Instant> = None;

        let end_result = loop {
            if stop.is_set() && cancel_deadline.is_none() {
                cancel_deadline = Some(Instant::now() + self.cancel_timeout);
                turn_state.cancel_all_prompts(&handle.rpc);
                let _ = handle
                    .rpc
                    .notify("session/cancel", json!({ "sessionId": session_id }));
            }

            if let Some(deadline) = cancel_deadline
                && Instant::now() >= deadline
            {
                self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                break TurnEnd::Interrupted;
            }

            turn_state.poll_prompts(&handle.rpc, stop.is_set());

            if let Some(prompt_result) = prompt_pending.try_recv() {
                // Drain every notification queued before the prompt response so nothing is lost.
                drain_turn_notifications(&handle.rpc, &mut turn_state, sink);
                break self.finish_prompt_result(
                    &request.thread.id,
                    &handle,
                    &mut slot_guard,
                    &mut turn_state,
                    sink,
                    prompt_result,
                    cancel_deadline.is_some(),
                );
            }

            let wait = match cancel_deadline {
                Some(deadline) => deadline
                    .saturating_duration_since(Instant::now())
                    .min(LOOP_POLL),
                None => LOOP_POLL,
            };

            match handle.rpc.next(wait) {
                Incoming::Notification { method, params } => {
                    turn_state.handle_notification(&method, &params, sink);
                }
                Incoming::Request { id, method, params } => {
                    turn_state.handle_request(
                        id,
                        &method,
                        &params,
                        &handle.rpc,
                        sink,
                        stop.is_set(),
                    );
                }
                Incoming::Closed(_) => {
                    // If the prompt response arrived right before EOF, honor it.
                    if let Some(Ok(result)) = prompt_pending.try_recv() {
                        self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                        break self.finish_prompt_result(
                            &request.thread.id,
                            &handle,
                            &mut slot_guard,
                            &mut turn_state,
                            sink,
                            Ok(result),
                            cancel_deadline.is_some(),
                        );
                    }
                    self.reset_process(&request.thread.id, &handle, &mut slot_guard);
                    break if cancel_deadline.is_some() {
                        TurnEnd::Interrupted
                    } else {
                        TurnEnd::Failed(Failure {
                            class: FailureClass::Transport,
                            text: TRANSPORT_ENDED_TEXT.to_owned(),
                            resets_at: None,
                        })
                    };
                }
                Incoming::Timeout => {}
            }
        };

        // Propagate any mid-turn mode change reported by the agent.
        if let Some(mode) = turn_state.latest_mode {
            handle
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_mode = Some(mode);
        }

        end_result
    }

    /// Ends the `agy acp` process holding a removed thread's session now, rather than at the idle
    /// limit. Ending it signals its whole process group.
    fn forget_thread(&self, native_id: &str) {
        let held: Vec<(String, Arc<ProcessHandle>)> = {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .threads
                .iter()
                .map(|(tid, slot)| (tid.clone(), Arc::clone(&slot.handle)))
                .collect()
        };
        for (thread_id, handle) in held {
            let holds = handle
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_id
                .as_deref()
                == Some(native_id);
            if holds && let Some(removed) = self.shared.remove_if_same(&thread_id, &handle) {
                removed.close();
            }
        }
    }

    fn shutdown(&self) {
        self.usage.shutdown();
        let handles: Vec<Arc<ProcessHandle>> = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutting_down = true;
            self.shared.cv.notify_all();
            state.threads.drain().map(|(_, slot)| slot.handle).collect()
        };
        for handle in handles {
            handle.close();
        }
        let current = thread::current().id();
        if let Some(handle) = self.reaper.lock().unwrap_or_else(|e| e.into_inner()).take()
            && handle.thread().id() != current
        {
            let _ = handle.join();
        }
    }
}

impl AntigravityProvider {
    #[allow(clippy::too_many_arguments)]
    fn finish_prompt_result(
        &self,
        thread_id: &str,
        handle: &Arc<ProcessHandle>,
        guard: &mut TurnSlotGuard,
        turn_state: &mut TurnState,
        sink: &dyn Sink,
        result: Result<Value, RpcError>,
        cancelling: bool,
    ) -> TurnEnd {
        turn_state.cancel_all_prompts(&handle.rpc);
        match result {
            Ok(val) => {
                if let Some(usage) = merge_prompt_usage(&turn_state.last_usage, &val["usage"]) {
                    turn_state.last_usage = usage.clone();
                    sink.event(ProviderEvent::Usage(usage));
                }
                match val["stopReason"].as_str().unwrap_or_default() {
                    "end_turn" => {
                        turn_state.close_text_items(sink);
                        TurnEnd::Completed
                    }
                    "cancelled" => TurnEnd::Interrupted,
                    reason => TurnEnd::Failed(Failure {
                        class: FailureClass::Provider,
                        text: stop_reason_text(reason),
                        resets_at: None,
                    }),
                }
            }
            Err(RpcError::Closed(_)) if cancelling => {
                self.reset_process(thread_id, handle, guard);
                TurnEnd::Interrupted
            }
            Err(err) => self.fail_rpc(thread_id, handle, guard, err, "The turn failed."),
        }
    }
}

enum AcquireError {
    Stopped,
    Failed(Failure),
}

enum CallAbort {
    Stopped,
    Rpc(RpcError),
}

fn idle_reaper_loop(shared: Arc<ProviderShared>) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.shutting_down {
            return;
        }
        let now = Instant::now();
        let mut expired_keys = Vec::new();
        let mut earliest: Option<Instant> = None;

        for (tid, slot) in &state.threads {
            if slot.active {
                continue;
            }
            let idle_since = slot.idle_since.unwrap_or(now);
            let deadline = idle_since + shared.idle_timeout;
            if now >= deadline {
                expired_keys.push(tid.clone());
            } else {
                earliest = Some(match earliest {
                    Some(prev) => prev.min(deadline),
                    None => deadline,
                });
            }
        }

        if !expired_keys.is_empty() {
            let removed: Vec<Arc<ProcessHandle>> = expired_keys
                .into_iter()
                .filter_map(|k| state.threads.remove(&k).map(|s| s.handle))
                .collect();
            drop(state);
            for handle in removed {
                handle.close();
            }
            state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }

        state = match earliest {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                let (next_state, _) = shared
                    .cv
                    .wait_timeout(state, wait)
                    .unwrap_or_else(|e| e.into_inner());
                next_state
            }
            None => shared.cv.wait(state).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

/// Sends a setup/control RPC request and drains incoming notifications and unexpected server
/// requests while waiting for its response so the reader queue never stalls.
fn call_while_draining(
    rpc: &RpcClient,
    method: &str,
    params: Value,
    timeout: Duration,
    stop: Option<&Stop>,
    mut latest_mode: Option<&mut Option<String>>,
) -> Result<Value, CallAbort> {
    let mut pending = rpc.start_request(method, params).map_err(|err| match err {
        RpcError::Stopped => CallAbort::Stopped,
        other => CallAbort::Rpc(other),
    })?;
    let deadline = Instant::now() + timeout;

    loop {
        if stop.is_some_and(Stop::is_set) {
            return Err(CallAbort::Stopped);
        }
        if let Some(res) = pending.try_recv() {
            drain_setup_queue(rpc, latest_mode.as_deref_mut());
            return res.map_err(CallAbort::Rpc);
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            if let Some(res) = pending.try_recv() {
                drain_setup_queue(rpc, latest_mode.as_deref_mut());
                return res.map_err(CallAbort::Rpc);
            }
            return Err(CallAbort::Rpc(RpcError::Timeout(method.to_owned())));
        };
        match rpc.next(remaining.min(LOOP_POLL)) {
            Incoming::Notification { method, params } => {
                if let Some(mode_slot) = latest_mode.as_deref_mut()
                    && method == "session/update"
                    && let Some(mode) = extract_current_mode_update(&params["update"])
                {
                    *mode_slot = Some(mode);
                }
            }
            Incoming::Request { id, method, .. } => {
                let _ = rpc.respond_error(
                    id,
                    METHOD_NOT_FOUND,
                    &format!("{method} is not supported by this client."),
                );
            }
            Incoming::Closed(reason) => {
                if let Some(res) = pending.try_recv() {
                    return res.map_err(CallAbort::Rpc);
                }
                return Err(CallAbort::Rpc(RpcError::Closed(reason)));
            }
            Incoming::Timeout => {}
        }
    }
}

fn drain_setup_queue(rpc: &RpcClient, mut latest_mode: Option<&mut Option<String>>) {
    loop {
        match rpc.next(Duration::ZERO) {
            Incoming::Notification { method, params } => {
                if let Some(mode_slot) = latest_mode.as_deref_mut()
                    && method == "session/update"
                    && let Some(mode) = extract_current_mode_update(&params["update"])
                {
                    *mode_slot = Some(mode);
                }
            }
            Incoming::Request { id, method, .. } => {
                let _ = rpc.respond_error(
                    id,
                    METHOD_NOT_FOUND,
                    &format!("{method} is not supported by this client."),
                );
            }
            Incoming::Timeout | Incoming::Closed(_) => return,
        }
    }
}

fn drain_turn_notifications(rpc: &RpcClient, state: &mut TurnState, sink: &dyn Sink) {
    loop {
        match rpc.next(Duration::ZERO) {
            Incoming::Notification { method, params } => {
                state.handle_notification(&method, &params, sink);
            }
            Incoming::Request { id, method, .. } => {
                respond_cancelled_request(rpc, id, &method);
            }
            Incoming::Timeout | Incoming::Closed(_) => return,
        }
    }
}

fn extract_current_mode_update(update: &Value) -> Option<String> {
    if update["sessionUpdate"].as_str() == Some("current_mode_update") {
        update["currentModeId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    } else {
        None
    }
}

fn parse_handshake(init_result: &Value) -> HandshakeInfo {
    let caps = &init_result["agentCapabilities"];
    let prompt_image = caps
        .pointer("/promptCapabilities/image")
        .or_else(|| caps.pointer("/prompt_capabilities/image"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let can_load_session = caps["loadSession"].as_bool() == Some(true)
        || caps["load_session"].as_bool() == Some(true)
        || caps
            .pointer("/sessionCapabilities/load")
            .is_some_and(|v| !v.is_null())
        || caps
            .pointer("/session_capabilities/load")
            .is_some_and(|v| !v.is_null());
    let can_resume_session = caps
        .pointer("/sessionCapabilities/resume")
        .is_some_and(|v| !v.is_null())
        || caps
            .pointer("/session_capabilities/resume")
            .is_some_and(|v| !v.is_null());
    HandshakeInfo {
        prompt_image,
        can_load_session,
        can_resume_session,
    }
}

fn update_modes_and_models(state: &mut SessionState, payload: &Value, is_session_open: bool) {
    let mode_from_modes = payload
        .pointer("/modes/currentModeId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mode_from_config = payload["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|opt| opt["category"].as_str() == Some("mode") || opt["id"].as_str() == Some("mode"))
        .and_then(|opt| opt["currentValue"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let detected_mode = mode_from_modes.or(mode_from_config);

    if let Some(modes) = payload
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
    {
        state.available_modes = modes
            .iter()
            .filter_map(|m| {
                m["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .collect();
        state.default_mode = marked_default_mode(modes);
    } else if is_session_open {
        state.default_mode = None;
    }

    if is_session_open {
        state.current_mode = detected_mode;
    } else if let Some(m) = detected_mode {
        state.current_mode = Some(m);
    }

    if let Some(models) = payload
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
    {
        state.available_models = models
            .iter()
            .filter_map(|m| {
                m["modelId"]
                    .as_str()
                    .or_else(|| m["id"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .collect();
    }

    let current_model = payload
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if is_session_open {
        state.current_model = current_model;
    } else if let Some(m) = current_model {
        state.current_model = Some(m);
    }
}

/// The mode a turn must run in; `None` when the turn asks for `ask` (or `full`) and the ask mode
/// is not known.
fn target_mode_id(access: AccessMode, ask_mode: Option<&str>) -> Option<String> {
    match access {
        AccessMode::Read => Some("plan".to_owned()),
        AccessMode::Edit => Some("accept-edits".to_owned()),
        AccessMode::Auto => Some("auto".to_owned()),
        AccessMode::Ask | AccessMode::Full => ask_mode.map(str::to_owned),
        AccessMode::Refuse => None,
    }
}

/// The mode the agent marks as its default among `availableModes`: one flagged as default, or
/// else the one whose id is `default`.
fn marked_default_mode(modes: &[Value]) -> Option<String> {
    let id = |m: &Value| {
        m["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    modes
        .iter()
        .find(|m| m["isDefault"] == true || m["default"] == true)
        .and_then(id)
        .or_else(|| modes.iter().filter_map(id).find(|mode| mode == "default"))
}

/// Whether `mode` is the agent's asking mode by its own word: the mode it marks as its default
/// (`default_mode`, as [`marked_default_mode`] reads it), and none Relay sets for another access.
fn asking_mode(mode: &str, default_mode: Option<&str>) -> bool {
    default_mode == Some(mode) && !NOT_ASKING_MODES.contains(&mode)
}

/// Waits up to `wait` for the agent to say which mode it is in (`current_mode_update`), answering
/// any request of its own meanwhile as [`drain_setup_queue`] does. `None` when it said nothing.
fn wait_for_mode_notice(
    rpc: &RpcClient,
    wait: Duration,
    stop: &Stop,
) -> Result<Option<String>, CallAbort> {
    let deadline = Instant::now() + wait;
    loop {
        if stop.is_set() {
            return Err(CallAbort::Stopped);
        }
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        match rpc.next(left.min(LOOP_POLL)) {
            Incoming::Notification { method, params } => {
                if method == "session/update"
                    && let Some(mode) = extract_current_mode_update(&params["update"])
                {
                    return Ok(Some(mode));
                }
            }
            Incoming::Request { id, method, .. } => {
                let _ = rpc.respond_error(
                    id,
                    METHOD_NOT_FOUND,
                    &format!("{method} is not supported by this client."),
                );
            }
            Incoming::Closed(reason) => return Err(CallAbort::Rpc(RpcError::Closed(reason))),
            Incoming::Timeout => {}
        }
    }
}

/// The provider's record kept with the thread: the mode that stands for `ask`.
fn ask_mode_record(mode: &str) -> String {
    json!({ "askMode": mode }).to_string()
}

fn parse_ask_mode(record: &str) -> Option<String> {
    serde_json::from_str::<Value>(record)
        .ok()?
        .get("askMode")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn mode_mismatch() -> Failure {
    Failure {
        class: FailureClass::Provider,
        text: MODE_MISMATCH_TEXT.to_owned(),
        resets_at: None,
    }
}

fn resolve_model_variant(model: &str, effort: Option<&str>, available_models: &[String]) -> String {
    let Some(effort) = effort.filter(|e| EFFORT_ORDER.contains(e)) else {
        return model.to_owned();
    };
    let desired_suffix = format!("-{effort}");
    if model.ends_with(&desired_suffix) {
        return model.to_owned();
    }
    let stem = split_effort_suffix(model)
        .map(|(stem, _)| stem)
        .unwrap_or(model);
    let candidate = format!("{stem}-{effort}");
    if available_models.iter().any(|m| m == &candidate) {
        candidate
    } else {
        model.to_owned()
    }
}

/// A turn with images on a process whose handshake said its prompts take none: the sentence the
/// engine gives for an agent that takes no images.
fn no_images_failure() -> Failure {
    Failure {
        class: FailureClass::Provider,
        text: crate::images::no_images_text(Agent::Antigravity),
        resets_at: None,
    }
}

fn build_prompt_blocks(
    text: &str,
    files: &[TurnFile],
    images_allowed: bool,
) -> Result<Vec<Value>, Failure> {
    let mut blocks = Vec::with_capacity(1 + files.len());
    blocks.push(json!({ "type": "text", "text": text }));

    if files.is_empty() {
        return Ok(blocks);
    }
    if !images_allowed {
        return Err(no_images_failure());
    }

    for file in files {
        let mime = resolve_image_mime(file).ok_or_else(|| Failure {
            class: FailureClass::Validation,
            text: format!(
                "Antigravity only accepts image attachments, not `{}`.",
                if file.mime.is_empty() {
                    file.name.as_str()
                } else {
                    file.mime.as_str()
                }
            ),
            resets_at: None,
        })?;
        let bytes =
            crate::images::read_stored(&file.path, ANTIGRAVITY_IMAGE_MAX_BYTES).map_err(|err| {
                Failure {
                    class: FailureClass::Validation,
                    text: format!("Could not read attachment `{}`: {err}", file.name),
                    resets_at: None,
                }
            })?;
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        blocks.push(json!({
            "type": "image",
            "mimeType": mime,
            "data": data,
        }));
    }

    Ok(blocks)
}

fn resolve_image_mime(file: &TurnFile) -> Option<String> {
    let mime = file.mime.trim();
    if !mime.is_empty() {
        return mime.starts_with("image/").then(|| mime.to_owned());
    }
    let ext = file
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)?;
    Some(
        match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => return None,
        }
        .to_owned(),
    )
}

fn respond_cancelled_request(rpc: &RpcClient, id: Value, method: &str) {
    match method {
        "session/request_permission" => {
            let _ = rpc.respond(id, json!({ "outcome": { "outcome": "cancelled" } }));
        }
        "elicitation/create" => {
            let _ = rpc.respond(id, json!({ "action": "cancel" }));
        }
        _ => {
            let _ = rpc.respond_error(
                id,
                METHOD_NOT_FOUND,
                &format!("{method} is not supported by this client."),
            );
        }
    }
}

struct ActiveText {
    key: String,
    /// Kept up to what the engine keeps of an item; `cut` says something was left out.
    text: String,
    cut: bool,
    message_id: Option<String>,
}

struct ToolCallState {
    key: String,
    tool: ToolKind,
    title: String,
    input: Option<String>,
    /// Kept up to what the engine keeps of a tool's output; `output_cut` says it was cut.
    output: Option<String>,
    output_cut: bool,
    diffs: Vec<FileDiff>,
    status: ItemStatus,
    raw_input: Value,
    locations: Value,
}

impl ToolCallState {
    fn to_item_kind(&self) -> ItemKind {
        ItemKind::ToolCall {
            tool: self.tool,
            title: self.title.clone(),
            input: self.input.clone(),
            output: self.output.clone(),
            truncated: self.output_cut,
            exit_code: None,
            diffs: self.diffs.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SimpleFieldType {
    String,
    Boolean,
    Integer,
    Number,
}

enum PendingPrompt {
    Permission {
        rpc_id: Value,
        rx: ReplyReceiver<ApprovalAnswer>,
    },
    Elicitation {
        rpc_id: Value,
        field_name: String,
        field_type: SimpleFieldType,
        /// Maps displayed choice label back to the schema's `const` value when `oneOf` was used.
        one_of: Vec<(String, Value)>,
        rx: ReplyReceiver<String>,
    },
}

impl PendingPrompt {
    fn send_cancel(self, rpc: &RpcClient) {
        match self {
            PendingPrompt::Permission { rpc_id, .. } => {
                let _ = rpc.respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } }));
            }
            PendingPrompt::Elicitation { rpc_id, .. } => {
                let _ = rpc.respond(rpc_id, json!({ "action": "cancel" }));
            }
        }
    }
}

struct TurnState {
    session_id: String,
    /// The project's folder, which a relative path in a tool call is taken from.
    folder: PathBuf,
    next_msg_seq: u64,
    next_thought_seq: u64,
    active_message: Option<ActiveText>,
    active_thought: Option<ActiveText>,
    tool_calls: HashMap<String, ToolCallState>,
    plan_started: bool,
    pending_prompts: Vec<PendingPrompt>,
    last_usage: TurnUsage,
    latest_mode: Option<String>,
    /// The session has Relay's own tool server.
    has_own_tools: bool,
}

impl TurnState {
    fn new(session_id: String, request: &TurnRequest) -> Self {
        Self {
            session_id,
            folder: request.folder.clone(),
            has_own_tools: request.agents.is_some(),
            next_msg_seq: 0,
            next_thought_seq: 0,
            active_message: None,
            active_thought: None,
            tool_calls: HashMap::new(),
            plan_started: false,
            pending_prompts: Vec::new(),
            last_usage: TurnUsage {
                input_tokens: None,
                output_tokens: None,
                context_used: None,
                context_size: None,
            },
            latest_mode: None,
        }
    }

    fn close_message(&mut self, sink: &dyn Sink) {
        if let Some(active) = self.active_message.take() {
            sink.event(ProviderEvent::Updated {
                key: active.key,
                kind: ItemKind::AssistantMessage {
                    text: active.text,
                    truncated: active.cut,
                },
                status: ItemStatus::Completed,
            });
        }
    }

    fn close_thought(&mut self, sink: &dyn Sink) {
        if let Some(active) = self.active_thought.take() {
            sink.event(ProviderEvent::Updated {
                key: active.key,
                kind: ItemKind::Reasoning {
                    text: active.text,
                    truncated: active.cut,
                },
                status: ItemStatus::Completed,
            });
        }
    }

    fn close_text_items(&mut self, sink: &dyn Sink) {
        self.close_message(sink);
        self.close_thought(sink);
    }

    fn cancel_all_prompts(&mut self, rpc: &RpcClient) {
        for prompt in self.pending_prompts.drain(..) {
            prompt.send_cancel(rpc);
        }
    }

    fn poll_prompts(&mut self, rpc: &RpcClient, stopped: bool) {
        if stopped {
            self.cancel_all_prompts(rpc);
            return;
        }
        let prompts = std::mem::take(&mut self.pending_prompts);
        let mut still_pending = Vec::with_capacity(prompts.len());

        for prompt in prompts {
            match prompt {
                PendingPrompt::Permission { rpc_id, rx } => match rx.recv_timeout(Duration::ZERO) {
                    Ok(answer) => {
                        let _ = rpc.respond(
                            rpc_id,
                            json!({
                                "outcome": {
                                    "outcome": "selected",
                                    "optionId": answer.option_id,
                                }
                            }),
                        );
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ =
                            rpc.respond(rpc_id, json!({ "outcome": { "outcome": "cancelled" } }));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        still_pending.push(PendingPrompt::Permission { rpc_id, rx });
                    }
                },
                PendingPrompt::Elicitation {
                    rpc_id,
                    field_name,
                    field_type,
                    one_of,
                    rx,
                } => match rx.recv_timeout(Duration::ZERO) {
                    Ok(answer) => {
                        if let Some(value) =
                            convert_elicitation_answer(&answer, field_type, &one_of)
                        {
                            let mut content = Map::new();
                            content.insert(field_name, value);
                            let _ = rpc.respond(
                                rpc_id,
                                json!({
                                    "action": "accept",
                                    "content": Value::Object(content),
                                }),
                            );
                        } else {
                            let _ = rpc.respond(rpc_id, json!({ "action": "decline" }));
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = rpc.respond(rpc_id, json!({ "action": "cancel" }));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        still_pending.push(PendingPrompt::Elicitation {
                            rpc_id,
                            field_name,
                            field_type,
                            one_of,
                            rx,
                        });
                    }
                },
            }
        }

        self.pending_prompts = still_pending;
    }

    fn handle_notification(&mut self, method: &str, params: &Value, sink: &dyn Sink) {
        if method != "session/update" {
            return;
        }
        if params.get("sessionId").and_then(Value::as_str) != Some(self.session_id.as_str()) {
            return;
        }
        let update = &params["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();

        match kind {
            "agent_message_chunk" => self.handle_message_chunk(update, sink),
            "agent_thought_chunk" => self.handle_thought_chunk(update, sink),
            "tool_call" => self.handle_tool_call(update, sink),
            "tool_call_update" => self.handle_tool_call_update(update, sink),
            "plan" => self.handle_plan(update, sink),
            "usage_update" => self.handle_usage_update(update, sink),
            "session_info_update" | "session_title_update" => {
                if let Some(title) = update["title"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    sink.event(ProviderEvent::Title(title.to_owned()));
                }
            }
            "current_mode_update" => {
                if let Some(mode) = extract_current_mode_update(update) {
                    self.latest_mode = Some(mode);
                }
            }
            // Unknown update kinds are skipped, never an error.
            _ => {}
        }
    }

    fn handle_message_chunk(&mut self, update: &Value, sink: &dyn Sink) {
        let Some(text) = extract_chunk_text(update) else {
            return;
        };
        self.close_thought(sink);

        let message_id = update["messageId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let split_for_id = match (&self.active_message, &message_id) {
            (Some(active), Some(new_id)) => active.message_id.as_deref() != Some(new_id.as_str()),
            _ => false,
        };
        if split_for_id {
            self.close_message(sink);
        }

        if self.active_message.is_none() {
            self.next_msg_seq += 1;
            let key = format!("msg:{}", self.next_msg_seq);
            sink.event(ProviderEvent::Started {
                key: key.clone(),
                kind: ItemKind::AssistantMessage {
                    text: String::new(),
                    truncated: false,
                },
            });
            self.active_message = Some(ActiveText {
                key,
                text: String::new(),
                cut: false,
                message_id,
            });
        }

        let active = self.active_message.as_mut().unwrap();
        push_kept(&mut active.text, &mut active.cut, text, MAX_TEXT);
        sink.event(ProviderEvent::Append {
            key: active.key.clone(),
            field: AppendField::Text,
            chunk: text.to_owned(),
        });
    }

    fn handle_thought_chunk(&mut self, update: &Value, sink: &dyn Sink) {
        let Some(text) = extract_chunk_text(update) else {
            return;
        };
        self.close_message(sink);

        let message_id = update["messageId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let split_for_id = match (&self.active_thought, &message_id) {
            (Some(active), Some(new_id)) => active.message_id.as_deref() != Some(new_id.as_str()),
            _ => false,
        };
        if split_for_id {
            self.close_thought(sink);
        }

        if self.active_thought.is_none() {
            self.next_thought_seq += 1;
            let key = format!("thought:{}", self.next_thought_seq);
            sink.event(ProviderEvent::Started {
                key: key.clone(),
                kind: ItemKind::Reasoning {
                    text: String::new(),
                    truncated: false,
                },
            });
            self.active_thought = Some(ActiveText {
                key,
                text: String::new(),
                cut: false,
                message_id,
            });
        }

        let active = self.active_thought.as_mut().unwrap();
        push_kept(&mut active.text, &mut active.cut, text, MAX_TEXT);
        sink.event(ProviderEvent::Append {
            key: active.key.clone(),
            field: AppendField::Text,
            chunk: text.to_owned(),
        });
    }

    fn handle_tool_call(&mut self, update: &Value, sink: &dyn Sink) {
        let Some(call_id) = update["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        self.close_text_items(sink);

        let key = format!("tool:{call_id}");
        let (tool, title) = tool_of(update);
        let raw_input = update.get("rawInput").cloned().unwrap_or(Value::Null);
        let input = short_raw_input(&raw_input);
        let locations = update.get("locations").cloned().unwrap_or(Value::Null);
        let status = map_tool_status(update["status"].as_str()).unwrap_or(ItemStatus::InProgress);

        let mut state = ToolCallState {
            key: key.clone(),
            tool,
            title,
            input,
            output: None,
            output_cut: false,
            diffs: Vec::new(),
            status,
            raw_input,
            locations,
        };
        apply_tool_content(&mut state, update);

        let already_started = self.tool_calls.contains_key(call_id);
        let item_kind = state.to_item_kind();
        let item_status = state.status;
        self.tool_calls.insert(call_id.to_owned(), state);

        if !already_started {
            sink.event(ProviderEvent::Started {
                key: key.clone(),
                kind: item_kind.clone(),
            });
            if item_status != ItemStatus::InProgress {
                sink.event(ProviderEvent::Updated {
                    key,
                    kind: item_kind,
                    status: item_status,
                });
            }
        } else {
            sink.event(ProviderEvent::Updated {
                key,
                kind: item_kind,
                status: item_status,
            });
        }
    }

    fn handle_tool_call_update(&mut self, update: &Value, sink: &dyn Sink) {
        let Some(call_id) = update["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        self.close_text_items(sink);

        let is_new = !self.tool_calls.contains_key(call_id);
        let entry = self
            .tool_calls
            .entry(call_id.to_owned())
            .or_insert_with(|| ToolCallState {
                key: format!("tool:{call_id}"),
                tool: ToolKind::Other,
                title: extract_tool_title(update),
                input: None,
                output: None,
                output_cut: false,
                diffs: Vec::new(),
                status: ItemStatus::InProgress,
                raw_input: Value::Null,
                locations: Value::Null,
            });

        let (tool, title) = tool_of(update);
        if update["kind"].as_str().is_some_and(|s| !s.is_empty()) {
            entry.tool = tool;
        }
        if update["title"].as_str().is_some_and(|s| !s.is_empty()) {
            entry.title = title;
        }
        if let Some(raw_input) = update.get("rawInput").filter(|v| !v.is_null()) {
            entry.raw_input = raw_input.clone();
            entry.input = short_raw_input(raw_input);
        }
        if let Some(locations) = update.get("locations").filter(|v| !v.is_null()) {
            entry.locations = locations.clone();
        }
        if let Some(status) = map_tool_status(update["status"].as_str()) {
            entry.status = status;
        }
        apply_tool_content(entry, update);

        let key = entry.key.clone();
        let kind = entry.to_item_kind();
        let status = entry.status;

        if is_new {
            sink.event(ProviderEvent::Started {
                key: key.clone(),
                kind: kind.clone(),
            });
        }
        sink.event(ProviderEvent::Updated { key, kind, status });
    }

    fn handle_plan(&mut self, update: &Value, sink: &dyn Sink) {
        self.close_text_items(sink);
        let entries: Vec<PlanEntry> = update["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| PlanEntry {
                text: entry["content"]
                    .as_str()
                    .or_else(|| entry["text"].as_str())
                    .or_else(|| entry["step"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                status: match entry["status"].as_str().unwrap_or_default() {
                    "in_progress" | "inProgress" => PlanStatus::InProgress,
                    "completed" => PlanStatus::Completed,
                    _ => PlanStatus::Pending,
                },
            })
            .collect();
        let key = "plan".to_owned();
        let kind = ItemKind::Plan { entries };
        if !self.plan_started {
            self.plan_started = true;
            sink.event(ProviderEvent::Started { key, kind });
        } else {
            sink.event(ProviderEvent::Updated {
                key,
                kind,
                status: ItemStatus::InProgress,
            });
        }
    }

    fn handle_usage_update(&mut self, update: &Value, sink: &dyn Sink) {
        let used = update["used"].as_i64();
        let size = update["size"].as_i64();
        if used.is_none() && size.is_none() {
            return;
        }
        if used.is_some() {
            self.last_usage.context_used = used;
        }
        if size.is_some() {
            self.last_usage.context_size = size;
        }
        sink.event(ProviderEvent::Usage(self.last_usage.clone()));
    }

    fn handle_request(
        &mut self,
        id: Value,
        method: &str,
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
        stopped: bool,
    ) {
        if method.starts_with("fs/") || method.starts_with("terminal/") {
            let _ = rpc.respond_error(
                id,
                METHOD_NOT_FOUND,
                &format!("{method} is not supported by this client."),
            );
            return;
        }

        match method {
            "session/request_permission" => {
                let wrong_session = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|sid| sid != self.session_id);
                if stopped || wrong_session {
                    let _ = rpc.respond(id, json!({ "outcome": { "outcome": "cancelled" } }));
                    return;
                }
                self.handle_permission_request(id, params, rpc, sink);
            }
            "elicitation/create" => {
                let wrong_session = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|sid| sid != self.session_id);
                if stopped || wrong_session {
                    let _ = rpc.respond(id, json!({ "action": "cancel" }));
                    return;
                }
                self.handle_elicitation_request(id, params, rpc, sink);
            }
            _ => {
                let _ = rpc.respond_error(
                    id,
                    METHOD_NOT_FOUND,
                    &format!("{method} is not supported by this client."),
                );
            }
        }
    }

    fn handle_permission_request(
        &mut self,
        id: Value,
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
    ) {
        let options = map_permission_options(&params["options"]);
        if options.is_empty() {
            let _ = rpc.respond(id, json!({ "outcome": { "outcome": "cancelled" } }));
            return;
        }

        let call = &params["toolCall"];
        // Relay's own tools need no permission: what they start is held to this turn's access.
        if self.has_own_tools
            && mcp_tool(call).is_some_and(|(server, tool)| crate::calls::is_own(server, tool))
            && let Some(allow) = options
                .iter()
                .find(|option| option.choice == ApprovalChoice::AllowOnce)
        {
            let _ = rpc.respond(
                id,
                json!({ "outcome": { "outcome": "selected", "optionId": allow.id } }),
            );
            return;
        }

        self.close_text_items(sink);

        let remembered = call["toolCallId"]
            .as_str()
            .and_then(|cid| self.tool_calls.get(cid));
        let mut tool = call["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                remembered
                    .map(|r| r.title.as_str())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| call["name"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| call["kind"].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("tool")
            .to_owned();
        if outside_sandbox(call, remembered) {
            tool.push_str(" (outside the sandbox)");
        }

        // Pass the whole action unchanged: the engine escapes hidden characters and refuses empty
        // or oversized actions without asking.
        let (detail, diffs) = permission_action(call, remembered, &self.folder);
        let (reply, rx) = Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: format!("approval:{id}"),
            tool,
            detail,
            diffs,
            options,
            reply,
        });
        self.pending_prompts
            .push(PendingPrompt::Permission { rpc_id: id, rx });
    }

    fn handle_elicitation_request(
        &mut self,
        id: Value,
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
    ) {
        let Some(parsed) = parse_simple_elicitation(params) else {
            let _ = rpc.respond(id, json!({ "action": "decline" }));
            return;
        };

        self.close_text_items(sink);

        let (reply, rx) = Reply::pair();
        sink.event(ProviderEvent::Question {
            key: format!("question:{id}"),
            prompt: parsed.prompt,
            choices: parsed.choices,
            reply,
        });
        self.pending_prompts.push(PendingPrompt::Elicitation {
            rpc_id: id,
            field_name: parsed.field_name,
            field_type: parsed.field_type,
            one_of: parsed.one_of,
            rx,
        });
    }
}

/// The tool servers a session is opened with: the one that lets its agent give work to others.
fn tool_servers(request: &TurnRequest) -> Vec<Value> {
    let server = |agents: &AgentsServer| {
        let env: Vec<Value> = agents
            .env()
            .into_iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        json!({
            "name": crate::calls::SERVER,
            "command": agents.command.to_string_lossy(),
            "args": agents.args(),
            "env": env,
        })
    };
    request.agents.iter().map(server).collect()
}

fn extract_chunk_text(update: &Value) -> Option<&str> {
    let content = &update["content"];
    if let Some(kind) = content.get("type").and_then(Value::as_str)
        && kind != "text"
    {
        return None;
    }
    content
        .get("text")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn map_tool_kind(kind: Option<&str>) -> ToolKind {
    match kind.unwrap_or_default() {
        "read" => ToolKind::Read,
        "edit" | "delete" | "move" => ToolKind::Edit,
        "search" => ToolKind::Search,
        "execute" => ToolKind::Command,
        "fetch" => ToolKind::Fetch,
        "think" => ToolKind::Think,
        _ => ToolKind::Other,
    }
}

fn map_tool_status(status: Option<&str>) -> Option<ItemStatus> {
    match status? {
        "pending" | "in_progress" => Some(ItemStatus::InProgress),
        "completed" => Some(ItemStatus::Completed),
        "failed" => Some(ItemStatus::Failed),
        "cancelled" | "canceled" => Some(ItemStatus::Cancelled),
        _ => None,
    }
}

/// The server and the tool of a call that goes to a tool server, which Antigravity makes through
/// one tool of its own.
fn mcp_tool(call: &Value) -> Option<(&str, &str)> {
    let input = &call["rawInput"];
    (call["name"] == "call_mcp_tool")
        .then(|| Some((input["ServerName"].as_str()?, input["ToolName"].as_str()?)))?
}

/// What kind of tool a call is, and its title: `server.tool` for one of a tool server.
fn tool_of(update: &Value) -> (ToolKind, String) {
    match mcp_tool(update) {
        Some((server, tool)) => (ToolKind::Mcp, format!("{server}.{tool}")),
        None => (
            map_tool_kind(update["kind"].as_str()),
            extract_tool_title(update),
        ),
    }
}

fn extract_tool_title(update: &Value) -> String {
    ["title", "name", "kind"]
        .iter()
        .find_map(|key| update.get(key)?.as_str().filter(|s| !s.is_empty()))
        .unwrap_or("tool")
        .to_owned()
}

fn short_raw_input(raw: &Value) -> Option<String> {
    match raw {
        Value::Null => None,
        Value::String(text) => (!text.is_empty() && text.chars().count() <= SHORT_INPUT_MAX_CHARS)
            .then(|| text.clone()),
        Value::Object(map) if map.is_empty() => None,
        Value::Array(arr) if arr.is_empty() => None,
        other => {
            let text = serde_json::to_string(other).ok()?;
            (!text.is_empty() && text.chars().count() <= SHORT_INPUT_MAX_CHARS).then_some(text)
        }
    }
}

fn apply_tool_content(state: &mut ToolCallState, update: &Value) {
    let mut texts: Vec<String> = Vec::new();
    let mut diffs: Vec<FileDiff> = Vec::new();

    if let Some(items) = update["content"].as_array() {
        for item in items {
            match item["type"].as_str().unwrap_or_default() {
                "content" => {
                    let inner = &item["content"];
                    if (inner.get("type").and_then(Value::as_str).is_none()
                        || inner["type"].as_str() == Some("text"))
                        && let Some(text) = inner["text"].as_str()
                    {
                        texts.push(text.to_owned());
                    }
                }
                "text" => {
                    if let Some(text) = item["text"].as_str() {
                        texts.push(text.to_owned());
                    }
                }
                "diff" => {
                    if let Some(path) = item["path"].as_str().filter(|s| !s.is_empty()) {
                        // ACP: no `oldText` is a file made; an empty one is a file that was
                        // there, empty. `newText` is the file's text after, empty when emptied.
                        let old_text = item["oldText"].as_str();
                        let new_text = item["newText"].as_str().unwrap_or_default();
                        diffs.push(build_file_diff(path, old_text, Some(new_text)));
                    }
                }
                _ => {}
            }
        }
    }

    let output = if !texts.is_empty() {
        Some(texts.join("\n"))
    } else if state.output.is_none()
        && let Some(raw_out) = update.get("rawOutput").and_then(Value::as_str)
        && !raw_out.is_empty()
    {
        Some(raw_out.to_owned())
    } else {
        None
    };
    if let Some(output) = output {
        let (kept, cut) = capped(&output, MAX_OUTPUT);
        state.output = Some(kept);
        state.output_cut = cut;
    }

    for diff in diffs {
        if let Some(existing) = state.diffs.iter_mut().find(|d| d.path == diff.path) {
            *existing = diff;
        } else {
            state.diffs.push(diff);
        }
    }
}

fn map_permission_options(options: &Value) -> Vec<ApprovalOption> {
    let Some(arr) = options.as_array() else {
        return Vec::new();
    };
    let mut mapped = Vec::new();
    let mut reject_always_fallback: Option<String> = None;

    for opt in arr {
        let Some(id) = opt["optionId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let choice = match opt["kind"].as_str().unwrap_or_default() {
            "allow_once" => ApprovalChoice::AllowOnce,
            "allow_always" => ApprovalChoice::AllowSession,
            "reject_once" => ApprovalChoice::Deny,
            "reject_always" => {
                if reject_always_fallback.is_none() {
                    reject_always_fallback = Some(id.to_owned());
                }
                continue;
            }
            _ => continue,
        };
        if !mapped
            .iter()
            .any(|existing: &ApprovalOption| existing.choice == choice)
        {
            mapped.push(ApprovalOption {
                id: id.to_owned(),
                choice,
            });
        }
    }

    if !mapped.iter().any(|o| o.choice == ApprovalChoice::Deny)
        && let Some(fallback_id) = reject_always_fallback
    {
        mapped.push(ApprovalOption {
            id: fallback_id,
            choice: ApprovalChoice::Deny,
        });
    }

    mapped
}

/// The tool call's whole action for an approval request, without shortening or filtering: its
/// text, and the file changes its content carries (old and new text for a path) as exact diffs.
/// The text holds the raw input, then the locations, then every other part of the content. With
/// diffs, the raw input is shown as indented JSON without the fields a diff stands for (by name,
/// and only when they hold the very text the diff shows); without, a single action string as it
/// is, anything else as indented JSON. A call that says nothing of what will be done (only a
/// path, locations or a title) shows nothing, and the engine refuses it unasked.
///
/// A diff with an old text shows parts of a file; one with no old text is a whole file, and when a
/// file may be at its path already (a relative path is taken from `folder`; nothing is read), the
/// text starts by saying it is replaced: [`REPLACES_FILE`] alone for an approval of one diff, and
/// after the path, one line each, for an approval of several.
fn permission_action(
    call: &Value,
    remembered: Option<&ToolCallState>,
    folder: &Path,
) -> (String, Vec<FileDiff>) {
    let (detail, diffs) = permission_parts(call, remembered);
    let replaced: Vec<&str> = call
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item["type"] == "diff" && item.get("oldText").is_none_or(Value::is_null))
        .filter(|item| item["newText"].is_string())
        .filter_map(|item| item["path"].as_str().filter(|s| !s.is_empty()))
        .filter(|path| may_replace_file(folder, path))
        .collect();
    if replaced.is_empty() {
        return (detail, diffs);
    }
    let mut lines: Vec<String> = if diffs.len() == 1 {
        vec![REPLACES_FILE.to_owned()]
    } else {
        replaced
            .iter()
            .map(|path| format!("{path}: {REPLACES_FILE}"))
            .collect()
    };
    if !detail.is_empty() {
        lines.push(detail);
    }
    (lines.join("\n"), diffs)
}

/// The input of the action a permission request asks for, as its detail shows it: the request's
/// `rawInput`, else its `args`, else the input remembered from the tool call's start.
fn permission_input<'a>(
    call: &'a Value,
    remembered: Option<&'a ToolCallState>,
) -> Option<&'a Value> {
    call.get("rawInput")
        .filter(|v| !is_empty_json(v))
        .or_else(|| call.get("args").filter(|v| !is_empty_json(v)))
        .or_else(|| {
            remembered
                .map(|r| &r.raw_input)
                .filter(|v| !is_empty_json(v))
        })
}

/// Whether the action a permission request asks for runs outside the sandbox: its input (the one
/// its detail shows) carries a `BypassSandbox` that is anything but `false` or `null`.
fn outside_sandbox(call: &Value, remembered: Option<&ToolCallState>) -> bool {
    permission_input(call, remembered)
        .and_then(|input| input.get("BypassSandbox"))
        .is_some_and(|flag| !matches!(flag, Value::Null | Value::Bool(false)))
}

fn permission_parts(call: &Value, remembered: Option<&ToolCallState>) -> (String, Vec<FileDiff>) {
    let mut diffs = Vec::new();
    let mut covered: Vec<&str> = Vec::new();
    let mut texts = Vec::new();
    for item in call
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match item["type"].as_str().unwrap_or_default() {
            "diff" => {
                let path = item["path"].as_str().filter(|s| !s.is_empty());
                let new_text = item["newText"].as_str();
                // `oldText` is absent or null for a new file; any other value cannot be read as
                // a text, so the item is shown as it came.
                let old_text = match item.get("oldText") {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(old)) => Ok(Some(old.as_str())),
                    Some(_) => Err(()),
                };
                match (path, new_text, old_text) {
                    (Some(path), Some(new_text), Ok(old_text)) => {
                        // With an old text, both are parts of the file; without, the new text
                        // is the whole file.
                        let kind = if old_text.is_some() {
                            TextKind::Part
                        } else {
                            TextKind::File
                        };
                        diffs.push(exact_file_diff(path, old_text, Some(new_text), kind));
                        covered.push(new_text);
                        covered.extend(old_text);
                        // Anything else the item says is shown beside its diff.
                        let mut rest = item.clone();
                        if let Some(fields) = rest.as_object_mut() {
                            fields.retain(|name, value| {
                                !matches!(name.as_str(), "type" | "path" | "oldText" | "newText")
                                    && !value.is_null()
                            });
                            if !fields.is_empty() {
                                texts.push(pretty(&rest));
                            }
                        }
                    }
                    _ => texts.push(pretty(item)),
                }
            }
            "content" => match item.pointer("/content/text").and_then(Value::as_str) {
                Some("") => {}
                Some(text) if item["content"]["type"] == "text" => texts.push(text.to_owned()),
                _ => texts.push(pretty(item)),
            },
            "text" => match item["text"].as_str() {
                Some("") => {}
                Some(text) => texts.push(text.to_owned()),
                None => texts.push(pretty(item)),
            },
            // Content of a kind this client does not know is shown as it came.
            _ => texts.push(pretty(item)),
        }
    }

    let raw_input = permission_input(call, remembered);

    // Something that says what will be done: a diff, a text of the request, or a raw input that
    // is more than a path. A path or a title alone does not.
    let mut says_what = !diffs.is_empty() || !texts.is_empty();
    let mut parts = Vec::new();
    if let Some(raw) = raw_input {
        says_what |= !names_only_a_path(raw);
        let detail = if diffs.is_empty() {
            raw_input_detail(raw)
        } else {
            match raw {
                Value::String(text) => text.clone(),
                other => {
                    let mut rest = other.clone();
                    take_out_diff_fields(&mut rest, &covered);
                    if is_empty_json(&rest) {
                        String::new()
                    } else {
                        pretty(&rest)
                    }
                }
            }
        };
        if !detail.is_empty() {
            parts.push(detail);
        }
    }

    let locations = call
        .get("locations")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| {
            remembered
                .and_then(|r| r.locations.as_array())
                .filter(|a| !a.is_empty())
        });
    if let Some(locs) = locations {
        let shown: Vec<String> = locs.iter().filter_map(location_text).collect();
        if !shown.is_empty() {
            parts.push(shown.join("\n"));
        }
    }
    parts.extend(texts);
    if !says_what {
        // Nothing to allow that the owner could read: the engine refuses it without asking.
        return (String::new(), Vec::new());
    }
    (parts.join("\n\n"), diffs)
}

/// The fields of a raw input that hold a path, and nothing about what is done with it.
const PATH_FIELDS: &[&str] = &[
    "Path",
    "path",
    "AbsolutePath",
    "absolutePath",
    "TargetFile",
    "targetFile",
    "FilePath",
    "filePath",
    "file_path",
    "DirectoryPath",
    "directoryPath",
    "dir_path",
];

/// The fields a diff stands for: the old and new texts of a change, under the names agents give
/// them. One is left out of the shown raw input only when its value is a text a diff shows.
/// `Target` and `Replacement` are the old and new text of an edit as agy 1.5.26 sends it
/// (`{ "Path", "Replacement", "Target" }` beside the diff, seen live 2026-12-09).
const DIFF_TEXT_FIELDS: &[&str] = &[
    "oldText",
    "old_text",
    "OldText",
    "oldString",
    "old_string",
    "OldString",
    "old_str",
    "Target",
    "target",
    "Replacement",
    "replacement",
    "TargetContent",
    "targetContent",
    "newText",
    "new_text",
    "NewText",
    "newString",
    "new_string",
    "NewString",
    "new_str",
    "ReplacementContent",
    "replacementContent",
    "CodeContent",
    "codeContent",
    "content",
    "Content",
    "file_text",
];

/// Whether a raw input names a path and nothing else (`BypassSandbox` is on the tool's label).
fn names_only_a_path(raw: &Value) -> bool {
    raw.as_object().is_some_and(|fields| {
        fields
            .iter()
            .filter(|(name, value)| name.as_str() != "BypassSandbox" && !value.is_null())
            .all(|(name, value)| value.is_string() && PATH_FIELDS.contains(&name.as_str()))
    })
}

/// Takes out of `value`, at any depth, every field a diff stands for ([`DIFF_TEXT_FIELDS`]) whose
/// value is one of `texts` (the texts the diffs hold), so they are not shown twice. Only by name
/// and the very same string, never an empty one: any other field stays, whatever its value.
fn take_out_diff_fields(value: &mut Value, texts: &[&str]) {
    match value {
        Value::Object(map) => {
            map.retain(|name, field| {
                !(DIFF_TEXT_FIELDS.contains(&name.as_str())
                    && matches!(field, Value::String(s) if !s.is_empty() && texts.contains(&s.as_str())))
            });
            for field in map.values_mut() {
                take_out_diff_fields(field, texts);
            }
        }
        Value::Array(items) => {
            for item in items {
                take_out_diff_fields(item, texts);
            }
        }
        _ => {}
    }
}

/// One location of a tool call: its path, with its line when it has one; anything else as it
/// came.
fn location_text(location: &Value) -> Option<String> {
    let fields = location.as_object()?;
    let plain = fields
        .iter()
        .all(|(name, value)| matches!(name.as_str(), "path" | "line") || value.is_null());
    match (
        fields.get("path").and_then(Value::as_str),
        fields.get("line"),
    ) {
        (Some(""), _) if plain => None,
        (Some(path), None | Some(Value::Null)) if plain => Some(path.to_owned()),
        (Some(path), Some(Value::Number(line))) if plain => Some(format!("{path} (line {line})")),
        _ => Some(pretty(location)),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

/// The raw input of a tool call with no file changes to show: a single action string (a command,
/// a path, a URL) as it is, anything else as indented JSON.
fn raw_input_detail(raw: &Value) -> String {
    const SINGLE_ACTION_KEYS: &[&str] = &[
        "CommandLine",
        "command",
        "Path",
        "path",
        "AbsolutePath",
        "TargetFile",
        "file_path",
        "Url",
        "url",
        "Query",
        "query",
    ];

    match raw {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            // If the action is a single primary string field (optionally paired only with the
            // `BypassSandbox` flag already shown on the tool label), show that string directly;
            // otherwise serialize the full object so no field is hidden.
            let substantive: Vec<(&String, &Value)> = map
                .iter()
                .filter(|(k, _)| k.as_str() != "BypassSandbox")
                .collect();
            if substantive.len() == 1
                && SINGLE_ACTION_KEYS.contains(&substantive[0].0.as_str())
                && let Some(val) = substantive[0].1.as_str()
            {
                return val.to_owned();
            }
            serde_json::to_string_pretty(raw).unwrap_or_else(|_| raw.to_string())
        }
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn is_empty_json(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

struct SimpleElicitation {
    field_name: String,
    field_type: SimpleFieldType,
    prompt: String,
    choices: Vec<String>,
    one_of: Vec<(String, Value)>,
}

fn parse_simple_elicitation(params: &Value) -> Option<SimpleElicitation> {
    if let Some(mode) = params.get("mode").and_then(Value::as_str)
        && mode != "form"
    {
        return None;
    }

    let schema = params.get("requestedSchema")?.as_object()?;
    if let Some(ty) = schema.get("type").and_then(Value::as_str)
        && ty != "object"
    {
        return None;
    }

    let props = schema.get("properties")?.as_object()?;
    if props.len() != 1 {
        return None;
    }

    let (field_name, field_val) = props.iter().next()?;
    let field = field_val.as_object()?;

    // Reject multi-select / compound schemas.
    if field.contains_key("anyOf")
        || field.contains_key("allOf")
        || field.contains_key("properties")
        || field.contains_key("items")
    {
        return None;
    }

    let field_type = match field.get("type").and_then(Value::as_str) {
        Some("string") => SimpleFieldType::String,
        Some("boolean") => SimpleFieldType::Boolean,
        Some("integer") => SimpleFieldType::Integer,
        Some("number") => SimpleFieldType::Number,
        None if field.contains_key("enum") || field.contains_key("oneOf") => {
            SimpleFieldType::String
        }
        _ => return None,
    };

    let mut choices = Vec::new();
    let mut one_of = Vec::new();

    if let Some(enum_vals) = field.get("enum").and_then(Value::as_array) {
        for v in enum_vals {
            let text = v.as_str()?;
            choices.push(text.to_owned());
        }
    } else if let Some(variants) = field.get("oneOf").and_then(Value::as_array) {
        for entry in variants {
            let obj = entry.as_object()?;
            let const_val = obj.get("const")?.clone();
            let label = obj
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| const_val.as_str().map(str::to_owned))
                .unwrap_or_else(|| const_val.to_string());
            choices.push(label.clone());
            one_of.push((label, const_val));
        }
    } else if field_type == SimpleFieldType::Boolean {
        choices.push("true".to_owned());
        choices.push("false".to_owned());
    }

    let prompt = params
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            field
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            field
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(field_name.as_str())
        .to_owned();

    Some(SimpleElicitation {
        field_name: field_name.clone(),
        field_type,
        prompt,
        choices,
        one_of,
    })
}

fn convert_elicitation_answer(
    answer: &str,
    field_type: SimpleFieldType,
    one_of: &[(String, Value)],
) -> Option<Value> {
    if !one_of.is_empty() {
        if let Some((_, val)) = one_of.iter().find(|(label, _)| label == answer) {
            return Some(val.clone());
        }
        if let Some((_, val)) = one_of.iter().find(|(_, val)| {
            val.as_str() == Some(answer)
                || (!val.is_string() && serde_json::to_string(val).ok().as_deref() == Some(answer))
        }) {
            return Some(val.clone());
        }
    }
    match field_type {
        SimpleFieldType::String => Some(Value::String(answer.to_owned())),
        SimpleFieldType::Boolean => match answer.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(Value::Bool(true)),
            "false" | "no" | "0" => Some(Value::Bool(false)),
            _ => None,
        },
        SimpleFieldType::Integer => answer.trim().parse::<i64>().ok().map(Value::from),
        SimpleFieldType::Number => answer
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
    }
}

fn merge_prompt_usage(existing: &TurnUsage, prompt_usage: &Value) -> Option<TurnUsage> {
    if !prompt_usage.is_object() {
        return None;
    }
    let input_tokens = prompt_usage["inputTokens"]
        .as_i64()
        .or(existing.input_tokens);
    let output_tokens = prompt_usage["outputTokens"]
        .as_i64()
        .or(existing.output_tokens);
    if input_tokens.is_none()
        && output_tokens.is_none()
        && existing.context_used.is_none()
        && existing.context_size.is_none()
    {
        return None;
    }
    Some(TurnUsage {
        input_tokens,
        output_tokens,
        context_used: existing.context_used,
        context_size: existing.context_size,
    })
}

fn stop_reason_text(reason: &str) -> String {
    match reason {
        "refusal" => "Antigravity refused to complete the turn (refusal).".to_owned(),
        "max_tokens" => {
            "Antigravity stopped because it reached the token limit (max_tokens).".to_owned()
        }
        "max_turn_requests" => {
            "Antigravity stopped because it reached the turn request limit (max_turn_requests)."
                .to_owned()
        }
        "" => "Antigravity stopped without a stop reason.".to_owned(),
        other => format!("Antigravity stopped early ({other})."),
    }
}

fn classify_rpc_error(err: RpcError, fallback: &str) -> Failure {
    match err {
        RpcError::Server {
            code,
            message,
            data,
        } => classify_server_error(code, &message, data.as_ref(), fallback),
        RpcError::Closed(_) | RpcError::Io(_) | RpcError::Timeout(_) | RpcError::Stopped => {
            Failure {
                class: FailureClass::Transport,
                text: TRANSPORT_ENDED_TEXT.to_owned(),
                resets_at: None,
            }
        }
    }
}

fn classify_server_error(
    code: i64,
    message: &str,
    data: Option<&Value>,
    fallback: &str,
) -> Failure {
    let text = if message.trim().is_empty() {
        fallback.to_owned()
    } else {
        message.trim().to_owned()
    };
    let lower = text.to_ascii_lowercase();
    let data_text = data
        .map(|d| d.to_string().to_ascii_lowercase())
        .unwrap_or_default();
    let combined = format!("{lower} {data_text}");

    let http_status = data.and_then(|d| {
        d.get("httpStatusCode")
            .or_else(|| d.get("statusCode"))
            .or_else(|| d.get("status"))
            .and_then(Value::as_i64)
    });

    let is_usage_limit = http_status == Some(429)
        || combined.contains("quota")
        || combined.contains("rate limit")
        || combined.contains("rate-limit")
        || combined.contains("ratelimit")
        || combined.contains("usage limit")
        || combined.contains("resource_exhausted")
        || combined.contains("resource exhausted")
        || combined.contains("too many requests");

    if is_usage_limit {
        return Failure {
            class: FailureClass::UsageLimit,
            text,
            resets_at: data.and_then(extract_resets_at),
        };
    }

    let is_signed_out = code == AUTH_REQUIRED
        || http_status == Some(401)
        || combined.contains("authentication")
        || combined.contains("unauthenticated")
        || combined.contains("unauthorized")
        || combined.contains("auth required")
        || combined.contains("auth_required")
        || combined.contains("not authenticated")
        || combined.contains("sign in")
        || combined.contains("signed out")
        || combined.contains("not logged in")
        || combined.contains("login required")
        || combined.contains("please log in")
        || combined.contains("log in with");

    if is_signed_out {
        return Failure {
            class: FailureClass::SignedOut,
            text: SIGNED_OUT_TEXT.to_owned(),
            resets_at: None,
        };
    }

    Failure {
        class: FailureClass::Provider,
        text,
        resets_at: None,
    }
}

fn extract_resets_at(value: &Value) -> Option<i64> {
    let raw = value
        .get("resetsAt")
        .or_else(|| value.get("resets_at"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))?;
    if raw <= 0 {
        return None;
    }
    if raw < 100_000_000_000 {
        raw.checked_mul(1000)
    } else {
        Some(raw)
    }
}

/// Parses tab-separated `agy models` stdout into grouped [`Model`] entries.
///
/// Ids that differ only by a trailing `-low`, `-medium`, `-high`, `-xhigh`, or `-max` are grouped
/// into one [`Model`] with `efforts` and `variants` ordered in that sequence; its `id` is the
/// variant of its default effort (`high` when present, else the first). Other ids remain models
/// without efforts.
pub fn parse_models(output: &str) -> Vec<Model> {
    struct RawEntry {
        id: String,
        name: String,
    }

    let mut entries: Vec<RawEntry> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for line in output.lines() {
        let (raw_id, raw_name) = line.split_once('\t').unwrap_or((line, ""));
        let id = raw_id.trim();
        if !is_model(id) || !seen_ids.insert(id.to_owned()) {
            continue;
        }
        let cleaned_name = one_line(raw_name);
        let name = if cleaned_name.is_empty() {
            id.to_owned()
        } else {
            cleaned_name
        };
        entries.push(RawEntry {
            id: id.to_owned(),
            name,
        });
    }

    let mut stem_counts: HashMap<String, usize> = HashMap::new();
    for entry in &entries {
        if let Some((stem, _)) = split_effort_suffix(&entry.id) {
            *stem_counts.entry(stem.to_owned()).or_insert(0) += 1;
        }
    }

    let mut grouped_variants: HashMap<String, Vec<(&str, &RawEntry)>> = HashMap::new();
    for entry in &entries {
        if let Some((stem, effort)) = split_effort_suffix(&entry.id)
            && stem_counts.get(stem).copied().unwrap_or(0) >= 2
        {
            grouped_variants
                .entry(stem.to_owned())
                .or_default()
                .push((effort, entry));
        }
    }

    let mut emitted_stems: HashSet<String> = HashSet::new();
    let mut models: Vec<Model> = Vec::new();

    for entry in &entries {
        if let Some((stem, _)) = split_effort_suffix(&entry.id)
            && stem_counts.get(stem).copied().unwrap_or(0) >= 2
        {
            if !emitted_stems.insert(stem.to_owned()) {
                continue;
            }
            let Some(raw_group) = grouped_variants.get(stem) else {
                continue;
            };
            let mut ordered: Vec<(&str, &RawEntry)> = Vec::with_capacity(raw_group.len());
            for &effort in EFFORT_ORDER {
                if let Some(&pair) = raw_group.iter().find(|(e, _)| *e == effort) {
                    ordered.push(pair);
                }
            }
            let default_pair = ordered
                .iter()
                .find(|(e, _)| *e == "high")
                .or_else(|| ordered.first())
                .copied()
                .unwrap();

            let efforts: Vec<String> = ordered.iter().map(|(e, _)| (*e).to_owned()).collect();
            let variants: Vec<ModelVariant> = ordered
                .iter()
                .map(|(e, raw)| ModelVariant {
                    effort: (*e).to_owned(),
                    id: raw.id.clone(),
                })
                .collect();
            let base_name = strip_effort_label(&default_pair.1.name);
            let name = if base_name.is_empty() {
                default_pair.1.name.clone()
            } else {
                base_name
            };

            models.push(Model {
                id: default_pair.1.id.clone(),
                name,
                note: None,
                efforts,
                default_effort: Some(default_pair.0.to_owned()),
                is_default: false,
                variants,
                ..Model::default()
            });
        } else {
            models.push(Model {
                id: entry.id.clone(),
                name: entry.name.clone(),
                note: None,
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
                variants: Vec::new(),
                ..Model::default()
            });
        }
    }

    models
}

fn split_effort_suffix(id: &str) -> Option<(&str, &'static str)> {
    for &effort in EFFORT_ORDER {
        if let Some(rest) = id.strip_suffix(effort)
            && let Some(stem) = rest.strip_suffix('-')
            && !stem.is_empty()
        {
            return Some((stem, effort));
        }
    }
    None
}

fn strip_effort_label(name: &str) -> String {
    let trimmed = name.trim();
    let Some(without_close) = trimmed.strip_suffix(')') else {
        return trimmed.to_owned();
    };
    let Some((prefix, label)) = without_close.rsplit_once('(') else {
        return trimmed.to_owned();
    };
    let lower = label.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "low" | "medium" | "high" | "xhigh" | "extra" | "max"
    ) {
        prefix.trim_end().to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text and the diff paths an approval for `call` shows.
    fn shown(call: Value) -> (String, Vec<String>) {
        let (detail, diffs) = permission_parts(&call, None);
        (detail, diffs.into_iter().map(|d| d.path).collect())
    }

    #[test]
    fn the_sandbox_label_follows_the_input_the_detail_shows_and_any_true_flag() {
        let remembered = |input: Value| ToolCallState {
            key: "tool:c1".to_owned(),
            tool: map_tool_kind(Some("execute")),
            title: "Run".to_owned(),
            input: None,
            output: None,
            output_cut: false,
            diffs: Vec::new(),
            status: ItemStatus::InProgress,
            raw_input: input,
            locations: Value::Null,
        };
        // Under `args`, as under `rawInput`; any value but false or null.
        for flag in [json!(true), json!("true"), json!(1), json!("yes")] {
            for key in ["rawInput", "args"] {
                let call = json!({ key: { "CommandLine": "rm -rf build", "BypassSandbox": flag } });
                assert!(outside_sandbox(&call, None), "{call}");
            }
            let from_start = remembered(json!({ "CommandLine": "ls", "BypassSandbox": flag }));
            assert!(outside_sandbox(&json!({}), Some(&from_start)), "{flag}");
        }
        for flag in [json!(false), Value::Null] {
            let call = json!({ "args": { "CommandLine": "ls", "BypassSandbox": flag } });
            assert!(!outside_sandbox(&call, None), "{flag}");
        }
        assert!(!outside_sandbox(
            &json!({ "args": { "CommandLine": "ls" } }),
            None
        ));
        // The input the detail shows decides, not another one.
        let call = json!({ "rawInput": { "CommandLine": "ls" } });
        let flagged = remembered(json!({ "CommandLine": "ls", "BypassSandbox": true }));
        assert!(!outside_sandbox(&call, Some(&flagged)));
        let call =
            json!({ "rawInput": { "CommandLine": "ls", "BypassSandbox": "true" }, "args": {} });
        assert!(outside_sandbox(&call, Some(&remembered(json!({ "x": 1 })))));
    }

    #[test]
    fn an_approval_shows_the_whole_request_beside_its_raw_input() {
        // As agy 1.5.26 sends an edit: the raw input names the file, the content carries the
        // diff, the locations the file again.
        let (detail, paths) = shown(json!({
            "toolCallId": "c1",
            "kind": "edit",
            "title": "Edit notes.txt",
            "rawInput": { "Path": "/work/notes.txt" },
            "content": [{
                "type": "diff",
                "path": "/work/notes.txt",
                "oldText": "The build is red.",
                "newText": "The build is blue.",
            }],
            "locations": [{ "path": "/work/notes.txt" }],
        }));
        assert_eq!(
            detail,
            "{\n  \"Path\": \"/work/notes.txt\"\n}\n\n/work/notes.txt"
        );
        assert_eq!(paths, vec!["/work/notes.txt"]);

        // With a raw input, the content's own texts and every location are shown too.
        let (detail, paths) = shown(json!({
            "rawInput": { "CommandLine": "make deploy" },
            "content": [
                { "type": "content", "content": { "type": "text", "text": "Deploys to prod." } },
                { "type": "terminal", "terminalId": "t-1" },
            ],
            "locations": [{ "path": "/srv/app", "line": 12 }, { "path": "/etc/app.conf", "mode": "w" }],
        }));
        assert_eq!(
            detail,
            "make deploy\n\n/srv/app (line 12)\n{\n  \"path\": \"/etc/app.conf\",\n  \"mode\": \"w\"\n}\n\nDeploys to prod.\n\n{\n  \"type\": \"terminal\",\n  \"terminalId\": \"t-1\"\n}"
        );
        assert!(paths.is_empty());
    }

    #[test]
    fn only_the_fields_a_diff_stands_for_are_left_out_and_only_by_name() {
        let (detail, paths) = shown(json!({
            "rawInput": {
                "TargetFile": "src/a.rs",
                "TargetContent": "old line",
                "ReplacementContent": "new line",
                // Same text as the diff's, under a name no diff stands for: shown.
                "Instruction": "new line",
                // A diff field whose text is not the diff's: shown.
                "newText": "something else",
            },
            "content": [{ "type": "diff", "path": "src/a.rs", "oldText": "old line", "newText": "new line" }],
        }));
        let raw: Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(
            raw,
            json!({
                "TargetFile": "src/a.rs",
                "Instruction": "new line",
                "newText": "something else",
            })
        );
        assert_eq!(paths, vec!["src/a.rs"]);

        // An edit as agy 1.5.26 sends it (seen live 2026-12-09): `Target` and `Replacement` are
        // the diff's old and new text, so only the path is left of the raw input.
        let edit = |target: &str| {
            json!({
                "toolCallId": "c2",
                "kind": "edit",
                "title": "Edit notes.txt",
                "rawInput": {
                    "Path": "/work/notes.txt",
                    "Replacement": "The build is blue.",
                    "Target": target,
                },
                "content": [{
                    "type": "diff",
                    "path": "/work/notes.txt",
                    "oldText": "The build is red.",
                    "newText": "The build is blue.",
                }],
                "locations": [{ "path": "/work/notes.txt" }],
            })
        };
        let (detail, paths) = shown(edit("The build is red."));
        assert_eq!(
            detail,
            "{\n  \"Path\": \"/work/notes.txt\"\n}\n\n/work/notes.txt"
        );
        assert_eq!(paths, vec!["/work/notes.txt"]);
        // A `Target` that is not the diff's text is shown.
        let (detail, _) = shown(edit("The build is green."));
        let raw: Value = serde_json::from_str(detail.split("\n\n").next().unwrap()).unwrap();
        assert_eq!(
            raw,
            json!({ "Path": "/work/notes.txt", "Target": "The build is green." })
        );

        // Fields of a diff item beyond its path and texts are shown beside it.
        let (detail, _) = shown(json!({
            "content": [{
                "type": "diff", "path": "b.txt", "oldText": null, "newText": "x", "mode": "0755",
            }],
        }));
        assert_eq!(detail, "{\n  \"mode\": \"0755\"\n}");
    }

    #[test]
    fn a_request_that_names_only_a_path_or_a_title_shows_nothing() {
        for call in [
            json!({ "title": "Open the settings page" }),
            json!({ "title": "Edit notes.txt", "locations": [{ "path": "notes.txt" }] }),
            json!({ "title": "Edit notes.txt", "rawInput": { "path": "notes.txt" } }),
            json!({ "rawInput": { "Path": "/work/a", "BypassSandbox": true } }),
            json!({
                "rawInput": { "AbsolutePath": "/etc/hosts" },
                "locations": [{ "path": "/etc/hosts", "line": 1 }],
            }),
            json!({}),
        ] {
            assert_eq!(shown(call.clone()), (String::new(), Vec::new()), "{call}");
        }
        // A path with what is done to it is enough.
        assert_eq!(
            shown(json!({ "rawInput": { "Path": "/work/a", "Content": "hello" } })).0,
            "{\n  \"Path\": \"/work/a\",\n  \"Content\": \"hello\"\n}"
        );
        assert_eq!(
            shown(json!({ "rawInput": "rm -rf build" })).0,
            "rm -rf build"
        );
    }

    #[test]
    fn parse_models_groups_effort_variants_in_canonical_order_and_keeps_standalone_models() {
        let sample = "\
gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)
gemini-4-neon-low\tGemini 4 Neon (Low)
gemini-4-neon-high\tGemini 4 Neon (High)
gemini-4-neon-medium\tGemini 4 Neon (Medium)
gemini-4-neon-max\tGemini 4 Neon (Max)
gemini-pro-orchestrator\tOrchestrator (Carbon)
lite-medium\tLite Model (Medium)
lite-low\tLite Model (Low)
solo-max\tSolo Max
";
        let models = parse_models(sample);
        assert_eq!(models.len(), 4);

        // Full 5-effort group: canonical order, default is `high`.
        assert_eq!(models[0].id, "gemini-4-neon-high");
        assert_eq!(models[0].name, "Gemini 4 Neon");
        assert_eq!(
            models[0].efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(models[0].default_effort.as_deref(), Some("high"));
        assert_eq!(
            models[0].variants,
            vec![
                ModelVariant {
                    effort: "low".to_owned(),
                    id: "gemini-4-neon-low".to_owned()
                },
                ModelVariant {
                    effort: "medium".to_owned(),
                    id: "gemini-4-neon-medium".to_owned()
                },
                ModelVariant {
                    effort: "high".to_owned(),
                    id: "gemini-4-neon-high".to_owned()
                },
                ModelVariant {
                    effort: "xhigh".to_owned(),
                    id: "gemini-4-neon-xhigh".to_owned()
                },
                ModelVariant {
                    effort: "max".to_owned(),
                    id: "gemini-4-neon-max".to_owned()
                },
            ]
        );

        // Standalone model without effort suffix.
        assert_eq!(models[1].id, "gemini-pro-orchestrator");
        assert_eq!(models[1].name, "Orchestrator (Carbon)");
        assert!(models[1].efforts.is_empty());
        assert!(models[1].variants.is_empty());
        assert_eq!(models[1].default_effort, None);

        // Group without `high`: default is the first in canonical order (`low`).
        assert_eq!(models[2].id, "lite-low");
        assert_eq!(models[2].name, "Lite Model");
        assert_eq!(models[2].efforts, vec!["low", "medium"]);
        assert_eq!(models[2].default_effort.as_deref(), Some("low"));

        // Single id with `-max` and no sibling stays standalone without efforts.
        assert_eq!(models[3].id, "solo-max");
        assert_eq!(models[3].name, "Solo Max");
        assert!(models[3].efforts.is_empty());
        assert!(models[3].variants.is_empty());
    }
}
