//! Builds a ready-to-run session from launch options and settings.

pub mod advisor;
pub mod commands;
pub mod debug;
pub mod doctor;
pub mod driver;
pub mod endpoint;
pub mod endpoints;
pub mod glyphs;
pub mod goal;
pub mod import;
mod keyed;
pub mod prompt;
pub mod rules;
pub mod schedule;
pub mod schedule_tools;
pub mod subtask;
pub mod suggest;
pub mod trust;
pub mod view;
pub mod web;

pub use driver::{Driver, Flow, Report};
pub use prompt::PromptSpec;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kodact_api::{
    GeminiConfig, GeminiProvider, MessagesConfig, MessagesProvider, OpenAiConfig, OpenAiProvider, Provider,
};
use kodact_config::{load_memory, load_settings, LoadedSettings, MemoryKind, SettingSource, SettingsOptions};
use kodact_engine::{Engine, EngineConfig, EngineParts, EnvInfo, EventSink, PermissionPrompter, Pricing};
use kodact_hooks::{HookBase, HookRunner, HooksConfig};
use kodact_permissions::{PermissionMode, Rule, RuleSet};
use kodact_session::{FileHistory, LoadedSession, SessionStore, Transcript};
use kodact_tools::{ToolContext, ToolRegistry};
use kodact_types::sdk::{InitInfo, McpServerStatus};
use serde_json::{json, Value};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("{0}")]
    Config(String),
    /// No usable credentials or endpoint.
    #[error("{0}")]
    Auth(String),
    #[error(transparent)]
    Session(#[from] kodact_session::SessionError),
    #[error(transparent)]
    Engine(#[from] kodact_engine::EngineError),
    #[error(transparent)]
    Api(#[from] kodact_api::ApiError),
}

/// How to resume (`--continue`, `--resume [id]`).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Resume {
    #[default]
    New,
    Latest,
    Id(String),
    /// A conversation already in memory (`/branch`, `/cd`, `/reload-*`).
    Loaded(Box<LoadedSession>),
}

/// Everything the command line can say about a session.
#[derive(Clone, Default)]
pub struct LaunchOptions {
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub fallback_models: Vec<String>,
    pub effort: Option<String>,
    /// `--thinking disabled` (0) or `--max-thinking-tokens`: the session's thinking budget,
    /// ahead of `KODACT_MAX_THINKING_TOKENS` and `alwaysThinkingEnabled`.
    pub max_thinking_tokens: Option<u32>,
    pub permission_mode: Option<String>,
    pub dangerously_skip_permissions: bool,
    pub allow_dangerously_skip_permissions: bool,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    /// `--tools`: `None` = all built-ins, `Some([])` = none.
    pub tools: Option<Vec<String>>,
    pub add_dirs: Vec<PathBuf>,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<String>,
    pub exclude_dynamic_system_prompt_sections: bool,
    pub settings: Option<String>,
    pub setting_sources: Option<Vec<SettingSource>>,
    pub max_turns: Option<u32>,
    pub max_budget_usd: Option<f64>,
    /// `--max-time`, counted from the start of the session.
    pub max_time: Option<std::time::Duration>,
    /// `--autonomous` (or the `autonomous` setting): an unattended run.
    pub autonomous: bool,
    /// Print mode with its prompt given up front (`-p`, no input stream): the run ends with the
    /// turn, and nobody can answer after it.
    pub one_shot: bool,
    pub json_schema: Option<Value>,
    pub resume: Resume,
    pub fork_session: bool,
    pub session_id: Option<String>,
    pub no_session_persistence: bool,
    /// `--bare` / `--safe-mode`: no hooks, no memory files.
    pub bare: bool,
    /// `--disable-slash-commands`: no skills and no custom commands (built-in commands stay).
    pub disable_slash_commands: bool,
    /// `-n/--name`: the session's name, shown in the session list and the terminal title.
    pub name: Option<String>,
    /// `--restricted`: for evaluation harnesses. No tools that run commands or code and no
    /// WebFetch (unless `--tools` names them), file tools confined to the working directories,
    /// only managed settings and `--settings`, only `--mcp-config` servers, no skill or command
    /// shell lines, and no bypassPermissions.
    pub restricted: bool,
    /// The terminal UI's defaults: the `constraints`, `clock` and `thinkingTimeBox` nudges on,
    /// unless the environment or the settings say otherwise. `-p` and the line REPL keep the
    /// measured defaults. (Carried reasoning, `carryReasoning`, is on everywhere.)
    pub tui_defaults: bool,
    pub betas: Vec<String>,
    /// `--autocompact <auto|tokens>`: the window compaction thresholds use.
    pub autocompact: Option<String>,
    /// `--agents <json>`: extra agent definitions.
    pub agents_json: Option<String>,
    /// `--agent <name>`: run the main session as this agent.
    pub agent: Option<String>,
    /// `--sandbox <off|read-only|workspace-write>` for shell commands.
    pub sandbox: Option<String>,
    /// `--plugin-dir`: plugin directories (with the `pluginDirs` setting).
    pub plugin_dirs: Vec<PathBuf>,
    /// `--worktree [name]`: run in a new git worktree (`Some("")` = a generated name).
    pub worktree: Option<String>,
    /// `--mcp-config`: server config files or JSON strings.
    pub mcp_configs: Vec<String>,
    /// `--strict-mcp-config`: only the servers from `mcp_configs`.
    pub strict_mcp_config: bool,
    /// Connected MCP servers (from [`connect_mcp`]); their tools join the session.
    pub mcp: Option<Arc<kodact_mcp::McpManager>>,
    /// Background shells to keep (`/reload-*` rebuilds the session around them).
    pub shells: Option<Arc<kodact_tools::shells::ShellManager>>,
    /// Replace the provider (tests, embedding).
    pub provider: Option<Arc<dyn Provider>>,
    /// The run is one command that never asks the model (`kodact -p /help`): a missing key
    /// doesn't stop it. A request that is made anyway fails with what is missing.
    pub no_model_needed: bool,
    /// Where sessions live (default `~/.kodact/projects`).
    pub store_root: Option<PathBuf>,
}

/// WebFetch (always) and WebSearch, backed by a small model. WebSearch goes through the
/// provider's web-search server tool on the Messages API, and through a search KodAct runs
/// itself on an OpenAI-compatible endpoint (`webSearch.provider`: `server`, `brave`, `tavily`,
/// `searxng`, `duckduckgo` or `off`).
fn web_tools(
    provider: &Arc<dyn Provider>,
    settings: &LoadedSettings,
    model: &str,
    warnings: &mut Vec<String>,
) -> Vec<Arc<dyn kodact_tools::Tool>> {
    let named = settings.str("/webSearch/provider").map(str::to_ascii_lowercase);
    let server = match named.as_deref() {
        Some("server") => provider.name() != "openai",
        Some(_) => false,
        None => provider.name() != "openai",
    };
    let searcher = match named.as_deref() {
        Some("server") if provider.name() == "openai" => {
            // The model answered such a "search" from memory, as if from the web.
            warnings.push(
                "WebSearch is off: webSearch.provider is server, but an OpenAI-compatible endpoint has no search of \
                 its own; use tavily, brave, searxng or duckduckgo"
                    .into(),
            );
            None
        }
        Some("server") | Some("off") => None,
        _ if server => None,
        named => match kodact_tools::builtin::Searcher::choose(named, settings.str("/webSearch/url"), env_nonempty) {
            Ok(s) => Some(s),
            Err(e) => {
                warnings.push(format!("WebSearch is off: {e}"));
                None
            }
        },
    };
    let backend = Arc::new(web::ProviderWeb {
        provider: provider.clone(),
        // An OpenAI-compatible endpoint may not serve the default small model: use the session's.
        model: match settings.str("/smallFastModel") {
            Some(m) => kodact_api::resolve_model(m),
            None if provider.name() == "openai" => model.to_string(),
            None => kodact_api::models::SMALL_FAST_MODEL.to_string(),
        },
        search: server,
        search_tool: settings.str("/webSearch/toolType").unwrap_or("web_search_20250305").to_string(),
        searcher,
    });
    let mut out: Vec<Arc<dyn kodact_tools::Tool>> =
        vec![Arc::new(kodact_tools::builtin::WebFetch::new(Some(backend.clone())))];
    if kodact_tools::builtin::WebBackend::can_search(backend.as_ref()) {
        out.push(Arc::new(kodact_tools::builtin::WebSearch { backend }));
    }
    out
}

struct Worktree {
    name: String,
    path: PathBuf,
    main_repo: PathBuf,
}

/// `--worktree [name]` (contract C10): `<repo>/.kodact/worktrees/<name>` on branch `kodact/<name>`,
/// created from HEAD, or reused when it already exists.
fn enter_worktree(cwd: &Path, name: &str, session_id: Option<&str>) -> Result<Worktree, CoreError> {
    let root = kodact_git::repo_root(cwd)
        .ok_or_else(|| CoreError::Config("--worktree needs a git repository; run kodact inside one".into()))?;
    let name = match name.trim() {
        "" => {
            let id = session_id.map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            format!("session-{}", &id[..8.min(id.len())])
        }
        n => n.to_string(),
    };
    if !kodact_tools::builtin::valid_worktree_name(&name) {
        return Err(CoreError::Config(format!("--worktree name {name:?}: use letters, digits, '-', '_' and '.'")));
    }
    let path = root.join(".kodact").join("worktrees").join(&name);
    if !path.exists() {
        kodact_git::add_worktree(&root, &path, &format!("kodact/{name}"))
            .map_err(|e| CoreError::Config(format!("--worktree: git could not create it: {e}")))?;
        let _ = kodact_git::exclude(&root, ".kodact/worktrees/");
    }
    Ok(Worktree { name, path: kodact_platform::path::canonicalize(&path).unwrap_or(path), main_repo: root })
}

/// The tools `--restricted` takes away: those that run commands or code, and WebFetch.
const RESTRICTED_TOOLS: [&str; 4] = ["Bash", "BashOutput", "KillShell", "WebFetch"];

/// Load the session's settings the way [`build_session`] does.
fn session_settings(opts: &LaunchOptions, cwd: &Path) -> LoadedSettings {
    let mut sopts = SettingsOptions::new(cwd);
    if let Some(s) = &opts.setting_sources {
        sopts.sources = s.clone();
    }
    if opts.restricted {
        // Managed settings always load; of the rest, only what the command line gave.
        sopts.sources.retain(|s| *s == SettingSource::Flag);
    }
    sopts.flag = opts.settings.clone();
    load_settings(&sopts)
}

/// Settings that shape the skills, as the reference CLI reads them:
/// `skillOverrides` (`{"name": "on" | "name-only" | "user-invocable-only" |
/// "off"}`, plugin skills excepted) and `disableSkillShellExecution` (their
/// ``!`command` `` lines become a placeholder; KodAct's bundled skills excepted).
pub(crate) fn apply_skill_settings(skills: &mut Vec<kodact_agents::SkillDef>, settings: &LoadedSettings) {
    let from_plugin = |s: &kodact_agents::SkillDef| s.plugin_dir.is_some();
    if let Some(overrides) = settings.get("/skillOverrides").and_then(serde_json::Value::as_object) {
        skills.retain(|s| from_plugin(s) || overrides.get(&s.name).and_then(serde_json::Value::as_str) != Some("off"));
        for s in skills.iter_mut().filter(|s| !from_plugin(s)) {
            match overrides.get(&s.name).and_then(serde_json::Value::as_str) {
                Some("name-only") => s.name_only = true,
                Some("user-invocable-only") => s.model_invocable = false,
                _ => {}
            }
        }
    }
    if settings.bool("/disableSkillShellExecution") == Some(true) {
        for s in skills.iter_mut().filter(|s| s.source != "bundled") {
            s.no_shell = true;
        }
    }
}

/// Which MCP servers this session would start (contract C16). `--bare` keeps only `--mcp-config`.
pub fn resolve_mcp(opts: &LaunchOptions) -> kodact_mcp::Resolved {
    let cwd = kodact_platform::path::canonicalize(&opts.cwd).unwrap_or(opts.cwd.clone());
    let settings = session_settings(opts, &cwd);
    // Plugin servers count as explicitly chosen, like --mcp-config.
    let mut configs: Vec<String> =
        session_plugins(opts, &settings, &cwd, &mut vec![]).iter().filter_map(|p| p.mcp_config()).collect();
    configs.extend(opts.mcp_configs.iter().cloned());
    kodact_mcp::resolve(&settings, &cwd, &configs, opts.strict_mcp_config || opts.bare || opts.restricted)
}

/// `--plugin-dir` plus the `pluginDirs` setting (relative to the project). None in `--bare`.
/// The sub-agents a session in `cwd` can use (`kodact agents`), as it would load them: built-in,
/// then user, project and plugin agents, a later one replacing an earlier one of the same name.
/// Also the warnings for agent files that don't parse.
pub fn session_agents(cwd: &Path) -> (Vec<kodact_agents::AgentDef>, Vec<String>) {
    let settings = kodact_config::load_settings(&kodact_config::SettingsOptions::new(cwd));
    let mut warnings = vec![];
    let plugins = session_plugins(&LaunchOptions::default(), &settings, cwd, &mut warnings);
    let agents = kodact_agents::load_agents(cwd, &plugins, &[], &mut warnings);
    (agents, warnings)
}

fn session_plugins(
    opts: &LaunchOptions,
    settings: &LoadedSettings,
    cwd: &Path,
    warnings: &mut Vec<String>,
) -> Vec<kodact_agents::Plugin> {
    if opts.bare {
        return vec![];
    }
    let mut dirs = opts.plugin_dirs.clone();
    dirs.extend(settings.strings("/pluginDirs").into_iter().map(|d| kodact_permissions::normalize(Path::new(&d), cwd)));
    kodact_agents::load_plugins(&dirs, warnings)
}

/// Connect the session's MCP servers. Failures are reported in the manager, never fatal.
pub async fn connect_mcp(opts: &LaunchOptions) -> (Arc<kodact_mcp::McpManager>, Vec<String>) {
    let resolved = resolve_mcp(opts);
    let cwd = kodact_platform::path::canonicalize(&opts.cwd).unwrap_or(opts.cwd.clone());
    let manager = kodact_mcp::McpManager::connect(&resolved, &kodact_mcp::ConnectOptions::new(&cwd)).await;
    let mut warnings = resolved.warnings;
    warnings.extend(manager.warnings());
    (Arc::new(manager), warnings)
}

/// A built session, ready for `engine.submit`.
pub struct Session {
    pub engine: Engine,
    pub init: InitInfo,
    /// What the system prompt is built from, for rebuilding it later.
    pub prompt: PromptSpec,
    /// Scheduled prompts (`None` when KODACT_DISABLE_CRON is set).
    pub scheduler: Option<schedule_tools::SharedScheduler>,
    /// The advisor model, while one is set.
    pub advisor: advisor::AdvisorCell,
    /// Builds sub-agents: the Task tool's and `/subtask`'s (C20).
    pub agent_rt: Arc<kodact_agents::AgentRuntime>,
    /// Custom slash commands, skills, output styles and plugins (M5).
    pub commands: Vec<kodact_agents::CommandDef>,
    pub skills: Vec<kodact_agents::SkillDef>,
    pub styles: Vec<kodact_agents::OutputStyle>,
    pub plugins: Vec<kodact_agents::Plugin>,
    pub agents: Vec<kodact_agents::AgentDef>,
    pub settings: LoadedSettings,
    pub warnings: Vec<String>,
    pub session_id: String,
    pub resumed: Option<LoadedSession>,
}

/// KodAct's own nudges to the model (verification, loop guard, act, attempt, next-step, todo,
/// budget and time wrap-up, background commands): on unless `"reminders": false` in settings
/// or `KODACT_REMINDERS=0`, which leave a run to the model and the CLI alone (for A/B runs).
pub(crate) fn reminders_enabled(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_REMINDERS") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/reminders").unwrap_or(true),
    }
}

