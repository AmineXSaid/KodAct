use std::path::{Path, PathBuf};

/// Resolve a tool's path argument against the project directory.
pub fn expand_path(raw: &str, base: &Path) -> PathBuf {
    kodact_permissions::normalize(Path::new(raw.trim()), base)
}

/// Keep the head and tail of long output, eliding the middle.
pub fn truncate_middle(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let half = max / 2;
    let mut head_end = half;
    while !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len() - half;
    while !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let dropped = s[head_end..tail_start].lines().count();
    format!("{}\n\n... [{dropped} lines truncated] ...\n\n{}", &s[..head_end], &s[tail_start..])
}

/// Fit `text` into `max` characters (GOALS pillar 1: output budgets). Long
/// output keeps its head and tail; the full text is saved in the session's
/// spill directory and the result says where, so nothing is lost for good.
pub fn fit_output(ctx: &crate::ToolContext, text: &str, max: usize, label: &str) -> String {
    if looks_binary(text) {
        return format!(
            "[Binary {label}: about {} bytes, not shown. To look inside it, pipe it through `file`, `strings` or \
             `xxd | head`.]",
            text.len()
        );
    }
    if text.len() <= max {
        return text.to_string();
    }
    let id = if ctx.tool_use_id.is_empty() { "output" } else { ctx.tool_use_id.as_str() };
    let saved = spill_text(ctx.spill_dir.as_deref(), &format!("{id}-{label}.txt"), text);
    let body = truncate_middle(text, max);
    match saved {
        Some(p) => format!(
            "{body}\n\n[The full {label} ({} lines, {} characters) is saved at {}. Grep it, or Read it with offset \
             and limit, instead of running the command again.]",
            text.lines().count(),
            text.len(),
            p.display()
        ),
        None => body,
    }
}

/// Output that isn't text: a NUL, or more than one character in ten that is a control character
/// or a byte that wasn't UTF-8. Escape codes, tabs and line breaks are text; so is a log with a
/// few bad bytes.
fn looks_binary(text: &str) -> bool {
    if text.contains('\0') {
        return true;
    }
    let (mut all, mut odd) = (0usize, 0usize);
    for c in text.chars() {
        all += 1;
        if c == '\u{FFFD}' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x1b' | '\x08' | '\x0c')) {
            odd += 1;
        }
    }
    all >= 16 && odd * 10 > all
}

/// A note [`fit_output`] left in a result: what was saved, how many lines it had, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedOutput {
    pub label: String,
    pub lines: usize,
    pub path: String,
}

/// `text` without the notes [`fit_output`] added for the model, and those notes. A screen shows
/// the output and says in its own words how long it was and where the whole of it is.
pub fn split_saved_output(text: &str) -> (String, Vec<SavedOutput>) {
    static NOTE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\n*\[The full (\w+) \((\d+) lines, \d+ characters\) is saved at (.+?)\. Grep it, or Read it with offset and limit, instead of running the command again\.\]",
        )
        .expect("valid regex")
    });
    let mut notes = vec![];
    let rest = NOTE.replace_all(text, |c: &regex::Captures| {
        notes.push(SavedOutput { label: c[1].to_string(), lines: c[2].parse().unwrap_or(0), path: c[3].to_string() });
        ""
    });
    (rest.into_owned(), notes)
}

/// Save `text` as `name` in the session's spill directory (`ToolContext::spill_dir`), which the
/// model can read back without a prompt. The file's path, or `None` with no spill directory or
/// when the write fails.
pub fn spill_text(dir: Option<&Path>, name: &str, text: &str) -> Option<PathBuf> {
    let dir = dir?;
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(name);
    std::fs::write(&path, text).ok()?;
    Some(path)
}

