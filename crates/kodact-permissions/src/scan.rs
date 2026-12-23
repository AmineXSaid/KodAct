//! Where a substitution ends and where a heredoc's text lies, read as the shell reads them.
//! `git commit -m "$(cat <<'EOF' …)"` is how agents write a message: counting parentheses and
//! quotes through its text took a `1)`, an apostrophe or a `"a; b"` in it for shell syntax.

/// A heredoc opened at `<<`: its delimiter, whether `<<-` strips tabs, whether the delimiter is
/// quoted (the text is then taken as it stands), and the index after the delimiter.
pub(crate) struct Heredoc {
    delimiter: String,
    dash: bool,
    pub(crate) quoted: bool,
    pub(crate) next: usize,
}

/// The heredoc opened at `at` (its first `<`); `<<<` is a here-string.
pub(crate) fn heredoc_at(chars: &[char], at: usize) -> Option<Heredoc> {
    if chars.get(at..at + 2)? != ['<', '<'] || chars.get(at + 2) == Some(&'<') {
        return None;
    }
    let dash = chars.get(at + 2) == Some(&'-');
    let mut i = at + 2 + usize::from(dash);
    while matches!(chars.get(i), Some(' ' | '\t')) {
        i += 1;
    }
    let start = i;
    while chars.get(i).is_some_and(|c| !c.is_whitespace() && !";|&<>()".contains(*c)) {
        i += 1;
    }
    let word = &chars[start..i];
    let delimiter: String = word.iter().filter(|c| !matches!(c, '\'' | '"' | '\\')).collect();
    (!delimiter.is_empty()).then(|| Heredoc {
        quoted: delimiter.chars().count() < word.len(),
        delimiter,
        dash,
        next: i,
    })
}

/// The index after the heredoc's end line, its text starting at `from`; `None` when none comes.
pub(crate) fn heredoc_end(chars: &[char], from: usize, doc: &Heredoc) -> Option<usize> {
    let mut start = from;
    while start <= chars.len() {
        let end = chars[start..].iter().position(|c| *c == '\n').map_or(chars.len(), |n| start + n);
        let line: String = chars[start..end].iter().collect();
        if (if doc.dash { line.trim_start_matches('\t') } else { &line }) == doc.delimiter {
            return Some(end);
        }
        start = end + 1;
    }
    None
}

/// The index of the `)` that closes the group whose text starts at `start`, past quotes, nested
/// substitutions and heredocs. `None` when it never closes.
pub(crate) fn group_end(chars: &[char], start: usize) -> Option<usize> {
    let (mut i, mut depth, mut single, mut double) = (start, 0, false, false);
    let mut docs: Vec<Heredoc> = vec![];
    while i < chars.len() {
        match chars[i] {
            '\\' if !single => i += 1,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '$' if !single && chars.get(i + 1) == Some(&'(') => i = group_end(chars, i + 2)?,
            '`' if !single => {
                i += 1;
                while chars.get(i).is_some_and(|c| *c != '`') {
                    i += if chars[i] == '\\' { 2 } else { 1 };
                }
            }
            '<' if !single && !double => {
                if chars.get(i + 1..i + 3) == Some(&['<', '<']) {
                    i += 2;
                } else if let Some(doc) = heredoc_at(chars, i) {
                    i = doc.next - 1;
                    docs.push(doc);
                }
            }
            '\n' if !single && !double => {
                for doc in docs.drain(..) {
                    match heredoc_end(chars, i + 1, &doc) {
                        Some(end) => i = end,
                        None => break,
                    }
                }
                // The end line's own break is read again, with nothing left open.
                if chars.get(i) != Some(&'\n') {
                    continue;
                }
            }
            '(' if !single && !double => depth += 1,
            ')' if !single && !double && depth == 0 => return Some(i),
            ')' if !single && !double => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// [`group_end`], or for text it can't follow the parenthesis that evens the count, else the end.
pub(crate) fn group_end_or_guess(chars: &[char], start: usize) -> usize {
    group_end(chars, start).unwrap_or_else(|| {
        let mut depth = 1;
        for (j, c) in chars.iter().enumerate().skip(start) {
            depth += i32::from(*c == '(') - i32::from(*c == ')');
            if depth == 0 {
                return j;
            }
        }
        chars.len()
    })
}

/// How many characters of `rest`, the text after a `$`, are the `(…)` of a substitution.
pub(crate) fn group_len(rest: impl Iterator<Item = char>) -> Option<usize> {
    let chars: Vec<char> = rest.collect();
    (chars.first() == Some(&'(')).then(|| group_end(&chars, 1).map(|e| e + 1)).flatten()
}
