//! Pure formatting, tool-summary, and danger-classification helpers for the TUI.

use std::time::Instant;

use kodact_permissions::Suggestion;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use super::layout::diff_placeholder;
use super::text::Theme;

/// Under a tool call or a command: its result.
pub(super) const RESULT_MARK: &str = "  └ ";
/// Where a result's further lines start: under the text after [`RESULT_MARK`].
pub(super) const RESULT_INDENT: &str = "    ";

/// A notice's text as the rows it starts: lines that only continue the sentence before them
/// (a hard wrap in the source, a program's error output) are joined, so the screen wraps them
/// once at its own width. Before, each such line started a row of its own and the warning
/// wrapped raggedly (field test 2026-12-14). Blank lines, list items, indented lines and the
/// line after one ending in `:` still start rows.
pub fn reflow(text: &str) -> Vec<String> {
    let mut rows: Vec<String> = vec![];
    let mut joinable = false;
    for line in text.lines() {
        let t = line.trim_end();
        let numbered = t
            .split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.len() < 4 && n.chars().all(|c| c.is_ascii_digit()));
        let starts_row = t.is_empty()
            || t.starts_with([' ', '\t'])
            || ["- ", "* ", "• "].iter().any(|m| t.starts_with(m))
            || numbered;
        match rows.last_mut() {
            Some(last) if joinable && !starts_row => {
                last.push(' ');
                last.push_str(t);
            }
            _ => rows.push(t.to_string()),
        }
        joinable = !t.is_empty() && !t.ends_with(':') && !t.starts_with([' ', '\t']);
    }
    rows
}

