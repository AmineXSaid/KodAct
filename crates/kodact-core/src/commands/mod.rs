//! Built-in slash commands: one registry for every front end (contract C17).
//!
//! A message that starts with `/name` is one of these, in this order:
//! 1. a built-in command from [`BUILTINS`];
//! 2. a custom command (`commands/*.md`);
//! 3. a skill, or a chain of up to six (`/a /b text`);
//! 4. an MCP prompt (`/mcp__server__prompt`).
//!
//! A name containing `/`, a file name (`/package.json is stale`) or an
//! existing root path (`/tmp is full`) that names no command is an ordinary
//! prompt. Anything else is `Unknown command: /name`.
//!
//! [`BUILTINS`] is the only list of built-ins. `/help`, `system/init`
//! `slash_commands` and the stream-json `initialize` `commands` are all
//! generated from it.

mod agents;
mod feedback;
mod hooks;
mod immediate;
mod importing;
mod looping;
mod mcp;
pub mod picker;
mod run;
pub mod screens;
mod session;
mod settings;
mod switching;

pub(crate) use hooks::matcher_problem;
pub use immediate::{context_usage, execute_immediate, immediate};
pub(crate) use looping::scheduled_prompt;
pub use run::{count, execute, memory_target, plugin_cli_args, run_editor, run_kodact, thousands, Exec};
pub(crate) use run::{duration, expand_inline};
pub use session::{clean_title, export_text, render_conversation};
pub(crate) use session::{goal_model, side_request_within};
pub use settings::{misnamed_tool, set_style as set_output_style, setting_problem, Scope, STYLES, THEMES};

use std::path::Path;
use std::sync::Arc;

use kodact_agents::{CommandDef, SkillDef};
use serde_json::{json, Value};

/// Where a command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// `-p` with text or json output: one prompt, then exit.
    Print,
    /// `-p --input-format stream-json`: an SDK host drives the session.
    Stream,
    /// The line REPL.
    Repl,
    /// The full-screen UI.
    Tui,
}

/// A set of [`Surface`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surfaces(u8);

impl Surfaces {
    pub const ALL: Surfaces = Surfaces(0b1111);
    pub const INTERACTIVE: Surfaces = Surfaces(0b1100);
    pub const TUI: Surfaces = Surfaces(0b1000);

