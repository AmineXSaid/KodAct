//! Installation checks, shared by `kodact doctor` and `/doctor`.

use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub ok: bool,
    /// Works, with something worth knowing (an unknown model's guessed limits).
    pub note: bool,
    pub name: &'static str,
    pub detail: String,
}

fn which(bin: &str) -> bool {
    kodact_platform::process::find_program(bin).is_some()
}

/// The shell commands will run in, and whether it runs a test command.
fn shell_check(settings: &kodact_config::LoadedSettings) -> Check {
    use kodact_platform::shell::{Found, ShellKind};
    let shell = match crate::session_shell(settings) {
        Ok(s) => s,
        Err(m) => return Check { note: false, ok: false, name: "shell", detail: m.to_string() },
    };
    let failed = |why: String| Check {
        note: false,
        ok: false,
        name: "shell",
        detail: format!(
            "{} was found but did not run a test command ({why}). Reinstall it, or set KODACT_SHELL to another shell.",
            shell.describe()
        ),
    };
    let (mut cmd, script) = match shell.command(&shell.script("echo kodact-shell-ok", None)) {
        Ok(c) => c,
        Err(e) => return failed(format!("could not start it: {e}")),
    };
    kodact_platform::process::no_window(&mut cmd);
    cmd.stdin(std::process::Stdio::null());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(cmd.output());
        drop(script);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(10)) {
        Err(_) => return failed("no answer within 10 s".into()),
        Ok(Err(e)) => return failed(format!("could not start it: {e}")),
        Ok(Ok(out)) if !String::from_utf8_lossy(&out.stdout).contains("kodact-shell-ok") => {
            let err = String::from_utf8_lossy(&out.stderr);
            let first = err.lines().next().unwrap_or("").trim();
            return failed(format!("exit code {}: {first}", out.status.code().unwrap_or(-1)));
        }
        Ok(Ok(_)) => {}
    }
    let found = match shell.found {
        Found::EnvVar => "set by KODACT_SHELL",
        Found::SettingsEnv => "set by KODACT_SHELL in a settings file",
        Found::NextToGit => "found next to git.exe on PATH",
        Found::Standard => "standard location",
        Found::Path => "found on PATH",
    };
    let mut detail = format!("{}, {found}", shell.describe());
    if shell.kind == ShellKind::PowerShell && shell.os == kodact_platform::shell::Os::Windows {
        detail.push_str(
            "; Git Bash wasn't found, so commands run in PowerShell. Install Git for Windows \
             (https://git-scm.com/downloads/win) to use bash",
        );
    }
    Check { note: false, ok: true, name: "shell", detail }
}

