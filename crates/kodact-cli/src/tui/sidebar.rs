//! Sidebar layout, animation primitives, and fill bars for wide terminals.

use std::time::{Duration, Instant};

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::app::{AgentState, App};
use super::palette;
use super::render::{fit, gauge, is_agent, keep_end, room_left, tokens};
use super::text::{self, width as text_width};

/// The sidebar's narrowest width, columns.
pub const SIDEBAR_W: u16 = 34;
/// The sidebar's widest, on a very wide window.
pub const SIDEBAR_MAX_W: u16 = 46;

/// The sidebar's width on a window `cols` wide: a quarter of it, between
/// [`SIDEBAR_W`] and [`SIDEBAR_MAX_W`], so its panes grow and shrink with the window.
pub fn sidebar_width(cols: u16) -> u16 {
    (cols / 4).clamp(SIDEBAR_W, SIDEBAR_MAX_W)
}

/// A braille cell filled to each of its eight levels, bottom up: the one shape KodAct
/// uses for "how full" (the context) and "in flight" (work that fills and drains).
/// Braille is one column wide in every terminal font, and eight dots give smooth steps.
pub const LEVELS: [&str; 9] = ["⠀", "⡀", "⣀", "⣄", "⣤", "⣦", "⣶", "⣷", "⣿"];

/// The frames of a mark that fills while its work is in flight (a server connecting,
/// a sub-agent working): it fills from the bottom, dot by dot, and drains again, so it
/// reads as filling, never as done.
pub const FILL: [&str; 14] = ["⡀", "⣀", "⣄", "⣤", "⣦", "⣶", "⣷", "⣿", "⣷", "⣶", "⣦", "⣤", "⣄", "⣀"];

/// The time between frames of a filling mark.
pub const FILL_STEP: Duration = Duration::from_millis(90);

/// The frames of the plan's task in progress in the Plan pane (TodoWrite): a ring of eight
/// braille dots over two columns, four dots wide and four high, so it is round, with a gap of
/// two dots going round its edge clockwise, a dot a frame. The edge turns; the inside stays
/// empty. Clockwise from the top left, the ring's dots are (row, column): (0,1) (0,2) (1,3)
/// (2,3) (3,2) (3,1) (2,0) (1,0); frame `k` leaves out dots `k` and `k + 1`.
pub const RING: [&str; 8] = ["⢆⡰", "⢎⡠", "⢎⡁", "⢎⠑", "⠎⠱", "⠊⡱", "⢈⡱", "⢄⡱"];

/// The time between the ring's frames: a turn in 0.8 s.
pub const RING_STEP: Duration = Duration::from_millis(100);

/// The ring whole and still: the plan's task in progress in the Plan pane while the session
/// waits.
pub const RING_STILL: &str = "⢎⡱";

/// The ring's frame `ran` after the turn began.
pub fn turning(ran: Duration) -> &'static str {
    RING[(ran.as_millis() / RING_STEP.as_millis()) as usize % RING.len()]
}

/// A filling mark, `ran` after its work began: each keeps its own phase, so several
/// in flight never pulse in step.
pub fn filling(ran: Duration) -> &'static str {
    FILL[fill_frame(ran)]
}

pub(super) fn fill_frame(ran: Duration) -> usize {
    (ran.as_millis() / FILL_STEP.as_millis()) as usize % FILL.len()
}

/// A filling mark's colour breathes with it: dim while nearly empty, full when full,
/// in 24-bit colour; elsewhere the colour as it is.
pub fn breathing(t: &text::Theme, base: Style, ran: Duration) -> Style {
    let frame = fill_frame(ran);
    let level = if frame <= 7 { frame + 1 } else { 15 - frame }; // 1..=8
    match (t.color && t.depth == palette::Depth::True, base.fg) {
        (true, Some(ratatui::style::Color::Rgb(r, g, b))) => {
            let bg = palette::PROMPT_BG.color(t.depth, t.light);
            let (br, bgc, bb) = match bg {
                ratatui::style::Color::Rgb(r, g, b) => (r, g, b),
                _ => (0, 0, 0),
            };
            let k = 0.35 + 0.65 * level as f32 / 8.0;
            let mix = |c: u8, under: u8| (under as f32 + (c as f32 - under as f32) * k).round() as u8;
            base.fg(ratatui::style::Color::Rgb(mix(r, br), mix(g, bgc), mix(b, bb)))
        }
        _ => base,
    }
}