    pub fn has(self, s: Surface) -> bool {
        let bit = match s {
            Surface::Print => 0b0001,
            Surface::Stream => 0b0010,
            Surface::Repl => 0b0100,
            Surface::Tui => 0b1000,
        };
        self.0 & bit != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandSpec {
    pub id: Builtin,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    /// Argument hint, e.g. `[instructions]`.
    pub args: &'static str,
    pub description: &'static str,
    pub surfaces: Surfaces,
    /// Runs at once, even while a turn is in progress (TUI and stream-json).
    pub immediate: bool,
}

/// The command table and the `Builtin` enum, from one list, so a command
/// can't be in one and missing from the other.
macro_rules! builtins {
    ($( ($id:ident, $($rest:tt)*) ),* $(,)?) => {
        /// A built-in command.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Builtin { $($id),* }

        /// Every built-in command, alphabetically.
        pub static BUILTINS: &[CommandSpec] = &[ $( cmd!($id, $($rest)*) ),* ];
    };
}

macro_rules! cmd {
    ($id:ident, $name:literal, [$($alias:literal),*], $args:literal, $desc:literal) => {
        cmd!($id, $name, [$($alias),*], $args, $desc, Surfaces::ALL, false)
    };
    ($id:ident, $name:literal, [$($alias:literal),*], $args:literal, $desc:literal, $surf:expr, $imm:expr) => {
        CommandSpec {
            id: Builtin::$id,
            name: $name,
            aliases: &[$($alias),*],
            args: $args,
            description: $desc,
            surfaces: $surf,
            immediate: $imm,
        }
    };
}

builtins! {
    (AddDir, "add-dir", [], "<path> [--save]", "Add a working directory for this session"),
    (Advisor, "advisor", [], "[model|off]", "Let KodAct consult a second model for advice at key moments"),
    (
        Agents,
        "agents",
        [],
        "[create <name> --description <text> ...]",
        "List subagents, or create one"
    ),
    (
        Autocompact,
        "autocompact",
        [],
        "[on|off|auto|<tokens>]",
        "Show or set when the conversation is compacted automatically"
    ),
    (Branch, "branch", [], "[name]", "Branch the conversation into a new session; the original stays as it was"),
    (
        Btw,
        "btw",
        [],
        "[question]",
        "Ask a side question without tools; the conversation stays as it was",
        Surfaces::ALL,
        true
    ),
    (Cd, "cd", [], "<directory>", "Move this conversation to another directory"),
    (Clear, "clear", ["reset", "new"], "[name]", "Start a new conversation; the current one stays resumable"),
    (
        Color,
        "color",
        [],
        "[name|default]",
        "Set the accent colour for this session",
        Surfaces::TUI,
        true
    ),
    (Compact, "compact", [], "[instructions]", "Free context by summarizing the conversation so far"),
    (Config, "config", ["settings"], "[key=value ...]", "Show the settings, or change them with key=value"),
    (Context, "context", [], "[all]", "Show what fills the context window", Surfaces::ALL, true),
    (
        Copy,
        "copy",
        [],
        "[n]",
        "Copy the latest answer (or the nth latest) to the clipboard",
        Surfaces::TUI,
        false
    ),
    (Debug, "debug", [], "[description]", "Turn on debug logging, and have KodAct read the log to find a problem"),
    (Diff, "diff", [], "", "Show uncommitted changes, and the files each prompt changed"),
    (Doctor, "doctor", ["checkup"], "", "Check the installation and this session's setup"),
    (Effort, "effort", [], "[low|medium|high|xhigh|max|auto]", "Show or set the model's reasoning effort"),
    (Exit, "exit", ["quit"], "", "Exit KodAct"),
    (Export, "export", [], "[file]", "Export the conversation as plain text"),
    (Fast, "fast", [], "[on|off]", "Turn fast mode on or off, where the model offers it"),
    (
        Feedback,
        "feedback",
        ["bug", "share"],
        "[description]",
        "Save a bug-report bundle on this machine (nothing is uploaded)"
    ),
    (
        Focus,
        "focus",
        [],
        "[on|off]",
        "Keep tool calls out of the scrollback until turned off",
        Surfaces::TUI,
        true
    ),
    (Goal, "goal", [], "[condition|clear]", "Set a goal KodAct keeps working toward until a check finds it met"),
    (Help, "help", [], "", "Show help and the available commands"),
    (
        Hooks,
        "hooks",
        [],
        "[add <Event> <matcher> <command> | remove <Event> <n>]",
        "View the configured hooks, or add or remove one"
    ),
    (
        Import,
        "import",
        [],
        "[codex|gemini|cursor] [--yes]",
        "Bring MCP servers and instructions over from other coding agents"
    ),
    (Keybindings, "keybindings", [], "", "Show the keyboard shortcuts", Surfaces::TUI, true),
    (
        Loop,
        "loop",
        [],
        "[interval] [prompt]",
        "Run a prompt on a schedule, or let KodAct pace it; /tasks lists them"
    ),
    (
        Manager,
        "manager",
        [],
        "",
        "See the session's agents: model, steps, report; stop one or merge its branch",
        Surfaces::TUI,
        true
    ),
    (
        Mcp,
        "mcp",
        [],
        "[reconnect|enable|disable <server|all>]",
        "Show MCP server status, or reconnect, enable or disable a server",
        Surfaces::ALL,
        true
    ),
    (Memory, "memory", [], "[edit [user|project|local|n] | reload]", "List the memory files in use (KODACT.md, AGENTS.md), or edit one"),
    (Model, "model", [], "[model]", "Show the models, or switch to one"),
    (OutputStyle, "output-style", [], "[style]", "Show the output styles, or switch to one"),
    (
        Permissions,
        "permissions",
        ["allowed-tools"],
        "[add|remove ...]",
        "Show the permission rules and working directories, or change the rules"
    ),
    (Plan, "plan", [], "[description]", "Enter plan mode; with a description, start planning it"),
    (Plugin, "plugin", ["plugins"], "[list | add <source> | update [name] | remove <name> | installed]", "List loaded plugins, or install, update and remove them"),
    (Recap, "recap", [], "", "Summarize the session in one line"),
    (ReleaseNotes, "release-notes", [], "", "Show what changed in each version"),
    (ReloadPlugins, "reload-plugins", [], "", "Reload plugins without restarting"),
    (ReloadSkills, "reload-skills", [], "", "Reload skills, commands and agents without restarting"),
    (Rename, "rename", [], "[name]", "Rename this session (KodAct suggests a name when you give none)"),
    (Resume, "resume", ["continue"], "[session]", "Resume another conversation from this directory"),
    (
        Rewind,
        "rewind",
        ["checkpoint", "undo"],
        "[<n> <both|conversation|code|summarize-from|summarize-to>]",
        "Go back to an earlier prompt: restore code, conversation or both, or summarize"
    ),
    (
        Sandbox,
        "sandbox",
        [],
        "[on|off|read-only|workspace-write]",
        "Show or change the OS sandbox for shell commands"
    ),
    (Skills, "skills", [], "", "List available skills"),
    (Status, "status", [], "", "Show version, model, session and setup status", Surfaces::ALL, true),
    (
        Statusline,
        "statusline",
        [],
        "[command|off]",
        "Show a command's output in the status line",
        Surfaces::TUI,
        false
    ),
    (Subtask, "subtask", [], "<task>", "Hand a task to a background agent that starts from this conversation"),
    (
        Tasks,
        "tasks",
        ["bashes"],
        "[stop <id>]",
        "View and stop background work in this session",
        Surfaces::ALL,
        true
    ),
    (
        TerminalSetup,
        "terminal-setup",
        [],
        "[install]",
        "Shift+Enter for new lines; install sets up VS Code, Alacritty or tmux",
        Surfaces::TUI,
        true
    ),
    (Theme, "theme", [], "[style|dark|light|none]", "Choose the look: a style or the colours", Surfaces::TUI, false),
    (
        Usage,
        "usage",
        ["cost", "stats"],
        "",
        "Show this session's cost, token use and activity",
        Surfaces::ALL,
        true
    ),
}

/// The built-in called `name` (or one of its aliases).
/// The newest other conversations in the session's directory, for the
/// front screen: (title or first prompt, how long ago), at most `n`.
pub fn recent_sessions(d: &crate::Driver, n: usize) -> Vec<(String, String)> {
    switching::sessions(d)
        .into_iter()
        .filter(|s| s.message_count > 0)
        .take(n)
        .map(|s| {
            let what = s.title.clone().unwrap_or_else(|| s.first_prompt.lines().next().unwrap_or("").to_string());
            (what.trim().to_string(), switching::age(s.modified))
        })
        .filter(|(what, _)| !what.is_empty())
        .collect()
}

/// The built-in that `text` invokes, when it is typed as a command (`/clear`, `/new work`).
pub fn builtin_of(text: &str) -> Option<Builtin> {
    let name = text.trim_start().strip_prefix('/')?.split_whitespace().next()?;
    lookup(name).map(|c| c.id)
}

pub fn lookup(name: &str) -> Option<&'static CommandSpec> {
    BUILTINS.iter().find(|c| c.name == name || c.aliases.contains(&name))
}

/// What slash commands can reach besides the built-ins.
#[derive(Default)]
pub struct Catalog {
    pub commands: Vec<CommandDef>,
    pub skills: Vec<SkillDef>,
    pub styles: Vec<kodact_agents::OutputStyle>,
    pub plugins: Vec<kodact_agents::Plugin>,
    pub agents: Vec<kodact_agents::AgentDef>,
    pub mcp: Option<Arc<kodact_mcp::McpManager>>,
}

impl Catalog {
    /// Skills a person can type: those a built-in or custom command of the same name doesn't shadow.
    fn user_skills(&self) -> impl Iterator<Item = &SkillDef> {
        self.skills.iter().filter(|s| {
            s.user_invocable && lookup(&s.name).is_none() && !self.commands.iter().any(|c| c.name == s.name)
        })
    }