/// The provider, its URL and its key, from the same resolver sessions use.
/// No network and no helper command: `kodact doctor --probe` does those.
pub fn endpoint_checks(settings: &kodact_config::LoadedSettings, env: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    use kodact_api::auth::Backend;
    let r = crate::endpoint::resolve(settings, env);
    let set = |k: &str| env(k).is_some_and(|v| !v.trim().is_empty());
    let provider = match (r.backend(), r.url_from) {
        (Backend::OpenAi, _) => {
            let mut d = format!("OpenAI-compatible endpoint, chosen by {}", r.url_origin());
            if set("KODACT_BASE_URL") {
                d.push_str("; KODACT_BASE_URL is set but not used");
            }
            d
        }
        (Backend::Gemini, from) => {
            let header = match env("KODACT_GEMINI_AUTH_HEADER")
                .or_else(|| settings.get("/gemini/authHeader").and_then(|v| v.as_str()).map(str::to_string))
            {
                Some(h) => format!("; key header {h} (gemini.authHeader)"),
                None => String::new(),
            };
            match from {
                Some(_) => format!("Gemini API, chosen by {}{header}", r.url_origin()),
                None => format!("Gemini API (Google AI Studio), chosen by KODACT_GEMINI_API_KEY{header}"),
            }
        }
        (Backend::Messages, _) => "Messages API (set KODACT_OPENAI_BASE_URL to use an OpenAI-compatible endpoint, or \
             KODACT_GEMINI_API_KEY for Gemini)"
            .to_string(),
    };
    let url_problem = r.problems.iter().find(|p| p.contains("is not a valid http"));
    let suffix = r.warnings.iter().find(|w| w.contains("ends in /chat/completions"));
    let ignored: Vec<&String> =
        r.warnings.iter().filter(|w| w.starts_with("Ignored ") && !w.contains("Helper")).collect();
    let (url_ok, mut url_detail) = match (url_problem, suffix, &r.url) {
        (Some(p), _, _) => (false, p.clone()),
        (None, Some(w), _) => (false, w.clone()),
        (None, None, Some(u)) => (true, format!("{u} (from {})", r.url_origin())),
        (None, None, None) if r.backend() == Backend::Gemini => {
            (true, format!("{} (the default for Gemini)", crate::endpoint::GEMINI_DEFAULT_URL))
        }
        (None, None, None) => (true, "default (the Messages API's own host)".to_string()),
    };
    if r.warnings.iter().any(|w| w.contains("would travel unencrypted")) {
        url_detail.push_str("; warning: http:// sends the key unencrypted");
    }
    for w in &ignored {
        url_detail.push_str(&format!("; {}", w.split(". Put it in").next().unwrap_or(w).to_lowercase()));
    }
    let quoted = |var: &str| {
        if r.quoted.contains(&var) {
            "; it was wrapped in quotes, which KodAct removes"
        } else {
            ""
        }
    };
    let key_problem = r.problems.iter().find(|p| p.contains("can't be used"));
    let (cred_ok, cred) = if let Some(p) = key_problem {
        (false, p.clone())
    } else {
        match r.backend() {
            Backend::OpenAi => match (&r.key, &r.helper) {
                (Some(k), _) => (
                    true,
                    format!(
                        "KODACT_OPENAI_API_KEY ({}), sent as Authorization: Bearer{}",
                        crate::endpoint::mask(k),
                        quoted("KODACT_OPENAI_API_KEY")
                    ),
                ),
                (None, Some((_, setting, file))) => (
                    true,
                    format!(
                        "{setting}{} (not run; `kodact doctor --probe` runs it)",
                        file.as_ref().map(|f| format!(" in {}", f.display())).unwrap_or_default()
                    ),
                ),
                (None, None) if r.local => (true, "none (a server on this machine or network often needs none)".into()),
                (None, None) if r.others.is_empty() => {
                    (true, "none: requests carry no key. Set KODACT_OPENAI_API_KEY if this endpoint needs one".into())
                }
                (None, None) => (
                    false,
                    format!(
                        "none for this endpoint: KODACT_OPENAI_API_KEY is not set. {} {}, but {} never sent to an \
                         OpenAI-compatible endpoint; set KODACT_OPENAI_API_KEY to this endpoint's key",
                        crate::endpoint::and_list(&r.others),
                        if r.others.len() == 1 { "is set" } else { "are set" },
                        if r.others.len() == 1 { "it is" } else { "they are" },
                    ),
                ),
            },
            Backend::Gemini => match (&r.key, &r.helper) {
                (Some(k), _) => (
                    true,
                    format!("KODACT_GEMINI_API_KEY ({}){}", crate::endpoint::mask(k), quoted("KODACT_GEMINI_API_KEY")),
                ),
                (None, Some((_, setting, file))) => (
                    true,
                    format!(
                        "{setting}{} (not run; `kodact doctor --probe` runs it)",
                        file.as_ref().map(|f| format!(" in {}", f.display())).unwrap_or_default()
                    ),
                ),
                (None, None) if r.local => (true, "none (a server on this machine or network often needs none)".into()),
                (None, None) => (
                    !r.problems.iter().any(|p| p.starts_with("no key for")),
                    "none: set KODACT_GEMINI_API_KEY (Google AI Studio: https://aistudio.google.com/apikey)".into(),
                ),
            },
            Backend::Messages => {
                let mut parts = vec![];
                if let Some(k) = &r.key {
                    parts.push(format!(
                        "KODACT_API_KEY ({}), sent as x-api-key{}",
                        crate::endpoint::mask(k),
                        quoted("KODACT_API_KEY")
                    ));
                }
                if let Some(t) = &r.token {
                    parts.push(format!(
                        "KODACT_AUTH_TOKEN ({}), sent as Authorization: Bearer{}",
                        crate::endpoint::mask(t),
                        quoted("KODACT_AUTH_TOKEN")
                    ));
                }
                if parts.is_empty() {
                    if let Some((_, setting, file)) = &r.helper {
                        parts.push(format!(
                            "{setting}{} (not run; `kodact doctor --probe` runs it)",
                            file.as_ref().map(|f| format!(" in {}", f.display())).unwrap_or_default()
                        ));
                    }
                }
                if parts.is_empty() {
                    let mut d =
                        "missing: set KODACT_API_KEY (or KODACT_AUTH_TOKEN for a gateway that expects a bearer \
                                 token)"
                            .to_string();
                    if set("KODACT_OPENAI_API_KEY") {
                        d.push_str(". KODACT_OPENAI_API_KEY is set, but it is only used with KODACT_OPENAI_BASE_URL.");
                    }
                    (false, d)
                } else {
                    (true, parts.join(" and "))
                }
            }
        }
    };
    vec![
        Check { note: false, ok: true, name: "provider", detail: provider },
        Check { note: false, ok: url_ok, name: "endpoint", detail: url_detail },
        Check { note: false, ok: cred_ok, name: "credentials", detail: cred },
    ]
}