/// naming the model and the endpoint) and a next step with the short technical
/// detail. `None` for anything else, which is shown as it is.
pub fn human_api_error(text: &str, model: &str, endpoint: &str) -> Option<(String, String)> {
    // A sub-agent's notice carries its name in front: "Investigate flaky test: API Error: …".
    let (agent, text) = match text.find(": API Error: ") {
        Some(i) if !text.starts_with("API Error: ") => (Some(&text[..i]), &text[i + 2..]),
        _ => (None, text),
    };
    let rest = text.strip_prefix("API Error: ")?;
    // "... Retrying in 6s (attempt 2)." stays as a tail on the headline.
    let (rest, retry) = match rest.find(". Retrying in ") {
        Some(i) => (&rest[..i], Some(rest[i + 2..].trim_end_matches('.').to_lowercase())),
        None => (rest, None),
    };
    let host_of = |url: &str| {
        let u = url.split("://").nth(1).unwrap_or(url);
        let u = u.rsplit('@').next().unwrap_or(u);
        u.split(['/', '?', ':']).next().unwrap_or(u).to_string()
    };
    let url = rest.split_whitespace().find(|w| w.starts_with("http://") || w.starts_with("https://"));
    let host = url.map(|u| host_of(u.trim_end_matches(':'))).filter(|h| !h.is_empty()).unwrap_or_else(|| {
        if endpoint.is_empty() {
            "the endpoint".to_string()
        } else {
            endpoint.to_string()
        }
    });
    let model = if model.is_empty() { "the model" } else { model };
    // The server's own message, from a JSON body when there is one.
    let body = rest.find('{').map(|i| &rest[i..]).unwrap_or("");
    let said = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            ["/detail", "/error/message", "/message", "/error"]
                .iter()
                .find_map(|p| v.pointer(p).and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_default();
    let status: Option<u16> =
        rest.strip_prefix("HTTP ").and_then(|r| r.split_whitespace().next()).and_then(|c| c.parse().ok());
    let lower = format!("{rest} {said}").to_lowercase();
    let detail = match (status, said.is_empty()) {
        (Some(c), false) => format!("HTTP {c}: {said}"),
        (Some(c), true) => format!("HTTP {c}"),
        (None, _) => rest.split(':').next().unwrap_or(rest).trim().to_string(),
    };
    let names_model = lower.contains("model not found")
        || lower.contains("does not exist")
        || lower.contains("unknown model")
        || (status == Some(404) && lower.contains("model"));
    let (head, next) = if names_model {
        (format!("{model} isn't available on {host}"), format!("/model to choose another · {detail}"))
    } else if status == Some(404) {
        // A 404 that says nothing of a model is as likely the address: a base URL with a
        // wrong path answers this way, and "/model" would send the person the wrong way.
        (
            format!("{host} has nothing at that address, or no model {model}"),
            format!("check KODACT_OPENAI_BASE_URL (it usually ends in /v1), or /model · {detail}"),
        )
    } else if matches!(status, Some(401) | Some(403)) {
        (format!("{host} didn't accept the key"), format!("check KODACT_OPENAI_API_KEY or KODACT_API_KEY · {detail}"))
    } else if status == Some(429) {
        // Only a failure still being retried says so; the last one says it is over.
        let next = if retry.is_some() {
            format!("KodAct waits and retries · {detail}")
        } else {
            format!("KodAct retried and it still refused: try again in a moment · {detail}")
        };
        (format!("{host} is limiting requests"), next)
    } else if status.is_some_and(|c| c >= 500) {
        // Still being retried, it says so; "try again" is for the last failure, after the retries.
        let next = if retry.is_some() {
            format!("KodAct waits and retries · {detail}")
        } else {
            format!("try again in a moment · {detail}")
        };
        (format!("{host} had an error"), next)
    } else if lower.contains("could not connect")
        || lower.contains("unreachable")
        || lower.contains("lookup address")
        || lower.contains("tls")
        || lower.contains("timed out")
        || lower.contains("error decoding")
    {
        (format!("Can't reach {host}"), format!("check the network and KODACT_OPENAI_BASE_URL · {detail}"))
    } else {
        let c = status?;
        let why = if said.is_empty() { format!("HTTP {c}") } else { said.clone() };
        (format!("{host} refused the request: {why}"), "/model or /status to check the setup".to_string())
    };
    let head = match retry {
        Some(r) => format!("{head} · {r}"),
        None => head,
    };
    let head = match agent {
        Some(a) => format!("{a} (sub-agent): {head}"),
        None => head,
    };
    Some((head, next))
}

/// `spans` with paths under `cwd` written from it (`src/calc.py`) and the home
/// folder as `~`, so a step's row shows what matters in the columns it has.
pub fn relative_spans(spans: Vec<Span<'static>>, cwd: &str) -> Vec<Span<'static>> {
    let cwd = cwd.trim_end_matches('/');
    let home = std::env::var("HOME").ok().filter(|h| h.len() > 1).map(|h| h.trim_end_matches('/').to_string());
    spans
        .into_iter()
        .map(|mut s| {
            let mut c = s.content.to_string();
            if cwd.len() > 1 && c.contains(&format!("{cwd}/")) {
                c = c.replace(&format!("{cwd}/"), "");
            }
            if let Some(h) = &home {
                if c.contains(&format!("{h}/")) {
                    c = c.replace(&format!("{h}/"), "~/");
                }
            }
            s.content = c.into();
            s
        })
        .collect()
}

/// A count of tokens in a few characters: `950`, `3.1k`, `1.2M`.
pub(super) fn short_count(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

/// `s` in at most `max` characters, cut with `…` after the last whole word that fits. A word is
/// cut only when keeping it whole would lose more than a fifth of the room: a failed agent's
/// reason read "retry in a momen" and "never describe its task as complet", cut mid-word with
/// no mark at all.
pub(super) fn fit_words(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep: String = s.chars().take(max.saturating_sub(1)).collect();
    let cut = match keep.rfind(char::is_whitespace) {
        Some(i) if keep[..i].chars().count() * 5 >= max * 4 => keep[..i].trim_end(),
        _ => keep.as_str(),
    };
    format!("{cut}…")
}

/// Lines a failed result shows from its end.
pub(super) const FAILURE_LINES: usize = 5;

/// A line of test-runner progress only (`....F.s`), which says nothing on its own.
pub(super) fn progress_only(l: &str) -> bool {
    let l = l.trim();
    !l.is_empty() && l.chars().all(|c| matches!(c, '.' | 'F' | 'E' | 's' | 'x' | 'X'))
}

/// A line that names an error, drawn in red in a failure's output.
pub(super) fn names_an_error(l: &str) -> bool {
    let lower = l.to_lowercase();
    ["error", "failed", "fail:", "panicked", "exception", "not found", "denied", "exit code", "traceback"]
        .iter()
        .any(|w| lower.contains(w))
}

/// How a tool call ended, for its row in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolEnd {
    Done,
    Failed,
    /// The turn ended before it did (interrupted).
    Stopped,
}

/// What a destructive command would do, in a few words, for the permission
/// question: removing files, rewriting history, wiping a disk or a table.
/// Files outside `cwd` (the project) are named as such.
/// The credentials a permission question would reach (`/root/.ssh/id_rsa`): the path a file
/// tool asks about, or a path a shell command names. Such a question is answered once at most.
pub fn secret_of(prompt: &kodact_engine::PermissionPrompt) -> Option<String> {
    let secret = |p: &str| {
        let home = std::env::var("HOME").unwrap_or_default();
        let p = match p.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
            _ => p.to_string(),
        };
        kodact_permissions::is_secret(std::path::Path::new(&p)).then_some(p)
    };
    if let Some(found) = prompt.blocked_path.as_deref().and_then(secret) {
        return Some(found);
    }
    let cmd = prompt.input["command"].as_str().filter(|_| prompt.tool_name == "Bash")?;
    cmd.split(|c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | '<' | '>' | '"' | '\'' | '(' | ')'))
        .filter(|w| w.contains('/') || w.starts_with('.') || w.starts_with('~'))
        .find_map(secret)
}