    fn mcp_prompts(&self) -> Vec<String> {
        self.mcp.as_ref().map(|m| m.prompt_names()).unwrap_or_default()
    }

    /// Command names for `system/init` on `surface`: built-ins, custom commands, skills, MCP prompts.
    pub fn names(&self, surface: Surface) -> Vec<String> {
        BUILTINS
            .iter()
            .filter(|c| c.surfaces.has(surface))
            .map(|c| c.name.to_string())
            .chain(self.commands.iter().map(|c| c.name.clone()))
            .chain(self.user_skills().map(|s| s.name.clone()))
            .chain(self.mcp_prompts())
            .collect()
    }

    /// Whether `prompt` is a built-in command that never asks the model (`/help`, `/doctor`,
    /// `/config`): such a run needs no key.
    pub fn runs_without_a_model(prompt: &str) -> bool {
        const LOCAL: &[&str] = &[
            "help",
            "doctor",
            "checkup",
            "status",
            "config",
            "settings",
            "release-notes",
            "permissions",
            "allowed-tools",
            "hooks",
            "mcp",
            "memory",
            "skills",
            "agents",
            "output-style",
            "sandbox",
            "usage",
            "cost",
            "stats",
            "context",
            "diff",
            "export",
            "tasks",
            "bashes",
            "plugin",
            "plugins",
        ];
        let Some(rest) = prompt.trim().strip_prefix('/') else { return false };
        let name = rest.split_whitespace().next().unwrap_or("");
        LOCAL.contains(&name)
    }

