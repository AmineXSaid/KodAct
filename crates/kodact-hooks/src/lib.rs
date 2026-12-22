//! Hooks: user commands run at lifecycle events.
//!
//! Configuration (settings `hooks`):
//! `{"PreToolUse": [{"matcher": "Bash|Edit", "hooks": [{"type": "command", "command": "...", "timeout": 60}]}]}`.
//! Each matching command gets the event as JSON on stdin. Exit 0 = success
//! (stdout may be a JSON decision), exit 2 = block, anything else = a
//! non-blocking error. What "block" means depends on the event; the engine
//! applies that (see [`HookEvent::exit2_effect`]).
//!
//! A host on the stream-json protocol can register its own hooks in
//! `initialize` (`hooks: {"PreToolUse": [{"matcher", "hookCallbackIds", "timeout"}]}`):
//! [`HookRunner::add_callback_hooks`]. Each matching callback is a `hook_callback` request to the host,
//! whose answer is read exactly as a command hook's JSON on exit 0.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use kodact_platform::shell::ShellChoice;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    UserPromptSubmit,
    Stop,
    SubagentStop,
    SessionStart,
    SessionEnd,
    PreCompact,
    Notification,
}

/// Who sees a hook's stderr when it exits with code 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit2Effect {
    /// Blocks the action; stderr goes to the model.
    BlockToModel,
    /// Cannot block (it already happened); stderr goes to the model.
    FeedbackToModel,
    /// Blocks the action; stderr goes to the user only.
    BlockToUser,
    /// Nothing to block; stderr goes to the user.
    UserOnly,
}

impl HookEvent {
    pub const ALL: [HookEvent; 10] = [
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::PostToolUseFailure,
        HookEvent::UserPromptSubmit,
        HookEvent::Stop,
        HookEvent::SubagentStop,
        HookEvent::SessionStart,
        HookEvent::SessionEnd,
        HookEvent::PreCompact,
        HookEvent::Notification,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::PostToolUseFailure => "PostToolUseFailure",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::Stop => "Stop",
            HookEvent::SubagentStop => "SubagentStop",
            HookEvent::SessionStart => "SessionStart",
            HookEvent::SessionEnd => "SessionEnd",
            HookEvent::PreCompact => "PreCompact",
            HookEvent::Notification => "Notification",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }

    /// Contract C11.
    pub fn exit2_effect(&self) -> Exit2Effect {
        match self {
            HookEvent::PreToolUse | HookEvent::Stop | HookEvent::SubagentStop => Exit2Effect::BlockToModel,
            HookEvent::PostToolUse | HookEvent::PostToolUseFailure => Exit2Effect::FeedbackToModel,
            HookEvent::UserPromptSubmit => Exit2Effect::BlockToUser,
            HookEvent::PreCompact | HookEvent::Notification | HookEvent::SessionStart | HookEvent::SessionEnd => {
                Exit2Effect::UserOnly
            }
        }
    }

    /// Events whose plain (non-JSON) stdout on exit 0 is added to the model's context.
    pub fn stdout_is_context(&self) -> bool {
        matches!(self, HookEvent::UserPromptSubmit | HookEvent::SessionStart)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookCommand {
    /// The shell command; for an HTTP hook, its URL (what messages name it by).
    pub command: String,
    pub timeout: Duration,
    /// `type: "http"`: POST the event to a URL instead of running a command.
    pub http: Option<HttpHook>,
    /// A hook the SDK host registered (`initialize` `hooks`): the host runs it when KodAct
    /// sends `hook_callback` with this id. `command` only names it then.
    pub callback: Option<String>,
}

/// An HTTP hook: the event's JSON is POSTed to `url`, and a 2xx answer's body is read like a
/// command hook's stdout. Any other status, or no answer, is a non-blocking error: an HTTP hook
/// blocks only through its JSON (`decision`, `permissionDecision`, `continue`).
#[derive(Debug, Clone, PartialEq)]
pub struct HttpHook {
    pub url: String,
    /// Header values may name environment variables (`$VAR`, `${VAR}`), but only those in
    /// `allowed_env_vars`: a settings file cannot read the rest of the environment into a request.
    pub headers: Vec<(String, String)>,
    pub allowed_env_vars: Vec<String>,
}

/// Runs the hooks an SDK host registered: sends it the hook's input and takes back its output
/// (the JSON a command hook would print).
#[async_trait::async_trait]
pub trait HookCallbacks: Send + Sync {
    async fn call(&self, callback_id: &str, input: Value, tool_use_id: Option<String>) -> Result<Value, String>;
}

/// Where the host's hook callbacks go once it has registered some; shared by every clone.
#[derive(Clone, Default)]
pub struct CallbackSlot(pub std::sync::Arc<std::sync::RwLock<Option<std::sync::Arc<dyn HookCallbacks>>>>);

/// Told when each hook starts and ends (`hook_started`, `hook_response`), for hosts that show
/// hook activity (`--include-hook-events`).
pub type HookObserver = std::sync::Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone, Default)]
pub struct ObserverSlot(pub Option<HookObserver>);

