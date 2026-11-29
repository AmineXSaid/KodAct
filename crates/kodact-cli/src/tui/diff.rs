//! GitHub-style side-by-side (left/right) and unified code diff rendering.
//!
//! Powers all three diff surfaces in the terminal UI:
//! 1. Inline tool results (`Edit`, `MultiEdit`, `Write`) in the transcript;
//! 2. Proposed edit previews inside permission approval dialogs, worked out from the file on disk
//!    ([`proposed_hunks`]), so they carry the file's real line numbers;
//! 3. The interactive `/diff` viewer screen (with split/unified toggle and jump targets).
//!
//! Each side of a split diff has its own line-number gutter, as wide as the largest number the
//! diff shows, painted on every row: the two sides meet at the continuous edge where the right
//! side's gutter begins, with no drawn rule, and a changed row is tinted to its side's edge.
//! Where there is no background colour (16 colours, `NO_COLOR`), a `│` rule stands between the
//! sides instead. Every changed side carries a line number and a `-` or `+` glyph besides
//! colour, and rows are cut (the transcript) or wrapped (the dialog, `/diff`) by Unicode display
//! width, so the sides never drift.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use similar::{DiffOp, TextDiff};
use unicode_width::UnicodeWidthChar;

use super::format::{DIFF_LINES, RESULT_INDENT};
use super::palette::{self, Depth};
use super::text::{self, width as text_width, Theme};

/// The fewest columns a diff is drawn side by side in: two halves of 43, each a gutter and some
/// 36 columns of code. Decided on the columns the diff itself has, so one rule holds in the
/// transcript, the approval dialog and `/diff`; in the full-screen view each has this many from
/// a 96-column terminal.
pub const SPLIT_INNER_MIN: usize = 86;

/// Maximum context lines kept immediately before/after a change run in inline transcript diffs.
const TRANSCRIPT_CONTEXT: usize = 2;

/// What stands between the two sides of a split diff when there is no colour to tell them apart.
const RULE: &str = " │ ";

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
    /// The lines carry the file's line numbers. A preview worked out from an edit's own text
    /// alone doesn't know them, and shows none rather than wrong ones.
    numbered: bool,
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
    num: Option<u64>,
    text: String,
}

enum SplitItem {
    HunkHeader(String),
    Context { old_num: Option<u64>, new_num: Option<u64>, text: String },
    Pair { left: Option<(NumberedLine, Vec<bool>)>, right: Option<(NumberedLine, Vec<bool>)> },
}

struct DiffColors {
    del_bg: Option<Color>,
    add_bg: Option<Color>,
    /// The gutter band beside unchanged lines and empty sides.
    gutter_bg: Option<Color>,
    del_gutter_bg: Option<Color>,
    add_gutter_bg: Option<Color>,
    del_word_bg: Option<Color>,
    add_word_bg: Option<Color>,
    empty_bg: Option<Color>,
    hunk_bg: Option<Color>,
}

