//! `kodact`: argument parsing and dispatch. Handlers stay thin; the work
//! happens in kodact-core (session assembly) and kodact-engine (the loop).
//! Results go to stdout, diagnostics to stderr; exit statuses are in exit.rs.

/// `println!` that ends quietly when stdout's reader is gone (see `output::stdout_line`).
macro_rules! outln {
    () => {
        $crate::output::stdout_line(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::output::stdout_line(format_args!($($arg)*))
    };
}

mod args;
mod exit;
mod host;
mod install;
mod mcp_cmd;
mod output;
mod relay;
mod repl;
mod sessions_cmd;
mod stdin_writer;
mod term;
mod trust_cmd;
mod tui;

use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::{CommandFactory, Parser};
use kodact_core::{build_session, LaunchOptions, Resume};
use kodact_engine::{DenyPrompter, EventSink, PermissionPrompter};
use kodact_types::sdk::{SdkMessage, SystemMessage};
use kodact_types::MessageContent;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use args::{Cli, Command, ConfigAction, ConfigScope, InputFormat, Opts, OutputFormat, PermissionPrompts};
use exit::Fail;
use host::{ControlContext, HostPrompter, Input};
use output::{result_message, Out, QuietSink, StreamSink};

fn read_file(p: &PathBuf, what: &str) -> Result<String, Fail> {
    std::fs::read_to_string(p).map_err(|e| Fail::usage(format!("cannot read {what} {}: {e}", p.display())))
}

/// Validate flags and turn them into launch options (no I/O beyond reading named files).
fn launch_options(o: &Opts) -> Result<LaunchOptions, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::config(format!("cannot read the current directory: {e}")))?;
    let system_prompt = match (&o.system_prompt, &o.system_prompt_file) {
        (Some(_), Some(_)) => return Err(Fail::usage("use either --system-prompt or --system-prompt-file, not both")),
        (Some(s), None) => Some(s.clone()),
        (None, Some(f)) => Some(read_file(f, "system prompt file")?),
        (None, None) => None,
    };
    let append = match (&o.append_system_prompt, &o.append_system_prompt_file) {
        (Some(a), Some(f)) => Some(format!("{a}\n\n{}", read_file(f, "append system prompt file")?)),
        (Some(a), None) => Some(a.clone()),
        (None, Some(f)) => Some(read_file(f, "append system prompt file")?),
        (None, None) => None,
    };
    let json_schema = match &o.json_schema {
        Some(s) => {
            let v = serde_json::from_str::<Value>(s)
                .map_err(|e| Fail::usage(format!("--json-schema is not valid JSON: {e}")))?;
            // Before any request: no reply can match a type that doesn't exist.
            schema_slip(&v, "").map_or(Ok(()), |e| Err(Fail::usage(format!("--json-schema: {e}"))))?;
            Some(v)
        }
        None => None,
    };
    let resume = match (&o.resume, o.continue_) {
        (Some(id), _) if !id.is_empty() => Resume::Id(id.clone()),
        (Some(_), _) | (None, true) => Resume::Latest,
        (None, false) => Resume::New,
    };
    if o.fork_session && resume == Resume::New {
        return Err(Fail::usage("--fork-session needs --resume or --continue"));
    }
    let setting_sources = match &o.setting_sources {
        Some(s) => Some(kodact_config::parse_sources(s).map_err(Fail::usage)?),
        None => None,
    };
    if let Some(m) = &o.permission_mode {
        if kodact_permissions::PermissionMode::parse(m).is_none() {
            return Err(Fail::usage(format!(
                "invalid --permission-mode {m:?}: expected one of manual, auto, plan, dontAsk, bypassPermissions"
            )));
        }
    }
    if o.restricted && (o.dangerously_skip_permissions || o.permission_mode.as_deref() == Some("bypassPermissions")) {
        return Err(Fail::usage("--restricted refuses bypassPermissions"));
    }
    if let Some(e) = &o.effort {
        if !["low", "medium", "high", "xhigh", "max"].contains(&e.as_str()) {
            return Err(Fail::usage(format!("invalid --effort {e:?}: expected low, medium, high, xhigh or max")));
        }
    }
    // Settings asked for by name are needed: a run without them is not the run asked for.
    if let Some(flag) = o.settings.as_deref().map(str::trim) {
        if flag.starts_with('{') {
            if let Err(e) = serde_json::from_str::<serde_json::Value>(flag) {
                return Err(Fail::usage(format!("--settings is not valid JSON: {e}")));
            }
        } else {
            let path = std::path::Path::new(flag);
            let text = std::fs::read_to_string(path).map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Fail::usage(format!("--settings {flag}: no such file")),
                _ => Fail::usage(format!("--settings {flag}: {e}")),
            })?;
            if let Err(e) = serde_json::from_str::<serde_json::Value>(&text) {
                return Err(Fail::usage(format!("--settings {flag} is not valid JSON: {e}")));
            }
        }
    }
    if let Some(b) = o.max_budget_usd {
        if !(b > 0.0 && b.is_finite()) {
            return Err(Fail::usage("--max-budget-usd must be a positive number"));
        }
    }
    if o.max_turns == Some(0) {
        return Err(Fail::usage("--max-turns must be at least 1"));
    }
    if let Some(id) = &o.session_id {
        kodact_session::validate_session_id(id)
            .map_err(|_| Fail::usage(format!("--session-id {id:?} is not a UUID")))?;
    }
    for d in &o.add_dir {
        if !d.is_dir() {
            return Err(Fail::usage(format!("--add-dir {}: not a directory", d.display())));
        }
    }
    Ok(LaunchOptions {
        cwd,
        model: o.model.clone(),
        fallback_models: o.fallback_model.iter().cloned().collect(),
        effort: o.effort.clone(),
        max_thinking_tokens: match (o.thinking, o.max_thinking_tokens) {
            (Some(crate::args::ThinkingArg::Disabled), _) => Some(0),
            (_, Some(n)) => Some(n),
            _ => None,
        },
        permission_mode: o.permission_mode.clone(),
        dangerously_skip_permissions: o.dangerously_skip_permissions,
        allow_dangerously_skip_permissions: o.allow_dangerously_skip_permissions,
        allowed_tools: o.allowed_tools.clone(),
        disallowed_tools: o.disallowed_tools.clone(),
        tools: o.tools.clone(),
        add_dirs: o.add_dir.clone(),
        system_prompt,
        append_system_prompt: append,
        exclude_dynamic_system_prompt_sections: o.exclude_dynamic_system_prompt_sections,
        settings: o.settings.clone(),
        setting_sources,
        max_turns: o.max_turns,
        max_budget_usd: o.max_budget_usd,
        max_time: o.max_time,
        autonomous: o.autonomous,
        one_shot: o.print && o.input_format != InputFormat::StreamJson,
        json_schema,
        resume,
        fork_session: o.fork_session,
        session_id: o.session_id.clone(),
        no_session_persistence: o.no_session_persistence,
        bare: o.bare || o.safe_mode,
        disable_slash_commands: o.disable_slash_commands,
        restricted: o.restricted,
        name: o.name.clone(),
        tui_defaults: false,
        betas: o.betas.clone(),
        autocompact: o.autocompact.clone(),
        agents_json: o.agents.clone(),
        agent: o.agent.clone(),
        sandbox: o.sandbox.clone(),
        worktree: o.worktree.clone(),
        plugin_dirs: o.plugin_dir.clone(),
        mcp_configs: o.mcp_config.clone(),
        strict_mcp_config: o.strict_mcp_config,
        mcp: None,
        shells: None,
        provider: None,
        no_model_needed: false,
        store_root: None,
    })
}