impl std::fmt::Debug for ObserverSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ObserverSlot")
    }
}

impl std::fmt::Debug for CallbackSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.read().unwrap().is_some() { "CallbackSlot(set)" } else { "CallbackSlot(empty)" })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Matcher {
    /// `None` matches everything.
    pub pattern: Option<String>,
    pub hooks: Vec<HookCommand>,
}

impl Matcher {
    pub fn matches(&self, value: Option<&str>) -> bool {
        pattern_matches(self.pattern.as_deref(), value)
    }
}

/// A matcher pattern against the event's value: none, empty or `*` match everything;
/// otherwise the exact value or an anchored regex.
fn pattern_matches(pattern: Option<&str>, value: Option<&str>) -> bool {
    let Some(p) = pattern.filter(|p| !p.is_empty() && *p != "*") else { return true };
    let Some(v) = value else { return false };
    if p == v {
        return true;
    }
    regex::Regex::new(&format!("^(?:{p})$")).map(|r| r.is_match(v)).unwrap_or(false)
}

/// Parsed `hooks` settings.
#[derive(Debug, Clone, Default)]
pub struct HooksConfig {
    pub events: HashMap<HookEvent, Vec<Matcher>>,
}

impl HooksConfig {
    /// Parse the settings `hooks` object; unknown events and malformed entries are reported.
    pub fn from_settings(v: Option<&Value>) -> (Self, Vec<String>) {
        let mut cfg = HooksConfig::default();
        let mut errors = vec![];
        let Some(obj) = v.and_then(Value::as_object) else { return (cfg, errors) };
        for (name, list) in obj {
            let Some(event) = HookEvent::parse(name) else {
                errors.push(format!("unknown hook event {name}"));
                continue;
            };
            for m in list.as_array().into_iter().flatten() {
                let hooks: Vec<HookCommand> = m
                    .get("hooks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|h| {
                        let timeout = h
                            .get("timeout")
                            .and_then(Value::as_f64)
                            .map(Duration::from_secs_f64)
                            .unwrap_or(DEFAULT_TIMEOUT);
                        match h.get("type").and_then(Value::as_str).unwrap_or("command") {
                            "command" => {
                                let command = h.get("command").and_then(Value::as_str)?.to_string();
                                Some(HookCommand { command, timeout, http: None, callback: None })
                            }
                            "http" => {
                                let Some(url) = h.get("url").and_then(Value::as_str) else {
                                    errors.push(format!("{name}: an http hook needs a url"));
                                    return None;
                                };
                                let headers = h
                                    .get("headers")
                                    .and_then(Value::as_object)
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                                    .collect();
                                let allowed_env_vars = h
                                    .get("allowedEnvVars")
                                    .and_then(Value::as_array)
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect();
                                let http = HttpHook { url: url.to_string(), headers, allowed_env_vars };
                                Some(HookCommand {
                                    command: url.to_string(),
                                    timeout,
                                    http: Some(http),
                                    callback: None,
                                })
                            }
                            other => {
                                errors.push(format!("{name}: {other} hooks are not supported"));
                                None
                            }
                        }
                    })
                    .collect();
                if hooks.is_empty() {
                    continue;
                }
                let pattern = m.get("matcher").and_then(Value::as_str).map(str::to_string);
                cfg.events.entry(event).or_default().push(Matcher { pattern, hooks });
            }
        }
        (cfg, errors)
    }

    pub fn is_empty(&self) -> bool {
        self.events.values().all(|v| v.is_empty())
    }

    pub fn has(&self, event: HookEvent) -> bool {
        self.events.get(&event).map(|v| !v.is_empty()).unwrap_or(false)
    }

    /// Add `other`'s matchers after this config's own.
    pub fn extend(&mut self, other: HooksConfig) {
        for (event, matchers) in other.events {
            self.events.entry(event).or_default().extend(matchers);
        }
    }
}

