//! GitHub-style side-by-side (left/right) and unified code diff rendering.
//!
//! Powers all three diff surfaces in the terminal UI:
//! 1. Inline tool results (`Edit`, `MultiEdit`, `Write`) in the transcript;
//! 2. Proposed edit previews inside permission approval dialogs;
//! 3. The interactive `/diff` viewer screen (with split/unified toggle and jump targets).
//!
//! Preserves KodAct's accessibility contract: every changed side carries a line number and a `-`
//! or `+` glyph in addition to colour, degrades cleanly across 24-bit, 256-colour, 16-colour, and
//! `NO_COLOR` terminals, and clips by Unicode display width so left and right columns never drift.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use similar::{DiffOp, TextDiff};
use unicode_width::UnicodeWidthChar;

use super::format::{DIFF_LINES, RESULT_INDENT};
use super::palette::{self, Depth};
use super::text::{self, width as text_width, Theme};

/// Outer width from which diffs are rendered side by side (left = old, right = new).
pub const SPLIT_DIFF_COLS: u16 = 96;

/// Minimum inner width inside a bordered box (`/diff` viewer or approval frame) for split layout.
pub const SPLIT_INNER_MIN: usize = 86;

/// Maximum context lines kept immediately before/after a change run in inline transcript diffs.
const TRANSCRIPT_CONTEXT: usize = 2;

/// Width of each pane's line-number + sign gutter (`"1234 - "`).
const GUTTER_COLS: usize = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SideKind {
    Context,
    Removed,
    Added,
}

#[derive(Clone, Debug)]
struct DiffHunk {
    header: Option<String>,
    old_start: u64,
    new_start: u64,
    lines: Vec<HunkLine>,
}

#[derive(Clone, Debug)]
enum HunkLine {
    Context(String),
    Removed(String),
    Added(String),
}

#[derive(Clone)]
struct NumberedLine {
    num: u64,
    text: String,
}

enum SplitItem {
    HunkHeader(String),
    Context { old_num: u64, new_num: u64, text: String },
    Pair { left: Option<(NumberedLine, Vec<bool>)>, right: Option<(NumberedLine, Vec<bool>)> },
}

struct DiffColors {
    del_bg: Option<Color>,
    add_bg: Option<Color>,
    del_gutter_bg: Option<Color>,
    add_gutter_bg: Option<Color>,
    del_word_bg: Option<Color>,
    add_word_bg: Option<Color>,
    empty_bg: Option<Color>,
    hunk_bg: Option<Color>,
}

impl DiffColors {
    fn for_theme(t: &Theme) -> Self {
        if !t.color {
            return Self {
                del_bg: None,
                add_bg: None,
                del_gutter_bg: None,
                add_gutter_bg: None,
                del_word_bg: None,
                add_word_bg: None,
                empty_bg: None,
                hunk_bg: None,
            };
        }
        match t.depth {
            Depth::True => Self {
                del_bg: Some(palette::DIFF_DEL_BG.color(Depth::True, t.light)),
                add_bg: Some(palette::DIFF_ADD_BG.color(Depth::True, t.light)),
                del_gutter_bg: Some(palette::DIFF_DEL_GUTTER_BG.color(Depth::True, t.light)),
                add_gutter_bg: Some(palette::DIFF_ADD_GUTTER_BG.color(Depth::True, t.light)),
                del_word_bg: Some(palette::DIFF_DEL_WORD_BG.color(Depth::True, t.light)),
                add_word_bg: Some(palette::DIFF_ADD_WORD_BG.color(Depth::True, t.light)),
                empty_bg: Some(palette::DIFF_EMPTY_BG.color(Depth::True, t.light)),
                hunk_bg: Some(palette::DIFF_HUNK_BG.color(Depth::True, t.light)),
            },
            Depth::Ansi256 => Self {
                del_bg: None,
                add_bg: None,
                del_gutter_bg: None,
                add_gutter_bg: None,
                del_word_bg: Some(Color::Indexed(if t.light { 217 } else { 52 })),
                add_word_bg: Some(Color::Indexed(if t.light { 157 } else { 22 })),
                empty_bg: Some(Color::Indexed(if t.light { 255 } else { 233 })),
                hunk_bg: Some(Color::Indexed(if t.light { 189 } else { 235 })),
            },
            Depth::Ansi16 => Self {
                del_bg: None,
                add_bg: None,
                del_gutter_bg: None,
                add_gutter_bg: None,
                del_word_bg: None,
                add_word_bg: None,
                empty_bg: None,
                hunk_bg: None,
            },
        }
    }
}

/// Infer syntax-highlighting language identifier from a file path.
pub fn lang_from_path(path: &str) -> &'static str {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match base.to_ascii_lowercase().as_str() {
        "dockerfile" => return "dockerfile",
        "makefile" | "gnumakefile" | "justfile" => return "makefile",
        "cmakelists.txt" => return "sh",
        _ => {}
    }
    let Some((_, ext)) = base.rsplit_once('.') else { return "" };
    match ext.to_ascii_lowercase().as_str() {
        "rs" => "rs",
        "py" | "pyi" | "pyw" => "py",
        "js" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "ts" | "mts" | "cts" => "ts",
        "tsx" => "tsx",
        "go" => "go",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "java" => "java",
        "kt" | "kts" => "kt",
        "swift" => "swift",
        "cs" => "cs",
        "scala" => "scala",
        "dart" => "dart",
        "php" => "php",
        "sh" | "bash" | "zsh" | "fish" => "sh",
        "ps1" => "ps1",
        "sql" => "sql",
        "json" | "jsonc" => "json",
        "yaml" | "yml" => "yaml",
        "toml" | "ini" | "cfg" => "toml",
        "rb" => "rb",
        "r" => "r",
        "pl" | "pm" => "perl",
        "nix" => "nix",
        "lua" => "lua",
        "hs" => "hs",
        _ => "",
    }
}

/// Normalize tabs and trailing CR so terminal cell geometry matches Unicode width.
fn normalize_code(s: &str) -> String {
    let trimmed = s.trim_end_matches('\r').trim_end_matches('\n');
    if trimmed.contains('\t') {
        trimmed.replace('\t', "    ")
    } else {
        trimmed.to_string()
    }
}

