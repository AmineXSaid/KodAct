//! The agents board: while a turn fans out to two or more sub-agents, the live region shows them
//! as lanes, one boxed lane per kind of agent (docs/TUI.md, "The agents board").
//!
//! A lane reads left to right: the kind, and the model it runs on when that isn't the session's
//! own; a block per agent (filled in the
//! kind's colour when done, a spinner while it works, red when it failed); a bar of how far the
//! lane has got; under the bar, how many agents finished and what the latest
//! one is doing or found. The lane's edge is the kind's colour while its agents work, sage when
//! all are done, vermilion when one failed. Without colour the blocks are `[✓]`, `[⠋]`, `[✗]`, and
//! the bar's weights and every state's word still tell them apart.

use std::time::Instant;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::app::{AgentState, App, LogTone};
use super::palette;
use super::render::{fit, is_agent};
use super::sidebar::{pane_bottom, pane_row, pane_top, Edge, PaneState};
use super::text::{width as text_width, Theme};

/// One sub-agent as the board and the sidebar show it: from its record or, before it has one,
/// from its call.
pub(super) struct Instance {
    pub kind: String,
    pub asked: String,
    pub state: AgentState,
    pub since: Instant,
    pub steps: usize,
    pub step: Option<String>,
    pub trail: Vec<String>,
    pub model: String,
    /// Its task list, done of total, when it keeps one.
    pub todos: Option<(usize, usize)>,
    pub report: String,
    /// The tokens it has read so far.
    pub read_tokens: u64,
    /// The plan's step in progress when it was sent.
    pub plan_step: Option<String>,
}

/// The sub-agents of the latest turn, and any started before it that still run (a background
/// subtask), in the order they started.
pub(super) fn instances(app: &App) -> Vec<Instance> {
    instances_from(app, app.agents_from)
}

/// The sub-agents from the `from`th of the session's log on (0: all of them), and any started
/// before that still run, in the order they started.
pub(super) fn instances_from(app: &App, from: usize) -> Vec<Instance> {
    let from = from.min(app.agent_log.len());
    let mut out = vec![];
    for (i, a) in app.agent_log.iter().enumerate() {
        if i < from && a.state != AgentState::Running {
            continue;
        }
        let run = app.running.iter().find(|r| r.id == a.id);
        out.push(Instance {
            kind: a.agent_type.clone(),
            asked: a.description.clone(),
            state: a.state,
            since: run.map(|r| r.since).unwrap_or(a.started),
            steps: super::manager::steps(app, a),
            step: run.and_then(|r| r.step.clone()),
            trail: match run {
                Some(r) if r.trail.len() >= a.trail.len() => r.trail.clone(),
                _ => a.trail.clone(),
            },
            model: a.model.clone().or_else(|| a.asked_model.clone()).unwrap_or_else(|| app.status.model.clone()),
            todos: a.todos,
            report: a.report.clone(),
            read_tokens: a.read_tokens,
            plan_step: a.plan_step.clone(),
        });
    }
    // A call the log hasn't recorded (yet): drawn from the call itself.
    for r in app.running.iter().filter(|r| is_agent(&r.name) && !app.agent_log.iter().any(|a| a.id == r.id)) {
        let s = |k: &str| r.input.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|v| !v.is_empty());
        out.push(Instance {
            kind: s("subagent_type").unwrap_or("general-purpose").to_string(),
            asked: s("description").unwrap_or("(no description)").to_string(),
            state: AgentState::Running,
            since: r.since,
            steps: r.steps,
            step: r.step.clone(),
            trail: r.trail.clone(),
            model: s("model").map(str::to_string).unwrap_or_else(|| app.status.model.clone()),
            todos: None,
            report: String::new(),
            read_tokens: 0,
            plan_step: None,
        });
    }
    out
}

/// The agents by kind, the kinds in the order they first ran.
pub(super) fn lanes(all: &[Instance]) -> Vec<(&str, Vec<&Instance>)> {
    let mut out: Vec<(&str, Vec<&Instance>)> = vec![];
    for i in all {
        match out.iter_mut().find(|(k, _)| *k == i.kind) {
            Some((_, v)) => v.push(i),
            None => out.push((&i.kind, vec![i])),
        }
    }
    out
}

/// The board shows while a turn runs that has sent work to two or more agents, unless `/manager`
/// is open (it shows them already).
pub fn shown(app: &App) -> bool {
    app.busy && app.manager().is_none() && instances(app).len() >= 2
}

/// The spinner of an agent at work.
const SPIN: [&str; 10] = kodact_core::glyphs::SPINNER;
const SPIN_MS: u128 = 90;
/// Below this width inside a lane, the bar and the status go under the blocks.
const WIDE: usize = 64;