/// Combined result of all hooks that ran for one event.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HookOutcome {
    /// Exit 2 or `decision: "block"`: the reason text (stderr or `reason`).
    pub blocked: Option<String>,
    /// PreToolUse `permissionDecision`: "allow" | "deny" | "ask" with reason.
    pub permission: Option<(String, String)>,
    pub updated_input: Option<Value>,
    pub additional_context: Vec<String>,
    /// `continue: false`: stop the whole run, with this reason.
    pub stop: Option<String>,
    /// `systemMessage`s and non-blocking errors to show the user.
    pub user_messages: Vec<String>,
    pub suppress_output: bool,
    /// How many hook commands ran.
    pub ran: usize,
}

fn rank(decision: &str) -> u8 {
    match decision {
        "deny" => 3,
        "ask" => 2,
        "allow" => 1,
        _ => 0,
    }
}

impl HookOutcome {
    fn absorb(&mut self, event: HookEvent, code: Option<i32>, stdout: &str, stderr: &str, command: &str) {
        self.ran += 1;
        match code {
            Some(0) => {
                let trimmed = stdout.trim();
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(Value::Object(o)) => self.absorb_json(event, &Value::Object(o)),
                    // Meant as a decision and unreadable: said, or a hook that blocks calls would
                    // stop blocking them with nobody the wiser.
                    Err(e) if trimmed.starts_with('{') && !event.stdout_is_context() => self.user_messages.push(
                        format!("{} hook ignored: its output is not valid JSON ({e}): {command}", event.as_str()),
                    ),
                    _ if event.stdout_is_context() && !trimmed.is_empty() => {
                        self.additional_context.push(trimmed.to_string())
                    }
                    _ => {}
                }
            }
            Some(2) => {
                let msg = if stderr.trim().is_empty() {
                    format!("blocked by hook: {command}")
                } else {
                    stderr.trim().to_string()
                };
                self.blocked = Some(match self.blocked.take() {
                    Some(prev) => format!("{prev}\n{msg}"),
                    None => msg,
                });
            }
            other => {
                let code = other.map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
                self.user_messages.push(format!("{} hook error (exit {code}): {}", event.as_str(), stderr.trim()));
            }
        }
    }

    fn absorb_json(&mut self, event: HookEvent, v: &Value) {
        if v.get("continue").and_then(Value::as_bool) == Some(false) {
            self.stop = Some(v.get("stopReason").and_then(Value::as_str).unwrap_or("stopped by hook").to_string());
        }
        if v.get("suppressOutput").and_then(Value::as_bool) == Some(true) {
            self.suppress_output = true;
        }
        if let Some(m) = v.get("systemMessage").and_then(Value::as_str) {
            self.user_messages.push(m.to_string());
        }
        if v.get("decision").and_then(Value::as_str) == Some("block") {
            let reason = v.get("reason").and_then(Value::as_str).unwrap_or("blocked by hook").to_string();
            self.blocked = Some(match self.blocked.take() {
                Some(prev) => format!("{prev}\n{reason}"),
                None => reason,
            });
        }
        let Some(hso) = v.get("hookSpecificOutput") else { return };
        if event == HookEvent::PreToolUse {
            if let Some(d) = hso.get("permissionDecision").and_then(Value::as_str) {
                let reason = hso.get("permissionDecisionReason").and_then(Value::as_str).unwrap_or("").to_string();
                if self.permission.as_ref().map(|(p, _)| rank(d) > rank(p)).unwrap_or(true) {
                    self.permission = Some((d.to_string(), reason));
                }
            }
            if let Some(u) = hso.get("updatedInput").filter(|u| u.is_object()) {
                self.updated_input = Some(u.clone());
            }
        }
        if let Some(c) = hso.get("additionalContext").and_then(Value::as_str) {
            self.additional_context.push(c.to_string());
        }
    }
}