/// Whether the shorter built-in system prompt is used (`prompt.short`, or `KODACT_SHORT_PROMPT`
/// for A/B runs). Off until the quiet check and the eval suite show it does as well.
pub(crate) fn short_prompt(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_SHORT_PROMPT") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/prompt/short").unwrap_or(false),
    }
}

/// Whether the environment section carries the snapshot of the machine taken at the start of the
/// session (`prompt.envSnapshot`, or `KODACT_ENV_SNAPSHOT` for A/B runs): the top of the working
/// directory, the toolchains on `PATH`, CPUs and memory. Off until an eval run has measured it.
pub(crate) fn env_snapshot(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_ENV_SNAPSHOT") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/prompt/envSnapshot").unwrap_or(false),
    }
}

/// Whether the compaction summary is written ahead, in the background, and held until
/// compaction is due (`compaction.background`, or `KODACT_BACKGROUND_SUMMARY` for A/B runs). Off
/// until an eval run has measured it.
pub(crate) fn background_summary(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_BACKGROUND_SUMMARY") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/compaction/background").unwrap_or(false),
    }
}

/// Whether an automatic compaction keeps the most recent steps word for word after its summary:
/// `compaction.keepRecent`, or `KODACT_KEEP_RECENT` (for A/B runs). Off until measured (task
/// `chat-after-compaction`).
pub(crate) fn keep_recent(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_KEEP_RECENT") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/compaction/keepRecent").unwrap_or(false),
    }
}

/// The model that writes compaction summaries: `compaction.model`, or `KODACT_COMPACTION_MODEL`
/// (for A/B runs; an empty value leaves the setting). Unset: the session's model writes them.
pub(crate) fn summary_model(settings: &LoadedSettings) -> Option<String> {
    env_nonempty("KODACT_COMPACTION_MODEL")
        .or_else(|| settings.str("/compaction/model").map(str::to_string))
        .filter(|m| !m.trim().is_empty())
        .map(|m| kodact_api::resolve_model(&m))
}

/// Which nudges are on: `KODACT_NUDGES` (a list such as `shellEdit,constraints`, or `all`, for
/// A/B runs), else `nudges.<name>: true` in settings. Each is off until an eval task has
/// measured it; `reminders: false` still turns them all off.
/// The nudges the terminal UI turns on unless told otherwise ([`LaunchOptions::tui_defaults`]).
pub const TUI_NUDGES: &str = "constraints,clock,thinkingTimeBox";

pub(crate) fn nudges(settings: &LoadedSettings, warnings: &mut Vec<String>) -> kodact_engine::NudgeConfig {
    nudges_with(settings, warnings, None)
}

/// As [`nudges`], with `default` (a list) on when neither `KODACT_NUDGES` nor any `nudges`
/// setting is given.
pub(crate) fn nudges_with(
    settings: &LoadedSettings,
    warnings: &mut Vec<String>,
    default: Option<&str>,
) -> kodact_engine::NudgeConfig {
    if env_nonempty("KODACT_NUDGES").is_none() && settings.get("/nudges").is_none() {
        if let Some(list) = default {
            return kodact_engine::NudgeConfig::from_list(list).0;
        }
    }
    if let Some(list) = env_nonempty("KODACT_NUDGES") {
        let (c, unknown) = kodact_engine::NudgeConfig::from_list(&list);
        if !unknown.is_empty() {
            warnings.push(format!(
                "KODACT_NUDGES: unknown {} (known: {}, all, none)",
                unknown.join(", "),
                kodact_engine::NudgeConfig::NAMES.join(", ")
            ));
        }
        return c;
    }
    let mut c = kodact_engine::NudgeConfig::default();
    for name in kodact_engine::NudgeConfig::NAMES {
        if let Some(on) = settings.bool(&format!("/nudges/{name}")) {
            c.set(name, on);
        }
    }
    c
}

/// Whether an opt-in tool is offered: its variable (for A/B runs), else its setting; off by
/// default.
/// `KODACT_CUSTOM_HEADERS` ("Name: value" per line), sent with every request whatever the API
/// (the Messages API reads it in `MessagesConfig::from_env`).
fn custom_headers() -> Vec<(String, String)> {
    env_nonempty("KODACT_CUSTOM_HEADERS").map(|h| kodact_api::messages::parse_header_lines(&h)).unwrap_or_default()
}

pub(crate) fn memory_tool(settings: &LoadedSettings, var: &str, pointer: &str) -> bool {
    match env_nonempty(var) {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool(pointer).unwrap_or(false),
    }
}

/// Whether Edit may name the lines to replace instead of retyping them: `edit.lineRanges`, or
/// `KODACT_EDIT_LINES` (for A/B runs). Off by default until it is measured.
pub(crate) fn line_edits(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_EDIT_LINES") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/edit/lineRanges").unwrap_or(false),
    }
}

/// Whether the model's reasoning goes back with each request where the endpoint drops it (chat
/// completions), for the session and its sub-agents: `carryReasoning`, or `KODACT_CARRY_REASONING`
/// (for A/B runs). On by default on every surface: the terminal UI, `-p` and the hosts that run
/// `-p --input-format stream-json` (the desktop app, editor extensions, the SDK).
pub(crate) fn carry_reasoning(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_CARRY_REASONING") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/carryReasoning").unwrap_or(true),
    }
}

/// Whether Edit may change a file never read when the call holds its exact text:
/// `edit.withoutRead`, or `KODACT_EDIT_UNREAD` (for A/B runs). Off by default until it is measured.
pub(crate) fn unread_edits(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_EDIT_UNREAD") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/edit/withoutRead").unwrap_or(false),
    }
}