fn init_tracing(o: &Opts) {
    if o.debug.is_some() || o.debug_file.is_some() || o.debug_to_stderr || std::env::var_os("KODACT_LOG").is_some() {
        let filter = std::env::var("KODACT_LOG").unwrap_or_else(|_| "debug".into());
        let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
        match &o.debug_file {
            Some(path) => {
                if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                    builder.with_writer(Mutex::new(f)).init();
                    kodact_core::debug::set_startup(path.display().to_string());
                }
            }
            None => {
                builder.with_writer(std::io::stderr).init();
                kodact_core::debug::set_startup("stderr");
            }
        }
        return;
    }
    // Off until `/debug` turns it on, then to a file.
    use tracing_subscriber::prelude::*;
    let file: Arc<Mutex<Option<std::fs::File>>> = Arc::new(Mutex::new(None));
    let (filter, reload) = tracing_subscriber::reload::Layer::new(tracing_subscriber::EnvFilter::new("off"));
    let sink = file.clone();
    let layer = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || SwitchWriter(sink.clone()));
    if tracing_subscriber::registry().with(filter).with(layer).try_init().is_err() {
        return;
    }
    kodact_core::debug::set_enabler(move |path| {
        if let Some(dir) = path.parent() {
            if dir.starts_with(kodact_config::state_dir()) {
                let _ = kodact_config::private_state_dir();
            }
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let f = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
        *file.lock().unwrap() = Some(f);
        reload
            .reload(tracing_subscriber::EnvFilter::new("debug,hyper=info,h2=info,rustls=info,reqwest=info"))
            .map_err(|e| e.to_string())
    });
}

/// The `/debug` log: discards everything until a file is set.
struct SwitchWriter(Arc<Mutex<Option<std::fs::File>>>);

impl std::io::Write for SwitchWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.lock().unwrap().as_mut() {
            Some(f) => f.write(buf),
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock().unwrap().as_mut() {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }
}

/// How long `-p "prompt"` waits for stdin to say something when it can't tell who writes to it
/// (field test M7).
const STDIN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// The wait for a pipe the programs that started kodact hold open: what they write comes at once
/// (`subprocess.run(input=...)`), and most never write (a CI runner, an IDE, `ssh`).
const INHERITED_STDIN_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// The prompt for print mode: the argument and/or piped stdin. With no argument, stdin is the
/// prompt and is read to its end. With one, piped input is added when it comes, by who writes it
/// ([`stdin_writer`]): a command piped in from a shell is waited for to its end, however slow (`make
/// 2>&1 | kodact -p "why did it fail"`); a pipe the parent holds open and silent (CI, `ssh`, a
/// script's subprocess) is read for a moment and not waited on; one that can't be told holds the
/// run for [`STDIN_WAIT`], said on stderr.
fn print_prompt(arg: Option<String>) -> String {
    let mut piped = String::new();
    if !term::get().stdin_tty {
        if arg.is_none() {
            std::io::stdin().read_to_string(&mut piped).ok();
        } else {
            match stdin_writer::stdin_writer() {
                stdin_writer::Writer::Producer => piped = read_stdin(STDIN_WAIT, true).1,
                stdin_writer::Writer::Ancestors => piped = read_stdin(INHERITED_STDIN_WAIT, false).1,
                stdin_writer::Writer::Unknown => {
                    let (complete, text) = read_stdin(STDIN_WAIT, false);
                    piped = text;
                    if !complete {
                        eprintln!(
                            "{}",
                            if piped.is_empty() {
                                format!(
                                    "kodact: nothing came on stdin in {}s: going on with the prompt argument alone \
                                     (stdin is still open; use `< /dev/null` to skip the wait).",
                                    STDIN_WAIT.as_secs()
                                )
                            } else {
                                format!(
                                    "kodact: stdin went quiet for {}s without closing: going on with what came.",
                                    STDIN_WAIT.as_secs()
                                )
                            }
                        );
                    }
                }
            }
        }
    }
    match (arg, piped.trim().is_empty()) {
        (Some(a), true) => a,
        (Some(a), false) => format!("{}\n\n{a}", piped.trim_end()),
        (None, false) => piped,
        (None, true) => String::new(),
    }
}