/// Session facts every hook input carries.
#[derive(Debug, Clone, Default)]
pub struct HookBase {
    pub session_id: String,
    pub transcript_path: Option<PathBuf>,
    pub cwd: PathBuf,
    pub project_dir: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct HookRunner {
    pub config: HooksConfig,
    pub base: HookBase,
    /// `--bare` / `--safe-mode`: hooks never run.
    pub disabled: bool,
    /// The session's shell; `None` uses the one found from the process environment.
    pub shell: Option<ShellChoice>,
    /// Hooks added while the session runs (a skill's `hooks` frontmatter), kept
    /// for the rest of the session. Shared by every clone of this runner, so
    /// sub-agents see them too.
    pub session: std::sync::Arc<std::sync::RwLock<HooksConfig>>,
    /// The SDK host's hook callbacks, once `initialize` registered some.
    pub callbacks: CallbackSlot,
    /// Hears each hook start and end.
    pub observer: ObserverSlot,
}

impl HookRunner {
    pub fn new(config: HooksConfig, base: HookBase) -> Self {
        HookRunner {
            config,
            base,
            disabled: false,
            shell: None,
            session: Default::default(),
            callbacks: Default::default(),
            observer: Default::default(),
        }
    }

    pub fn enabled_for(&self, event: HookEvent) -> bool {
        !self.disabled && (self.config.has(event) || self.session.read().unwrap().has(event))
    }

    /// Keep `hooks` (the settings `hooks` shape) for the rest of the session.
    /// Returns what could not be read.
    pub fn add_session_hooks(&self, hooks: &Value) -> Vec<String> {
        let (cfg, errors) = HooksConfig::from_settings(Some(hooks));
        self.session.write().unwrap().extend(cfg);
        errors
    }

    /// Keep the hooks an SDK host registered in `initialize`
    /// (`{"PreToolUse": [{"matcher": "Bash", "hookCallbackIds": ["hook_0"], "timeout": 30}]}`) for
    /// the rest of the session; `cb` runs them. Returns what could not be read.
    pub fn add_callback_hooks(&self, hooks: &Value, cb: std::sync::Arc<dyn HookCallbacks>) -> Vec<String> {
        let mut errors = vec![];
        let mut cfg = HooksConfig::default();
        for (name, list) in hooks.as_object().into_iter().flatten() {
            let Some(event) = HookEvent::parse(name) else {
                errors.push(format!("unknown hook event {name}"));
                continue;
            };
            for m in list.as_array().into_iter().flatten() {
                let timeout =
                    m.get("timeout").and_then(Value::as_f64).map(Duration::from_secs_f64).unwrap_or(DEFAULT_TIMEOUT);
                let hooks: Vec<HookCommand> = m
                    .get("hookCallbackIds")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|id| HookCommand {
                        command: format!("SDK hook {id}"),
                        timeout,
                        http: None,
                        callback: Some(id.to_string()),
                    })
                    .collect();
                if !hooks.is_empty() {
                    let pattern = m.get("matcher").and_then(Value::as_str).map(str::to_string);
                    cfg.events.entry(event).or_default().push(Matcher { pattern, hooks });
                }
            }
        }
        *self.callbacks.0.write().unwrap() = Some(cb);
        self.session.write().unwrap().extend(cfg);
        errors
    }

