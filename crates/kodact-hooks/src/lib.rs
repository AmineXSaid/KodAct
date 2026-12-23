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
const MAX_TIMEOUT: Duration = Duration::from_secs(30 * 24 * 3600);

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
    /// The plugin it comes with.
    pub plugin: Option<HookPlugin>,
}

/// What a plugin's hook is told about its plugin, in its environment.
#[derive(Debug, Clone, PartialEq)]
pub struct HookPlugin {
    pub name: String,
    pub root: PathBuf,
    pub data: PathBuf,
}

impl HookCommand {
    /// The hook as an error names it: the start of its command, and its plugin.
    fn label(&self) -> String {
        let line = self.command.lines().next().unwrap_or_default();
        let mut s: String = line.chars().take(80).collect();
        if s.len() < self.command.len() {
            s.push('…');
        }
        match &self.plugin {
            Some(p) => format!("`{s}` of plugin {}", p.name),
            None => format!("`{s}`"),
        }
    }
}

/// A hook's `timeout` in seconds. Out of range (it ended the program at start) or not a number: the
/// default, and what is wrong with it.
fn timeout_of(v: &Value) -> (Duration, Option<String>) {
    let Some(t) = v.get("timeout").filter(|t| !t.is_null()) else { return (DEFAULT_TIMEOUT, None) };
    let secs = t.as_f64().or_else(|| t.as_str()?.trim().parse().ok()).filter(|s| *s > 0.0);
    match secs.and_then(|s| Duration::try_from_secs_f64(s).ok()).filter(|d| !d.is_zero() && *d <= MAX_TIMEOUT) {
        Some(d) => (d, None),
        None => (DEFAULT_TIMEOUT, Some(format!("timeout {t} is not a number of seconds; 60 is used"))),
    }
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
pub fn pattern_matches(pattern: Option<&str>, value: Option<&str>) -> bool {
    let Some(p) = pattern.filter(|p| !p.is_empty() && *p != "*") else { return true };
    let Some(v) = value else { return false };
    if p == v {
        return true;
    }
    regex::Regex::new(&format!("^(?:{p})$")).map(|r| r.is_match(v)).unwrap_or(false)
}

/// Why a matcher can't be read, if it can't.
pub fn pattern_error(pattern: &str) -> Option<String> {
    if pattern == "*" {
        return None;
    }
    let e = regex::Regex::new(&format!("^(?:{pattern})$")).err()?;
    let why = e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ").to_string();
    Some(format!("the matcher {pattern:?} is not a valid pattern ({why})"))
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
            // A hook written in another shape was dropped without a word, and what it guards ran.
            let Some(list) = list.as_array() else {
                errors.push(format!(
                    "{name} must be a list: [{{\"matcher\": \"…\", \"hooks\": [{{…}}]}}]. Its hooks don't run"
                ));
                continue;
            };
            for m in list {
                let Some(entries) = m.get("hooks").and_then(Value::as_array) else {
                    errors.push(format!(
                        "{name}: an entry has no \"hooks\" list, so nothing of it runs. Write \
                         {{\"matcher\": \"…\", \"hooks\": [{{\"type\": \"command\", \"command\": \"…\"}}]}}"
                    ));
                    continue;
                };
                let pattern = match m.get("matcher") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(p)) => Some(p.clone()),
                    // `["Edit", "Write"]`
                    Some(Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_string) => {
                        Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("|"))
                    }
                    Some(other) => {
                        errors.push(format!("{name}: the matcher {other} is not a string, so its hook doesn't run"));
                        continue;
                    }
                };
                if let Some(e) = pattern.as_deref().and_then(pattern_error) {
                    errors.push(format!("{name}: {e}, so its hook doesn't run"));
                }
                let hooks: Vec<HookCommand> = entries
                    .iter()
                    .filter_map(|h| {
                        let (timeout, wrong) = timeout_of(h);
                        errors.extend(wrong.map(|w| format!("{name}: {w}")));
                        match h.get("type").and_then(Value::as_str).unwrap_or("command") {
                            "command" => {
                                let Some(command) = h.get("command").and_then(Value::as_str) else {
                                    errors.push(format!("{name}: a hook has no \"command\", so it doesn't run"));
                                    return None;
                                };
                                Some(HookCommand {
                                    command: command.to_string(),
                                    timeout,
                                    http: None,
                                    callback: None,
                                    plugin: None,
                                })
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
                                    plugin: None,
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

    /// Mark every hook as `plugin`'s.
    pub fn of_plugin(mut self, plugin: &HookPlugin) -> Self {
        for h in self.events.values_mut().flatten().flat_map(|m| m.hooks.iter_mut()) {
            h.plugin = Some(plugin.clone());
        }
        self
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

/// The keys that make a JSON object a hook's answer.
const ANSWERS: [&str; 4] = ["decision", "hookSpecificOutput", "permissionDecision", "continue"];

fn rank(decision: &str) -> u8 {
    match decision {
        "deny" => 3,
        "ask" => 2,
        "allow" => 1,
        _ => 0,
    }
}

impl HookOutcome {
    fn absorb(&mut self, event: HookEvent, code: Option<i32>, stdout: &str, stderr: &str, hook: &HookCommand) {
        self.ran += 1;
        let trimmed = stdout.trim();
        match code {
            Some(0) => {
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(Value::Object(o)) => self.absorb_json(event, &Value::Object(o), hook),
                    // Meant as a decision and unreadable: said, or a hook that blocks calls would
                    // stop blocking them with nobody the wiser.
                    Err(e) if trimmed.starts_with('{') && !event.stdout_is_context() => {
                        self.user_messages.push(format!(
                            "{} hook ignored: its output is not valid JSON ({e}): {}",
                            event.as_str(),
                            hook.label()
                        ))
                    }
                    _ if event.stdout_is_context() && !trimmed.is_empty() => {
                        self.additional_context.push(trimmed.to_string())
                    }
                    // A decision after a line of progress ("checking…") is a decision.
                    _ => {
                        let last = trimmed.lines().last().and_then(|l| serde_json::from_str::<Value>(l).ok());
                        if let Some(v) = last.filter(|v| ANSWERS.iter().any(|k| v.get(k).is_some())) {
                            self.absorb_json(event, &v, hook);
                        }
                    }
                }
            }
            Some(2) => {
                let said = serde_json::from_str::<Value>(trimmed).ok();
                let reason = said.as_ref().and_then(|v| v.get("reason")).and_then(Value::as_str).unwrap_or(trimmed);
                self.block(match (stderr.trim(), reason) {
                    ("", "") => format!("blocked by hook: {}", hook.label()),
                    ("", r) => r.to_string(),
                    (e, _) => e.to_string(),
                });
            }
            other => {
                let code = other.map(|c| format!("exit {c}")).unwrap_or_else(|| "stopped by a signal".into());
                let said = if stderr.trim().is_empty() { "it said nothing" } else { stderr.trim() };
                self.user_messages.push(format!("{} hook error ({code}) in {}: {said}", event.as_str(), hook.label()));
            }
        }
    }

    /// Keep the strictest of the hooks' decisions.
    fn permit(&mut self, decision: &str, reason: &str) {
        if self.permission.as_ref().is_none_or(|(p, _)| rank(decision) > rank(p)) {
            self.permission = Some((decision.to_string(), reason.to_string()));
        }
    }

    fn block(&mut self, reason: String) {
        self.blocked = Some(match self.blocked.take() {
            Some(prev) => format!("{prev}\n{reason}"),
            None => reason,
        });
    }

    fn absorb_json(&mut self, event: HookEvent, v: &Value, hook: &HookCommand) {
        if v.get("continue").and_then(Value::as_bool) == Some(false) {
            self.stop = Some(v.get("stopReason").and_then(Value::as_str).unwrap_or("stopped by hook").to_string());
        }
        if v.get("suppressOutput").and_then(Value::as_bool) == Some(true) {
            self.suppress_output = true;
        }
        if let Some(m) = v.get("systemMessage").and_then(Value::as_str) {
            self.user_messages.push(m.to_string());
        }
        let unknown = |key: &str, d: &str, known: &str| {
            format!("{} hook {}: {key} {d:?} is unknown and was ignored; use {known}", event.as_str(), hook.label())
        };
        if let Some(d) = v.get("decision").and_then(Value::as_str) {
            let reason = v.get("reason").and_then(Value::as_str);
            match d.to_ascii_lowercase().as_str() {
                "block" | "deny" => self.block(reason.unwrap_or("blocked by hook").to_string()),
                "approve" | "allow" if event == HookEvent::PreToolUse => self.permit("allow", reason.unwrap_or("")),
                "approve" | "allow" => {}
                _ => self.user_messages.push(unknown("decision", d, "\"block\"")),
            }
        }
        // `permissionDecision` at the top, where the older `decision` goes, is the same answer.
        let top = v.get("permissionDecision").is_some().then_some(v);
        let Some(hso) = v.get("hookSpecificOutput").or(top) else { return };
        if event == HookEvent::PreToolUse {
            if let Some(d) = hso.get("permissionDecision").and_then(Value::as_str) {
                let reason = hso.get("permissionDecisionReason").and_then(Value::as_str).unwrap_or("");
                match d.to_ascii_lowercase().as_str() {
                    "deny" | "block" => self.permit("deny", reason),
                    "allow" | "approve" => self.permit("allow", reason),
                    "ask" => self.permit("ask", reason),
                    _ => self.user_messages.push(unknown("permissionDecision", d, "\"allow\", \"deny\" or \"ask\"")),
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
                let (timeout, wrong) = timeout_of(m);
                errors.extend(wrong.map(|w| format!("{name}: {w}")));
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
                        plugin: None,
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
            out.absorb(event, code, &stdout, &stderr, cmd);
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
    // A redirect to another host isn't followed: the hook's headers (often a key) and the event
    // would go there.
    let within_host = reqwest::redirect::Policy::custom(|a| {
        let at =
            |u: &reqwest::Url| (u.host_str().map(str::to_string), u.port_or_known_default(), u.scheme() == "https");
        match a.previous().last().map(at) {
            Some(from) if from == at(a.url()) && a.previous().len() <= 10 => a.follow(),
            _ => a.stop(),
        }
    });
    let client = match reqwest::Client::builder().timeout(timeout).redirect(within_host).build() {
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
    let not_started = |why: String| (Some(1), String::new(), format!("could not start: {why}"));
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
    kodact_platform::process::own_group(&mut std_cmd);
    let mut c = Command::from(std_cmd);
    c.current_dir(&base.cwd)
        .env("KODACT_PROJECT_DIR", &base.project_dir)
        .env("CLAUDE_PROJECT_DIR", &base.project_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A plugin's scripts read their folder from the environment as well as from the command.
    for (key, dir) in cmd.plugin.iter().flat_map(|p| [("PLUGIN_ROOT", &p.root), ("PLUGIN_DATA", &p.data)]) {
        c.env(format!("KODACT_{key}"), dir).env(format!("CLAUDE_{key}"), dir);
    }
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => return not_started(format!("{}: {e}", shell.program.display())),
    };
    // Stopped (its time is up, the turn was interrupted), a hook takes what it started with it.
    let mut tree = StopTree(child.id().map(kodact_platform::process::ProcessTree::attach));
    if let Some(mut si) = child.stdin.take() {
        let data = stdin.as_bytes().to_vec();
        tokio::spawn(async move {
            let _ = si.write_all(&data).await;
        });
    }
    let out = collect(child.stdout.take().expect("piped"));
    let err = collect(child.stderr.take().expect("piped"));
    let run = async {
        let status = child.wait().await.ok().and_then(|s| s.code());
        // The hook has ended. What it left running in the background may hold its output open for
        // hours: only what is written by now is read.
        let _ = tokio::time::timeout(LEFTOVER_OUTPUT, async {
            let _ = tokio::join!(out.1, err.1);
        })
        .await;
        let text = |b: &Collected| String::from_utf8_lossy(&b.lock().unwrap()).into_owned();
        (status, text(&out.0), text(&err.0))
    };
    tokio::select! {
        r = run => {
            tree.0 = None;
            r
        }
        _ = tokio::time::sleep(cmd.timeout) => (Some(124), String::new(), format!("timed out after {:?} and was stopped", cmd.timeout)),
        _ = cancel.cancelled() => (Some(130), String::new(), "hook cancelled".into()),
    }
}

/// How long a hook's output is still read once the hook itself has ended.
const LEFTOVER_OUTPUT: Duration = Duration::from_millis(300);

type Collected = std::sync::Arc<std::sync::Mutex<Vec<u8>>>;

/// Read a pipe as it fills, so that what has come is there even if it never closes.
fn collect(mut from: impl tokio::io::AsyncRead + Unpin + Send + 'static) -> (Collected, tokio::task::JoinHandle<()>) {
    let buf = Collected::default();
    let into = buf.clone();
    let task = tokio::spawn(async move {
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = from.read(&mut chunk).await {
            into.lock().unwrap().extend_from_slice(&chunk[..n]);
        }
    });
    (buf, task)
}

/// Stops the processes it holds when dropped.
struct StopTree(Option<kodact_platform::process::ProcessTree>);

impl Drop for StopTree {
    fn drop(&mut self) {
        if let Some(t) = &self.0 {
            t.kill();
        }
    }
}

#[cfg(test)]
mod tests;