/// Stdin as it comes, until it closes (true) or says nothing for `quiet` (false). With
/// `to_the_end`, a quiet spell is said once on stderr and the reading goes on until it closes.
/// The reading thread is left behind when it returns early; the process doesn't wait for it.
fn read_stdin(quiet: std::time::Duration, to_the_end: bool) -> (bool, String) {
    let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<u8>>>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            match std::io::Read::read(&mut stdin, &mut buf) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    return;
                }
                Ok(n) => {
                    if tx.send(Some(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let mut bytes = vec![];
    let mut said = false;
    loop {
        match rx.recv_timeout(quiet) {
            Ok(Some(chunk)) => bytes.extend(chunk),
            Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return (true, String::from_utf8_lossy(&bytes).into_owned())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if to_the_end => {
                if !said {
                    eprintln!("kodact: waiting for the command piped in to finish (Ctrl-C to stop).");
                    said = true;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                return (false, String::from_utf8_lossy(&bytes).into_owned())
            }
        }
    }
}

/// A failure before any run started, in the promised machine format.
fn machine_error(format: OutputFormat, f: &Fail) {
    let doc = json!({
        "type": "error",
        "error": {"message": f.message, "hint": f.hint, "exit_code": f.code},
    });
    match format {
        OutputFormat::Json | OutputFormat::StreamJson => outln!("{doc}"),
        OutputFormat::Text => {}
    }
}

async fn run_print(cli_prompt: Option<String>, o: Opts) -> Result<i32, Fail> {
    let stream_out = o.output_format == OutputFormat::StreamJson;
    let stream_in = o.input_format == InputFormat::StreamJson;
    if stream_in && !stream_out {
        return Err(Fail::usage("--input-format=stream-json requires --output-format=stream-json"));
    }
    if o.replay_user_messages && !(stream_in && stream_out) {
        return Err(Fail::usage(
            "--replay-user-messages requires --input-format=stream-json and --output-format=stream-json",
        ));
    }
    if o.prompt_suggestions && !(stream_out && o.verbose) {
        return Err(Fail::usage("--prompt-suggestions requires --output-format=stream-json and --verbose"));
    }
    if o.include_partial_messages && !stream_out {
        return Err(Fail::usage("--include-partial-messages requires --output-format=stream-json"));
    }
    let checked = launch_options(&o).and_then(|lo| {
        let p = if stream_in { None } else { Some(print_prompt(cli_prompt.clone())) };
        if matches!(&p, Some(p) if p.trim().is_empty()) {
            return Err(Fail::usage("no prompt: pass it as an argument or on stdin")
                .with_hint("kodact -p \"explain this repo\"  or  git diff | kodact -p \"review this\""));
        }
        Ok((lo, p))
    });
    let (mut lo, first_prompt) = match checked {
        Ok(v) => v,
        Err(f) => {
            machine_error(o.output_format, &f);
            return Err(f);
        }
    };
    // `kodact -p /help` and the like ask no model: a missing key doesn't stop them.
    lo.no_model_needed =
        !stream_in && first_prompt.as_deref().is_some_and(kodact_core::commands::Catalog::runs_without_a_model);

    let out = Arc::new(Out::default());
    let pending = Arc::new(Mutex::new(Default::default()));
    let host_prompts = stream_in
        && !o.no_input
        && o.permission_prompts == PermissionPrompts::Host
        && o.permission_prompt_tool.as_deref().map(|t| t == "stdio").unwrap_or(true);
    let prompter: Arc<dyn PermissionPrompter> =
        if host_prompts { Arc::new(HostPrompter::new(out.clone(), pending.clone())) } else { Arc::new(DenyPrompter) };

    if lo.session_id.is_none() && lo.resume == Resume::New {
        lo.session_id = Some(uuid::Uuid::new_v4().to_string());
    }
    let sink_id = Arc::new(Mutex::new(lo.session_id.clone().unwrap_or_default()));
    let sink: Arc<dyn EventSink> = if stream_out {
        Arc::new(StreamSink {
            out: out.clone(),
            session_id: sink_id.clone(),
            include_partial: o.include_partial_messages,
            replay_user_messages: o.replay_user_messages,
            verbose: o.verbose,
            include_hook_events: o.include_hook_events,
            forward_subagent_text: o.forward_subagent_text
                || std::env::var("KODACT_FORWARD_SUBAGENT_TEXT")
                    .is_ok_and(|v| !matches!(v.trim(), "" | "0" | "false" | "off" | "no")),
        })
    } else {
        Arc::new(QuietSink { verbose: o.verbose, quiet: o.quiet })
    };

    let (mcp, mcp_warnings) = kodact_core::connect_mcp(&lo).await;
    lo.mcp = Some(mcp.clone());
    let rebuild = (lo.clone(), sink.clone(), prompter.clone());
    let launch = lo.clone();
    let mut session = match build_session(lo, sink, prompter) {
        Ok(s) => s,
        Err(e) => {
            let f = Fail::from(e);
            machine_error(o.output_format, &f);
            mcp.shutdown().await;
            return Err(f);
        }
    };
    if !o.quiet {
        for w in &mcp_warnings {
            eprintln!("{} {w}", term::yellow("kodact: warning:"));
        }
    }
    // The endpoint's window for an unknown model, before the first request uses a guess.
    session.learn_window().await;
    *sink_id.lock().unwrap() = session.session_id.clone();
    if !o.quiet {
        for w in &session.warnings {
            eprintln!("{} {w}", term::yellow("kodact: warning:"));
        }
    }
    let mut session_id = session.session_id.clone();
    if stream_out {
        out.line(&SdkMessage::System(SystemMessage::init(&session.init)));
    }
    let surface =
        if stream_in { kodact_core::commands::Surface::Stream } else { kodact_core::commands::Surface::Print };
    let mut driver = kodact_core::Driver::new(session, surface, Some(mcp.clone()));
    driver.set_rebuild(rebuild.0, rebuild.1, rebuild.2);
    let live = driver.live();

    // Ctrl-C interrupts the current turn (the result is still written); a second one exits at once.
    // Holds the exit status an interrupt ends with, 0 while there was none.
    let handle = live.clone();
    let interrupted = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let flag = interrupted.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            flag.store(exit::INTERRUPTED, std::sync::atomic::Ordering::SeqCst);
            handle.handle().interrupt();
            if tokio::signal::ctrl_c().await.is_ok() {
                // Time for a running hook to be stopped: it has its own process group.
                handle.handle().interrupt();
                tokio::time::sleep(Duration::from_millis(100)).await;
                std::process::exit(exit::INTERRUPTED);
            }
        }
    });

    let (tx, mut rx) = mpsc::unbounded_channel::<Input>();
    // SIGTERM (a cancelled CI job, `timeout`, a container stopping) and SIGHUP (the connection
    // went away) end the run the same way: the turn stops, its command with it, and the result
    // is written. Left to their default they killed KodAct alone and its command ran on.
    #[cfg(unix)]
    {
        let (handle, flag, tx) = (live.clone(), interrupted.clone(), tx.downgrade());
        let mut stop = tui::StopSignals::for_print();
        tokio::spawn(async move {
            let status = tui::signal_status(stop.recv().await);
            flag.store(status, std::sync::atomic::Ordering::SeqCst);
            handle.handle().interrupt();
            // Wakes a stream-json host's session waiting for its next message.
            if let Some(tx) = tx.upgrade() {
                let _ = tx.send(Input::Eof);
            }
            // Whoever sent it kills soon after (10 s in most runners); don't wait for that.
            tokio::select! {
                _ = stop.recv() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            std::process::exit(status);
        });
    }
    let mut control: Option<Arc<ControlContext>> = None;
    // SDK servers connecting through the host: the first prompt waits for them (at most a minute).
    let mut sdk_ready: Option<tokio::task::JoinHandle<()>> = None;
    if stream_in {
        // The endpoint's own models (none built in), with what KodAct knows about each.
        let _ = driver.load_models().await;
        let models: Vec<Value> = driver
            .model_choices()
            .into_iter()
            .map(|id| {
                // The table's levels, or those stated for a model it doesn't know (`modelLimits`,
                // `KODACT_EFFORT_LEVELS`): what a request for it will actually carry.
                let levels = kodact_api::models::model_info_or_default(&id).effort_levels;
                json!({"value": id, "displayName": id,
                       "supportsEffort": !levels.is_empty(),
                       "supportedEffortLevels": levels})
            })
            .collect();
        let ctx = Arc::new(ControlContext {
            out: out.clone(),
            pending: pending.clone(),
            live: live.clone(),
            mcp: Some(mcp.clone()),
            bypass_allowed: driver.bypass_allowed(),
            init_response: json!({
                "commands": driver.catalog.catalog_json(surface),
                "output_style": driver.info.init.output_style.clone(),
                "available_output_styles": driver.catalog.styles.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                "models": models,
                "pid": std::process::id(),
            }),
            tasks: Mutex::new(vec![]),
            view: driver.view(),
            settings: Mutex::new(driver.info.settings.clone()),
            launch: launch.clone(),
            flag: Default::default(),
            project_dir: driver.info.cwd.clone(),
        });
        control = Some(ctx.clone());
        tokio::spawn(host::read_stdin(ctx, tx.clone()));
        // MCP servers that run in the host connect now that its answers are read.
        let sdk = mcp.sdk_servers();
        if !sdk.is_empty() {
            mcp.set_sdk_bridge(Arc::new(host::HostMcp(host::HostCalls::new(out.clone(), pending.clone()))));
            let m = mcp.clone();
            sdk_ready = Some(tokio::spawn(async move {
                for name in sdk {
                    let _ = m.apply(kodact_mcp::ServerAction::Reconnect, &name).await;
                }
            }));
        }
    } else {
        let _ = tx.send(Input::User(MessageContent::Text(first_prompt.unwrap_or_default()), None));
        let _ = tx.send(Input::Eof);
    }

    let mut rep = Reporter {
        format: o.output_format,
        out: out.clone(),
        live: live.clone(),
        code: exit::OK,
        last_json: None,
        limit_hit: false,
        nobody_approves: !host_prompts,
    };
    let mut closed = false;
    let mut told_waiting = false;
    // Changes each time a subtask finishes (C20).
    let mut finished = driver.subtasks.watch();
    let view = driver.view();
    loop {
        // A signal to end (not Ctrl+C, which ends one turn): messages still queued don't run.
        if !matches!(interrupted.load(std::sync::atomic::Ordering::SeqCst), 0 | exit::INTERRUPTED) {
            break;
        }
        // Mark subtask news seen before looking at the subtasks: one that ends after this line
        // still wakes the waits below.
        let _ = *finished.borrow_and_update();
        // Scheduled tasks (C19) fire while idle. After the input ends, print mode keeps running while
        // any are pending or subtasks are out: until they finish, Ctrl-C, or a turn or budget limit.
        let wait = driver.next_wait();
        if closed {
            let turns_out = o.max_turns.is_some_and(|m| driver.activity.turns >= m);
            let running = driver.subtasks.running() > 0;
            if rep.limit_hit || turns_out {
                if wait.is_some() || !driver.subtasks.is_empty() {
                    // Work was still scheduled or out when a limit stopped the run.
                    rep.fail(exit::LIMIT);
                }
                break;
            }
            // --max-turns counts across the whole run: what runs next gets what is left.
            if let Some(m) = o.max_turns {
                driver.engine.cfg.max_turns = Some(m - driver.activity.turns);
            }
            // Nor does anything run after --max-time: a wait that ends later ends now.
            let left = driver.engine.cfg.time_limit.as_ref().map(|t| t.remaining());
            if left.is_some_and(|l| l.is_zero() || (!running && wait.is_some_and(|w| w >= l))) {
                eprintln!("Reached the time limit (--max-time): what was still scheduled or running won't run.");
                rep.fail(exit::LIMIT);
                break;
            }
            if !running && !driver.subtasks.is_empty() {
                // Every subtask is back: one more turn gives the model their reports.
                driver.continue_with_subtasks(&mut |r| rep.report(r)).await;
            } else if wait.is_none() && !running {
                break;
            } else {
                // Nothing else is printed while it waits, which may be until tomorrow: said once.
                if !told_waiting && !running && wait.is_some_and(|w| w > Duration::from_secs(10)) {
                    told_waiting = true;
                    if let Some(next) = driver.next_scheduled() {
                        eprintln!(
                            "Still running: waiting for the scheduled task {next}. Ctrl+C ends the run; --max-time \
                             limits it; KODACT_DISABLE_CRON=1 turns schedules off."
                        );
                    }
                }
                let far = Duration::from_secs(365 * 86_400);
                tokio::select! {
                    due = sleep_unless(wait.unwrap_or(far), &interrupted) => {
                        if !due {
                            break;
                        }
                        driver.run_due(&mut |r| rep.report(r)).await;
                    }
                    _ = finished.changed(), if running => {}
                    _ = tokio::time::sleep(left.unwrap_or(far)), if left.is_some() => {}
                }
            }
        } else {
            // stream-json: a finished subtask is reported at once, and its report rides along with
            // the host's next message (no turn runs by itself). Plain -p hands back after its input.
            if stream_in {
                driver.deliver_subtasks();
            }
            let far = Duration::from_secs(365 * 86_400);
            let input = tokio::select! {
                i = rx.recv() => i,
                _ = tokio::time::sleep(wait.unwrap_or(far)), if wait.is_some() => {
                    driver.run_due(&mut |r| rep.report(r)).await;
                    rep.flush();
                    continue;
                }
                _ = finished.changed(), if stream_in => continue,
                // An immediate command left work for the driver (/btw's cost, /mcp's refresh).
                _ = view.effect_recorded(), if stream_in => {
                    driver.sync_view();
                    continue;
                }
            };
            match input {
                Some(Input::User(content, uuid)) => {
                    if let Some(t) = sdk_ready.take() {
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(60), t).await;
                        // Their tools join the session's tool list with a reload (the conversation stays).
                        if let Err(e) = driver.switch(kodact_core::driver::Switch::Reload).await {
                            eprintln!("{} SDK MCP servers: {e}", term::yellow("kodact: warning:"));
                        }
                        driver.refresh_mcp();
                    }
                    let content = if !o.images.is_empty() {
                        if o.images.len() > tui::clipboard::MAX_IMAGES {
                            return Err(Fail::usage(format!(
                                "at most {} --image flags are allowed per prompt",
                                tui::clipboard::MAX_IMAGES
                            )));
                        }
                        let mut blocks = Vec::new();
                        for p in &o.images {
                            let img = tui::clipboard::AttachedImage::from_path(p).map_err(Fail::usage)?;
                            blocks.push(img.to_content_block());
                        }
                        blocks.extend(content.into_blocks());
                        kodact_types::MessageContent::Blocks(blocks)
                    } else {
                        content
                    };
                    driver.handle().set_prompt_uuid(uuid);
                    let mut flow = driver.input(content, &mut |r| rep.report(r)).await;
                    // A command that ran no turn leaves the id unused: it is not the next prompt's.
                    driver.handle().set_prompt_uuid(None);
                    // Messages sent for the turn's next step that it ended before reaching: they
                    // run now, as one turn, in the order sent (the turn refuses new ones once over).
                    loop {
                        let left = driver.handle().take_steers();
                        if left.is_empty() || flow == kodact_core::Flow::Exit {
                            break;
                        }
                        rep.flush();
                        let mut blocks = Vec::new();
                        for (i, steer) in left.into_iter().enumerate() {
                            if i > 0 {
                                blocks.push(kodact_types::ContentBlock::text("\n\n"));
                            }
                            blocks.extend(steer.content.into_blocks());
                        }
                        let joined = kodact_types::MessageContent::Blocks(blocks);
                        flow = driver.input(joined, &mut |r| rep.report(r)).await;
                    }
                    if o.prompt_suggestions && flow != kodact_core::Flow::Exit {
                        if let Some(suggestion) = kodact_core::suggest::next_prompt(&driver.engine).await {
                            let session_id = driver.info.init.session_id.clone();
                            let uuid = uuid::Uuid::new_v4().to_string();
                            out.line(&SdkMessage::PromptSuggestion(kodact_types::sdk::PromptSuggestion {
                                suggestion,
                                session_id,
                                uuid,
                            }));
                        }
                    }
                    // A single prompt that set a goal fails when the goal ends unmet.
                    if !stream_in && rep.code == exit::OK && driver.goal.as_ref().is_some_and(|g| g.ended_unmet()) {
                        rep.fail(exit::FAILED);
                    }
                    if flow == kodact_core::Flow::Exit {
                        rep.flush();
                        break;
                    }
                }
                Some(Input::SystemPrompt { replace, append }) => driver.set_system_prompt(replace, append),
                Some(Input::McpChanged) => driver.refresh_mcp(),
                Some(Input::OutputStyle(name)) => {
                    if let Err(e) = kodact_core::commands::set_output_style(&mut driver, &name) {
                        tracing::warn!("output style: {e}");
                    }
                }
                Some(Input::SdkHooks(h)) => {
                    let calls = host::HostCalls::new(out.clone(), pending.clone());
                    for w in driver.set_sdk_hooks(h, Arc::new(host::HostHooks(calls))) {
                        eprintln!("{} initialize hooks: {w}", term::yellow("kodact: warning:"));
                    }
                }
                Some(Input::Eof) | None => closed = true,
            }
        }
        // JSON output is one object: while subtasks are out, it waits for the turn that hands them back.
        if !(o.output_format == OutputFormat::Json && !driver.subtasks.is_empty()) {
            rep.flush();
        }
        // A command switched sessions (/clear, /resume, /branch, /cd): say so to stream hosts.
        if driver.info.session_id != session_id {
            session_id = driver.info.session_id.clone();
            *sink_id.lock().unwrap() = session_id.clone();
            if stream_out {
                out.line(&SdkMessage::System(SystemMessage::init(&driver.info.init)));
            }
        }
    }
    rep.flush();
    let code = rep.code;
    // MCP restarts a host asked for answer before KodAct exits.
    if let Some(c) = &control {
        c.finish_tasks().await;
    }
    driver.shutdown("other").await;
    let stopped = interrupted.load(std::sync::atomic::Ordering::SeqCst);
    if stopped != 0 {
        return Ok(stopped);
    }
    Ok(code)
}

