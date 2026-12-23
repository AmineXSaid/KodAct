use crate::scan::{starts_comment, Cursor};

/// Split a shell command line into its simple commands at `&&`, `||`, `;`,
/// `|`, `&` and newlines, ignoring separators inside quotes. Subshell and
/// substitution syntax (`$(...)`, backticks) is kept inside its command so a
/// rule never matches only the outer part.
pub fn split_compound(cmd: &str) -> Vec<String> {
    split_with_separators(cmd).into_iter().map(|(part, _)| part).collect()
}

/// Whether the text left (`rest`) ends each heredoc in turn with its delimiter's line.
fn all_end(rest: &[char], heredocs: &[(String, bool, Option<usize>)]) -> bool {
    let text: String = rest.iter().collect();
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
    let all: Vec<char> = cmd.chars().collect();
    let mut chars = Cursor::new(&all);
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
            while let Some(&n) = chars.peek().filter(|&&n| n == ' ' || n == '\t') {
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
        // A substitution is one unit, whatever is in it: a message's text in a heredoc holds quotes.
        if c == '$' && !single && !tick && paren == 0 {
            if let Some(group) = chars.group() {
                cur.push(c);
                cur.extend(group);
                continue;
            }
        }
        // A comment runs nothing, and an apostrophe in it opens no quote: `ls # it's` hid the
        // commands on the lines after it.
        let word_starts = starts_comment(cur.chars().next_back()) && !cur.ends_with("\\ ");
        if c == '#' && !single && !double && !tick && word_starts {
            let comment: String = std::iter::once(c)
                .chain(std::iter::from_fn(|| chars.peek().is_some_and(|n| *n != '\n').then(|| chars.next()).flatten()))
                .collect();
            if paren > 0 {
                cur.push_str(&comment);
            }
            continue;
        }
        // A heredoc whose end line never comes is not taken for one: the lines after it stay
        // commands (as a caller that has already cut the bodies out passes them).
        if !quoted && c == '\n' && !heredocs.is_empty() && !all_end(chars.rest(), &heredocs) {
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
            // `>| file` writes over a file whatever `noclobber` says: a redirection too.
            if c == '|' && cur.ends_with('>') && !cur.ends_with("\\>") {
                cur.push(c);
                continue;
            }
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

/// The command without the redirects that write no file: into the null device (`2>/dev/null`,
/// `&>/dev/null`) and onto a stream already open (`2>&1`). `None` when another redirect is left. A
/// `>` in quotes is text: `grep 'a > b' f`.
pub fn without_quiet_redirects(part: &str) -> Option<String> {
    if part.contains("<<") {
        return (!part.contains('>')).then(|| part.to_string()); // A heredoc's text has quotes of its own.
    }
    let c: Vec<char> = part.chars().collect();
    let ends = |i: usize| c.get(i).is_none_or(|x| x.is_whitespace());
    let (mut out, mut i, mut single, mut double) = (String::new(), 0, false, false);
    while i < c.len() {
        match c[i] {
            '\\' if !single => {
                out.push(c[i]);
                i += 1;
            }
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '>' if !single && !double => {
                if out.ends_with('<') {
                    return None;
                }
                // `2>` and `&>`: which stream.
                let word = out.trim_end_matches(|x: char| x.is_ascii_digit() || x == '&').len();
                if out[..word].chars().next_back().is_none_or(char::is_whitespace) || out.ends_with('&') {
                    out.truncate(word);
                }
                i += 1;
                if c.get(i) == Some(&'>') {
                    i += 1;
                }
                if c.get(i) == Some(&'&') {
                    let from = i + 1;
                    i = from;
                    while c.get(i).is_some_and(char::is_ascii_digit) {
                        i += 1;
                    }
                    i += usize::from(i == from && c.get(i) == Some(&'-'));
                    if i == from || !ends(i) {
                        return None;
                    }
                } else {
                    while matches!(c.get(i), Some(' ' | '\t')) {
                        i += 1;
                    }
                    let null: Vec<char> = "/dev/null".chars().collect();
                    if !c[i.min(c.len())..].starts_with(&null) || !ends(i + null.len()) {
                        return None;
                    }
                    i += null.len();
                }
                continue;
            }
            _ => {}
        }
        out.extend(c.get(i));
        i += 1;
    }
    (!single && !double).then_some(out)
}

/// The files a simple command's redirects write (`> f`, `>>f`, `2> f`, `&> f`, `>| f`), quotes
/// removed. `>&2` and `>&-` name no file, and a heredoc's text is not read.
pub(crate) fn redirect_targets(part: &str) -> Vec<String> {
    let c: Vec<char> = part.chars().collect();
    let (mut out, mut i, mut single, mut double, mut heredoc) = (vec![], 0, false, false, false);
    while i < c.len() {
        match c[i] {
            '\\' if !single => i += 1,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '<' if !single && !double && c.get(i + 1) == Some(&'<') => {
                heredoc |= c.get(i + 2) != Some(&'<');
                i += 2;
            }
            '\n' if heredoc && !single && !double => break,
            '>' if !single && !double => {
                i += 1;
                while matches!(c.get(i), Some('>' | '|')) {
                    i += 1;
                }
                let dup = c.get(i) == Some(&'&');
                i += usize::from(dup);
                while c.get(i).is_some_and(|x| *x == ' ' || *x == '\t') {
                    i += 1;
                }
                // `>(cmd)` is a substitution.
                if c.get(i) == Some(&'(') {
                    continue;
                }
                let (mut word, mut quote) = (String::new(), None);
                while let Some(&x) = c.get(i) {
                    match quote {
                        Some(q) if x == q => quote = None,
                        Some(_) => word.push(x),
                        None if x == '\'' || x == '"' => quote = Some(x),
                        None if x.is_whitespace() || "<>;|&()".contains(x) => break,
                        None if x == '\\' => {
                            i += 1;
                            word.extend(c.get(i));
                        }
                        None => word.push(x),
                    }
                    i += 1;
                }
                let number = !word.is_empty() && word.chars().all(|x| x.is_ascii_digit() || x == '-');
                if !word.is_empty() && !(dup && number) {
                    out.push(word);
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// `word` with the variables of KodAct's own environment filled in, as the shell will do:
/// `$HOME/x` names a path in the home folder. A variable that isn't set stays as written.
pub(crate) fn expand_vars(word: &str) -> String {
    let (mut out, mut rest) = (String::new(), word);
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (name, end) = match after.strip_prefix('{').and_then(|b| b.split_once('}')) {
            Some((n, _)) => (n, n.len() + 2),
            None => {
                let n = after.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(after.len());
                (&after[..n], n)
            }
        };
        match std::env::var(name).ok().filter(|_| !name.is_empty()) {
            Some(v) => out.push_str(&v),
            None => out.push_str(&rest[at..at + 1 + end]),
        }
        rest = &after[end..];
    }
    out + rest
}

/// `text` with `$NAME` and `${NAME}` replaced by the values in `set`; others stay as written.
pub(crate) fn fill(text: &str, set: &[(String, String)]) -> String {
    let mut out = text.to_string();
    for (name, value) in set {
        out = out.replace(&format!("${{{name}}}"), value);
        let plain = format!("${name}");
        let mut from = 0;
        while let Some(at) = out[from..].find(&plain).map(|i| i + from) {
            let end = at + plain.len();
            if out[end..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                from = end;
            } else {
                out.replace_range(at..end, value);
                from = at + value.len();
            }
        }
    }
    out
}

/// What `{a,b}` in a word stands for, one level at a time; the word alone when it has none.
pub(crate) fn expand_braces(word: &str) -> Vec<String> {
    let found = word.find('{').and_then(|o| word[o..].find('}').map(|c| (o, o + c)));
    match found {
        Some((o, c)) if word[o..c].contains(',') => {
            word[o + 1..c].split(',').map(|a| format!("{}{a}{}", &word[..o], &word[c + 1..])).collect()
        }
        _ => vec![word.to_string()],
    }
}