    /// The command a mistyped `/name` most likely meant: a name on `surface` one or two
    /// letters away (one, for names under five letters), when exactly one is that close.
    /// `/modem` → `model`. Spelling only, so it says the same in every language.
    pub fn closest(&self, name: &str, surface: Surface) -> Option<String> {
        let name = name.to_lowercase();
        let reach = if name.chars().count() < 5 { 1 } else { 2 };
        let mut best: Vec<(usize, String)> = self
            .names(surface)
            .into_iter()
            .filter_map(|n| {
                let d = edit_distance(&name, &n.to_lowercase());
                (d <= reach).then_some((d, n))
            })
            .collect();
        best.sort();
        best.dedup_by(|a, b| a.1 == b.1);
        match best.as_slice() {
            [] => None,
            [(_, n)] => Some(n.clone()),
            [(d0, n), (d1, _), ..] if d0 < d1 => Some(n.clone()),
            _ => None,
        }
    }

    /// The `initialize` response's `commands`: `{name, description, argumentHint}`.
    pub fn catalog_json(&self, surface: Surface) -> Vec<Value> {
        let row = |name: &str, desc: &str, hint: &str| json!({"name": name, "description": desc, "argumentHint": hint});
        BUILTINS
            .iter()
            .filter(|c| c.surfaces.has(surface))
            .map(|c| row(c.name, c.description, c.args))
            .chain(self.commands.iter().map(|c| row(&c.name, &c.description, c.argument_hint.as_deref().unwrap_or(""))))
            .chain(self.user_skills().map(|s| row(&s.name, &s.description, "")))
            .chain(self.mcp_prompts().iter().map(|p| row(p, "MCP prompt", "")))
            .collect()
    }

    /// `/help` text for `surface`.
    pub fn help(&self, surface: Surface) -> String {
        let mut lines = vec!["Commands:".to_string()];
        for c in BUILTINS.iter().filter(|c| c.surfaces.has(surface)) {
            let args = if c.args.is_empty() { String::new() } else { format!(" {}", c.args) };
            let aliases = if c.aliases.is_empty() {
                String::new()
            } else {
                format!(" (also {})", c.aliases.iter().map(|a| format!("/{a}")).collect::<Vec<_>>().join(", "))
            };
            lines.push(format!("  /{}{args} - {}{aliases}", c.name, c.description));
        }
        let custom: Vec<String> = self
            .commands
            .iter()
            .map(|c| {
                let hint = c.argument_hint.as_deref().map(|h| format!(" {h}")).unwrap_or_default();
                format!("  /{}{hint} - {} ({})", c.name, c.description, c.source)
            })
            .chain(self.user_skills().map(|s| {
                let tag = if s.source == "bundled" { "bundled skill" } else { "skill" };
                format!("  /{} - {} ({tag})", s.name, s.description)
            }))
            .chain(self.mcp_prompts().iter().map(|p| format!("  /{p} (MCP prompt)")))
            .collect();
        if !custom.is_empty() {
            lines.push(String::new());
            lines.push("Custom commands, skills and MCP prompts:".into());
            lines.extend(custom);
        }
        lines.push(String::new());
        lines.push("A message starting with /name runs a command; anything after the name is its arguments.".into());
        lines.join("\n")
    }
}

/// How a message is read.
#[derive(Debug, PartialEq)]
pub enum Invocation<'a> {
    NotACommand,
    Builtin {
        spec: &'static CommandSpec,
        args: &'a str,
    },
    Custom {
        def: &'a CommandDef,
        args: &'a str,
    },
    /// One or more skills (`/a /b text`), each given the same arguments.
    Skills {
        chain: Vec<&'a SkillDef>,
        args: &'a str,
    },
    McpPrompt {
        name: &'a str,
        args: &'a str,
    },
    Unknown(&'a str),
}

/// The most skills one message may load (`/a /b /c ... text`).
pub const MAX_SKILL_CHAIN: usize = 6;

fn split_name(rest: &str) -> (&str, &str) {
    match rest.split_once(char::is_whitespace) {
        Some((n, a)) => (n, a.trim_start()),
        None => (rest.trim_end(), ""),
    }
}

/// Read `text` (a whole message). Commands are recognized only at the start.
pub fn parse<'a>(text: &'a str, cat: &'a Catalog) -> Invocation<'a> {
    let Some(rest) = text.trim_start().strip_prefix('/') else { return Invocation::NotACommand };
    let (name, args) = split_name(rest);
    let args = args.trim_end();
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return Invocation::NotACommand;
    }
    let skill = |n: &str| {
        let n = n.trim();
        cat.skills.iter().find(|s| s.user_invocable && (s.name == n || s.name.eq_ignore_ascii_case(n)))
    };
    // As in the reference CLI: a skill of yours replaces a built-in command of the
    // same name (not its aliases) and a command file of the same name.
    let own_skill = skill(name).filter(|s| s.source != "bundled");
    match lookup(name) {
        Some(spec) if own_skill.is_none() || spec.name != name => return Invocation::Builtin { spec, args },
        _ => {}
    }
    if own_skill.is_none() {
        // Yours before a bundled skill, in any case: `/REVIEW` is your `review.md`, as `/review` is.
        let same_letters = |c: &&CommandDef| c.name.to_lowercase() == name.to_lowercase();
        if let Some(def) =
            cat.commands.iter().find(|c| c.name == name).or_else(|| cat.commands.iter().find(same_letters))
        {
            return Invocation::Custom { def, args };
        }
    }
    if let Some(first) = skill(name) {
        let mut chain = vec![first];
        let mut rest_args = args;
        while chain.len() < MAX_SKILL_CHAIN {
            let Some(next) = rest_args.strip_prefix('/') else { break };
            let (n, a) = split_name(next);
            match skill(n) {
                Some(s) => {
                    chain.push(s);
                    rest_args = a;
                }
                None => break,
            }
        }
        return Invocation::Skills { chain, args: rest_args };
    }
    if cat.mcp_prompts().iter().any(|p| p == name) {
        return Invocation::McpPrompt { name, args };
    }
    // `/greet` for a plugin's `greeter:greet`, when it is the only one of that name: a plugin's
    // command or skill without its plugin's name, as people type it. Two plugins with a
    // `greet` stay unknown: the full name says which.
    if !name.contains(':') {
        let suffix = format!(":{}", name.to_ascii_lowercase());
        let commands: Vec<_> = cat.commands.iter().filter(|c| c.name.to_ascii_lowercase().ends_with(&suffix)).collect();
        let skills: Vec<_> =
            cat.skills.iter().filter(|s| s.user_invocable && s.name.to_ascii_lowercase().ends_with(&suffix)).collect();
        match (commands.as_slice(), skills.as_slice()) {
            ([def], []) => return Invocation::Custom { def, args },
            ([], [s]) => return Invocation::Skills { chain: vec![*s], args },
            _ => {}
        }
    }
    // "/tmp is full" and "/package.json is stale": a path or a file name, not a command.
    if name.contains('.') || Path::new(&format!("/{name}")).exists() {
        return Invocation::NotACommand;
    }
    Invocation::Unknown(name)
}