/// Whether an edit's result says when the file no longer parses: on with the verification loop
/// (so `KODACT_VERIFY=0` and `verification.enabled` turn it off too), unless
/// `verification.syntaxCheck` is false.
pub(crate) fn edit_diagnostics(settings: &LoadedSettings, verifying: bool) -> bool {
    verifying && settings.bool("/verification/syntaxCheck") != Some(false)
}

/// Formatting after edits: off unless `verification.format` is true (and the verification
/// loop is on). `verification.formatters` maps file extensions to a command that formats
/// stdin to stdout (`{"py": ["black", "-q", "-"]}`), used instead of the built-in ones.
pub(crate) fn formatters(settings: &LoadedSettings, verifying: bool) -> Option<kodact_engine::format::FormatConfig> {
    if !verifying {
        return None;
    }
    kodact_engine::format::FormatConfig::from_settings(
        settings.bool("/verification/format"),
        settings.get("/verification/formatters"),
    )
}

/// Language-server diagnostics after edits: off unless `verification.languageServer` is true
/// (and the verification loop is on). `verification.languageServers` maps file extensions to a
/// server's command (`{"py": ["pylsp"]}`), tried before the built-in table;
/// `verification.languageServerWaitMs` is how long an edit waits for the answer.
pub(crate) fn language_servers(settings: &LoadedSettings, verifying: bool) -> Option<kodact_engine::LspConfig> {
    if !verifying || settings.bool("/verification/languageServer") != Some(true) {
        return None;
    }
    let mut cfg = kodact_engine::LspConfig::default();
    let configured = settings.get("/verification/languageServers").and_then(Value::as_object).cloned();
    let mut own: Vec<kodact_engine::ServerSpec> = configured
        .into_iter()
        .flatten()
        .filter_map(|(ext, command)| {
            let command: Vec<String> =
                command.as_array()?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect();
            (!command.is_empty()).then(|| kodact_engine::ServerSpec {
                extensions: vec![ext.trim_start_matches('.').to_ascii_lowercase()],
                command,
            })
        })
        .collect();
    own.append(&mut cfg.servers);
    cfg.servers = own;
    if let Some(ms) = settings.get("/verification/languageServerWaitMs").and_then(Value::as_u64) {
        cfg.wait = std::time::Duration::from_millis(ms);
    }
    Some(cfg)
}

/// The verification loop's settings: `verification.{enabled, commands,
/// maxReminders}`, with commands detected from the project's manifests when
/// none are set. `KODACT_VERIFY=0` turns it off (for A/B runs).
pub(crate) fn verify_config(
    settings: &LoadedSettings,
    cwd: &Path,
    autonomous: bool,
) -> Option<kodact_engine::VerifyConfig> {
    let off =
        env_nonempty("KODACT_VERIFY").map(|v| matches!(v.as_str(), "0" | "false" | "off" | "no")).unwrap_or(false);
    if off || settings.bool("/verification/enabled") == Some(false) {
        return None;
    }
    let configured = settings.strings("/verification/commands");
    Some(kodact_engine::VerifyConfig {
        commands: if configured.is_empty() { kodact_engine::detect_checks(cwd) } else { configured },
        max_reminders: settings
            .get("/verification/maxReminders")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            // Unattended runs get a second reminder: nobody else will catch an unchecked change.
            .unwrap_or(if autonomous { 2 } else { 1 }),
    })
}

/// Whether an unattended run's Finish is checked by a separate request
/// (`verification.finishCheck`, or `KODACT_FINISH_CHECK` for A/B runs). On by default.
pub(crate) fn finish_check(settings: &LoadedSettings) -> bool {
    match env_nonempty("KODACT_FINISH_CHECK") {
        Some(v) => !matches!(v.as_str(), "0" | "false" | "off" | "no"),
        None => settings.bool("/verification/finishCheck").unwrap_or(true),
    }
}

fn max_output_from_env() -> Option<u32> {
    kodact_api::numbers::from_env("KODACT_MAX_OUTPUT_TOKENS", 1).and_then(|n| n.try_into().ok())
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

/// The session's model: `--model`, `KODACT_MODEL`, the `model` setting, else the default.
fn session_model(opts: &LaunchOptions, settings: &LoadedSettings) -> String {
    kodact_api::resolve_model(
        &opts
            .model
            .clone()
            .or_else(|| env_nonempty("KODACT_MODEL"))
            .or_else(|| settings.str("/model").map(str::to_string))
            .unwrap_or_else(|| "default".into()),
    )
}

/// Concurrent model requests per session unless `maxConcurrentRequests` or
/// `KODACT_MAX_CONCURRENT_REQUESTS` says otherwise; 429s lower it further.
pub const DEFAULT_CONCURRENT_REQUESTS: usize = 4;

/// Task agents running at once unless `maxParallelAgents` or `KODACT_MAX_PARALLEL_AGENTS` says otherwise.
pub const DEFAULT_PARALLEL_AGENTS: usize = 4;

/// The provider of a run that needs no model and has no key: each request fails with what the
/// key check found.
struct NoKey(String);

#[async_trait::async_trait]
impl Provider for NoKey {
    fn name(&self) -> &str {
        "none"
    }
    async fn stream(
        &self,
        _: kodact_types::MessagesRequest,
        _: tokio_util::sync::CancellationToken,
    ) -> Result<kodact_api::EventStream, kodact_api::ApiError> {
        Err(kodact_api::ApiError::Stream { kind: "authentication_error".into(), message: self.0.clone() })
    }
}

/// The provider for this session: an OpenAI-compatible endpoint when one is
/// configured, the Messages API otherwise (see [`endpoint`] for the rules).
pub fn make_provider(settings: &LoadedSettings, betas: &[String]) -> Result<Arc<dyn Provider>, CoreError> {
    make_provider_with_shell(settings, betas, &session_shell(settings), &mut vec![])
}

fn make_provider_with_shell(
    settings: &LoadedSettings,
    betas: &[String],
    shell: &kodact_platform::shell::ShellChoice,
    warnings: &mut Vec<String>,
) -> Result<Arc<dyn Provider>, CoreError> {
    let r = endpoint::resolve(settings, &|k| std::env::var(k).ok());
    if let Some(p) = r.problems.first() {
        // The session won't start, so its warnings would never show: they may be the cause.
        let notes: String = r.warnings.iter().map(|w| format!("\n  note: {w}")).collect();
        return Err(CoreError::Auth(format!("{p}{notes}")));
    }
    warnings.extend(r.warnings.iter().cloned());
    let helper = r.helper.clone().filter(|_| r.key.is_none() && r.token.is_none());
    let Some((cmd, setting, _)) = helper else {
        return provider_with_key(settings, betas, &r, r.key.clone(), None);
    };
    let key = run_key_helper(&cmd, setting, shell, HelperRun::AtStart).map_err(CoreError::Auth)?;
    let first = provider_with_key(settings, betas, &r, Some(key), Some(setting))?;
    // What the helper prints may expire while the session runs: it is asked again when it does.
    let (settings, betas, shell) = (settings.clone(), betas.to_vec(), shell.clone());
    let remake: keyed::Remake = Arc::new(move || {
        let key = run_key_helper(&cmd, setting, &shell, HelperRun::Again)?;
        provider_with_key(&settings, &betas, &r, Some(key), Some(setting)).map_err(|e| e.to_string())
    });
    Ok(Arc::new(keyed::Keyed::new(first, Some(remake), None)))
}

/// The provider the resolved endpoint `r` is, with its key (`helper_name`: from that setting's command).
fn provider_with_key(
    settings: &LoadedSettings,
    betas: &[String],
    r: &endpoint::Resolution,
    key: Option<String>,
    helper_name: Option<&'static str>,
) -> Result<Arc<dyn Provider>, CoreError> {
    match r.backend() {
        kodact_api::auth::Backend::OpenAi => {
            // Azure OpenAI and some gateways read the key from a header of their own.
            let auth_header = match env_nonempty("KODACT_OPENAI_AUTH_HEADER")
                .or_else(|| settings.get("/openai/authHeader").and_then(|v| v.as_str()).map(str::to_string))
            {
                None => None,
                Some(h) if h.trim().eq_ignore_ascii_case("bearer") => None,
                Some(h) => {
                    let name = h.trim().to_string();
                    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                        return Err(CoreError::Auth(format!(
                            "openai.authHeader is \"{h}\": it takes bearer, or the name of the header the key goes in (api-key)"
                        )));
                    }
                    Some(name)
                }
            };
            let mut cfg = OpenAiConfig {
                base_url: r.url.clone().unwrap_or_default(),
                api_key: key,
                auth_header,
                extra_headers: custom_headers(),
                url_from: r.url_from,
                key_helper: helper_name,
                ..Default::default()
            };
            cfg.max_retries = SESSION_PROVIDER_RETRIES;
            Ok(Arc::new(OpenAiProvider::new(cfg)?))
        }
        kodact_api::auth::Backend::Gemini => {
            use kodact_api::gemini::AuthHeader;
            let header = env_nonempty("KODACT_GEMINI_AUTH_HEADER")
                .or_else(|| settings.get("/gemini/authHeader").and_then(|v| v.as_str()).map(str::to_string));
            let auth_header = match header {
                Some(h) => AuthHeader::parse(&h).ok_or_else(|| {
                    CoreError::Auth(format!(
                        "gemini.authHeader is \"{h}\": it takes x-goog-api-key, bearer, both or auto"
                    ))
                })?,
                None => AuthHeader::Auto,
            };
            let mut cfg = GeminiConfig {
                base_url: r.url.clone().unwrap_or_else(|| endpoint::GEMINI_DEFAULT_URL.to_string()),
                api_key: key,
                auth_header,
                extra_headers: custom_headers(),
                url_from: r.url_from,
                key_helper: helper_name,
                ..Default::default()
            };
            cfg.max_retries = SESSION_PROVIDER_RETRIES;
            Ok(Arc::new(GeminiProvider::new(cfg)?))
        }
        kodact_api::auth::Backend::Messages => {
            let mut cfg = MessagesConfig::from_env();
            if let Some(u) = &r.url {
                cfg.base_url = u.clone();
            }
            cfg.url_from = r.url_from;
            cfg.api_key = key;
            cfg.auth_token = r.token.clone();
            cfg.key_helper = helper_name;
            cfg.betas = betas.to_vec();
            cfg.max_retries = SESSION_PROVIDER_RETRIES;
            Ok(Arc::new(MessagesProvider::new(cfg)?))
        }
    }
}