    /// Run every matching hook for `event` in parallel and combine the results.
    /// `match_value` is what matchers test (tool name, SessionStart source, PreCompact trigger).
    pub async fn run(
        &self,
        event: HookEvent,
        match_value: Option<&str>,
        mode: &str,
        fields: Value,
        cancel: &CancellationToken,
    ) -> HookOutcome {
        let mut out = HookOutcome::default();
        if !self.enabled_for(event) {
            return out;
        }
        let commands: Vec<HookCommand> = if self.disabled {
            vec![]
        } else {
            let session = self.session.read().unwrap().events.get(&event).cloned().unwrap_or_default();
            self.config
                .events
                .get(&event)
                .into_iter()
                .flatten()
                .chain(session.iter())
                .filter(|m| m.matches(match_value))
                .flat_map(|m| m.hooks.iter().cloned())
                .collect()
        };
        if commands.is_empty() {
            return out;
        }
        tracing::debug!(event = event.as_str(), matcher = ?match_value, hooks = commands.len(), "running hooks");
        let mut input = json!({
            "session_id": self.base.session_id,
            "transcript_path": self.base.transcript_path,
            "cwd": self.base.cwd,
            "permission_mode": mode,
            "hook_event_name": event.as_str(),
        });
        if let (Value::Object(a), Value::Object(b)) = (&mut input, fields) {
            a.extend(b);
        }
        let stdin = serde_json::to_string(&input).unwrap_or_default();
        let shell = self.shell.as_ref().unwrap_or_else(|| kodact_platform::shell::detect());
        let cb = self.callbacks.0.read().unwrap().clone();
        let tool_use_id = input.get("tool_use_id").and_then(Value::as_str).map(str::to_string);
        let observer = self.observer.0.clone();
        let runs = commands.iter().map(|c| {
            let (cb, input, tool_use_id, stdin) = (cb.clone(), input.clone(), tool_use_id.clone(), &stdin);
            let observer = observer.clone();
            async move {
                let hook_id = uuid::Uuid::new_v4().to_string();
                let about = json!({"hook_id": hook_id, "hook_name": c.command, "hook_event": event.as_str()});
                if let Some(o) = &observer {
                    o("hook_started", about.clone());
                }
                let r = match (&c.callback, cb) {
                    (Some(id), Some(cb)) => run_callback(&*cb, id, input, tool_use_id, c.timeout, cancel).await,
                    (Some(id), None) => (Some(1), String::new(), format!("SDK hook {id}: the host isn't connected")),
                    (None, _) => match &c.http {
                        Some(http) => run_http(http, c.timeout, stdin, cancel).await,
                        None => run_one(shell, c, stdin, &self.base, cancel).await,
                    },
                };
                if let Some(o) = &observer {
                    let (code, stdout, stderr) = &r;
                    let mut v = about;
                    v["output"] = json!(format!("{stdout}{stderr}"));
                    v["stdout"] = json!(stdout);
                    v["stderr"] = json!(stderr);
                    v["exit_code"] = json!(code);
                    v["outcome"] = json!(match code {
                        Some(0) => "success",
                        Some(2) => "blocking",
                        _ => "error",
                    });
                    o("hook_response", v);
                }
                r
            }
        });
        for (cmd, (code, stdout, stderr)) in commands.iter().zip(futures::future::join_all(runs).await) {
            out.absorb(event, code, &stdout, &stderr, &cmd.command);
        }
        out
    }
}

/// An SDK host's hook: its answer is read like a command hook's JSON output on exit 0.
async fn run_callback(
    cb: &dyn HookCallbacks,
    id: &str,
    input: Value,
    tool_use_id: Option<String>,
    timeout: Duration,
    cancel: &CancellationToken,
) -> (Option<i32>, String, String) {
    tokio::select! {
        r = cb.call(id, input, tool_use_id) => match r {
            Ok(v) if v.is_null() => (Some(0), String::new(), String::new()),
            Ok(v) => (Some(0), v.to_string(), String::new()),
            Err(e) => (Some(1), String::new(), format!("SDK hook {id} failed: {e}")),
        },
        _ = tokio::time::sleep(timeout) => (Some(124), String::new(), format!("SDK hook {id} timed out after {timeout:?}")),
        _ = cancel.cancelled() => (Some(130), String::new(), "hook cancelled".into()),
    }
}