/// A resolved mid-prompt `/name` target.
#[derive(Debug, PartialEq)]
pub enum InlineTarget<'a> {
    Custom(&'a CommandDef),
    Skill(&'a SkillDef),
    McpPrompt,
}

/// One `/name` invocation found anywhere in a prompt.
#[derive(Debug, PartialEq)]
pub struct InlineInvocation<'a> {
    pub name: String,
    pub range: std::ops::Range<usize>,
    pub target: InlineTarget<'a>,
    /// Text after this `/name` up to the next matched `/name` (or end of prompt), trimmed.
    pub after: &'a str,
}

/// Scan `text` for candidate `/token` occurrences at start-of-text or after whitespace,
/// skipping fenced code blocks (`` ``` `` / `~~~`) and inline `` `...` `` spans.
/// Returns `(byte_range_of_slash_and_token, token_after_slash)` pairs in order.
pub fn inline_tokens(text: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut line_start = 0;

    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start();

        if let Some((ch, run)) = fence {
            let close_run = trimmed.chars().take_while(|c| *c == ch).count();
            if close_run >= run && trimmed[close_run * ch.len_utf8()..].trim().is_empty() {
                fence = None;
            }
            line_start += raw_line.len();
            continue;
        }

        for marker_ch in ['`', '~'] {
            let run = trimmed.chars().take_while(|c| *c == marker_ch).count();
            if run >= 3 {
                fence = Some((marker_ch, run));
                break;
            }
        }
        if fence.is_some() {
            line_start += raw_line.len();
            continue;
        }

        let bytes = line.as_bytes();
        let mut i = 0;
        let mut in_code = false;
        while i < bytes.len() {
            let ch = line[i..].chars().next().unwrap();
            let ch_len = ch.len_utf8();
            if ch == '`' {
                in_code = !in_code;
                i += ch_len;
                continue;
            }
            if !in_code && ch == '/' {
                let prev_is_ws = i == 0 || line[..i].chars().next_back().is_some_and(char::is_whitespace);
                if prev_is_ws {
                    let tok_start = i + 1;
                    let mut tok_end = tok_start;
                    while tok_end < bytes.len() {
                        let c = line[tok_end..].chars().next().unwrap();
                        if c.is_whitespace() {
                            break;
                        }
                        tok_end += c.len_utf8();
                    }
                    if tok_end > tok_start {
                        let token = &line[tok_start..tok_end];
                        if !token.contains('/') && !token.contains('\\') {
                            out.push((line_start + i..line_start + tok_end, token));
                        }
                    }
                    i = tok_end;
                    continue;
                }
            }
            i += ch_len;
        }

        line_start += raw_line.len();
    }

    out
}