/// A session's providers retry nothing themselves: the engine is the one layer that retries a
/// failed request, with the person's cap (`KODACT_MAX_RETRIES`), the run's clock, the endpoint's
/// `Retry-After` and a notice for each attempt. Retries in the provider and in the rate limiter
/// under it multiplied: a run capped at 2 retries sent 64 requests to an endpoint answering 429.
pub(crate) const SESSION_PROVIDER_RETRIES: u32 = 0;

/// When a key helper runs. As the session starts it has the terminal, so it may ask for a
/// passphrase there; later the terminal is KodAct's own.
#[derive(Clone, Copy, PartialEq)]
enum HelperRun {
    AtStart,
    Again,
}

static TERMINAL_TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The terminal UI draws from here on: a session rebuilt inside it (`/clear`, `/reload-plugins`)
/// runs its key helpers without the terminal.
pub fn terminal_taken() {
    TERMINAL_TAKEN.store(true, std::sync::atomic::Ordering::SeqCst);
}

impl HelperRun {
    /// How long it may take: a person may be typing at the start, only the network answers later.
    fn limit(self) -> Duration {
        Duration::from_secs(if self == HelperRun::AtStart { 120 } else { 30 })
    }
}

/// A key helper's output; `Err(None)` when it took longer than `limit` and was stopped. At the
/// start, `slow` is called once it has taken 5 seconds.
fn helper_output(
    mut command: std::process::Command,
    run: HelperRun,
    limit: Duration,
    slow: &dyn Fn(),
) -> Result<std::process::Output, Option<std::io::Error>> {
    use std::io::Read;
    use std::process::Stdio;
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    match run {
        HelperRun::AtStart => kodact_platform::process::no_window(&mut command),
        HelperRun::Again => kodact_platform::process::isolate(&mut command),
    }
    let mut child = command.spawn().map_err(Some)?;
    let tree = (run == HelperRun::Again).then(|| kodact_platform::process::ProcessTree::attach(child.id()));
    fn read(mut from: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut all = vec![];
            let _ = from.read_to_end(&mut all);
            let _ = tx.send(all);
        });
        rx
    }
    let (stdout, stderr) = (read(child.stdout.take().expect("piped")), read(child.stderr.take().expect("piped")));
    let started = std::time::Instant::now();
    let mut told = run == HelperRun::Again;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(Some)? {
            break status;
        }
        if started.elapsed() >= limit {
            match &tree {
                Some(t) => t.kill(),
                None => drop(child.kill()),
            }
            let _ = child.wait();
            return Err(None);
        }
        if !told && started.elapsed() >= Duration::from_secs(5) {
            told = true;
            slow();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // Something the helper left running may hold the pipes open: what it printed is there already.
    let rest = |rx: std::sync::mpsc::Receiver<Vec<u8>>| rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    Ok(std::process::Output { status, stdout: rest(stdout), stderr: rest(stderr) })
}

