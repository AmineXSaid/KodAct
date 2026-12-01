//! The full-screen front page, one per style (`look.rs`): what the session
//! has, laid out before the first message. Pixel art (the wordmark in four
//! looks, the mark) is drawn in half blocks, two square pixels per cell.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::brand::{
    centred, half_blocks, px_ink as ink, Px, GAP, GLOSS_DARK, GLOSS_LIGHT, GLYPHS, LETTERS_W, MARK_W, SHORT_TAGLINE,
    TAGLINE, WORDMARK_W,
};
use super::look::Look;
use super::render::fit;
use super::text::{width, Theme};

/// How the wordmark is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Letters {
    /// "Kod" in paper, "Act" in rose.
    Flat,
    /// Paper and rose letters over a deep wine shadow, one pixel down and right.
    Shadow,
    /// Lit from above: light rose at the top, deep wine at the foot.
    Glow,
    /// The letters' edges only, in rose.
    Outline,
}

/// What the front page shows about the session.
#[derive(Debug, Clone, Default)]
pub struct FrontInfo {
    pub version: String,
    pub model: String,
    pub endpoint: String,
    /// The folder, as people write it (`~/proj`).
    pub folder: String,
    pub branch: Option<String>,
    /// MCP servers: (name, status).
    pub mcp: Vec<(String, String)>,
    pub tools: usize,
    /// How many kinds of sub-agent and how many skills the session can call on.
    pub agents: usize,
    pub skills: usize,
    /// The newest other conversations here: (what, how long ago).
    pub recent: Vec<(String, String)>,
    /// The suggestion card that has the keyboard, if one does.
    pub card: Option<usize>,
}

/// The welcome page's suggestion cards: icon, title, what it does, and what Enter sends.
pub const CARDS: [(&str, &str, &str, &str); 3] = [
    (
        "◇",
        "Explain this project",
        "Map the code, start here",
        "Explain this project: what it does, how it is laid out, and where to start.",
    ),
    ("✦", "Fix a failing test", "Run tests, find, fix", "Run the tests, find what fails and why, and fix it."),
    ("¶", "Write KODACT.md", "/init · project notes", "/init"),
];

/// A card's colour, its icon's and its edge's: the dashboard's blue, orange and lavender.
fn card_ink(t: &Theme, i: usize) -> Style {
    let role = match i {
        0 => super::palette::AGENT_HUES[0],
        1 => super::palette::AGENT_HUES[1],
        _ => super::palette::MAIN,
    };
    t.role(role)
}

/// The suggestion cards across the panel's width `w` from column `left`: three small rounded
/// cards side by side, or a list of three rows where they don't fit. The card with the
/// keyboard has a rose edge and a wine tint.
fn cards(t: &Theme, focus: Option<usize>, left: usize, w: usize) -> Vec<Line<'static>> {
    const GAP_W: usize = 2;
    let card_w = w.saturating_sub(2 * GAP_W) / 3;
    let tint = |on: bool, st: Style| match (on, t.tint()) {
        (true, Some(bg)) => st.bg(bg),
        _ => st,
    };
    if card_w >= 24 {
        let mut rows: Vec<Vec<Span<'static>>> = vec![vec![Span::raw(" ".repeat(left))]; 4];
        for (i, (icon, title, hint, _)) in CARDS.iter().enumerate() {
            // The last card takes what the division left over, so the row ends with the panel.
            let cw = if i + 1 == CARDS.len() { w - 2 * (card_w + GAP_W) } else { card_w };
            let inner = cw - 4;
            let on = focus == Some(i);
            // Each card's edge in its colour; the one with the keyboard in the brand's rose.
            let edge = if on {
                t.accent()
            } else if t.color {
                card_ink(t, i)
            } else {
                t.hairline()
            };
            let fill = tint(on, Style::default());
            if i > 0 {
                for r in rows.iter_mut() {
                    r.push(Span::raw(" ".repeat(GAP_W)));
                }
            }
            let title = fit(title, inner.saturating_sub(2));
            let hint = fit(hint, inner);
            let title_st = t.strong();
            rows[0].push(Span::styled(format!("╭{}╮", "─".repeat(cw - 2)), edge));
            rows[1].push(Span::styled("│", edge));
            rows[1].push(Span::styled(" ", fill));
            rows[1].push(Span::styled(format!("{icon} "), tint(on, card_ink(t, i))));
            rows[1].push(Span::styled(title.clone(), tint(on, title_st)));
            rows[1].push(Span::styled(" ".repeat(inner.saturating_sub(2 + width(&title)) + 1), fill));
            rows[1].push(Span::styled("│", edge));
            rows[2].push(Span::styled("│", edge));
            rows[2].push(Span::styled(" ", fill));
            rows[2].push(Span::styled(hint.clone(), tint(on, t.subtle())));
            rows[2].push(Span::styled(" ".repeat(inner.saturating_sub(width(&hint)) + 1), fill));
            rows[2].push(Span::styled("│", edge));
            rows[3].push(Span::styled(format!("╰{}╯", "─".repeat(cw - 2)), edge));
        }
        return rows.into_iter().map(Line::from).collect();
    }
    // Narrow: one row per suggestion, the one with the keyboard marked and tinted.
    let room = w.saturating_sub(4);
    CARDS
        .iter()
        .enumerate()
        .map(|(i, (icon, title, _, _))| {
            let on = focus == Some(i);
            let title = fit(title, room.saturating_sub(4));
            let pad = room.saturating_sub(4 + width(&title));
            Line::from(vec![
                Span::raw(" ".repeat(left)),
                Span::styled(if on { "❯ " } else { "  " }, t.accent()),
                Span::styled(format!("{icon} "), tint(on, card_ink(t, i))),
                Span::styled(title, tint(on, if on { t.strong() } else { t.dim() })),
                Span::styled(" ".repeat(pad), tint(on, Style::default())),
            ])
        })
        .collect()
}