pub fn danger_of(tool: &str, input: &Value, cwd: &str) -> Option<String> {
    if tool != "Bash" {
        return None;
    }
    let cmd = input["command"].as_str()?;
    let words: Vec<&str> = cmd.split_whitespace().collect();
    let has = |w: &str| words.contains(&w);
    for (i, w) in words.iter().enumerate() {
        if *w == "rm" {
            let args: Vec<&str> =
                words[i + 1..].iter().take_while(|a| !matches!(**a, "&&" | ";" | "||" | "|")).copied().collect();
            let forced =
                args.iter().any(|a| a.starts_with('-') && (a.contains('r') || a.contains('R') || a.contains('f')));
            let paths: Vec<&str> = args.iter().filter(|a| !a.starts_with('-')).copied().collect();
            if forced || !paths.is_empty() {
                let cwd = cwd.trim_end_matches('/');
                let outside = |p: &str| {
                    let rooted = p.starts_with('~') || p.starts_with('/');
                    rooted && !p.starts_with(&format!("{cwd}/")) && p != cwd || p.starts_with("..")
                };
                let out: Vec<&str> = paths.iter().copied().filter(|p| outside(p)).collect();
                if !out.is_empty() && !cwd.is_empty() {
                    return Some(format!("deletes files outside the project: {}", out.join(" ")));
                }
                return Some(format!("deletes files: {}", paths.join(" ")).trim_end_matches(": ").to_string());
            }
        }
    }
    let lower = cmd.to_ascii_lowercase();
    let what = if has("git")
        && (lower.contains("reset --hard") || lower.contains("clean -f") || lower.contains("checkout -- "))
    {
        "discards uncommitted changes"
    } else if (has("git") && lower.contains("push") && (lower.contains("--force") || has("-f")))
        || kodact_permissions::split_compound(cmd).iter().any(|p| kodact_permissions::force_pushes(p))
    {
        "rewrites the remote branch"
    } else if kodact_permissions::split_compound(cmd).iter().any(|p| kodact_permissions::rewrites_git_history(p)) {
        "rewrites git history"
    } else if lower.contains("drop table") || lower.contains("drop database") || lower.contains("truncate table") {
        "deletes data"
    } else if has("mkfs") || words.iter().any(|w| w.starts_with("of=/dev/")) {
        "overwrites a disk"
    } else {
        return None;
    };
    Some(what.to_string())
}

/// Most diff lines shown under an edit; the rest are counted.
pub(super) const DIFF_LINES: usize = 16;

/// A line with nothing but spaces.
pub(super) fn blank(l: &Line) -> bool {
    l.spans.iter().all(|s| s.content.trim().is_empty())
}

/// A checklist row's status word (`ok`, `note`, `FAIL`) and its colour.
pub(super) fn check_mark(t: &Theme, line: &str) -> Option<(&'static str, Style)> {
    [("ok  ", t.success()), ("note", t.warning()), ("FAIL", t.error())]
        .into_iter()
        .find(|(m, _)| line.strip_prefix(m).is_some_and(|r| r.starts_with(' ')))
}

/// A tool result as a person reads it: without the `<tool_use_error>` tags that mark a
/// failed call for the model.
pub fn without_model_tags(text: &str) -> String {
    text.replace("<tool_use_error>", "").replace("</tool_use_error>", "")
}