impl DiffColors {
    fn for_theme(t: &Theme) -> Self {
        let none = Self {
            del_bg: None,
            add_bg: None,
            gutter_bg: None,
            del_gutter_bg: None,
            add_gutter_bg: None,
            del_word_bg: None,
            add_word_bg: None,
            empty_bg: None,
            hunk_bg: None,
        };
        if !t.color {
            return none;
        }
        let role = |r: palette::Role| Some(r.color(t.depth, t.light));
        match t.depth {
            Depth::True => Self {
                del_bg: role(palette::DIFF_DEL_BG),
                add_bg: role(palette::DIFF_ADD_BG),
                gutter_bg: role(palette::DIFF_GUTTER_BG),
                del_gutter_bg: role(palette::DIFF_DEL_GUTTER_BG),
                add_gutter_bg: role(palette::DIFF_ADD_GUTTER_BG),
                del_word_bg: role(palette::DIFF_DEL_WORD_BG),
                add_word_bg: role(palette::DIFF_ADD_WORD_BG),
                empty_bg: role(palette::DIFF_EMPTY_BG),
                hunk_bg: role(palette::DIFF_HUNK_BG),
            },
            // 256 colours hold no soft row tint (the nearest is a heavy block): the gutters carry
            // the change, and the changed words their own tint.
            Depth::Ansi256 => Self {
                del_bg: None,
                add_bg: None,
                gutter_bg: role(palette::DIFF_GUTTER_BG),
                del_gutter_bg: Some(Color::Indexed(if t.light { 224 } else { 52 })),
                add_gutter_bg: Some(Color::Indexed(if t.light { 194 } else { 22 })),
                del_word_bg: Some(Color::Indexed(if t.light { 217 } else { 88 })),
                add_word_bg: Some(Color::Indexed(if t.light { 157 } else { 28 })),
                empty_bg: Some(Color::Indexed(if t.light { 255 } else { 233 })),
                hunk_bg: Some(Color::Indexed(if t.light { 189 } else { 235 })),
            },
            Depth::Ansi16 => none,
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

/// A line as it is drawn: without its line ending, tabs as four spaces, and control characters
/// as their pictures (`␛`), so each character takes the cells its width says and the sides line
/// up as the terminal draws them.
fn normalize_code(s: &str) -> String {
    let trimmed = s.trim_end_matches('\n').trim_end_matches('\r');
    let spaced = if trimmed.contains('\t') { trimmed.replace('\t', "    ") } else { trimmed.to_string() };
    text::printable(&spaced).into_owned()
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

/// One terminal row of a diff, as spans.
type Row = Vec<Span<'static>>;

/// How one diff is drawn: its language, its colours, the width of its line numbers, and how its
/// two sides are told apart.
struct Look {
    lang: &'static str,
    colors: DiffColors,
    /// Digits of the largest line number the diff shows (at least 2): every gutter has room for
    /// it, so the code starts in the same column on every row of a side.
    num_w: usize,
    /// No colour to paint the gutters with (16 colours, `NO_COLOR`): a `│` rule stands between
    /// the two sides instead.
    rule: bool,
}

impl Look {
    fn new(lang: &'static str, t: &Theme, items: &[SplitItem]) -> Look {
        let colors = DiffColors::for_theme(t);
        let largest = items.iter().flat_map(item_nums).max().unwrap_or(0);
        Look { lang, rule: colors.gutter_bg.is_none(), colors, num_w: largest.to_string().len().max(2) }
    }

    /// A split side's gutter: a space, the number, a space, the sign, a space.
    fn split_gutter(&self) -> usize {
        self.num_w + 4
    }

    /// A unified row's gutter: a space, the old and the new number, the sign, a space.
    fn unified_gutter(&self) -> usize {
        2 * self.num_w + 5
    }

    /// The widths of the two sides of a split diff `avail` columns wide.
    fn halves(&self, avail: usize) -> (usize, usize) {
        let room = if self.rule { avail.saturating_sub(text_width(RULE)) } else { avail };
        (room / 2, room - room / 2)
    }
}

/// The line numbers an item shows.
fn item_nums(item: &SplitItem) -> Vec<u64> {
    match item {
        SplitItem::HunkHeader(_) => vec![],
        SplitItem::Context { old_num, new_num, .. } => [*old_num, *new_num].into_iter().flatten().collect(),
        SplitItem::Pair { left, right } => {
            [left.as_ref().and_then(|l| l.0.num), right.as_ref().and_then(|r| r.0.num)].into_iter().flatten().collect()
        }
    }
}

/// A gutter: the line numbers (blank where a line has none, and on a wrapped line's later
/// rows), then the sign, on the band of the row's kind.
fn gutter(nums: &[Option<u64>], kind: SideKind, first: bool, look: &Look, t: &Theme) -> Span<'static> {
    let (sign, mut st, bg) = match kind {
        SideKind::Context => (' ', t.subtle(), look.colors.gutter_bg),
        SideKind::Removed => ('-', t.removed(), look.colors.del_gutter_bg),
        SideKind::Added => ('+', t.added(), look.colors.add_gutter_bg),
    };
    if let Some(bg) = bg {
        st = st.bg(bg);
    }
    let mut s = String::from(" ");
    for n in nums {
        match n.filter(|_| first) {
            Some(n) => s.push_str(&format!("{n:>w$} ", w = look.num_w)),
            None => s.push_str(&" ".repeat(look.num_w + 1)),
        }
    }
    s.push(if first { sign } else { ' ' });
    s.push(' ');
    Span::styled(s, st)
}

/// A line's code as rows exactly `w` columns wide, in the row's tint: cut to one row with `…`,
/// or wrapped onto as many rows as it takes. Also the tint, for rows that pad it out.
fn code_rows(
    text: &str,
    kind: SideKind,
    mask: &[bool],
    w: usize,
    wrap: bool,
    look: &Look,
    t: &Theme,
) -> (Vec<Row>, Option<Color>) {
    let (spans, row_bg) = style_code_spans(text, look.lang, kind, mask, t, &look.colors);
    if !wrap || w == 0 {
        return (vec![fit_and_pad_spans(spans, w, true, row_bg, t.dim())], row_bg);
    }
    let mut rows = vec![];
    let (mut row, mut used): (Row, usize) = (vec![], 0);
    for sp in spans {
        let mut buf = String::new();
        for ch in sp.content.chars() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cw > w && used > 0 {
                if !buf.is_empty() {
                    row.push(Span::styled(std::mem::take(&mut buf), sp.style));
                }
                rows.push(fit_and_pad_spans(std::mem::take(&mut row), w, true, row_bg, t.dim()));
                used = 0;
            }
            buf.push(ch);
            used += cw;
        }
        if !buf.is_empty() {
            row.push(Span::styled(buf, sp.style));
        }
    }
    rows.push(fit_and_pad_spans(row, w, true, row_bg, t.dim()));
    (rows, row_bg)
}

/// One side of a split row, as rows exactly `side_w` columns wide (the gutter, then the code),
/// and the row it is padded with when the other side takes more rows. An empty side keeps its
/// gutter's band beside a quiet filler, so the edge between the sides runs unbroken.
fn side_rows(
    cell: Option<(&NumberedLine, SideKind, &[bool])>,
    side_w: usize,
    wrap: bool,
    look: &Look,
    t: &Theme,
) -> (Vec<Row>, Row) {
    let code_w = side_w.saturating_sub(look.split_gutter());
    let fill = |bg: Option<Color>| {
        Span::styled(" ".repeat(code_w), bg.map_or_else(Style::default, |c| Style::default().bg(c)))
    };
    let exact = |row: Row| fit_and_pad_spans(row, side_w, true, None, t.dim());
    match cell {
        None => {
            let blank = exact(vec![gutter(&[None], SideKind::Context, false, look, t), fill(look.colors.empty_bg)]);
            (vec![blank.clone()], blank)
        }
        Some((line, kind, mask)) => {
            let (code, row_bg) = code_rows(&line.text, kind, mask, code_w, wrap, look, t);
            let rows = code
                .into_iter()
                .enumerate()
                .map(|(i, c)| {
                    let mut row = vec![gutter(&[line.num], kind, i == 0, look, t)];
                    row.extend(c);
                    exact(row)
                })
                .collect();
            (rows, exact(vec![gutter(&[None], kind, false, look, t), fill(row_bg)]))
        }
    }
}

/// A split row: both sides, on as many rows as the taller side takes; the shorter side keeps its
/// band and tint to the bottom, as a table row does.
fn split_rows(
    left: Option<(&NumberedLine, SideKind, &[bool])>,
    right: Option<(&NumberedLine, SideKind, &[bool])>,
    avail: usize,
    wrap: bool,
    look: &Look,
    t: &Theme,
) -> Vec<Row> {
    let (lw, rw) = look.halves(avail);
    let (l, l_pad) = side_rows(left, lw, wrap, look, t);
    let (r, r_pad) = side_rows(right, rw, wrap, look, t);
    (0..l.len().max(r.len()))
        .map(|i| {
            let mut row = l.get(i).cloned().unwrap_or_else(|| l_pad.clone());
            if look.rule {
                row.push(Span::styled(RULE, t.hairline()));
            }
            row.extend(r.get(i).cloned().unwrap_or_else(|| r_pad.clone()));
            row
        })
        .collect()
}

/// A unified row: the old and the new line number (blank where the line has none), the sign,
/// the code; `avail` columns wide.
#[allow(clippy::too_many_arguments)]
fn unified_rows(
    nums: [Option<u64>; 2],
    kind: SideKind,
    text: &str,
    mask: &[bool],
    avail: usize,
    wrap: bool,
    look: &Look,
    t: &Theme,
) -> Vec<Row> {
    let code_w = avail.saturating_sub(look.unified_gutter());
    let (code, _) = code_rows(text, kind, mask, code_w, wrap, look, t);
    code.into_iter()
        .enumerate()
        .map(|(i, c)| {
            let mut row = vec![gutter(&nums, kind, i == 0, look, t)];
            row.extend(c);
            fit_and_pad_spans(row, avail, false, None, t.dim())
        })
        .collect()
}

/// Format a `@@ ... @@` hunk header row: a band across the whole diff.
fn render_hunk_header(header: &str, avail_w: usize, t: &Theme, colors: &DiffColors) -> Vec<Span<'static>> {
    let mut st = t.info();
    if let Some(bg) = colors.hunk_bg {
        st = st.bg(bg);
    }
    fit_and_pad_spans(
        vec![Span::styled(format!(" {header}"), st)],
        avail_w,
        colors.hunk_bg.is_some(),
        colors.hunk_bg,
        t.dim(),
    )
}

/// The rows an item draws as, `avail` columns wide: a hunk header's band, a line on both sides
/// or in one column, a pair of changed lines. With `wrap`, a changed line wraps so none of it
/// is hidden; a context line is always cut to one row: it places the change, it isn't it.
fn item_rows(item: &SplitItem, avail: usize, split: bool, wrap: bool, look: &Look, t: &Theme) -> Vec<Row> {
    match item {
        SplitItem::HunkHeader(h) => vec![render_hunk_header(h, avail, t, &look.colors)],
        SplitItem::Context { old_num, new_num, text } if split => {
            let l = NumberedLine { num: *old_num, text: text.clone() };
            let r = NumberedLine { num: *new_num, text: text.clone() };
            split_rows(Some((&l, SideKind::Context, &[])), Some((&r, SideKind::Context, &[])), avail, false, look, t)
        }
        SplitItem::Context { old_num, new_num, text } => {
            unified_rows([*old_num, *new_num], SideKind::Context, text, &[], avail, false, look, t)
        }
        SplitItem::Pair { left, right } if split => split_rows(
            left.as_ref().map(|(l, m)| (l, SideKind::Removed, m.as_slice())),
            right.as_ref().map(|(r, m)| (r, SideKind::Added, m.as_slice())),
            avail,
            wrap,
            look,
            t,
        ),
        SplitItem::Pair { left, right } => {
            let mut rows = vec![];
            if let Some((l, m)) = left {
                rows.extend(unified_rows([l.num, None], SideKind::Removed, &l.text, m, avail, wrap, look, t));
            }
            if let Some((r, m)) = right {
                rows.extend(unified_rows([None, r.num], SideKind::Added, &r.text, m, avail, wrap, look, t));
            }
            rows
        }
    }
}

/// The row naming the two sides above a split diff, each label where its side begins.
fn label_row(left: &str, right: &str, avail: usize, look: &Look, t: &Theme) -> Row {
    let (lw, rw) = look.halves(avail);
    let mut row = fit_and_pad_spans(vec![Span::styled(format!(" {left}"), t.subtle())], lw, true, None, t.dim());
    if look.rule {
        row.push(Span::styled(RULE, t.hairline()));
    }
    row.extend(fit_and_pad_spans(vec![Span::styled(format!(" {right}"), t.subtle())], rw, false, None, t.dim()));
    row
}

/// Pair removals and additions inside a sequence of [`DiffHunk`]s into [`SplitItem`]s.
fn build_split_items(hunks: &[DiffHunk], show_headers: bool) -> Vec<SplitItem> {
    let mut items = Vec::new();
    for (hi, h) in hunks.iter().enumerate() {
        match &h.header {
            Some(hdr) if show_headers => items.push(SplitItem::HunkHeader(hdr.clone())),
            _ if hi > 0 && h.numbered => {
                items.push(SplitItem::HunkHeader(format!("@@ -{} +{} @@", h.old_start, h.new_start)))
            }
            // Hunks without line numbers are told apart, not placed.
            _ if hi > 0 => items.push(SplitItem::HunkHeader("⋯".into())),
            _ => {}
        }

        let num = |n: u64| h.numbered.then_some(n);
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
                    rem.push(NumberedLine { num: num(old_n), text: s.clone() });
                    old_n += 1;
                }
                HunkLine::Added(s) => {
                    add.push(NumberedLine { num: num(new_n), text: s.clone() });
                    new_n += 1;
                }
                HunkLine::Context(s) => {
                    if !rem.is_empty() || !add.is_empty() {
                        flush(&mut rem, &mut add, &mut items);
                    }
                    items.push(SplitItem::Context { old_num: num(old_n), new_num: num(new_n), text: s.clone() });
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
                numbered: hunk.numbered,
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
            out.push(DiffHunk { header: None, old_start, new_start, numbered: true, lines });
        }
    }
    out
}