/// `$VAR` and `${VAR}` in a header value, for the names `allowed` lists; any other name, and an
/// unset one, becomes empty.
pub fn expand_header(value: &str, allowed: &[String], env: impl Fn(&str) -> Option<String>) -> String {
    let re = regex::Regex::new(r"\$(?:\{([A-Za-z_][A-Za-z0-9_]*)\}|([A-Za-z_][A-Za-z0-9_]*))").expect("valid");
    re.replace_all(value, |c: &regex::Captures| {
        let name = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or_default();
        if allowed.iter().any(|a| a == name) {
            env(name).unwrap_or_default()
        } else {
            String::new()
        }
    })
    .into_owned()
}

/// One HTTP hook, answered in the same shape as a command: `(exit code, stdout, stderr)`. A 2xx
/// is exit 0 with the body as stdout; anything else is a non-blocking error (exit 1).
async fn run_http(
    hook: &HttpHook,
    timeout: Duration,
    body: &str,
    cancel: &CancellationToken,
) -> (Option<i32>, String, String) {
    let client = match reqwest::Client::builder().timeout(timeout).build() {
        Ok(c) => c,
        Err(e) => return (Some(1), String::new(), format!("http hook {}: {e}", hook.url)),
    };
    let mut req = client.post(&hook.url).header("content-type", "application/json").body(body.to_string());
    for (k, v) in &hook.headers {
        req = req.header(k, expand_header(v, &hook.allowed_env_vars, |n| std::env::var(n).ok()));
    }
    let call = async {
        let resp = req.send().await.map_err(|e| format!("http hook {}: {e}", hook.url))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| format!("http hook {}: {e}", hook.url))?;
        if status.is_success() {
            Ok(text)
        } else {
            Err(format!("http hook {} answered {status}", hook.url))
        }
    };
    tokio::select! {
        r = call => match r {
            Ok(text) => (Some(0), text, String::new()),
            Err(e) => (Some(1), String::new(), e),
        },
        _ = cancel.cancelled() => (Some(130), String::new(), "hook cancelled".into()),
    }
}

async fn run_one(
    shell: &ShellChoice,
    cmd: &HookCommand,
    stdin: &str,
    base: &HookBase,
    cancel: &CancellationToken,
) -> (Option<i32>, String, String) {
    let not_started = |why: String| (Some(1), String::new(), format!("could not start hook `{}`: {why}", cmd.command));
    let shell = match shell {
        Ok(s) => s,
        Err(m) => return not_started(m.to_string()),
    };
    // Windows: the script file must outlive the process.
    let (std_cmd, _script) = match shell.command(&shell.script(&cmd.command, None)) {
        Ok(c) => c,
        Err(e) => return not_started(e.to_string()),
    };
    let mut std_cmd = std_cmd;
    kodact_platform::process::no_window(&mut std_cmd);
    let mut c = Command::from(std_cmd);
    c.current_dir(&base.cwd)
        .env("KODACT_PROJECT_DIR", &base.project_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => return not_started(format!("could not start {}: {e}", shell.program.display())),
    };
    if let Some(mut si) = child.stdin.take() {
        let data = stdin.as_bytes().to_vec();
        tokio::spawn(async move {
            let _ = si.write_all(&data).await;
        });
    }
    let mut so = child.stdout.take().expect("piped");
    let mut se = child.stderr.take().expect("piped");
    let read = async {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let _ = tokio::join!(so.read_to_end(&mut a), se.read_to_end(&mut b));
        let status = child.wait().await.ok().and_then(|s| s.code());
        (status, String::from_utf8_lossy(&a).into_owned(), String::from_utf8_lossy(&b).into_owned())
    };
    tokio::select! {
        r = read => r,
        _ = tokio::time::sleep(cmd.timeout) => (Some(124), String::new(), format!("hook timed out after {:?}: {}", cmd.timeout, cmd.command)),
        _ = cancel.cancelled() => (Some(130), String::new(), "hook cancelled".into()),
    }
}

#[cfg(test)]
mod tests;