/// How a tool result is shown: a one-line summary that says what happened
/// under its header (`120 lines`, `2 additions, 1 removal`), then, for edits,
/// the changed lines with their numbers; for commands, the first lines of output.
pub fn result_lines(
    t: &Theme,
    tool: &str,
    text: &str,
    is_error: bool,
    structured: Option<&Value>,
) -> Vec<Line<'static>> {
    let mark = || Span::styled(RESULT_MARK, t.hairline());
    let one = |s: String, st: Style| vec![Line::from(vec![mark(), Span::styled(s, st)])];
    let first_line =
        |text: &str| -> String { fit_words(text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), 160) };
    if is_error {
        // A failure shows its end, where the error is: the last lines, the ones that name
        // the error in red, the rest quiet; what came before is counted.
        let body: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty() && !progress_only(l)).collect();
        if body.is_empty() {
            return one("(no output)".into(), t.error());
        }
        let skip = body.len().saturating_sub(FAILURE_LINES);
        let mut out = vec![];
        if skip > 0 {
            out.push(Line::from(vec![mark(), Span::styled(format!("… {skip} earlier lines"), t.dim())]));
        }
        for l in &body[skip..] {
            let lead = if out.is_empty() { mark() } else { Span::raw(RESULT_INDENT) };
            let st = if names_an_error(l) { t.error() } else { t.dim() };
            out.push(Line::from(vec![lead, Span::styled(fit_words(l, 200), st)]));
        }
        return out;
    }
    match (tool, structured) {
        ("Read", Some(v)) if v["type"] == "text" => {
            let f = &v["file"];
            let n = f["numLines"].as_u64().unwrap_or(0);
            let total = f["totalLines"].as_u64().unwrap_or(n);
            let msg = if text.contains("is unchanged since you last read") {
                "Unchanged since the last read".to_string()
            } else if n < total {
                format!("{n} of {total} lines")
            } else {
                format!("{n} {}", if n == 1 { "line" } else { "lines" })
            };
            one(msg, t.dim())
        }
        ("Read", Some(v)) => one(format!("{} file", v["type"].as_str().unwrap_or("a")), t.dim()),
        ("TodoWrite", Some(v)) if v["newTodos"].is_array() => todo_checklist(t, &v["newTodos"]),
        ("Edit" | "MultiEdit" | "Write", Some(v)) if v.get("structuredPatch").is_some() => {
            let hunks = v["structuredPatch"].as_array().cloned().unwrap_or_default();
            let lines: Vec<String> = hunks
                .iter()
                .flat_map(|h| h["lines"].as_array().cloned().unwrap_or_default())
                .filter_map(|l| l.as_str().map(str::to_string))
                .collect();
            let added = lines.iter().filter(|l| l.starts_with('+')).count();
            let removed = lines.iter().filter(|l| l.starts_with('-')).count();
            if tool == "Write" && hunks.is_empty() {
                let n = v["content"].as_str().map(|c| c.lines().count()).unwrap_or(0);
                return one(format!("{}, a new file", kodact_core::commands::count(n, "line", "lines")), t.dim());
            }
            let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
            let mut out = one(format!("{}, {}", plural(added, "addition"), plural(removed, "removal")), t.dim());
            // The changes themselves are laid out when the transcript is, at its width:
            // side by side on a wide terminal, one column on a narrow one.
            out.push(diff_placeholder(t, v["filePath"].as_str().unwrap_or(""), &hunks));
            out
        }
        ("Bash", _) => {
            // A command that went well: its last lines, where the summary is, without
            // progress dots (`....`); what came before is counted.
            let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let body: Vec<&str> = all.iter().copied().filter(|l| !progress_only(l)).collect();
            let body = if body.is_empty() { all } else { body };
            if body.is_empty() {
                return one("(no output)".into(), t.dim());
            }
            let skip = body.len().saturating_sub(3);
            let mut out = vec![];
            if skip > 0 {
                out.push(Line::from(vec![mark(), Span::styled(format!("… {skip} earlier lines"), t.dim())]));
            }
            for l in &body[skip..] {
                let lead = if out.is_empty() { mark() } else { Span::raw(RESULT_INDENT) };
                let l = fit_words(l, 200);
                out.push(Line::from(vec![lead, Span::styled(l, t.dim())]));
            }
            out
        }
        // A skill's result is its instructions, for the model, under a line naming its folder:
        // the person reads that it loaded and how much.
        ("Skill", _) if text.starts_with("Base directory for this skill:") => {
            let n = text.lines().skip(1).filter(|l| !l.trim().is_empty()).count();
            one(
                format!("Loaded {}", kodact_core::commands::count(n, "line of instructions", "lines of instructions")),
                t.dim(),
            )
        }
        ("AskUserQuestion", Some(v)) if v["answers"].is_object() => {
            let answers = v["answers"].as_object().unwrap();
            if answers.len() == 1 {
                let (_, ans) = answers.iter().next().unwrap();
                let s = ans.as_str().map(str::to_string).unwrap_or_else(|| ans.to_string());
                return one(fit_words(&s, 200), t.dim());
            }
            answers
                .iter()
                .enumerate()
                .map(|(i, (q, ans))| {
                    let lead = if i == 0 { mark() } else { Span::raw(RESULT_INDENT) };
                    let a = ans.as_str().map(str::to_string).unwrap_or_else(|| ans.to_string());
                    let line = fit_words(&format!("{q} → {a}"), 200);
                    Line::from(vec![lead, Span::styled(line, t.dim())])
                })
                .collect()
        }
        _ => {
            let more = text.lines().count().saturating_sub(1);
            let more = if more > 0 { format!(" (+{more} lines)") } else { String::new() };
            one(format!("{}{more}", first_line(text)), t.dim())
        }
    }
}