/// The lines a change adds and removes.
fn counts(hunks: &[DiffHunk]) -> (usize, usize) {
    let lines = || hunks.iter().flat_map(|h| &h.lines);
    (
        lines().filter(|l| matches!(l, HunkLine::Added(_))).count(),
        lines().filter(|l| matches!(l, HunkLine::Removed(_))).count(),
    )
}

/// Whether `structuredPatch` hunks exceed the collapsed inline row budget (`Ctrl+O` expands).
pub fn is_collapsible(hunks: &[Value]) -> bool {
    let parsed: Vec<DiffHunk> =
        parse_structured_hunks(hunks).iter().flat_map(|h| trim_context(h, TRANSCRIPT_CONTEXT)).collect();
    let (added, removed) = counts(&parsed);
    added + removed > DIFF_LINES
}

/// Render an inline tool result's diff (`Edit`, `MultiEdit`, `Write`) at `width`: side by side
/// when the diff has [`SPLIT_INNER_MIN`] columns, one column with both line numbers when it
/// doesn't. A long line is cut with `…` (the whole line is in `/diff`), and at most
/// [`DIFF_LINES`] changed rows are shown unless `verbose`.
pub fn transcript_rows(file_path: &str, hunks: &[Value], t: &Theme, width: u16, verbose: bool) -> Vec<Line<'static>> {
    let trimmed: Vec<DiffHunk> =
        parse_structured_hunks(hunks).iter().flat_map(|h| trim_context(h, TRANSCRIPT_CONTEXT)).collect();
    let (added, removed) = counts(&trimmed);
    let total_changed = added + removed;
    if total_changed == 0 {
        return Vec::new();
    }

    let items = build_split_items(&trimmed, false);
    let look = Look::new(lang_from_path(file_path), t, &items);
    let avail = (width as usize).saturating_sub(RESULT_INDENT.len()).max(1);
    let split = avail >= SPLIT_INNER_MIN;
    let max_changed_rows = if verbose { usize::MAX } else { DIFF_LINES };
    let mut out = Vec::new();
    let mut shown_changed = 0usize;
    let mut change_rows = 0usize;
    let line = |row: Row| {
        let mut spans = vec![Span::raw(RESULT_INDENT)];
        spans.extend(row);
        Line::from(spans)
    };

    for item in &items {
        if change_rows >= max_changed_rows {
            break;
        }
        let rows = item_rows(item, avail, split, false, &look, t);
        if let SplitItem::Pair { left, right } = item {
            // Side by side a pair is one row; in one column each changed line is.
            let take = if split { rows.len() } else { rows.len().min(max_changed_rows - change_rows) };
            change_rows += if split { 1 } else { take };
            shown_changed += if split { usize::from(left.is_some()) + usize::from(right.is_some()) } else { take };
            out.extend(rows.into_iter().take(take).map(line));
            continue;
        }
        out.extend(rows.into_iter().map(line));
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

/// What an Edit, MultiEdit or Write would change, as `structuredPatch` hunks with the file's
/// real line numbers: worked out once when its approval dialog opens, from the file as it is
/// and the edit applied as the tool itself applies it ([`kodact_tools::builtin::proposed_text`]),
/// with relative paths read from `cwd`. `None` when it can't be (the text to replace isn't
/// there, the file can't be read): the dialog then shows the edit's own text, unnumbered.
pub fn proposed_hunks(tool: &str, input: &Value, cwd: &str) -> Option<Vec<Value>> {
    if !matches!(tool, "Edit" | "MultiEdit" | "Write") {
        return None;
    }
    let (before, after) = kodact_tools::builtin::proposed_text(tool, input, std::path::Path::new(cwd)).ok()?;
    Some(kodact_tools::builtin::patch_hunks(&before, &after))
}

/// Hunks between two snippets, with no line numbers: the file's aren't known.
fn snippet_hunks(old_text: &str, new_text: &str) -> Vec<DiffHunk> {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut hunks = Vec::new();
    for group in diff.grouped_ops(TRANSCRIPT_CONTEXT) {
        let mut lines = Vec::new();
        for op in group {
            for change in diff.iter_changes(&op) {
                let text = normalize_code(change.value());
                lines.push(match change.tag() {
                    similar::ChangeTag::Delete => HunkLine::Removed(text),
                    similar::ChangeTag::Insert => HunkLine::Added(text),
                    similar::ChangeTag::Equal => HunkLine::Context(text),
                });
            }
        }
        if !lines.is_empty() {
            hunks.push(DiffHunk { header: None, old_start: 1, new_start: 1, numbered: false, lines });
        }
    }
    hunks
}

/// An edit's own text as hunks, for when its change can't be worked out from the file
/// ([`proposed_hunks`] is `None`): the old and new strings, unnumbered. A Write's content is
/// numbered from 1, as a new file's lines are.
fn fallback_hunks(tool: &str, input: &Value) -> Vec<DiffHunk> {
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    match tool {
        "Edit" => snippet_hunks(&s(input, "old_string"), &s(input, "new_string")),
        "MultiEdit" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .take(20)
            .flat_map(|e| snippet_hunks(&s(e, "old_string"), &s(e, "new_string")))
            .collect(),
        "Write" => {
            let content = s(input, "content");
            let lines: Vec<HunkLine> = content.lines().map(|l| HunkLine::Added(normalize_code(l))).collect();
            if lines.is_empty() {
                vec![]
            } else {
                vec![DiffHunk { header: None, old_start: 1, new_start: 1, numbered: true, lines }]
            }
        }
        _ => vec![],
    }
}

/// Render a proposed edit (`Edit`, `MultiEdit`, `Write`) for the permission approval dialog:
/// `hunks` are the change worked out from the file ([`proposed_hunks`]), drawn with the file's
/// line numbers; without them, the edit's own text. Side by side when the frame has room and
/// there is an old side to show (a new file is all additions); long lines wrap, so nothing that
/// is approved is cut off.
pub fn approval_rows(
    tool: &str,
    input: &Value,
    hunks: Option<&[Value]>,
    display_path: &str,
    t: &Theme,
    inner_w: usize,
) -> Vec<Line<'static>> {
    const MAX_PREVIEW_ROWS: usize = 200;
    if !matches!(tool, "Edit" | "MultiEdit" | "Write") {
        return Vec::new();
    }
    let parsed: Vec<DiffHunk> = match hunks {
        Some(h) => parse_structured_hunks(h).iter().flat_map(|h| trim_context(h, TRANSCRIPT_CONTEXT)).collect(),
        None => fallback_hunks(tool, input),
    };
    let (added, removed) = counts(&parsed);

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

    let items = build_split_items(&parsed, false);
    let look = Look::new(lang_from_path(input["file_path"].as_str().unwrap_or(display_path)), t, &items);
    let avail = inner_w.saturating_sub(2).max(1);
    let old_side = parsed.iter().flat_map(|h| &h.lines).any(|l| !matches!(l, HunkLine::Added(_)));
    let split = avail >= SPLIT_INNER_MIN && old_side;
    let line = |row: Row| {
        let mut spans = vec![Span::raw("  ")];
        spans.extend(row);
        Line::from(spans)
    };
    if split {
        out.push(line(label_row("old", "new", avail, &look, t)));
    }
    let rows: Vec<Row> = items.iter().flat_map(|it| item_rows(it, avail, split, true, &look, t)).collect();
    let total = rows.len();
    for (n, row) in rows.into_iter().enumerate() {
        if n >= MAX_PREVIEW_ROWS {
            out.push(Line::from(Span::styled(format!("    … {} more rows", total - n), t.dim())));
            break;
        }
        out.push(line(row));
    }
    out
}

