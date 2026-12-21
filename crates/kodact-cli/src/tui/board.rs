//! The agents board: while a turn fans out to two or more sub-agents, the live region shows them
//! as one row per kind of agent ([`draw`]; docs/TUI.md, "The agents board"). `/manager` draws the
//! same agents as boxed lanes ([`lane_block`]): a lane reads left to right the kind, and the model
//! when it isn't the session's own; a block per agent (filled in the kind's colour when done, a
//! spinner while it works, red when it failed); a bar of how far the lane has got; under the bar,
//! how many agents finished and what the latest one is doing or found. Without colour the blocks
//! are `[✓]`, `[⠋]`, `[✗]`, and every state's word still tells them apart.

use std::time::{Duration, Instant};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::app::{AgentState, App};
use super::palette;
use super::render::{fit, is_agent};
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
    /// When it last sent anything: how long it has been silent while it runs.
    pub heard: Instant,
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
            heard: a.heard,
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
            heard: r.since,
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

/// How long a running agent may send nothing before its kind's row says so: past a model's
/// usual first token and a short tool run, short of someone wondering whether it hangs.
pub const AGENT_SILENT: Duration = Duration::from_secs(30);

/// The board, `w` columns wide and at most `room` rows: one row per kind of agent, in the
/// order the kinds first ran.
///
/// ```text
///   Explore    ✓ ✓ ⠋ ⠋   2/4  Reading src/auth/refresh.ts
///   general    ⠋ ⠋       0/2  Editing src/auth/session.ts
///   Plan       ⠋         0/1  deep-thinking · ⚠ plan the rollout · no data for 45s
/// ```
///
/// A row is the kind (bold, in its colour), a mark per agent (`✓` done, a spinner at work, `✗`
/// failed, `■` stopped), how many are finished, then the one thing worth reading: why one
/// failed, an agent silent for [`AGENT_SILENT`] or more, or the latest step; once all are done,
/// the start of the last report. The model shows only when it isn't the session's. The totals
/// (done, tokens read, time) are on the spinner under it. Short of room, the last kinds are
/// counted (`… 2 more kinds · /manager`).
pub fn draw(app: &App, w: usize, room: usize, now: Instant) -> Vec<Line<'static>> {
    let t = app.theme;
    let all = instances(app);
    let lanes = lanes(&all);
    if lanes.is_empty() || w < 24 || room == 0 {
        return vec![];
    }
    let name_w = lanes.iter().map(|(k, _)| text_width(k)).max().unwrap_or(8).clamp(6, 18);
    let most = lanes.iter().map(|(_, l)| l.len()).max().unwrap_or(1).min(MARKS);
    let marks_w = most * 2 + usize::from(lanes.iter().any(|(_, l)| l.len() > MARKS)) * 3;
    let count_w = lanes.iter().map(|(_, l)| format!("{0}/{0}", l.len()).len()).max().unwrap_or(3);
    let shown = if lanes.len() > room { room.saturating_sub(1).max(1) } else { lanes.len() };
    // A kind with a few agents gets a row for each, under its own, when the room allows: two
    // agents of one kind were one row and a spinner each, with no way to tell what each one
    // was asked. A big fan-out stays counted on its kind's row.
    let split = |l: &[&Instance]| (2..=SPLIT).contains(&l.len());
    let rows_needed: usize = lanes.iter().map(|(_, l)| 1 + if split(l) { l.len() } else { 0 }).sum();
    let split_room = rows_needed <= room;
    let mut out = vec![];
    for (kind, lane) in lanes.iter().take(shown) {
        let hue = t.role(app.agent_hue(kind));
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(format!("{:<name_w$}", fit(kind, name_w)), hue.add_modifier(Modifier::BOLD)),
        ];
        spans.push(Span::raw("  "));
        let mut used_marks = 0;
        for i in lane.iter().take(if lane.len() > MARKS { MARKS - 1 } else { MARKS }) {
            spans.push(mark(&t, hue, i, now));
            spans.push(Span::raw(" "));
            used_marks += 2;
        }
        if lane.len() > MARKS {
            let more = format!("+{} ", lane.len() - (MARKS - 1));
            used_marks += text_width(&more);
            spans.push(Span::styled(more, t.subtle()));
        }
        spans.push(Span::raw(" ".repeat(marks_w.saturating_sub(used_marks))));
        let finished = lane.iter().filter(|i| i.state != AgentState::Running).count();
        spans.push(Span::styled(format!(" {:>count_w$}  ", format!("{finished}/{}", lane.len())), t.dim()));
        let used: usize = spans.iter().map(|s| text_width(&s.content)).sum();
        if split_room && split(lane) {
            if let Some(count) = spans.last_mut() {
                count.content = count.content.trim_end().to_string().into();
            }
            out.push(Line::from(spans));
            for (n, i) in lane.iter().enumerate() {
                let branch = if n + 1 == lane.len() { "└ " } else { "├ " };
                let mut row = vec![Span::raw("    "), Span::styled(branch, t.subtle()), mark(&t, hue, i, now)];
                row.push(Span::raw(" "));
                row.push(Span::styled(i.asked.clone(), t.dim()));
                let used: usize = row.iter().map(|s| text_width(&s.content)).sum();
                row.extend(fit_line(agent_status(app, i, now), w.saturating_sub(used)));
                out.push(Line::from(row));
            }
            continue;
        }
        spans.extend(fit_line(row_status(app, lane, now), w.saturating_sub(used)));
        out.push(Line::from(spans));
    }
    if lanes.len() > shown {
        let more = lanes.len() - shown;
        let text = format!("  … {more} more kind{} · /manager to see them all", if more == 1 { "" } else { "s" });
        out.push(Line::from(Span::styled(fit(&text, w), t.subtle())));
    }
    out
}