/// Writes each turn's result in the output format and keeps the exit status.
/// One input can run several turns (a goal, a scheduled task): stream-json gets
/// every result as it finishes; JSON output is one object, the last result.
struct Reporter {
    format: OutputFormat,
    out: Arc<Out>,
    live: kodact_core::driver::Live,
    code: i32,
    last_json: Option<Value>,
    /// A turn or budget limit ended a turn (whatever the exit status already was).
    limit_hit: bool,
    /// No host answers permission prompts: a denial is "nobody could approve", not someone's no.
    nobody_approves: bool,
}

impl Reporter {
    fn report(&mut self, r: &kodact_engine::TurnResult) {
        let mut c = exit::for_result(r);
        let denied = c == exit::OK && self.nobody_approves && exit::changed_nothing_denied(r);
        if denied {
            c = exit::DENIED;
        }
        if c == exit::LIMIT {
            self.limit_hit = true;
        }
        if self.code == exit::OK {
            self.code = c;
        }
        match self.format {
            OutputFormat::StreamJson => {
                self.out.line(&SdkMessage::Result(Box::new(result_message(r, &self.live.session_id()))))
            }
            OutputFormat::Json => {
                let mut v =
                    serde_json::to_value(SdkMessage::Result(Box::new(result_message(r, &self.live.session_id()))))
                        .unwrap_or_default();
                v["exit_code"] = json!(c);
                self.last_json = Some(v);
            }
            OutputFormat::Text => {
                if let Some(b) = &r.prompt_blocked {
                    eprintln!("{} prompt blocked by a UserPromptSubmit hook: {b}", term::red("kodact:"));
                } else if r.is_error {
                    // What ended the run (a limit, an endpoint's error) before the model's last
                    // words: cut at --max-turns, those are a reply in mid-task ("again"), and
                    // printed alone they read as the error.
                    let msg = r
                        .errors
                        .first()
                        .cloned()
                        .or_else(|| r.result.clone())
                        .unwrap_or_else(|| "the run failed".into());
                    eprintln!("{} {msg}", term::red("kodact:"));
                } else if let Some(t) = &r.result {
                    // To a terminal, an escape sequence in the answer is an instruction to it (a
                    // title, a clear, a link whose text hides its address), not something the
                    // model said; a pipe gets the answer's bytes as they are.
                    use std::io::IsTerminal;
                    if std::io::stdout().is_terminal() {
                        outln!("{}", crate::tui::text::strip_escapes(t));
                    } else {
                        outln!("{t}");
                    }
                }
                if denied {
                    let mut tools: Vec<&str> = r.permission_denials.iter().map(|d| d.tool_name.as_str()).collect();
                    tools.sort_unstable();
                    tools.dedup();
                    // A deny rule or a hook wins over every flag and mode: suggesting them would
                    // send the person to a change that can't work.
                    let way_out = if r.denied_by.is_empty() {
                        "Calls nobody could approve can be allowed with --allowedTools, a --permission-mode, or an \
                         allow rule in settings."
                            .to_string()
                    } else {
                        format!(
                            "Denied by {}: no flag or permission mode overrides that; change it in the settings \
                             if these calls should run.",
                            r.denied_by.join(" and ")
                        )
                    };
                    eprintln!(
                        "{} nothing was changed: {} denied ({}). {way_out}",
                        term::yellow("kodact:"),
                        match r.permission_denials.len() {
                            1 => "1 call was".to_string(),
                            n => format!("{} calls were", kodact_core::commands::thousands(n as u64)),
                        },
                        tools.join(", ")
                    );
                }
            }
        }
    }