/// The mark of the plan's task in progress in the transcript: a circle with its centre filled
/// (`◉`), still, as scrollback is, and one column wide, as the other marks are.
const TODO_ACTIVE_MARK: &str = "◉ ";

/// A TodoWrite call's plan, as a checklist under its header, every task in the plan's order:
/// - done ones with a green `✓` and their text struck through, as a Markdown task list shows
///   them;
/// - the one in progress with a still circle (`◉`), in rose and bold;
/// - the rest open `○`.
pub(super) fn todo_checklist(t: &Theme, todos: &Value) -> Vec<Line<'static>> {
    let items: Vec<&Value> = todos.as_array().map(|a| a.iter().collect()).unwrap_or_default();
    if items.is_empty() {
        return vec![Line::from(vec![Span::styled(RESULT_MARK, t.hairline()), Span::styled("No tasks", t.dim())])];
    }
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let lead = if i == 0 { Span::styled(RESULT_MARK, t.hairline()) } else { Span::raw(RESULT_INDENT) };
            let content = fit_words(item["content"].as_str().unwrap_or(""), 200);
            let (mark, mark_style, text_style) = match item["status"].as_str() {
                Some("completed") => ("✓ ", t.success(), t.dim().add_modifier(Modifier::CROSSED_OUT)),
                Some("in_progress") => (TODO_ACTIVE_MARK, t.accent(), t.accent().add_modifier(Modifier::BOLD)),
                _ => ("○ ", t.subtle(), Style::default()),
            };
            Line::from(vec![lead, Span::styled(mark, mark_style), Span::styled(content, text_style)])
        })
        .collect()
}

/// A tool call that has not answered yet.
#[derive(Debug, Clone)]
pub struct Running {
    pub id: String,
    /// The header without its dot, while it runs: `Running cargo test`.
    pub header: Vec<Span<'static>>,
    /// The call, for the header once it is done: `Ran cargo test`.
    pub name: String,
    pub input: Value,
    pub since: Instant,
    /// A sub-agent's latest step (`Reading src/lib.rs`) and how many it has taken.
    pub step: Option<String>,
    pub steps: usize,
    /// Every step a sub-agent has taken, in words, for its tree.
    pub trail: Vec<String>,
}

/// What a tool call does, as a verb: past tense once it is done (`Ran`,
/// `Edited`), present while it runs (`Running`, `Editing`).
pub fn tool_verb(name: &str, done: bool) -> &'static str {
    let (past, now) = match name {
        "Bash" | "BashOutput" => ("Ran", "Running"),
        "Read" | "NotebookRead" => ("Read", "Reading"),
        "Edit" | "MultiEdit" | "NotebookEdit" => ("Edited", "Editing"),
        "Write" => ("Wrote", "Writing"),
        "Grep" => ("Searched", "Searching"),
        "Glob" | "LS" => ("Listed", "Listing"),
        "WebFetch" => ("Fetched", "Fetching"),
        "WebSearch" => ("Searched the web", "Searching the web"),
        "Task" => ("Delegated", "Delegating"),
        "TodoWrite" => ("Updated the plan", "Updating the plan"),
        "AskUserQuestion" => ("Asked", "Asking"),
        "EnterPlanMode" => ("Entered plan mode", "Entering plan mode"),
        "ExitPlanMode" => ("Presented the plan", "Presenting the plan"),
        "EnterWorktree" => ("Entered a worktree", "Entering a worktree"),
        "ExitWorktree" => ("Left the worktree", "Leaving the worktree"),
        "Skill" => ("Used skill", "Using skill"),
        _ => ("Called", "Calling"),
    };
    if done {
        past
    } else {
        now
    }
}

/// A tool's name as people read it: `mcp__jira__add_comment` is `jira.add_comment`.
pub fn tool_display_name(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|r| r.split_once("__")) {
        Some((server, tool)) => format!("{server}.{tool}"),
        None => name.to_string(),
    }
}

/// The colour of a tool call's verb, by the kind of step it is, as the session log tags them:
/// reading and searching blue, changing files green, running commands yellow, the plan
/// lavender; anything else bold in the text's colour.
pub fn verb_tone(t: &Theme, name: &str) -> Style {
    let role = match name {
        "Read" | "NotebookRead" | "Grep" | "Glob" | "LS" | "WebFetch" | "WebSearch" => Some(super::palette::INFO),
        "Edit" | "MultiEdit" | "NotebookEdit" | "Write" => Some(super::palette::SUCCESS),
        "Bash" | "BashOutput" => Some(super::palette::WARNING),
        "TodoWrite" | "EnterPlanMode" | "ExitPlanMode" => Some(super::palette::MAIN),
        _ => None,
    };
    match role {
        Some(r) if t.color => t.role(r).add_modifier(Modifier::BOLD),
        _ => t.bold(),
    }
}