/// Marks shown on a row before the rest are counted.
const MARKS: usize = 8;

/// The most agents of one kind that get a row each on the board.
const SPLIT: usize = 4;

/// What an agent's own row says after what it was asked: why it failed, that it has been
/// silent, its latest step while it runs, or the start of its report once done; the model when
/// it isn't the session's.
fn agent_status(app: &App, i: &Instance, now: Instant) -> Vec<Span<'static>> {
    let t = app.theme;
    let first_line = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    let mut v = vec![];
    if i.state == AgentState::Running && !super::format::same_model(&i.model, &app.status.model) && !i.model.is_empty()
    {
        v.push(Span::styled(format!(" · {}", i.model), t.role(app.agent_hue(&i.kind))));
    }
    let (what, style) = match i.state {
        AgentState::Failed => (first_line(&i.report), t.error()),
        AgentState::Running if now.saturating_duration_since(i.heard) >= AGENT_SILENT => {
            (format!("⚠ no data for {}s", now.saturating_duration_since(i.heard).as_secs()), t.warning())
        }
        AgentState::Running => (i.step.clone().unwrap_or_default(), t.subtle()),
        _ => (first_line(&i.report), t.subtle()),
    };
    if !what.is_empty() {
        v.push(Span::styled(format!(" · {what}"), style));
    }
    v
}

/// An agent's mark on its kind's row: `✓` done in the kind's colour, its spinner at work, `✗`
/// failed in red, `■` stopped.
fn mark(t: &Theme, hue: Style, i: &Instance, now: Instant) -> Span<'static> {
    let spin = SPIN[(now.saturating_duration_since(i.since).as_millis() / SPIN_MS) as usize % SPIN.len()];
    match i.state {
        AgentState::Running => Span::styled(spin, hue),
        AgentState::Done => Span::styled("✓", hue),
        AgentState::Failed => Span::styled("✗", t.error()),
        AgentState::Stopped => Span::styled("■", t.subtle()),
    }
}

