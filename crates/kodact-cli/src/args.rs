use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
    #[value(name = "stream-json")]
    StreamJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum InputFormat {
    Text,
    #[value(name = "stream-json")]
    StreamJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PermissionPrompts {
    Host,
    None,
}

/// KodAct - an agentic coding CLI. Starts an interactive session by default;
/// use -p/--print for non-interactive output.
#[derive(Debug, Parser)]
#[command(name = "kodact", version = concat!(env!("CARGO_PKG_VERSION"), " (KodAct)"), disable_version_flag = true)]
pub struct Cli {
    /// Your prompt
    // A prompt may start with a dash ("- fix the tests", a pasted list): it is text, not a flag.
    #[arg(allow_hyphen_values = true)]
    pub prompt: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,

    #[command(flatten)]
    pub opts: Opts,

    /// Output the version number
    #[arg(short = 'v', long = "version", action = clap::ArgAction::Version)]
    version: Option<bool>,
}

#[derive(Debug, Args, Clone)]
pub struct Opts {
    /// Print response and exit (useful for pipes)
    #[arg(short = 'p', long = "print")]
    pub print: bool,
    /// Output format (only with --print)
    #[arg(long = "output-format", value_enum, default_value = "text")]
    pub output_format: OutputFormat,
    /// Input format (only with --print)
    #[arg(long = "input-format", value_enum, default_value = "text")]
    pub input_format: InputFormat,
    /// Include partial message chunks as they arrive (stream-json only)
    #[arg(long = "include-partial-messages")]
    pub include_partial_messages: bool,
    /// Re-emit user messages from stdin on stdout (stream-json in and out)
    #[arg(long = "replay-user-messages")]
    pub replay_user_messages: bool,
    /// Include hook lifecycle events in the output stream
    #[arg(long = "include-hook-events")]
    pub include_hook_events: bool,
    /// After each turn, a `prompt_suggestion` line with a predicted next prompt (needs -p, stream-json and --verbose; one more short model call a turn)
    #[arg(long = "prompt-suggestions")]
    pub prompt_suggestions: bool,
    /// Include sub-agents' text and thinking in the output stream (tool calls and results always are)
    #[arg(long = "forward-subagent-text")]
    pub forward_subagent_text: bool,
    /// More diagnostics on stderr (never on stdout)
    #[arg(long)]
    pub verbose: bool,
    /// Only errors on stderr; no warnings or progress
    #[arg(short = 'q', long, conflicts_with = "verbose")]
    pub quiet: bool,
    /// Never ask for input: permission prompts are denied and interactive mode refuses to start
    #[arg(long = "no-input", env = "KODACT_NO_INPUT", value_parser = clap::builder::BoolishValueParser::new(), num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value = "false")]
    pub no_input: bool,
    /// Unattended run: no question or plan-approval tools, a prompt to finish without asking, a reminder to attempt before giving up, and retries of failed model calls (also the `autonomous` setting)
    #[arg(long = "autonomous", env = "KODACT_AUTONOMOUS", action = clap::ArgAction::SetTrue, value_parser = clap::builder::BoolishValueParser::new())]
    pub autonomous: bool,
    /// Interactive mode: use the line-based prompt instead of the terminal UI (also KODACT_TUI=0)
    #[arg(long = "no-tui")]
    pub no_tui: bool,
    /// When to use color on stderr: auto (default; honours NO_COLOR and FORCE_COLOR), always, never
    #[arg(long, value_enum, default_value = "auto")]
    pub color: crate::term::ColorChoice,
    /// Enable debug logging, optionally filtered (e.g. "api,hooks")
    #[arg(short = 'd', long = "debug", num_args = 0..=1, default_missing_value = "")]
    pub debug: Option<String>,
    /// Write debug logs to a file (implies --debug)
    #[arg(long = "debug-file")]
    pub debug_file: Option<PathBuf>,
    /// Write debug logs to stderr (the default for --debug without --debug-file)
    #[arg(long = "debug-to-stderr")]
    pub debug_to_stderr: bool,
    /// Wait for the host's `initialize` before the first turn. KodAct always reads
    /// `initialize` first on stream-json input, so this is accepted for hosts that send it.
    #[arg(long = "await-initialize", hide = true)]
    pub await_initialize: bool,

    /// Model for the session: an alias (opus, sonnet, haiku, fable) or a full name
    #[arg(long)]
    pub model: Option<String>,
    /// Fallback model(s), comma-separated, used when the primary is overloaded
    #[arg(long = "fallback-model")]
    pub fallback_model: Option<String>,
    /// Effort level (low, medium, high, xhigh, max)
    #[arg(long)]
    pub effort: Option<String>,
    /// Extended thinking: adaptive (the model's default) or disabled
    #[arg(long, value_enum)]
    pub thinking: Option<ThinkingArg>,
    /// Most tokens the model may spend thinking per request (0 turns thinking off)
    #[arg(long = "max-thinking-tokens")]
    pub max_thinking_tokens: Option<u32>,
    /// How thinking is shown to the host: summarized or omitted. KodAct passes
    /// thinking on as the endpoint returns it, so this is accepted and not applied.
    #[arg(long = "thinking-display", hide = true)]
    pub thinking_display: Option<String>,
    /// Beta headers to include in API requests
    #[arg(long, num_args = 1..)]
    pub betas: Vec<String>,

    /// Permission mode (manual, auto, plan, dontAsk, bypassPermissions)
    #[arg(long = "permission-mode")]
    pub permission_mode: Option<String>,
    /// Bypass all permission checks (sandboxes only)
    #[arg(long = "dangerously-skip-permissions")]
    pub dangerously_skip_permissions: bool,
    /// Make bypassing permissions available as an option
    #[arg(long = "allow-dangerously-skip-permissions")]
    pub allow_dangerously_skip_permissions: bool,
    /// Who answers permission prompts in print mode
    #[arg(long = "permission-prompts", value_enum, default_value = "host")]
    pub permission_prompts: PermissionPrompts,
    /// Permission prompt channel (`stdio` = the SDK host)
    #[arg(long = "permission-prompt-tool")]
    pub permission_prompt_tool: Option<String>,
    /// Tools to allow, comma or space separated (e.g. "Bash(git *) Edit")
    #[arg(long = "allowedTools", alias = "allowed-tools", num_args = 1..)]
    pub allowed_tools: Vec<String>,
    /// Tools to deny, comma or space separated
    #[arg(long = "disallowedTools", alias = "disallowed-tools", num_args = 1..)]
    pub disallowed_tools: Vec<String>,
    /// Built-in tools to offer ("" = none, "default" = all)
    #[arg(long, num_args = 0..)]
    pub tools: Option<Vec<String>>,
    /// Run shell commands in an OS sandbox: off, read-only, or workspace-write (writable working directories, no network)
    #[arg(long)]
    pub sandbox: Option<String>,
    /// Additional directories to allow tool access to
    #[arg(long = "add-dir", num_args = 1..)]
    pub add_dir: Vec<PathBuf>,
    /// Load plugins from these directories (commands, agents, skills, hooks, MCP servers)
    #[arg(long = "plugin-dir", num_args = 1.., value_name = "DIRS")]
    pub plugin_dir: Vec<PathBuf>,
    /// Load MCP servers from JSON files or strings (space separated)
    #[arg(long = "mcp-config", num_args = 1.., value_name = "CONFIGS")]
    pub mcp_config: Vec<String>,
    /// Use only the MCP servers from --mcp-config
    #[arg(long = "strict-mcp-config")]
    pub strict_mcp_config: bool,

    /// System prompt for the session
    // Text that may start with a dash: a skill file's `---` front matter, a list.
    #[arg(long = "system-prompt", allow_hyphen_values = true)]
    pub system_prompt: Option<String>,
    /// Read the system prompt from a file
    #[arg(long = "system-prompt-file")]
    pub system_prompt_file: Option<PathBuf>,
    /// Append to the default system prompt
    #[arg(long = "append-system-prompt", allow_hyphen_values = true)]
    pub append_system_prompt: Option<String>,
    /// Append the contents of a file to the system prompt
    #[arg(long = "append-system-prompt-file")]
    pub append_system_prompt_file: Option<PathBuf>,
    /// Move per-machine sections from the system prompt into the first user message
    #[arg(long = "exclude-dynamic-system-prompt-sections")]
    pub exclude_dynamic_system_prompt_sections: bool,

    /// Continue the most recent conversation in this directory
    #[arg(short = 'c', long = "continue")]
    pub continue_: bool,
    /// Resume a conversation by session ID
    #[arg(short = 'r', long = "resume", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,
    /// When resuming, create a new session ID
    #[arg(long = "fork-session")]
    pub fork_session: bool,
    /// Use a specific session ID (a UUID)
    #[arg(long = "session-id")]
    pub session_id: Option<String>,
    /// Run in a new git worktree (`.kodact/worktrees/<name>`, branch `kodact/<name>`)
    #[arg(short = 'w', long = "worktree", num_args = 0..=1, default_missing_value = "", value_name = "NAME")]
    pub worktree: Option<String>,
    /// Do not save the session to disk (print mode)
    #[arg(long = "no-session-persistence")]
    pub no_session_persistence: bool,
    /// Name the session: shown in the session list and the terminal title; `--resume <name>` finds it
    #[arg(short = 'n', long = "name")]
    pub name: Option<String>,

    /// Agent definitions as JSON, or a file holding them (e.g. '{"reviewer": {"description": "...", "prompt": "..."}}')
    #[arg(long)]
    pub agents: Option<String>,
    /// Run the session as this agent (its prompt and tools)
    #[arg(long)]
    pub agent: Option<String>,
    /// Auto-compact window size (auto, or 100k-1M tokens)
    #[arg(long)]
    pub autocompact: Option<String>,
    /// Maximum number of agentic turns (print mode)
    #[arg(long = "max-turns", allow_negative_numbers = true)]
    pub max_turns: Option<u32>,
    /// Maximum dollar amount to spend on API calls (print mode)
    #[arg(long = "max-budget-usd")]
    pub max_budget_usd: Option<f64>,
    /// Time limit for the run, e.g. 900, 15m or 1h (print mode): the model is told it and warned near the end
    #[arg(long = "max-time", value_parser = parse_duration)]
    pub max_time: Option<std::time::Duration>,
    /// JSON Schema for structured output
    #[arg(long = "json-schema")]
    pub json_schema: Option<String>,

    /// Settings file path or JSON string
    #[arg(long)]
    pub settings: Option<String>,
    /// Setting sources to load (user, project, local)
    #[arg(long = "setting-sources")]
    pub setting_sources: Option<String>,
    /// Trust this folder for this run: use all of its own settings, hooks and allow rules (`kodact trust` remembers it)
    #[arg(long)]
    pub trust: bool,
    /// Minimal mode: no hooks or memory files
    #[arg(long)]
    pub bare: bool,
    /// For evaluation harnesses: no tools that run commands or code (Bash, BashOutput, KillShell) and no WebFetch unless --tools names them; file tools only inside the working directories; only managed settings and --settings; no bypassPermissions
    #[arg(long)]
    pub restricted: bool,
    /// No skills and no custom slash commands this session (built-in commands stay)
    #[arg(long = "disable-slash-commands")]
    pub disable_slash_commands: bool,
    /// Attach an image file to the prompt (repeatable, up to 4 images, max 5 MB each)
    #[arg(long = "image", value_name = "PATH")]
    pub images: Vec<PathBuf>,
    /// Start with all customizations disabled
    #[arg(long = "safe-mode")]
    pub safe_mode: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Interactive local setup wizard (provider, API key, and default model)
    Setup {
        /// Add another endpoint, called NAME, beside the one you have: its models then work in
        /// any session (`/model`, sub-agents), and your default endpoint and model stay
        #[arg(long, value_name = "NAME")]
        add: Option<String>,
    },
    /// Check the health of the installation
    Doctor {
        /// Also contact the endpoint (its model list) and run the key helper, to check the URL and key
        #[arg(long)]
        probe: bool,
        /// Print the result as JSON (`{version, ok, checks: [{name, status, detail}]}`), for an IDE
        #[arg(long)]
        json: bool,
    },
    /// Inspect settings: merged values (secrets redacted), where they came from, and file locations
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
    /// Trust a folder's own settings, hooks, allow rules and skills, after showing what they do
    Trust {
        /// The folder (default: this one); its repository's root is what is trusted
        path: Option<PathBuf>,
        /// Stop trusting it
        #[arg(long, conflicts_with = "list")]
        remove: bool,
        /// List the trusted folders
        #[arg(long)]
        list: bool,
    },
    /// Print a shell completion script (bash, zsh, fish, elvish, powershell)
    Completion {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Configure and manage MCP servers
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
    /// Install skills from a git repository or a folder, and update or remove them
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// List the sub-agents a session here can use: built-in, yours, the project's and plugins'
    Agents {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
    /// Install plugins (or a marketplace's plugins) from a git repository or a folder
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Browse saved sessions with no session running: list, show, rename, fork, subagent
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// Apply one permission-rule edit read as JSON from stdin (used by IDE extensions)
    #[command(hide = true)]
    EditPermissionRules {
        /// Read the edit as JSON and answer with one JSON line (the only form)
        #[arg(long)]
        json: bool,
    },
    /// Carry connections to a localhost port over stdin/stdout (for a host
    /// app that reaches this machine only through a process channel)
    #[command(hide = true)]
    Relay {
        /// The port to listen on, on 127.0.0.1
        #[arg(long)]
        port: u16,
    },
}

#[derive(Debug, Subcommand)]
pub enum McpAction {
    /// Run KodAct's built-in tools as an MCP server on stdio
    Serve,
    /// Add a server: `kodact mcp add name -- command args...` or `kodact mcp add -t http name https://...`
    Add {
        /// Where to save it: local (this project, private), project (.mcp.json, shared), or user
        #[arg(short, long, default_value = "local")]
        scope: String,
        /// stdio (default for commands), http (default for URLs) or sse
        #[arg(short, long)]
        transport: Option<String>,
        /// Environment for a stdio server, KEY=value (repeatable)
        #[arg(short, long = "env")]
        env: Vec<String>,
        /// Header for an HTTP server, "Name: value" (repeatable)
        #[arg(short = 'H', long = "header")]
        header: Vec<String>,
        name: String,
        /// The command (stdio) or URL (http, sse)
        command_or_url: String,
        /// Arguments for the command
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Add a server from its JSON config
    AddJson {
        #[arg(short, long, default_value = "local")]
        scope: String,
        name: String,
        json: String,
    },
    /// Remove a server (from the given scope, or from wherever it is)
    Remove {
        #[arg(short, long)]
        scope: Option<String>,
        name: String,
    },
    /// List servers and check that each one starts
    List,
    /// Show one server's configuration (secrets redacted) and status
    Get { name: String },
    /// Search the MCP registry: `kodact mcp search github`
    Search {
        /// Words to look for in server names
        #[arg(required = true)]
        query: Vec<String>,
    },
    /// Add a server from the MCP registry by its name (`kodact mcp search` lists them)
    Install {
        /// The registry name, such as io.github.github/github-mcp-server
        server: String,
        /// The name to save it under (default: the last part of the registry name)
        #[arg(long = "as")]
        name: Option<String>,
        /// Where to save it: local (this project, private), project (.mcp.json, shared), or user
        #[arg(short, long, default_value = "local")]
        scope: String,
        /// A value for one of its environment variables, KEY=value (repeatable). Without it, a
        /// required variable is read from your environment when the server starts
        #[arg(short, long = "env")]
        env: Vec<String>,
        /// A value for one of its headers, "Name: value" (repeatable)
        #[arg(short = 'H', long = "header")]
        header: Vec<String>,
        /// Run its package locally even when it also has a hosted endpoint
        #[arg(long)]
        package: bool,
        /// Save without asking (needed without a terminal)
        #[arg(short, long)]
        yes: bool,
    },
    /// Sign in to a remote (http) server that uses OAuth: opens the browser, then saves the tokens
    Login {
        name: String,
        /// A client id the server's owner gave you (default: KodAct registers itself)
        #[arg(long)]
        client_id: Option<String>,
        /// The localhost port for the sign-in callback (default: any free port)
        #[arg(long, default_value_t = 0)]
        callback_port: u16,
        /// Print the sign-in URL instead of opening a browser
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget the tokens `kodact mcp login` saved for a server
    Logout { name: String },
    /// Trust servers from this project's .mcp.json (saved in local settings)
    Approve {
        /// The server to trust
        name: Option<String>,
        /// Trust every server in this project's .mcp.json
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillAction {
    /// Install skills: `kodact skill add owner/repo[/path][@ref]`, a git URL, a GitHub link to a
    /// folder, or a local folder. Shows what each skill holds and asks first
    Add {
        source: String,
        /// The skill to install when the source has several (repeatable)
        #[arg(long)]
        skill: Vec<String>,
        /// Install every skill the source has
        #[arg(long)]
        all: bool,
        /// user (every project) or project (.kodact/skills, this project)
        #[arg(short, long, default_value = "user")]
        scope: String,
        /// Install without asking (needed without a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Replace a skill of the same name
        #[arg(long)]
        force: bool,
    },
    /// List installed skills and where each came from
    List,
    /// Fetch newer versions of installed skills; shows what changed and asks first
    Update {
        name: Option<String>,
        #[arg(short, long)]
        scope: Option<String>,
        #[arg(short, long)]
        yes: bool,
        /// Update even where you changed the installed files: your changes are lost
        #[arg(long)]
        force: bool,
    },
    /// Remove a skill installed with `kodact skill add`
    Remove {
        name: String,
        #[arg(short, long)]
        scope: Option<String>,
        /// Remove it even if it was not installed with `kodact skill add`
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum PluginAction {
    /// Install plugins: a repository with a marketplace.json (pick with --plugin) or a plugin
    /// folder. Shows its commands, skills, hooks and MCP servers and asks first
    Add {
        source: String,
        /// The plugin to install from a marketplace (repeatable)
        #[arg(long)]
        plugin: Vec<String>,
        /// Install every plugin the marketplace lists
        #[arg(long)]
        all: bool,
        /// user (every project) or project (.kodact/plugins, this project)
        #[arg(short, long, default_value = "user")]
        scope: String,
        /// Install without asking (needed without a terminal)
        #[arg(short, long)]
        yes: bool,
        /// Replace a plugin of the same name
        #[arg(long)]
        force: bool,
    },
    /// List installed plugins and where each came from
    List,
    /// Fetch newer versions of installed plugins; shows what changed and asks first
    Update {
        name: Option<String>,
        #[arg(short, long)]
        scope: Option<String>,
        #[arg(short, long)]
        yes: bool,
        /// Update even where you changed the installed files: your changes are lost
        #[arg(long)]
        force: bool,
    },
    /// Remove a plugin installed with `kodact plugin add`
    Remove {
        name: String,
        #[arg(short, long)]
        scope: Option<String>,
        /// Remove it even if it was not installed with `kodact plugin add`
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionsAction {
    /// The sessions saved for a folder, newest first
    List {
        /// The folder (default: the current one)
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// One JSON array
        #[arg(long)]
        json: bool,
    },
    /// A session's conversation, as saved
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Give a session a title
    Rename {
        id: String,
        title: String,
        #[arg(long)]
        json: bool,
    },
    /// Copy a session into a new one, whole or up to a message
    Fork {
        id: String,
        /// The last message to copy (its transcript uuid)
        #[arg(long)]
        at: Option<String>,
        /// The new session's title
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// A sub-agent's own conversation in a session
    Subagent {
        id: String,
        agent_id: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print the merged settings as JSON (secrets redacted)
    List {
        /// Also show which file each top-level key came from
        #[arg(long)]
        origin: bool,
    },
    /// Print one setting: a dotted key (permissions.defaultMode) or a JSON pointer (/permissions/defaultMode)
    Get { key: String },
    /// Set a setting in user, project, or local scope
    Set {
        /// Dotted key (permissions.defaultMode) or JSON pointer (/permissions/defaultMode)
        key: String,
        /// Value (JSON literal such as true, 42, ["Read"], or a plain string)
        value: String,
        /// Which settings file to write: user, project, or local
        #[arg(long, value_enum, default_value_t = ConfigScope::User)]
        scope: ConfigScope,
    },
    /// Add values to a list setting (permissions.allow, say), skipping ones already there
    Add {
        /// Dotted key or JSON pointer of the list
        key: String,
        /// Values to add
        #[arg(required = true)]
        values: Vec<String>,
        /// Which settings file to write: user, project, or local
        #[arg(long, value_enum, default_value_t = ConfigScope::User)]
        scope: ConfigScope,
    },
    /// Remove values from a list setting
    Remove {
        /// Dotted key or JSON pointer of the list
        key: String,
        /// Values to remove
        #[arg(required = true)]
        values: Vec<String>,
        /// Which settings file to write: user, project, or local
        #[arg(long, value_enum, default_value_t = ConfigScope::User)]
        scope: ConfigScope,
    },
    /// Print the configuration, state and cache directories and the settings files read
    Paths,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum ConfigScope {
    User,
    Project,
    Local,
}

/// `--max-time`: whole seconds, or a number with `s`, `m` or `h`.
pub fn parse_duration(raw: &str) -> Result<std::time::Duration, String> {
    let raw = raw.trim();
    let (num, unit) = match raw.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => (&raw[..i], c.to_ascii_lowercase()),
        _ => (raw, 's'),
    };
    let n: u64 = num.trim().parse().map_err(|_| format!("expected a duration like 900, 15m or 1h, not {raw:?}"))?;
    let secs = match unit {
        's' => n,
        'm' => n * 60,
        'h' => n * 3600,
        _ => return Err(format!("unknown unit in {raw:?}: use s, m or h")),
    };
    if secs == 0 {
        return Err("the time limit must be more than 0".into());
    }
    Ok(std::time::Duration::from_secs(secs))
}

impl Cli {
    /// A value taken as text although it may start with a dash (the prompt, a system prompt) that
    /// is one dash word with no space in it, as a flag is: a mistyped flag (`--modle`), not text.
    /// Text that starts with a dash has a space in it: "- fix the tests", a skill file's `---`
    /// front matter.
    /// The first `--name` before any subcommand that is none of kodact's flags, with the flag it
    /// was most likely meant to be. A mistyped flag is otherwise taken as the prompt (a prompt
    /// may start with a dash), so clap reports the word after it instead: `--permision-mode
    /// plan` read as "unrecognized subcommand 'plan', did you mean 'plugin'?".
    pub fn unknown_long_flag(argv: &[String]) -> Option<(String, Option<String>)> {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let subcommands: Vec<String> = cmd
            .get_subcommands()
            .flat_map(|c| std::iter::once(c.get_name().to_string()).chain(c.get_all_aliases().map(str::to_string)))
            .chain(["help".to_string()])
            .collect();
        let longs: Vec<(String, bool)> = cmd
            .get_arguments()
            .flat_map(|a| {
                let takes = a.get_action().takes_values();
                a.get_long_and_visible_aliases().unwrap_or_default().into_iter().map(move |l| (l.to_string(), takes))
            })
            .chain(cmd.get_arguments().flat_map(|a| {
                let takes = a.get_action().takes_values();
                a.get_aliases().unwrap_or_default().into_iter().map(move |l| (l.to_string(), takes))
            }))
            .chain([("help".to_string(), false)])
            .collect();
        let shorts: Vec<(char, bool)> =
            cmd.get_arguments().filter_map(|a| Some((a.get_short()?, a.get_action().takes_values()))).collect();
        let mut words = argv.iter().skip(1);
        while let Some(w) = words.next() {
            if w == "--" || subcommands.contains(w) {
                return None;
            }
            if let Some(name) = w.strip_prefix("--") {
                if name.contains(char::is_whitespace) {
                    continue;
                }
                let (name, inline) = match name.split_once('=') {
                    Some((n, _)) => (n, true),
                    None => (name, false),
                };
                match longs.iter().find(|(l, _)| l == name) {
                    Some((_, takes)) => {
                        if *takes && !inline {
                            words.next();
                        }
                    }
                    None => {
                        let near = longs
                            .iter()
                            .map(|(l, _)| (kodact_core::commands::edit_distance(name, l), l))
                            .filter(|(d, l)| *d <= if l.len() < 8 { 1 } else { 2 })
                            .min_by_key(|(d, _)| *d)
                            .map(|(_, l)| format!("--{l}"));
                        return Some((format!("--{name}"), near));
                    }
                }
            } else if let Some(rest) = w.strip_prefix('-') {
                // `-p`, `-n name`: a short flag that takes a value has it next, unless joined (`-nname`).
                let mut chars = rest.chars();
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    if shorts.iter().any(|(s, takes)| *s == c && *takes) {
                        words.next();
                    }
                }
            }
        }
        None
    }

    pub fn mistyped_flag(&self) -> Option<&str> {
        [self.prompt.as_deref(), self.opts.system_prompt.as_deref(), self.opts.append_system_prompt.as_deref()]
            .into_iter()
            .flatten()
            .find(|v| v.len() > 1 && v.starts_with('-') && !v.contains(char::is_whitespace))
    }
}

/// `--thinking`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ThinkingArg {
    Adaptive,
    Disabled,
    /// What the SDK writes for a fixed budget; the budget comes with --max-thinking-tokens.
    Enabled,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(argv: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("kodact").chain(argv.iter().copied())).unwrap()
    }

    #[test]
    fn text_that_starts_with_a_dash_is_text() {
        // A task as Terminal-Bench gives it, flags after it (Harbor's and kodact-eval's command).
        let cli = parse(&["-p", "- You are given a PyTorch state dictionary", "--output-format", "stream-json"]);
        assert_eq!(cli.prompt.as_deref(), Some("- You are given a PyTorch state dictionary"));
        assert!(cli.opts.print && cli.opts.output_format == OutputFormat::StreamJson);
        // A skill file as a system prompt: its front matter starts with `---`.
        let skill = "---\nname: i-have-adhd\n---\nLead with the next action.";
        let cli = parse(&["--append-system-prompt", skill, "-p", "hi"]);
        assert_eq!((cli.opts.append_system_prompt.as_deref(), cli.prompt.as_deref()), (Some(skill), Some("hi")));
        assert_eq!(
            parse(&["--system-prompt", "- be brief", "-p", "hi"]).opts.system_prompt.as_deref(),
            Some("- be brief")
        );
        assert!(parse(&["-p", "- x"]).mistyped_flag().is_none());
    }

    #[test]
    fn flags_and_mistyped_flags_stay_flags() {
        let cli = parse(&["-p", "--model", "x", "hello"]);
        assert_eq!((cli.opts.model.as_deref(), cli.prompt.as_deref()), (Some("x"), Some("hello")));
        assert!(parse(&["--model", "m", "-p"]).prompt.is_none());
        assert!(parse(&["mcp", "list"]).command.is_some());
        // One dash word, no space: a flag clap doesn't know, reported as one (main.rs), not a prompt.
        assert_eq!(parse(&["--bogus"]).mistyped_flag(), Some("--bogus"));
        assert_eq!(parse(&["--append-system-prompt", "--verbose"]).mistyped_flag(), Some("--verbose"));
    }
}