/// A tool call's header: a verb in the colour of its kind of step, then what it works on: a
/// path or a command as written, an outside tool by its name in blue.
pub fn tool_header(t: &Theme, name: &str, input: &Value, done: bool) -> Vec<Span<'static>> {
    // A command with a description reads as its purpose; the command itself follows
    // on its own line (`$ cargo test`), as a terminal would show it.
    if let Some(d) = shell_description(name, input) {
        return vec![Span::styled(d, verb_tone(t, name))];
    }
    let arg = summarize(name, input);
    let mut spans = vec![Span::styled(tool_verb(name, done).to_string(), verb_tone(t, name))];
    let builtin = tool_verb(name, true) != "Called";
    if !builtin {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(tool_display_name(name), t.info()));
    }
    if arg.is_empty() {
        return spans;
    }
    spans.push(Span::raw(" "));
    match name {
        "Bash" => spans.push(Span::raw(arg)),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "LS" | "Glob" | "Grep" | "WebFetch" => {
            spans.push(Span::raw(arg));
        }
        _ => spans.push(Span::styled(arg, t.dim())),
    }
    spans
}

/// The width from which the full screen can show the sidebar.
pub const SIDEBAR_MIN_COLS: u16 = 140;

/// A TodoWrite call's items: (status, content).
pub fn todo_items(input: &Value) -> Vec<(String, String)> {
    input["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            (t["status"].as_str().unwrap_or("pending").to_string(), t["content"].as_str().unwrap_or("").to_string())
        })
        .filter(|(_, c)| !c.trim().is_empty())
        .collect()
}

/// A TodoWrite call's task in progress, as the spinner says it: its `activeForm`, else its
/// content; `None` when no task is in progress.
pub fn active_task(input: &Value) -> Option<String> {
    let task = input["todos"].as_array()?.iter().find(|t| t["status"] == "in_progress")?;
    [&task["activeForm"], &task["content"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_string)
}

/// The skill a tool call uses, if it is a `Skill` call: `{"skill": "simplify"}` → `simplify`.
pub fn skill_of(name: &str, input: &Value) -> Option<String> {
    let skill = input.get("skill").and_then(Value::as_str).filter(|_| name == "Skill")?;
    Some(skill.trim_start_matches('/').to_string())
}

/// The model a sub-agent runs on, for its badge: the model, the endpoint it went to, and the
/// model the call asked for when that one couldn't be served (`sonnet` on a gateway without it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RanOn {
    pub model: String,
    pub endpoint: Option<String>,
    pub asked_for: Option<String>,
}

/// Whether two names are the same model: as written (case aside), or once each alias is
/// resolved (`haiku` and `claude-haiku-4-5`), so a result that names the model by the alias
/// it was asked by never reads as a switch.
pub fn same_model(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim()) || kodact_api::resolve_model(a) == kodact_api::resolve_model(b)
}

impl RanOn {
    /// While it runs: the model its call asks for, when it isn't the session's own.
    pub fn asked(input: &Value, session_model: &str) -> Option<RanOn> {
        let asked = input.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty())?;
        let model = kodact_api::resolve_model(asked);
        (!same_model(asked, session_model)).then_some(RanOn { model, endpoint: None, asked_for: None })
    }

    /// Once done: what its result says it ran on (`model`, `endpoint`). Shown when that isn't the
    /// session's own model, or the model asked for couldn't be served.
    pub fn from_result(input: &Value, result: &Value, session_model: &str) -> Option<RanOn> {
        let model = result.get("model").and_then(Value::as_str)?.to_string();
        let endpoint = result.get("endpoint").and_then(Value::as_str).map(str::to_string);
        let asked = input.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty());
        let asked_for = asked.filter(|a| !same_model(a, &model)).map(str::to_string);
        (!same_model(&model, session_model) || asked_for.is_some()).then_some(RanOn { model, endpoint, asked_for })
    }
}

/// A sub-agent's model badge, after its description: `◆ kgpt-reasoning-text · work` in violet,
/// or `◆ sonnet → deep-thinking` in amber when the model asked for couldn't be served. The
/// diamond and the words carry it without colour.
pub fn model_badge(t: &Theme, ran: &RanOn) -> Vec<Span<'static>> {
    let (mark, words, st) = match &ran.asked_for {
        Some(asked) => ("◆ ", format!("{asked} → {}", ran.model), t.warning()),
        None => ("◆ ", ran.model.clone(), t.violet()),
    };
    // In brackets, as the dashboard sets a value: `[ ◆ haiku · work ]`.
    let mut spans = vec![Span::styled("  [ ", t.subtle()), Span::styled(mark, st), Span::styled(words, st)];
    if let Some(e) = &ran.endpoint {
        spans.push(Span::styled(format!(" · {e}"), t.subtle()));
    }
    spans.push(Span::styled(" ]", t.subtle()));
    spans
}