/// The ink on a filled block: dark on a dark page, white on paper.
fn ink(t: &Theme) -> Color {
    if t.light {
        Color::White
    } else {
        Color::Rgb(0x14, 0x0d, 0x10)
    }
}

/// An agent's block, three columns: filled with its state, its mark inside.
fn block(t: &Theme, hue: palette::Role, i: &Instance, now: Instant) -> Span<'static> {
    let spin = SPIN[(now.saturating_duration_since(i.since).as_millis() / SPIN_MS) as usize % SPIN.len()];
    let mark = match i.state {
        AgentState::Running => spin,
        AgentState::Done => "✓",
        AgentState::Failed => "✗",
        AgentState::Stopped => "■",
    };
    if !t.color {
        return Span::raw(format!("[{mark}]"));
    }
    let surface = palette::PROMPT_BG.color(t.depth, t.light);
    let style = match i.state {
        AgentState::Running => Style::default().bg(surface).fg(hue.color(t.depth, t.light)),
        AgentState::Done => Style::default().bg(hue.color(t.depth, t.light)).fg(ink(t)),
        AgentState::Failed => Style::default().bg(palette::DANGER.color(t.depth, t.light)).fg(ink(t)),
        AgentState::Stopped => Style::default().bg(surface).fg(palette::SUBTLE.color(t.depth, t.light)),
    };
    Span::styled(format!(" {mark} "), style.add_modifier(Modifier::BOLD))
}

/// `spans` cut or padded to exactly `w` columns.
fn exact(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let mut out = vec![];
    let mut used = 0;
    for s in spans {
        if used >= w {
            break;
        }
        let sw = text_width(&s.content);
        if used + sw <= w {
            used += sw;
            out.push(s);
        } else {
            let cut = fit(&s.content, w - used);
            used += text_width(&cut);
            out.push(Span::styled(cut, s.style));
        }
    }
    if used < w {
        out.push(Span::raw(" ".repeat(w - used)));
    }
    out
}

/// How far a lane has got, 0 to 100: a finished agent counts whole, one at work by its task list.
fn progress(lane: &[&Instance]) -> u8 {
    let got: f64 = lane
        .iter()
        .map(|i| match (i.state, i.todos) {
            (AgentState::Running, Some((d, n))) if n > 0 => d as f64 / n as f64,
            (AgentState::Running, _) => 0.0,
            _ => 1.0,
        })
        .sum();
    (got * 100.0 / lane.len().max(1) as f64).round().min(100.0) as u8
}

/// A bar `cells` wide: solid in `tone` for what is done, on a solid track in the hairline's tone
/// (a light shade without colour, so the two still differ).
pub(super) fn bar(t: &Theme, pct: u8, cells: usize, tone: Style) -> Vec<Span<'static>> {
    let lit = (pct as usize * cells + 50) / 100;
    let track = if t.color {
        Span::styled("█".repeat(cells - lit), t.hairline())
    } else {
        Span::raw("░".repeat(cells - lit))
    };
    vec![Span::styled("█".repeat(lit), tone), track]
}