/// A key helper (`apiKeyHelper`, `openai.apiKeyHelper`): a command that prints
/// the key. Every way it can fail is named, with the command redacted.
fn run_key_helper(
    cmd: &str,
    setting: &str,
    shell: &kodact_platform::shell::ShellChoice,
    run: HelperRun,
) -> Result<String, String> {
    let run = if TERMINAL_TAKEN.load(std::sync::atomic::Ordering::SeqCst) { HelperRun::Again } else { run };
    let c = kodact_config::redact_text(cmd);
    let fail = |why: String| format!("{setting} failed: {why}; run the command yourself to see what it prints");
    let shell = shell.as_ref().map_err(|m| fail(format!("could not run `{c}`: {m}")))?;
    let (command, _script) =
        shell.command(&shell.script(cmd, None)).map_err(|e| fail(format!("could not run `{c}`: {e}")))?;
    let slow = || eprintln!("Waiting for {setting} (`{c}`) to print the key…");
    let out = helper_output(command, run, run.limit(), &slow).map_err(|e| match e {
        Some(e) => fail(format!("could not run `{c}`: {e}")),
        None => fail(format!("`{c}` printed no key in {} seconds and was stopped", run.limit().as_secs())),
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().map(str::trim).find(|l| !l.is_empty()).map(kodact_config::redact_text);
        let status = match out.status.code() {
            Some(n) => format!("exited with status {n}"),
            None => "was stopped by a signal".into(),
        };
        return Err(fail(match first {
            Some(l) => format!("`{c}` {status}: {l}"),
            None => format!("`{c}` {status}"),
        }));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    match lines.as_slice() {
        [] => Err(fail(format!("`{c}` printed nothing; it must print the key"))),
        [key] if key.chars().all(|ch| ch.is_ascii_graphic()) => Ok(key.to_string()),
        [_] => Err(fail(format!(
            "what `{c}` printed contains a space or a control character, so it can't be sent as a key"
        ))),
        more => Err(fail(format!("`{c}` printed {} lines; it must print only the key", more.len()))),
    }
}

/// The shell for a session: `KODACT_SHELL` from the environment, else from the
/// settings `env` block, else the platform's search (kodact_platform::shell).
pub fn session_shell(settings: &LoadedSettings) -> kodact_platform::shell::ShellChoice {
    let from_settings = settings.env().into_iter().find(|(k, _)| k == "KODACT_SHELL").map(|(_, v)| v);
    kodact_platform::shell::resolve(&kodact_platform::shell::ShellConfig {
        env_override: env_nonempty("KODACT_SHELL"),
        settings_override: from_settings.filter(|v| !v.trim().is_empty()),
        posix_only: false,
    })
}

/// Tools named in `--disallowedTools` without a specifier are removed outright.
fn removed_tools(disallowed: &[String]) -> Vec<String> {
    disallowed.iter().flat_map(|s| kodact_permissions::split_rule_list(s)).filter(|r| !r.contains('(')).collect()
}

/// Keep the limits this session's endpoint states by refusing a request, and load those an
/// earlier session learned there (`kodact_api::learned`), in `<cache>/learned-limits.json`.
/// `KODACT_LEARNED_LIMITS=off` (or `0`, `false`, `no`) neither reads nor writes them: an eval run
/// then starts as a first session on the endpoint does, whatever ran before it.
fn keep_learned_limits(settings: &LoadedSettings) {
    if matches!(env_nonempty("KODACT_LEARNED_LIMITS").as_deref(), Some("0" | "false" | "off" | "no")) {
        return;
    }
    let r = endpoint::resolve(settings, &|k| std::env::var(k).ok());
    let backend = match r.backend() {
        kodact_api::auth::Backend::OpenAi => "openai",
        kodact_api::auth::Backend::Gemini => "gemini",
        kodact_api::auth::Backend::Messages => "messages",
    };
    let endpoint = format!("{backend} {}", r.url.as_deref().unwrap_or("default"));
    let loaded = kodact_api::learned::keep_at(kodact_config::cache_dir().join("learned-limits.json"), &endpoint);
    if !loaded.is_empty() {
        tracing::debug!(?loaded, "limits learned in earlier sessions");
    }
}

/// `modelLimits`: `{"<model id>": {"contextWindow": 131072, "maxOutputTokens": 8192, "effortLevels": ["low", "high"]}}`.
/// Returns warnings for entries that can't be used.
fn apply_model_limits(s: &LoadedSettings) -> Vec<String> {
    let mut warnings = vec![];
    let Some(m) = s.get("/modelLimits").and_then(Value::as_object) else { return warnings };
    for (model, v) in m {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).filter(|n| *n > 0);
        let id = kodact_api::resolve_model(model);
        // `effortLevels`: the levels a model the built-in table doesn't know takes.
        let effort = match v.get("effortLevels") {
            None => false,
            Some(Value::Array(a))
                if kodact_api::models::configure_effort_levels(&id, a.iter().filter_map(Value::as_str)) =>
            {
                true
            }
            Some(_) => {
                warnings.push(format!(
                    "modelLimits.{model}.effortLevels: expected a list of low, medium, high, xhigh or max"
                ));
                false
            }
        };
        let l = kodact_api::models::Limits {
            context_window: n("contextWindow"),
            max_output: n("maxOutputTokens").map(|n| n.min(u64::from(u32::MAX)) as u32),
        };
        if l == kodact_api::models::Limits::default() {
            if !effort {
                warnings.push(format!(
                    "modelLimits.{model}: set \"contextWindow\" and/or \"maxOutputTokens\" to positive token counts"
                ));
            }
            continue;
        }
        kodact_api::models::configure_limits(&id, l);
    }
    warnings
}

/// `requestParams`: `{"<model id, prefix/* or *>": {"reasoning_budget": 16384}}`, fields added to
/// every request to an OpenAI-compatible endpoint for that model. Returns warnings for entries
/// that can't be used.
fn apply_request_params(s: &LoadedSettings) -> Vec<String> {
    let mut warnings = vec![];
    let mut entries = vec![];
    if let Some(m) = s.get("/requestParams").and_then(Value::as_object) {
        for (pattern, v) in m {
            match v.as_object() {
                Some(fields) => entries.push((pattern.clone(), fields.clone())),
                None => warnings.push(format!("requestParams.{pattern}: set an object of request fields")),
            }
        }
    }
    warnings.extend(kodact_api::request_params::configure(entries));
    warnings
}

/// How [`unknown_model_notice`] starts, so `/doctor` can tell it apart.
pub const UNKNOWN_MODEL_PREFIX: &str = "KodAct doesn't know the model ";

/// How long a session waits, as it starts, for its endpoint to report an unknown
/// model's context window.
pub const LISTED_WINDOW_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

impl Session {
    /// A model with no window of its own: wait a moment ([`LISTED_WINDOW_WAIT`]) for the
    /// endpoint's model list, which may report it, so the first request and the startup
    /// notice use it instead of `KODACT_CONTEXT_WINDOW` or the 1,000,000-token guess. The
    /// variable, one value for every model, then never stands in for a window the endpoint
    /// gives, so a large model keeps its own. The notice goes once the window is known.
    pub async fn learn_window(&mut self) {
        let model = self.engine.handle().model();
        if kodact_api::models::window_unknown(&model) {
            let provider = self.engine.provider();
            let _ = tokio::time::timeout(LISTED_WINDOW_WAIT, provider.list_models()).await;
            // Not in the list: the endpoint states it when asked for an impossible reply (one
            // request, refused before anything is generated). Kept for the next sessions too.
            if kodact_api::models::window_unknown(&model) && probe_allowed() {
                kodact_api::probe_limits(&provider, &model).await;
            }
        }
        // Also when the listing came in before this call, from the request made at start.
        if kodact_api::models::limits_source(&model) == kodact_api::models::LimitsSource::Listed {
            self.warnings.retain(|w| !w.starts_with(UNKNOWN_MODEL_PREFIX));
        }
    }
}

/// `KODACT_PROBE_LIMITS=off` (or `0`, `false`, `no`): don't send the request that asks an
/// endpoint for an unknown model's limits (for runs that must make no request but their own).
pub(crate) fn probe_allowed() -> bool {
    !matches!(env_nonempty("KODACT_PROBE_LIMITS").as_deref(), Some("0" | "false" | "off" | "no"))
}

/// Shown once when the session's model is in no table and nothing set its limits.
pub fn unknown_model_notice(model: &str, priced: bool) -> String {
    let info = kodact_api::models::model_info_or_default(model);
    let price = if priced { "" } else { ", and has no price for it" };
    format!(
        "{UNKNOWN_MODEL_PREFIX}{model}: it assumes a {}-token context window and {} output tokens{price}. \
         Set its limits with \"modelLimits\" in settings{}, or KODACT_CONTEXT_WINDOW for every unknown model.",
        group(info.context_window),
        group(u64::from(info.max_output)),
        if priced { "" } else { " (and its price with \"modelPricing\")" }
    )
}

/// 200000 -> "200,000".
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn pricing_from_settings(s: &LoadedSettings) -> HashMap<String, Pricing> {
    let mut out = HashMap::new();
    if let Some(m) = s.get("/modelPricing").and_then(Value::as_object) {
        for (model, p) in m {
            let f = |k: &str| p.get(k).and_then(Value::as_f64);
            if let (Some(input), Some(output)) = (f("input"), f("output")) {
                out.insert(
                    model.clone(),
                    Pricing {
                        input,
                        output,
                        cache_read: f("cacheRead").unwrap_or(input * 0.1),
                        cache_write: f("cacheWrite").unwrap_or(input * 1.25),
                    },
                );
            }
        }
    }
    out
}

fn memory_context(cwd: &Path) -> Option<String> {
    let files = load_memory(cwd);
    if files.is_empty() {
        return None;
    }
    let mut s = String::from(
        "As you answer, follow the instructions below. They override default behaviour; follow them exactly.\n",
    );
    for f in files {
        let what = match f.kind {
            MemoryKind::User => "the user's private global instructions for all projects",
            MemoryKind::Project => "project instructions, checked into the codebase",
            MemoryKind::Local => "the user's private project instructions, not checked in",
        };
        s.push_str(&format!("\nContents of {} ({what}):\n\n{}\n", f.path.display(), f.content.trim_end()));
    }
    Some(s)
}

/// Build a session. `sink` receives engine events; `prompter` answers permission prompts.
pub fn build_session(
    opts: LaunchOptions,
    sink: Arc<dyn EventSink>,
    prompter: Arc<dyn PermissionPrompter>,
) -> Result<Session, CoreError> {
    let mut cwd = kodact_platform::path::canonicalize(&opts.cwd).unwrap_or(opts.cwd.clone());
    let mut warnings = vec![];
    let worktree = match &opts.worktree {
        Some(name) => {
            let w = enter_worktree(&cwd, name, opts.session_id.as_deref())?;
            cwd = w.path.clone();
            Some(w)
        }
        None => None,
    };

    // Settings.
    let settings = session_settings(&opts, &cwd);
    warnings.extend(settings.errors.iter().map(|e| format!("settings: {e}")));
    warnings.extend(settings.misspelled().iter().map(|e| format!("settings: {e}")));

    warnings.extend(kodact_api::numbers::unread_variables(&|k| std::env::var(k).ok()));

    // The shell every command runs in (Bash, `!`, hooks, apiKeyHelper, status line).
    let shell = session_shell(&settings);
    if let Err(m) = &shell {
        warnings.push(format!("shell: {m}"));
    }

    // One limit on concurrent requests per endpoint, for everything in the session that uses it
    // (main agent, sub-agents, compaction, goal checks): requests wait for a slot, and 429s
    // lower that endpoint's limit only.
    let max = kodact_api::numbers::from_env("KODACT_MAX_CONCURRENT_REQUESTS", 1)
        .map(|n| n as usize)
        .or_else(|| settings.get("/maxConcurrentRequests").and_then(Value::as_u64).map(|n| n as usize))
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_CONCURRENT_REQUESTS);
    let limit = {
        let sink = sink.clone();
        move |p: Arc<dyn Provider>| -> Arc<dyn Provider> {
            let sink = sink.clone();
            let notify: kodact_api::limit::Notifier = Arc::new(move |text| {
                sink.emit(kodact_engine::EngineEvent::Notice { level: kodact_engine::NoticeLevel::Warning, text })
            });
            Arc::new(kodact_api::limit::LimitedProvider::new(p, kodact_api::limit::Limiter::new(max), Some(notify)))
        }
    };
    let named = endpoints::configured(&settings, &mut warnings);
    let provider: Arc<dyn Provider> = match opts.provider.clone() {
        Some(p) => limit(p),
        None if named.is_empty() => match make_provider_with_shell(&settings, &opts.betas, &shell, &mut warnings) {
            Err(CoreError::Auth(why)) if opts.no_model_needed => Arc::new(NoKey(why)),
            p => limit(p?),
        },
        None => {
            // Several endpoints: each request goes to the one serving its model (endpoints.rs).
            let mut own_warnings = vec![];
            let own = make_provider_with_shell(&settings, &opts.betas, &shell, &mut own_warnings);
            if own.is_ok() {
                warnings.extend(own_warnings);
            }
            endpoints::routed(named, own, &settings, &shell, &limit, &mut warnings)?
        }
    };

    // Plugins, commands, skills and output styles (M5).
    let plugins = session_plugins(&opts, &settings, &cwd, &mut warnings);
    let no_custom = opts.bare || opts.disable_slash_commands;
    let mut commands = if no_custom { vec![] } else { kodact_agents::load_commands(&cwd, &plugins, &mut warnings) };
    if opts.restricted {
        // A command's ``!`command` `` lines run only with its allowed-tools' leave: none here.
        for c in &mut commands {
            c.allowed_tools.clear();
        }
    }
    let mut skills = if no_custom { vec![] } else { kodact_agents::load_skills(&cwd, &plugins, &mut warnings) };
    if !kodact_config::trust::is_trusted(&cwd) {
        trust::hold_back(&mut skills, &mut commands);
        if !opts.restricted && !opts.bare {
            warnings.extend(trust::warning(&cwd));
        }
    }
    apply_skill_settings(&mut skills, &settings);
    let styles = kodact_agents::load_styles(&cwd, &plugins, &mut warnings);
    let style_name = settings.str("/outputStyle").unwrap_or("default").to_string();
    let style = match kodact_agents::styles::find(&styles, &style_name) {
        Some(s) => s.clone(),
        None => {
            warnings.push(format!("outputStyle {style_name:?} not found; using default"));
            styles[0].clone()
        }
    };
    let flag_agents = match &opts.agents_json {
        Some(raw) => {
            let raw = if raw.trim_start().starts_with('{') {
                raw.clone()
            } else {
                std::fs::read_to_string(raw)
                    .map_err(|e| CoreError::Config(format!("--agents: cannot read {raw}: {e}")))?
            };
            kodact_agents::parse_agents_json(&raw).map_err(CoreError::Config)?
        }
        None => vec![],
    };
    let agents = if opts.bare {
        kodact_agents::builtin_agents()
    } else {
        kodact_agents::load_agents(&cwd, &plugins, &flag_agents, &mut warnings)
    };
    let main_agent = match &opts.agent {
        Some(name) => Some(
            kodact_agents::find_agent(&agents, name)
                .cloned()
                .ok_or_else(|| CoreError::Config(format!("--agent: no agent named {name:?}")))?,
        ),
        None => None,
    };

    // Session identity and history.
    let store =
        SessionStore::new(opts.store_root.clone().unwrap_or_else(|| kodact_session::kodact_home().join("projects")));
    // The default store is under the state directory: private to its owner before anything is written there.
    if opts.store_root.is_none() && !opts.no_session_persistence {
        let _ = kodact_config::private_state_dir();
    }
    let mut resumed: Option<LoadedSession> = match &opts.resume {
        Resume::New => None,
        Resume::Latest => match store.latest(&cwd) {
            Some(s) => Some(LoadedSession::load(&s.path, None)?),
            None => {
                warnings.push("No conversation found to continue; starting a new one.".into());
                None
            }
        },
        Resume::Id(id) => {
            // An id, or a session's name (`--name`, `/rename`).
            let path = if kodact_session::validate_session_id(id).is_ok() {
                store.find(id)?
            } else {
                store.find_named(&cwd, id).map(|s| s.path).ok_or_else(|| {
                    CoreError::Config(format!("no session named {id:?} here; `kodact --resume` lists them"))
                })?
            };
            let loaded = LoadedSession::load(&path, None)?;
            // Its file and tools belong to its own directory; writing it from here
            // would split it into two files with the same id.
            if !opts.fork_session && path.parent() != Some(store.project_dir(&cwd).as_path()) {
                let home = if loaded.cwd.as_os_str().is_empty() {
                    "another directory".to_string()
                } else {
                    loaded.cwd.display().to_string()
                };
                if !loaded.cwd.as_os_str().is_empty() && !loaded.cwd.exists() {
                    return Err(CoreError::Config(format!(
                        "session {id} belongs to {home}, which is gone: add --fork-session to continue a copy here"
                    )));
                }
                return Err(CoreError::Config(format!(
                    "session {id} belongs to {home}: resume it from there, or add --fork-session to continue a copy here"
                )));
            }
            Some(loaded)
        }
        Resume::Loaded(l) => Some((**l).clone()),
    };
    let session_id = match (&resumed, opts.fork_session, &opts.session_id) {
        (Some(_), true, Some(id)) | (None, _, Some(id)) => id.clone(),
        (Some(r), false, _) => r.session_id.clone(),
        _ => uuid::Uuid::new_v4().to_string(),
    };
    kodact_session::validate_session_id(&session_id)?;
    // Two KodActs writing one conversation: each goes on from where it was, and only the last to
    // write is there next time. `--continue` goes on in a copy; an id asked for by name is kept.
    let mut session_id = session_id;
    if opts.store_root.is_none() && !opts.no_session_persistence {
        if let Some(r) = resumed.as_mut().filter(|r| !kodact_config::lock::hold_session(&r.session_id)) {
            if matches!(opts.resume, Resume::Latest) && !opts.fork_session {
                session_id = uuid::Uuid::new_v4().to_string();
                warnings.push(
                    "This conversation is open in another KodAct: going on in a copy, so that neither loses what \
                     the other adds."
                        .into(),
                );
            }
            if r.session_id == session_id {
                warnings.push(
                    "This conversation is open in another KodAct: what one adds is lost to the other. \
                     --fork-session goes on in a copy."
                        .into(),
                );
            } else {
                r.without_open_turn();
            }
        }
        kodact_config::lock::hold_session(&session_id);
    }
    if let Some(n) = resumed.as_ref().map(|r| r.damaged).filter(|n| *n > 0) {
        warnings.push(format!(
            "The saved conversation has {n} damaged line{}: skipped, and what they held is missing.",
            if n == 1 { "" } else { "s" }
        ));
    }
    // A new session under an id that is taken would start a new file in its place: the
    // conversation saved under it was lost (two scripts passed the same --session-id).
    if opts.session_id.as_deref() == Some(session_id.as_str())
        && resumed.as_ref().is_none_or(|r| r.session_id != session_id)
        && store.find(&session_id).is_ok()
    {
        return Err(CoreError::Config(format!(
            "session {session_id} already exists, and a new session can't take its id: `--resume {session_id}` \
             continues it, or pass another --session-id"
        )));
    }
    let git_branch = kodact_git::current_branch(&cwd);
    // A store that can't be written (a full disk, a read-only home, a file where its folder
    // should be) used to stop KodAct from starting, with the bare OS error. The session
    // starts unsaved and says so; a resume of a session that exists still fails as before.
    // The index of projects is read and written back, like settings.
    let index_lock = (!opts.no_session_persistence).then(kodact_config::lock::edit_lock);
    let transcript = match Transcript::create(
        &store,
        &cwd,
        &session_id,
        git_branch.clone(),
        !opts.no_session_persistence,
    ) {
        Ok(t) => t,
        Err(kodact_session::SessionError::Io(e)) if !opts.no_session_persistence && resumed.is_none() => {
            warnings.push(format!(
                "This conversation is not being saved: cannot write the session store at {} ({e}). Free space or fix the \
                 folder's permissions to save the next one; --no-session-persistence starts without this warning.",
                store.root.display()
            ));
            Transcript::create(&store, &cwd, &session_id, git_branch, false)?
        }
        Err(e) => return Err(e.into()),
    };
    drop(index_lock);
    let transcript = Arc::new(transcript);
    if let Some(r) = &resumed {
        if r.session_id != session_id {
            transcript.write_fork_of(r);
        }
    }
    if let Some(w) = &worktree {
        transcript.append_meta(json!({"worktree": {"name": w.name, "path": w.path, "mainRepo": w.main_repo}}));
        if transcript.path().is_some() {
            store.register_project(&cwd, Some(&w.main_repo))?;
        }
    }

    // Working directories: flags, settings, and whatever the resumed session had.
    let mut add_dirs: Vec<PathBuf> = opts.add_dirs.iter().map(|d| kodact_permissions::normalize(d, &cwd)).collect();
    for d in settings.strings("/permissions/additionalDirectories") {
        add_dirs.push(kodact_permissions::normalize(Path::new(&d), &cwd));
    }
    if let Some(r) = &resumed {
        add_dirs.extend(r.additional_dirs.iter().cloned());
    }
    // Their skills load too, in the order they were added.
    if !opts.bare {
        let mut seen = std::collections::HashSet::new();
        let ordered: Vec<PathBuf> = add_dirs.iter().filter(|d| seen.insert((*d).clone())).cloned().collect();
        kodact_agents::skills::add_dir_skills(&mut skills, &ordered, &mut warnings);
        apply_skill_settings(&mut skills, &settings);
    }
    if opts.restricted {
        for s in &mut skills {
            s.no_shell = true;
        }
    }
    add_dirs.sort();
    add_dirs.dedup();
    if !add_dirs.is_empty() {
        transcript.append_meta(json!({"additionalDirectories": add_dirs}));
    }

    // Permissions.
    let mode_name = if opts.dangerously_skip_permissions {
        Some("bypassPermissions".to_string())
    } else {
        opts.permission_mode.clone().or_else(|| settings.str("/permissions/defaultMode").map(str::to_string))
    };
    let mut mode = match mode_name.as_deref() {
        Some(m) => PermissionMode::parse(m).ok_or_else(|| {
            CoreError::Config(match &opts.permission_mode {
                Some(_) => format!("unknown permission mode {m:?}"),
                None => format!(
                    "unknown permission mode {m:?} in permissions.defaultMode of the settings; \
                         `kodact config set permissions.defaultMode default` puts it right"
                ),
            })
        })?,
        None => PermissionMode::Default,
    };
    let bypass_disabled =
        settings.managed().and_then(|m| m.pointer("/permissions/disableBypassPermissionsMode")).and_then(Value::as_str)
            == Some("disable");
    if mode == PermissionMode::BypassPermissions && opts.restricted {
        return Err(CoreError::Config("--restricted refuses bypassPermissions".into()));
    }
    if mode == PermissionMode::BypassPermissions && bypass_disabled {
        warnings.push("bypassPermissions is disabled by managed settings; using default mode.".into());
        mode = PermissionMode::Default;
    }
    let mut allow = settings.strings("/permissions/allow");
    allow.extend(opts.allowed_tools.iter().cloned());
    let ask = settings.strings("/permissions/ask");
    let mut deny = settings.strings("/permissions/deny");
    deny.extend(
        opts.disallowed_tools.iter().flat_map(|s| kodact_permissions::split_rule_list(s)).filter(|r| r.contains('(')),
    );
    // A slip in a flag that forbids something is not passed over: `--disallowedTools "Bash(rm"`
    // forbade nothing.
    let flag_rules = opts.disallowed_tools.iter().flat_map(|s| kodact_permissions::split_rule_list(s));
    if let Some(e) = flag_rules.filter(|r| r.contains('(')).find_map(|r| kodact_permissions::Rule::parse(&r).err()) {
        return Err(CoreError::Config(format!("--disallowedTools: {e}")));
    }
    let (rules, rule_errors): (RuleSet, _) = RuleSet::from_strings(&allow, &ask, &deny);
    warnings.extend(rule_errors.iter().map(|e| e.to_string()));
    let mut permissions = kodact_permissions::Engine::new(mode, rules, &cwd, &add_dirs);
    permissions.confined = opts.restricted;
    // Output too long for a tool result is saved here, and may be read back without a prompt.
    let spill_dir = kodact_config::cache_dir().join("tool-output").join(&session_id);
    permissions.add_read_dir(&spill_dir);
    // A plugin's or skill's own files (its scripts, templates, references) are read
    // without a prompt: the skill tells the model to look at them. Writing there still asks.
    for dir in plugins.iter().map(|p| &p.dir).chain(skills.iter().map(|s| &s.dir)) {
        if !dir.as_os_str().is_empty() {
            permissions.add_read_dir(dir);
        }
    }

    // Tools.
    let mut tools = ToolRegistry::new();
    kodact_tools::builtin::register_core(&mut tools);
    kodact_tools::builtin::set_shell(&mut tools, &shell);
    let line_edits = line_edits(&settings);
    let unread_edits = unread_edits(&settings);
    kodact_tools::builtin::set_edit_options(&mut tools, line_edits, unread_edits);
    // The passing-snapshot nudge saves with the Checkpoint tool, so it brings the tool along.
    let checkpoints = memory_tool(&settings, "KODACT_CHECKPOINTS", "/tools/checkpoint")
        || nudges(&settings, &mut vec![]).passing_snapshots;
    kodact_tools::builtin::set_memory_tools(
        &mut tools,
        memory_tool(&settings, "KODACT_NOTES", "/tools/notes"),
        checkpoints,
    );
    // The task tools in place of TodoWrite: by setting, or when `--tools` names one of them
    // (a script or host written for the reference CLI's task tools).
    let named_tasks = opts.tools.as_ref().is_some_and(|l| {
        l.iter()
            .flat_map(|s| kodact_permissions::split_rule_list(s))
            .any(|n| kodact_tools::builtin::TASK_TOOLS.contains(&n.as_str()))
    });
    let task_tools = named_tasks || memory_tool(&settings, "KODACT_TASKS", "/tools/tasks");
    kodact_tools::builtin::set_task_tools(&mut tools, task_tools);
    let web_tools = web_tools(&provider, &settings, &session_model(&opts, &settings), &mut warnings);
    for t in &web_tools {
        tools.register(t.clone());
    }
    // The Skill tool reaches the session (sub-agents, hooks, files) once it exists.
    let skill_links: Arc<std::sync::OnceLock<kodact_agents::skills::SkillLinks>> = Default::default();
    // Your commands too, as the reference CLI offers them (its SlashCommand tool became Skill):
    // the model can run `/review` itself when the task calls for it. A skill of the same name wins.
    let mut model_skills = skills.clone();
    for c in commands.iter().filter(|c| c.model_invocable && !c.description.is_empty()) {
        if !model_skills.iter().any(|s| s.name == c.name) {
            model_skills.push(c.as_skill());
        }
    }
    if model_skills.iter().any(|s| s.model_invocable) {
        tools.register(Arc::new(kodact_agents::SkillTool::with_links(model_skills, skill_links.clone())));
    }
    // Scheduled prompts (C19), unless KODACT_DISABLE_CRON is set.
    let scheduler = (!schedule::disabled()).then(|| {
        let mut s = schedule::Scheduler::default();
        if let Some(rec) = resumed.as_ref().and_then(|r| r.schedule.as_ref()) {
            s.restore(rec);
        }
        Arc::new(std::sync::Mutex::new(s))
    });
    if let Some(s) = &scheduler {
        for t in schedule_tools::tools(s, &transcript) {
            tools.register(t);
        }
    }
    // The Advisor tool, shown only while an advisor model is set (`/advisor`).
    let advisor: advisor::AdvisorCell =
        Arc::new(std::sync::RwLock::new(settings.str("/advisorModel").map(kodact_api::resolve_model)));
    tools.register(Arc::new(advisor::Advisor { provider: provider.clone(), model: advisor.clone() }));
    let agent_store =
        (!opts.no_session_persistence).then(|| SessionStore::new(store.root.join("agents").join(&session_id)));
    // The agent tool is made last, once the session it starts agents from exists.
    let known_tools: Vec<String> = tools.names().into_iter().chain(["Task".to_string()]).collect();
    if let Some(list) = &opts.tools {
        let names: Vec<String> = list.iter().flat_map(|s| kodact_permissions::split_rule_list(s)).collect();
        if !(names.len() == 1 && names[0] == "default") {
            // `bash` for `Bash` ran with no tools and said nothing.
            for n in names.iter().filter(|n| !known_tools.contains(n) && !n.starts_with("mcp__")) {
                if let Some(near) = known_tools.iter().find(|k| commands::edit_distance(k, n) <= 2) {
                    warnings.push(format!("--tools names the tool {n}, which doesn't exist. Did you mean {near}?"));
                }
            }
            tools.retain(|n| names.iter().any(|x| x == n));
        }
    }
    // An agent whose file misspells its tools ran without them.
    for a in agents.iter().filter(|a| a.source != kodact_agents::AgentSource::Builtin) {
        let list = a.tools.as_deref().unwrap_or_default();
        let known = |t: &str| known_tools.iter().any(|k| k == t) || t.starts_with("mcp__");
        let unknown: Vec<&str> = list.iter().map(|t| kodact_agents::tool_name(t)).filter(|t| !known(t)).collect();
        let near = unknown.iter().find_map(|t| {
            let near = known_tools.iter().find(|k| commands::edit_distance(k, t) <= 2)?;
            Some(format!("agent {} names the tool {t}, which doesn't exist. Did you mean {near}?", a.name))
        });
        let none = || format!("agent {} has no tools: there is no {}.", a.name, unknown.join(" or "));
        warnings.extend(near.or_else(|| (!list.is_empty() && unknown.len() == list.len()).then(none)));
    }
    // MCP tools join after `--tools` (which names built-ins) and before `--disallowedTools`.
    if let Some(m) = &opts.mcp {
        for t in m.tools() {
            tools.register(t);
        }
    }
    let autonomous = opts.autonomous || settings.bool("/autonomous") == Some(true);
    let mut removed = removed_tools(&opts.disallowed_tools);
    // `Bsah(rm:*)` forbids nothing and says nothing. Only a name close to a tool's is a slip:
    // others may be of a tool that is off here, or that another CLI has.
    let bare = removed.iter().filter_map(|r| Rule::parse(r).ok());
    let mut named: Vec<String> = [&allow, &ask, &deny]
        .into_iter()
        .flatten()
        .filter_map(|r| Rule::parse(r).ok())
        .chain(bare)
        .map(|r| r.tool)
        .filter(|t| t.len() >= 4 && !t.contains('*') && !t.starts_with("mcp__") && !known_tools.contains(t))
        .collect();
    named.sort();
    named.dedup();
    for t in named {
        if let Some(near) = known_tools.iter().find(|k| commands::edit_distance(k, &t) <= 2) {
            warnings.push(format!("a permission rule names the tool {t}, which doesn't exist. Did you mean {near}?"));
        }
    }
    if opts.restricted {
        // Kept only when `--tools` names it.
        let named: Vec<String> =
            opts.tools.iter().flatten().flat_map(|s| kodact_permissions::split_rule_list(s)).collect();
        for t in RESTRICTED_TOOLS {
            if !named.iter().any(|n| n == t) {
                removed.push(t.to_string());
            }
        }
    }
    if autonomous {
        // Nobody answers questions or approves plans in an unattended run.
        removed.extend(["AskUserQuestion", "EnterPlanMode", "ExitPlanMode"].map(String::from));
        // Nor does anyone come back later: a task scheduled for after the run never runs, and a
        // wake-up waits out the clock (rstan-to-pystan, 2026-11-17: one ScheduleWakeup, then the time limit).
        removed.extend(["CronCreate", "CronList", "CronDelete", "ScheduleWakeup"].map(String::from));
        // And the work must land in the checkout the run was given, not in a worktree beside it.
        removed.extend(["EnterWorktree", "ExitWorktree"].map(String::from));
    }
    if opts.one_shot && !autonomous {
        // `-p` with its prompt up front: nobody is there to answer a question or approve leaving
        // plan mode, so those tools could only be refused, yet their descriptions went out with
        // every request (field test 2026-12-14: 8,140 input tokens to answer "PONG").
        // AskUserQuestion stays when a PreToolUse hook could answer it, and ExitPlanMode in plan
        // mode, where presenting the plan is how the run ends.
        let hook_answers = !opts.bare
            && settings.bool("/disableAllHooks") != Some(true)
            && (settings.get("/hooks/PreToolUse").is_some() || plugins.iter().any(|p| p.hooks().is_some()));
        if !hook_answers {
            removed.push("AskUserQuestion".into());
        }
        removed.push("EnterPlanMode".into());
        if mode != PermissionMode::Plan {
            removed.push("ExitPlanMode".into());
        }
    }
    if !kodact_git::is_repo(&cwd) {
        // Outside a repository they can only refuse: not worth their place in every request.
        removed.extend(["EnterWorktree", "ExitWorktree"].map(String::from));
    }
    tools.retain(|n| !removed.iter().any(|r| Rule::parse(r).map(|rule| rule.covers_tool(n)).unwrap_or(false)));

    let mut tool_ctx = ToolContext::new(&cwd);
    let session_files = tool_ctx.files.clone();
    tool_ctx.shell = shell.clone();
    if let Some(shells) = &opts.shells {
        tool_ctx.shells = shells.clone();
    }
    tool_ctx.session_id = session_id.clone();
    tool_ctx.spill_dir = Some(spill_dir);
    tool_ctx.transcript_path = transcript.path().map(Path::to_path_buf);
    {
        let mut wd = tool_ctx.working_dirs.write().unwrap();
        wd.extend(add_dirs.iter().cloned());
    }
    // OS sandbox for shell commands: flag > KODACT_SANDBOX > settings.
    let sandbox_mode = opts
        .sandbox
        .clone()
        .or_else(|| env_nonempty("KODACT_SANDBOX"))
        .or_else(|| settings.str("/sandbox/mode").map(str::to_string));
    if let Some(m) = sandbox_mode {
        let parsed = kodact_tools::sandbox::SandboxMode::parse(&m).ok_or_else(|| {
            CoreError::Config(format!("unknown sandbox mode {m:?}: expected off, read-only or workspace-write"))
        })?;
        if let Some(mode) = parsed {
            if kodact_tools::sandbox::backend().is_none() {
                warnings.push(format!(
                    "sandbox {} requested but unavailable ({}); shell commands will ask for approval instead",
                    mode.as_str(),
                    kodact_tools::sandbox::unavailable_reason()
                ));
            } else {
                tool_ctx.set_sandbox(Some(kodact_tools::sandbox::SandboxPolicy {
                    mode,
                    network: settings.bool("/sandbox/network").unwrap_or(false),
                    writable_roots: vec![],
                    extra_writable: settings.strings("/sandbox/writableRoots").into_iter().map(PathBuf::from).collect(),
                }));
            }
        }
    }
    let mut env: HashMap<String, String> = settings.env().into_iter().collect();
    env.insert("KODACT_SESSION_ID".into(), session_id.clone());
    // The session's effort, for skills that ask for `${KODACT_EFFORT}`.
    if let Some(e) = opts.effort.clone().or_else(|| settings.str("/effortLevel").map(str::to_string)) {
        env.insert("KODACT_EFFORT".into(), e);
    }
    tool_ctx.env = Arc::new(env);

    // Hooks.
    let (mut hooks_cfg, hook_errors) = HooksConfig::from_settings(settings.get("/hooks"));
    warnings.extend(hook_errors.into_iter().map(|e| format!("hooks: {e}")));
    for (event, m) in hooks_cfg.events.iter().flat_map(|(e, l)| l.iter().map(move |m| (*e, m))) {
        let problem = m.pattern.as_deref().and_then(|p| commands::matcher_problem(event, p, &known_tools));
        warnings.extend(problem.map(|e| format!("hooks: {}: {e}", event.as_str())));
    }
    for p in &plugins {
        let Some(h) = p.hooks() else { continue };
        let (cfg, errors) = HooksConfig::from_settings(Some(&h));
        warnings.extend(errors.into_iter().map(|e| format!("plugin {}: hooks: {e}", p.name)));
        let plugin = kodact_hooks::HookPlugin { name: p.name.clone(), root: p.dir.clone(), data: p.data_dir() };
        hooks_cfg.extend(cfg.of_plugin(&plugin));
    }
    let mut hooks = HookRunner::new(
        hooks_cfg,
        HookBase {
            session_id: session_id.clone(),
            transcript_path: transcript.path().map(Path::to_path_buf),
            cwd: cwd.clone(),
            project_dir: cwd.clone(),
        },
    );
    hooks.disabled = opts.bare || settings.bool("/disableAllHooks") == Some(true);
    hooks.shell = Some(shell.clone());
    if let Some(agent) = &main_agent {
        tools.retain(|n| agent.has_tool(n));
        if !agent.limits().is_empty() {
            permissions.limits.push(agent.limits());
        }
    }

    // Model and system prompt.
    let model = session_model(&opts, &settings);
    // Limits for models the built-in table doesn't know (C9 compaction needs the real window).
    let pricing = pricing_from_settings(&settings);
    let autocompact_window = match opts.autocompact.as_deref() {
        Some(v) => parse_autocompact(v)?,
        None => settings.get("/autoCompactWindow").and_then(Value::as_u64),
    };
    warnings.extend(apply_model_limits(&settings));
    warnings.extend(apply_request_params(&settings));
    // Limits this endpoint stated by refusing a request in an earlier session: the endpoint's own
    // word, below modelLimits. Only for the endpoint KodAct itself connects to.
    if opts.provider.is_none() {
        keep_learned_limits(&settings);
    }
    // No window of the model's own: KODACT_CONTEXT_WINDOW or the guess stands in, and the
    // endpoint may still report the real one, which wins over both.
    if kodact_api::models::window_unknown(&model) && opts.provider.is_none() {
        if kodact_api::models::limits_source(&model) == kodact_api::models::LimitsSource::Guessed {
            warnings.push(unknown_model_notice(&model, pricing.contains_key(&model)));
        }
        // An OpenAI-compatible endpoint may report the window in its model list.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let p = provider.clone();
            rt.spawn(async move {
                let _ = p.list_models().await;
            });
        }
    }
    let fallback_models: Vec<String> = opts
        .fallback_models
        .iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(kodact_api::resolve_model)
        .collect();
    let verify = verify_config(&settings, &cwd, autonomous);
    let mut env_info = EnvInfo::collect(&cwd, &add_dirs, &model);
    env_info.shell = kodact_platform::shell::env_line(&shell);
    if env_snapshot(&settings) {
        env_info.snapshot = Some(kodact_engine::env_snapshot::collect(&cwd)).filter(|s| !s.is_empty());
    }
    if let Some(v) = &verify {
        env_info.checks = v.commands.clone();
    }
    let nudge_config = nudges_with(&settings, &mut warnings, opts.tui_defaults.then_some(TUI_NUDGES));
    let prompt = PromptSpec {
        replace: opts.system_prompt.clone(),
        append: opts.append_system_prompt.clone(),
        agent: main_agent.as_ref().map(|a| a.prompt.clone()),
        mcp_instructions: opts.mcp.as_ref().and_then(|m| m.instructions()),
        prompts_dir: env_nonempty("KODACT_PROMPTS_DIR").map(PathBuf::from),
        exclude_dynamic: opts.exclude_dynamic_system_prompt_sections,
        output_style: Some(style.prompt.clone()).filter(|p| !p.is_empty()),
        autonomous,
        short: short_prompt(&settings),
        todo_tracking: nudge_config.todo_tracking,
        task_tools,
        env: env_info,
    };
    let sp_opts = prompt.options();
    for (tool, text) in kodact_engine::prompts::tool_description_overrides(&sp_opts) {
        tools.set_description(&tool, text);
    }
    let (system, deferred) = prompt.build();
    let mut initial = vec![];
    if let Some(d) = deferred {
        initial.push(d);
    }
    if !opts.bare {
        if let Some(m) = memory_context(&cwd) {
            initial.push(m);
        }
    }

    // Sub-agents: the Task tool and `/subtask` share this session's provider, rules, hooks and budget.
    let memory = if opts.bare { None } else { memory_context(&cwd) };
    let agent_rt = Arc::new(kodact_agents::AgentRuntime {
        provider: provider.clone(),
        agents: agents.clone(),
        project_dir: cwd.clone(),
        working_dirs: tool_ctx.working_dirs.clone(),
        env: tool_ctx.env.clone(),
        sandbox: tool_ctx.sandbox.clone(),
        shell: shell.clone(),
        line_edits,
        unread_edits,
        agent_slots: Arc::new(tokio::sync::Semaphore::new(
            kodact_api::numbers::from_env("KODACT_MAX_PARALLEL_AGENTS", 1)
                .map(|n| n as usize)
                .or_else(|| settings.get("/maxParallelAgents").and_then(Value::as_u64).map(|n| n as usize))
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_PARALLEL_AGENTS),
        )),
        extra_tools: web_tools
            .iter()
            .cloned()
            .chain(opts.mcp.as_ref().map(|m| m.tools()).unwrap_or_default())
            .collect(),
        store: agent_store,
        spill_dir: tool_ctx.spill_dir.clone(),
        session_id: session_id.clone(),
        hooks: hooks.clone(),
        sink: sink.clone(),
        base: EngineConfig {
            reminders: reminders_enabled(&settings),
            max_output_tokens: max_output_from_env().unwrap_or(32_000),
            pricing: pricing.clone(),
            autocompact_window,
            auto_compact: settings.bool("/autoCompactEnabled").unwrap_or(true),
            background_summary: background_summary(&settings),
            keep_recent: keep_recent(&settings),
            summary_model: summary_model(&settings),
            // As in the session: a sub-agent on the same endpoint gets its reasoning back too.
            carry_reasoning: carry_reasoning(&settings),
            ..Default::default()
        },
        memory_context: memory.clone(),
        parent: std::sync::OnceLock::new(),
    });
    if tools.get("Task").is_none()
        && opts.tools.as_ref().map(|t| t.iter().any(|x| x.contains("Task") || x == "default")).unwrap_or(true)
        && main_agent.as_ref().is_none_or(|a| a.has_tool("Task"))
        && !removed.iter().any(|r| r == "Task")
    {
        tools.register(Arc::new(kodact_agents::TaskTool { rt: agent_rt.clone() }));
    }
    let tool_names = tools.names();
    let cfg = EngineConfig {
        reminders: reminders_enabled(&settings),
        model: model.clone(),
        fallback_models,
        max_output_tokens: max_output_from_env().unwrap_or(32_000),
        effort: opts.effort.clone().or_else(|| settings.str("/effortLevel").map(str::to_string)),
        max_thinking_tokens: opts
            .max_thinking_tokens
            .or_else(|| kodact_api::numbers::from_env("KODACT_MAX_THINKING_TOKENS", 0).and_then(|n| n.try_into().ok()))
            .or_else(|| (settings.bool("/alwaysThinkingEnabled") == Some(false)).then_some(0)),
        max_turns: opts.max_turns,
        max_budget_usd: opts.max_budget_usd,
        time_limit: opts.max_time.map(kodact_engine::TimeLimit::starting_now),
        autonomous,
        api_retry_wait: EngineConfig::default().api_retry_wait,
        time_box_floor: EngineConfig::default().time_box_floor,
        carry_reasoning: carry_reasoning(&settings),
        json_schema: opts.json_schema.clone(),
        pricing,
        initial_context: (!initial.is_empty()).then(|| initial.join("\n\n")),
        metadata_user_id: None,
        autocompact_window,
        auto_compact: settings.bool("/autoCompactEnabled").unwrap_or(true),
        background_summary: background_summary(&settings),
        keep_recent: keep_recent(&settings),
        summary_model: summary_model(&settings),
        is_subagent: false,
        edit_diagnostics: edit_diagnostics(&settings, verify.is_some()),
        language_servers: language_servers(&settings, verify.is_some()),
        formatters: formatters(&settings, verify.is_some()),
        one_shot: opts.one_shot,
        finish_check: autonomous && finish_check(&settings),
        check_model: settings.str("/goalCheckModel").map(kodact_api::resolve_model),
        verify,
        escalate_output: env_nonempty("KODACT_MAX_OUTPUT_TOKENS").is_none(),
        fast: settings.bool("/fastMode").unwrap_or(false),
        nudges: nudge_config,
    };
    let parts = EngineParts {
        provider: provider.clone(),
        tools,
        tool_ctx,
        permissions,
        hooks,
        prompter,
        sink,
        transcript: transcript.clone(),
        history: Arc::new({
            let dir_of = |id: &str| match &opts.store_root {
                Some(root) => root.with_file_name("file-history").join(id),
                None => kodact_session::kodact_home().join("file-history").join(id),
            };
            // A fork keeps the checkpoints of the prompts it copied.
            if let Some(r) = resumed.as_ref().filter(|r| r.session_id != session_id) {
                kodact_session::copy_history(&dir_of(&r.session_id), &dir_of(&session_id));
            }
            FileHistory::new(dir_of(&session_id))
        }),
        system,
    };
    let mut engine = Engine::new(cfg, parts)?;
    if let Some(name) = opts.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        engine.transcript().set_title(name);
    }
    let _ = agent_rt.parent.set(kodact_agents::ParentLink {
        handle: engine.handle(),
        prompter: engine.prompter(),
        history: engine.history().clone(),
    });
    let _ = skill_links.set(kodact_agents::skills::SkillLinks { rt: agent_rt.clone(), files: session_files });
    if let Some(r) = resumed.as_mut() {
        engine.restore(r);
        engine.set_start_source("resume");
    }

    // Persist "always allow" answers to the settings file they name.
    let cwd_for_updates = cwd.clone();
    engine.set_permission_update_handler(Box::new(move |upd| persist_permission_update(&cwd_for_updates, upd)));

    let init = InitInfo {
        cwd: cwd.display().to_string(),
        session_id: session_id.clone(),
        tools: tool_names,
        mcp_servers: opts
            .mcp
            .as_ref()
            .map(|m| m.status().into_iter().map(|(name, status)| McpServerStatus { name, status }).collect())
            .unwrap_or_default(),
        model,
        permission_mode: mode.as_str().into(),
        slash_commands: commands::Catalog {
            commands: commands.clone(),
            skills: skills.clone(),
            mcp: opts.mcp.clone(),
            ..Default::default()
        }
        .names(commands::Surface::Stream),
        api_key_source: provider.origin().map(|o| o.api_key_source()).unwrap_or("none").into(),
        kodact_version: VERSION.into(),
        output_style: style.name.clone(),
        agents: agents.iter().map(|a| a.name.clone()).collect(),
        skills: skills.iter().map(|s| s.name.clone()).collect(),
        plugins: plugins.iter().map(|p| json!({"name": p.name, "path": p.dir})).collect(),
        uuid: uuid::Uuid::new_v4().to_string(),
    };
    Ok(Session {
        engine,
        init,
        prompt,
        scheduler,
        advisor,
        agent_rt,
        commands,
        skills,
        styles,
        plugins,
        agents,
        settings,
        warnings,
        session_id,
        resumed,
    })
}