/// Tokenize a code line into alphanumeric words, whitespace runs, and individual punctuation
/// slices for word-level diffing.
fn tokenize_code(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if c.is_alphanumeric() || c == '_' {
            chars.next();
            let mut end = start + c.len_utf8();
            while let Some(&(i, ch)) = chars.peek() {
                if ch.is_alphanumeric() || ch == '_' {
                    end = i + ch.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            out.push(&s[start..end]);
        } else if c == ' ' {
            chars.next();
            let mut end = start + 1;
            while let Some(&(i, ' ')) = chars.peek() {
                end = i + 1;
                chars.next();
            }
            out.push(&s[start..end]);
        } else {
            chars.next();
            out.push(&s[start..start + c.len_utf8()]);
        }
    }
    out
}

/// Compute per-character boolean change masks `(old_mask, new_mask)` for a paired modified line.
/// Returns all-`false` masks when the two lines share too little non-whitespace structure, so
/// completely unrelated replacements stay calm instead of highlighting every character.
pub fn inline_change_masks(old_line: &str, new_line: &str) -> (Vec<bool>, Vec<bool>) {
    let old_chars_len = old_line.chars().count();
    let new_chars_len = new_line.chars().count();
    if old_line == new_line {
        return (vec![false; old_chars_len], vec![false; new_chars_len]);
    }
    let old_toks = tokenize_code(old_line);
    let new_toks = tokenize_code(new_line);
    let diff = TextDiff::from_slices(&old_toks, &new_toks);

    let mut old_mask = Vec::with_capacity(old_chars_len);
    let mut new_mask = Vec::with_capacity(new_chars_len);
    let mut shared_non_ws = 0usize;
    let total_non_ws = old_line.chars().filter(|c| !c.is_whitespace()).count()
        + new_line.chars().filter(|c| !c.is_whitespace()).count();

    for op in diff.ops() {
        match *op {
            DiffOp::Equal { old_index, len, .. } => {
                for tok in &old_toks[old_index..old_index + len] {
                    let n = tok.chars().count();
                    shared_non_ws += tok.chars().filter(|c| !c.is_whitespace()).count();
                    old_mask.extend(std::iter::repeat_n(false, n));
                    new_mask.extend(std::iter::repeat_n(false, n));
                }
            }
            DiffOp::Delete { old_index, old_len, .. } => {
                for tok in &old_toks[old_index..old_index + old_len] {
                    old_mask.extend(std::iter::repeat_n(true, tok.chars().count()));
                }
            }
            DiffOp::Insert { new_index, new_len, .. } => {
                for tok in &new_toks[new_index..new_index + new_len] {
                    new_mask.extend(std::iter::repeat_n(true, tok.chars().count()));
                }
            }
            DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                // Refine single-identifier replacements (e.g. camelCase / snake_case edits) by char.
                if old_len == 1 && new_len == 1 {
                    let ot = old_toks[old_index];
                    let nt = new_toks[new_index];
                    let oc = ot.chars().count();
                    let nc = nt.chars().count();
                    if oc >= 4 && nc >= 4 && !ot.starts_with(' ') && !nt.starts_with(' ') {
                        let o: Vec<char> = ot.chars().collect();
                        let n: Vec<char> = nt.chars().collect();
                        // A sub-word starts at an uppercase letter or after `_`; highlights snap to
                        // those edges so `calcUserTotal`→`calcOrderTotal` marks `User`/`Order`.
                        let edge = |s: &[char], i: usize| {
                            i == 0 || i == s.len() || s[i].is_uppercase() || s[i - 1] == '_' || s[i] == '_'
                        };
                        let mut pre = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
                        while pre > 0 && !(edge(&o, pre) && edge(&n, pre)) {
                            pre -= 1;
                        }
                        let max_suf = oc.min(nc) - pre;
                        let mut suf =
                            o.iter().rev().zip(n.iter().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
                        while suf > 0 && !(edge(&o, oc - suf) && edge(&n, nc - suf)) {
                            suf -= 1;
                        }
                        let sub_shared = pre + suf;
                        // Worth refining only when the identifiers share a real part (≥ a third).
                        if 3 * sub_shared >= oc.min(nc) {
                            shared_non_ws += sub_shared;
                            old_mask.extend((0..oc).map(|i| i >= pre && i < oc - suf));
                            new_mask.extend((0..nc).map(|i| i >= pre && i < nc - suf));
                            continue;
                        }
                    }
                }
                for tok in &old_toks[old_index..old_index + old_len] {
                    old_mask.extend(std::iter::repeat_n(true, tok.chars().count()));
                }
                for tok in &new_toks[new_index..new_index + new_len] {
                    new_mask.extend(std::iter::repeat_n(true, tok.chars().count()));
                }
            }
        }
    }

    // Pure indentation changes pass when non-ws is empty; otherwise require >= 25% shared code.
    if total_non_ws > 0 && 4 * (2 * shared_non_ws) < total_non_ws {
        return (vec![false; old_chars_len], vec![false; new_chars_len]);
    }
    (old_mask, new_mask)
}

/// Overlay row background tint and intra-line word-change highlights onto syntax-highlighted spans.
fn style_code_spans(
    body: &str,
    lang: &str,
    kind: SideKind,
    changed: &[bool],
    t: &Theme,
    colors: &DiffColors,
) -> (Vec<Span<'static>>, Option<Color>) {
    let row_bg = match kind {
        SideKind::Context => None,
        SideKind::Removed => colors.del_bg,
        SideKind::Added => colors.add_bg,
    };
    let word_bg = match kind {
        SideKind::Context => None,
        SideKind::Removed => colors.del_word_bg,
        SideKind::Added => colors.add_word_bg,
    };

    let base_spans = if !lang.is_empty() && t.color && t.depth != Depth::Ansi16 {
        text::highlight(body, lang, t)
    } else {
        let base_st = match kind {
            SideKind::Context => {
                if t.color {
                    t.role(palette::CODE_TEXT)
                } else {
                    Style::default()
                }
            }
            SideKind::Removed => {
                if row_bg.is_some() {
                    t.role(palette::CODE_TEXT)
                } else {
                    t.removed()
                }
            }
            SideKind::Added => {
                if row_bg.is_some() {
                    t.role(palette::CODE_TEXT)
                } else {
                    t.added()
                }
            }
        };
        vec![Span::styled(body.to_string(), base_st)]
    };

    let strong_fg = t.role(palette::STRONG).fg;
    let comment_fg = t.role(palette::CODE_COMMENT).fg;
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut char_idx = 0usize;

    for sp in base_spans {
        for ch in sp.content.chars() {
            let is_word_diff = changed.get(char_idx).copied().unwrap_or(false);
            char_idx += 1;
            let mut st = sp.style;
            if is_word_diff {
                if let Some(wbg) = word_bg {
                    st = st.bg(wbg).add_modifier(Modifier::BOLD);
                    // Lift quiet comment ink on word-diff chips so contrast stays >= 7:1.
                    if st.fg == comment_fg {
                        if let Some(sfg) = strong_fg {
                            st = st.fg(sfg);
                        }
                    }
                } else {
                    st = st.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                }
            } else if let Some(rbg) = row_bg {
                st = st.bg(rbg);
            }
            match out.last_mut() {
                Some(prev) if prev.style == st => prev.content.to_mut().push(ch),
                _ => out.push(Span::styled(ch.to_string(), st)),
            }
        }
    }

    (out, row_bg)
}

/// Clip `spans` to at most `target_w` display columns (with `…` on overflow) and optionally pad
/// trailing columns to `target_w` so split columns align cleanly.
fn fit_and_pad_spans(
    spans: Vec<Span<'static>>,
    target_w: usize,
    pad_to_width: bool,
    pad_bg: Option<Color>,
    dim_fg: Style,
) -> Vec<Span<'static>> {
    if target_w == 0 {
        return Vec::new();
    }
    let total_w: usize = spans.iter().map(|s| text_width(&s.content)).sum();
    let pad_style = match pad_bg {
        Some(bg) => Style::default().bg(bg),
        None => Style::default(),
    };
    if total_w <= target_w {
        let mut out = spans;
        if pad_to_width && total_w < target_w {
            out.push(Span::styled(" ".repeat(target_w - total_w), pad_style));
        }
        return out;
    }

    // Overflow: reserve 1 column for `…` when target_w >= 2.
    let keep = if target_w >= 2 { target_w - 1 } else { target_w };
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    'outer: for sp in spans {
        let mut buf = String::new();
        for ch in sp.content.chars() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cw > keep {
                if !buf.is_empty() {
                    out.push(Span::styled(buf, sp.style));
                }
                break 'outer;
            }
            buf.push(ch);
            used += cw;
        }
        if !buf.is_empty() {
            out.push(Span::styled(buf, sp.style));
        }
    }
    if target_w >= 2 {
        let mut ell = dim_fg;
        if let Some(bg) = pad_bg {
            ell = ell.bg(bg);
        }
        out.push(Span::styled("…", ell));
        used += 1;
    }
    if pad_to_width && used < target_w {
        out.push(Span::styled(" ".repeat(target_w - used), pad_style));
    }
    out
}