/// One lane's rows, `inner` columns wide (inside its edge), and the edge's style.
fn lane_rows(
    app: &App,
    kind: &str,
    lane: &[&Instance],
    inner: usize,
    name_w: usize,
    now: Instant,
) -> (Vec<Vec<Span<'static>>>, Style) {
    let t = app.theme;
    let hue = app.agent_hue(kind);
    let tone = t.role(hue);
    let of = |s: AgentState| lane.iter().filter(|i| i.state == s).count();
    let (running, failed, done) = (of(AgentState::Running), of(AgentState::Failed), of(AgentState::Done));
    let finished = lane.len() - running;
    let edge = match (t.color, running, failed, done) {
        (false, ..) => Style::default(),
        (true, r, ..) if r > 0 => tone,
        (true, _, f, _) if f > 0 => t.error(),
        (true, _, _, d) if d > 0 => t.success(),
        _ => t.hairline(),
    };
    // The models the lane's agents run on: one, or the first and how many more.
    let mut models: Vec<&str> = vec![];
    for i in lane {
        if !models.contains(&i.model.as_str()) {
            models.push(&i.model);
        }
    }
    // The session's own model goes unsaid: the status line names it, and every lane repeating
    // it said nothing. A lane on another model says which.
    let model = match models.as_slice() {
        [] => String::new(),
        [m] if super::format::same_model(m, &app.status.model) => String::new(),
        [m] => m.to_string(),
        [m, rest @ ..] => format!("{m} +{}", rest.len()),
    };
    // What the lane says under its bar.
    let latest_line = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    let status: Vec<Span<'static>> = if running > 0 {
        // The latest step of the newest agent at work that has taken one, else what it was asked.
        let at_work = || lane.iter().rev().filter(|i| i.state == AgentState::Running);
        let doing = at_work()
            .find_map(|i| i.step.clone())
            .or_else(|| at_work().next().map(|i| i.asked.clone()))
            .unwrap_or_default();
        vec![
            Span::styled("● ", tone),
            Span::styled(format!("{finished}/{} agents", lane.len()), t.dim()),
            Span::styled(format!(" · {doing}"), t.subtle()),
        ]
    } else if failed > 0 {
        let why = lane.iter().rev().find(|i| i.state == AgentState::Failed).map(|i| latest_line(&i.report));
        vec![
            Span::styled(format!("✗ {failed} failed"), t.error()),
            Span::styled(format!(" · {done} done"), t.dim()),
            Span::styled(why.filter(|w| !w.is_empty()).map(|w| format!(" · {w}")).unwrap_or_default(), t.subtle()),
        ]
    } else {
        let found = lane.iter().rev().find(|i| i.state == AgentState::Done).map(|i| latest_line(&i.report));
        let word = if done == lane.len() {
            format!("{done} done")
        } else {
            format!("{done} done · {} stopped", lane.len() - done)
        };
        vec![
            Span::styled(format!("✓ {word}"), tone),
            Span::styled(found.filter(|w| !w.is_empty()).map(|w| format!(" · {w}")).unwrap_or_default(), t.subtle()),
        ]
    };
    // The bar alone: a percentage beside it said again what `3/8 agents` says under it.
    let pct = progress(lane);
    let name = vec![Span::styled(kind.to_string(), t.strong())];
    let model_span = vec![Span::styled(model, tone)];
    // The blocks, four columns each, as many as fit in `room`; how many more when they don't.
    let blocks = |room: usize| -> Vec<Span<'static>> {
        let fits = (room / 4).max(1);
        let shown = if lane.len() > fits { fits.saturating_sub(1).max(1) } else { lane.len() };
        let mut v = vec![];
        for i in lane.iter().take(shown) {
            v.push(block(&t, hue, i, now));
            v.push(Span::raw(" "));
        }
        if lane.len() > shown {
            v.push(Span::styled(format!("+{}", lane.len() - shown), t.subtle()));
        }
        v
    };
    // A left column `w` wide: cut to leave two blank columns, so it never runs into what follows.
    let label = |spans: Vec<Span<'static>>, w: usize| {
        let mut v = exact(spans, w.saturating_sub(2));
        v.push(Span::raw("  "));
        v
    };
    let rows = if inner >= WIDE {
        let right = (inner * 46 / 100).clamp(28, 60);
        let mid = inner.saturating_sub(name_w + right + 2);
        let mut first = label(name, name_w);
        first.extend(exact(blocks(mid), mid));
        first.push(Span::raw("  "));
        first.extend(exact(bar(&t, pct, right, tone), right));
        // Nothing sits under the blocks, so the model takes their columns too before it is cut.
        let mut second = label(model_span, name_w + mid + 2);
        second.extend(exact(status, right));
        vec![first, second]
    } else {
        let rest = inner.saturating_sub(name_w);
        let mut first = label(name, name_w);
        first.extend(exact(blocks(rest), rest));
        let mut second = label(model_span, name_w);
        second.extend(exact(bar(&t, pct, rest, tone), rest));
        let mut third = vec![Span::raw(" ".repeat(name_w))];
        third.extend(exact(status, rest));
        vec![first, second, third]
    };
    (rows, edge)
}

/// The board folded to one line, while the conversation is scrolled up: how many agents, how
/// many done, and how to get the board back.
pub fn folded(app: &App, w: usize) -> Line<'static> {
    let t = app.theme;
    let all = instances(app);
    let done = all.iter().filter(|i| i.state != AgentState::Running).count();
    let failed = all.iter().filter(|i| i.state == AgentState::Failed).count();
    let mut spans = vec![
        Span::styled("» ", t.subtle()),
        Span::styled(format!("{} agents", all.len()), t.strong()),
        Span::styled(format!(" · {done}/{} done", all.len()), t.dim()),
    ];
    if failed > 0 {
        spans.push(Span::styled(format!(" · {failed} failed"), t.error()));
    }
    spans.push(Span::styled(" · End to see the board", t.subtle()));
    let line = Line::from(spans);
    let used: usize = line.spans.iter().map(|s| text_width(&s.content)).sum();
    if used <= w {
        line
    } else {
        Line::from(Span::styled(fit(&format!("» {} agents · {done}/{} done", all.len(), all.len()), w), t.dim()))
    }
}