/// What a kind's row says after its count: why one failed; else, while some run, the model
/// when it isn't the session's and either the agent silent longest (past [`AGENT_SILENT`]) or
/// the latest step; once all are done, the start of the last report.
fn row_status(app: &App, lane: &[&Instance], now: Instant) -> Vec<Span<'static>> {
    let t = app.theme;
    let first_line = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
    let failed: Vec<&&Instance> = lane.iter().filter(|i| i.state == AgentState::Failed).collect();
    if let Some(last) = failed.last() {
        let why = first_line(&last.report);
        let mut v = vec![Span::styled(format!("✗ {} failed", failed.len()), t.error())];
        if !why.is_empty() {
            v.push(Span::styled(format!(" · {why}"), t.subtle()));
        }
        return v;
    }
    let running: Vec<&&Instance> = lane.iter().filter(|i| i.state == AgentState::Running).collect();
    if running.is_empty() {
        let found = lane.iter().rev().find(|i| i.state == AgentState::Done).map(|i| first_line(&i.report));
        return vec![Span::styled(found.unwrap_or_default(), t.subtle())];
    }
    let mut v = vec![];
    let mut models: Vec<&str> = vec![];
    for i in lane {
        if !models.contains(&i.model.as_str()) && !super::format::same_model(&i.model, &app.status.model) {
            models.push(&i.model);
        }
    }
    if !models.is_empty() {
        v.push(Span::styled(models.join(", "), t.role(app.agent_hue(&lane[0].kind))));
        v.push(Span::styled(" · ", t.subtle()));
    }
    let quiet = running.iter().map(|i| (now.saturating_duration_since(i.heard), i)).max_by_key(|(d, _)| *d);
    match quiet {
        Some((d, i)) if d >= AGENT_SILENT => {
            let who = if running.len() > 1 { format!("{} · ", i.asked) } else { String::new() };
            v.push(Span::styled(format!("⚠ {who}no data for {}s", d.as_secs()), t.warning()));
        }
        _ => {
            let doing = running
                .iter()
                .rev()
                .find_map(|i| i.step.clone())
                .or_else(|| running.last().map(|i| i.asked.clone()))
                .unwrap_or_default();
            v.push(Span::styled(doing, t.subtle()));
        }
    }
    v
}

/// `spans` cut to `w` columns, never padded.
fn fit_line(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    let mut out = vec![];
    let mut used = 0;
    for s in spans {
        let sw = text_width(&s.content);
        if used + sw <= w {
            used += sw;
            out.push(s);
        } else {
            out.push(Span::styled(fit(&s.content, w - used), s.style));
            break;
        }
    }
    out
}

/// The agents of the latest turn at work and finished, as the board counts them: for the
/// spinner under it. An agent whose last message ended its turn counts as finished, though its
/// result comes back only with its batch's.
pub fn counts(app: &App) -> (usize, usize) {
    let all = instances(app);
    let working = all.iter().filter(|i| i.state == AgentState::Running).count();
    (working, all.len() - working)
}