/// Save `text` in the spill directory as the first free `<stem>-<n>.txt`. The name is claimed
/// with an exclusive create, so two writers (a session and its sub-agents, or two processes on
/// one session) never share a file. The file's path, or `None` as for [`spill_text`].
pub fn spill_numbered(dir: Option<&Path>, stem: &str, text: &str) -> Option<PathBuf> {
    use std::io::Write;
    let dir = dir?;
    std::fs::create_dir_all(dir).ok()?;
    for n in 1u32.. {
        let path = dir.join(format!("{stem}-{n}.txt"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => return f.write_all(text.as_bytes()).ok().map(|()| path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// `cat -n` style numbering used by Read and in edit snippets.
/// What to try when `path` is not there (GOALS pillar 4: an error that says the next step):
/// the nearest directory that exists, and the entries in it whose names are close to the one
/// asked for (another case, another extension, a longer or shorter name).
pub fn missing_path_hint(path: &Path) -> String {
    let Some(dir) = path.ancestors().skip(1).find(|a| a.is_dir()) else { return String::new() };
    let wanted = path.strip_prefix(dir).ok().and_then(|rest| rest.components().next());
    let Some(wanted) = wanted.map(|c| c.as_os_str().to_string_lossy().to_lowercase()) else { return String::new() };
    let stem = wanted.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(&wanted).to_string();
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    let total = names.len();
    let close: Vec<String> = names
        .into_iter()
        .filter(|n| {
            let n = n.to_lowercase();
            let n_stem = n.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(&n);
            n == wanted
                || n_stem == stem
                || (stem.len() >= 3 && (n.contains(&stem) || (n_stem.len() >= 3 && stem.contains(n_stem))))
                // A slip of the keys: `utlis.py` for `utils.py`, one edit in four letters.
                || (stem.chars().count() >= 4 && typo_distance(&stem, n_stem) <= (stem.chars().count() / 4).max(1))
        })
        .take(5)
        .map(|n| dir.join(n).display().to_string())
        .collect();
    let whole = path.parent() == Some(dir);
    let place = if whole {
        format!("Its directory exists: {}.", dir.display())
    } else {
        format!("The nearest directory that exists is {}.", dir.display())
    };
    if !close.is_empty() {
        return format!(" {place} Close names there: {}.", close.join(", "));
    }
    // The directory asked for isn't there under any close name: the file may be, somewhere
    // below the nearest directory that exists (another folder name, another case).
    let elsewhere = named_like_below(dir, path);
    if !elsewhere.is_empty() {
        return format!(
            " {place} A file with a close name is elsewhere below it: {}. If that is the one meant, use it \
             instead of creating a new file.",
            elsewhere.join(", ")
        );
    }
    format!(" {place} Nothing there has a similar name ({total} entries; list it with LS or Glob).")
}

/// Edits between `a` and `b`, a swap of two letters next to each other counting as one
/// (optimal string alignment distance).
fn typo_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// Files below `dir` whose name is close to `path`'s last component (the same name in another
/// case, or the same stem), nearest first, at most five. The walk is bounded, and skips hidden
/// directories and dependency or build folders.
fn named_like_below(dir: &Path, path: &Path) -> Vec<String> {
    const MAX_VISITED: usize = 20_000;
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { return vec![] };
    let stem = name.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(&name).to_string();
    let close = |n: &str| {
        let n = n.to_lowercase();
        let n_stem = n.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(&n);
        n == name
            || n_stem == stem
            || (stem.len() >= 4 && (n_stem.starts_with(&stem) || stem.starts_with(n_stem) && n_stem.len() >= 4))
    };
    let (mut found, mut visited) = (vec![], 0usize);
    let mut level = vec![dir.to_path_buf()];
    // Breadth first: the nearest matches come first.
    while !level.is_empty() && found.len() < 5 && visited < MAX_VISITED {
        let mut next = vec![];
        for d in level {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                visited += 1;
                let n = e.file_name().to_string_lossy().into_owned();
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if is_dir {
                    if !n.starts_with('.')
                        && !matches!(
                            n.as_str(),
                            "node_modules" | "target" | "__pycache__" | "dist" | "build" | "vendor"
                        )
                    {
                        next.push(e.path());
                    }
                } else if close(&n) && found.len() < 5 {
                    found.push(e.path().display().to_string());
                }
            }
        }
        level = next;
    }
    found
}

pub fn number_lines(lines: &[&str], first: usize) -> String {
    let mut out = String::new();
    for (i, l) in lines.iter().enumerate() {
        out.push_str(&format!("{:>6}\t{}\n", first + i, l));
    }
    out
}

/// How a text file's bytes are written, so a change to it keeps the bytes it didn't touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    /// UTF-8 with stray bytes that aren't (a truncated log, two files joined). Each such byte is
    /// kept as a private-use character ([`STRAY`]) and written back as it was.
    Utf8WithStrays,
    /// A legacy 8-bit file: each byte is one character.
    Latin1,
}

/// Where stray bytes go: byte `b` is the character `STRAY + b`, in the last private-use plane.
const STRAY: u32 = 0x10_FE00;

/// A text file's characters and encoding. Bytes that aren't UTF-8 make it Latin-1, unless the
/// file also has valid multi-byte UTF-8 characters: then it is UTF-8 with a few bad bytes, and
/// as Latin-1 every accent in it would read as two characters. `None` for binary (a NUL).
pub fn decode_text(bytes: Vec<u8>) -> Option<(String, Encoding)> {
    let bytes = match String::from_utf8(bytes) {
        Ok(s) => return Some((s, Encoding::Utf8)),
        Err(e) => e.into_bytes(),
    };
    if bytes.contains(&0) {
        return None;
    }
    if bytes.utf8_chunks().all(|c| c.valid().is_ascii()) {
        return Some((bytes.iter().map(|&b| b as char).collect(), Encoding::Latin1));
    }
    let mut text = String::with_capacity(bytes.len());
    for c in bytes.utf8_chunks() {
        text.push_str(c.valid());
        text.extend(c.invalid().iter().filter_map(|&b| char::from_u32(STRAY + u32::from(b))));
    }
    Some((text, Encoding::Utf8WithStrays))
}

/// `text` as the bytes a file in `encoding` holds; an error naming the first character the
/// encoding has no byte for.
pub fn encode_text(text: &str, encoding: Encoding) -> Result<Vec<u8>, String> {
    match encoding {
        Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
        Encoding::Utf8WithStrays => {
            let mut out = Vec::with_capacity(text.len());
            for c in text.chars() {
                match u32::from(c).checked_sub(STRAY).and_then(|b| u8::try_from(b).ok()) {
                    Some(b) => out.push(b),
                    None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                }
            }
            Ok(out)
        }
        Encoding::Latin1 => text
            .chars()
            .map(|c| {
                u8::try_from(u32::from(c)).map_err(|_| {
                    format!(
                        "The file is Latin-1 encoded and has no byte for {c:?} (U+{:04X}); the file was left \
                         unchanged. Use only characters Latin-1 has, or convert the file to UTF-8 first.",
                        u32::from(c)
                    )
                })
            })
            .collect(),
    }
}

/// [`decode_text`] of a file; `None` also when it can't be read.
pub fn read_text(path: &Path) -> Option<(String, Encoding)> {
    decode_text(std::fs::read(path).ok()?)
}

/// What a path is when it is neither a file nor a folder. Reading one can wait for ever (a pipe
/// nobody writes to) or never end (`/dev/zero` filled the memory).
pub fn special_file(meta: &std::fs::Metadata) -> Option<&'static str> {
    if meta.is_file() || meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let t = meta.file_type();
        if t.is_fifo() {
            return Some("a pipe");
        }
        if t.is_socket() {
            return Some("a socket");
        }
    }
    Some("a device")
}