/// The lanes, `w` columns wide and at most `room` rows: a boxed lane per kind. Short of room the
/// lanes lose their boxes, then the last kinds are counted.
pub(super) fn lane_block(app: &App, all: &[Instance], w: usize, room: usize, now: Instant) -> Vec<Line<'static>> {
    let t = app.theme;
    let lanes = lanes(all);
    if lanes.is_empty() || w < 24 || room < 2 {
        return vec![];
    }
    let name_w = lanes
        .iter()
        .flat_map(|(k, l)| std::iter::once(text_width(k)).chain(l.iter().map(|i| text_width(&i.model))))
        .max()
        .unwrap_or(8)
        .clamp(10, 22)
        + 2;
    let boxed_inner = w.saturating_sub(4);
    let per_lane = |boxed: bool| {
        let inner = if boxed { boxed_inner } else { w.saturating_sub(2) };
        let rows = if inner >= WIDE { 2 } else { 3 };
        rows + if boxed { 2 } else { 1 }
    };
    let boxed = lanes.len() * per_lane(true) <= room;
    let fits = (room / per_lane(boxed)).max(1);
    let shown = if lanes.len() > fits { fits.saturating_sub(1).max(1) } else { lanes.len() };
    let mut out = vec![];
    for (kind, lane) in lanes.iter().take(shown) {
        if boxed {
            let (rows, edge) = lane_rows(app, kind, lane, boxed_inner, name_w, now);
            out.push(Line::from(Span::styled(format!("╭{}╮", "─".repeat(w - 2)), edge)));
            for r in rows {
                let mut l = vec![Span::styled("│ ", edge)];
                l.extend(r);
                l.push(Span::styled(" │", edge));
                out.push(Line::from(l));
            }
            out.push(Line::from(Span::styled(format!("╰{}╯", "─".repeat(w - 2)), edge)));
        } else {
            let (rows, _) = lane_rows(app, kind, lane, w.saturating_sub(2), name_w, now);
            for r in rows {
                let mut l = vec![Span::raw("  ")];
                l.extend(r);
                out.push(Line::from(l));
            }
            out.push(Line::default());
        }
    }
    if lanes.len() > shown {
        let more = lanes.len() - shown;
        out.push(Line::from(Span::styled(
            format!("  … {more} more kind{} of agent · /manager to see them all", if more == 1 { "" } else { "s" }),
            t.subtle(),
        )));
    }
    out.truncate(room);
    out
}

/// A box `w` wide around `rows`: its name on the left of the top edge and a note on the right,
/// the edge dashed while its work is in flight.
fn panel(
    t: &Theme,
    name: Span<'static>,
    note: Vec<Span<'static>>,
    rows: Vec<Line<'static>>,
    w: usize,
    state: PaneState,
) -> Vec<Line<'static>> {
    let edge = Edge::of(t, state);
    let mut head = vec![name, Span::raw(" ")];
    head.extend(note);
    let mut out = vec![pane_top(Some(Line::from(head)), w, edge, Style::default())];
    out.extend(rows.into_iter().map(|r| pane_row(r, w, edge)));
    out.push(pane_bottom(w, edge));
    out
}