/// `kodact doctor --probe`: one request to the endpoint (its model list), with
/// the key helper run if there is one. 10 seconds at most.
pub async fn probe(cwd: &Path) -> Check {
    let settings = kodact_config::load_settings(&kodact_config::SettingsOptions::new(cwd));
    let provider = match crate::make_provider(&settings, &[]) {
        Ok(p) => p,
        Err(_) if !crate::endpoints::configured(&settings, &mut vec![]).is_empty() => {
            let detail =
                "not run for an endpoint of the session's own: none is set, and the named ones serve it".into();
            return Check { note: true, ok: true, name: "probe", detail };
        }
        Err(e) => return Check { note: false, ok: false, name: "probe", detail: format!("not run: {e}") },
    };
    let url = provider.base_url().unwrap_or_else(|| "the endpoint".into());
    let listed = tokio::time::timeout(std::time::Duration::from_secs(11), provider.probe()).await;
    match listed {
        Err(_) => {
            Check { note: false, ok: false, name: "probe", detail: format!("no answer from {url} within 10 seconds") }
        }
        Ok(None) => Check {
            note: false,
            ok: true,
            name: "probe",
            detail: "skipped: this provider has no model list to ask; the key is checked by the first request".into(),
        },
        Ok(Some(Ok(n))) => Check {
            note: false,
            ok: true,
            name: "probe",
            detail: format!("{url} answered the model list: the key works ({n} models listed)"),
        },
        Ok(Some(Err(kodact_api::ApiError::Http { status: 404, .. }))) => Check {
            note: false,
            ok: true,
            name: "probe",
            detail: format!(
                "{url} answered 404 for the model list: the endpoint is reachable but lists no models, so the key \
                 wasn't checked"
            ),
        },
        Ok(Some(Err(e))) => Check { note: false, ok: false, name: "probe", detail: e.describe() },
    }
}

/// Checks that need no session: settings files, credentials, tools on PATH, directories.
/// The OS sandbox for shell commands. None here is worth a note, not an `ok` (field test
/// 2026-12-14: "unavailable" was labelled ok); one that was asked for (KODACT_SANDBOX, or
/// `sandbox.mode` in settings) and can't be had is a failure, since commands then run unconfined.
fn sandbox_check(settings: &kodact_config::LoadedSettings) -> Check {
    use kodact_tools::sandbox::{backend, unavailable_reason, SandboxMode};
    let wanted = crate::env_nonempty("KODACT_SANDBOX")
        .or_else(|| settings.str("/sandbox/mode").map(str::to_string))
        .and_then(|m| SandboxMode::parse(&m).flatten());
    let (ok, note, detail) = match (backend(), wanted) {
        (Some(b), Some(m)) => (true, false, format!("{} via {b:?}: shell commands run confined", m.as_str())),
        (Some(b), None) => (true, false, format!("{b:?} available, off (use --sandbox workspace-write)")),
        (None, Some(m)) => (
            false,
            false,
            format!(
                "{} is set but no sandbox is available: {}. Shell commands ask for approval instead",
                m.as_str(),
                unavailable_reason()
            ),
        ),
        (None, None) => (true, true, format!("none available: {}", unavailable_reason())),
    };
    Check { ok, note, name: "sandbox", detail }
}