    fn fail(&mut self, code: i32) {
        self.code = code;
        if let Some(v) = self.last_json.as_mut() {
            v["exit_code"] = json!(code);
        }
    }

    fn flush(&mut self) {
        if let Some(v) = self.last_json.take() {
            outln!("{v}");
        }
    }
}

/// Sleep for `d`, waking early on Ctrl-C. False when interrupted.
async fn sleep_unless(d: Duration, interrupted: &std::sync::atomic::AtomicI32) -> bool {
    let end = std::time::Instant::now() + d;
    loop {
        if interrupted.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return false;
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        tokio::time::sleep(left.min(Duration::from_millis(200))).await;
    }
}

/// The terminal UI, unless `--no-tui` or `KODACT_TUI=0|false|off`, or stdout isn't a terminal.
fn use_tui(o: &Opts, t: term::Term) -> bool {
    let env_off = std::env::var("KODACT_TUI")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
        .unwrap_or(false);
    t.stdin_tty && t.stdout_tty && !o.no_tui && !env_off
}

/// `kodact edit-permission-rules --json`: one rule edit on stdin, `{ok, warnings, stored}` on
/// stdout; a refusal is the message on stderr and exit code 1.
fn edit_permission_rules() -> Result<i32, Fail> {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).map_err(|e| Fail::usage(e.to_string()))?;
    let edit: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| Fail::usage(format!("the edit is not JSON: {e}")))?;
    let cwd = std::env::current_dir().map_err(|e| Fail::usage(e.to_string()))?;
    match kodact_core::rules::edit_rules(&edit, &cwd) {
        Ok(v) => {
            println!("{v}");
            Ok(exit::OK)
        }
        Err(e) => {
            eprintln!("Error: {e}");
            Ok(1)
        }
    }
}