/// The main session's box: its plan, each step with the agents sent while it was in progress
/// (`→ explore ×8`), and how much of its own context it has used. Dashed while the turn runs a
/// step; sage when every step is done.
fn plan_panel(app: &App, all: &[Instance], w: usize, most: usize, now: Instant) -> Vec<Line<'static>> {
    let t = app.theme;
    let inner = w.saturating_sub(4);
    let mut rows: Vec<Line<'static>> = vec![];
    let done = app.todos.iter().filter(|(st, _)| st == "completed").count();
    let all_done = !app.todos.is_empty() && done == app.todos.len();
    // The step in progress turns the same bar as in the sidebar's plan: `[/]`.
    let spin = super::sidebar::turning(app.busy_since.map(|b| now.saturating_duration_since(b)).unwrap_or_default());
    // The steps around the one in progress, as many as fit.
    let active = app.todos.iter().position(|(st, _)| st == "in_progress").unwrap_or(0);
    let first = active.saturating_sub(1).min(app.todos.len().saturating_sub(most));
    for (status, content) in app.todos.iter().skip(first).take(most) {
        let (mark, style) = match status.as_str() {
            "completed" => ("[✓]".to_string(), t.success()),
            "in_progress" if app.busy => (format!("[{spin}]"), t.strong()),
            "in_progress" => ("[•]".to_string(), t.strong()),
            _ => ("[ ]".to_string(), t.subtle()),
        };
        // The agents sent while this step was in progress, by kind.
        let mut sent: Vec<(&str, usize)> = vec![];
        for i in all.iter().filter(|i| i.plan_step.as_deref() == Some(content.as_str())) {
            match sent.iter_mut().find(|(k, _)| *k == i.kind) {
                Some((_, n)) => *n += 1,
                None => sent.push((&i.kind, 1)),
            }
        }
        let mut right: Vec<Span<'static>> = vec![];
        for (k, n) in &sent {
            let hue = t.role(app.agent_hue(k));
            right.push(Span::styled(if *n > 1 { format!(" → {k} ×{n}") } else { format!(" → {k}") }, hue));
        }
        let right_w: usize = right.iter().map(|s| text_width(&s.content)).sum();
        let text_w = inner.saturating_sub(4 + right_w);
        let body = if status == "completed" { t.dim() } else { style };
        let mut spans = vec![Span::styled(format!("{mark} "), style), Span::styled(fit(content, text_w), body)];
        let used = 4 + text_width(&fit(content, text_w));
        spans.push(Span::raw(" ".repeat(inner.saturating_sub(used + right_w))));
        spans.extend(right);
        rows.push(Line::from(spans));
    }
    if app.todos.len() > most {
        rows.push(Line::from(Span::styled(format!("… {} steps in all", app.todos.len()), t.subtle())));
    }
    let state = if all_done {
        PaneState::Done
    } else if app.busy {
        PaneState::Working
    } else {
        PaneState::Idle
    };
    let what = if all_done {
        Span::styled("signed off ✓", t.success())
    } else if app.busy {
        Span::styled("orchestrating", t.subtle())
    } else {
        Span::styled("waiting", t.subtle())
    };
    // A long model name is cut, not "main session" (the edge also holds `╭─ `, ` [ note ] ` and
    // `─╮`); where not even a short cut of it fits, the box is named "main session" alone, and
    // the model shows in the lane and on the status line.
    let tail = " · main session";
    let room = w.saturating_sub(12 + text_width(&what.content) + text_width(tail));
    let title = if room >= 12 { format!("{}{tail}", fit(&app.status.model, room)) } else { "main session".into() };
    let name = Span::styled(title, t.role(palette::MAIN).add_modifier(Modifier::BOLD));
    panel(&t, name, vec![what], rows, w, state)
}

/// The session log's box: the latest `n` lines, each its time, who, what, and a tag flush right;
/// the latest marked `›` and bright.
fn log_panel(app: &App, w: usize, n: usize, live: bool) -> Vec<Line<'static>> {
    let t = app.theme;
    let inner = w.saturating_sub(4);
    let from = app.log.len().saturating_sub(n);
    let entries = &app.log[from..];
    let who_w = entries.iter().map(|e| text_width(&e.who)).max().unwrap_or(4).clamp(4, 16);
    let mut rows = vec![];
    for (k, e) in entries.iter().enumerate() {
        let latest = k + 1 == entries.len();
        let who_style = match (&e.kind, e.who.as_str()) {
            (Some(kind), _) if e.tone != LogTone::Spawn => t.role(app.agent_hue(kind)),
            (_, "you") => t.strong(),
            _ => t.role(palette::MAIN),
        };
        let tag_style = match e.tone {
            LogTone::Plan => t.role(palette::MAIN),
            LogTone::Spawn => t.role(palette::AGENT_HUES[1]),
            LogTone::Done => t.role(palette::RETURN),
            LogTone::Failed => t.error(),
            LogTone::You => t.strong(),
            LogTone::Quiet => t.subtle(),
        };
        let lead = if latest { "› " } else { "  " };
        let head = format!("{lead}{}  ", e.at);
        let tag = e.tag.clone();
        let what_w = inner.saturating_sub(text_width(&head) + who_w + 2 + text_width(&tag) + 1);
        let what = fit(&e.what, what_w);
        let gap = inner.saturating_sub(text_width(&head) + who_w + 2 + text_width(&what) + text_width(&tag));
        let bright = |st: Style| if latest { st.add_modifier(Modifier::BOLD) } else { st };
        rows.push(Line::from(vec![
            Span::styled(head, bright(t.subtle())),
            Span::styled(format!("{:<who_w$}  ", fit(&e.who, who_w)), bright(who_style)),
            Span::styled(what, if latest { t.strong() } else { t.dim() }),
            Span::raw(" ".repeat(gap)),
            Span::styled(tag, tag_style),
        ]));
    }
    let name = Span::styled("session log", t.subtle());
    let note = Span::styled(if live { "stream: live" } else { "stream: idle" }, t.subtle());
    panel(&t, name, vec![note], rows, w, PaneState::Idle)
}