/// Format one pane (`pane_w` columns wide) of a split diff row.
fn render_split_pane(
    cell: Option<(&NumberedLine, SideKind, &[bool])>,
    pane_w: usize,
    pad_right: bool,
    lang: &str,
    t: &Theme,
    colors: &DiffColors,
) -> Vec<Span<'static>> {
    if pane_w == 0 {
        return Vec::new();
    }
    let Some((line, kind, mask)) = cell else {
        let st = match colors.empty_bg {
            Some(bg) => Style::default().bg(bg),
            None => Style::default(),
        };
        return if pad_right { vec![Span::styled(" ".repeat(pane_w), st)] } else { Vec::new() };
    };

    let (sign, mut gutter_st, gutter_bg) = match kind {
        SideKind::Context => (' ', t.subtle(), None),
        SideKind::Removed => ('-', t.removed(), colors.del_gutter_bg),
        SideKind::Added => ('+', t.added(), colors.add_gutter_bg),
    };
    if let Some(gbg) = gutter_bg {
        gutter_st = gutter_st.bg(gbg);
    }
    let gutter_text = format!("{:>4} {sign} ", line.num);
    if pane_w <= GUTTER_COLS {
        return fit_and_pad_spans(vec![Span::styled(gutter_text, gutter_st)], pane_w, pad_right, gutter_bg, t.dim());
    }

    let mut out = vec![Span::styled(gutter_text, gutter_st)];
    let code_w = pane_w - GUTTER_COLS;
    let (code_spans, row_bg) = style_code_spans(&line.text, lang, kind, mask, t, colors);
    let pad_code = pad_right || row_bg.is_some();
    out.extend(fit_and_pad_spans(code_spans, code_w, pad_code, row_bg, t.dim()));
    out
}

/// Format one single-column unified diff row (`avail_w` columns wide).
#[allow(clippy::too_many_arguments)]
fn render_unified_line(
    old_num: Option<u64>,
    new_num: Option<u64>,
    kind: SideKind,
    body: &str,
    mask: &[bool],
    avail_w: usize,
    two_col_nums: bool,
    lang: &str,
    t: &Theme,
    colors: &DiffColors,
) -> Vec<Span<'static>> {
    let (sign, mut gutter_st, gutter_bg) = match kind {
        SideKind::Context => (' ', t.subtle(), None),
        SideKind::Removed => ('-', t.removed(), colors.del_gutter_bg),
        SideKind::Added => ('+', t.added(), colors.add_gutter_bg),
    };
    if let Some(gbg) = gutter_bg {
        gutter_st = gutter_st.bg(gbg);
    }
    let gutter_text = if two_col_nums {
        let o = old_num.map(|n| format!("{n:>4}")).unwrap_or_else(|| "    ".into());
        let n = new_num.map(|n| format!("{n:>4}")).unwrap_or_else(|| "    ".into());
        format!("{o} {n} {sign} ")
    } else {
        let num = match kind {
            SideKind::Removed => old_num,
            SideKind::Added | SideKind::Context => new_num.or(old_num),
        }
        .unwrap_or(1);
        format!("{num:>4} {sign} ")
    };
    let gw = text_width(&gutter_text);
    if avail_w <= gw {
        return fit_and_pad_spans(vec![Span::styled(gutter_text, gutter_st)], avail_w, false, gutter_bg, t.dim());
    }
    let mut out = vec![Span::styled(gutter_text, gutter_st)];
    let code_w = avail_w - gw;
    let (code_spans, row_bg) = style_code_spans(body, lang, kind, mask, t, colors);
    out.extend(fit_and_pad_spans(code_spans, code_w, row_bg.is_some(), row_bg, t.dim()));
    out
}

/// Format a `@@ ... @@` hunk header row.
fn render_hunk_header(header: &str, avail_w: usize, t: &Theme, colors: &DiffColors) -> Vec<Span<'static>> {
    let mut st = t.info();
    if let Some(bg) = colors.hunk_bg {
        st = st.bg(bg);
    }
    fit_and_pad_spans(
        vec![Span::styled(header.to_string(), st)],
        avail_w,
        colors.hunk_bg.is_some(),
        colors.hunk_bg,
        t.dim(),
    )
}

/// Pair removals and additions inside a sequence of [`DiffHunk`]s into [`SplitItem`]s.
fn build_split_items(hunks: &[DiffHunk], show_headers: bool) -> Vec<SplitItem> {
    let mut items = Vec::new();
    for (hi, h) in hunks.iter().enumerate() {
        if show_headers {
            if let Some(hdr) = &h.header {
                items.push(SplitItem::HunkHeader(hdr.clone()));
            } else if hi > 0 {
                items.push(SplitItem::HunkHeader(format!("@@ -{} +{} @@", h.old_start, h.new_start)));
            }
        } else if hi > 0 {
            items.push(SplitItem::HunkHeader(format!("@@ -{} +{} @@", h.old_start, h.new_start)));
        }

        let mut old_n = h.old_start;
        let mut new_n = h.new_start;
        let mut rem: Vec<NumberedLine> = Vec::new();
        let mut add: Vec<NumberedLine> = Vec::new();

        let flush = |rem: &mut Vec<NumberedLine>, add: &mut Vec<NumberedLine>, items: &mut Vec<SplitItem>| {
            let pairs = rem.len().max(add.len());
            for i in 0..pairs {
                let (l_opt, r_opt) = match (rem.get(i), add.get(i)) {
                    (Some(l), Some(r)) => {
                        let (lm, rm) = inline_change_masks(&l.text, &r.text);
                        (Some((l.clone(), lm)), Some((r.clone(), rm)))
                    }
                    (Some(l), None) => (Some((l.clone(), vec![false; l.text.chars().count()])), None),
                    (None, Some(r)) => (None, Some((r.clone(), vec![false; r.text.chars().count()]))),
                    (None, None) => (None, None),
                };
                items.push(SplitItem::Pair { left: l_opt, right: r_opt });
            }
            rem.clear();
            add.clear();
        };

        for line in &h.lines {
            match line {
                HunkLine::Removed(s) => {
                    if !add.is_empty() {
                        flush(&mut rem, &mut add, &mut items);
                    }
                    rem.push(NumberedLine { num: old_n, text: s.clone() });
                    old_n += 1;
                }
                HunkLine::Added(s) => {
                    add.push(NumberedLine { num: new_n, text: s.clone() });
                    new_n += 1;
                }
                HunkLine::Context(s) => {
                    if !rem.is_empty() || !add.is_empty() {
                        flush(&mut rem, &mut add, &mut items);
                    }
                    items.push(SplitItem::Context { old_num: old_n, new_num: new_n, text: s.clone() });
                    old_n += 1;
                    new_n += 1;
                }
            }
        }
        if !rem.is_empty() || !add.is_empty() {
            flush(&mut rem, &mut add, &mut items);
        }
    }
    items
}