async fn run_doctor(probe: bool, json: bool) -> Result<i32, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::config(e.to_string()))?;
    let mut checks = kodact_core::doctor::checks(&cwd);
    if probe {
        checks.push(kodact_core::doctor::probe(&cwd).await);
        checks.extend(kodact_core::endpoints::probes(&cwd).await);
    }
    let all_ok = checks.iter().all(|c| c.ok);
    if json {
        let rows: Vec<Value> = checks
            .iter()
            .map(|c| {
                let status = if !c.ok {
                    "fail"
                } else if c.note {
                    "note"
                } else {
                    "ok"
                };
                json!({"name": c.name, "status": status, "detail": c.detail})
            })
            .collect();
        outln!(
            "{}",
            json!({"version": kodact_core::VERSION, "entrypoint": kodact_types::entrypoint(), "ok": all_ok, "checks": rows})
        );
        return Ok(if all_ok { exit::OK } else { exit::CONFIG });
    }
    outln!("KodAct {}", kodact_core::VERSION);
    for c in &checks {
        let mark = match (c.ok, c.note) {
            (false, _) => term::red("FAIL"),
            (true, true) => term::paint("33", "note"),
            (true, false) => term::paint("32", "ok  "),
        };
        outln!("{mark} {:<12} {}", c.name, c.detail);
    }
    Ok(if all_ok { exit::OK } else { exit::CONFIG })
}

/// `kodact agents`: the sub-agents a session here can use, by where they come from.
fn run_agents(as_json: bool) -> Result<i32, Fail> {
    use kodact_agents::AgentSource;
    let cwd = std::env::current_dir().map_err(|e| Fail::config(e.to_string()))?;
    let (agents, warnings) = kodact_core::session_agents(&cwd);
    for w in &warnings {
        eprintln!("{} {w}", term::yellow("kodact: warning:"));
    }
    let source = |s: AgentSource| match s {
        AgentSource::Builtin => "built-in",
        AgentSource::User => "user",
        AgentSource::Project => "project",
        AgentSource::Flag => "flag",
    };
    if as_json {
        let list: Vec<Value> = agents
            .iter()
            .map(|a| {
                json!({"name": a.name, "description": a.description, "source": source(a.source),
                    "model": a.model.as_deref().unwrap_or("inherit"), "tools": a.tools})
            })
            .collect();
        outln!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
        return Ok(exit::OK);
    }
    for kind in [AgentSource::Project, AgentSource::User, AgentSource::Builtin] {
        let group: Vec<_> = agents.iter().filter(|a| a.source == kind).collect();
        if group.is_empty() {
            continue;
        }
        let title = match kind {
            AgentSource::Project => "Project agents (.kodact/agents, .claude/agents, plugins)",
            AgentSource::User => "Your agents",
            _ => "Built-in agents",
        };
        outln!("{title}:");
        for a in group {
            let model = a.model.as_deref().filter(|m| *m != "inherit").map(|m| format!(" · {m}")).unwrap_or_default();
            let what = a.description.lines().next().unwrap_or("").trim();
            outln!("  {}{model}  {}", a.name, what);
        }
        outln!("");
    }
    Ok(exit::OK)
}