const TRAILING_PUNCT: &[char] = &['.', ',', ':', ';', ')', ']', '!', '?', '"', '\''];

fn resolve_inline<'a>(name: &str, cat: &'a Catalog) -> Option<InlineTarget<'a>> {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return None;
    }
    let skill =
        |n: &str| cat.skills.iter().find(|s| s.user_invocable && (s.name == n || s.name.eq_ignore_ascii_case(n)));
    let own_skill = skill(name).filter(|s| s.source != "bundled");
    match lookup(name) {
        Some(spec) if own_skill.is_none() || spec.name != name => return None,
        _ => {}
    }
    if own_skill.is_none() {
        if let Some(def) = cat.commands.iter().find(|c| c.name == name) {
            return Some(InlineTarget::Custom(def));
        }
    }
    if let Some(s) = skill(name) {
        return Some(InlineTarget::Skill(s));
    }
    if cat.mcp_prompts().iter().any(|p| p == name) {
        return Some(InlineTarget::McpPrompt);
    }
    None
}

/// Find all mid-prompt `/skill`, `/custom-command`, and `/mcp__*` invocations in `text`.
/// Built-in commands, unknown `/words`, file paths, code blocks, and anything in `skip` are ignored.
/// Returns `(invocations, stripped_prompt)`.
pub fn inline_invocations<'a>(text: &'a str, cat: &'a Catalog, skip: &[&str]) -> (Vec<InlineInvocation<'a>>, String) {
    let candidates = inline_tokens(text);
    let mut matched: Vec<(std::ops::Range<usize>, String, InlineTarget<'a>)> = Vec::new();
    let mut seen: Vec<String> = skip.iter().map(|s| s.to_ascii_lowercase()).collect();

    for (range, raw) in candidates {
        let (trimmed_range, name, target) = if let Some(t) = resolve_inline(raw, cat) {
            (range, raw, t)
        } else {
            let trimmed = raw.trim_end_matches(TRAILING_PUNCT);
            if trimmed.is_empty() || trimmed.len() == raw.len() {
                continue;
            }
            let Some(t) = resolve_inline(trimmed, cat) else {
                continue;
            };
            let new_end = range.start + 1 + trimmed.len();
            (range.start..new_end, trimmed, t)
        };

        let canonical = match &target {
            InlineTarget::Custom(def) => def.name.as_str(),
            InlineTarget::Skill(s) => s.name.as_str(),
            InlineTarget::McpPrompt => name,
        };
        let key = canonical.to_ascii_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        matched.push((trimmed_range, canonical.to_string(), target));
    }

    if matched.is_empty() {
        return (Vec::new(), text.trim().to_string());
    }

    let mut stripped = String::with_capacity(text.len());
    let mut cursor = 0;
    for (r, _, _) in &matched {
        stripped.push_str(&text[cursor..r.start]);
        cursor = r.end;
    }
    stripped.push_str(&text[cursor..]);
    let stripped = stripped.split_whitespace().collect::<Vec<_>>().join(" ");

    let mut out = Vec::with_capacity(matched.len());
    for i in 0..matched.len() {
        let end_of_after = matched.get(i + 1).map_or(text.len(), |(r, _, _)| r.start);
        let after = text[matched[i].0.end..end_of_after].trim();
        out.push(InlineInvocation {
            name: matched[i].1.clone(),
            range: matched[i].0.clone(),
            target: match &matched[i].2 {
                InlineTarget::Custom(d) => InlineTarget::Custom(d),
                InlineTarget::Skill(s) => InlineTarget::Skill(s),
                InlineTarget::McpPrompt => InlineTarget::McpPrompt,
            },
            after,
        });
    }

    (out, stripped)
}

/// The text of a prompt that may be a slash command (a plain text prompt starting with `/`).
pub fn command_text(content: &kodact_types::MessageContent) -> Option<String> {
    command_text_any(content).filter(|t| t.trim_start().starts_with('/'))
}

/// The text of a message that is a single piece of text.
pub fn command_text_any(content: &kodact_types::MessageContent) -> Option<String> {
    match content {
        kodact_types::MessageContent::Text(t) => Some(t.clone()),
        kodact_types::MessageContent::Blocks(b) if b.len() == 1 => b[0].as_text().map(str::to_string),
        _ => None,
    }
}

/// Letters to add, remove, change or swap to turn `a` into `b`.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_command_names_its_builtin() {
        assert_eq!(builtin_of("/clear"), Some(Builtin::Clear));
        assert_eq!(builtin_of("  /new work on the cart"), Some(Builtin::Clear), "an alias, with arguments");
        assert_eq!(builtin_of("/undo 2 both"), Some(Builtin::Rewind));
        assert_eq!(builtin_of("/continue"), Some(Builtin::Resume));
        assert_eq!(builtin_of("/no-such-command"), None);
        assert_eq!(builtin_of("clear the cache"), None, "not typed as a command");
        assert_eq!(builtin_of("/"), None);
    }

    fn catalog(dir: &Path) -> Catalog {
        let cmd = kodact_agents::commands::parse_command(
            "review-pr",
            "---\ndescription: Review a PR\nargument-hint: <number>\n---\nReview PR $ARGUMENTS",
            Path::new("x"),
            "project",
        );
        let skill = |n: &str| {
            kodact_agents::skills::parse_skill(
                dir,
                &format!("---\nname: {n}\ndescription: {n} things\n---\nUse {n}."),
                "user",
            )
            .unwrap()
        };
        Catalog { commands: vec![cmd], skills: vec![skill("pdf"), skill("xlsx"), skill("docx")], ..Default::default() }
    }

    #[test]
    fn registry_is_consistent() {
        let mut names: Vec<&str> = vec![];
        for c in BUILTINS {
            assert!(!c.description.is_empty() && c.description.len() < 80, "{}", c.name);
            for n in std::iter::once(&c.name).chain(c.aliases) {
                assert!(!names.contains(n), "duplicate command name /{n}");
                assert!(n.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-'), "/{n}");
                names.push(n);
            }
        }
        assert!(BUILTINS.windows(2).all(|w| w[0].name < w[1].name), "keep BUILTINS sorted");
        // Account and cloud commands are left out on purpose.
        for out in ["login", "logout", "upgrade", "teleport", "remote-control", "desktop", "mobile", "chrome"] {
            assert!(lookup(out).is_none(), "/{out} is out of scope");
        }
        assert_eq!(lookup("cost").unwrap().name, "usage");
        assert_eq!(lookup("quit").unwrap().id, Builtin::Exit);
    }

    #[test]
    fn parses_commands_skills_paths_and_unknowns() {
        let d = tempfile::tempdir().unwrap();
        let cat = catalog(d.path());
        assert_eq!(parse("hello /help", &cat), Invocation::NotACommand, "only at the start");
        assert_eq!(parse("/usr/bin/env python", &cat), Invocation::NotACommand);
        assert_eq!(parse("/tmp is full", &cat), Invocation::NotACommand, "an existing root path");
        assert_eq!(parse("/package.json has the wrong version", &cat), Invocation::NotACommand, "a file name");
        assert_eq!(parse("/.env is missing", &cat), Invocation::NotACommand);
        assert_eq!(parse("/compact.", &cat), Invocation::NotACommand, "not /compact");
        assert!(
            matches!(parse("  /compact keep the API", &cat), Invocation::Builtin { spec, args: "keep the API" } if spec.id == Builtin::Compact)
        );
        assert!(matches!(parse("/cost", &cat), Invocation::Builtin { spec, args: "" } if spec.id == Builtin::Usage));
        assert!(matches!(parse("/review-pr 12", &cat), Invocation::Custom { args: "12", .. }));
        match parse("/pdf /xlsx /docx report.pdf and data.xlsx", &cat) {
            Invocation::Skills { chain, args } => {
                assert_eq!(chain.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["pdf", "xlsx", "docx"]);
                assert_eq!(args, "report.pdf and data.xlsx");
            }
            other => panic!("{other:?}"),
        }
        match parse("/pdf /not-a-skill x", &cat) {
            Invocation::Skills { chain, args } => assert_eq!((chain.len(), args), (1, "/not-a-skill x")),
            other => panic!("{other:?}"),
        }
        assert_eq!(parse("/nope", &cat), Invocation::Unknown("nope"));
        assert_eq!(parse("/login", &cat), Invocation::Unknown("login"));
        assert!(matches!(parse("/PDF x", &cat), Invocation::Skills { .. }), "names match regardless of case");
    }

    #[test]
    fn a_plugin_command_answers_to_its_short_name_when_it_is_the_only_one() {
        let d = tempfile::tempdir().unwrap();
        let mut cat = catalog(d.path());
        let cmd = |n: &str| {
            kodact_agents::commands::parse_command(
                n,
                "---\ndescription: x\n---\nHi $ARGUMENTS",
                Path::new("x"),
                "greeter",
            )
        };
        cat.commands.push(cmd("greeter:greet"));
        assert!(
            matches!(parse("/greet bob", &cat), Invocation::Custom { def, args: "bob" } if def.name == "greeter:greet")
        );
        assert!(matches!(parse("/greeter:greet bob", &cat), Invocation::Custom { .. }), "the full name still works");
        // A second plugin with a `greet`: the short name says neither.
        cat.commands.push(cmd("hello:greet"));
        assert_eq!(parse("/greet bob", &cat), Invocation::Unknown("greet"));
        // An exact name wins over a plugin's.
        cat.commands.push(cmd("greet"));
        assert!(matches!(parse("/greet bob", &cat), Invocation::Custom { def, .. } if def.name == "greet"));
    }

    #[test]
    fn your_skill_replaces_a_built_in_or_a_command_of_its_name() {
        let d = tempfile::tempdir().unwrap();
        let mut cat = catalog(d.path());
        let mk = |n: &str, source: &str| {
            kodact_agents::skills::parse_skill(d.path(), &format!("---\nname: {n}\ndescription: x\n---\nx"), source)
                .unwrap()
        };
        cat.skills.extend([mk("release-notes", "project"), mk("usage", "project"), mk("review-pr", "user")]);
        assert!(matches!(parse("/release-notes 1.2", &cat), Invocation::Skills { args: "1.2", .. }));
        assert!(matches!(parse("/usage", &cat), Invocation::Skills { .. }));
        // Not an alias: /cost still runs the built-in.
        assert!(matches!(parse("/cost", &cat), Invocation::Builtin { spec, .. } if spec.id == Builtin::Usage));
        assert!(matches!(parse("/review-pr 3", &cat), Invocation::Skills { .. }), "a skill beats a command file");
        // KodAct's own bundled skills never shadow a built-in.
        cat.skills = vec![mk("compact", "bundled")];
        assert!(matches!(parse("/compact", &cat), Invocation::Builtin { .. }));
    }

    #[test]
    fn help_and_catalog_come_from_the_registry() {
        let d = tempfile::tempdir().unwrap();
        let cat = catalog(d.path());
        let help = cat.help(Surface::Repl);
        assert!(
            help.contains("  /usage - Show this session's cost, token use and activity (also /cost, /stats)"),
            "{help}"
        );
        assert!(
            help.contains("  /review-pr <number> - Review a PR (project)")
                && help.contains("  /pdf - pdf things (skill)")
        );
        let names = cat.names(Surface::Stream);
        assert!(names.contains(&"compact".to_string()) && names.contains(&"pdf".to_string()));
        let json = cat.catalog_json(Surface::Stream);
        assert!(json.iter().any(|c| c["name"] == "compact" && c["argumentHint"] == "[instructions]"));
    }

    #[test]
    fn inline_invocations_match_mid_prompt_and_ignore_noise() {
        let d = tempfile::tempdir().unwrap();
        let mut cat = catalog(d.path());
        // Mid-prompt skill, trailing punctuation, multiline, deduplication, and custom command.
        let (found, stripped) =
            inline_invocations("Please check this with /pdf, then /review-pr 42\nand finally /PDF.", &cat, &[]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "pdf");
        assert_eq!(found[0].after, ", then");
        assert!(matches!(found[0].target, InlineTarget::Skill(_)));
        assert_eq!(found[1].name, "review-pr");
        assert_eq!(found[1].after, "42\nand finally /PDF.");
        assert!(matches!(found[1].target, InlineTarget::Custom(_)));
        assert_eq!(stripped, "Please check this with , then 42 and finally /PDF.");

        // Built-ins, unknowns, paths, URLs, inline code, and fenced code blocks are ignored.
        let noise = "Use /clear or /help or /unknown, see /tmp/a, /usr/bin/env, a/b, https://x.com/pdf, `/pdf`.\n```sh\n/pdf\n```\n~~~\n/xlsx\n~~~";
        let (found, _) = inline_invocations(noise, &cat, &[]);
        assert!(found.is_empty(), "expected no matches, got {found:?}");

        // Skip list suppresses already-invoked start commands.
        let (found, _) = inline_invocations("summarize docs and also /xlsx", &cat, &["pdf"]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "xlsx");
        let (found, _) = inline_invocations("and /pdf", &cat, &["pdf"]);
        assert!(found.is_empty());

        // Own non-bundled skill overrides a built-in of the same name mid-prompt too.
        let own_usage = kodact_agents::skills::parse_skill(
            d.path(),
            "---\nname: usage\ndescription: custom usage\n---\nCustom usage.",
            "project",
        )
        .unwrap();
        cat.skills.push(own_usage);
        let (found, _) = inline_invocations("check /usage please", &cat, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "usage");
    }
}