/// Trim context lines in each hunk so at most `keep` lines immediately precede/follow a change.
fn trim_context(hunk: &DiffHunk, keep: usize) -> Vec<DiffHunk> {
    let is_change: Vec<bool> = hunk.lines.iter().map(|l| !matches!(l, HunkLine::Context(_))).collect();
    if !is_change.iter().any(|&c| c) {
        return Vec::new();
    }
    let len = hunk.lines.len();
    let mut include = vec![false; len];
    for (i, &ch) in is_change.iter().enumerate() {
        if ch {
            let start = i.saturating_sub(keep);
            let end = (i + keep + 1).min(len);
            for slot in &mut include[start..end] {
                *slot = true;
            }
        }
    }

    let mut out = Vec::new();
    let mut old_n = hunk.old_start;
    let mut new_n = hunk.new_start;
    let mut cur: Option<DiffHunk> = None;

    for (idx, line) in hunk.lines.iter().enumerate() {
        if include[idx] {
            let h = cur.get_or_insert_with(|| DiffHunk {
                header: None,
                old_start: old_n,
                new_start: new_n,
                lines: Vec::new(),
            });
            h.lines.push(line.clone());
        } else if let Some(done) = cur.take() {
            out.push(done);
        }
        match line {
            HunkLine::Removed(_) => old_n += 1,
            HunkLine::Added(_) => new_n += 1,
            HunkLine::Context(_) => {
                old_n += 1;
                new_n += 1;
            }
        }
    }
    if let Some(done) = cur {
        out.push(done);
    }
    out
}

/// Parse `structuredPatch` JSON hunks from `Edit`, `MultiEdit`, or `Write`.
fn parse_structured_hunks(hunks: &[Value]) -> Vec<DiffHunk> {
    let mut out = Vec::new();
    for h in hunks {
        let old_start = h["oldStart"].as_u64().unwrap_or(1);
        let new_start = h["newStart"].as_u64().unwrap_or(1);
        let mut lines = Vec::new();
        for raw in h["lines"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(rest) = raw.strip_prefix('-') {
                lines.push(HunkLine::Removed(normalize_code(rest)));
            } else if let Some(rest) = raw.strip_prefix('+') {
                lines.push(HunkLine::Added(normalize_code(rest)));
            } else if let Some(rest) = raw.strip_prefix(' ') {
                lines.push(HunkLine::Context(normalize_code(rest)));
            }
        }
        if !lines.is_empty() {
            out.push(DiffHunk { header: None, old_start, new_start, lines });
        }
    }
    out
}

/// Whether `structuredPatch` hunks exceed the collapsed inline row budget (`Ctrl+O` expands).
pub fn is_collapsible(hunks: &[Value]) -> bool {
    let parsed: Vec<DiffHunk> =
        parse_structured_hunks(hunks).iter().flat_map(|h| trim_context(h, TRANSCRIPT_CONTEXT)).collect();
    let changed: usize =
        parsed.iter().flat_map(|h| &h.lines).filter(|l| matches!(l, HunkLine::Removed(_) | HunkLine::Added(_))).count();
    changed > DIFF_LINES
}

/// Render an inline tool result's diff (`Edit`, `MultiEdit`, `Write`) at `width`:
/// GitHub split left/right preview when `width >= SPLIT_DIFF_COLS`, unified when narrower.
pub fn transcript_rows(file_path: &str, hunks: &[Value], t: &Theme, width: u16, verbose: bool) -> Vec<Line<'static>> {
    let raw_hunks = parse_structured_hunks(hunks);
    let trimmed: Vec<DiffHunk> = raw_hunks.iter().flat_map(|h| trim_context(h, TRANSCRIPT_CONTEXT)).collect();
    let total_changed: usize = trimmed
        .iter()
        .flat_map(|h| &h.lines)
        .filter(|l| matches!(l, HunkLine::Removed(_) | HunkLine::Added(_)))
        .count();
    if total_changed == 0 {
        return Vec::new();
    }

    let lang = lang_from_path(file_path);
    let colors = DiffColors::for_theme(t);
    let items = build_split_items(&trimmed, false);
    let indent_w = RESULT_INDENT.len();
    let avail = (width as usize).saturating_sub(indent_w).max(1);
    let max_changed_rows = if verbose { usize::MAX } else { DIFF_LINES };
    let mut out = Vec::new();
    let mut shown_changed = 0usize;
    let mut change_rows = 0usize;

    if width >= SPLIT_DIFF_COLS && avail >= SPLIT_INNER_MIN {
        let left_w = (avail - 3) / 2;
        let right_w = avail - 3 - left_w;
        for item in &items {
            match item {
                SplitItem::HunkHeader(hdr) => {
                    if change_rows >= max_changed_rows {
                        break;
                    }
                    let mut spans = vec![Span::raw(RESULT_INDENT)];
                    spans.extend(render_hunk_header(hdr, avail, t, &colors));
                    out.push(Line::from(spans));
                }
                SplitItem::Context { old_num, new_num, text } => {
                    if change_rows >= max_changed_rows {
                        break;
                    }
                    let l = NumberedLine { num: *old_num, text: text.clone() };
                    let r = NumberedLine { num: *new_num, text: text.clone() };
                    let mut spans = vec![Span::raw(RESULT_INDENT)];
                    spans.extend(render_split_pane(Some((&l, SideKind::Context, &[])), left_w, true, lang, t, &colors));
                    spans.push(Span::styled(" │ ", t.hairline()));
                    spans.extend(render_split_pane(
                        Some((&r, SideKind::Context, &[])),
                        right_w,
                        false,
                        lang,
                        t,
                        &colors,
                    ));
                    out.push(Line::from(spans));
                }
                SplitItem::Pair { left, right } => {
                    if change_rows >= max_changed_rows {
                        break;
                    }
                    change_rows += 1;
                    shown_changed += usize::from(left.is_some()) + usize::from(right.is_some());
                    let l_ref = left.as_ref().map(|(l, m)| (l, SideKind::Removed, m.as_slice()));
                    let r_ref = right.as_ref().map(|(r, m)| (r, SideKind::Added, m.as_slice()));
                    let mut spans = vec![Span::raw(RESULT_INDENT)];
                    spans.extend(render_split_pane(l_ref, left_w, true, lang, t, &colors));
                    spans.push(Span::styled(" │ ", t.hairline()));
                    spans.extend(render_split_pane(r_ref, right_w, true, lang, t, &colors));
                    out.push(Line::from(spans));
                }
            }
        }
    } else {
        for item in &items {
            match item {
                SplitItem::HunkHeader(hdr) => {
                    if change_rows >= max_changed_rows {
                        break;
                    }
                    let mut spans = vec![Span::raw(RESULT_INDENT)];
                    spans.extend(render_hunk_header(hdr, avail, t, &colors));
                    out.push(Line::from(spans));
                }
                SplitItem::Context { old_num, new_num, text } => {
                    if change_rows >= max_changed_rows {
                        break;
                    }
                    let mut spans = vec![Span::raw(RESULT_INDENT)];
                    spans.extend(render_unified_line(
                        Some(*old_num),
                        Some(*new_num),
                        SideKind::Context,
                        text,
                        &[],
                        avail,
                        false,
                        lang,
                        t,
                        &colors,
                    ));
                    out.push(Line::from(spans));
                }
                SplitItem::Pair { left, right } => {
                    if let Some((l, lm)) = left {
                        if change_rows >= max_changed_rows {
                            break;
                        }
                        change_rows += 1;
                        shown_changed += 1;
                        let mut spans = vec![Span::raw(RESULT_INDENT)];
                        spans.extend(render_unified_line(
                            Some(l.num),
                            None,
                            SideKind::Removed,
                            &l.text,
                            lm,
                            avail,
                            false,
                            lang,
                            t,
                            &colors,
                        ));
                        out.push(Line::from(spans));
                    }
                    if let Some((r, rm)) = right {
                        if change_rows >= max_changed_rows {
                            break;
                        }
                        change_rows += 1;
                        shown_changed += 1;
                        let mut spans = vec![Span::raw(RESULT_INDENT)];
                        spans.extend(render_unified_line(
                            None,
                            Some(r.num),
                            SideKind::Added,
                            &r.text,
                            rm,
                            avail,
                            false,
                            lang,
                            t,
                            &colors,
                        ));
                        out.push(Line::from(spans));
                    }
                }
            }
        }
    }

    if total_changed > shown_changed {
        out.push(Line::from(Span::styled(
            format!("{RESULT_INDENT}… {} more changed lines", total_changed - shown_changed),
            t.dim(),
        )));
    }
    out
}