/// `auto` or a token count between 100k and 1M (`200000`, `200k`, `1m`).
pub fn parse_autocompact(v: &str) -> Result<Option<u64>, CoreError> {
    let t = v.trim().to_ascii_lowercase();
    if t == "auto" {
        return Ok(None);
    }
    let n = if let Some(k) = t.strip_suffix('k') {
        k.parse::<f64>().ok().map(|n| (n * 1_000.0) as u64)
    } else if let Some(m) = t.strip_suffix('m') {
        m.parse::<f64>().ok().map(|n| (n * 1_000_000.0) as u64)
    } else {
        t.replace('_', "").parse::<u64>().ok()
    };
    match n {
        Some(n) if (100_000..=1_000_000).contains(&n) => Ok(Some(n)),
        _ => Err(CoreError::Config(format!("--autocompact must be auto or 100k-1M tokens, got {v:?}"))),
    }
}

/// Keep the per-person `.kodact/settings.local.json` out of git (as worktrees are),
/// so its rules and paths aren't committed and shared by accident.
pub fn ignore_local_settings(project: &Path) {
    if let Some(root) = kodact_git::repo_root(project) {
        let _ = kodact_git::exclude(&root, "**/.kodact/settings.local.json");
    }
}

/// Write an accepted `addRules` / `setMode` / `addDirectories` update to its settings file.
pub fn persist_permission_update(cwd: &Path, upd: &Value) {
    let dest = upd.get("destination").and_then(Value::as_str).unwrap_or("session");
    let file = match dest {
        "userSettings" => kodact_config::kodact_home().join("settings.json"),
        "projectSettings" => kodact_config::project_dir(cwd).join("settings.json"),
        "localSettings" => {
            ignore_local_settings(cwd);
            kodact_config::project_dir(cwd).join("settings.local.json")
        }
        _ => return,
    };
    let _lock = kodact_config::lock::edit_lock();
    let current = kodact_config::read_for_edit(&file).unwrap_or_else(|_| json!({}));
    let result = match upd.get("type").and_then(Value::as_str) {
        Some("addRules") => {
            let behavior = upd.get("behavior").and_then(Value::as_str).unwrap_or("allow");
            let mut list = kodact_config::list_at(&current, &format!("/permissions/{behavior}"));
            for r in upd.get("rules").and_then(Value::as_array).into_iter().flatten() {
                if let Ok(rv) = serde_json::from_value::<kodact_permissions::RuleValue>(r.clone()) {
                    let s = json!(rv.to_rule_string());
                    if !list.contains(&s) {
                        list.push(s);
                    }
                }
            }
            kodact_config::write_setting(&file, &["permissions", behavior], Value::Array(list))
        }
        Some("setMode") => kodact_config::write_setting(&file, &["permissions", "defaultMode"], upd["mode"].clone()),
        Some("addDirectories") => {
            let mut list = kodact_config::list_at(&current, "/permissions/additionalDirectories");
            for d in upd.get("directories").and_then(Value::as_array).into_iter().flatten() {
                if !list.contains(d) {
                    list.push(d.clone());
                }
            }
            kodact_config::write_setting(&file, &["permissions", "additionalDirectories"], Value::Array(list))
        }
        _ => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!(error = %e, file = %file.display(), "could not save permission update");
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod driver_tests;
