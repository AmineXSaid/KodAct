//! Transcript layout, wrapping, collapsible thoughts, and diff rendering.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use serde_json::{json, Value};

use super::palette::Depth;
use super::text::Theme;

pub(super) const DIFF_MARK: &str = "\u{e000}kodact-diff";
/// The start of a placeholder line that stands for a completed reasoning block until laid out.
pub const THOUGHT_MARK: &str = "\u{e000}kodact-thought";
/// Maximum reading width for prose, prompts, and thoughts on wide terminals.
pub const PROSE_MAX_COLS: u16 = 104;

/// A line that stands for an edit's changes: the file (for its language), the theme and
/// the hunks. [`wrap_lines`] turns it into rows at the width of the moment.
pub(super) fn diff_placeholder(t: &Theme, path: &str, hunks: &[Value]) -> Line<'static> {
    let depth = match t.depth {
        Depth::True => "true",
        Depth::Ansi256 => "256",
        Depth::Ansi16 => "16",
    };
    let v = json!({"path": path, "color": t.color, "light": t.light, "depth": depth, "hunks": hunks});
    Line::from(vec![Span::raw(DIFF_MARK), Span::raw(v.to_string())])
}

fn is_diff_placeholder(l: &Line<'_>) -> bool {
    l.spans.len() == 2 && l.spans[0].content == DIFF_MARK
}