/// Five-block GitHub diffstat bar (`■■■▪▪`) proportional to additions and removals.
pub fn diffstat_spans(added: usize, removed: usize, t: &Theme) -> Vec<Span<'static>> {
    const CELLS: usize = 5;
    let total = added + removed;
    if total == 0 || !t.color {
        return Vec::new();
    }
    let (add_n, rem_n) = if total <= CELLS {
        (added, removed)
    } else {
        let mut a = (added * CELLS) / total;
        let mut r = (removed * CELLS) / total;
        if added > 0 && a == 0 {
            a = 1;
        }
        if removed > 0 && r == 0 {
            r = 1;
        }
        while a + r < CELLS {
            if added >= removed {
                a += 1;
            } else {
                r += 1;
            }
        }
        while a + r > CELLS {
            if a > r && a > 1 {
                a -= 1;
            } else if r > 1 {
                r -= 1;
            } else {
                break;
            }
        }
        (a, r)
    };
    let rest = CELLS.saturating_sub(add_n + rem_n);
    let mut out = Vec::new();
    if add_n > 0 {
        out.push(Span::styled("■".repeat(add_n), t.added()));
    }
    if rem_n > 0 {
        out.push(Span::styled("■".repeat(rem_n), t.removed()));
    }
    if rest > 0 {
        out.push(Span::styled("▪".repeat(rest), t.hairline()));
    }
    out
}

/// Compute hunks between `old_text` and `new_text` using `similar::TextDiff`.
fn diff_texts_to_hunks(old_text: &str, new_text: &str, context_radius: usize) -> (Vec<DiffHunk>, usize, usize) {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut hunks = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;

    for group in diff.grouped_ops(context_radius) {
        let Some(first) = group.first() else { continue };
        let old_start = (first.old_range().start + 1) as u64;
        let new_start = (first.new_range().start + 1) as u64;
        let mut lines = Vec::new();
        for op in group {
            for change in diff.iter_changes(&op) {
                let text = normalize_code(change.value());
                match change.tag() {
                    similar::ChangeTag::Delete => {
                        removed += 1;
                        lines.push(HunkLine::Removed(text));
                    }
                    similar::ChangeTag::Insert => {
                        added += 1;
                        lines.push(HunkLine::Added(text));
                    }
                    similar::ChangeTag::Equal => {
                        lines.push(HunkLine::Context(text));
                    }
                }
            }
        }
        if !lines.is_empty() {
            hunks.push(DiffHunk { header: None, old_start, new_start, lines });
        }
    }
    (hunks, added, removed)
}