/// A bar `cells` wide that fills left to right, each cell dot by dot: `pct` of it in
/// `tone`, the rest a faint track.
pub fn fill_bar(t: &text::Theme, pct: u8, cells: usize, tone: Style) -> Vec<Span<'static>> {
    let dots = (pct.min(100) as usize * cells * 8 + 50) / 100;
    let mut lit = String::new();
    let mut track = String::new();
    for i in 0..cells {
        let k = dots.saturating_sub(i * 8).min(8);
        if k == 0 {
            track.push('⣀');
        } else {
            lit.push_str(LEVELS[k]);
        }
    }
    vec![Span::styled(lit, tone), Span::styled(track, t.hairline())]
}

/// How long something has run, for a glance: `41s`, `2m 05s`, `1h 02m`.
pub(super) fn ran_for(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// When the UI started: the phase of marks whose work has no start of its own.
pub(super) fn epoch() -> Instant {
    static AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *AT.get_or_init(Instant::now)
}

/// Agents of one lane listed by name in the sidebar at most; the rest are counted.
const LANE_AGENTS: usize = 3;

/// What a pane's work is doing, told by its edge: still (a hairline), in flight (dashed in
/// the accent), done (sage) or failed (vermilion). The dashes are a shape as well as a
/// colour, and a pane that is done or failed says so in its heading too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaneState {
    #[default]
    Idle,
    Working,
    Done,
    Failed,
}

/// A pane's edge: its colour, and whether it is dashed.
#[derive(Debug, Clone, Copy)]
pub(super) struct Edge {
    pub style: Style,
    pub dashed: bool,
}

impl Edge {
    pub fn of(t: &text::Theme, state: PaneState) -> Edge {
        let (style, dashed) = match state {
            PaneState::Idle => (t.hairline(), false),
            PaneState::Working => (t.accent(), true),
            PaneState::Done => (t.success(), false),
            PaneState::Failed => (t.error(), false),
        };
        Edge { style, dashed }
    }
    fn across(&self) -> &'static str {
        if self.dashed {
            "╌"
        } else {
            "─"
        }
    }
    fn down(&self) -> &'static str {
        if self.dashed {
            "┆"
        } else {
            "│"
        }
    }
}

/// One sub-agent as the sidebar shows it, from its record or, before it has one, its call.
struct Instance {
    kind: String,
    asked: String,
    state: AgentState,
    since: Instant,
    steps: usize,
    step: Option<String>,
    trail: Vec<String>,
}

/// The sub-agents the sidebar shows: the latest turn's, and any started before it that still run
/// (a background subtask), in the order they started.
fn instances(app: &App) -> Vec<Instance> {
    let from = app.agents_from.min(app.agent_log.len());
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
        });
    }
    out
}

/// The state of the Agents pane: in flight while any runs, else failed if any failed, else
/// done; idle when every one was stopped.
fn agents_state(all: &[Instance]) -> PaneState {
    if all.iter().any(|i| i.state == AgentState::Running) {
        PaneState::Working
    } else if all.iter().any(|i| i.state == AgentState::Failed) {
        PaneState::Failed
    } else if all.iter().any(|i| i.state == AgentState::Done) {
        PaneState::Done
    } else {
        PaneState::Idle
    }
}

/// Skills shown in the sidebar at most, the most recently used first; the rest are counted.
const SIDEBAR_SKILLS: usize = 5;