/// Up to three past conversations here, newest first, as a log in a box `w` wide at column
/// `x`: how long ago, flush with each other, then what it was; `/resume` on the box's edge.
fn recent(t: &Theme, recent: &[(String, String)], x: usize, w: usize) -> Vec<Line<'static>> {
    let inner = w.saturating_sub(4);
    let rows = recent_rows(t, recent, inner);
    let edge = t.hairline();
    let name = "recent";
    let note = "[ /resume ]";
    let fill = w.saturating_sub(3 + width(name) + 2 + width(note) + 3);
    let mut out = vec![at(
        x,
        Line::from(vec![
            Span::styled("╭─ ", edge),
            Span::styled(name, t.subtle()),
            Span::raw(" "),
            Span::styled("─".repeat(fill), edge),
            Span::raw(" "),
            Span::styled(note, t.accent()),
            Span::styled(" ─╮", edge),
        ]),
    )];
    out.extend(boxed(x, w, rows, edge).into_iter().skip(1));
    out
}

/// The last conversations as log rows `inner` columns wide: how long ago, flush with each other,
/// then `↺` what it was; the newest marked `›` and bright.
fn recent_rows(t: &Theme, recent: &[(String, String)], inner: usize) -> Vec<Line<'static>> {
    let ago_w = recent.iter().take(3).map(|(_, a)| width(a)).max().unwrap_or(0);
    recent
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, (what, ago))| {
            let lead = if i == 0 { "› " } else { "  " };
            let what = fit(what, inner.saturating_sub(2 + ago_w + 3 + 2).max(8));
            Line::from(vec![
                Span::styled(lead, t.accent()),
                Span::styled(format!("{ago:>ago_w$}"), t.subtle()),
                Span::raw("   "),
                Span::styled("↺ ", t.accent()),
                Span::styled(what, if i == 0 { t.strong() } else { t.dim() }),
            ])
        })
        .collect()
}

/// What the session can call on, as a dashboard's legend: a coloured square and a count each
/// (the agents in orange, the skills in yellow, the servers and their tools in blue). The model
/// and the branch are left to the panel and the status line, which say them already.
fn legend(t: &Theme, info: &FrontInfo, room: usize) -> Line<'static> {
    let mut spans = vec![];
    let mut used = 0;
    for (st, words) in legend_items(t, info) {
        let w = 2 + width(&words) + if spans.is_empty() { 0 } else { 3 };
        if used + w > room {
            break;
        }
        if !spans.is_empty() {
            spans.push(Span::raw("   "));
        }
        spans.push(Span::styled("■ ", st));
        spans.push(Span::styled(words, t.dim()));
        used += w;
    }
    Line::from(spans)
}

/// The legend's items: each one's colour and its words (`5 agents`, `14 skills`, `2 MCP · 34 tools`).
fn legend_items(t: &Theme, info: &FrontInfo) -> Vec<(Style, String)> {
    let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
    let mut items: Vec<(Style, String)> = vec![];
    if info.agents > 0 {
        items.push((t.role(super::palette::AGENT_HUES[1]), plural(info.agents, "agent")));
    }
    if info.skills > 0 {
        items.push((t.role(super::palette::WARNING), plural(info.skills, "skill")));
    }
    let up = info.mcp.iter().filter(|(_, s)| s == "connected").count();
    if up > 0 {
        let tools = if info.tools > 0 { format!(" · {} tools", info.tools) } else { String::new() };
        items.push((t.role(super::palette::AGENT_HUES[0]), format!("{up} MCP{tools}")));
    }
    items
}

/// A front page for `full_view`: rows pinned to the top, rows above and below
/// the input, where the input sits and how wide it is.
#[derive(Debug, Clone, Default)]
pub struct FrontPage {
    /// Rows at the top of the screen, whatever its height.
    pub header: Vec<Line<'static>>,
    pub above: Vec<Line<'static>>,
    pub below: Vec<Line<'static>>,
    /// The input's first column and width.
    pub box_left: usize,
    pub box_w: usize,
    /// The mode, model and endpoint on a line under the input.
    pub under: bool,
    /// The input sits at the bottom of the screen, not with the page.
    pub dock: bool,
    /// The page starts at the top (under the header) instead of centred down the screen.
    pub top: bool,
}

/// The compact wordmark's letters: one-pixel strokes, eight pixels tall (four
/// terminal rows), so the name sits at the size of a heading and its pixels
/// stay fine. Capitals K and A, lowercase o, d, c and t on one baseline.
const COMPACT: [&[&str; 8]; 6] = [
    // K
    &["X...X", "X..X.", "X.X..", "XX...", "XX...", "X.X..", "X..X.", "X...X"],
    // o
    &[".....", ".....", ".....", ".XXX.", "X...X", "X...X", "X...X", ".XXX."],
    // d
    &["....X", "....X", "....X", ".XXXX", "X...X", "X...X", "X...X", ".XXXX"],
    // A
    &["..X..", ".X.X.", ".X.X.", "X...X", "XXXXX", "X...X", "X...X", "X...X"],
    // c
    &[".....", ".....", ".....", ".XXXX", "X....", "X....", "X....", ".XXXX"],
    // t
    &[".....", ".X...", ".X...", "XXXX.", ".X...", ".X...", ".X...", "..XX."],
];

/// Columns between the compact letters.
const COMPACT_GAP: usize = 1;

