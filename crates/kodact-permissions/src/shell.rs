/// Split a shell command line into its simple commands at `&&`, `||`, `;`,
/// `|`, `&` and newlines, ignoring separators inside quotes. Subshell and
/// substitution syntax (`$(...)`, backticks) is kept inside its command so a
/// rule never matches only the outer part.
pub fn split_compound(cmd: &str) -> Vec<String> {
    split_with_separators(cmd).into_iter().map(|(part, _)| part).collect()
}

/// Whether the text left (`rest`) ends each heredoc in turn with its delimiter's line.
fn all_end(rest: &std::iter::Peekable<std::str::Chars>, heredocs: &[(String, bool, Option<usize>)]) -> bool {
    let text: String = rest.clone().collect();
    let mut lines = text.split('\n');
    heredocs.iter().all(|(delim, dash, _)| lines.any(|l| (if *dash { l.trim_start_matches('\t') } else { l }) == delim))
}

/// What follows a simple command in a command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Separator {
    /// `&&`
    And,
    /// `||`
    Or,
    /// `;` or a newline
    Seq,
    /// `|`
    Pipe,
    /// `&`
    Background,
    /// The end of the line.
    End,
}

/// [`split_compound`], with what follows each simple command.
pub fn split_with_separators(cmd: &str) -> Vec<(String, Separator)> {
    let mut out: Vec<(String, Separator)> = vec![];
    let mut cur = String::new();
    let mut chars = cmd.chars().peekable();
    let (mut single, mut double, mut paren, mut tick) = (false, false, 0i32, false);
    // Heredocs opened on this line, `(delimiter, <<- strips tabs, index of the command in out)`:
    // their bodies, up to the delimiter's line, belong to that command. Split by lines, a
    // body's text read as commands of their own ("Bash(line one *)", "Bash(EOF *)").
    let mut heredocs: Vec<(String, bool, Option<usize>)> = vec![];
    while let Some(c) = chars.next() {
        let quoted = single || double || tick || paren > 0;
        if !quoted && c == '<' && chars.peek() == Some(&'<') {
            chars.next();
            cur.push_str("<<");
            if chars.peek() == Some(&'<') {
                continue; // `<<<` is a here-string, on its line.
            }
            let dash = chars.peek() == Some(&'-');
            if dash {
                cur.push(chars.next().unwrap_or('-'));
            }
            while let Some(&n) = chars.peek().filter(|n| **n == ' ' || **n == '\t') {
                cur.push(n);
                chars.next();
            }
            let mut word = String::new();
            while let Some(&n) = chars.peek() {
                if n.is_whitespace() || ";|&<>()".contains(n) {
                    break;
                }
                word.push(n);
                cur.push(n);
                chars.next();
            }
            let delim: String = word.chars().filter(|c| !matches!(c, '\'' | '"' | '\\')).collect();
            if !delim.is_empty() {
                heredocs.push((delim, dash, None));
            }
            continue;
        }
        // A heredoc whose end line never comes is not taken for one: the lines after it stay
        // commands (as a caller that has already cut the bodies out passes them).
        if !quoted && c == '\n' && !heredocs.is_empty() && !all_end(&chars, &heredocs) {
            heredocs.clear();
        }
        if !quoted && c == '\n' && !heredocs.is_empty() {
            if !cur.trim().is_empty() {
                out.push((cur.trim().to_string(), Separator::Seq));
            }
            cur.clear();
            let last = out.len().saturating_sub(1);
            for (delim, dash, owner) in std::mem::take(&mut heredocs) {
                let mut body = String::new();
                loop {
                    let line: String = chars.by_ref().take_while(|&n| n != '\n').collect();
                    let ended = chars.peek().is_none();
                    body.push('\n');
                    body.push_str(&line);
                    let text = if dash { line.trim_start_matches('\t') } else { line.as_str() };
                    if text == delim || ended {
                        break;
                    }
                }
                if let Some((part, _)) = out.get_mut(owner.unwrap_or(last)) {
                    part.push_str(&body);
                }
            }
            continue;
        }
        match c {
            '\\' if !single => {
                cur.push(c);
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                continue;
            }
            '\'' if !double && !tick => single = !single,
            '"' if !single && !tick => double = !double,
            '`' if !single => tick = !tick,
            '(' if !single && !double => paren += 1,
            ')' if !single && !double => paren -= 1,
            _ => {}
        }
        let quoted = single || double || tick || paren > 0;
        if !quoted && matches!(c, ';' | '\n' | '|' | '&') {
            // `>&` / `2>&1` and `&>` are redirections, not separators.
            if c == '&' && (cur.ends_with('>') || chars.peek() == Some(&'>')) {
                cur.push(c);
                continue;
            }
            let doubled = (c == '|' && chars.peek() == Some(&'|')) || (c == '&' && chars.peek() == Some(&'&'));
            if doubled {
                chars.next();
            }
            let sep = match (c, doubled) {
                ('|', true) => Separator::Or,
                ('|', false) => Separator::Pipe,
                ('&', true) => Separator::And,
                ('&', false) => Separator::Background,
                _ => Separator::Seq,
            };
            if !cur.trim().is_empty() {
                out.push((cur.trim().to_string(), sep));
                for h in heredocs.iter_mut().filter(|h| h.2.is_none()) {
                    h.2 = Some(out.len() - 1);
                }
            }
            cur.clear();
            continue;
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push((cur.trim().to_string(), Separator::End));
    }
    out
}