/// A sub-agent tool: the call that runs another agent.
pub fn is_agent_tool(name: &str) -> bool {
    matches!(name, "Task" | "Agent")
}

/// A sub-agent's steps as a small tree under its row. While it runs, the last three;
/// once done, the first, how many more, and the last two.
pub fn agent_tree(t: &Theme, trail: &[String], running: bool) -> Vec<Line<'static>> {
    let rows: Vec<String> = if running {
        trail[trail.len().saturating_sub(3)..].to_vec()
    } else if trail.len() <= 4 {
        trail.to_vec()
    } else {
        let more = trail.len() - 3;
        vec![trail[0].clone(), format!("… {more} more"), trail[trail.len() - 2].clone(), trail[trail.len() - 1].clone()]
    };
    let n = rows.len();
    rows.into_iter()
        .enumerate()
        .map(|(i, r)| {
            let branch = if i + 1 == n { "└─ " } else { "├─ " };
            let st = if r.starts_with('…') { t.subtle() } else { t.dim() };
            Line::from(vec![Span::raw("  "), Span::styled(branch, t.hairline()), Span::styled(fit_words(&r, 120), st)])
        })
        .collect()
}

/// The command a shell step runs, when this style draws it in a box (every style but
/// the plain ones).
pub fn shell_box(look: super::look::Look, name: &str, input: &Value) -> Option<String> {
    if look.plain_steps() || !matches!(name, "Bash" | "PowerShell") {
        return None;
    }
    input["command"].as_str().filter(|c| !c.trim().is_empty()).map(str::to_string)
}

/// A duration as a step shows it: `0.4s`, `6.2s`, `1m 05s`.
pub fn seconds(d: std::time::Duration) -> String {
    let s = d.as_secs_f64();
    if s < 60.0 {
        format!("{s:.1}s")
    } else {
        format!("{}m {:02}s", d.as_secs() / 60, d.as_secs() % 60)
    }
}

/// A shell command's description, when the model gave one: what the command is for.
pub fn shell_description(name: &str, input: &Value) -> Option<String> {
    if !matches!(name, "Bash" | "PowerShell") {
        return None;
    }
    let d = input["description"].as_str()?.lines().next()?.trim();
    (!d.is_empty() && input["command"].as_str().is_some_and(|c| !c.trim().is_empty())).then(|| fit_words(d, 100))
}

/// The line under a described command's header: `$ cargo test -q`, in the code colour.
pub fn shell_command_line(t: &Theme, input: &Value) -> Line<'static> {
    let cmd = input["command"].as_str().unwrap_or("");
    let first = cmd.lines().next().unwrap_or("").trim_end();
    let more = if cmd.lines().nth(1).is_some() { " …" } else { "" };
    let shown: String = first.chars().take(160).collect();
    let cut = if first.chars().count() > 160 { "…" } else { "" };
    Line::from(vec![
        Span::raw("  "),
        Span::styled("$ ", t.subtle()),
        Span::styled(format!("{shown}{cut}{more}"), t.role(super::palette::CODE_TEXT)),
    ])
}

/// The main argument of a tool call, for one line.
pub fn summarize(tool: &str, input: &Value) -> String {
    let key = match tool {
        "Bash" => "command",
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => "file_path",
        "Glob" | "Grep" => "pattern",
        "LS" => "path",
        "WebFetch" => "url",
        "WebSearch" => "query",
        "Task" => "description",
        "Skill" => "skill",
        _ => "",
    };
    let v = input.get(key).and_then(Value::as_str).map(str::to_string).or_else(|| match tool {
        "TodoWrite" => input["todos"].as_array().map(|a| {
            let done = a.iter().filter(|t| t["status"] == "completed").count();
            format!("{done} of {} done", a.len())
        }),
        "AskUserQuestion" => kodact_tools::builtin::parse_questions(input).ok().and_then(|qs| {
            let first = qs.first()?;
            Some(if qs.len() == 1 {
                first.question.clone()
            } else {
                format!("{} (+{} more)", first.question, qs.len() - 1)
            })
        }),
        "EnterPlanMode" | "ExitPlanMode" => Some(String::new()),
        _ => input.as_object().and_then(|o| o.values().find_map(Value::as_str).map(str::to_string)),
    });
    let v = v.unwrap_or_default();
    let one = v.lines().next().unwrap_or("");
    if one.chars().count() > 100 {
        format!("{}…", one.chars().take(100).collect::<String>())
    } else {
        one.to_string()
    }
}