fn run_config(action: Option<ConfigAction>) -> Result<i32, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::config(e.to_string()))?;
    let opts = kodact_config::SettingsOptions::new(&cwd);
    let settings = kodact_config::load_settings(&opts);
    for e in &settings.errors {
        eprintln!("{} {e}", term::yellow("kodact: warning: invalid settings file skipped:"));
    }
    for slip in settings.misspelled() {
        eprintln!("{} {slip}", term::yellow("kodact: warning:"));
    }
    if !settings.held.is_empty() {
        let names: Vec<String> = settings.held.iter().flat_map(|l| kodact_config::trust::names(&l.value)).collect();
        eprintln!(
            "{} this folder isn't trusted, so what it sets for {} is not used (`kodact trust` allows it)",
            term::yellow("kodact: warning:"),
            names.join(", ")
        );
    }
    let pretty = |v: &Value| serde_json::to_string_pretty(&kodact_config::redact(v)).unwrap_or_default();
    match action {
        None | Some(ConfigAction::List { origin: false }) => {
            outln!("{}", pretty(&settings.merged));
            // Nothing set: `{}` alone says nothing of where settings go or how to add one. The
            // note is on stderr, so stdout stays JSON for a script.
            if action.is_none() && settings.merged.as_object().is_none_or(|m| m.is_empty()) {
                eprintln!(
                    "kodact: no settings are set here. `kodact config set <key> <value>` adds one (--scope user, \
                     project or local); `kodact config paths` shows the files read; `kodact config --help` lists \
                     the rest."
                );
            }
        }
        Some(ConfigAction::List { origin: true }) => {
            let mut out = serde_json::Map::new();
            for (k, v) in settings.merged.as_object().into_iter().flatten() {
                let layer = settings.layers.iter().rev().find(|l| l.value.get(k).is_some());
                out.insert(
                    k.clone(),
                    json!({
                        "value": kodact_config::redact(&json!({k.as_str(): v}))[k.as_str()].clone(),
                        "source": layer.map(|l| l.source.as_str()),
                        "file": layer.and_then(|l| l.path.as_ref()).map(|p| p.display().to_string()),
                    }),
                );
            }
            outln!("{}", serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_default());
        }
        Some(ConfigAction::Get { key }) => {
            let ptr = if key.starts_with('/') { key.clone() } else { format!("/{}", key.replace('.', "/")) };
            match settings.get(&ptr) {
                Some(v) => {
                    let last = ptr.rsplit('/').next().unwrap_or("");
                    let shown = kodact_config::redact(&json!({last: v}))[last].clone();
                    outln!(
                        "{}",
                        if shown.is_string() { shown.as_str().unwrap_or("").to_string() } else { pretty(&shown) }
                    );
                }
                None => {
                    eprintln!("kodact: {key} is not set");
                    return Ok(exit::FAILED);
                }
            }
        }
        Some(ConfigAction::Set { key, value, scope }) => {
            let parts = setting_key(&key)?;
            let path = scope_file(&cwd, scope);
            let val: Value = serde_json::from_str(&value).unwrap_or_else(|_| Value::String(value));
            refuse_unusable(&parts, &val)?;
            kodact_config::write_setting(&path, &parts, val).map_err(|e| Fail::config(e.to_string()))?;
            outln!("Set {key} in {}", path.display());
        }
        Some(ConfigAction::Add { key, values, scope }) => edit_list(&cwd, &key, values, scope, true)?,
        Some(ConfigAction::Remove { key, values, scope }) => edit_list(&cwd, &key, values, scope, false)?,
        Some(ConfigAction::Paths) => {
            outln!("config  {}", kodact_config::config_dir().display());
            outln!("state   {}", kodact_config::state_dir().display());
            outln!("cache   {}", kodact_config::cache_dir().display());
            for l in &settings.layers {
                if let Some(p) = &l.path {
                    outln!("{:<7} {}", l.source.as_str().trim_end_matches("Settings"), p.display());
                }
            }
        }
    }
    Ok(exit::OK)
}

/// A `config` key, dotted (`permissions.allow`) or a JSON pointer (`/permissions/allow`).
fn setting_key(key: &str) -> Result<Vec<&str>, Fail> {
    let parts: Vec<&str> = match key.strip_prefix('/') {
        Some(rest) => rest.split('/').collect(),
        None => key.split('.').collect(),
    };
    // `a..b` was saved as `a.b`.
    if parts.iter().any(|p| p.trim().is_empty()) {
        return Err(Fail::config(format!("invalid setting key: {key}")));
    }
    Ok(parts)
}

/// A value KodAct can't use is refused: saved, it stopped later runs, or a rule never held.
fn refuse_unusable(parts: &[&str], val: &Value) -> Result<(), Fail> {
    let whole = parts.iter().rev().fold(val.clone(), |v, k| json!({ *k: v }));
    if let Some(slip) = kodact_core::commands::misnamed_tool(&whole) {
        eprintln!("{} {slip}", term::yellow("kodact: warning:"));
    }
    for (name, near) in kodact_config::unknown_settings(&whole) {
        let near = near.map(|n| format!(". Did you mean {n}?")).unwrap_or_default();
        eprintln!("{} KodAct has no setting {name}, so it does nothing{near}", term::yellow("kodact: warning:"));
    }
    match kodact_core::commands::setting_problem(&whole) {
        Some(why) => Err(Fail::usage(format!("{why}. Nothing was changed"))),
        None => Ok(()),
    }
}

fn scope_file(cwd: &std::path::Path, scope: ConfigScope) -> std::path::PathBuf {
    match scope {
        ConfigScope::User => kodact_config::kodact_home().join("settings.json"),
        ConfigScope::Project => kodact_config::project_dir(cwd).join("settings.json"),
        ConfigScope::Local => kodact_config::project_dir(cwd).join("settings.local.json"),
    }
}

/// `config add` / `config remove`: edit a list in one settings file, leaving the rest as it is.
/// Values parse as JSON when they can (so `config add x 42` adds a number), like `config set`.
fn edit_list(cwd: &std::path::Path, key: &str, values: Vec<String>, scope: ConfigScope, add: bool) -> Result<(), Fail> {
    let parts = setting_key(key)?;
    let path = scope_file(cwd, scope);
    // Held until the list is written back: two of these at once kept only one's values.
    let _lock = kodact_config::lock::edit_lock();
    let file = kodact_config::read_for_edit(&path).map_err(|e| Fail::config(e.to_string()))?;
    let pointer: String = parts.iter().map(|p| format!("/{p}")).collect();
    let mut list = match file.pointer(&pointer) {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        // One rule given as text, as the loader reads it.
        Some(Value::String(_)) if pointer.starts_with("/permissions/") => kodact_config::list_at(&file, &pointer),
        Some(_) => return Err(Fail::config(format!("{key} in {} is not a list", path.display()))),
    };
    let parsed: Vec<Value> = values.into_iter().map(|v| serde_json::from_str(&v).unwrap_or(Value::String(v))).collect();
    let before = list.len();
    if add {
        refuse_unusable(&parts, &Value::Array(parsed.clone()))?;
        for v in parsed {
            if !list.contains(&v) {
                list.push(v);
            }
        }
        outln!("Added {} to {key} in {}", list.len() - before, path.display());
    } else {
        list.retain(|v| !parsed.contains(v));
        if list.len() == before {
            return Err(Fail::config(format!("none of those values are in {key} in {}", path.display())));
        }
        outln!("Removed {} from {key} in {}", before - list.len(), path.display());
    }
    kodact_config::write_setting(&path, &parts, Value::Array(list)).map_err(|e| Fail::config(e.to_string()))
}

/// Settings made before KodAct was renamed (from ForgeCLI) keep working: each
/// `FORGE_*` variable stands for its `KODACT_*` name when that one is unset.
/// Runs first, while the process has one thread, before anything reads a setting.
fn adopt_forgecli_env() {
    let legacy: Vec<(String, std::ffi::OsString)> = std::env::vars_os()
        .filter_map(|(k, v)| {
            let k = k.into_string().ok()?;
            let rest = k.strip_prefix("FORGE_")?;
            Some((format!("KODACT_{rest}"), v))
        })
        .collect();
    for (name, value) in legacy {
        if std::env::var_os(&name).is_none() {
            std::env::set_var(name, value);
        }
    }
}