/// The compact wordmark's pixels: "Kod" in paper, "Act" in the burgundy gloss.
fn compact_grid(light: bool) -> Vec<Vec<Px>> {
    let (paper, gloss, act) = if light {
        ((0x101214, Color::Black), GLOSS_LIGHT, Color::Magenta)
    } else {
        ((0xf2f0e9, Color::White), GLOSS_DARK, Color::LightMagenta)
    };
    (0..8)
        .map(|y| {
            let mut row: Vec<Px> = vec![];
            for (gi, g) in COMPACT.iter().enumerate() {
                if gi > 0 {
                    row.extend(std::iter::repeat_n(None, COMPACT_GAP));
                }
                let ink = if gi < 3 { paper } else { (gloss[y * 9 / 7], act) };
                row.extend(g[y].chars().map(|c| (c == 'X').then_some(ink)));
            }
            row
        })
        .collect()
}

/// The compact wordmark: 4 rows.
pub fn compact_wordmark(t: &Theme) -> Vec<Line<'static>> {
    half_blocks(&compact_grid(t.light), t)
}

/// The compact wordmark's width in columns.
pub fn compact_w() -> usize {
    compact_grid(false)[0].len()
}

/// The wordmark's pixels in one of its looks: 52 by 10, 53 by 11 with a
/// shadow. "Kod" is paper (ink on a light background) and "Act" rose.
fn wordmark_grid(look: Letters, light: bool) -> Vec<Vec<Px>> {
    let (paper, rose, shadow, gloss) = if light {
        ((0x101214, Color::Black), (0x8a1538, Color::Magenta), (0xe8c9d1, Color::Gray), GLOSS_LIGHT)
    } else {
        ((0xf2f0e9, Color::White), (0xe8678a, Color::LightMagenta), (0x45091b, Color::DarkGray), GLOSS_DARK)
    };
    // The glow: the whole name lit from above, light rose at the top to deep wine at the foot.
    let glow: Vec<(u32, Color)> =
        gloss.iter().enumerate().map(|(i, h)| (*h, if i < 3 { Color::LightMagenta } else { Color::Magenta })).collect();
    let step = 7 + GAP;
    let base = LETTERS_W;
    let (w, h) = if look == Letters::Shadow { (base + 1, 11) } else { (base, 10) };
    let mut letter = vec![vec![None::<usize>; w]; h];
    for (gi, rows) in GLYPHS.iter().enumerate() {
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                if c != '.' {
                    letter[y][gi * step + x] = Some(gi);
                }
            }
        }
    }
    let at = |x: isize, y: isize| -> Option<usize> {
        (x >= 0 && y >= 0).then(|| letter.get(y as usize).and_then(|r| r.get(x as usize)).copied().flatten()).flatten()
    };
    let mut grid = vec![vec![None; w]; h];
    for (y, row) in grid.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            let (xi, yi) = (x as isize, y as isize);
            *cell = match at(xi, yi) {
                Some(gi) => match look {
                    Letters::Glow => Some(glow[y.min(9)]),
                    Letters::Outline => {
                        let inside =
                            [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().all(|(dx, dy)| at(xi + dx, yi + dy).is_some());
                        (!inside).then_some(rose)
                    }
                    _ if gi < 3 => Some(paper),
                    _ => Some(rose),
                },
                None if look == Letters::Shadow && at(xi - 1, yi - 1).is_some() => Some(shadow),
                None => None,
            };
        }
    }
    grid
}

/// The wordmark in `look`: 5 rows (6 with a shadow).
pub fn wordmark(t: &Theme, look: Letters) -> Vec<Line<'static>> {
    half_blocks(&wordmark_grid(look, t.light), t)
}

/// The wordmark's width in columns.
pub fn wordmark_w(look: Letters) -> usize {
    LETTERS_W + usize::from(look == Letters::Shadow)
}

/// KodAct's mark (the "./<" logo, its chevron in burgundy): [`MARK_W`] columns by 6 rows.
pub fn mark_art(t: &Theme) -> Vec<Line<'static>> {
    super::brand::mark(t)
}

// ---- layout helpers ----

fn line_w(l: &Line) -> usize {
    l.spans.iter().map(|s| width(&s.content)).sum()
}

/// Art `w` columns wide, centred in `cols` as one block, so its rows stay aligned.
fn centre_block(lines: Vec<Line<'static>>, w: usize, cols: usize) -> Vec<Line<'static>> {
    let x = cols.saturating_sub(w) / 2;
    lines.into_iter().map(|l| at(x, l)).collect()
}

/// `l` starting at column `x`.
fn at(x: usize, l: Line<'static>) -> Line<'static> {
    let mut spans = vec![Span::raw(" ".repeat(x))];
    spans.extend(l.spans);
    Line::from(spans)
}

/// Two blocks side by side: `left` at column `x`, `right` at column `rx`, top-aligned.
fn beside(x: usize, left: Vec<Line<'static>>, rx: usize, right: Vec<Line<'static>>) -> Vec<Line<'static>> {
    let n = left.len().max(right.len());
    (0..n)
        .map(|i| {
            let l = left.get(i).cloned().unwrap_or_default();
            let used = x + line_w(&l);
            let mut spans = vec![Span::raw(" ".repeat(x))];
            spans.extend(l.spans);
            if let Some(r) = right.get(i) {
                spans.push(Span::raw(" ".repeat(rx.saturating_sub(used))));
                spans.extend(r.spans.clone());
            }
            Line::from(spans)
        })
        .collect()
}

/// `left` at column `x` and `right` ending at column `end`.
fn spread(x: usize, left: Vec<Span<'static>>, end: usize, right: Vec<Span<'static>>) -> Line<'static> {
    let lw: usize = left.iter().map(|s| width(&s.content)).sum();
    let rw: usize = right.iter().map(|s| width(&s.content)).sum();
    let mut spans = vec![Span::raw(" ".repeat(x))];
    spans.extend(left);
    spans.push(Span::raw(" ".repeat(end.saturating_sub(x + lw + rw).max(1))));
    spans.extend(right);
    Line::from(spans)
}