/// The sidebar, `w` columns by `h` rows, `now` for the marks that fill. Its
/// sections keep one order, so the eye learns where things are: the session's
/// title, its context, the plan, the MCP servers and the tools each brings, the
/// skills (how many, and the ones this session used), the sub-agents at work,
/// with the folder and the branch under the title. Marks that fill tell work in flight
/// from work done, and every state has a word or a shape as well as a colour. On a
/// short window the lowest sections give way first; the plan never does.
pub fn sidebar(app: &App, w: usize, h: usize, now: Instant) -> Vec<Line<'static>> {
    let t = app.theme;
    let s = &app.status;
    // Inside a pane: its border and a space on each side.
    let inner = w.saturating_sub(4).max(1);
    let width_of = |spans: &[Span<'static>]| spans.iter().map(|s| text_width(&s.content)).sum::<usize>();
    // A section's heading, with what it counts flush right: `MCP          1 failed`.
    let heading = |name: &str, right: Vec<Span<'static>>| -> Line<'static> {
        let gap = inner.saturating_sub(text_width(name) + width_of(&right)).max(1);
        let mut spans = vec![Span::styled(name.to_string(), t.subtle()), Span::raw(" ".repeat(gap))];
        spans.extend(right);
        Line::from(spans)
    };
    // A row: its mark, a name, and a quiet note flush right (`12 tools`, `failed`, `×2`).
    let row = |mark: Span<'static>, name: &str, name_style: Style, note: Span<'static>| -> Line<'static> {
        let note_w = text_width(&note.content);
        let name = fit(name, inner.saturating_sub(2 + note_w + usize::from(note_w > 0)));
        let gap = inner.saturating_sub(2 + text_width(&name) + note_w);
        Line::from(vec![mark, Span::raw(" "), Span::styled(name, name_style), Span::raw(" ".repeat(gap)), note])
    };

    let name = if app.title.is_empty() { "New session".to_string() } else { app.title.clone() };
    let title: Vec<Line<'static>> =
        text::wrap(vec![Line::from(Span::styled(name, t.bold()))], inner as u16).into_iter().take(3).collect();

    let mut context = vec![heading("Context", vec![])];
    if s.context_pct.is_some() {
        context.push(Line::from(gauge(&t, s)));
        // The same room as a bar across the sidebar, filling dot by dot.
        let tone = gauge(&t, s).first().map(|sp| sp.style).unwrap_or_default();
        context.push(Line::from(fill_bar(&t, 100 - room_left(s), inner, tone)));
    }
    if s.session_tokens > 0 {
        context.push(Line::from(Span::styled(format!("{} used", tokens(s.session_tokens)), t.dim())));
    }
    if !s.model.is_empty() {
        context.push(Line::from(Span::styled(fit(&s.model, inner), t.dim())));
    }

    // The plan: done steps quiet with a check, the active one in rose with a ring whose gap
    // goes round its edge while the turn runs (whole and still while it waits), the rest
    // open. Every mark takes the ring's two columns, the others flush right, so the steps'
    // text lines up. A long step takes the rows it needs while there is room, two when
    // there isn't.
    let plan_rows = |most: usize| -> Vec<Line<'static>> {
        let mut plan = vec![];
        if app.todos.is_empty() {
            return plan;
        }
        let done = app.todos.iter().filter(|(st, _)| st == "completed").count();
        let all_done = if done == app.todos.len() { " ✓" } else { "" };
        plan.push(heading("Plan", vec![Span::styled(format!("{done}/{}{all_done}", app.todos.len()), t.subtle())]));
        let busy_for = app.busy_since.map(|b| now.saturating_duration_since(b));
        for (status, content) in &app.todos {
            let (mark, mark_style, body) = match status.as_str() {
                "completed" => ("✓", t.subtle(), t.subtle()),
                "in_progress" => match busy_for.filter(|_| app.busy) {
                    Some(ran) => (turning(ran), t.accent(), t.accent()),
                    None => (RING_STILL, t.accent(), t.accent()),
                },
                _ => ("○", t.dim(), t.dim()),
            };
            let rows =
                text::wrap(vec![Line::from(Span::styled(content.clone(), body))], inner.saturating_sub(3) as u16);
            for (i, r) in rows.into_iter().take(most).enumerate() {
                let mut spans =
                    vec![if i == 0 { Span::styled(format!("{mark:>2} "), mark_style) } else { Span::raw("   ") }];
                spans.extend(r.spans);
                plan.push(Line::from(spans));
            }
        }
        plan
    };

    // The MCP servers: connected full and green with the tools it brings, a failed one
    // a red cross with the word, one still connecting filling, a disabled one hollow.
    let mut mcp = vec![];
    if !app.mcp.is_empty() {
        let failed = app.mcp.iter().filter(|(_, st)| st == "failed").count();
        let summary = if failed > 0 {
            Span::styled(format!("{failed} failed"), t.error())
        } else {
            let up = app.mcp.iter().filter(|(_, st)| st == "connected").count();
            Span::styled(format!("{up}/{} up", app.mcp.len()), t.subtle())
        };
        mcp.push(heading("MCP", vec![summary]));
        for (name, status) in &app.mcp {
            let tools = app.mcp_tools.get(name).copied().unwrap_or(0);
            let (mark, mark_style, note, note_style) = match status.as_str() {
                "connected" if tools > 0 => {
                    ("●", t.success(), format!("{tools} tool{}", if tools == 1 { "" } else { "s" }), t.dim())
                }
                "connected" => ("●", t.success(), String::new(), t.dim()),
                "failed" => ("×", t.error(), "failed".to_string(), t.error()),
                "pending" => {
                    let ran = now.saturating_duration_since(epoch());
                    (filling(ran), breathing(&t, t.warning(), ran), "connecting".into(), t.subtle())
                }
                "disabled" => ("○", t.subtle(), "off".to_string(), t.subtle()),
                other => ("○", t.subtle(), other.to_string(), t.subtle()),
            };
            mcp.push(row(Span::styled(mark, mark_style), name, Style::default(), Span::styled(note, note_style)));
        }
    }

    // The skills: how many, and how to list them, then the ones used this session,
    // the latest first (all of them while there is room); the whole list is one
    // command away.
    let skill_rows = |most: usize| -> Vec<Line<'static>> {
        let mut skills = vec![];
        if app.skills.is_empty() && app.skills_used.is_empty() {
            return skills;
        }
        skills.push(heading(
            "Skills",
            vec![Span::styled(format!("{} · ", app.skills.len()), t.subtle()), Span::styled("/skills", t.dim())],
        ));
        for (name, times) in app.skills_used.iter().take(most) {
            let note = if *times > 1 { Span::styled(format!("×{times}"), t.subtle()) } else { Span::raw("") };
            skills.push(row(Span::styled("▸", t.subtle()), name, Style::default(), note));
        }
        if app.skills_used.len() > most {
            skills.push(Line::from(Span::styled(format!("  {} more used", app.skills_used.len() - most), t.subtle())));
        }
        skills
    };

    // The sub-agents of the latest turn as lanes, one a kind, so a dozen agents fit in a few
    // rows and stay in view after the conversation has scrolled past them, and how they ended
    // stays in view until the next turn. A lane is headed by its kind in the kind's colour;
    // under it a cell an agent (filling while it works, ✓ done, ✗ failed, ■ stopped) and a bar
    // of how many have finished. With room, the agents at work follow, each with what it was
    // asked (the last one when none works), and a lone agent at work its latest steps as a
    // tree; short of room, a lane keeps one row for its latest step.
    let all = instances(app);
    let agent_rows = |full: bool| -> Vec<Line<'static>> {
        let mut rows = vec![];
        if all.is_empty() {
            return rows;
        }
        let count = |s: AgentState| all.iter().filter(|i| i.state == s).count();
        let (running, failed) = (count(AgentState::Running), count(AgentState::Failed));
        let note = if running > 0 {
            Span::styled(format!("{running} running"), t.subtle())
        } else if failed > 0 {
            Span::styled(format!("{failed} failed"), t.error())
        } else {
            Span::styled(format!("{}/{} done ✓", count(AgentState::Done), all.len()), t.subtle())
        };
        rows.push(heading("Agents", vec![note]));
        let mut kinds: Vec<&str> = vec![];
        for i in &all {
            if !kinds.contains(&i.kind.as_str()) {
                kinds.push(&i.kind);
            }
        }
        for kind in kinds {
            let lane: Vec<&Instance> = all.iter().filter(|i| i.kind == kind).collect();
            let hue = t.role(app.agent_hue(kind));
            let at_work: Vec<&Instance> = lane.iter().copied().filter(|i| i.state == AgentState::Running).collect();
            let of = |s: AgentState| lane.iter().filter(|i| i.state == s).count();
            // Its head: the kind, and how long its oldest agent at work has run, or how it ended.
            let lane_note = match at_work.iter().map(|i| i.since).min() {
                Some(since) => Span::styled(ran_for(now.saturating_duration_since(since)), t.subtle()),
                None if of(AgentState::Failed) > 0 => {
                    Span::styled(format!("{} failed", of(AgentState::Failed)), t.error())
                }
                None => Span::styled(format!("{} done", of(AgentState::Done)), t.subtle()),
            };
            // A mark an agent, as the lane's agents and their states.
            let mark = |i: &Instance| -> (&'static str, Style) {
                let ran = now.saturating_duration_since(i.since);
                match i.state {
                    AgentState::Running => (filling(ran), breathing(&t, hue, ran)),
                    AgentState::Done => ("✓", hue),
                    AgentState::Failed => ("✗", t.error()),
                    AgentState::Stopped => ("■", t.subtle()),
                }
            };
            // The cells in `room` columns: a mark an agent, and how many more when they don't fit.
            let cells = |room: usize| -> Vec<Span<'static>> {
                let fit_cells = (room / 2).max(1);
                let mut v = vec![];
                for i in lane.iter().take(fit_cells) {
                    let (m, st) = mark(i);
                    v.push(Span::styled(m, st));
                    v.push(Span::raw(" "));
                }
                if lane.len() > fit_cells {
                    v.push(Span::styled(format!("+{} ", lane.len() - fit_cells), t.subtle()));
                }
                v
            };
            let (finished, total) = (lane.len() - at_work.len(), lane.len());
            let counted = format!(" {finished}/{total}");
            let name = Span::styled(kind.to_string(), hue.add_modifier(Modifier::BOLD));
            if !full {
                // Short of room, one row: the kind, its cells and how many finished.
                let head = 2 + text_width(kind) + 1;
                let mut spans = vec![Span::styled("◆ ", hue), name];
                spans.push(Span::raw(" "));
                spans.extend(cells(inner.saturating_sub(head + text_width(&counted) + 3)));
                let gap = inner.saturating_sub(width_of(&spans) + text_width(&counted));
                spans.push(Span::raw(" ".repeat(gap)));
                spans.push(Span::styled(counted, t.subtle()));
                rows.push(Line::from(spans));
            } else {
                rows.push(row(Span::styled("◆", hue), kind, hue.add_modifier(Modifier::BOLD), lane_note));
                // The cells, then a bar of how many have finished and the count, room allowing.
                let mut spans = vec![Span::raw("  ")];
                spans.extend(cells(inner.saturating_sub(2 + 6 + text_width(&counted))));
                let bar = inner.saturating_sub(width_of(&spans) + text_width(&counted));
                if bar >= 4 {
                    spans.extend(fill_bar(&t, (finished * 100 / total) as u8, bar, hue));
                    spans.push(Span::styled(counted, t.subtle()));
                }
                rows.push(Line::from(spans));
            }
            if !full {
                // One row: the newest agent at work's latest step, else what the last was asked.
                let latest = match at_work.last() {
                    Some(i) => i.step.clone().unwrap_or_else(|| "starting".into()),
                    None => lane.last().map(|i| i.asked.clone()).unwrap_or_default(),
                };
                rows.push(Line::from(Span::styled(fit(&format!("  {latest}"), inner), t.subtle())));
                continue;
            }
            let listed: Vec<&Instance> =
                if at_work.is_empty() { lane.last().copied().into_iter().collect() } else { at_work };
            for i in listed.iter().take(LANE_AGENTS) {
                let (m, st) = mark(i);
                let note = match i.state {
                    AgentState::Running => {
                        Span::styled(format!("{} step{}", i.steps, if i.steps == 1 { "" } else { "s" }), t.subtle())
                    }
                    AgentState::Done => Span::styled("done", t.subtle()),
                    AgentState::Failed => Span::styled("failed", t.error()),
                    AgentState::Stopped => Span::styled("stopped", t.subtle()),
                };
                rows.push(row(Span::styled(m, st), &i.asked, Style::default(), note));
                if running == 1 && i.state == AgentState::Running {
                    let last = &i.trail[i.trail.len().saturating_sub(3)..];
                    for (k, step) in last.iter().enumerate() {
                        let branch = if k + 1 == last.len() { "  └ " } else { "  ├ " };
                        rows.push(Line::from(vec![
                            Span::styled(branch, t.hairline()),
                            Span::styled(fit(step, inner.saturating_sub(4)), t.dim()),
                        ]));
                    }
                }
            }
            if listed.len() > LANE_AGENTS {
                rows.push(Line::from(Span::styled(format!("  {} more", listed.len() - LANE_AGENTS), t.subtle())));
            }
        }
        rows
    };
    let agents_pane = agents_state(&all);
    let plan_pane = if !app.todos.is_empty() && app.todos.iter().all(|(st, _)| st == "completed") {
        PaneState::Done
    } else if app.busy && app.todos.iter().any(|(st, _)| st == "in_progress") {
        PaneState::Working
    } else {
        PaneState::Idle
    };

    // The folder and the branch, in the session's pane under its title: where the
    // session is, read with what it is. A long folder loses whole folders from its start.
    let branch = if app.branch.is_empty() { String::new() } else { format!("  ⎇ {}", fit(&app.branch, 16)) };
    let folder = keep_end(&super::short_path(&s.cwd), inner.saturating_sub(text_width(&branch)).max(8));
    let place = Line::from(vec![Span::styled(folder, t.subtle()), Span::styled(branch, t.subtle())]);
    // A blank row under the panes.
    let room = h.saturating_sub(1);
    // Each section as it shows with room to spare, and as it shows when space is short.
    // The sidebar fills the window: every section at its fullest while they all fit.
    // When they don't, the lowest sections tighten first, then give way, lowest first;
    // the plan tightens but never gives way.
    struct Section {
        full: Vec<Line<'static>>,
        tight: Vec<Line<'static>>,
        tightened: bool,
        gives_way: bool,
        /// Its first line is a heading, set into the pane's top border.
        named: bool,
        /// What its work is doing, told by its edge.
        state: PaneState,
    }
    let section = |full: Vec<Line<'static>>, tight: Vec<Line<'static>>, gives_way: bool| Section {
        tightened: false,
        full,
        tight,
        gives_way,
        named: true,
        state: PaneState::Idle,
    };
    let mut sections: Vec<Section> = vec![
        Section {
            named: false,
            ..section(
                title.iter().cloned().chain(std::iter::once(place.clone())).collect(),
                title.into_iter().take(1).chain(std::iter::once(place)).collect(),
                true,
            )
        },
        section(context.clone(), context, true),
        Section { state: plan_pane, ..section(plan_rows(usize::MAX), plan_rows(2), false) },
        section(mcp.clone(), mcp, true),
        section(skill_rows(usize::MAX), skill_rows(SIDEBAR_SKILLS), true),
        Section { state: agents_pane, ..section(agent_rows(true), agent_rows(false), true) },
    ];
    sections.retain(|s| !s.full.is_empty());
    // A pane's height: its rows (the heading goes into the top border) and its two borders;
    // a blank row between panes and one above the first.
    let rows_of = |s: &Section| {
        let n = if s.tightened { s.tight.len() } else { s.full.len() };
        (n - usize::from(s.named)).max(1) + 2
    };
    // Short of room, first the blank rows between panes go, then sections tighten, then
    // they give way, lowest first.
    let mut gap = 1;
    let height = |ss: &[Section], gap: usize| ss.iter().map(|s| rows_of(s) + gap).sum::<usize>();
    while height(&sections, gap) > room {
        if gap == 1 {
            gap = 0;
        } else if let Some(i) = sections.iter().rposition(|s| !s.tightened && s.tight.len() < s.full.len()) {
            sections[i].tightened = true;
        } else if let Some(i) = sections.iter().rposition(|s| s.gives_way) {
            sections.remove(i);
        } else {
            break;
        }
    }
    // Panes: rounded boxes on the window's own background, each section's name and count
    // set into its top border, the edge telling what its work is doing (see [`PaneState`]).
    // A pane shows whole or not at all; if even the plan is taller than the room, its pane
    // keeps its borders and says how many more.
    let mut out: Vec<Line<'static>> = vec![];
    let mut left = room;
    for s in sections {
        if left < 3 + gap {
            break;
        }
        let named = s.named;
        let edge = Edge::of(&t, s.state);
        let mut lines = if s.tightened { s.tight } else { s.full };
        let head = if named { Some(lines.remove(0)) } else { None };
        // A pane with nothing under its heading says so, rather than an empty box.
        if lines.is_empty() {
            lines.push(Line::from(Span::styled("none used yet", t.subtle())));
        }
        let fits = left - gap - 2;
        if lines.len() > fits {
            let more = lines.len() - (fits - 1);
            lines.truncate(fits - 1);
            lines.push(Line::from(Span::styled(format!("… {more} more"), t.subtle())));
        }
        if gap == 1 {
            out.push(Line::default());
        }
        out.push(pane_top(head, w, edge, if named { t.subtle() } else { t.accent() }));
        for l in lines {
            out.push(pane_row(l, w, edge));
        }
        out.push(pane_bottom(w, edge));
        left = room.saturating_sub(out.len());
    }
    out.truncate(room);
    out.resize(room, Line::default());
    out.push(Line::default());
    out
}