/// Render a proposed edit (`Edit`, `MultiEdit`, `Write`) for the permission approval dialog.
pub fn approval_rows(tool: &str, input: &Value, display_path: &str, t: &Theme, inner_w: usize) -> Vec<Line<'static>> {
    const MAX_PREVIEW_ROWS: usize = 200;
    let raw_path = input["file_path"].as_str().unwrap_or(display_path);
    let lang = lang_from_path(raw_path);
    let colors = DiffColors::for_theme(t);

    let (hunks, added, removed) = match tool {
        "Edit" => diff_texts_to_hunks(
            input["old_string"].as_str().unwrap_or(""),
            input["new_string"].as_str().unwrap_or(""),
            2,
        ),
        "MultiEdit" => {
            let mut all_hunks = Vec::new();
            let mut tot_a = 0;
            let mut tot_r = 0;
            for e in input["edits"].as_array().into_iter().flatten().take(20) {
                let (hs, a, r) = diff_texts_to_hunks(
                    e["old_string"].as_str().unwrap_or(""),
                    e["new_string"].as_str().unwrap_or(""),
                    2,
                );
                all_hunks.extend(hs);
                tot_a += a;
                tot_r += r;
            }
            (all_hunks, tot_a, tot_r)
        }
        "Write" => {
            let content = input["content"].as_str().unwrap_or("");
            let lines: Vec<HunkLine> = content.lines().map(|l| HunkLine::Added(normalize_code(l))).collect();
            let n = lines.len();
            let hs = if lines.is_empty() {
                Vec::new()
            } else {
                vec![DiffHunk { header: None, old_start: 1, new_start: 1, lines }]
            };
            (hs, n, 0)
        }
        _ => return Vec::new(),
    };

    let mut out = Vec::new();
    // File summary header with +added -removed and GitHub diffstat blocks.
    let mut head_spans = vec![
        Span::raw("  "),
        Span::styled(display_path.to_string(), t.bold()),
        Span::raw("  "),
        Span::styled(format!("+{added}"), t.added()),
        Span::raw(" "),
        Span::styled(format!("-{removed}"), t.removed()),
    ];
    let stat = diffstat_spans(added, removed, t);
    if !stat.is_empty() {
        head_spans.push(Span::raw("  "));
        head_spans.extend(stat);
    }
    out.push(Line::from(head_spans));

    let avail = inner_w.saturating_sub(2).max(1);
    let split = tool != "Write" && avail >= SPLIT_INNER_MIN;
    let items = build_split_items(&hunks, false);

    if split {
        let left_w = (avail - 3) / 2;
        let right_w = avail - 3 - left_w;
        out.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("     {:<w$}", "old", w = left_w.saturating_sub(5)), t.subtle()),
            Span::styled(" │ ", t.hairline()),
            Span::styled("     new", t.subtle()),
        ]));
        for (count, item) in items.iter().enumerate() {
            if count >= MAX_PREVIEW_ROWS {
                out.push(Line::from(Span::styled(format!("    … {} more rows", items.len() - count), t.dim())));
                break;
            }
            match item {
                SplitItem::HunkHeader(hdr) => {
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(render_hunk_header(hdr, avail, t, &colors));
                    out.push(Line::from(spans));
                }
                SplitItem::Context { old_num, new_num, text } => {
                    let l = NumberedLine { num: *old_num, text: text.clone() };
                    let r = NumberedLine { num: *new_num, text: text.clone() };
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(render_split_pane(Some((&l, SideKind::Context, &[])), left_w, true, lang, t, &colors));
                    spans.push(Span::styled(" │ ", t.hairline()));
                    spans.extend(render_split_pane(
                        Some((&r, SideKind::Context, &[])),
                        right_w,
                        false,
                        lang,
                        t,
                        &colors,
                    ));
                    out.push(Line::from(spans));
                }
                SplitItem::Pair { left, right } => {
                    let l_ref = left.as_ref().map(|(l, m)| (l, SideKind::Removed, m.as_slice()));
                    let r_ref = right.as_ref().map(|(r, m)| (r, SideKind::Added, m.as_slice()));
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(render_split_pane(l_ref, left_w, true, lang, t, &colors));
                    spans.push(Span::styled(" │ ", t.hairline()));
                    spans.extend(render_split_pane(r_ref, right_w, true, lang, t, &colors));
                    out.push(Line::from(spans));
                }
            }
        }
    } else {
        let mut count = 0usize;
        'uni: for item in &items {
            match item {
                SplitItem::HunkHeader(hdr) => {
                    if count >= MAX_PREVIEW_ROWS {
                        break 'uni;
                    }
                    count += 1;
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(render_hunk_header(hdr, avail, t, &colors));
                    out.push(Line::from(spans));
                }
                SplitItem::Context { old_num, new_num, text } => {
                    if count >= MAX_PREVIEW_ROWS {
                        break 'uni;
                    }
                    count += 1;
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(render_unified_line(
                        Some(*old_num),
                        Some(*new_num),
                        SideKind::Context,
                        text,
                        &[],
                        avail,
                        false,
                        lang,
                        t,
                        &colors,
                    ));
                    out.push(Line::from(spans));
                }
                SplitItem::Pair { left, right } => {
                    if let Some((l, lm)) = left {
                        if count >= MAX_PREVIEW_ROWS {
                            break 'uni;
                        }
                        count += 1;
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(render_unified_line(
                            Some(l.num),
                            None,
                            SideKind::Removed,
                            &l.text,
                            lm,
                            avail,
                            false,
                            lang,
                            t,
                            &colors,
                        ));
                        out.push(Line::from(spans));
                    }
                    if let Some((r, rm)) = right {
                        if count >= MAX_PREVIEW_ROWS {
                            break 'uni;
                        }
                        count += 1;
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(render_unified_line(
                            None,
                            Some(r.num),
                            SideKind::Added,
                            &r.text,
                            rm,
                            avail,
                            false,
                            lang,
                            t,
                            &colors,
                        ));
                        out.push(Line::from(spans));
                    }
                }
            }
        }
        let total_uni: usize = items
            .iter()
            .map(|it| match it {
                SplitItem::Pair { left, right } => usize::from(left.is_some()) + usize::from(right.is_some()),
                _ => 1,
            })
            .sum();
        if total_uni > count {
            out.push(Line::from(Span::styled(format!("    … {} more lines", total_uni - count), t.dim())));
        }
    }
    out
}

// ---- Interactive `/diff` viewer layout ----

/// One laid-out row of a `/diff` [`kodact_core::commands::screens::Screen`].
pub struct ViewerDiffRow {
    pub spans: Vec<Span<'static>>,
    pub action: Option<kodact_core::commands::screens::RowAction>,
    /// Index of the originating row in `Screen::rows`, used to keep cursor/scroll/back anchored
    /// across split/unified toggles and terminal resizes.
    pub src_idx: usize,
}

/// Whether `screen` is a `/diff` screen capable of GitHub split/unified code preview.
pub fn is_diff_screen(screen: &kodact_core::commands::screens::Screen) -> bool {
    screen.title.starts_with("Uncommitted changes") || screen.title.starts_with("Files KodAct changed")
}

/// Parse `@@ -old[,count] +new[,count] @@` into `(old_start, new_start)`.
fn parse_hunk_header_nums(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("@@ -")?;
    let (header_nums, _) = rest.split_once(" @@")?;
    let (old_part, new_part) = header_nums.split_once(" +")?;
    let old_start = old_part.split(',').next()?.parse::<u64>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<u64>().ok()?;
    Some((old_start, new_start))
}

