//! `kodact sessions ...`: browse saved sessions with no session running, for scripts and
//! IDEs. `--json` prints one JSON value; without it, lines for a person.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kodact_session::{SessionStore, SessionSummary};
use serde_json::{json, Value};

use crate::args::SessionsAction;
use crate::exit;

/// The longest title `rename` keeps, in characters.
const MAX_TITLE: usize = 200;

fn millis(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// One session as an IDE lists it (the SDK's `SDKSessionInfo` fields).
fn info(s: &SessionSummary) -> Value {
    let meta = std::fs::metadata(&s.path).ok();
    let summary = s.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| {
        if s.first_prompt.is_empty() {
            "(no prompt)".to_string()
        } else {
            s.first_prompt.clone()
        }
    });
    let mut v = json!({
        "sessionId": s.session_id,
        "summary": summary,
        "lastModified": millis(s.modified),
        "fileSize": meta.as_ref().map(|m| m.len()),
        "cwd": s.cwd,
        "messageCount": s.message_count,
    });
    if let Some(t) = &s.title {
        v["customTitle"] = json!(t);
    }
    if !s.first_prompt.is_empty() {
        v["firstPrompt"] = json!(s.first_prompt);
    }
    if let Some(b) = &s.git_branch {
        v["gitBranch"] = json!(b);
    }
    if let Some(c) = meta.and_then(|m| m.created().ok()) {
        v["createdAt"] = json!(millis(c));
    }
    v
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// A session's id and transcript: by id in any project, or as `--resume` takes it, by name or the
/// start of its id in this one. `Err` is the message for the person.
fn find(store: &SessionStore, id: &str) -> Result<(String, PathBuf), String> {
    if let Ok(path) = store.find(id) {
        return Ok((id.to_string(), path));
    }
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let named = store.find_named(&canonical(&here), id).map(|s| (s.session_id, s.path));
    named.ok_or_else(|| format!("No saved session {id:?} here; `kodact sessions list` shows them"))
}

/// The longest prompt `sessions list` shows, in characters.
const LIST_PROMPT: usize = 100;

/// A title or first prompt on one line: `sessions list` printed a multi-line prompt across
/// several lines, so its rows no longer started with their ids (field test 2026-12-14).
fn list_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return "(no prompt)".into();
    }
    if flat.chars().count() <= LIST_PROMPT {
        return flat;
    }
    let cut: String = flat.chars().take(LIST_PROMPT - 1).collect();
    format!("{}…", cut.trim_end())
}

fn run(action: SessionsAction) -> Result<(Value, String), String> {
    let store = SessionStore::default_store();
    match action {
        SessionsAction::List { cwd, .. } => {
            let cwd = match cwd {
                Some(c) => canonical(&c),
                None => canonical(&std::env::current_dir().map_err(|e| e.to_string())?),
            };
            let list = store.list(&cwd);
            let text = list
                .iter()
                // When and how long, so two sessions that began with the same prompt are told apart.
                .map(|s| {
                    let when = chrono::DateTime::<chrono::Local>::from(s.modified).format("%Y-%m-%d %H:%M");
                    let n = s.message_count;
                    let msgs = format!("{n} message{}", if n == 1 { "" } else { "s" });
                    let title = list_line(s.title.as_deref().unwrap_or(&s.first_prompt));
                    format!("{}  {when}  {msgs:>12}  {title}", s.session_id)
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok((json!(list.iter().map(info).collect::<Vec<_>>()), text))
        }
        SessionsAction::Show { id, .. } => {
            let rows = kodact_session::chain_rows(&find(&store, &id)?.1).map_err(|e| e.to_string())?;
            let text = rows
                .iter()
                .filter(|r| matches!(r["type"].as_str(), Some("user" | "assistant")))
                .map(|r| format!("{}: {}", r["type"].as_str().unwrap_or(""), r["message"]["content"]))
                .collect::<Vec<_>>()
                .join("\n");
            Ok((json!(rows), text))
        }
        SessionsAction::Rename { id, title, .. } => {
            let title: String =
                title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TITLE).collect();
            if title.is_empty() {
                return Err("The title is empty".into());
            }
            let (id, path) = find(&store, &id)?;
            kodact_session::append_title(&path, &id, &title).map_err(|e| e.to_string())?;
            Ok((json!({"sessionId": id, "title": title}), format!("Renamed {id}: {title}")))
        }
        SessionsAction::Fork { id, at, title, .. } => {
            let (id, path) = find(&store, &id)?;
            let loaded = kodact_session::LoadedSession::load(&path, at.as_deref()).map_err(|e| match e {
                kodact_session::SessionError::NotFound(m) => format!("No {m} in session {id}"),
                e => e.to_string(),
            })?;
            let new_id = kodact_types::new_uuid();
            let t = kodact_session::Transcript::create(&store, &loaded.cwd, &new_id, None, true)
                .map_err(|e| e.to_string())?;
            t.write_fork_of(&loaded);
            if let Some(title) =
                title.map(|t| t.trim().chars().take(MAX_TITLE).collect::<String>()).filter(|t| !t.is_empty())
            {
                t.set_title(&title);
            }
            // The fork keeps the checkpoints of the prompts it copied, as `--fork-session` does.
            let history = kodact_session::kodact_home().join("file-history");
            kodact_session::copy_history(&history.join(&id), &history.join(&new_id));
            Ok((json!({"sessionId": new_id}), new_id))
        }
        SessionsAction::Subagent { id, agent_id, .. } => {
            let (id, _) = find(&store, &id)?;
            let agents = SessionStore::new(store.root.join("agents").join(&id));
            let path = agents.find(&agent_id).map_err(|_| format!("No agent {agent_id} in session {id}"))?;
            let rows = kodact_session::chain_rows(&path).map_err(|e| e.to_string())?;
            let n = rows.len();
            Ok((json!(rows), format!("{n} rows")))
        }
    }
}

fn wants_json(a: &SessionsAction) -> bool {
    match a {
        SessionsAction::List { json, .. }
        | SessionsAction::Show { json, .. }
        | SessionsAction::Rename { json, .. }
        | SessionsAction::Fork { json, .. }
        | SessionsAction::Subagent { json, .. } => *json,
    }
}

pub fn run_sessions(action: SessionsAction) -> i32 {
    let as_json = wants_json(&action);
    match run(action) {
        Ok((v, text)) => {
            if as_json {
                println!("{v}");
            } else if !text.is_empty() {
                println!("{text}");
            }
            exit::OK
        }
        Err(e) => {
            eprintln!("Error: {e}");
            exit::FAILED
        }
    }
}