pub fn checks(cwd: &Path) -> Vec<Check> {
    let mut out = vec![];
    let settings = kodact_config::load_settings(&kodact_config::SettingsOptions::new(cwd));
    let slips = settings.misspelled();
    out.push(Check {
        note: settings.errors.is_empty() && !slips.is_empty(),
        ok: settings.errors.is_empty(),
        name: "settings",
        detail: format!(
            "{} loaded{}{}",
            crate::commands::count(settings.layers.len(), "layer", "layers"),
            if settings.errors.is_empty() {
                String::new()
            } else {
                format!("; invalid: {}", settings.errors.join("; "))
            },
            slips.iter().map(|s| format!("; {s}")).collect::<String>()
        ),
    });
    for note in kodact_api::numbers::unread_variables(&|k| std::env::var(k).ok()) {
        out.push(Check { note: false, ok: false, name: "variables", detail: note });
    }
    let named = crate::endpoints::checks(&settings);
    let mut own = endpoint_checks(&settings, &|k| std::env::var(k).ok());
    // The named endpoints alone are enough: a session needs no key of its own then.
    if named.iter().any(|c| c.ok) {
        for c in own.iter_mut().filter(|c| c.name == "credentials" && !c.ok) {
            (c.ok, c.note) = (true, true);
            c.detail.push_str("; the endpoints named in your settings serve the session");
        }
    }
    out.extend(own);
    out.extend(named);
    let git = which("git");
    out.push(Check {
        note: false,
        ok: git,
        name: "git",
        detail: if git { "found".into() } else { "not found: git status and worktrees are unavailable".into() },
    });
    out.push(shell_check(&settings));
    out.push(sandbox_check(&settings));
    out.push(Check {
        note: false,
        ok: true,
        name: "config dir",
        detail: kodact_config::short_path(&kodact_config::config_dir()),
    });
    out.push(state_dir_check(&kodact_config::state_dir()));
    out.push(mcp_check(&settings, cwd));
    out.push(memory_check(cwd));
    out
}

/// Sessions, history and checkpoints are written here: a directory that can't be written
/// means no `--continue` and no rewind, so it fails rather than warns.
fn state_dir_check(dir: &Path) -> Check {
    let probe = dir.join(format!(".doctor-{}", std::process::id()));
    let res = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&probe, b"ok"));
    let _ = std::fs::remove_file(&probe);
    let shown = kodact_config::short_path(dir);
    match res {
        Ok(()) => Check { note: false, ok: true, name: "state dir", detail: shown },
        Err(e) => Check {
            note: false,
            ok: false,
            name: "state dir",
            detail: format!("{shown} can't be written ({e}): sessions won't be saved"),
        },
    }
}

/// The MCP servers a session here would start, and any whose program isn't installed.
/// Nothing is started or connected: `/mcp` in a session shows live status.
fn mcp_check(settings: &kodact_config::LoadedSettings, cwd: &Path) -> Check {
    let r = kodact_mcp::resolve(settings, cwd, &[], false);
    let mut missing = vec![];
    for s in &r.servers {
        if let kodact_mcp::config::ServerConfig::Stdio { command, .. } = &s.config {
            let found = if command.contains('/') || command.contains('\\') {
                Path::new(command).exists() || cwd.join(command).exists()
            } else {
                which(command)
            };
            if !found {
                missing.push(format!("{}: `{command}` not found", s.name));
            }
        }
    }
    let waiting: Vec<&str> = r.skipped.iter().filter(|s| s.config.is_none()).map(|s| s.name.as_str()).collect();
    let pending = waiting.len();
    let names: Vec<&str> = r.servers.iter().map(|s| s.name.as_str()).collect();
    let mut detail = if names.is_empty() {
        "no servers configured".to_string()
    } else {
        format!("{} server(s): {}", names.len(), names.join(", "))
    };
    if pending > 0 {
        detail.push_str(&format!(", {pending} in .mcp.json waiting for approval: {}", waiting.join(", ")));
    }
    for w in r.warnings.iter().chain(&missing) {
        detail.push_str(&format!("; {w}"));
    }
    Check {
        note: pending > 0 && missing.is_empty(),
        ok: missing.is_empty() && r.warnings.is_empty(),
        name: "mcp",
        detail,
    }
}

/// The memory files a session here loads into every request, and their rough size in tokens.
fn memory_check(cwd: &Path) -> Check {
    let files = kodact_config::load_memory(cwd);
    let bytes: usize = files.iter().map(|f| f.content.len()).sum();
    let detail = if files.is_empty() {
        "no memory files".to_string()
    } else {
        let n = files.len();
        format!("{n} {}, about {} tokens sent with every request", if n == 1 { "file" } else { "files" }, bytes / 4)
    };
    Check { note: false, ok: true, name: "memory", detail }
}

impl Check {
    /// `ok`, `note` or `FAIL`, padded to one width.
    pub fn mark(&self) -> &'static str {
        match (self.ok, self.note) {
            (false, _) => "FAIL",
            (true, true) => "note",
            (true, false) => "ok  ",
        }
    }
}

/// Plain-text rendering: `ok   name  detail` / `FAIL name  detail`.
pub fn render(checks: &[Check]) -> String {
    checks.iter().map(|c| format!("{} {:<12} {}", c.mark(), c.name, c.detail)).collect::<Vec<_>>().join("\n")
}