/// A pane's top border, `w` wide, with the section's name set into it on the left and
/// what it counts on the right: `╭─ Plan ────────── 1/4 ─╮`. Without a heading (the
/// session's title pane), it is named "session" in the accent colour.
pub(super) fn pane_top(head: Option<Line<'static>>, w: usize, edge: Edge, name_style: Style) -> Line<'static> {
    let border = edge.style;
    // A heading line is the name, a gap, then the count (see `heading`).
    let (name, right): (Vec<Span<'static>>, Vec<Span<'static>>) = match head {
        Some(l) => {
            let mut spans = l.spans.into_iter();
            let name = spans.next().map(|s| Span::styled(s.content, name_style)).into_iter().collect();
            spans.next(); // the gap
            (name, spans.collect())
        }
        None => (vec![Span::styled("session", name_style)], vec![]),
    };
    let width_of = |v: &[Span<'static>]| v.iter().map(|s| text_width(&s.content)).sum::<usize>();
    let right_w = width_of(&right);
    let mut spans = vec![Span::styled(format!("╭{} ", edge.across()), border)];
    spans.extend(name.iter().cloned());
    spans.push(Span::raw(" "));
    // ╭─ + name + space … space + right + ─╮
    let used = 3 + width_of(&name) + 1 + if right_w > 0 { 1 + right_w + 1 } else { 0 } + 2;
    spans.push(Span::styled(edge.across().repeat(w.saturating_sub(used)), border));
    if right_w > 0 {
        spans.push(Span::raw(" "));
        spans.extend(right);
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(format!("{}╮", edge.across()), border));
    Line::from(spans)
}

/// A pane's bottom border, `w` wide.
pub(super) fn pane_bottom(w: usize, edge: Edge) -> Line<'static> {
    Line::from(Span::styled(format!("╰{}╯", edge.across().repeat(w.saturating_sub(2))), edge.style))
}

/// A row inside a pane `w` wide: the border, a space, the content cut or padded to fit,
/// a space and the border, so every pane edge lines up whatever the content.
pub(super) fn pane_row(l: Line<'static>, w: usize, edge: Edge) -> Line<'static> {
    let inner = w.saturating_sub(4);
    let mut used = 0;
    let mut spans = vec![Span::styled(format!("{} ", edge.down()), edge.style)];
    for s in l.spans {
        let sw = text_width(&s.content);
        if used + sw <= inner {
            used += sw;
            spans.push(s);
        } else {
            let cut = fit(&s.content, inner - used);
            used += text_width(&cut);
            spans.push(Span::styled(cut, s.style));
            break;
        }
    }
    spans.push(Span::raw(" ".repeat(inner.saturating_sub(used))));
    spans.push(Span::styled(format!(" {}", edge.down()), edge.style));
    Line::from(spans)
}

/// The sidebar has a mark that fills with nothing else to redraw it: a server
/// still connecting while the session is idle.
pub fn sidebar_moving(app: &App) -> bool {
    app.sidebar && !app.front && app.mcp.iter().any(|(_, st)| st == "pending")
}