/// The rows a diff placeholder stands for, at `width`.
fn diff_placeholder_rows(l: &Line<'_>, width: u16, verbose: bool) -> Vec<Line<'static>> {
    let v: Value = serde_json::from_str(&l.spans[1].content).unwrap_or_default();
    let depth = match v["depth"].as_str() {
        Some("256") => Depth::Ansi256,
        Some("16") => Depth::Ansi16,
        _ => Depth::True,
    };
    let t = Theme {
        color: v["color"].as_bool().unwrap_or(false),
        light: v["light"].as_bool().unwrap_or(false),
        accent: None,
        depth,
    };
    let hunks = v["hunks"].as_array().cloned().unwrap_or_default();
    super::diff::transcript_rows(v["path"].as_str().unwrap_or(""), &hunks, &t, width, verbose)
}

/// Expand collapsible placeholders (shell boxes, diffs, thoughts) with default collapsed view.
#[cfg(test)]
pub fn lay_out(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    lay_out_mode(lines, width, false)
}

/// Lines ready to wrap at `width`, optionally expanding thoughts, truncated diffs, and shell output.
#[cfg(test)]
pub fn lay_out_mode(lines: Vec<Line<'static>>, width: u16, verbose: bool) -> Vec<Line<'static>> {
    let last_fence = lines.iter().rposition(is_fence_opener);
    let mut out = Vec::with_capacity(lines.len());
    for (idx, mut l) in lines.into_iter().enumerate() {
        match l.spans.first() {
            Some(_) if super::shellbox::is_placeholder(&l) => {
                out.extend(super::shellbox::lay_out_mode(&l, width, verbose))
            }
            Some(_) if is_diff_placeholder(&l) => out.extend(diff_placeholder_rows(&l, width, verbose)),
            Some(s) if s.content == THOUGHT_MARK && l.spans.len() == 3 => {
                let (subtle, italic) = (l.spans[0].style, l.spans[1].style);
                let v: Value = serde_json::from_str(&l.spans[2].content).unwrap_or_default();
                let secs = v["secs"].as_u64().unwrap_or(1).max(1);
                let count = v["lines"].as_u64().unwrap_or(1).max(1);
                let body = v["body"].as_str().unwrap_or("");
                out.extend(thought_rows(secs, count, body, subtle, italic, verbose));
            }
            // A table, anywhere on the line: what comes before it (the answer's mark) leads it.
            _ => match l.spans.iter().position(|s| s.content == super::text::TABLE_MARK) {
                Some(at) => {
                    let lead = l.spans[..at].to_vec();
                    out.extend(super::text::lay_out_table(lead, &l.spans[at..], width));
                }
                None => {
                    if Some(idx) == last_fence {
                        hint_fence(&mut l, width);
                    }
                    out.push(l);
                }
            },
        }
    }
    out
}

pub(super) fn is_fence_opener(l: &Line<'_>) -> bool {
    let has_gutter = l.spans.iter().any(|s| s.content == "╭─");
    let has_num = l.spans.last().is_some_and(|s| s.content.trim_start().starts_with('#'));
    has_gutter && has_num && !l.spans.iter().any(|s| s.content.contains("alt+c"))
}

pub(super) fn hint_fence(l: &mut Line<'static>, max_w: u16) {
    let used: usize = l.spans.iter().map(|s| super::text::width(&s.content)).sum();
    if (max_w as usize) >= used + 9 {
        let style = l.spans.last().map_or_else(Style::default, |s| s.style);
        l.spans.push(Span::styled(" · alt+c", style));
    }
}

pub(super) fn is_mode_banner(l: &Line<'_>) -> bool {
    l.spans.first().is_some_and(|s| s.content == "── ") && l.spans.get(1).is_some_and(|s| s.content == "◆ ")
}

/// Lay out placeholders and wrap transcript lines: structured full-width elements
/// (`shellbox`, split diffs, Markdown tables, mode banners) use full `width`, while prose,
/// thoughts, and prompts wrap to `width.min(PROSE_MAX_COLS)`. Prompt rows carrying a
/// `Line::style` background tint are padded to the prose measure so their surface forms a band.
pub fn wrap_lines(lines: Vec<Line<'static>>, width: u16, verbose: bool) -> Vec<Line<'static>> {
    let full_w = width.max(1);
    let prose_w = full_w.min(PROSE_MAX_COLS);
    let last_fence = lines.iter().rposition(is_fence_opener);
    let mut out = Vec::with_capacity(lines.len());
    for (idx, mut l) in lines.into_iter().enumerate() {
        if super::shellbox::is_placeholder(&l) {
            out.extend(super::text::wrap(super::shellbox::lay_out_mode(&l, full_w, verbose), full_w));
        } else if is_diff_placeholder(&l) {
            out.extend(super::text::wrap(diff_placeholder_rows(&l, full_w, verbose), full_w));
        } else if let Some(at) = l.spans.iter().position(|s| s.content == super::text::TABLE_MARK) {
            let lead = l.spans[..at].to_vec();
            out.extend(super::text::wrap(super::text::lay_out_table(lead, &l.spans[at..], full_w), full_w));
        } else if l.spans.first().is_some_and(|s| s.content == THOUGHT_MARK) && l.spans.len() == 3 {
            let (subtle, italic) = (l.spans[0].style, l.spans[1].style);
            let v: Value = serde_json::from_str(&l.spans[2].content).unwrap_or_default();
            let secs = v["secs"].as_u64().unwrap_or(1).max(1);
            let count = v["lines"].as_u64().unwrap_or(1).max(1);
            let body = v["body"].as_str().unwrap_or("");
            out.extend(super::text::wrap(thought_rows(secs, count, body, subtle, italic, verbose), prose_w));
        } else if is_mode_banner(&l) {
            out.extend(super::text::wrap(vec![l], full_w));
        } else {
            if Some(idx) == last_fence {
                hint_fence(&mut l, prose_w);
            }
            let band = l.style;
            for mut row in super::text::wrap(vec![l], prose_w) {
                if band.bg.is_some() {
                    let used: usize = row.spans.iter().map(|s| super::text::width(&s.content)).sum();
                    let pad = (prose_w as usize).saturating_sub(used);
                    if pad > 0 {
                        row.spans.push(Span::styled(" ".repeat(pad), band));
                    }
                    row.style = Style::default();
                }
                out.push(row);
            }
        }
    }
    out
}

pub(super) fn thought_rows(
    secs: u64,
    lines: u64,
    body: &str,
    subtle: Style,
    italic: Style,
    verbose: bool,
) -> Vec<Line<'static>> {
    if !verbose {
        let unit = if lines == 1 { "line" } else { "lines" };
        return vec![Line::from(vec![
            Span::styled("∴ ", subtle),
            Span::styled(format!("Thought for {secs}s"), italic),
            Span::styled(format!(" · {lines} {unit} · ctrl+o to show"), subtle),
        ])];
    }
    let mut out = vec![Line::from(vec![
        Span::styled("∴ ", subtle),
        Span::styled(format!("Thought for {secs}s"), italic),
        Span::styled(" · ctrl+o to hide", subtle),
    ])];
    for para in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        out.push(Line::from(vec![Span::raw("  "), Span::styled(para.to_string(), italic)]));
    }
    out
}
