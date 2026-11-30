//! The agents board: while a turn fans out to two or more sub-agents, the live region shows them
//! as lanes, one boxed lane per kind of agent (docs/TUI.md, "The agents board").
//!
//! A lane reads left to right: the kind and the model it runs on; a block per agent (filled in the
//! kind's colour when done, a spinner while it works, red when it failed); a bar of how far the
//! lane has got and its percentage; under the bar, how many agents finished and what the latest
//! one is doing or found. The lane's edge is the kind's colour while its agents work, sage when
//! all are done, vermilion when one failed. Without colour the blocks are `[✓]`, `[⠋]`, `[✗]`, and
//! the bar's weights and every state's word still tell them apart.

use std::time::Instant;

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
}

/// The sub-agents of the latest turn, and any started before it that still run (a background
/// subtask), in the order they started.
pub(super) fn instances(app: &App) -> Vec<Instance> {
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
            model: a.model.clone().or_else(|| a.asked_model.clone()).unwrap_or_else(|| app.status.model.clone()),
            todos: a.todos,
            report: a.report.clone(),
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
fn bar(t: &Theme, pct: u8, cells: usize, tone: Style) -> Vec<Span<'static>> {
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
    let model = match models.as_slice() {
        [] => String::new(),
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
    let pct = progress(lane);
    let pct_text = format!("{pct:>4}%");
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
    let rows = if inner >= WIDE {
        let right = (inner * 38 / 100).clamp(24, 48);
        let mid = inner.saturating_sub(name_w + right + 2);
        let mut first = exact(name, name_w);
        first.extend(exact(blocks(mid), mid));
        first.push(Span::raw("  "));
        let mut b = bar(&t, pct, right.saturating_sub(pct_text.len()), tone);
        b.push(Span::styled(pct_text, t.strong()));
        first.extend(exact(b, right));
        let mut second = exact(model_span, name_w);
        second.push(Span::raw(" ".repeat(mid + 2)));
        second.extend(exact(status, right));
        vec![first, second]
    } else {
        let rest = inner.saturating_sub(name_w);
        let mut first = exact(name, name_w);
        first.extend(exact(blocks(rest), rest));
        let mut second = exact(model_span, name_w);
        let mut b = bar(&t, pct, rest.saturating_sub(pct_text.len()), tone);
        b.push(Span::styled(pct_text, t.strong()));
        second.extend(exact(b, rest));
        let mut third = vec![Span::raw(" ".repeat(name_w))];
        third.extend(exact(status, rest));
        vec![first, second, third]
    };
    (rows, edge)
}

/// The board, `w` columns wide and at most `room` rows: a line counting the agents, then a boxed
/// lane per kind. Short of room the lanes lose their boxes, then the last kinds are counted.
pub fn draw(app: &App, w: usize, room: usize, now: Instant) -> Vec<Line<'static>> {
    let t = app.theme;
    let all = instances(app);
    let lanes = lanes(&all);
    if lanes.is_empty() || w < 24 || room < 3 {
        return vec![];
    }
    let name_w = lanes
        .iter()
        .flat_map(|(k, l)| std::iter::once(text_width(k)).chain(l.iter().map(|i| text_width(&i.model))))
        .max()
        .unwrap_or(8)
        .clamp(10, 22)
        + 2;
    let head = format!("» {} agents · {} kinds · each in its own context «", all.len(), lanes.len());
    let head = if lanes.len() == 1 { head.replace(" · 1 kinds", "") } else { head };
    let pad = w.saturating_sub(text_width(&head)) / 2;
    let mut out = vec![Line::from(vec![Span::raw(" ".repeat(pad)), Span::styled(fit(&head, w), t.subtle())])];
    let boxed_inner = w.saturating_sub(4);
    let per_lane = |boxed: bool| {
        let inner = if boxed { boxed_inner } else { w.saturating_sub(2) };
        let rows = if inner >= WIDE { 2 } else { 3 };
        rows + if boxed { 2 } else { 1 }
    };
    let boxed = lanes.len() * per_lane(true) < room;
    let fits = (room.saturating_sub(1) / per_lane(boxed)).max(1);
    let shown = if lanes.len() > fits { fits.saturating_sub(1).max(1) } else { lanes.len() };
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
            let rows = text(&draw(&a, w, 40, now));
            let all = rows.join("\n");
            assert!(rows[0].contains("» 11 agents · 2 kinds"), "{all}");
            assert_eq!(rows.iter().filter(|r| r.starts_with('╭')).count(), 2, "a box a kind\n{all}");
            for r in rows.iter().skip(1) {
                assert_eq!(text_width(r), w, "{w}: {r:?}\n{all}");
            }
            assert!(all.contains("explore") && all.contains("fixer") && all.contains("0/8 agents"), "{all}");
            assert!(all.contains("0%"), "{all}");
        }
        // Wide: the name and the model on the left, blocks, the bar and its percentage right.
        let rows = text(&draw(&a, 104, 40, now));
        let lane = &rows[2];
        assert!(
            lane.trim_start_matches("│ ").starts_with("explore") && lane.trim_end_matches(" │").ends_with("0%"),
            "{lane}"
        );
        assert!(rows[3].contains("deep-thinking") && rows[3].contains("● 0/8 agents · Reading e7.rs"), "{}", rows[3]);
    }

    #[test]
    fn short_of_room_the_lanes_lose_their_boxes_then_kinds_are_counted() {
        let mut a = app(true);
        for (i, k) in ["explore", "fixer", "checker", "writer"].iter().enumerate() {
            agent(&mut a, &format!("a{i}"), k);
            agent(&mut a, &format!("b{i}"), k);
        }
        let now = Instant::now();
        let roomy = text(&draw(&a, 104, 40, now));
        assert_eq!(roomy.iter().filter(|r| r.starts_with('╭')).count(), 4);
        let tight = text(&draw(&a, 104, 12, now));
        assert!(tight.len() <= 12 && !tight.iter().any(|r| r.starts_with('╭')), "{tight:#?}");
        let tiny = text(&draw(&a, 104, 6, now));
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
}