/// What the agents of the latest turn have read in their own contexts, in tokens: for the
/// spinner under the board.
pub fn read_tokens(app: &App) -> u64 {
    instances(app).iter().map(|i| i.read_tokens).sum()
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

    /// `/manager`'s lanes: a box a kind, every row exactly as wide as the screen.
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
        let rows = text(&lane_block(&a, &instances(&a), 104, 40, now));
        assert!(!rows[2].contains("deep-thinking") && rows[2].contains("● 0/8 agents · Reading e7.rs"), "{}", rows[2]);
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

    /// The live board: one row per kind, its marks, how many are finished and the latest step;
    /// nothing else (no boxes, no bars, no log), and never wider than the window.
    #[test]
    fn the_board_is_a_row_per_kind() {
        let mut a = app(true);
        for i in 0..9 {
            agent(&mut a, &format!("e{i}"), "explore");
        }
        for i in 0..2 {
            agent(&mut a, &format!("f{i}"), "fixer");
        }
        let now = Instant::now();
        for w in [40, 64, 80, 104, 140] {
            let rows = text(&draw(&a, w, 20, now));
            let all = rows.join("\n");
            assert_eq!(rows.len(), 4, "a row a kind, and one for each of a few agents of a kind\n{all}");
            for r in &rows {
                assert!(text_width(r) <= w, "{w}: {r:?}");
                assert!(!r.contains('╭') && !r.contains('█') && !r.contains('│'), "no boxes or bars: {r}");
            }
        }
        let rows = text(&draw(&a, 120, 20, now));
        assert!(
            rows[0].starts_with("  explore") && rows[0].contains("0/9") && rows[0].ends_with("Reading e8.rs"),
            "{}",
            rows[0]
        );
        assert!(rows[0].contains("+2"), "eight marks, then a count: {}", rows[0]);
        // Two of a kind: each says what it was asked, so they can be told apart.
        assert!(rows[1].starts_with("  fixer") && rows[1].ends_with("0/2"), "{}", rows[1]);
        assert!(rows[2].starts_with("    ├ ") && rows[2].ends_with(" job f0 · Reading f0.rs"), "{}", rows[2]);
        assert!(rows[3].starts_with("    └ ") && rows[3].ends_with(" job f1 · Reading f1.rs"), "{}", rows[3]);
        assert!(!rows.join("\n").contains("deep-thinking"), "the session's own model is on the status line");
        // A kind on another model names it.
        a.running.iter_mut().filter(|r| r.id.starts_with('f')).for_each(|r| r.input["model"] = json!("haiku"));
        let rows = text(&draw(&a, 120, 20, now));
        assert!(rows[3].contains("haiku · Reading f1.rs"), "{}", rows[3]);
        // Short of room, the few are counted on their kind's row again.
        let rows = text(&draw(&a, 120, 3, now));
        assert!(rows.len() == 2 && rows[1].contains("0/2  haiku · Reading f1.rs"), "{rows:#?}");
    }

    /// An agent that has sent nothing for [`AGENT_SILENT`] is named on its kind's row, in place of
    /// the latest step; one that failed says why.
    #[test]
    fn a_silent_agent_and_a_failed_one_are_flagged_on_their_row() {
        use crate::tui::app::AgentRecord;
        let mut a = app(true);
        agent(&mut a, "e1", "explore");
        agent(&mut a, "p1", "Plan");
        let start = Instant::now();
        let rows = text(&draw(&a, 120, 20, start + Duration::from_secs(5)));
        assert!(!rows.join("\n").contains('⚠'), "{rows:#?}");
        let rows = text(&draw(&a, 120, 20, start + Duration::from_secs(45)));
        assert!(rows[1].ends_with("⚠ no data for 45s"), "{rows:#?}");
        let mut r = AgentRecord::for_tests("x1", "explore");
        r.state = AgentState::Failed;
        r.report = "Error: the file is locked\nmore".into();
        a.agent_log.push(r);
        let rows = text(&draw(&a, 120, 20, start));
        assert!(rows[0].contains("1/2") && rows[1].ends_with("✗ job x1 · Error: the file is locked"), "{rows:#?}");
        // Counted on one row, the kind's row says why.
        let rows = text(&draw(&a, 120, 2, start));
        assert!(rows[0].contains("1/2") && rows[0].ends_with("✗ 1 failed · Error: the file is locked"), "{rows:#?}");
    }

    #[test]
    fn short_of_room_the_last_kinds_are_counted() {
        let mut a = app(true);
        for (i, k) in ["explore", "fixer", "checker", "writer"].iter().enumerate() {
            agent(&mut a, &format!("a{i}"), k);
            agent(&mut a, &format!("b{i}"), k);
        }
        let rows = text(&draw(&a, 104, 3, Instant::now()));
        assert_eq!(rows.len(), 3, "{rows:#?}");
        assert_eq!(rows[2], "  … 2 more kinds · /manager to see them all");
    }

    #[test]
    fn without_colour_every_state_keeps_its_mark() {
        let mut a = app(false);
        agent(&mut a, "e1", "explore");
        agent(&mut a, "e2", "explore");
        let rows = text(&draw(&a, 104, 40, Instant::now())).join("\n");
        assert!(SPIN.iter().any(|s| rows.contains(s)), "{rows}");
    }
}