/// `s` in at most `max` columns, its end kept: `…/acme/shop`.
fn keep_end(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let mut tail: Vec<char> = vec![];
    let mut used = 1;
    for c in s.chars().rev() {
        let cw = width(&c.to_string());
        if used + cw > max {
            break;
        }
        used += cw;
        tail.push(c);
    }
    tail.reverse();
    format!("…{}", tail.into_iter().collect::<String>())
}

fn mcp_text(info: &FrontInfo) -> Option<String> {
    let on: Vec<&str> = info.mcp.iter().filter(|(_, s)| s == "connected").map(|(n, _)| n.as_str()).collect();
    (!on.is_empty()).then(|| on.join(", "))
}

/// `l` cut to `w` columns.
fn clip(l: Line<'static>, w: usize) -> Line<'static> {
    let mut used = 0;
    let mut spans = vec![];
    for s in l.spans {
        if used >= w {
            break;
        }
        let room = w - used;
        if width(&s.content) <= room {
            used += width(&s.content);
            spans.push(s);
        } else {
            let mut text = String::new();
            for c in s.content.chars() {
                let cw = width(&c.to_string());
                if used + cw > w {
                    break;
                }
                used += cw;
                text.push(c);
            }
            spans.push(Span::styled(text, s.style));
        }
    }
    Line::from(spans)
}

/// A rounded box `w` wide at column `x`, its rows padded inside.
fn boxed(x: usize, w: usize, rows: Vec<Line<'static>>, border: Style) -> Vec<Line<'static>> {
    let inner = w.saturating_sub(4);
    let mut out = vec![at(x, Line::from(Span::styled(format!("╭{}╮", "─".repeat(w.saturating_sub(2))), border)))];
    for r in rows {
        let r = clip(r, inner);
        let used = line_w(&r);
        let mut spans = vec![Span::raw(" ".repeat(x)), Span::styled("│ ", border)];
        spans.extend(r.spans);
        spans.push(Span::raw(" ".repeat(inner - used)));
        spans.push(Span::styled(" │", border));
        out.push(Line::from(spans));
    }
    out.push(at(x, Line::from(Span::styled(format!("╰{}╯", "─".repeat(w.saturating_sub(2))), border))));
    out
}

// ---- the pages ----

/// The front page for `look`, `cols` wide. A terminal too narrow for a style's
/// layout gets the bare one.
pub fn front_page(t: &Theme, look: Look, info: &FrontInfo, cols: usize) -> FrontPage {
    let need = match look {
        Look::Card => 84,
        // Essentials draws the name in one row on a narrow terminal.
        Look::Frame => 0,
        Look::Ledger | Look::Status => 80,
        Look::Glow | Look::Bare => 0,
    };
    if cols < need {
        return bare(t, info, cols);
    }
    match look {
        Look::Frame => frame(t, info, cols),
        Look::Glow => glow(t, info, cols),
        Look::Card => mark_card(t, info, cols),
        Look::Ledger => ledger(t, info, cols),
        Look::Status => status_board(t, info, cols),
        Look::Bare => bare(t, info, cols),
    }
}

/// The name in one row, for a terminal too narrow for the wordmark.
fn small_name(t: &Theme) -> Vec<Span<'static>> {
    super::brand::wordmark_text(t).spans
}

/// 1 · Essentials: the wordmark alone, centred (six rows; the compact one, four rows, when narrower), "From code to impact." under them, then the
/// input (the frame style's panel, which names the mode, the model and where
/// it runs) and one line to resume the last conversation. A server that failed
/// to start says so; everything else (the folder, the branch, the version) is
/// on the status line.
fn frame(t: &Theme, info: &FrontInfo, cols: usize) -> FrontPage {
    let one = compact_w();
    let (mut above, lw) = if cols >= WORDMARK_W + 4 {
        // The name alone, in the wordmark: no mark beside it.
        (centre_block(super::brand::wordmark(t), WORDMARK_W, cols), WORDMARK_W)
    } else if cols >= one + 4 {
        // Narrower: the compact letters.
        (centre_block(compact_wordmark(t), one, cols), one)
    } else {
        // Too narrow for the letters: the name in one row.
        (vec![centred(Line::from(small_name(t)), cols)], 6)
    };
    // The panel at least as wide as the name above it, so the logo never overhangs the input.
    let fw = cols.saturating_sub(8).clamp(cols.min(20), 96.max(lw));
    let m = (cols - fw) / 2;
    // The text column inside the panel: the lines under it start there too.
    let col = m + 2;
    let room = fw.saturating_sub(4);
    above.push(Line::default());
    above.push(centred(Line::from(Span::styled(SHORT_TAGLINE, t.dim())), cols));
    // What the session has, as a legend under the tagline.
    let key = legend(t, info, room);
    if !key.spans.is_empty() {
        above.push(centred(key, cols));
    }
    // One row of air over the box, as under it: the name, the box and the cards read as one block.
    above.push(Line::default());
    let mut below = vec![Line::default()];
    below.extend(cards(t, info.card, m, fw));
    if !info.recent.is_empty() {
        below.push(Line::default());
        below.extend(recent(t, &info.recent, m, fw));
    }
    let failed: Vec<&str> = info.mcp.iter().filter(|(_, s)| s == "failed").map(|(n, _)| n.as_str()).collect();
    if !failed.is_empty() {
        let names = failed.join(", ");
        // The whole line needs 24 columns besides the names; a narrower panel says less,
        // and one too narrow for a name says nothing rather than half a line.
        let spans = if room >= 24 + 3 {
            vec![
                Span::styled("● ", t.warning()),
                Span::styled(fit(&names, room - 24), t.dim()),
                Span::styled(" didn't start  ·  ", t.subtle()),
                Span::styled("/mcp", t.accent()),
            ]
        } else if room >= 12 {
            vec![
                Span::styled("● ", t.warning()),
                Span::styled(fit(&names, room - 9), t.dim()),
                Span::styled(" failed", t.subtle()),
            ]
        } else {
            vec![]
        };
        if !spans.is_empty() {
            below.push(Line::default());
            below.push(at(col, Line::from(spans)));
        }
    }
    // The panel names the model and where it runs.
    FrontPage { above, below, box_left: m, box_w: fw, under: true, ..Default::default() }
}

/// 2 · Centred, the name as hot metal with sparks over it and a glowing seam under it.
fn glow(t: &Theme, info: &FrontInfo, cols: usize) -> FrontPage {
    let mut above = vec![];
    let ww = wordmark_w(Letters::Glow);
    if cols >= ww + 4 {
        // Sparks rising off the letters, at fixed places.
        let spark = |hex: u32| Style::default().fg(ink(hex, Color::Yellow, t));
        let rows: [&[(usize, &str, u32)]; 2] = [
            &[(9, "·", 0xe8b860), (21, "˙", 0xf6c3cf), (33, "·", 0xe8678a)],
            &[(4, "˙", 0xcf4469), (15, "·", 0xe8b860), (27, "·", 0xf2a3b6), (40, "˙", 0xe8678a)],
        ];
        for r in rows {
            let mut spans = vec![];
            let mut x = 0;
            for (at_x, ch, hex) in r {
                spans.push(Span::raw(" ".repeat(at_x - x)));
                spans.push(Span::styled(ch.to_string(), if t.color { spark(*hex) } else { t.subtle() }));
                x = at_x + 1;
            }
            above.push(at(cols.saturating_sub(ww) / 2, Line::from(spans)));
        }
        above.extend(centre_block(wordmark(t, Letters::Glow), ww, cols));
        // The seam: brightest in the middle.
        let n = 40usize;
        let seam: Vec<Span<'static>> = (0..n)
            .map(|i| {
                let d = (i as f32 - n as f32 / 2.0).abs() / (n as f32 / 2.0);
                let hex = if d < 0.2 {
                    0xf6c3cf
                } else if d < 0.5 {
                    0xe8678a
                } else if d < 0.8 {
                    0x8e1438
                } else {
                    0x2a0a14
                };
                Span::styled("━", if t.color { Style::default().fg(ink(hex, Color::Yellow, t)) } else { t.subtle() })
            })
            .collect();
        above.push(centred(Line::from(seam), cols));
    } else {
        above.push(centred(Line::from(small_name(t)), cols));
    }
    above.push(Line::default());
    let tagline = Line::from(Span::styled(TAGLINE, t.dim()));
    above.extend(
        super::text::wrap(vec![tagline], cols.saturating_sub(4).max(8) as u16).into_iter().map(|l| centred(l, cols)),
    );
    // Wide enough for the three cards side by side.
    let bw = cols.saturating_sub(8).min(90);
    // What the session can call on, under the tagline.
    let key = legend(t, info, bw);
    if !key.spans.is_empty() {
        above.push(centred(key, cols));
    }
    above.push(Line::default());
    above.push(Line::default());
    let x = (cols - bw) / 2;
    // The cards in their colours, then the last conversations as a log.
    let mut below = vec![Line::default()];
    below.extend(cards(t, info.card, x, bw));
    if !info.recent.is_empty() {
        below.push(Line::default());
        below.extend(recent(t, &info.recent, x, bw));
    }
    FrontPage { above, below, box_left: x, box_w: bw, under: true, ..Default::default() }
}

/// 3 · A card: the mark beside the name and the session's readouts; the input under it.
fn mark_card(t: &Theme, info: &FrontInfo, cols: usize) -> FrontPage {
    let cw = cols.saturating_sub(8).min(90);
    let x = (cols - cw) / 2;
    let border = t.hairline();
    let inner = cw - 4;
    let mut rows = vec![];
    rows.push(spread(
        0,
        vec![Span::styled("kodact", t.accent()), Span::styled(format!("  v{}", info.version), t.subtle())],
        inner,
        vec![Span::styled("● ", t.success()), Span::styled("ready", t.dim())],
    ));
    rows.push(Line::from(Span::styled("─".repeat(inner), border)));
    rows.push(Line::default());
    let mut right = wordmark(t, Letters::Flat);
    right.push(Line::default());
    let tag = if inner >= MARK_W + 5 + width(TAGLINE) { TAGLINE } else { "from code to impact" };
    right.push(Line::from(Span::styled(tag, t.dim())));
    rows.extend(beside(1, mark_art(t), MARK_W + 5, right));
    rows.push(Line::default());
    // The readouts, each key after a square in its colour, as a dashboard's legend.
    let kv = |sq: Style, k: &str, v: String, d: String| {
        Line::from(vec![
            Span::styled(" ■ ", sq),
            Span::styled(format!("{k:<8}"), t.subtle()),
            Span::raw(v),
            Span::styled(d, t.subtle()),
        ])
    };
    let role = |r| t.role(r);
    rows.push(kv(role(super::palette::MAIN), "model", info.model.clone(), format!("  on {}", info.endpoint)));
    let tools = match mcp_text(info) {
        Some(n) => format!("  ·  {n}"),
        None => String::new(),
    };
    rows.push(kv(role(super::palette::AGENT_HUES[0]), "tools", format!("{} built in", info.tools), tools));
    if info.agents > 0 || info.skills > 0 {
        let skills = if info.skills > 0 { format!("  ·  {} skills", info.skills) } else { String::new() };
        rows.push(kv(role(super::palette::AGENT_HUES[1]), "agents", format!("{} kinds", info.agents), skills));
    }
    let branch = info.branch.as_ref().map(|b| format!("  ·  {b}")).unwrap_or_default();
    rows.push(kv(role(super::palette::RETURN), "folder", keep_end(&info.folder, inner.saturating_sub(30)), branch));
    // Under the input: the cards in their colours, then the last conversations as a log.
    let mut below = vec![Line::default()];
    below.extend(cards(t, info.card, x, cw));
    if !info.recent.is_empty() {
        below.push(Line::default());
        below.extend(recent(t, &info.recent, x, cw));
    }
    FrontPage { above: boxed(x, cw, rows, border), below, box_left: x, box_w: cw, ..Default::default() }
}

/// 4 · Aligned left: the name in rose outline, past work numbered beside this folder,
/// the input docked at the bottom.
fn ledger(t: &Theme, info: &FrontInfo, cols: usize) -> FrontPage {
    let m = 8;
    let end = cols - m;
    let mut header = vec![];
    let side = vec![
        Line::default(),
        Line::from(Span::styled(format!("v{}", info.version), t.subtle())),
        Line::from(Span::styled(info.model.clone(), t.dim())),
        Line::from(Span::styled(info.endpoint.clone(), t.subtle())),
    ];
    let sw = side.iter().map(line_w).max().unwrap_or(0);
    header.extend(beside(m, wordmark(t, Letters::Outline), end - sw, side));
    header.push(Line::default());
    header.push(at(m, Line::from(Span::styled("─".repeat(end - m), t.hairline()))));
    header.push(Line::default());
    let half = m + (end - m) / 2 + 4;
    let mut left = vec![Line::from(Span::styled("Pick up where you left off", t.subtle())), Line::default()];
    if info.recent.is_empty() {
        left.push(Line::from(Span::styled("Nothing yet in this folder.", t.dim())));
    }
    // The last conversations as a log: how long ago, then ↺ what it was.
    left.extend(recent_rows(t, &info.recent, half.saturating_sub(m + 4)));
    let mut right = vec![
        Line::from(Span::styled("This folder", t.subtle())),
        Line::default(),
        Line::from(keep_end(&info.folder, end.saturating_sub(half))),
    ];
    if let Some(b) = &info.branch {
        right.push(Line::from(Span::styled(format!("⎇ {b}"), t.dim())));
    }
    if let Some(n) = mcp_text(info) {
        right.push(Line::from(vec![Span::styled("● ", t.success()), Span::styled(n, t.dim())]));
    }
    // What the session can call on, a square and a count a line.
    let items = legend_items(t, info);
    if !items.is_empty() {
        right.push(Line::default());
        for (st, words) in items {
            right.push(Line::from(vec![Span::styled("■ ", st), Span::styled(words, t.dim())]));
        }
    }
    header.extend(beside(m, left, half, right));
    // The page sits centred down the screen, above the docked input.
    FrontPage { above: header, box_left: 2, box_w: cols - 4, dock: true, ..Default::default() }
}

/// 5 · The name over three boxed readouts of the session, the input as wide as them.
fn status_board(t: &Theme, info: &FrontInfo, cols: usize) -> FrontPage {
    let total = cols.saturating_sub(8).min(96);
    let x = (cols - total) / 2;
    let mut above = centre_block(wordmark(t, Letters::Shadow), wordmark_w(Letters::Shadow), cols);
    above.push(Line::default());
    above.push(Line::default());
    let tw = (total - 4) / 3;
    // Three tiles, each edged and titled in its colour: the model lavender, the tools blue,
    // the folder green.
    let tile = |tone: Style, k: &str, v: String, d: String| -> Vec<Line<'static>> {
        let edge = if t.color { tone } else { t.hairline() };
        boxed(
            0,
            tw,
            vec![
                Line::from(Span::styled(k.to_string(), tone.add_modifier(ratatui::style::Modifier::BOLD))),
                Line::from(fit(&v, tw - 4)),
                Line::from(Span::styled(fit(&d, tw - 4), t.subtle())),
            ],
            edge,
        )
    };
    // The tools and the agents on the value row; the skills and the MCP servers under them.
    let mut value = format!("{} tools", info.tools);
    if info.agents > 0 {
        value.push_str(&format!(" · {} agents", info.agents));
    }
    let mut kit = vec![];
    if info.skills > 0 {
        kit.push(format!("{} skills", info.skills));
    }
    let up = info.mcp.iter().filter(|(_, s)| s == "connected").count();
    if up > 0 {
        kit.push(format!("{up} MCP"));
    }
    let tiles = [
        tile(t.role(super::palette::MAIN), "Model", info.model.clone(), info.endpoint.clone()),
        tile(
            t.role(super::palette::AGENT_HUES[0]),
            "Tools",
            value,
            if kit.is_empty() { "no MCP servers".into() } else { kit.join(" · ") },
        ),
        tile(
            t.role(super::palette::RETURN),
            "Folder",
            keep_end(&info.folder, tw - 4),
            info.branch.clone().unwrap_or_default(),
        ),
    ];
    for r in 0..tiles[0].len() {
        let mut spans = vec![Span::raw(" ".repeat(x))];
        for (i, tl) in tiles.iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw("  "));
            }
            spans.extend(tl[r].spans.clone());
        }
        above.push(Line::from(spans));
    }
    above.push(Line::default());
    // Under the input: the cards in their colours, then the last conversations as a log.
    let mut below = vec![Line::default()];
    below.extend(cards(t, info.card, x, total));
    if !info.recent.is_empty() {
        below.push(Line::default());
        below.extend(recent(t, &info.recent, x, total));
    }
    FrontPage { above, below, box_left: x, box_w: total, ..Default::default() }
}