/// The board, `w` columns wide and at most `room` rows: a line counting the agents; the main
/// session's plan beside the reports' box; a lane per kind of agent; the session log. The lanes
/// come first: short of room the log shortens, then goes, then the two boxes go, then the lanes
/// compact (see [`lane_block`]).
pub fn draw(app: &App, w: usize, room: usize, now: Instant) -> Vec<Line<'static>> {
    let t = app.theme;
    let all = instances(app);
    let kinds = lanes(&all).len();
    if kinds == 0 || w < 24 || room < 3 {
        return vec![];
    }
    let head = Line::from(fit_spans(head_spans(&t, &all, kinds), w));
    let lanes = lane_block(app, &all, w, room - 1, now);
    let mut left = room - 1 - lanes.len();
    // The plan, when the main session keeps one: which step sent which agents.
    let top = if app.todos.is_empty() { vec![] } else { plan_panel(app, &all, w, 4, now) };
    let top = if top.len() < left && w >= 48 { top } else { vec![] };
    left -= top.len();
    // The log: as many lines as there is room for, at most eight, and at least three.
    let log = match left.saturating_sub(2) {
        n if n >= 3 && !app.log.is_empty() => log_panel(app, w, n.min(8), app.busy),
        _ => vec![],
    };
    let mut out = vec![head];
    out.extend(top);
    out.extend(lanes);
    out.extend(log);
    out.truncate(room);
    out
}

/// The board's first line, facts only: how many agents of how many kinds, what they have read in
/// their own contexts, and what has come back into the main one (their reports, about four
/// characters a token). `7 agents · 3 kinds · read 3.6k tokens · 0 back yet`.
fn head_spans(t: &Theme, all: &[Instance], kinds: usize) -> Vec<Span<'static>> {
    let read: u64 = all.iter().map(|i| i.read_tokens).sum();
    let back: u64 = all
        .iter()
        .filter(|i| i.state != AgentState::Running)
        .map(|i| (i.report.chars().count() as u64).div_ceil(4))
        .sum();
    let short = |n: u64| super::render::tokens(n).replace(" tokens", "");
    let mut spans = vec![Span::styled(format!("{} agents", all.len()), t.strong())];
    if kinds > 1 {
        spans.push(Span::styled(format!(" · {kinds} kinds"), t.dim()));
    }
    if read > 0 {
        spans.push(Span::styled(format!(" · read {} tokens", short(read)), t.dim()));
        let back = if back == 0 { "nothing back yet".to_string() } else { format!("≈{} back", short(back)) };
        spans.push(Span::styled(format!(" · {back}"), t.subtle()));
    }
    spans
}