// ---- Interactive `/diff` viewer layout ----

/// One laid-out row of a `/diff` [`kodact_core::commands::screens::Screen`].
pub struct ViewerDiffRow {
    pub spans: Vec<Span<'static>>,
    pub action: Option<kodact_core::commands::screens::RowAction>,
    /// Index of the originating row in `Screen::rows`, used to keep cursor/scroll/back anchored
    /// across split/unified toggles.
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
/// Long lines wrap: `/diff` is where a change is read in full.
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
                    hunks.push((
                        i,
                        DiffHunk { header: Some(plain), old_start, new_start, numbered: true, lines: Vec::new() },
                    ));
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

            // One look for the whole file, so its gutters are as wide in every hunk.
            let per_hunk: Vec<(usize, Vec<SplitItem>)> =
                hunks.iter().map(|(src, h)| (*src, build_split_items(std::slice::from_ref(h), true))).collect();
            let all: Vec<&SplitItem> = per_hunk.iter().flat_map(|(_, items)| items).collect();
            let largest = all.iter().flat_map(|it| item_nums(it)).max().unwrap_or(0);
            let mut look = Look::new(lang, t, &[]);
            look.num_w = largest.to_string().len().max(2);

            if use_split {
                out.push(ViewerDiffRow {
                    spans: label_row(
                        &format!("old · a/{file_name}"),
                        &format!("new · b/{file_name}"),
                        inner_w,
                        &look,
                        t,
                    ),
                    action: None,
                    src_idx: file_src_idx,
                });
            }
            for (h_src, items) in &per_hunk {
                for item in items {
                    for spans in item_rows(item, inner_w, use_split, true, &look, t) {
                        out.push(ViewerDiffRow { spans, action: None, src_idx: *h_src });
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

    fn plain_spans(spans: &[Span<'_>]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// The column (in cells) where `needle` starts in `s`.
    fn column_of(s: &str, needle: &str) -> usize {
        text_width(&s[..s.find(needle).unwrap_or_else(|| panic!("{needle:?} not in {s:?}"))])
    }

    const DARK: Theme = Theme { color: true, light: false, accent: None, depth: Depth::True };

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

    /// Side by side, the two sides meet at the right side's gutter, which is painted on every
    /// row, with no rule between them; each changed side is tinted to its edge.
    #[test]
    fn split_transcript_diff_meets_at_a_painted_gutter_and_highlights_syntax_and_words() {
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
        let rows = transcript_rows("src/lib.rs", &hunks, &DARK, 120, false);
        assert_eq!(rows.len(), 4, "context + 2 paired change rows + closing context");
        let gutter_bg = palette::DIFF_GUTTER_BG.color(Depth::True, false);
        // The right side starts at the same column on every row: the halves of 116 columns.
        for r in &rows {
            let s = plain_line(r);
            assert!(!s.contains('│'), "no rule with colour: {s}");
            assert_eq!(text_width(&s), 120, "exactly the width: {s}");
            assert!(s[4 + 58..].starts_with(' '), "the right gutter starts at the middle: {s}");
            // Both gutters are painted, whatever the row.
            assert!(r.spans.iter().filter(|sp| sp.style.bg.is_some() && sp.content.starts_with(' ')).count() >= 2);
        }
        assert!(rows[0].spans.iter().any(|s| s.style.bg == Some(gutter_bg)), "context gutters on their band");
        // Row 1 (`return a - b;` | `let sum = a + b;`) carries both row tints and word tints.
        let del_bg = palette::DIFF_DEL_BG.color(Depth::True, false);
        let add_bg = palette::DIFF_ADD_BG.color(Depth::True, false);
        let add_word_bg = palette::DIFF_ADD_WORD_BG.color(Depth::True, false);
        let kw_fg = palette::CODE_KEYWORD.color(Depth::True, false);
        assert!(rows[1].spans.iter().any(|s| s.style.bg == Some(del_bg)));
        assert!(rows[1].spans.iter().any(|s| s.style.bg == Some(add_bg)));
        assert!(rows[1].spans.iter().any(|s| s.style.bg == Some(add_word_bg)));
        assert!(rows[0].spans.iter().any(|s| s.content.contains("fn") && s.style.fg == Some(kw_fg)));
        // The added side's tint runs to the edge of the row.
        assert_eq!(rows[1].spans.last().unwrap().style.bg, Some(add_bg), "{:?}", rows[1].spans.last());

        // Unbalanced row 2: an empty left side (its band, then a filler) beside `+ return sum;`.
        let empty_bg = palette::DIFF_EMPTY_BG.color(Depth::True, false);
        assert!(rows[2].spans.iter().any(|s| s.style.bg == Some(empty_bg)));
        assert!(plain_line(&rows[2]).contains("12 +     return sum;"));

        // Narrow: one column, both line numbers, then the sign.
        let narrow = transcript_rows("src/lib.rs", &hunks, &DARK, 80, false);
        let texts: Vec<String> = narrow.iter().map(plain_line).collect();
        assert!(texts.iter().all(|r| !r.contains('│')));
        assert!(texts.iter().any(|r| r.contains(" 10 10   fn compute")), "{texts:?}");
        assert!(texts.iter().any(|r| r.contains(" 11    -     return a - b;")), "{texts:?}");
        assert!(texts.iter().any(|r| r.contains("    11 +     let sum = a + b;")), "{texts:?}");
        assert_eq!(column_of(&texts[1], "-     return"), column_of(&texts[2], "+     let"), "signs in one column");
    }

    /// The side by side layout is decided on the columns the diff has: 86 and more.
    #[test]
    fn the_diff_goes_side_by_side_from_its_own_width() {
        let hunks = vec![json!({"oldStart": 1, "newStart": 1, "lines": ["-a = 1", "+a = 2"]})];
        let split = |w: u16| {
            transcript_rows("a.py", &hunks, &DARK, w, false).iter().any(|r| plain_line(r).contains(" 1 + "))
                && transcript_rows("a.py", &hunks, &DARK, w, false).len() == 1
        };
        assert!(split(4 + SPLIT_INNER_MIN as u16), "side by side with 86 columns for the diff");
        assert!(!split(4 + SPLIT_INNER_MIN as u16 - 1), "one column below");
    }

    /// Five-digit line numbers widen every gutter of the diff alike: the right side still starts
    /// in one column on every row, and nothing is cut.
    #[test]
    fn long_line_numbers_keep_the_sides_aligned() {
        let hunks = vec![json!({"oldStart": 9998, "newStart": 9998, "lines": [
            " a = 1", " b = 2", "-c = 3", "+c = 30", " d = 4", " e = 5"]})];
        let rows: Vec<String> = transcript_rows("big.py", &hunks, &DARK, 120, false).iter().map(plain_line).collect();
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert!(rows.iter().all(|r| text_width(r) == 120 && !r.contains('…')), "{rows:?}");
        // The code starts in one column on every row, four-digit numbers and five alike.
        let code_left: Vec<usize> = rows.iter().map(|r| column_of(r, " = ")).collect();
        assert!(code_left.windows(2).all(|w| w[0] == w[1]), "{rows:?}");
        assert!(rows[2].contains("10000 - c = 3") && rows[2].contains("10000 + c = 30"), "{rows:?}");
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
        // Without colour a rule stands between the sides.
        let (left, right) = s.split_once(" │ ").expect("split columns");
        assert!(left.contains("1 - const msg"));
        assert!(right.contains("1 + const msg"));
        assert_eq!(text_width(&s), 100, "exact width with indent: {}", text_width(&s));
        assert_eq!(text_width(left), 4 + (96 - 3) / 2, "the rule in the middle");
        // Word-diff spans still get BOLD | UNDERLINED without colour.
        assert!(rows[0].spans.iter().any(|sp| sp.style.add_modifier.contains(Modifier::UNDERLINED)));
    }

    /// A control character in a changed line is drawn as its picture, one cell, so the sides stay
    /// aligned and nothing reaches the terminal as an instruction.
    #[test]
    fn control_characters_are_drawn_as_pictures() {
        let hunks = vec![
            json!({"oldStart": 1, "newStart": 1, "lines": ["-s = \"\u{1b}[31mFAIL\"", "+s = \"\u{1b}[32mPASS\""]}),
        ];
        let rows = transcript_rows("log.py", &hunks, &DARK, 120, false);
        let s = plain_line(&rows[0]);
        assert!(s.contains("␛[31mFAIL") && s.contains("␛[32mPASS") && !s.contains('\u{1b}'), "{s}");
        assert_eq!(text_width(&s), 120);
    }

    /// The approval dialog draws the change worked out from the file, with its line numbers; a
    /// Write over a file shows what changes, not every line; unworked-out edits show no numbers.
    #[test]
    fn approval_rows_show_the_change_with_the_files_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("calc.py");
        let mut lines: Vec<String> = (1..=120).map(|i| format!("# line {i}")).collect();
        lines[50] = "    return a - b".into();
        lines[99] = "    return x * 2".into();
        std::fs::write(&f, lines.join("\n") + "\n").unwrap();
        let cwd = dir.path().to_str().unwrap();
        let texts = |rows: Vec<Line<'static>>| rows.iter().map(plain_line).collect::<Vec<_>>();

        // Edit at line 51: numbered 51, side by side in a wide frame.
        let edit = json!({"file_path": f, "old_string": "    return a - b", "new_string": "    return a + b"});
        let hunks = proposed_hunks("Edit", &edit, cwd).expect("hunks");
        let rows = texts(approval_rows("Edit", &edit, Some(&hunks), "calc.py", &DARK, 100));
        assert!(rows[0].contains("calc.py  +1 -1"), "{rows:?}");
        let change = rows.iter().find(|r| r.contains("return a - b")).expect("the change");
        assert!(change.contains(" 51 -     return a - b") && change.contains(" 51 +     return a + b"), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains(" 49 ") && r.contains("# line 49")), "two lines of context: {rows:?}");

        // MultiEdit at lines 51 and 100: each at its own number, a header between.
        let multi = json!({"file_path": f, "edits": [
            {"old_string": "    return a - b", "new_string": "    return a + b"},
            {"old_string": "    return x * 2", "new_string": "    return x * 3"}]});
        let hunks = proposed_hunks("MultiEdit", &multi, cwd).expect("hunks");
        let rows = texts(approval_rows("MultiEdit", &multi, Some(&hunks), "calc.py", &DARK, 100));
        assert!(rows.iter().any(|r| r.contains("100 -     return x * 2")), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("@@ -98 +98 @@")), "{rows:?}");

        // A Write over the file: the one line it changes, not 120 additions.
        let mut new = lines.clone();
        new[4] = "# line five".into();
        let write = json!({"file_path": f, "content": new.join("\n") + "\n"});
        let hunks = proposed_hunks("Write", &write, cwd).expect("hunks");
        let rows = texts(approval_rows("Write", &write, Some(&hunks), "calc.py", &DARK, 100));
        assert!(rows[0].contains("+1 -1"), "{rows:?}");
        // A new file: all additions, in one column.
        let fresh = json!({"file_path": dir.path().join("new.py"), "content": "a = 1\nb = 2\n"});
        let hunks = proposed_hunks("Write", &fresh, cwd).expect("hunks");
        let rows = texts(approval_rows("Write", &fresh, Some(&hunks), "new.py", &DARK, 100));
        assert!(rows[0].contains("+2 -0") && rows.iter().any(|r| r.contains("     1 + a = 1")), "{rows:?}");

        // The text to replace isn't there: the edit's own text, with no line numbers.
        let stale = json!({"file_path": f, "old_string": "gone", "new_string": "back"});
        assert!(proposed_hunks("Edit", &stale, cwd).is_none());
        let rows = texts(approval_rows("Edit", &stale, None, "calc.py", &DARK, 100));
        let change = rows.iter().find(|r| r.contains("gone")).expect("the edit's text");
        assert!(change.contains("    - gone") && !change.chars().any(|c| c.is_ascii_digit()), "{rows:?}");
    }

    /// A long line wraps in the dialog: its later rows have no number and no sign, and the other
    /// side keeps its band and tint to the bottom.
    #[test]
    fn approval_rows_wrap_long_lines_and_keep_both_sides_aligned() {
        let long = "x".repeat(90);
        let hunks = vec![json!({"oldStart": 7, "newStart": 7, "lines": [format!("-{long}"), "+short"]})];
        let input = json!({"file_path": "a.txt"});
        let rows = approval_rows("Edit", &input, Some(&hunks), "a.txt", &DARK, 100);
        let body: Vec<&Line<'_>> = rows.iter().skip(2).collect();
        assert!(body.len() >= 3, "the long line takes several rows");
        let texts: Vec<String> = body.iter().map(|l| plain_line(l)).collect();
        assert!(texts[0].contains(" 7 - ") && texts[0].contains(" 7 + short"), "{texts:?}");
        assert!(!texts[1].contains(" 7 ") && !texts[1].contains(" - "), "a later row has no number: {texts:?}");
        let add_bg = palette::DIFF_ADD_BG.color(Depth::True, false);
        assert_eq!(body[1].spans.last().unwrap().style.bg, Some(add_bg), "the short side keeps its tint");
        assert!(texts.iter().all(|t| text_width(t) == text_width(&texts[0])), "{texts:?}");
        assert_eq!(texts.iter().map(|t| t.matches('x').count()).sum::<usize>(), 90, "nothing cut: {texts:?}");
    }

    #[test]
    fn viewer_diff_rows_builds_split_and_unified_with_remapped_jumps() {
        let unified = "diff --git a/src/calc.rs b/src/calc.rs\n--- a/src/calc.rs\n+++ b/src/calc.rs\n@@ -1,3 +1,3 @@\n fn add(a: i32, b: i32) -> i32 {\n-    a - b\n+    a + b\n }\ndiff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-Old\n+New\n";
        let screen = kodact_core::commands::screens::Screen {
            title: "Uncommitted changes (git diff HEAD)".into(),
            rows: kodact_core::commands::screens::diff_rows(unified, &[], &[]),
        };
        let split_rows = viewer_diff_rows(&screen, &DARK, 110, true).expect("split layout");
        // Second file jump points to the rendered README.md section header.
        let Some(kodact_core::commands::screens::RowAction::Jump(readme_at)) = split_rows[1].action else {
            panic!("missing jump on README.md");
        };
        let readme_hdr: String = split_rows[readme_at].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(readme_hdr.contains("README.md"), "{readme_hdr}");
        // Split rows put `a - b` and `a + b` on the same row, the right side from the middle.
        let row = split_rows.iter().map(|r| plain_spans(&r.spans)).find(|s| s.contains("a - b")).expect("the change");
        // The right side begins at column 55 (110 / 2): its gutter's pad, then the number.
        assert!(row.contains("a + b") && column_of(&row, " 2 +") == 56, "{row}");

        // Toggling split_pref = false gives unified rows with both line numbers.
        let uni_rows = viewer_diff_rows(&screen, &DARK, 110, false).expect("unified layout");
        let texts: Vec<String> = uni_rows.iter().map(|r| plain_spans(&r.spans)).collect();
        assert!(texts.iter().any(|s| s.contains("  1  1   fn add")), "{texts:?}");
        assert!(texts.iter().any(|s| s.contains("  2    -     a - b")), "{texts:?}");
        assert!(texts.iter().any(|s| s.contains("     2 +     a + b")), "{texts:?}");
    }
}