/// 6 · A small name in the corner, one question and the input in the middle, recent work under it.
fn bare(t: &Theme, info: &FrontInfo, cols: usize) -> FrontPage {
    // The model and endpoint on the right, when there is room for them beside the name.
    let where_ = format!("{} · {}", info.model, info.endpoint);
    let right = if cols >= 2 + 9 + 2 + width(&info.version) + 4 + width(&where_) + 2 {
        vec![Span::styled(where_, t.subtle())]
    } else {
        vec![]
    };
    // No room beside the name: the model goes under the input instead.
    let under = right.is_empty();
    let header = vec![
        Line::default(),
        spread(
            2,
            {
                let mut v = small_name(t);
                v.push(Span::styled(format!("  {}", info.version), t.subtle()));
                v
            },
            cols.saturating_sub(2),
            right,
        ),
    ];
    let bw = cols.saturating_sub(4).min(72);
    let x = (cols - bw) / 2;
    let mut above = vec![centred(Line::from(Span::styled("What shall we build today?", t.bold())), cols)];
    // What the session can call on, quietly under the question.
    let key = legend(t, info, bw);
    if !key.spans.is_empty() {
        above.push(centred(key, cols));
    }
    above.push(Line::default());
    let mut below = vec![];
    if !info.recent.is_empty() {
        below.push(Line::default());
        // The last conversations as a log, without a box: how long ago, then ↺ what it was.
        below.extend(recent_rows(t, &info.recent, bw.saturating_sub(4)).into_iter().map(|l| at(x + 2, l)));
    }
    FrontPage { header, above, below, box_left: x, box_w: bw, under, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::palette::Depth;

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(crate::tui::text::plain).collect()
    }

    const DARK: Theme = Theme { color: true, light: false, accent: None, depth: Depth::True };

    fn info() -> FrontInfo {
        FrontInfo {
            version: "0.1.0".into(),
            model: "stand-in".into(),
            endpoint: "127.0.0.1:11434".into(),
            folder: "~/acme/shop".into(),
            branch: Some("fix/cart-rounding".into()),
            mcp: vec![("jira".into(), "connected".into()), ("figma".into(), "failed".into())],
            tools: 18,
            agents: 4,
            skills: 12,
            recent: vec![("checkout rounding".into(), "2h ago".into())],
            card: None,
        }
    }

    #[test]
    fn the_wordmark_has_four_looks_and_the_mark_is_whole() {
        assert_eq!(wordmark(&DARK, Letters::Flat).len(), 5);
        assert_eq!(wordmark(&DARK, Letters::Shadow).len(), 6, "the shadow adds a pixel row");
        let heat = wordmark(&DARK, Letters::Glow);
        let fg = |l: &Line| {
            l.spans.iter().find(|s| s.content.contains('█') || s.content.contains('▀')).and_then(|s| s.style.fg)
        };
        assert_ne!(fg(&heat[0]), fg(&heat[4]), "hot at the top, cooler at the foot");
        let outline = plain(&wordmark(&DARK, Letters::Outline));
        assert!(outline.iter().any(|l| l.contains(' ')), "hollow letters");
        let a = mark_art(&DARK);
        assert_eq!(a.len(), 6);
        assert!(a.iter().all(|l| line_w(l) <= MARK_W));
    }

    #[test]
    fn every_style_fits_and_says_what_the_session_has() {
        for look in Look::ALL {
            for cols in [140, 100, 84, 60, 40] {
                let p = front_page(&DARK, look, &info(), cols);
                let rows: Vec<&Line> = p.header.iter().chain(&p.above).chain(&p.below).collect();
                for l in &rows {
                    assert!(line_w(l) <= cols, "{look:?} {cols}: {:?}", plain(std::slice::from_ref(*l)));
                }
                assert!(p.box_left + p.box_w <= cols, "{look:?} {cols}: the input fits");
                let text = rows.iter().map(|l| crate::tui::text::plain(l)).collect::<Vec<_>>().join("\n");
                assert!(text.contains("stand-in") || p.under, "{look:?} {cols}: the model shows\n{text}");
            }
        }
        let frame = plain(&front_page(&DARK, Look::Frame, &info(), 120).above).join("\n");
        assert!(!frame.contains("Welcome to"), "the name speaks for itself");
        // The wordmark: six rows, whether or not there is history; the compact name, four rows,
        // where the wordmark doesn't fit.
        let first = FrontInfo { recent: vec![], ..info() };
        let art = |p: &FrontPage| plain(&p.above).iter().filter(|l| l.contains(['▀', '▄', '█'])).count();
        assert_eq!(art(&front_page(&DARK, Look::Frame, &first, 140)), 6, "six rows on a first run");
        assert_eq!(art(&front_page(&DARK, Look::Frame, &info(), 140)), 6, "and after");
        assert_eq!(art(&front_page(&DARK, Look::Frame, &info(), WORDMARK_W + 3)), 4, "compact when narrower");
        assert!(front_page(&DARK, Look::Frame, &first, 140).above.iter().all(|l| line_w(l) <= 140));
        // The suggestion cards stay inside the panel at every width: three side by side where
        // they fit, a list of three rows where they don't, every title whole.
        for cols in [200usize, 106, 76, 56, 36, 24] {
            let p = front_page(&DARK, Look::Frame, &first, cols);
            let below = plain(&p.below);
            for l in &below {
                assert!(width(l) <= p.box_left + p.box_w, "{cols}: {l:?} runs past the panel");
            }
            if cols >= 40 {
                for (_, title, _, _) in CARDS {
                    assert!(below.iter().any(|l| l.contains(title)), "{cols}: {title}\n{below:#?}");
                }
            }
        }
        let wide = plain(&front_page(&DARK, Look::Frame, &first, 120).below);
        assert_eq!(wide.iter().filter(|l| l.matches('╭').count() == 3).count(), 1, "three cards in a row");
        let focus = FrontInfo { card: Some(1), ..first.clone() };
        let lines = front_page(&DARK, Look::Frame, &focus, 120).below;
        let edge = lines.iter().find(|l| l.spans.iter().any(|s| s.content.contains('╭'))).unwrap();
        let rose: Vec<_> = edge.spans.iter().filter(|s| s.content.contains('╭')).map(|s| s.style.fg).collect();
        assert_eq!(rose[1], DARK.accent().fg, "the card with the keyboard has a rose edge");
        assert_ne!(rose[0], DARK.accent().fg);
        let first_below = plain(&front_page(&DARK, Look::Frame, &first, 120).below).join("\n");
        assert!(first_below.contains("Write KODACT.md"), "a first run says what to try: {first_below}");
        // The panel is never narrower than the name over it.
        let p = front_page(&DARK, Look::Frame, &first, 140);
        assert!(p.box_w >= compact_w(), "{}", p.box_w);
        assert!(frame.contains(SHORT_TAGLINE));
        // The legend says what the session can call on, never the model or the branch again.
        assert!(frame.contains("■ 4 agents   ■ 12 skills   ■ 1 MCP · 18 tools"), "{frame}");
        // Essentials: what the panel or the status line already says is not repeated.
        for gone in ["Version", "tools ready", "KodAct reads", "~/acme/shop", "jira"] {
            assert!(!frame.contains(gone), "{gone}\n{frame}");
        }
        let fp = front_page(&DARK, Look::Frame, &info(), 120);
        let below = plain(&fp.below).join("\n");
        assert!(below.contains("↺ checkout rounding") && below.contains("/resume"), "{below}");
        assert!(below.contains("figma didn't start  ·  /mcp"), "a server that failed says so: {below}");
        // Text lines under the panel align with its text; the cards span the panel's edges.
        for l in plain(&fp.below).into_iter().filter(|l| !l.trim().is_empty() && !l.contains(['╭', '│', '╰'])) {
            assert_eq!(
                l.len() - l.trim_start().len(),
                fp.box_left + 2,
                "lines under the panel align with its text: {l:?}"
            );
        }
        // Every style carries the touches: the legend, the coloured cards where the input has a
        // page around it, and the last conversations as a log (`2h ago   ↺ checkout rounding`).
        let ledger = front_page(&DARK, Look::Ledger, &info(), 120);
        let ledger_text = plain(&ledger.above).join("\n");
        assert!(ledger.dock && ledger_text.contains("2h ago   ↺ checkout rounding"), "{ledger_text}");
        assert!(ledger_text.contains("■ 4 agents") && ledger_text.contains("■ 12 skills"), "{ledger_text}");
        let status = front_page(&DARK, Look::Status, &info(), 120);
        let board = plain(&status.above).join("\n");
        assert!(board.contains("Model") && board.contains("Tools") && board.contains("Folder"));
        assert!(board.contains("18 tools · 4 agents") && board.contains("12 skills · 1 MCP"), "{board}");
        for look in [Look::Glow, Look::Card, Look::Status] {
            let page = front_page(&DARK, look, &info(), 120);
            let below = plain(&page.below).join("\n");
            assert!(below.contains("Explain this project") && below.contains("[ /resume ]"), "{look:?}\n{below}");
            assert!(below.contains("2h ago   ↺ checkout rounding"), "{look:?}\n{below}");
            assert!(look.has_cards());
        }
        let glow = plain(&front_page(&DARK, Look::Glow, &info(), 120).above).join("\n");
        assert!(glow.contains("■ 4 agents   ■ 12 skills   ■ 1 MCP · 18 tools"), "{glow}");
        let card = plain(&front_page(&DARK, Look::Card, &info(), 120).above).join("\n");
        assert!(card.contains("■ agents  4 kinds  ·  12 skills"), "{card}");
        let bare = front_page(&DARK, Look::Bare, &info(), 120);
        let (bare_above, bare_below) = (plain(&bare.above).join("\n"), plain(&bare.below).join("\n"));
        assert!(bare_above.contains("■ 4 agents") && bare_below.contains("2h ago   ↺ checkout rounding"));
        assert!(!Look::Bare.has_cards() && !Look::Ledger.has_cards() && Look::Frame.has_cards());
        // Too narrow for a style's layout: the bare page.
        let narrow = front_page(&DARK, Look::Card, &info(), 60);
        assert!(plain(&narrow.header).join("").contains("KodAct"));
        // Essentials keeps its layout on a narrow terminal: the name in one row, no second question.
        assert_eq!(art(&front_page(&DARK, Look::Frame, &info(), 50)), 4, "the compact name fits 50 columns");
        let narrow = plain(&front_page(&DARK, Look::Frame, &info(), 30).above).join("\n");
        assert!(narrow.contains("KodAct") && narrow.contains(SHORT_TAGLINE), "{narrow}");
        assert!(!narrow.contains("What shall we build"), "{narrow}");
        // The name alone, in colour or not: no mark beside it, centred.
        let mono = Theme { color: false, ..DARK };
        for t in [DARK, mono] {
            let above = front_page(&t, Look::Frame, &info(), 140).above;
            let art: Vec<&Line> =
                above.iter().filter(|l| plain(&[(*l).clone()])[0].contains(['▀', '▄', '█'])).collect();
            let w = art.iter().map(|l| line_w(l)).max().unwrap();
            assert!(w <= (140 + WORDMARK_W) / 2 + 1, "only the letters, centred: {w}");
        }
    }
}