/// Usage error for a flag kodact doesn't have, naming the one it was likely meant to be.
/// A bare `--resume` at the terminal: the conversations to choose from (`/resume`'s picker), in
/// place of the latest one, which is what `--continue` is for. A script (`-p`) can't choose, so
/// there it still resumes the latest.
fn pick_to_resume(prompt: Option<String>, mut opts: Opts) -> (Option<String>, Opts) {
    if opts.resume.as_deref() == Some("") && !opts.continue_ && prompt.is_none() {
        opts.resume = None;
        return (Some("/resume".into()), opts);
    }
    (prompt, opts)
}

/// What is wrong with a JSON schema, where that is plain: a type that doesn't exist, a schema that
/// isn't an object. `at` is the place in it.
fn schema_slip(schema: &Value, at: &str) -> Option<String> {
    const TYPES: [&str; 7] = ["object", "array", "string", "number", "integer", "boolean", "null"];
    let place = if at.is_empty() { "the schema" } else { at };
    let Value::Object(s) = schema else {
        return (!schema.is_boolean()).then(|| format!("{place} must be an object"));
    };
    let named = match s.get("type") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(t) => vec![t],
        None => vec![],
    };
    if let Some(t) = named.into_iter().find(|t| !t.as_str().is_some_and(|t| TYPES.contains(&t))) {
        return Some(format!("{place} has type {t}; a type is one of {}", TYPES.join(", ")));
    }
    let one = ["items", "additionalProperties", "not"].into_iter().filter_map(|k| Some((k.to_string(), s.get(k)?)));
    let many = ["properties", "$defs", "definitions"].into_iter().filter_map(|k| Some((k, s.get(k)?.as_object()?)));
    let many = many.flat_map(|(k, m)| m.iter().map(move |(n, v)| (format!("{k}.{n}"), v)));
    let any = ["anyOf", "oneOf", "allOf"].into_iter().filter_map(|k| Some((k, s.get(k)?.as_array()?)));
    let any = any.flat_map(|(k, a)| a.iter().enumerate().map(move |(i, v)| (format!("{k}[{i}]"), v)));
    // An older draft's list of items, one schema each, is left alone.
    one.filter(|(_, v)| !v.is_array())
        .chain(many)
        .chain(any)
        .find_map(|(k, v)| schema_slip(v, &if at.is_empty() { k } else { format!("{at}.{k}") }))
}

fn unknown_flag_exit((flag, near): (String, Option<String>)) -> ! {
    let msg = match near {
        Some(near) => format!("unexpected argument '{flag}' found\n\n  tip: a similar argument exists: '{near}'"),
        None => format!("unexpected argument '{flag}' found (a prompt that starts with a dash needs a space in it)"),
    };
    Cli::command().error(clap::error::ErrorKind::UnknownArgument, msg).exit()
}

fn main() {
    adopt_forgecli_env();
    // clap prints help and version and exits (0) or reports usage errors (2) before anything else starts.
    let argv: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let mut cli = match Cli::try_parse_from(std::env::args_os()) {
        Ok(cli) => cli,
        Err(e) => match Cli::unknown_long_flag(&argv) {
            // A mistyped flag, taken as the prompt: say it and the flag it was meant to be, not
            // the word after it.
            Some(flag) if e.use_stderr() => unknown_flag_exit(flag),
            _ => e.exit(),
        },
    };
    // Stream-json input is a host on the other end of a pipe, never a person: print mode.
    // The Agent SDK launches the CLI with `--input-format stream-json` and no `-p`.
    if cli.opts.input_format == InputFormat::StreamJson {
        cli.opts.print = true;
    }
    if let Some(word) = cli.mistyped_flag() {
        if let Some(flag) = Cli::unknown_long_flag(&argv) {
            unknown_flag_exit(flag);
        }
        let msg = format!("unexpected argument '{word}' found (text that starts with a dash needs a space in it)");
        Cli::command().error(clap::error::ErrorKind::UnknownArgument, msg).exit();
    }
    // A session runs the model's commands, and one of those may stop a program by its command line
    // (`pkill -f server.py`): this process's own must not hold the prompt that names it.
    if cli.command.is_none() {
        kodact_platform::process::hide_arguments("kodact");
    }
    term::init(cli.opts.color);
    if cli.opts.trust {
        if let Ok(cwd) = std::env::current_dir() {
            kodact_config::trust::trust_this_run(&cwd);
        }
    }
    init_tracing(&cli.opts);
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("kodact: cannot start the async runtime: {e}");
            std::process::exit(exit::FAILED);
        }
    };
    let result = rt.block_on(async move {
        match cli.command {
            Some(Command::Setup { add }) => tui::setup::run_standalone(add).await,
            Some(Command::Doctor { probe, json }) => run_doctor(probe, json).await,
            Some(Command::Config { action }) => run_config(action),
            Some(Command::Trust { path, remove, list }) => trust_cmd::run(path, remove, list),
            Some(Command::Completion { shell }) => {
                let mut script = vec![];
                clap_complete::generate(shell, &mut Cli::command(), "kodact", &mut script);
                outln!("{}", String::from_utf8_lossy(&script).trim_end());
                Ok(exit::OK)
            }
            Some(Command::Mcp { action }) => mcp_cmd::run(action, &cli.opts).await,
            Some(Command::Skill { action }) => install::run_skill(action),
            Some(Command::Plugin { action }) => install::run_plugin(action),
            Some(Command::Agents { json }) => run_agents(json),
            Some(Command::Relay { port }) => relay::run(port).await,
            Some(Command::EditPermissionRules { json: _ }) => edit_permission_rules(),
            Some(Command::Sessions { action }) => Ok(sessions_cmd::run_sessions(action)),
            None if cli.opts.print => run_print(cli.prompt, cli.opts).await,
            None => {
                let t = term::get();
                if cli.opts.no_input {
                    Err(Fail::usage("interactive mode needs input, but --no-input is set")
                        .with_hint("Use print mode: kodact -p \"<prompt>\""))
                } else if !t.stdin_tty {
                    Err(Fail::usage("interactive mode needs a terminal on stdin").with_hint(
                        "For scripts and pipes use print mode: kodact -p \"<prompt>\", or: echo \"<prompt>\" | kodact -p",
                    ))
                } else if let Err(f) = trust_cmd::ask(&cli.opts) {
                    Err(f)
                } else if use_tui(&cli.opts, t) {
                    let (prompt, opts) = pick_to_resume(cli.prompt, cli.opts);
                    tui::run(prompt, opts).await
                } else {
                    repl::run(cli.prompt, cli.opts).await
                }
            }
        }
    });
    let code = match result {
        Ok(code) => code,
        Err(f) => {
            eprintln!("{} {}", term::red("kodact:"), f.message);
            if let Some(h) = &f.hint {
                eprintln!("  {} {h}", term::dim("hint:"));
            }
            f.code
        }
    };
    rt.shutdown_timeout(std::time::Duration::from_millis(200));
    std::process::exit(code);
}