/// `spans` cut to `w` columns.
fn fit_spans(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let used: usize = spans.iter().map(|s| text_width(&s.content)).sum();
    if used <= w {
        spans
    } else {
        exact(spans, w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::{Running, UiEvent};
    use crate::tui::text::Theme;
    use serde_json::json;

    fn app(color: bool) -> App {
        let mut a = App::new(Theme { color, light: false, accent: None, depth: Default::default() }, vec![]);
        a.front = false;
        a.status.model = "deep-thinking".into();
        a.submit("fix the token expiry".into());
        a
    }

    fn agent(a: &mut App, id: &str, kind: &str) {
        a.running.push(Running {
            id: id.into(),
            header: vec![],
            name: "Task".into(),
            input: json!({"subagent_type": kind, "description": format!("job {id}"), "prompt": "p"}),
            since: Instant::now(),
            step: Some(format!("Reading {id}.rs")),
            steps: 2,
            trail: vec![],
        });
    }

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    /// A kind's colour names the kind, never a state: no working lane is drawn in the colour of
    /// done, failed, a warning, information, the brand or the main session.
    #[test]
    fn a_kinds_colour_is_never_a_state_colour() {
        let mut a = app(true);
        for (i, kind) in ["explore", "fixer", "checker", "writer", "reviewer"].iter().enumerate() {
            agent(&mut a, &format!("a{i}"), kind);
            agent(&mut a, &format!("b{i}"), kind);
        }
        let t = a.theme;
        let taken: Vec<Option<Color>> =
            [t.success(), t.error(), t.warning(), t.role(palette::INFO), t.accent(), t.role(palette::MAIN)]
                .iter()
                .map(|s| s.fg)
                .collect();
        let all = instances(&a);
        let rows = lane_block(&a, &all, 120, 40, Instant::now());
        let edges: Vec<Option<Color>> =
            rows.iter().filter(|l| l.spans[0].content.starts_with('╭')).map(|l| l.spans[0].style.fg).collect();
        assert_eq!(edges.len(), 5, "a lane a kind");
        for (k, e) in edges.iter().enumerate() {
            assert!(!taken.contains(e), "lane {k} is drawn in a state's colour: {e:?}");
        }
    }

    #[test]
    fn the_board_shows_only_when_a_turn_fans_out() {
        let mut a = app(true);
        agent(&mut a, "e1", "explore");
        assert!(!shown(&a), "one agent keeps its own row");
        agent(&mut a, "e2", "explore");
        assert!(shown(&a));
        a.on_event(UiEvent::Idle);
        assert!(!shown(&a), "only while the turn runs");
    }

    #[test]
    fn a_lane_a_kind_each_row_exactly_as_wide_as_the_board() {
        let mut a = app(true);
        for i in 0..8 {
            agent(&mut a, &format!("e{i}"), "explore");
        }
        for i in 0..3 {
            agent(&mut a, &format!("f{i}"), "fixer");
        }
        let now = Instant::now();
        for w in [40, 64, 80, 104, 140] {
            assert!(text(&draw(&a, w, 60, now))[0].starts_with("11 agents · 2 kinds"));
            let all_ = instances(&a);
            let rows = text(&lane_block(&a, &all_, w, 40, now));
            let all = rows.join("\n");
            assert_eq!(rows.iter().filter(|r| r.starts_with('╭')).count(), 2, "a box a kind\n{all}");
            for r in &rows {
                assert_eq!(text_width(r), w, "{w}: {r:?}\n{all}");
            }
            assert!(all.contains("explore") && all.contains("fixer") && all.contains("0/8 agents"), "{all}");
            assert!(!all.contains('%'), "the bar alone, no percentage beside it: {all}");
        }
        // Wide: the name on the left, blocks, the bar right; the session's own model unsaid.
        let rows = text(&lane_block(&a, &instances(&a), 104, 40, now));
        let lane = &rows[1];
        assert!(
            lane.trim_start_matches("│ ").starts_with("explore") && lane.trim_end_matches(" │").ends_with('█'),
            "{lane}"
        );
        assert!(!rows[2].contains("deep-thinking") && rows[2].contains("● 0/8 agents · Reading e7.rs"), "{}", rows[2]);
        // A kind run on another model says which.
        a.running.iter_mut().filter(|r| r.id.starts_with('f')).for_each(|r| r.input["model"] = json!("haiku"));
        let rows = text(&lane_block(&a, &instances(&a), 104, 40, now)).join("\n");
        assert!(rows.contains("haiku") && !rows.contains("deep-thinking"), "{rows}");
    }

    #[test]
    fn short_of_room_the_lanes_lose_their_boxes_then_kinds_are_counted() {
        let mut a = app(true);
        for (i, k) in ["explore", "fixer", "checker", "writer"].iter().enumerate() {
            agent(&mut a, &format!("a{i}"), k);
            agent(&mut a, &format!("b{i}"), k);
        }
        let now = Instant::now();
        let all = instances(&a);
        let roomy = text(&lane_block(&a, &all, 104, 40, now));
        assert_eq!(roomy.iter().filter(|r| r.starts_with('╭')).count(), 4);
        let tight = text(&lane_block(&a, &all, 104, 12, now));
        assert!(tight.len() <= 12 && !tight.iter().any(|r| r.starts_with('╭')), "{tight:#?}");
        let tiny = text(&lane_block(&a, &all, 104, 6, now));
        assert!(tiny.iter().any(|r| r.contains("more kinds of agent · /manager")), "{tiny:#?}");
        assert!(tiny.len() <= 6);
    }

    #[test]
    fn without_colour_every_state_keeps_its_mark() {
        let mut a = app(false);
        agent(&mut a, "e1", "explore");
        agent(&mut a, "e2", "explore");
        let rows = text(&draw(&a, 104, 40, Instant::now())).join("\n");
        assert!(rows.contains("[⠋]") || SPIN.iter().any(|s| rows.contains(&format!("[{s}]"))), "{rows}");
        assert!(rows.contains('░'), "the bar's track shows without colour\n{rows}");
    }

    /// A fan-out with a plan: the main session's box lists the plan with the agents each step
    /// sent, the reports' box what the agents read against what came back, and the session log
    /// what happened, newest last; short of room the log goes first, then the two boxes.
    #[test]
    fn the_board_shows_the_plan_the_reports_and_the_log() {
        use crate::tui::app::{AgentRecord, LogEntry, LogTone};
        let mut a = app(true);
        a.status.context_tokens = 8_700;
        a.todos = vec![
            ("completed".into(), "map the bug".into()),
            ("in_progress".into(), "patch in isolation".into()),
            ("pending".into(), "verify".into()),
        ];
        let rec = |id: &str, kind: &str, step: &str, read: u64, state: AgentState, report: &str| {
            let mut r = AgentRecord::for_tests(id, kind);
            r.plan_step = Some(step.into());
            r.read_tokens = read;
            r.state = state;
            r.report = report.into();
            r
        };
        for i in 0..8 {
            a.agent_log.push(rec(
                &format!("e{i}"),
                "explore",
                "map the bug",
                150_000,
                AgentState::Done,
                &"x".repeat(800),
            ));
        }
        for i in 0..3 {
            a.agent_log.push(rec(&format!("f{i}"), "fixer", "patch in isolation", 40_000, AgentState::Running, ""));
        }
        a.log.push(LogEntry::new(
            "deep-thinking",
            Some("fixer"),
            "Task(fixer) · patch file 2",
            "spawn",
            LogTone::Spawn,
        ));
        a.log.push(LogEntry::new("fixer", Some("fixer"), "Edit src/session.ts", "edit", LogTone::Quiet));
        let now = Instant::now();
        let rows = text(&draw(&a, 120, 60, now));
        let all = rows.join("\n");
        for r in &rows[1..] {
            assert_eq!(text_width(r), 120, "{r:?}\n{all}");
        }
        assert!(all.contains("deep-thinking · main session") && all.contains("orchestrating"), "{all}");
        let row =
            |want: &str| rows.iter().find(|r| r.contains(want)).cloned().unwrap_or_else(|| panic!("{want}\n{all}"));
        assert!(row("[✓] map the bug").contains("→ explore ×8"), "{all}");
        assert!(row("patch in isolation").contains("→ fixer ×3"), "{all}");
        // The status line has the main context: the board doesn't repeat it.
        assert!(!all.contains("main context"), "{all}");
        // 8 × 150k read, 8 × 200 tokens back: one line of facts, no slogans.
        assert_eq!(rows[0], "11 agents · 2 kinds · read 1.3M tokens · ≈1.6k back", "{all}");
        assert!(!all.contains("each in its own context") && !all.contains("back to main"), "{all}");
        assert!(row("session log").contains("stream: live"), "{all}");
        let last = row("Edit src/session.ts");
        assert!(
            last.contains("› ") && last.contains("fixer") && last.trim_end_matches(" │").ends_with("edit"),
            "{last}"
        );
        assert!(row("Task(fixer)").trim_end_matches(" │").ends_with("spawn"), "{all}");
        // The lanes come first: on a short window the log goes, then the plan.
        let mid = text(&draw(&a, 120, 16, now)).join("\n");
        assert!(!mid.contains("session log") && mid.contains("main session"), "{mid}");
        let short = text(&draw(&a, 120, 10, now)).join("\n");
        assert!(!short.contains("main session") && short.contains("explore"), "{short}");
        // No plan, no box: the facts line, then the lanes.
        a.todos.clear();
        let bare = text(&draw(&a, 80, 60, now));
        assert!(!bare.join("\n").contains("main session") && bare[1].starts_with('╭'), "{bare:#?}");
    }

    /// The view from a long model name orchestrating two explore agents, one back and one at
    /// work, with no plan: at any width every row of the board, box edges included, is exactly
    /// as wide as the board, and the lane leaves the session's own model to the status line.
    #[test]
    fn a_long_model_name_keeps_every_edge_in_line() {
        use crate::tui::app::{AgentRecord, LogEntry, LogTone};
        let model = "nvidia/nemotron-3-ultra-550b-a55b";
        let mut a = app(true);
        a.status.model = model.into();
        a.status.context_tokens = 20_800;
        let rec = |id: &str, read: u64, state: AgentState, report: &str| {
            let mut r = AgentRecord::for_tests(id, "Explore");
            r.read_tokens = read;
            r.state = state;
            r.report = report.into();
            r.model = Some(model.into());
            r
        };
        a.agent_log.push(rec("e1", 600_000, AgentState::Done, &"x".repeat(11_200)));
        a.agent_log.push(rec("e2", 500_000, AgentState::Running, ""));
        a.log.push(LogEntry::new("Explore", Some("Explore"), "Searching async fn submit", "search", LogTone::Quiet));
        let now = Instant::now();
        for w in [60, 80, 90, 100, 120, 141, 160, 200] {
            let rows = text(&draw(&a, w, 40, now));
            let all = rows.join("\n");
            for r in &rows[1..] {
                assert_eq!(text_width(r), w, "{w}: {r:?}\n{all}");
            }
            assert!(!all.contains("…█"), "a cut name keeps a gap before the bar\n{all}");
            assert!(!all.contains("nemotron"), "the session's own model is on the status line, not each lane\n{all}");
            if std::env::var_os("KODACT_SHOW_BOARD").is_some() {
                eprintln!("--- {w} columns\n{all}");
            }
        }
    }
}