/// The label of the "always" option for a permission suggestion.
pub(super) fn rule_text(s: &Suggestion) -> Option<String> {
    match s {
        Suggestion::AddRules { rules, .. } => {
            Some(format!("Always allow {}", rules.iter().map(|r| r.to_rule_string()).collect::<Vec<_>>().join(", ")))
        }
        Suggestion::AddDirectories { directories, .. } => {
            Some(format!("Allow {} for this session", directories.join(", ")))
        }
        Suggestion::SetMode { mode, .. } if mode == "acceptEdits" => Some("Yes, and switch to Auto (shift+tab)".into()),
        Suggestion::SetMode { mode, .. } => Some(format!("Allow, and switch to {mode} mode")),
    }
}

/// What an edit would change, for the permission dialog: removed lines as
/// `  - `, added lines as `  + ` (the dialog colours them), a few of each.
pub(super) fn edit_preview(tool: &str, input: &Value) -> Vec<String> {
    const MAX: usize = 200;
    let side = |text: &str, sign: char| -> Vec<String> {
        let lines: Vec<&str> = text.lines().collect();
        let mut out: Vec<String> = lines.iter().take(MAX).map(|l| format!("  {sign} {l}")).collect();
        if lines.len() > MAX {
            out.push(format!("    … {} more lines", lines.len() - MAX));
        }
        out
    };
    match tool {
        "Edit" => {
            let mut v = side(input["old_string"].as_str().unwrap_or(""), '-');
            v.extend(side(input["new_string"].as_str().unwrap_or(""), '+'));
            v
        }
        "MultiEdit" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .take(20)
            .flat_map(|e| {
                let mut v = side(e["old_string"].as_str().unwrap_or(""), '-');
                v.extend(side(e["new_string"].as_str().unwrap_or(""), '+'));
                v
            })
            .collect(),
        "Write" => side(input["content"].as_str().unwrap_or(""), '+'),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::fit_words;
    use super::{same_model, RanOn};
    use serde_json::json;

    /// A sub-agent asked for `haiku` whose result names it `haiku` (or its full id) ran where it
    /// was asked: no `haiku → haiku`. One that ran elsewhere still says so.
    #[test]
    fn an_alias_and_its_model_are_the_same_model() {
        assert!(same_model("haiku", "haiku") && same_model("haiku", "claude-haiku-4-5"));
        assert!(same_model("Opus", "opus") && !same_model("sonnet", "deep-thinking"));
        let asked = json!({"model": "haiku"});
        let as_alias = RanOn::from_result(&asked, &json!({"model": "haiku"}), "deep-thinking").unwrap();
        assert_eq!(as_alias.asked_for, None, "the badge names the model alone");
        let as_id = RanOn::from_result(&asked, &json!({"model": "claude-haiku-4-5"}), "deep-thinking").unwrap();
        assert_eq!(as_id.asked_for, None);
        let elsewhere = RanOn::from_result(&asked, &json!({"model": "deep-thinking"}), "deep-thinking").unwrap();
        assert_eq!(elsewhere.asked_for.as_deref(), Some("haiku"), "asked for haiku, ran on deep-thinking");
        // The session's own model, named by its alias: no badge at all.
        assert!(RanOn::from_result(&json!({}), &json!({"model": "opus"}), "claude-opus-5-5").is_none());
        assert!(RanOn::asked(&json!({"model": "opus"}), "claude-opus-5-5").is_none());
    }

    /// A long line is cut after its last whole word, with `…`; a word is cut only when keeping it
    /// whole would lose more than a fifth of the room.
    #[test]
    fn long_lines_are_cut_after_a_whole_word() {
        let s = "The API failed on its side: retry in a moment and then again";
        assert_eq!(fit_words(s, 40), "The API failed on its side: retry in a…");
        assert!(fit_words(s, 40).chars().count() <= 40);
        assert_eq!(fit_words("abcdefghij", 6), "abcde…", "one long word is cut inside");
        assert_eq!(fit_words("short", 10), "short");
    }
}

#[cfg(test)]
mod reflow_tests {
    use super::reflow;

    #[test]
    fn a_hard_wrapped_notice_becomes_one_row_and_its_structure_stays() {
        let text = "could not read the plugin\nmanifest at the usual place\n\nTried:\n  ./plugin.json\n- one\n- two";
        assert_eq!(
            reflow(text),
            [
                "could not read the plugin manifest at the usual place",
                "",
                "Tried:",
                "  ./plugin.json",
                "- one",
                "- two"
            ]
        );
    }
}