/// Build layout-resolved rows for `/diff` at `inner_w` columns (`w - 6` inside `viewer`).
/// Returns `None` on narrow terminals (`inner_w < 60`) so the compact 1:1 fallback runs unchanged.
pub fn viewer_diff_rows(
    screen: &kodact_core::commands::screens::Screen,
    t: &Theme,
    inner_w: usize,
    split_pref: bool,
) -> Option<Vec<ViewerDiffRow>> {
    use kodact_core::commands::screens::{RowAction, Tone};

    if !is_diff_screen(screen) || inner_w < 60 {
        return None;
    }

    let use_split = split_pref && inner_w >= SPLIT_INNER_MIN;
    let colors = DiffColors::for_theme(t);

    // Collect all jump targets from the summary table so we know where each file section starts.
    let mut file_starts: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (idx, row) in screen.rows.iter().enumerate() {
        if let Some(RowAction::Jump(target)) = row.action {
            file_starts.insert(target, idx);
        }
    }
    if file_starts.is_empty() {
        return None;
    }

    let mut out: Vec<ViewerDiffRow> = Vec::new();
    let mut jump_remap: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();

    let mut i = 0usize;
    while i < screen.rows.len() {
        if file_starts.contains_key(&i) {
            // Start of a file diff section (`Row::text(name, Tone::Bold)`).
            let file_src_idx = i;
            let file_name = screen.rows[i].plain();
            let lang = lang_from_path(&file_name);
            let rendered_header_idx = out.len();
            jump_remap.insert(file_src_idx, rendered_header_idx);
            i += 1;

            // Gather this file's hunks until the next blank/file/Confirm row.
            let mut hunks: Vec<(usize, DiffHunk)> = Vec::new();
            let mut added_count = 0usize;
            let mut removed_count = 0usize;

            while i < screen.rows.len() && !file_starts.contains_key(&i) {
                let row = &screen.rows[i];
                if row.spans.is_empty() || row.action.is_some() {
                    break;
                }
                let plain = row.plain();
                let tone = row.spans.first().map(|s| s.tone).unwrap_or(Tone::Plain);
                if plain.starts_with("@@ ") {
                    let (old_start, new_start) = parse_hunk_header_nums(&plain).unwrap_or((1, 1));
                    hunks.push((i, DiffHunk { header: Some(plain), old_start, new_start, lines: Vec::new() }));
                } else if let Some((_, cur)) = hunks.last_mut() {
                    match tone {
                        Tone::Removed => {
                            let body = plain.strip_prefix('-').unwrap_or(&plain);
                            removed_count += 1;
                            cur.lines.push(HunkLine::Removed(normalize_code(body)));
                        }
                        Tone::Added => {
                            let body = plain.strip_prefix('+').unwrap_or(&plain);
                            added_count += 1;
                            cur.lines.push(HunkLine::Added(normalize_code(body)));
                        }
                        Tone::Plain if !plain.starts_with('\\') => {
                            let body = plain.strip_prefix(' ').unwrap_or(&plain);
                            cur.lines.push(HunkLine::Context(normalize_code(body)));
                        }
                        _ => {}
                    }
                }
                i += 1;
            }

            // 1. File banner row (`── src/lib.rs ────────────── +30 -1`).
            let counts = format!(" +{added_count} -{removed_count}");
            let label = format!("── {file_name} ");
            let rule_len = inner_w.saturating_sub(text_width(&label) + text_width(&counts)).max(2);
            out.push(ViewerDiffRow {
                spans: vec![
                    Span::styled("── ", t.hairline()),
                    Span::styled(format!("{file_name} "), t.bold()),
                    Span::styled("─".repeat(rule_len), t.hairline()),
                    Span::raw(" "),
                    Span::styled(format!("+{added_count}"), t.added()),
                    Span::raw(" "),
                    Span::styled(format!("-{removed_count}"), t.removed()),
                ],
                action: None,
                src_idx: file_src_idx,
            });

            if use_split {
                let left_w = (inner_w - 3) / 2;
                let right_w = inner_w - 3 - left_w;
                let old_lbl = fit_and_pad_spans(
                    vec![Span::styled(format!("     old · a/{file_name}"), t.subtle())],
                    left_w,
                    true,
                    None,
                    t.dim(),
                );
                let new_lbl = fit_and_pad_spans(
                    vec![Span::styled(format!("     new · b/{file_name}"), t.subtle())],
                    right_w,
                    false,
                    None,
                    t.dim(),
                );
                let mut sub = old_lbl;
                sub.push(Span::styled(" │ ", t.hairline()));
                sub.extend(new_lbl);
                out.push(ViewerDiffRow { spans: sub, action: None, src_idx: file_src_idx });

                for (h_src, hunk) in &hunks {
                    for item in build_split_items(std::slice::from_ref(hunk), true) {
                        match item {
                            SplitItem::HunkHeader(hdr) => {
                                out.push(ViewerDiffRow {
                                    spans: render_hunk_header(&hdr, inner_w, t, &colors),
                                    action: None,
                                    src_idx: *h_src,
                                });
                            }
                            SplitItem::Context { old_num, new_num, text } => {
                                let l = NumberedLine { num: old_num, text: text.clone() };
                                let r = NumberedLine { num: new_num, text };
                                let mut spans = render_split_pane(
                                    Some((&l, SideKind::Context, &[])),
                                    left_w,
                                    true,
                                    lang,
                                    t,
                                    &colors,
                                );
                                spans.push(Span::styled(" │ ", t.hairline()));
                                spans.extend(render_split_pane(
                                    Some((&r, SideKind::Context, &[])),
                                    right_w,
                                    false,
                                    lang,
                                    t,
                                    &colors,
                                ));
                                out.push(ViewerDiffRow { spans, action: None, src_idx: *h_src });
                            }
                            SplitItem::Pair { left, right } => {
                                let l_ref = left.as_ref().map(|(l, m)| (l, SideKind::Removed, m.as_slice()));
                                let r_ref = right.as_ref().map(|(r, m)| (r, SideKind::Added, m.as_slice()));
                                let mut spans = render_split_pane(l_ref, left_w, true, lang, t, &colors);
                                spans.push(Span::styled(" │ ", t.hairline()));
                                spans.extend(render_split_pane(r_ref, right_w, true, lang, t, &colors));
                                out.push(ViewerDiffRow { spans, action: None, src_idx: *h_src });
                            }
                        }
                    }
                }
            } else {
                // Wide unified view (`s` toggled): two-column line numbers + inline word highlights.
                for (h_src, hunk) in &hunks {
                    for item in build_split_items(std::slice::from_ref(hunk), true) {
                        match item {
                            SplitItem::HunkHeader(hdr) => {
                                out.push(ViewerDiffRow {
                                    spans: render_hunk_header(&hdr, inner_w, t, &colors),
                                    action: None,
                                    src_idx: *h_src,
                                });
                            }
                            SplitItem::Context { old_num, new_num, text } => {
                                out.push(ViewerDiffRow {
                                    spans: render_unified_line(
                                        Some(old_num),
                                        Some(new_num),
                                        SideKind::Context,
                                        &text,
                                        &[],
                                        inner_w,
                                        true,
                                        lang,
                                        t,
                                        &colors,
                                    ),
                                    action: None,
                                    src_idx: *h_src,
                                });
                            }
                            SplitItem::Pair { left, right } => {
                                if let Some((l, lm)) = left {
                                    out.push(ViewerDiffRow {
                                        spans: render_unified_line(
                                            Some(l.num),
                                            None,
                                            SideKind::Removed,
                                            &l.text,
                                            &lm,
                                            inner_w,
                                            true,
                                            lang,
                                            t,
                                            &colors,
                                        ),
                                        action: None,
                                        src_idx: *h_src,
                                    });
                                }
                                if let Some((r, rm)) = right {
                                    out.push(ViewerDiffRow {
                                        spans: render_unified_line(
                                            None,
                                            Some(r.num),
                                            SideKind::Added,
                                            &r.text,
                                            &rm,
                                            inner_w,
                                            true,
                                            lang,
                                            t,
                                            &colors,
                                        ),
                                        action: None,
                                        src_idx: *h_src,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }

        // Summary / untracked / by_prompt / blank / Revert rows.
        let row = &screen.rows[i];
        let mut spans: Vec<Span<'static>> = row
            .spans
            .iter()
            .map(|s| {
                let st = match s.tone {
                    Tone::Plain => Style::default(),
                    Tone::Dim => t.dim(),
                    Tone::Bold => t.bold(),
                    Tone::Accent => t.accent(),
                    Tone::Added => t.added(),
                    Tone::Removed => t.removed(),
                    Tone::Part(p) => t.part(p),
                };
                Span::styled(s.text.clone(), st)
            })
            .collect();

        // Append GitHub diffstat blocks (`■■■▪▪`) to file summary rows.
        if matches!(row.action, Some(RowAction::Jump(_))) && row.spans.len() >= 4 {
            let add_n = row.spans[1].text.trim_start_matches('+').parse::<usize>().unwrap_or(0);
            let rem_n = row.spans[3].text.trim_start_matches('-').parse::<usize>().unwrap_or(0);
            let stat = diffstat_spans(add_n, rem_n, t);
            if !stat.is_empty() {
                spans.push(Span::raw("  "));
                spans.extend(stat);
            }
        }

        out.push(ViewerDiffRow { spans, action: row.action.clone(), src_idx: i });
        i += 1;
    }

    // Rewrite file Jump targets to their rendered section header indices.
    for r in &mut out {
        if let Some(RowAction::Jump(orig)) = r.action {
            if let Some(&mapped) = jump_remap.get(&orig) {
                r.action = Some(RowAction::Jump(mapped));
            }
        }
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn plain_line(l: &Line<'_>) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn inline_word_diff_pinpoints_changed_tokens_and_skips_unrelated_lines() {
        let (om, nm) = inline_change_masks("    return a - b", "    return a + b");
        let old_changed: String = "    return a - b".chars().zip(om).filter(|(_, c)| *c).map(|(ch, _)| ch).collect();
        let new_changed: String = "    return a + b".chars().zip(nm).filter(|(_, c)| *c).map(|(ch, _)| ch).collect();
        assert_eq!(old_changed, "-");
        assert_eq!(new_changed, "+");

        // Single-identifier camelCase change refines to the changed characters.
        let (om2, nm2) = inline_change_masks("let x = calcUserSubtotal(a);", "let x = calcOrderSubtotal(a);");
        let oc2: String =
            "let x = calcUserSubtotal(a);".chars().zip(om2).filter(|(_, c)| *c).map(|(ch, _)| ch).collect();
        let nc2: String =
            "let x = calcOrderSubtotal(a);".chars().zip(nm2).filter(|(_, c)| *c).map(|(ch, _)| ch).collect();
        assert_eq!(oc2, "User");
        assert_eq!(nc2, "Order");

        // Completely unrelated lines sharing only leading indentation get calm all-false masks.
        let (om3, nm3) = inline_change_masks("        import os", "        total = price * 2");
        assert!(om3.iter().all(|&c| !c));
        assert!(nm3.iter().all(|&c| !c));
    }

    #[test]
    fn split_transcript_diff_aligns_columns_and_highlights_syntax_and_words() {
        let dark = Theme { color: true, light: false, accent: None, depth: Depth::True };
        let hunks = vec![json!({
            "oldStart": 10,
            "oldLines": 3,
            "newStart": 10,
            "newLines": 4,
            "lines": [
                " fn compute(a: i32, b: i32) -> i32 {",
                "-    return a - b;",
                "+    let sum = a + b;",
                "+    return sum;",
                " }"
            ]
        })];
        let rows = transcript_rows("src/lib.rs", &hunks, &dark, 120, false);
        assert_eq!(rows.len(), 4, "context + 2 paired change rows + closing context");
        for r in &rows {
            let s = plain_line(r);
            assert!(s.contains(" │ "), "missing split divider: {s}");
            assert!(text_width(&s) <= 120, "exceeded width 120 ({}): {s}", text_width(&s));
        }
        // Row 1 (`return a - b;` | `let sum = a + b;`) carries both row tints and word tints.
        let del_bg = palette::DIFF_DEL_BG.color(Depth::True, false);
        let add_bg = palette::DIFF_ADD_BG.color(Depth::True, false);
        let add_word_bg = palette::DIFF_ADD_WORD_BG.color(Depth::True, false);
        let kw_fg = palette::CODE_KEYWORD.color(Depth::True, false);
        assert!(rows[1].spans.iter().any(|s| s.style.bg == Some(del_bg)));
        assert!(rows[1].spans.iter().any(|s| s.style.bg == Some(add_bg)));
        assert!(rows[1].spans.iter().any(|s| s.style.bg == Some(add_word_bg)));
        assert!(rows[0].spans.iter().any(|s| s.content.contains("fn") && s.style.fg == Some(kw_fg)));

        // Unbalanced row 2 has empty shaded left pane and `+    return sum;` on the right.
        let empty_bg = palette::DIFF_EMPTY_BG.color(Depth::True, false);
        assert!(rows[2].spans.iter().any(|s| s.style.bg == Some(empty_bg)));
        assert!(plain_line(&rows[2]).contains("12 +     return sum;"));

        // Narrow terminal (< SPLIT_DIFF_COLS) falls back to single-column unified view.
        let narrow = transcript_rows("src/lib.rs", &hunks, &dark, 80, false);
        assert!(narrow.iter().all(|r| !plain_line(r).contains(" │ ")));
        assert!(narrow.iter().any(|r| plain_line(r).contains("11 -     return a - b;")));
        assert!(narrow.iter().any(|r| plain_line(r).contains("11 +     let sum = a + b;")));
    }

    #[test]
    fn wide_unicode_and_no_color_preserve_alignment_and_markers() {
        let no_color = Theme { color: false, light: false, accent: None, depth: Depth::True };
        let hunks = vec![json!({
            "oldStart": 1,
            "newStart": 1,
            "lines": [
                "-const msg = \"日本語の古いメッセージ — very long line to clip cleanly\";",
                "+const msg = \"日本語の新しいメッセージ — very long line to clip cleanly\";"
            ]
        })];
        let rows = transcript_rows("app.ts", &hunks, &no_color, 100, false);
        assert_eq!(rows.len(), 1);
        let s = plain_line(&rows[0]);
        let (left, right) = s.split_once(" │ ").expect("split columns");
        assert!(left.contains("1 - const msg"));
        assert!(right.contains("1 + const msg"));
        assert_eq!(text_width(&s), 100 - 4 + 4, "exact width with indent: {}", text_width(&s));
        // Word-diff spans still get BOLD | UNDERLINED without colour.
        assert!(rows[0].spans.iter().any(|sp| sp.style.add_modifier.contains(Modifier::UNDERLINED)));
    }

    #[test]
    fn viewer_diff_rows_builds_split_and_unified_with_remapped_jumps() {
        let unified = "diff --git a/src/calc.rs b/src/calc.rs\n--- a/src/calc.rs\n+++ b/src/calc.rs\n@@ -1,3 +1,3 @@\n fn add(a: i32, b: i32) -> i32 {\n-    a - b\n+    a + b\n }\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-Old\n+New\n";
        let screen = kodact_core::commands::screens::Screen {
            title: "Uncommitted changes (git diff HEAD)".into(),
            rows: kodact_core::commands::screens::diff_rows(unified, &[], &[]),
        };
        let dark = Theme { color: true, light: false, accent: None, depth: Depth::True };
        let split_rows = viewer_diff_rows(&screen, &dark, 110, true).expect("split layout");
        // Second file jump points to the rendered README.md section header.
        let Some(kodact_core::commands::screens::RowAction::Jump(readme_at)) = split_rows[1].action else {
            panic!("missing jump on README.md");
        };
        let readme_hdr: String = split_rows[readme_at].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(readme_hdr.contains("README.md"), "{readme_hdr}");
        // Split rows contain side-by-side `a - b` and `a + b` on the same row.
        assert!(split_rows.iter().any(|r| {
            let s: String = r.spans.iter().map(|sp| sp.content.as_ref()).collect();
            s.contains("a - b") && s.contains(" │ ") && s.contains("a + b")
        }));

        // Toggling split_pref = false gives unified rows with two-column line numbers.
        let uni_rows = viewer_diff_rows(&screen, &dark, 110, false).expect("unified layout");
        assert!(uni_rows.iter().all(|r| {
            let s: String = r.spans.iter().map(|sp| sp.content.as_ref()).collect();
            !s.contains(" │ ")
        }));
    }
}
