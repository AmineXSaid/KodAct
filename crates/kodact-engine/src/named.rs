//! What a person's request names: the files and the commands in it, and a size limit stated
//! for a file. Read from the request's own words, nothing else.
//!
//! - A **file** is a path (`src/main.rs`, `./out/report.json`, `dist/`) or a name with an
//!   extension (`answer.txt`). A word with a slash is a path when it says so: it is there, starts
//!   at a root, ends with `/`, or ends with a file's name. Words joined by a slash (`and/or`,
//!   `input/output`), URLs, e-mail addresses, version numbers (`1.4.0`) and abbreviations
//!   (`e.g.`) are not files. A name alone (`parser.py`) that isn't at the project's root is the
//!   file of that name elsewhere in the project (`src/parser.py`), when there is one.
//! - A **command** is a span in backticks whose first word is a program this machine has
//!   (on `PATH`) or a script in the project (`./build.sh`, `python3 run_tests.py`), and that
//!   the request asks to run or to pass: "run `make test`", "make `make test` pass", "verify
//!   with `pytest -q`". A command only mentioned ("see `make deploy` for releases") is not asked
//!   for: reading a request is a guess, and it acts on what the request says, never on a word
//!   it lacks (docs/goal.md, rule 10).
//! - A **size limit** is a size with its unit (`40 KB`, `2048 bytes`, `<5000 bytes`) after "at
//!   most", "under", "no more than", "less than", "smaller than", "below", "max", "maximum",
//!   "limit" or `<`/`<=`/`≤`. "Under", "less than", "smaller than", "below" and `<` are strict
//!   (`<5000 bytes`: 4,999 at most), as a test's `size < 5000` is. The limit is the file's that
//!   its sentence names, when it names exactly one. A sentence that names no file ("your
//!   program must be <5000 bytes") sets the limit of the one file the request asks for that
//!   doesn't exist yet, or, of several, of the one whose type the sentence names ("c program":
//!   `model.c`; "the Python script": `run.py`).
//!
//! A file is one to make only where the request asks for it. Named in a clause where the person
//! says what they will do ("I will run it /app/a.out", "I will test it by calling gcc -o image
//! image.c && ./image"), with no "you" or "your" in between and no "write it" after, it is
//! theirs to build or run. Named
//! in a sentence that only says what was ("the file was named oldnotes.txt"), it is
//! described. Either way it is named but not asked for, unless another sentence asks for it.
//!
//! Named but not asked: a path of one part at the root (`/health`, `/about.html`: a route more than
//! a file at `/`), a name introduced as an example ("e.g.", "for example", "such as") or inside a
//! `{…}`/`[…]` data sample, a name inside an archive the sentence names ("notes.txt inside
//! backup.zip") or in a git branch ("an index.html file from the main branch"), the arguments
//! of a quoted invocation ("called with "./tool in.json""), and the commands the person says they
//! can run in an indented block. Never a name an ask verb governs
//! (write, create, save, put, make, generate, produce, output, store, build, compile, implement,
//! add, print: "Write the answer to /answer.txt", "Write a parser (e.g. parser.py)"): that stays
//! asked whatever else is said of it, as does what the tests will read or run. `~/x` is the home
//! folder's. Before a name is called missing, the folders the request says its outputs go to and
//! the files the turn wrote under the project or there are looked through for it, and the note
//! says where it was looked for.
//!
//! A sentence that says not to do something, or sets something aside ("don't run `make
//! deploy`", "never touch secrets.env", "avoid `git push`", "use X instead of Y", "without
//! `sudo`"), names nothing: what it names is not asked for. A request that isn't in English
//! names nothing at all: these words are English, and in another language a prohibition would
//! be missed, so the reading stays silent rather than guess.

use std::path::{Path, PathBuf};

/// The files, commands and size limits a request names.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Named {
    pub files: Vec<String>,
    pub commands: Vec<String>,
    /// A file and the most bytes the request allows it, with the words that said so.
    pub limits: Vec<(String, u64, String)>,
    /// Files named in a sentence that asks to delete or remove something.
    pub removed: Vec<String>,
    /// Files named as alternatives, `a.txt or b.toml` (`either … or …`): one of them is asked
    /// for, not each.
    pub either: Vec<(String, String)>,
    /// Files named only as what the person will build or run themselves ("I will run it
    /// /app/a.out"), or in a sentence that only says what was ("the file was named
    /// notes-old.txt"): named, not asked to be made.
    pub not_asked: Vec<String>,
    /// Folders (and the files in them) the request says outputs go to: a name an ask verb governs
    /// after "in", "into", "under", "to" or "at", or the folder such a file is in. Where a missing
    /// file is looked for besides the project; a folder named as an input is not one.
    pub out_folders: Vec<String>,
}

/// Verbs that ask for the name they govern to be made: it stays asked whatever else a rule says
/// of it ([`Mention::governed`]).
const ASK_VERBS: [&str; 28] = [
    "write",
    "writes",
    "create",
    "creates",
    "save",
    "saves",
    "make",
    "makes",
    "generate",
    "generates",
    "produce",
    "produces",
    "output",
    "outputs",
    "put",
    "puts",
    "store",
    "stores",
    "build",
    "builds",
    "compile",
    "compiles",
    "implement",
    "implements",
    "add",
    "adds",
    "print",
    "prints",
];
/// Verbs that put files into a folder the request names, besides [`ASK_VERBS`]: the folder is one
/// where the request's files go.
const PLACE_VERBS: [&str; 11] =
    ["clone", "download", "extract", "unzip", "unpack", "copy", "move", "install", "place", "deploy", "checkout"];
/// Words after which a new clause starts, as a comma or a semicolon ends one.
const CLAUSE_WORDS: [&str; 7] = ["and", "but", "then", "so", "which", "while", "because"];

/// Words that turn a sentence into a prohibition, or set aside what it names: whole words,
/// in any case.
const PROHIBITIONS: [&str; 17] = [
    "don't",
    "dont",
    "do not",
    "never",
    "not",
    "must not",
    "mustn't",
    "shouldn't",
    "cannot",
    "can't",
    "won't",
    "avoid",
    "avoiding",
    "without",
    "instead of",
    "except",
    "skip",
];
/// Words that ask for work: a sentence in the past tense with one of them still asks ("the
/// report was wrong, so write report.md again").
const ASK_WORDS: [&str; 30] = [
    "write",
    "create",
    "make",
    "save",
    "put",
    "store",
    "output",
    "produce",
    "generate",
    "build",
    "compile",
    "should",
    "must",
    "need",
    "needs",
    "please",
    "ensure",
    "call",
    "add",
    "implement",
    "fix",
    "update",
    "modify",
    "edit",
    "change",
    "keep",
    "return",
    "print",
    "copy",
    "move",
];
/// Words just before a command that ask to run it ("run `make test`", "then execute `./x.sh`").
const RUN_WORDS: [&str; 8] = ["run", "rerun", "re-run", "execute", "invoke", "launch", "start", "call"];
/// Words just after a command that ask for it to pass ("make `make test` pass", "`npm test` must
/// succeed").
const PASS_WORDS: [&str; 7] = ["pass", "passes", "succeed", "succeeds", "work", "works", "green"];
/// Words just after a command that say what it does: a request to run it when the request
/// wants it so ("so that `x 1994` prints `MCMXCIV`", "`x` must print ..."), a description
/// otherwise ("`route.py <path>` prints the backend").
const EXPECT_WORDS: [&str; 10] =
    ["prints", "print", "outputs", "output", "returns", "return", "exits", "exit", "shows", "writes"];
/// Words just after a command that say it fails: of a check, a request to make it pass.
const FAIL_WORDS: [&str; 7] = ["fails", "fail", "failing", "failed", "errors", "breaks", "crashes"];
/// Words that make "with `x`" a request to run it, when one comes before it in the sentence
/// ("verify with `pytest -q`", "run the tests with `npm test`").
const CHECK_WORDS: [&str; 12] =
    ["run", "verify", "check", "test", "tests", "confirm", "validate", "build", "compile", "lint", "format", "execute"];
/// The words that introduce the command a check verb asks for.
const WITH_WORDS: [&str; 3] = ["with", "using", "via"];
/// Common English words of requests, to tell an English request from one in another language.
const ENGLISH: [&str; 96] = [
    "the", "a", "an", "to", "of", "in", "on", "for", "with", "and", "or", "so", "it", "its", "this", "that", "these",
    "those", "is", "are", "be", "was", "must", "should", "can", "will", "not", "from", "by", "at", "as", "if", "then",
    "than", "all", "each", "every", "only", "into", "out", "up", "my", "your", "me", "you", "we", "i", "what", "which",
    "how", "why", "where", "when", "does", "do", "there", "here", "please", "but", "after", "before", "until", "now",
    "new", "same", "fix", "write", "run", "make", "add", "create", "change", "update", "remove", "delete", "rename",
    "use", "using", "keep", "read", "find", "check", "test", "tests", "build", "move", "copy", "save", "set", "show",
    "print", "pass", "file", "most", "under", "least",
];
/// Common words of other languages that requests are written in: more of them than of
/// [`ENGLISH`] means the request isn't English.
const FOREIGN: [&str; 62] = [
    "le", "la", "les", "des", "du", "et", "est", "pas", "ne", "une", "pour", "dans", "avec", "sur", "que", "qui", "ce",
    "el", "los", "las", "del", "y", "es", "para", "con", "por", "una", "se", "lo", "al", "der", "die", "das", "und",
    "ist", "nicht", "mit", "für", "auf", "ein", "eine", "den", "dem", "zu", "von", "im", "o", "os", "não", "com", "um",
    "uma", "da", "il", "gli", "di", "e", "è", "che", "non", "si", "en",
];
/// Words before a size that make it a limit.
const LIMIT_WORDS: [&str; 12] = [
    "at most",
    "under",
    "no more than",
    "less than",
    "smaller than",
    "below",
    "maximum",
    "max",
    "limit",
    "<=",
    "≤",
    "<",
];

impl Named {
    pub fn from_request(text: &str, project: &Path) -> Named {
        let mut n = Named::default();
        if !looks_english(text) {
            return n;
        }
        // Limits stated without a file: (the file types their sentence names, bytes, words).
        let mut unattached: Vec<(Vec<&'static str>, u64, String)> = vec![];
        // Files some sentence asks for, and those named only where none does.
        let (mut asked, mut not_asked): (Vec<String>, Vec<String>) = (vec![], vec![]);
        // The words of the sentence before, when it ended with "e.g.": a name opening this one is
        // its example, and the verb of that sentence governs it.
        let mut after_example: Option<Vec<String>> = None;
        for sentence in sentences(text) {
            let words: Vec<String> = sentence.split_whitespace().map(|w| trim_word(w).to_lowercase()).collect();
            let seed = after_example.take();
            if sentence.trim_end().ends_with("e.g.") {
                after_example = Some(words.clone());
            }
            let lower = sentence.to_lowercase().replace('\u{2019}', "'");
            if PROHIBITIONS.iter().any(|w| has_word(&lower, w)) {
                continue;
            }
            // In the order the sentence names them: backticked spans and plain words alike.
            let mut files_here = vec![];
            // How each was first named here: where, and what the words before it say about it.
            let mut how: Vec<Mention> = vec![];
            // The sentence's words so far, lower case: what comes just before a name.
            let mut before: Vec<String> = match seed {
                Some(mut w) => {
                    w.push("e.g".into());
                    w
                }
                None => vec![],
            };
            // Where the clause the next word is in began, and how deep in {…} or […] it is.
            let (mut clause_from, mut depth) = (0usize, 0i32);
            let tokens = tokens(&sentence);
            for (i, part) in sentence.split('`').enumerate() {
                if i % 2 == 1 {
                    let span = part.trim().to_string();
                    if let Some(cmd) = as_command(&span, project) {
                        // A check said to fail ("`make test` fails") is one to make pass.
                        let failing_check = said_to_fail(&tokens, i / 2) && crate::verify::named_check(&cmd, project);
                        if asked_to_run(&tokens, i / 2) || failing_check {
                            push(&mut n.commands, cmd);
                        }
                    } else if is_file_word(&span) && file_evidence(&span, project, &before, !files_here.is_empty()) {
                        note_either(&mut n.either, &files_here, &before, &span);
                        if !files_here.contains(&span) {
                            how.push(Mention::new(&span, &before, clause_from, depth > 0));
                        }
                        push(&mut files_here, span.clone());
                    }
                    before.push(span.to_lowercase());
                    continue;
                }
                let raw: Vec<&str> = part.split_whitespace().collect();
                for (wi, word) in raw.iter().enumerate() {
                    let w = trim_word(word);
                    if let Some(m) = how.last_mut().filter(|m| m.at + 1 == before.len()) {
                        m.route = matches!(
                            w.to_lowercase().as_str(),
                            "route" | "routes" | "endpoint" | "endpoints" | "url" | "page" | "path" | "handler"
                        ) && m.name.starts_with('/');
                    }
                    // Words in a quote after "called with" and the like are an invocation.
                    if word.starts_with(['"', '\'']) && invocation_marker(&before) {
                        before.push(QUOTED_COMMAND.into());
                    }
                    let literal = depth > 0 || word.trim_start_matches(['(', '"', '\'']).starts_with(['{', '[']);
                    if is_file_word(w) && file_evidence(w, project, &before, !files_here.is_empty()) {
                        note_either(&mut n.either, &files_here, &before, w);
                        if !files_here.contains(&w.to_string()) {
                            how.push(Mention::new(w, &before, clause_from, literal));
                        }
                        push(&mut files_here, w.to_string());
                    }
                    before.push(w.to_lowercase());
                    depth += word.matches(['{', '[']).count() as i32 - word.matches(['}', ']']).count() as i32;
                    depth = depth.max(0);
                    // A comma, semicolon or colon ends a clause, unless an example follows it ("a
                    // script, for example run.sh"); so does a word like "and" or "but".
                    let example_next =
                        matches!(raw.get(wi + 1).map(|w| w.to_lowercase()).as_deref(), Some("e.g." | "e.g" | "eg"))
                            || (matches!(raw.get(wi + 1).map(|w| w.to_lowercase()).as_deref(), Some("for" | "such"))
                                && matches!(
                                    raw.get(wi + 2).map(|w| w.to_lowercase()).as_deref(),
                                    Some("example" | "instance" | "as")
                                ));
                    if (word.ends_with([',', ';', ':']) && !example_next)
                        || CLAUSE_WORDS.contains(&w.to_lowercase().as_str())
                    {
                        clause_from = before.len();
                    }
                }
            }
            // Named only: in an archive the sentence names, as an example or a value in a data
            // sample, as a route or a root folder, or in the invocation a request states; or where
            // the person says what they will do with it. A name an ask verb governs is asked
            // whatever else is said of it: a file missing from the work is worse than a note too many.
            let mut only_named: Vec<String> = vec![];
            for (k, m) in how.iter().enumerate() {
                let in_archive = how[k + 1..].iter().any(|a| is_archive(&a.name) && inside(&before, m.at, a.at));
                if m.example
                    || in_archive
                    || in_branch(&before, m.at)
                    || root_part(&m.name)
                    || invocation_argument(&before, &how, k)
                {
                    push(&mut only_named, m.name.clone());
                }
            }
            let governed: Vec<String> = how
                .iter()
                .enumerate()
                .filter(|(k, _)| governs(&before, &how, *k))
                .map(|(_, m)| m.name.clone())
                .collect();
            let theirs_here: Vec<String> = how.iter().filter(|m| m.theirs).map(|m| m.name.clone()).collect();
            match (files_here.as_slice(), size_limit(&sentence)) {
                ([file], Some((bytes, said))) => n.limits.push((file.clone(), bytes, said)),
                ([], Some((bytes, said))) => unattached.push((type_words(&lower), bytes, said)),
                _ => {}
            }
            let removing = asks_to_remove(&lower);
            let described = describes_past(&lower);
            // "I'm going to open notes.md, so write it": the sentence asks for what it named.
            let asks_for_it = ASK_WORDS.iter().any(|w| has_word(&lower, &format!("{w} it")));
            let outs: Vec<String> = how
                .iter()
                .enumerate()
                .filter(|(k, _)| out_target(&before, &how, *k))
                .map(|(_, m)| m.name.clone())
                .collect();
            for f in files_here {
                if removing {
                    push(&mut n.removed, f);
                } else {
                    if outs.contains(&f) {
                        push(&mut n.out_folders, f.clone());
                    }
                    if governed.contains(&f) {
                        push(&mut asked, f.clone());
                    } else if described || only_named.contains(&f) || (theirs_here.contains(&f) && !asks_for_it) {
                        push(&mut not_asked, f.clone());
                    } else {
                        push(&mut asked, f.clone());
                    }
                    push(&mut n.files, f);
                }
            }
        }
        let alias = n.merge_aliases();
        let to = |f: &String| alias.iter().find(|(a, _)| a == f).map_or_else(|| f.clone(), |(_, p)| p.clone());
        let asked: Vec<String> = asked.iter().map(to).collect();
        for f in not_asked.iter().map(to) {
            if !asked.contains(&f) {
                push(&mut n.not_asked, f);
            }
        }
        // A limit without a file: the one new file the request asks for, or the one of its
        // type. Files there already are what the request reads, not what it asks to be made.
        if unattached.is_empty() {
            return n;
        }
        let located = locate(&n.files, project);
        let new: Vec<&String> = located
            .iter()
            .filter(|(f, at)| !n.removed.contains(f) && !n.not_asked.contains(f) && !at.iter().any(|p| p.exists()))
            .map(|(f, _)| f)
            .collect();
        for (types, bytes, said) in unattached {
            let of_type: Vec<&&String> = new.iter().filter(|f| types.iter().any(|t| *t == extension(f))).collect();
            let file = match (new.as_slice(), of_type.as_slice()) {
                ([one], _) => Some((*one).clone()),
                (_, [one]) => Some((**one).clone()),
                _ => None,
            };
            if let Some(f) = file.filter(|f| !n.limits.iter().any(|(g, ..)| g == f)) {
                n.limits.push((f, bytes, said));
            }
        }
        n
    }

    pub fn names_files(&self) -> bool {
        !self.files.is_empty()
    }

    /// A name alone that is the last part of a path the request also names (`algo.py` beside
    /// `/app/repo/algo.py`) is that file: it is dropped, and a limit or an alternative given for
    /// it is the path's. Read as a file of its own at the project's root, it was reported missing
    /// (a run of 2026-11-15) once the model had made it where the request said.
    /// A name alone that ends a path the request also names is that path: merged into it.
    /// Returns the pairs (name, path), so lists kept beside these follow them.
    fn merge_aliases(&mut self) -> Vec<(String, String)> {
        let alias: Vec<(String, String)> = self
            .files
            .iter()
            .filter(|f| !f.contains('/'))
            .filter_map(|name| {
                let path = self.files.iter().find(|p| p.contains('/') && file_name(p) == name.as_str())?;
                Some((name.clone(), path.clone()))
            })
            .collect();
        if alias.is_empty() {
            return alias;
        }
        let to = |f: &String| alias.iter().find(|(a, _)| a == f).map_or_else(|| f.clone(), |(_, p)| p.clone());
        self.files.retain(|f| !alias.iter().any(|(a, _)| a == f));
        for (f, ..) in &mut self.limits {
            *f = to(f);
        }
        for (a, b) in &mut self.either {
            (*a, *b) = (to(a), to(b));
        }
        alias
    }

    /// Named commands no command run this turn contains.
    pub fn unrun_commands(&self, ran: &[String]) -> Vec<String> {
        let ran: Vec<String> = ran.iter().map(|r| squash(r)).collect();
        self.commands.iter().filter(|c| !ran.iter().any(|r| r.contains(&squash(c)))).cloned().collect()
    }

    /// Named files over the limit the request states for them, as the run's result reports them.
    pub fn over_limits(&self, project: &Path) -> Vec<OverLimit> {
        self.over_limit(project).into_iter().map(|(file, size, limit, _)| OverLimit { file, size, limit }).collect()
    }

    /// Named files over the limit the request states for them: (file, size, limit, the words).
    pub fn over_limit(&self, project: &Path) -> Vec<(String, u64, u64, String)> {
        self.limits
            .iter()
            .filter_map(|(f, max, said)| {
                let size = std::fs::metadata(resolve(f, project)).ok()?.len();
                (size > *max).then(|| (f.clone(), size, *max, said.clone()))
            })
            .collect()
    }
}

/// What the model is told before the turn ends, when the request names something that isn't
/// there: `None` when everything it names is. `missing` are the files it asks to be made that
/// still don't exist ([`Watched::still_missing`]): a file it names that existed when the turn
/// started and is gone now was renamed or removed, as asked or not, and isn't said missing.
#[cfg(test)]
pub(crate) fn report(
    n: &Named,
    missing: Vec<String>,
    project: &Path,
    ran: &[String],
) -> Option<(String, serde_json::Value)> {
    let places = vec![None; missing.len()];
    report_at(n, missing, &places, project, ran)
}

/// [`report`], with where each missing file was looked for ([`Watched::looked_for`]).
pub(crate) fn report_at(
    n: &Named,
    missing: Vec<String>,
    places: &[Option<PathBuf>],
    project: &Path,
    ran: &[String],
) -> Option<(String, serde_json::Value)> {
    let unrun = n.unrun_commands(ran);
    let over = n.over_limit(project);
    if missing.is_empty() && unrun.is_empty() && over.is_empty() {
        return None;
    }
    let ticks = |v: &[String]| v.iter().map(|x| format!("`{x}`")).collect::<Vec<_>>().join(", ");
    let mut lines = vec!["Before you finish, compare with the request:".to_string()];
    if !missing.is_empty() {
        // "`index.html` (looked for at `/app/index.html`)": where the name was read to be.
        let said: Vec<String> = missing
            .iter()
            .zip(places)
            .map(|(m, at)| match at {
                Some(at) => format!("`{m}` (looked for at `{}`)", at.display()),
                None => format!("`{m}`"),
            })
            .collect();
        lines.push(format!("- It names files that don't exist: {}.", said.join(", ")));
    }
    if !unrun.is_empty() {
        lines.push(format!("- It names commands that didn't run in this turn: {}.", ticks(&unrun)));
    }
    for (f, size, max, said) in &over {
        lines.push(format!("- It asks for `{f}` {said}; the file is {size} bytes (the limit read as {max} bytes)."));
    }
    lines.push(
        "If the request needs them, do it now. If a name was only an example, or something is meant to be \
         missing, say so in your answer."
            .into(),
    );
    let record = serde_json::json!({
        "kind": crate::nudges::Nudge::Constraints.as_str(),
        "missing_files": missing,
        "unrun_commands": unrun,
        "over_limit": over.iter().map(|(f, size, max, _)| serde_json::json!({"file": f, "size": size, "limit": max})).collect::<Vec<_>>(),
    });
    Some((format!("<system-reminder>\n{}\n</system-reminder>", lines.join("\n")), record))
}

/// A file the request states a size limit for, over it when the turn ends: one entry of the
/// result's `verification.over_limit`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OverLimit {
    /// The file as the request names it.
    pub file: String,
    /// Its size in bytes.
    pub size: u64,
    /// The most bytes the request allows it (`<5000 bytes`: 4,999).
    pub limit: u64,
}

/// A file as it is on disk: its size and modification time.
type FileState = (u64, Option<std::time::SystemTime>);

/// A file as it is on disk, or `None` when there is none.
fn file_state(p: &Path) -> Option<FileState> {
    let m = std::fs::metadata(p).ok().filter(|m| m.is_file())?;
    Some((m.len(), m.modified().ok()))
}

/// The files a request names, watched on disk through a turn: what counts as progress.
///
/// The files that don't exist when the turn starts are what the request asks to be made, its
/// deliverables, except those named in a sentence that asks to remove something. When there
/// are some, only a change to a named file is progress: helper scripts and scratch files are
/// work towards them, not them. A change is seen on disk, so a script that writes a deliverable
/// counts as much as an edit tool does. When every named file already exists (a request to fix
/// `parser.py`), a change can rightly land in a file the request didn't name, and any file
/// written counts.
#[derive(Debug, Clone, Default)]
pub(crate) struct Watched {
    files: Vec<(String, PathBuf, Option<FileState>)>,
    /// The named files that didn't exist when the turn started, as the request names them.
    deliverables: Vec<String>,
    /// Alternatives (`a.txt or b.toml`): either one existing is the other one made.
    either: Vec<(String, String)>,
    /// Where a name alone is looked for at the end, as at the start ([`locate`]).
    project: PathBuf,
    /// The folders the request names (`/var/www/html`, `lib/`), and those holding the files it
    /// names by a full path: a name given without its folder may have been made in one of them.
    folders: Vec<PathBuf>,
    /// Files the turn wrote, as the model's edit tools report them.
    wrote: Vec<PathBuf>,
}

impl Watched {
    /// A name alone found elsewhere in the project (`parser.py` for `src/parser.py`) is watched
    /// there, as a file the request reads: it is not one to make.
    pub fn at_start(n: &Named, project: &Path) -> Watched {
        let mut files = vec![];
        for (f, at) in locate(&n.files, project) {
            for p in at.into_iter().filter(|p| !p.is_dir()) {
                let st = file_state(&p);
                files.push((f.clone(), p, st));
            }
        }
        let mut deliverables = vec![];
        for (f, _, st) in &files {
            if st.is_none() && !n.removed.contains(f) && !n.not_asked.contains(f) {
                push(&mut deliverables, f.clone());
            }
        }
        // Candidates, checked for being folders when a name is missing, not now: a folder the
        // turn makes (a repository it clones) is looked in too. Only places the request says its
        // outputs go ([`Named::out_folders`]): a folder named as an input is not one. A path with
        // an extension is a file, and the folder it is in is the candidate.
        let mut folders: Vec<PathBuf> = vec![];
        for f in n.out_folders.iter().filter(|f| !n.removed.contains(f)) {
            let p = resolve(f, project);
            let file = !f.ends_with('/') && !extension(f).is_empty();
            let place = if file { p.parent().map(Path::to_path_buf) } else { Some(p) };
            if let Some(d) = place.filter(|d| d.parent().is_some() && d != project && !folders.contains(d)) {
                folders.push(d);
            }
        }
        folders.truncate(MAX_FOLDERS);
        Watched {
            files,
            deliverables,
            either: n.either.clone(),
            project: project.to_path_buf(),
            folders,
            wrote: vec![],
        }
    }

    /// Files the turn wrote so far: a name the request gives without a folder that was written
    /// anywhere is not missing.
    pub fn note_written(&mut self, files: Vec<PathBuf>) {
        self.wrote = files;
    }

    /// The request names files that didn't exist when the turn started.
    pub fn asks_for_new(&self) -> bool {
        !self.deliverables.is_empty()
    }

    /// Named files that changed since the last look (created, rewritten, removed).
    pub fn changed(&mut self) -> Vec<String> {
        let mut out = vec![];
        for (name, path, st) in &mut self.files {
            let now = file_state(path);
            if now != *st {
                *st = now;
                push(&mut out, name.clone());
            }
        }
        out
    }

    /// Does a command name one of the files (by its path, or its file name)?
    pub fn named_in(&self, command: &str) -> bool {
        self.files.iter().any(|(n, p, _)| {
            command.contains(n.as_str())
                || p.file_name().is_some_and(|f| command.contains(f.to_string_lossy().as_ref()))
        })
    }

    /// The files a row of limits is about: those whose words the row's label carries
    /// (`north` for `routes_north.csv`), else all of them.
    pub fn names_for(&self, row: Option<&str>) -> Vec<String> {
        let words = |s: &str| -> Vec<String> {
            s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1).map(String::from).collect()
        };
        let mut all: Vec<String> = vec![];
        for (n, ..) in &self.files {
            push(&mut all, n.clone());
        }
        let Some(row) = row else { return all };
        let row = words(row);
        let some: Vec<String> = all
            .iter()
            .filter(|n| {
                let mine = words(n);
                let own: Vec<&String> = mine.iter().filter(|w| !all.iter().all(|o| words(o).contains(w))).collect();
                !own.is_empty() && own.iter().all(|w| row.contains(w))
            })
            .cloned()
            .collect();
        if some.is_empty() {
            all
        } else {
            some
        }
    }

    /// Of the files the request asks to be made, those that still don't exist. A named file that
    /// was there when the turn started is never among them: gone now, it was renamed or removed
    /// (`Rename helper.py to utils.py` leaves no `helper.py`), not left unmade.
    ///
    /// Of two alternatives (`requirements.txt or pyproject.toml`), one existing is enough: the
    /// other is not missing.
    ///
    /// A name alone (`helper.py`, `__init__.py`) is the file of that name anywhere in the project,
    /// as at the start ([`locate`]): one made in a folder of its own (a package, `tests/`, a folder
    /// the turn made) is not missing. The request gave no folder for it, so none is wrong. The
    /// project is searched only when such a name is missing where it was watched.
    pub fn still_missing(&self) -> Vec<String> {
        let exists = |name: &str| self.files.iter().any(|(n, p, _)| n == name && p.exists());
        let covered =
            |name: &str| self.either.iter().any(|(a, b)| (a == name && exists(b)) || (b == name && exists(a)));
        let missing: Vec<String> = self
            .files
            .iter()
            .filter(|(n, p, _)| self.deliverables.contains(n) && !p.exists() && !covered(n))
            .map(|(n, ..)| n.clone())
            .collect();
        let alone: Vec<&str> = missing.iter().filter(|n| !n.contains('/')).map(String::as_str).collect();
        let missing: Vec<String> = if alone.is_empty() {
            missing
        } else {
            let made = found_elsewhere(&alone, &self.project, usize::MAX);
            missing.into_iter().filter(|n| n.contains('/') || !made.iter().any(|(f, _)| f == n)).collect()
        };
        self.not_made_elsewhere(missing)
    }

    /// Of the names still missing, those not found where the request's own words point: a path or
    /// a name given without its folder, relative to the project, made under a folder the request
    /// names (`/var/www/html/index.html` for `index.html`) or written by the turn anywhere that
    /// ends with it. Names at a root (`/app/x`, `~/x`) are exact. The search under a folder is
    /// bounded ([`MAX_DEPTH`], [`MAX_SEARCHED`]) and runs only for a name that is missing.
    fn not_made_elsewhere(&self, missing: Vec<String>) -> Vec<String> {
        let relative = |n: &str| !(n.starts_with('/') || n == "~" || n.starts_with("~/"));
        let plain = |n: &str| n.trim_start_matches("./").trim_end_matches('/').to_string();
        let mut left: Vec<String> = vec![];
        let mut out = vec![];
        for n in missing {
            let rel = plain(&n);
            // Written under the project or a folder the request says outputs go to: a file made
            // elsewhere (`/tmp/x/report.txt`) is not the one the request names.
            let ours = |w: &PathBuf| w.starts_with(&self.project) || self.folders.iter().any(|d| w.starts_with(d));
            let written =
                relative(&n) && !rel.is_empty() && self.wrote.iter().any(|w| ours(w) && w.ends_with(Path::new(&rel)));
            let under = relative(&n) && self.folders.iter().any(|d| d.is_dir() && d.join(&rel).exists());
            if written || under {
                continue;
            }
            if relative(&n) && !rel.contains('/') && !rel.is_empty() {
                left.push(rel);
            }
            out.push(n);
        }
        if left.is_empty() {
            return out;
        }
        let names: Vec<&str> = left.iter().map(String::as_str).collect();
        let mut found: Vec<String> = vec![];
        for d in self.folders.iter().filter(|d| d.is_dir()) {
            for (f, _) in found_elsewhere(&names, d, MAX_DEPTH) {
                push(&mut found, f);
            }
        }
        out.into_iter().filter(|n| !found.contains(&plain(n))).collect()
    }

    /// Where a missing name was looked for, when that says more than the name: `index.html` is
    /// `/app/index.html`; a full path stands alone.
    pub fn looked_for(&self, name: &str) -> Option<PathBuf> {
        let at = resolve(name, &self.project);
        (at.as_path() != Path::new(name)).then_some(at)
    }

    /// [`Self::looked_for`] for each of `missing`.
    pub fn looked_for_each(&self, missing: &[String]) -> Vec<Option<PathBuf>> {
        missing.iter().map(|n| self.looked_for(n)).collect()
    }

    /// The missing files, each with where it was looked for (`index.html (looked for at
    /// /app/index.html)`), as one line of text.
    pub fn describe_missing(&self, missing: &[String]) -> Vec<String> {
        missing
            .iter()
            .map(|n| match self.looked_for(n) {
                Some(at) => format!("{n} (looked for at {})", at.display()),
                None => n.clone(),
            })
            .collect()
    }
}

/// A sentence's words in order, lower case and without the punctuation around them; a span in
/// backticks is one token, `None`, numbered by the order of the spans.
fn tokens(sentence: &str) -> Vec<Option<String>> {
    let mut out = vec![];
    for (i, part) in sentence.split('`').enumerate() {
        if i % 2 == 1 {
            out.push(None);
            continue;
        }
        for w in part.split_whitespace() {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-').to_lowercase();
            if !w.is_empty() {
                out.push(Some(w));
            }
        }
    }
    out
}

/// Does the sentence ask to run (or pass) its `nth` backticked span: a run word among the
/// three words before it, a pass word among the three after it, "with" (`using`, `via`) just
/// before it after a word that runs or checks something, or what it must do after it ("prints",
/// "returns") where the sentence wants it so ("so that", "make sure", "must").
fn asked_to_run(tokens: &[Option<String>], nth: usize) -> bool {
    let Some(at) = span_at(tokens, nth) else { return false };
    let word = |t: &Option<String>, list: &[&str]| t.as_deref().is_some_and(|w| list.contains(&w));
    let before = &tokens[at.saturating_sub(3)..at];
    let after = &tokens[at + 1..(at + 4).min(tokens.len())];
    if before.iter().any(|t| word(t, &RUN_WORDS)) || after.iter().any(|t| word(t, &PASS_WORDS)) {
        return true;
    }
    if at > 0 && word(&tokens[at - 1], &WITH_WORDS) && tokens[..at - 1].iter().any(|t| word(t, &CHECK_WORDS)) {
        return true;
    }
    let pair = |a: &str, b: &str| tokens[..at].windows(2).any(|w| word(&w[0], &[a]) && word(&w[1], &[b]));
    let wanted = after.iter().any(|t| word(t, &["must", "should"]))
        || pair("so", "that")
        || pair("such", "that")
        || pair("make", "sure")
        || tokens[..at].iter().any(|t| word(t, &["ensure", "ensures"]));
    wanted && after.iter().any(|t| word(t, &EXPECT_WORDS))
}

/// Does the sentence say its `nth` backticked span fails: a fail word among the three after it.
fn said_to_fail(tokens: &[Option<String>], nth: usize) -> bool {
    let Some(at) = span_at(tokens, nth) else { return false };
    tokens[at + 1..(at + 4).min(tokens.len())].iter().any(|t| t.as_deref().is_some_and(|w| FAIL_WORDS.contains(&w)))
}

/// Where the `nth` backticked span is among a sentence's tokens.
fn span_at(tokens: &[Option<String>], nth: usize) -> Option<usize> {
    tokens.iter().enumerate().filter(|(_, t)| t.is_none()).map(|(i, _)| i).nth(nth)
}

/// Is `w` in `text` as a whole word (or phrase): no letter, digit or `_` right before or after.
/// Does a sentence ask for something to be gone? What it names is then not missing when it is.
/// By stem, so every form counts (`delete`, `deleted`, `deleting`, `deletion`; `remove`,
/// `removing`, `removal`; `clean up`, `cleaned up`, `cleanup`; `get rid of`, `got rid of`), and the
/// command `rm` only as a word of its own: `form of`, `platform` and `long-term` have its letters,
/// not its sense.
fn asks_to_remove(lower: &str) -> bool {
    let words: Vec<&str> = lower
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    has_word(lower, "rid of")
        || words.iter().enumerate().any(|(i, w)| {
            w.starts_with("delet")
                || w.starts_with("remov")
                || *w == "rm"
                || *w == "cleanup"
                || *w == "clean-up"
                || (w.starts_with("clean") && words.get(i + 1) == Some(&"up"))
        })
}

/// The person says what they will do, in the clause the next word belongs to: "I will",
/// "I'll", "we will", "I'm going to", and no "you" or "your" since. What the tests will read or
/// run is not here: it is the request's deliverable. What follows is theirs to
/// build or run ("I will run it /app/a.out"), not asked of the model ("I will need you to write
/// report.md", "I'll run your script solve.py" ask for it).
fn person_says(before: &[String]) -> bool {
    let word = |i: usize| before.get(i).map(|w| w.replace('\u{2019}', "'")).unwrap_or_default();
    for i in (0..before.len()).rev() {
        let w = word(i);
        if matches!(w.as_str(), "you" | "your" | "yours" | "you'll" | "you're" | "you've" | "you'd") {
            return false;
        }
        let prev = if i > 0 { word(i - 1) } else { String::new() };
        let prev2 = if i > 1 { word(i - 2) } else { String::new() };
        let future = matches!(w.as_str(), "i'll" | "we'll")
            || (matches!(w.as_str(), "will" | "shall") && matches!(prev.as_str(), "i" | "we"))
            || (w == "going"
                && (matches!(prev.as_str(), "i'm" | "we're")
                    || (prev == "am" && prev2 == "i")
                    || (prev == "are" && prev2 == "we")));
        if future {
            return true;
        }
    }
    false
}

/// How a name was first mentioned in a sentence.
struct Mention {
    name: String,
    /// Its place among the sentence's words so far.
    at: usize,
    /// Where the clause it is in began.
    clause_from: usize,
    /// The person says what they will do with it ([`person_says`]), or shows a command that
    /// runs it ([`person_runs`]).
    theirs: bool,
    /// It is introduced as an example ([`introduced_as_example`]), or is a value inside a `{…}` or
    /// `[…]` data sample: a name in it is data, not a file asked for.
    example: bool,
    /// The word after it calls it a route ("/health route", "/login page"): a place served, not a
    /// file to make.
    route: bool,
}

impl Mention {
    fn new(name: &str, before: &[String], clause_from: usize, in_literal: bool) -> Mention {
        Mention {
            name: name.to_string(),
            at: before.len(),
            clause_from,
            theirs: person_says(before) || person_runs(before),
            example: in_literal || introduced_as_example(before),
            route: false,
        }
    }
}

/// The word that follows "called with", "invoked with", "invoked as" or "run with" when a quoted
/// command comes next: a stated invocation, whose arguments are inputs.
/// The word that stands for a line break inside an indented block joined to its sentence.
const BLOCK: &str = "\u{21b5}";

const QUOTED_COMMAND: &str = "\u{27e6}quoted\u{27e7}";

fn invocation_marker(before: &[String]) -> bool {
    matches!(
        before.iter().rev().take(2).rev().map(String::as_str).collect::<Vec<_>>().as_slice(),
        ["called" | "invoked", "with" | "as"] | ["run", "with"]
    )
}

/// Is the name at `how[k]` the object of an ask verb in its own clause: after "write", "create",
/// "save", "put" and the rest of [`ASK_VERBS`], with no other name between the verb and it, or
/// after "to the file"? Then it is a file to make, whatever else the sentence says of it.
fn governs(before: &[String], how: &[Mention], k: usize) -> bool {
    let m = &how[k];
    if m.route {
        return false;
    }
    let clause = &before[m.clause_from.min(m.at)..m.at];
    if clause.windows(2).any(|w| w[1] == "file" && matches!(w[0].as_str(), "the" | "a" | "new"))
        && clause.iter().any(|w| matches!(w.as_str(), "to" | "into" | "in" | "as"))
    {
        let file_at = clause.iter().rposition(|w| w == "file").unwrap_or(0);
        if !how[..k].iter().any(|p| p.at > m.clause_from + file_at) {
            return true;
        }
    }
    let Some(verb) = clause.iter().rposition(|w| ASK_VERBS.contains(&w.as_str())) else { return false };
    !how[..k].iter().any(|p| p.at > m.clause_from + verb)
}

/// Is the name at `how[k]` a place the request's outputs go: after "in", "into", "under", "to",
/// "at" or "inside" (and the article or "folder" after it) in a clause with an ask verb or a verb
/// that puts files somewhere ([`PLACE_VERBS`]), or a path of the root governed by an ask verb?
fn out_target(before: &[String], how: &[Mention], k: usize) -> bool {
    let m = &how[k];
    let clause = &before[m.clause_from.min(m.at)..m.at];
    let verbed = clause.iter().any(|w| ASK_VERBS.contains(&w.as_str()) || PLACE_VERBS.contains(&w.as_str()));
    let prep = clause
        .iter()
        .rev()
        .find(|w| !matches!(w.as_str(), "the" | "a" | "an" | "new" | "folder" | "directory" | "dir" | "my" | "our"))
        .is_some_and(|w| matches!(w.as_str(), "in" | "into" | "under" | "to" | "at" | "inside"));
    (verbed && prep) || (m.name.starts_with('/') && governs(before, how, k))
}

/// The person shows a command that runs or builds it: "so that I can run" before an indented
/// block of commands, and the name inside that block. "I can read it from x" is prose, and its
/// name is asked.
fn person_runs(before: &[String]) -> bool {
    let Some(block) = before.iter().position(|w| w == BLOCK) else { return false };
    let intro = &before[..block];
    let Some(can) = intro.iter().rposition(|w| w == "can") else { return false };
    let said = can > 0 && matches!(intro[can - 1].as_str(), "i" | "we");
    let you = intro[can..].iter().any(|w| matches!(w.as_str(), "you" | "your" | "yours"));
    let runs =
        intro[can..].iter().any(|w| RUN_WORDS.contains(&w.as_str()) || matches!(w.as_str(), "build" | "compile"));
    said && !you && runs
}

/// A name just after "e.g.", "for example", "for instance", "such as" or "as an example" in its
/// sentence is an example of the kind of thing meant, not a file the request asks for. (After a
/// thing an ask verb governs, it is that thing's name, and [`governs`] keeps it asked.)
fn introduced_as_example(before: &[String]) -> bool {
    // How many words after the marker the example runs: "(e.g. out.txt)", "such as a.c, b.c",
    // not the rest of the sentence ("(e.g. 42) to the file out.txt" asks for out.txt).
    const REACH: usize = 3;
    let n = before.len();
    before.iter().enumerate().any(|(i, w)| {
        let next = before.get(i + 1).map(String::as_str);
        let reach = |from: usize, len: usize| n > from && n <= from + len;
        match w.as_str() {
            "e.g" | "eg" => reach(i, REACH),
            "for" if matches!(next, Some("example" | "instance")) => reach(i + 1, REACH),
            "such" if next == Some("as") => reach(i + 1, REACH),
            "an" if next == Some("example") && i > 0 && before[i - 1] == "as" => reach(i + 1, REACH),
            _ => false,
        }
    })
}

/// A file type that holds other files.
fn is_archive(name: &str) -> bool {
    matches!(
        extension(name).as_str(),
        "zip"
            | "tar"
            | "gz"
            | "tgz"
            | "bz2"
            | "xz"
            | "zst"
            | "7z"
            | "rar"
            | "jar"
            | "war"
            | "whl"
            | "deb"
            | "rpm"
            | "iso"
    )
}

/// The name at word `a` is said to be inside the one at word `b`: "notes.txt inside backup.zip",
/// "extract notes.txt from backup.zip", "the password is in notes.txt within backup.zip", "the word
/// in secret.txt in the backup.zip archive". An article after the preposition is passed over; a
/// word after the archive's name ("archive", "file") is no matter, it follows the archive.
fn inside(before: &[String], a: usize, b: usize) -> bool {
    let mut between = before.get(a + 1..b.min(before.len())).unwrap_or_default();
    while let Some((last, rest)) = between.split_last() {
        if matches!(last.as_str(), "the" | "a" | "an" | "this" | "that" | "my" | "our") {
            between = rest;
        } else {
            break;
        }
    }
    b > a + 1
        && between.len() <= 3
        && between.last().is_some_and(|w| matches!(w.as_str(), "inside" | "in" | "within" | "from"))
}

/// The name at word `a` is said to be a file of a git branch, which holds files as an archive
/// does: "an index.html file from the main branch", "index.html on the dev branch", "a dev branch
/// with an index.html file". It is in the branch's commits, put there by whoever pushes to it, not
/// a file of the working tree to make. A word or two may name the branch ("the release-2
/// branch", "the main and dev branches"); "file" may follow the name.
fn in_branch(before: &[String], a: usize) -> bool {
    const ARTICLES: [&str; 6] = ["the", "a", "an", "its", "my", "our"];
    let is_branch = |w: &String| matches!(w.as_str(), "branch" | "branches");
    // After it: [file] from|in|on|of|at [the] <up to two names, "and" between> branch.
    let mut i = a + 1;
    if before.get(i).is_some_and(|w| w == "file") {
        i += 1;
    }
    let after = before.get(i).is_some_and(|w| matches!(w.as_str(), "from" | "in" | "on" | "of" | "at"))
        && before.iter().skip(i + 1).take(6).position(is_branch).is_some_and(|at| {
            let names = before[i + 1..i + 1 + at].iter().filter(|w| !ARTICLES.contains(&w.as_str()));
            names.filter(|w| !matches!(w.as_str(), "and" | "or")).count() <= 2
        });
    // Before it: branch with|containing|holding [a|an|the] <name>.
    let mut j = a;
    while j > 0 && ARTICLES.contains(&before[j - 1].as_str()) {
        j -= 1;
    }
    let before_it =
        j >= 2 && matches!(before[j - 1].as_str(), "with" | "containing" | "holding") && is_branch(&before[j - 2]);
    after || before_it
}

/// A name that is an argument of a stated invocation ("The tool is called with "./tool in.json
/// out.png"", also "invoked with", "invoked as", "run with", each followed by a quoted command):
/// a name after the quote opens, within a few words of it, when an earlier name came between: that
/// one is the program. The program is asked for as before; its arguments are inputs of the run.
fn invocation_argument(before: &[String], how: &[Mention], k: usize) -> bool {
    const REACH: usize = 8;
    let at = how[k].at;
    let quote = (0..at).rev().take(REACH).find(|&i| before[i] == QUOTED_COMMAND);
    quote.is_some_and(|q| how[..k].iter().any(|p| p.at > q))
}

/// A path of one part at the root (`/health`, `/404.html`, `/app/`): more likely a route or a
/// system folder than a file to make at `/`, and a wrong guess writes files there. Paths of two
/// parts or more (`/app/out.txt`) are unaffected.
fn root_part(name: &str) -> bool {
    name.starts_with('/') && !name.starts_with("//") && !name.trim_matches('/').contains('/')
}

/// A sentence that only says what was ("The file was named oldnotes.txt", "The password in
/// oldnotes.txt was written in this format"): in the past tense, with no word asking for work.
/// What it names is described, not asked for.
fn describes_past(lower: &str) -> bool {
    ["was", "were", "had"].iter().any(|w| has_word(lower, w)) && !ASK_WORDS.iter().any(|w| has_word(lower, w))
}

fn has_word(text: &str, w: &str) -> bool {
    text.match_indices(w).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + w.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric() && c != '_')
            && after.is_none_or(|c| !c.is_alphanumeric() && c != '_')
    })
}

/// Is the request in English: of its prose words (outside backticks, letters only), more are
/// common English words than common words of other languages, and at least a fifth are. A
/// request with no prose (paths and code alone) has nothing to misread.
fn looks_english(text: &str) -> bool {
    let mut prose = vec![];
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            continue;
        }
        for w in part.split_whitespace() {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            if !w.is_empty() && w.chars().all(char::is_alphabetic) {
                prose.push(w);
            }
        }
    }
    let english = prose.iter().filter(|w| ENGLISH.contains(&w.as_str())).count();
    let foreign = prose.iter().filter(|w| FOREIGN.contains(&w.as_str())).count();
    prose.is_empty() || (english > foreign && english * 5 >= prose.len())
}

/// `file` named right after `<the previous file> or`: the two are alternatives.
fn note_either(either: &mut Vec<(String, String)>, files_here: &[String], before: &[String], file: &str) {
    let [.., prev_word, or] = before else { return };
    let Some(prev) = files_here.last() else { return };
    if or == "or" && *prev_word == prev.to_lowercase() && prev != file {
        either.push((prev.clone(), file.to_string()));
    }
}

fn push(v: &mut Vec<String>, s: String) {
    if !v.contains(&s) {
        v.push(s);
    }
}

/// The last part of a path as the request writes it (`/app/repo/algo.py`: `algo.py`).
fn file_name(f: &str) -> &str {
    f.trim_end_matches('/').rsplit('/').next().unwrap_or(f)
}

fn resolve(f: &str, project: &Path) -> PathBuf {
    let p = Path::new(f);
    if f == "~" || f.starts_with("~/") {
        // The home folder, as the permission rules read it.
        kodact_permissions::normalize(p, project)
    } else if p.is_absolute() {
        p.to_path_buf()
    } else {
        project.join(p)
    }
}

/// Where each named file is: its path when that is there; for a name alone that isn't at the
/// project's root, the files of that name elsewhere in it ([`found_elsewhere`]); else its path,
/// still to be made.
fn locate(files: &[String], project: &Path) -> Vec<(String, Vec<PathBuf>)> {
    let alone: Vec<&str> =
        files.iter().filter(|f| !f.contains('/') && !resolve(f, project).exists()).map(String::as_str).collect();
    let elsewhere = found_elsewhere(&alone, project, usize::MAX);
    files
        .iter()
        .map(|f| {
            let there: Vec<PathBuf> = elsewhere.iter().filter(|(n, _)| n == f).map(|(_, p)| p.clone()).collect();
            (f.clone(), if there.is_empty() { vec![resolve(f, project)] } else { there })
        })
        .collect()
}

/// The most entries a search for names alone visits: a larger tree is cut there, and a name not
/// found by then is taken to be nowhere yet, as before the search.
const MAX_SEARCHED: usize = 20_000;

/// How deep a search under a folder the request names goes, and how many such folders are searched.
const MAX_DEPTH: usize = 6;
const MAX_FOLDERS: usize = 8;

/// Folders no request means when it names a file alone: what a build or an installer made.
const NOT_OWN: [&str; 8] =
    ["node_modules", "site-packages", "dist-packages", "__pycache__", "target", "dist", "build", "vendor"];

/// The files with these names in the project, nearest first: "fix parser.py" means
/// `src/parser.py`. Read as a file to make, it was reported missing, the model was told to
/// write it, and edits to the real one stopped counting as progress. Hidden folders, virtual
/// environments and the folders in [`NOT_OWN`] are skipped: pip's own `main.py` isn't the one a
/// request for `main.py` asks for. Walked only when a name alone isn't at the project's root;
/// `max_depth` bounds how many folders down it goes (a folder the request names is searched to
/// [`MAX_DEPTH`]).
fn found_elsewhere(names: &[&str], project: &Path, max_depth: usize) -> Vec<(String, PathBuf)> {
    let mut found = vec![];
    let (mut level, mut visited) = (if names.is_empty() { vec![] } else { vec![project.to_path_buf()] }, 0usize);
    let mut depth = 0;
    while !level.is_empty() && visited < MAX_SEARCHED && depth <= max_depth {
        depth += 1;
        let mut next = vec![];
        for dir in level {
            if visited >= MAX_SEARCHED {
                break;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            // A folder of a million files is read only up to what is left of the budget.
            let mut entries: Vec<_> = rd.flatten().take(MAX_SEARCHED - visited).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                visited += 1;
                let name = e.file_name().to_string_lossy().into_owned();
                let path = e.path();
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    if !name.starts_with('.') && !NOT_OWN.contains(&name.as_str()) && !path.join("pyvenv.cfg").exists()
                    {
                        next.push(path);
                    }
                } else if names.contains(&name.as_str()) && path.is_file() {
                    found.push((name, path));
                }
            }
        }
        level = next;
    }
    found
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Sentences, split at `.`/`!`/`?` followed by a space or the end, and at line breaks; a dot
/// inside a word (`main.py`, `1.5`) does not end one.
fn sentences(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut in_ticks = false;
    for (i, &c) in chars.iter().enumerate() {
        if c == '`' {
            in_ticks = !in_ticks;
        }
        let next = chars.get(i + 1).copied();
        // The lines of an indented block (4 spaces or a tab) go on with the sentence that introduces
        // them: commands the person lists, not sentences of their own. Not a list item (`-`, `*`,
        // `+`, `1.`, `1)`), which always starts its own; not after a line that ends in a full stop;
        // and not a line that sets something aside ("not", "never"…): a sentence with one is read
        // as no ask at all, and joined it would take the introducing line's names with it.
        let in_block = c == '\n' && {
            let rest: String = chars[i + 1..].iter().take_while(|c| **c != '\n').collect();
            let item = rest.trim_start();
            let list_item = item.starts_with(['-', '*', '+'])
                || item
                    .split_once(['.', ')'])
                    .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|d| d.is_ascii_digit()));
            let lower = rest.to_lowercase().replace('\u{2019}', "'");
            !item.is_empty()
                && (rest.starts_with("    ") || rest.starts_with('\t'))
                && !list_item
                && !cur.trim_end().ends_with(['.', '!', '?'])
                && !PROHIBITIONS.iter().any(|w| has_word(&lower, w))
        };
        let ends = !in_ticks
            && ((c == '\n' && !in_block) || (matches!(c, '.' | '!' | '?') && next.is_none_or(char::is_whitespace)));
        if c != '\n' {
            cur.push(c);
        } else if in_block {
            cur.push_str(" \u{21b5} ");
        }
        if ends && !cur.trim().is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// A word without the punctuation around it in a sentence.
fn trim_word(w: &str) -> &str {
    let punctuation =
        |c: char| matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | ':' | '!' | '?' | '*');
    // `(see x.txt).`: the full stop ends the sentence, after the bracket that closes the aside.
    w.trim_matches(punctuation).trim_end_matches('.').trim_end_matches(punctuation)
}

/// File types common enough that a bare name with one is read as a file even before it exists
/// (`answer.txt`, `weights.json`, `report.md`). Left out on purpose: extensions that are also
/// everyday attribute or function names in code (`self.data`, `math.log`, `self.db`, `self.cfg`,
/// `mock.patch`, `np.diff`, `process.env`, `np.mat`), and one- or two-letter ones that read as
/// variables (`p.r`, `v.o`). A file with any of these still counts when it exists or the request
/// asks to write it.
const FILE_EXTENSIONS: &str = concat!(
    "c h cc cpp cxx hpp hh cs java kt kts scala go rs py pyi pyx ipynb js mjs cjs jsx ts tsx rb ",
    "php pl pm lua jl swift dart exs erl hs clj vue svelte zig nim sh bash zsh fish ps1 bat sql ",
    "graphql proto cu cuh f90 sol tf hcl nix cmake mk gradle groovy el scm rkt asm wasm wat vhd ",
    "vhdl sv ",
    "txt md markdown rst adoc tex bib json jsonl ndjson yaml yml toml ini xml xsd csv ",
    "tsv plist html htm css scss sass less svg j2 jinja tpl erb ejs hbs ",
    "bak ",
    "bin dat sqlite sqlite3 parquet feather arrow avro orc h5 hdf5 npy npz pkl pickle pt pth ",
    "ckpt safetensors onnx gguf tflite pb joblib pdf doc docx xls xlsx ppt pptx odt ods odp rtf ",
    "epub png jpg jpeg gif bmp tif tiff webp ico ppm pgm pbm pnm heic psd mp3 wav flac ogg m4a ",
    "aac mp4 mkv mov avi webm srt vtt ttf otf woff woff2 ",
    "zip tar gz tgz bz2 xz zst 7z rar jar war whl deb rpm dmg iso so dll dylib exe pyc pem crt ",
    "cer csr pub p12 pfx ",
);
/// Words that ask for the file named just after them to be made (`Write me data.comp`, `generate
/// data.comp`, `save model.v2`): within [`WRITE_REACH`] words before the name. Farther, the name
/// may be anything the sentence goes on to mention (`Write code that uses np.float64`). Asking
/// forms only: `written as module.function` describes, it doesn't ask.
const WRITE_WORDS: &str = concat!(
    "write writes create creates save saves generate generates produce produces output outputs ",
    "export exports dump dumps store stores emit emits ",
);
const WRITE_REACH: usize = 2;

/// Is a word with the shape of a file name read as one? A path (with a folder) is when it says
/// so ([`path_evidence`]). A bare `name.ext` needs evidence: the file exists, its extension is a
/// common file type ([`FILE_EXTENSIONS`]), one of the few words before it asks to write it
/// ([`WRITE_WORDS`]), or it is where a sentence that writes files puts something (`Write the port
/// to port.txt and the process ID to server.pid`: after "to", with a write word and a file earlier
/// in the sentence, and not a numeric type: `converts the columns to np.float64`). `np.float64`,
/// `self.data` and `math.log` have a file name's shape, not its sense: read as files, they were
/// reported missing and the model was told to write them. `files_before`: the sentence already
/// named one.
fn file_evidence(w: &str, project: &Path, before: &[String], files_before: bool) -> bool {
    if w.contains('/') {
        return path_evidence(w, project);
    }
    if resolve(w, project).exists() || FILE_EXTENSIONS.split_whitespace().any(|e| e == extension(w)) {
        return true;
    }
    let asks_to_write = |b: &String| WRITE_WORDS.split_whitespace().any(|v| v == b);
    if before.iter().rev().take(WRITE_REACH).any(asks_to_write) {
        return true;
    }
    before.last().is_some_and(|b| b == "to" || b == "into")
        && files_before
        && before.iter().any(asks_to_write)
        && !numeric_type(&extension(w))
}

/// Does a word with a folder in it say it is a path? It is there, it starts at a root (`/app/x`,
/// `./x`, `../x`, `~/x`), it ends with `/` (a folder: `dist/`, not `w/`), or its last part is
/// named like a file (`out/plan_a.jsonl`). Words joined by a slash are not paths (`and/or`,
/// `input/output`, `missing/duplicate`): read as files, they were reported missing at the end of
/// the turn, and the model was told to make them.
fn path_evidence(w: &str, project: &Path) -> bool {
    let folder = w.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    resolve(w, project).exists()
        || ["/", "./", "../", "~/"].iter().any(|r| w.starts_with(r))
        || (w.ends_with('/') && folder.chars().count() > 1)
        || named_like_file(w.rsplit('/').next().unwrap_or(w))
}

/// `float64`, `int8`, `uint16`, `bfloat16`, `complex128`: a numeric type's name, not a file type.
fn numeric_type(ext: &str) -> bool {
    let bits = ext.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    bits.len() < ext.len() && matches!(bits, "8" | "16" | "32" | "64" | "128")
}

fn is_file_word(w: &str) -> bool {
    // `<` and `>` are markup or redirections (`</system-reminder>`, `2>/dev/null`), never a path.
    if w.is_empty()
        || w.contains(char::is_whitespace)
        || w.contains("://")
        || w.contains(['@', '<', '>'])
        || w.starts_with('-')
    {
        return false;
    }
    if w.starts_with("www.") || w.chars().all(|c| c == '/' || c == '.') {
        return false;
    }
    if w.contains('/') {
        // A path: at least one part with a letter or a digit, and only the characters paths are
        // made of (`ceil(len/64)*64`, `/^a$/` and `$HOME/x` are not), no spaces.
        return w.chars().any(|c| c.is_ascii_alphanumeric())
            && !w.starts_with("//")
            && w.chars().all(|c| c.is_alphanumeric() || "._-+~/:".contains(c));
    }
    named_like_file(w)
}

/// A name with an extension: a stem with a letter, an extension of letters and digits that isn't
/// all digits (`1.4.0`, `3.5`), and not an abbreviation (`e.g`, `i.e`).
fn named_like_file(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    let stem_ok = stem.chars().any(|c| c.is_ascii_alphabetic()) && !stem.split('.').all(|p| p.len() <= 1);
    let ext_ok = (1..=8).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && !ext.chars().all(|c| c.is_ascii_digit());
    stem_ok && ext_ok && stem.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
}

/// A backticked span that runs something here: its first word (after `VAR=value`s) is a program
/// on `PATH` or a file in the project.
fn as_command(span: &str, project: &Path) -> Option<String> {
    let words: Vec<&str> = span.split_whitespace().collect();
    let first = words.iter().find(|w| !(w.contains('=') && !w.starts_with('-') && !w.starts_with('/')))?;
    let ok = if first.contains('/') { resolve(first, project).is_file() } else { on_path(first) };
    ok.then(|| squash(span))
}

fn on_path(program: &str) -> bool {
    if program.is_empty() || !program.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c)) {
        return false;
    }
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

/// A size limit stated in a sentence: (the most bytes it allows, the words that state it).
fn size_limit(sentence: &str) -> Option<(u64, String)> {
    let lower = sentence.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        let w = w.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';' | ':'));
        // A sign stuck to the size: `<5000`, `<=4kb`, `≤2048`.
        let (sign, w) = match ["<=", "≤", "<"].iter().find_map(|s| w.strip_prefix(s).map(|r| (*s, r))) {
            Some((s, rest)) => (Some(s), rest),
            None => (None, w),
        };
        // `40kb`, `40 kb`, `2048 bytes`.
        let digits: String = w.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if digits.is_empty() {
            continue;
        }
        let rest = &w[digits.len()..];
        let unit =
            if rest.is_empty() { words.get(i + 1).map(|u| u.trim_end_matches(['.', ',', ';'])) } else { Some(rest) };
        let mult = match unit? {
            "b" | "byte" | "bytes" => 1.0,
            "kb" | "k" => 1_000.0,
            "kib" => 1_024.0,
            "mb" | "m" => 1_000_000.0,
            "mib" => 1_048_576.0,
            _ => continue,
        };
        let end = if rest.is_empty() { i + 1 } else { i };
        let size_words = words[i..=end.min(words.len() - 1)].join(" ");
        // The limit word: stuck to the size, or within the three words before it (the last
        // one there, and of two that end at the same place, the longer: `<=` over `<`).
        let (word, said) = match sign {
            Some(s) => (s, size_words),
            None => {
                let from = i.saturating_sub(3);
                let before = words[from..i].join(" ");
                let Some((at, word)) = LIMIT_WORDS
                    .iter()
                    .filter_map(|l| before.rfind(l).map(|at| (at, *l)))
                    .max_by_key(|(at, l)| (at + l.len(), l.len()))
                else {
                    continue;
                };
                (word, format!("{} {size_words}", &before[at..]))
            }
        };
        let n: f64 = digits.parse().ok()?;
        let bytes = (n * mult).round() as u64;
        let strict = matches!(word, "<" | "under" | "less than" | "smaller than" | "below");
        let said = said.trim().trim_end_matches(['.', ',', ';']).to_string();
        return Some((if strict { bytes.saturating_sub(1) } else { bytes }, said));
    }
    None
}

/// The file types a sentence names, as extensions: a language or format by name ("c program",
/// "the Python script", "a JSON file"), or the extension itself ("the .csv", "a png").
fn type_words(lower: &str) -> Vec<&'static str> {
    const TYPES: [(&str, &[&str]); 24] = [
        ("c", &["c", "h"]),
        ("c++", &["cpp", "cc", "cxx", "hpp"]),
        ("cpp", &["cpp", "cc", "cxx", "hpp"]),
        ("python", &["py"]),
        ("py", &["py"]),
        ("javascript", &["js", "mjs", "cjs"]),
        ("js", &["js", "mjs", "cjs"]),
        ("typescript", &["ts"]),
        ("rust", &["rs"]),
        ("go", &["go"]),
        ("java", &["java"]),
        ("ruby", &["rb"]),
        ("shell", &["sh"]),
        ("bash", &["sh"]),
        ("json", &["json"]),
        ("yaml", &["yaml", "yml"]),
        ("toml", &["toml"]),
        ("csv", &["csv"]),
        ("html", &["html", "htm"]),
        ("css", &["css"]),
        ("markdown", &["md"]),
        ("sql", &["sql"]),
        ("xml", &["xml"]),
        ("text", &["txt"]),
    ];
    let mut out = vec![];
    for w in lower.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '+')) {
        let w = w.trim_start_matches('.');
        for (name, exts) in TYPES {
            if w == name {
                out.extend_from_slice(exts);
            }
        }
    }
    out
}

/// A file's extension, lower case (`model.c` → `c`), or "".
fn extension(f: &str) -> String {
    f.rsplit('/').next().unwrap_or(f).rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(text: &str) -> Named {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("build.sh"), "").unwrap();
        Named::from_request(text, d.path())
    }

    #[test]
    fn files_are_paths_and_names_with_extensions() {
        let n = named(
            "Fix src/parser.rs so `cargo test` passes, then write the result to answer.txt. See e.g. the README.",
        );
        assert_eq!(n.files, ["src/parser.rs", "answer.txt"]);
        let n = named("Upgrade to 1.4.0 and read https://example.com/guide.html or mail me@host.org (v2.5 notes).");
        assert!(n.files.is_empty(), "{:?}", n.files);
        let n = named("Write \"out/summary.json\", then copy it to `./dist/`.");
        assert_eq!(n.files, ["out/summary.json", "./dist/"]);
    }

    #[test]
    fn commands_are_backticked_spans_that_run_something_here() {
        let n =
            named("Make `sh ./build.sh` pass, then run `./build.sh --release` and `nosuchprogram123 x`. Use `x = 5`.");
        assert_eq!(n.commands, ["sh ./build.sh", "./build.sh --release"]);
        let n = named("Run `FOO=1 sh -c true`.");
        assert_eq!(n.commands, ["FOO=1 sh -c true"]);
    }

    #[test]
    fn a_prohibition_names_nothing() {
        let n = named("Fix app.py. Don't run `sh ./build.sh` and never touch secrets.env. Do not change tests.py!");
        assert_eq!((n.files.as_slice(), n.commands.len()), (["app.py".to_string()].as_slice(), 0));
        // Ruled out or set aside, in other words than "don't": nothing named, file or command.
        for text in [
            "Avoid running `sh ./build.sh`.",
            "Build it without `sh ./build.sh`.",
            "Use `sh -c true` instead of `sh ./build.sh`.",
            "Run `sh -c true`, not `sh ./build.sh`.",
            "Avoid touching secrets.env.",
            "Everything except notes.md can change.",
        ] {
            let n = named(text);
            assert!(n.commands.is_empty() && n.files.is_empty(), "{text}: {n:?}");
        }
    }

    #[test]
    fn a_command_is_asked_for_only_when_the_request_says_to_run_or_pass_it() {
        // Mentioned, not asked for: nothing to remind the model of.
        assert!(named("See `sh ./build.sh` for how releases are made.").commands.is_empty());
        assert!(named("The script `sh ./build.sh` is slow.").commands.is_empty());
        // Asked for: run it, make it pass, check with it.
        assert_eq!(named("Verify with `sh ./build.sh`.").commands, ["sh ./build.sh"]);
        assert_eq!(named("Run the tests with `sh ./build.sh`.").commands, ["sh ./build.sh"]);
        assert_eq!(named("`sh ./build.sh` must succeed.").commands, ["sh ./build.sh"]);
        assert_eq!(named("Then execute `sh -c true` and `sh ./build.sh`.").commands, ["sh -c true", "sh ./build.sh"]);
        // Said to fail: a check is one to make pass; anything else is only described.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("run_checks.py"), "").unwrap();
        let read = |t: &str| Named::from_request(t, d.path()).commands;
        assert_eq!(read("`python3 run_checks.py` fails. Fix parser.py."), ["python3 run_checks.py"]);
        assert!(read("`git push` fails because of the proxy.").is_empty(), "not a check: not asked for");
        // What it must print, where the request wants it so; a description of a tool isn't.
        assert_eq!(
            named("Write x.sh so that `sh x.sh 1` prints `one` and `sh x.sh 2` prints `two`.").commands,
            ["sh x.sh 1", "sh x.sh 2"]
        );
        assert_eq!(named("`sh ./build.sh` must print ok.").commands, ["sh ./build.sh"]);
        assert!(named("`sh ./build.sh <dir>` prints where a file goes.").commands.is_empty());
    }

    #[test]
    fn a_request_in_another_language_names_nothing() {
        // Its prohibitions aren't in the English words above: silent rather than wrong.
        for text in [
            "Ne crée pas notes.md et n'exécute jamais `sh ./build.sh`.",
            "Lance `sh ./build.sh` puis écris le rapport dans rapport.txt.",
            "No ejecutes `sh ./build.sh` y no crees notas.md.",
            "Schreibe die Datei bericht.txt und führe `sh ./build.sh` nicht aus.",
        ] {
            assert_eq!(named(text), Named::default(), "{text}");
        }
        // English with technical words, and a request that is all paths, still read.
        assert_eq!(named("Optimize the kernel using tiling and write timings.csv.").files, ["timings.csv"]);
        assert_eq!(named("out/report.json").files, ["out/report.json"]);
    }

    #[test]
    fn a_size_limit_belongs_to_the_one_file_in_its_sentence() {
        let n = named("Compress the log into out.bin, at most 40 KB. Keep notes.md short.");
        assert_eq!(n.limits, [("out.bin".to_string(), 40_000, "at most 40 kb".to_string())]);
        // "Under" is strict, as a test's `size < 2048` is: 2047 at most.
        let n = named("Write image.png under 2048 bytes.");
        assert_eq!(n.limits[0].1, 2047);
        // Two files in the sentence: whose limit it is isn't clear, so none.
        assert!(named("Make a.txt and b.txt at most 1 KB.").limits.is_empty());
        // A size that isn't a limit.
        assert!(named("The file data.csv is 40 KB.").limits.is_empty());
    }

    #[test]
    fn a_limit_without_a_file_belongs_to_the_new_file_it_is_about() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("weights.bin"), "").unwrap();
        let read = |t: &str| Named::from_request(t, d.path()).limits;
        // `<` stuck to the size, strict; the sentence names no file, the request one new one.
        assert_eq!(
            read("Write solve.c that reads weights.bin. Your program must be <5000 bytes."),
            [("solve.c".to_string(), 4999, "<5000 bytes".to_string())]
        );
        // Two new files: the one of the type the sentence names.
        let two =
            "Call your program /work/model.c; I will run /work/a.out weights.bin. Your c program must be <5000 bytes.";
        assert_eq!(read(two), [("/work/model.c".to_string(), 4999, "<5000 bytes".to_string())]);
        assert_eq!(
            read("Write run.py and notes.md. Keep the Python script under 2 KB.")[0],
            ("run.py".to_string(), 1999, "under 2 kb".to_string())
        );
        // Neither one new file nor one of the type: whose limit it is isn't clear, so none.
        assert!(read("Write a.py and b.py. Each script must be at most 1 KB.").is_empty());
        // A file there already is read, not made: no limit for it from a sentence that names none.
        assert!(read("Use weights.bin. The output must be at most 10 bytes.").is_empty());
        // Inclusive words stay inclusive; `<=` wins over `<` at the same place.
        assert_eq!(read("Write out.txt. It must be <= 100 bytes.")[0].1, 100);
        assert_eq!(read("Write out.txt. It must be < 100 bytes.")[0].1, 99);
        assert_eq!(read("Write out.txt, at most 100 bytes.")[0].1, 100);
    }

    #[test]
    fn what_is_missing_unrun_and_too_large() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("there.txt"), "x".repeat(50)).unwrap();
        let n = Named::from_request(
            "Update there.txt to at most 10 bytes. Write gone.txt, and run `sh -c true`.",
            d.path(),
        );
        assert_eq!(Watched::at_start(&n, d.path()).still_missing(), ["gone.txt"]);
        assert_eq!(n.unrun_commands(&[]), ["sh -c true"]);
        assert!(n.unrun_commands(&["cd x &&  sh   -c true -v".to_string()]).is_empty(), "contained, spaces aside");
        assert_eq!(n.over_limit(d.path()), [("there.txt".to_string(), 50, 10, "at most 10 bytes".to_string())]);
    }

    #[test]
    fn a_file_asked_to_be_removed_is_not_missing() {
        let d = tempfile::tempdir().unwrap();
        let n =
            Named::from_request("Move config.ini to settings.toml and delete config.ini. Write notes.md.", d.path());
        assert_eq!(Watched::at_start(&n, d.path()).still_missing(), ["notes.md"]);
        assert_eq!(n.removed, ["config.ini", "settings.toml"]);
    }

    #[test]
    fn a_dotted_code_name_is_not_a_file() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("vocab.bpe"), "x").unwrap();
        // The shape of a file name, not the sense: no such file, no common file type, and nothing
        // just before it asks to write it.
        let ask = "The input is an array with real np.float64 entries. Use `math.log`, not self.data or notes.xyz.";
        let n = Named::from_request(ask, d.path());
        assert!(n.files.is_empty(), "{:?}", n.files);
        // Evidence: it exists, its type is common, or the words just before it ask to write it.
        let ask = "Read vocab.bpe and fix parser.py. Write me data.comp, then save model.v2.";
        assert_eq!(Named::from_request(ask, d.path()).files, ["vocab.bpe", "parser.py", "data.comp", "model.v2"]);
        assert_eq!(Named::from_request("You can generate data.comp any way you want.", d.path()).files, ["data.comp"]);
        // A path is a file whatever its extension.
        assert_eq!(Named::from_request("Run /app/a.out on it.", d.path()).files, ["/app/a.out"]);
        // A write word farther before the name doesn't reach it, and a description isn't a request.
        for ask in [
            "Write code that uses np.float64 for the values.",
            "Write a note that mentions model.v2.",
            "Write a function that converts the array to np.float64.",
            "List each handler, written as `module.function` the way the registry stores it.",
        ] {
            assert!(Named::from_request(ask, d.path()).files.is_empty(), "{ask}");
        }
        // Where a sentence that writes files puts something, unless it is a numeric type.
        for (ask, files) in [
            ("Write the compressed form of data.txt to data.comp.", vec!["data.txt", "data.comp"]),
            ("Write the port number to port.txt and the process ID to server.pid.", vec!["port.txt", "server.pid"]),
            ("Write a script that loads data.csv and converts the columns to np.float64.", vec!["data.csv"]),
        ] {
            assert_eq!(Named::from_request(ask, d.path()).files, files, "{ask}");
        }
    }

    #[test]
    fn removal_words_count_in_every_form_and_rm_only_alone() {
        let d = tempfile::tempdir().unwrap();
        // The letters of `rm` inside another word, or a removal word's letters across words: no removal.
        for ask in [
            "Write the compressed form of data.txt to data.json.",
            "Transform data.txt into data.json for the platform.",
            "Confirm data.txt converts, then write data.json.",
            "Plan the long-term layout of data.txt and write data.json.",
            "Draw a grid of data.txt values into data.json.",
        ] {
            let n = Named::from_request(ask, d.path());
            assert_eq!(n.files, ["data.txt", "data.json"], "{ask}");
            assert!(n.removed.is_empty(), "{ask}");
        }
        // Any form of a removal word, and `rm` as a word of its own.
        for ask in [
            "rm data.txt, then write data.json.",
            "Run rm -f data.txt first.",
            "Delete data.txt and data.json.",
            "Make sure data.txt is deleted.",
            "Deleting data.txt is part of the job.",
            "Removing data.txt is fine.",
            "The removal of data.txt is wanted.",
            "Clean up data.txt when done.",
            "We cleaned up data.txt already.",
            "Get rid of data.txt.",
        ] {
            assert!(Named::from_request(ask, d.path()).removed.contains(&"data.txt".to_string()), "{ask}");
        }
    }

    #[test]
    fn markup_is_not_a_file() {
        let d = tempfile::tempdir().unwrap();
        let ask = "<system-reminder>\nKeep working toward the goal: report.txt has the totals\n</system-reminder>";
        assert_eq!(Named::from_request(ask, d.path()).files, ["report.txt"]);
    }

    #[test]
    fn a_renamed_file_is_not_missing() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("helper.py"), "def f(): pass\n").unwrap();
        let n = Named::from_request("Rename helper.py to utils.py and update the imports.", root);
        let w = Watched::at_start(&n, root);
        assert_eq!(w.still_missing(), ["utils.py"], "the new name is asked for");
        std::fs::rename(root.join("helper.py"), root.join("utils.py")).unwrap();
        assert!(w.still_missing().is_empty(), "the old name is gone as asked, not missing");
        let report = report(&n, w.still_missing(), root, &[]);
        assert!(report.is_none(), "{report:?}");
    }

    #[test]
    fn deliverables_are_the_named_files_missing_at_the_start() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("cost_model.py"), "x").unwrap();
        std::fs::create_dir(root.join("out")).unwrap();
        let n = Named::from_request("Use cost_model.py to write out/plan_a.jsonl and out/plan_b.jsonl.", root);
        let mut w = Watched::at_start(&n, root);
        assert!(w.asks_for_new());
        assert_eq!(w.still_missing(), ["out/plan_a.jsonl", "out/plan_b.jsonl"]);
        std::fs::write(root.join("helper.py"), "scratch").unwrap();
        assert!(w.changed().is_empty(), "a helper script is not a named file");
        // Written by a script, not an edit tool: seen on disk all the same.
        std::fs::write(root.join("out/plan_a.jsonl"), "{}").unwrap();
        assert_eq!(w.changed(), ["out/plan_a.jsonl"]);
        assert!(w.changed().is_empty(), "seen once");
        assert_eq!(w.still_missing(), ["out/plan_b.jsonl"]);
        // Every named file exists: the request asks for nothing new.
        let n = Named::from_request("Fix cost_model.py.", root);
        assert!(!Watched::at_start(&n, root).asks_for_new());
    }

    /// modernize-scientific-stack: "`/app/requirements.txt` OR `/app/pyproject.toml`". Making
    /// one left the other reported missing in the result of a run that was right.
    #[test]
    fn of_two_files_named_as_alternatives_one_is_enough() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        for ask in [
            "2. `deps/requirements.txt` OR `deps/pyproject.toml` - Dependency file",
            "Write the dependencies to either deps/requirements.txt or deps/pyproject.toml.",
        ] {
            let _ = std::fs::remove_dir_all(root.join("deps"));
            std::fs::create_dir(root.join("deps")).unwrap();
            let n = Named::from_request(ask, root);
            let w = Watched::at_start(&n, root);
            assert_eq!(w.still_missing(), ["deps/requirements.txt", "deps/pyproject.toml"], "{ask}: none made yet");
            std::fs::write(root.join("deps/requirements.txt"), "numpy>=1.26\n").unwrap();
            assert!(w.still_missing().is_empty(), "{ask}: {:?}", w.still_missing());
        }
        // `and` asks for both.
        let n = Named::from_request("Write deps/requirements.txt and deps/pyproject.toml.", root);
        std::fs::remove_file(root.join("deps/requirements.txt")).unwrap();
        let w = Watched::at_start(&n, root);
        std::fs::write(root.join("deps/requirements.txt"), "x").unwrap();
        assert_eq!(w.still_missing(), ["deps/pyproject.toml"]);
    }

    #[test]
    fn words_joined_by_a_slash_are_not_paths() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("src/bin")).unwrap();
        let read = |t: &str| Named::from_request(t, d.path()).files;
        // Read as files, these were reported missing and the model was told to make them.
        for ask in [
            "Keep it fast and/or small, with no missing/duplicate rows.",
            "Compare the cost/latency of each input/output format.",
            "Pad each batch to ceil(prompt_len/64)*64 tokens, or `ceil(n/64)*64`.",
            "It works w/ Python 3, w/o a GPU, 24/7, at 30 km/h, over TCP/IP.",
            "Use $HOME/cache for scratch, and match /^v[0-9]+$/ names.",
        ] {
            assert!(read(ask).is_empty(), "{ask}: {:?}", read(ask));
        }
        // A path says so: it is there, starts at a root, is a folder, or ends with a file's name.
        assert_eq!(
            read("Build src/bin, /opt/tool, ./out, ../lib and dist/, then write reports/2026/summary.json."),
            ["src/bin", "/opt/tool", "./out", "../lib", "dist/", "reports/2026/summary.json"]
        );
    }

    #[test]
    fn a_file_named_alone_is_the_one_elsewhere_in_the_project() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        for (dir, file) in [
            ("src", "parser.py"),
            ("data/input", "requests_1.jsonl"),
            // Not the project's own: installed packages, a virtual environment, a hidden folder.
            ("node_modules/x", "index.js"),
            ("venv/lib/python3.12/site-packages/pip", "main.py"),
            (".cache", "notes.md"),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(file), "x").unwrap();
        }
        std::fs::write(root.join("venv/pyvenv.cfg"), "").unwrap();
        let ask = "Fix parser.py so it reads requests_1.jsonl, then write main.py, index.js and notes.md.";
        let mut w = Watched::at_start(&Named::from_request(ask, root), root);
        assert_eq!(w.still_missing(), ["main.py", "index.js", "notes.md"]);
        // Watched where it is: an edit there is a change to a named file.
        std::fs::write(root.join("src/parser.py"), "fixed").unwrap();
        assert_eq!(w.changed(), ["parser.py"]);
        // Every named file is there: the request asks for nothing new.
        assert!(!Watched::at_start(&Named::from_request("Fix parser.py.", root), root).asks_for_new());
        // Read, not made: a limit from a sentence that names no file isn't its.
        let ask = "Use requests_1.jsonl. The output must be at most 10 bytes.";
        assert!(Named::from_request(ask, root).limits.is_empty());
    }

    #[test]
    fn a_name_alone_beside_its_full_path_is_that_file() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let repo = root.join("repo");
        let ask = format!(
            "mkdir {repo}, then initialize a git repo at {repo}. Merge the branches so the result includes \
             {repo}/algo.py. Verify that algo.py gives the expected outputs.",
            repo = repo.display()
        );
        let n = Named::from_request(&ask, root);
        let full = format!("{}/algo.py", repo.display());
        assert!(n.files.contains(&full) && !n.files.iter().any(|f| f == "algo.py"), "{:?}", n.files);
        let w = Watched::at_start(&n, root);
        assert!(w.still_missing().contains(&full), "{:?}", w.still_missing());
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("algo.py"), "def map(g): return g\n").unwrap();
        assert!(w.still_missing().is_empty(), "{:?}", w.still_missing());
        // A limit given for the name alone is the path's.
        let n = Named::from_request(&format!("Write {full}. Keep algo.py under 100 bytes."), root);
        assert_eq!(n.limits, [(full, 99, "under 100 bytes".to_string())]);
    }

    #[test]
    fn a_name_alone_made_in_a_folder_of_its_own_is_not_missing() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let n = Named::from_request("Create a package with the function in __init__.py, and write notes.md.", root);
        let w = Watched::at_start(&n, root);
        assert_eq!(w.still_missing(), ["__init__.py", "notes.md"]);
        std::fs::create_dir(root.join("vectors")).unwrap();
        std::fs::write(root.join("vectors/__init__.py"), "").unwrap();
        assert_eq!(w.still_missing(), ["notes.md"], "made in the package's folder");
        // A path the request gives is where the file must be: one made elsewhere is still missing.
        let n = Named::from_request("Write out/plan.json.", root);
        let w = Watched::at_start(&n, root);
        std::fs::write(root.join("plan.json"), "{}").unwrap();
        assert_eq!(w.still_missing(), ["out/plan.json"]);
        // What a build or an installer made doesn't count, as at the start.
        let n = Named::from_request("Write report.txt.", root);
        let w = Watched::at_start(&n, root);
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::write(root.join("node_modules/x/report.txt"), "").unwrap();
        assert_eq!(w.still_missing(), ["report.txt"]);
    }

    /// gpt2-codegolf (2026-11-16): "I will run it /app/a.out …" was read as a file to make, and the
    /// run's result said it was missing, though it is the person's own build of the program. In
    /// password-recovery (2026-11-15) "The file was named oldnotes.txt", a deleted file, was
    /// said missing too, on a run that passed. A file named only where the person says what they
    /// will do with it, or in a sentence that only says what was, is named but not asked for.
    #[test]
    fn a_file_the_person_will_build_or_run_or_one_only_described_is_not_asked_for() {
        let missing = |text: &str| {
            let d = tempfile::tempdir().unwrap();
            Watched::at_start(&Named::from_request(text, d.path()), d.path()).still_missing()
        };
        let gpt2 = "Write me a dependency-free C file. Call your program gpt2.c, I will compile with gcc -O3 -lm. \
                    Your c program must be <5000 bytes. I will run it ./a.out gpt2-124M.ckpt vocab.bpe \"hello\" and \
                    you should continue the output.";
        let n = named(gpt2);
        assert!(n.files.contains(&"./a.out".to_string()), "still named: {n:?}");
        assert!(n.not_asked.contains(&"./a.out".to_string()), "{n:?}");
        assert!(!n.not_asked.contains(&"gpt2.c".to_string()), "named before \"I will\": asked for");
        assert_eq!(missing(gpt2), ["gpt2.c"]);
        assert_eq!(n.limits, [("gpt2.c".to_string(), 4999, "<5000 bytes".to_string())], "the one new file's limit");

        let recovery = "A system administrator has accidentally deleted an important file containing a password. \
                        The file was named oldnotes.txt and was located somewhere within this folder. Your task \
                        is to recover the PASSWORD from the deleted file. The password in oldnotes.txt was \
                        written in this format: PASSWORD=XXXXXXXXXX. Write each matching password you find, one \
                        per line, to the file: recovered_passwords.txt";
        assert_eq!(named(recovery).not_asked, ["oldnotes.txt"]);
        assert_eq!(missing(recovery), ["recovered_passwords.txt"]);

        let tracing = "Write a c program image.c that I can run and compile and will generate an image. Your \
                       output should be to a new file reconstructed.ppm in the cwd. I will test it by calling gcc \
                       -static -o image image.c -lm && ./image and expect that the file will be identical.";
        assert_eq!(missing(tracing), ["image.c", "reconstructed.ppm"], "./image is the person's build");

        // Asked for in another sentence, it is one to make.
        assert!(named("Write run.sh. I will run run.sh with bash.").not_asked.is_empty());
        assert_eq!(missing("Write run.sh. I will run run.sh with bash."), ["run.sh"]);
        // "You" or "your" in between: the person asks the model for it.
        assert!(named("I will need you to write report.md.").not_asked.is_empty());
        assert!(named("I'll run your script solve.py.").not_asked.is_empty());
        assert!(named("I\u{2019}m going to open notes.md, so write it.").not_asked.is_empty());
        // A past sentence that asks for work still asks.
        assert!(named("The old report was wrong, so write report.md again.").not_asked.is_empty());
        assert_eq!(named("We'll open output.csv in Excel.").not_asked, ["output.csv"]);
    }

    /// The reading of many requests at once, to measure a change to it across cases before making
    /// it (docs/goal.md, rule 4). `KODACT_NAMED_CORPUS` names a folder: every `instruction.txt`
    /// under it (the trials of Harbor job folders) and every eval task's `task.json` is read, in an
    /// empty project, so each file it names is one to make unless the request removes it. Prints,
    /// per request, the files to make, those it removes, and the size limits, for labelling by hand:
    ///
    /// ```text
    /// KODACT_NAMED_CORPUS=jobs cargo test -p kodact-engine named_corpus -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn named_corpus() {
        let Some(dir) = std::env::var_os("KODACT_NAMED_CORPUS") else { return };
        let mut found = vec![];
        let mut todo = vec![PathBuf::from(dir)];
        while let Some(d) = todo.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    todo.push(path);
                } else if matches!(e.file_name().to_str(), Some("instruction.txt" | "task.json")) {
                    found.push(path);
                }
            }
        }
        found.sort();
        let empty = tempfile::tempdir().unwrap();
        for path in found {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let request = if path.ends_with("task.json") {
                let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                v["instruction"].as_str().unwrap_or_default().to_string()
            } else {
                text
            };
            let n = Named::from_request(&request, empty.path());
            let made = Watched::at_start(&n, empty.path()).still_missing();
            let limits: Vec<String> = n.limits.iter().map(|(f, b, _)| format!("{f} <= {b}")).collect();
            println!("{}\n  to make: {}", path.display(), made.join(", "));
            if !n.removed.is_empty() {
                println!("  removed: {}", n.removed.join(", "));
            }
            if !n.not_asked.is_empty() {
                println!("  named, not asked: {}", n.not_asked.join(", "));
            }
            if !limits.is_empty() {
                println!("  limits: {}", limits.join(", "));
            }
        }
    }

    /// What is named but not asked of the model, of a request read in an empty project.
    fn not_asked(text: &str) -> Vec<String> {
        named(text).not_asked
    }

    /// What is asked of the model: named, and not set aside.
    fn asked(text: &str) -> Vec<String> {
        let n = named(text);
        n.files.into_iter().filter(|f| !n.not_asked.contains(f)).collect()
    }

    /// A route is likelier than a file at `/`: a wrong guess writes files there. But a root file
    /// the request asks to be written is a deliverable, and so are paths of two parts or more.
    #[test]
    fn a_root_path_of_one_part_is_a_route_unless_an_ask_verb_governs_it() {
        let n = named("Serve /health and /about.html from the app, and write /app/out.txt.");
        assert_eq!(n.files, ["/health", "/about.html", "/app/out.txt"]);
        assert_eq!(n.not_asked, ["/health", "/about.html"]);
        assert_eq!(not_asked("Send a POST to /status and save the reply to /app/reply.json."), ["/status"]);
        assert_eq!(not_asked("Mount the volume at /data/."), ["/data/"]);
        assert_eq!(not_asked("Add a /health route that replies ok."), ["/health"]);
        assert_eq!(not_asked("Create a /login page with a form."), ["/login"]);
        // Asked: a verb that makes things governs it.
        for ask in [
            "Write the answer to /answer.txt.",
            "Save the flag in /flag.txt.",
            "Create /report.md with the totals.",
            "Put the results into /results.csv, one per line.",
            "Generate /summary.json from the log.",
        ] {
            assert_eq!(not_asked(ask), Vec::<String>::new(), "{ask}");
        }
        assert!(not_asked("Create /app/out.txt and out/b.txt and c.txt.").is_empty());
        let d = tempfile::tempdir().unwrap();
        let n = Named::from_request("Serve /health. Write /app/out.txt.", d.path());
        assert_eq!(Watched::at_start(&n, d.path()).still_missing(), ["/app/out.txt"]);
    }

    #[test]
    fn a_home_path_is_the_home_folder() {
        let d = tempfile::tempdir().unwrap();
        let home = kodact_permissions::normalize(Path::new("~"), d.path());
        assert_eq!(resolve("~/notes/a.txt", d.path()), home.join("notes/a.txt"));
        assert_eq!(resolve("~", d.path()), home);
        assert_eq!(resolve("notes/a.txt", d.path()), d.path().join("notes/a.txt"));
        assert_eq!(resolve("/app/a.txt", d.path()), PathBuf::from("/app/a.txt"));
        // Read where it is: a missing one is said missing at that place, not under the project.
        let n = Named::from_request("Write ~/kodact-test-out/none.txt.", d.path());
        let w = Watched::at_start(&n, d.path());
        assert_eq!(w.looked_for("~/kodact-test-out/none.txt"), Some(home.join("kodact-test-out/none.txt")));
    }

    #[test]
    fn an_example_is_named_not_asked_unless_it_is_the_name_of_what_a_verb_asks_for() {
        for ask in [
            "It should read the startup files (e.g. ~/.profile).",
            "Use a format like this one, for example /app/sample.cpp, in the report.",
            "The report lists items such as /app/a.cpp and b.cpp.",
            "Give an id, for instance report.jsonl, to each entry.",
            "Each entry looks like {\"path\": \"/app/entry.cpp\", \"kind\": \"source\"} in the report.",
            "Each entry looks like [\"entry.cpp\", \"other.cpp\"] in the report.",
        ] {
            let n = named(ask);
            assert!(!n.files.is_empty(), "{ask}");
            assert!(n.files.iter().all(|f| n.not_asked.contains(f)), "{ask}: {n:?}");
        }
        // The suggested name of what a verb asks for is a deliverable.
        for (ask, file) in [
            ("Write a parser (e.g. parser.py) that reads the CSV.", "parser.py"),
            ("Write a script, for example run.sh, that builds it.", "run.sh"),
            ("Write a demonstration of the API in demo.py.", "demo.py"),
            ("Create a config file such as settings.toml for the service.", "settings.toml"),
            ("Write the count (e.g. \"42\") to the file /app/answer.txt.", "/app/answer.txt"),
        ] {
            assert_eq!(asked(ask), [file], "{ask}");
        }
        // After the example, the sentence asks for a file as usual.
        let n = named("Write answer.txt for example in /app/out/ and report.md.");
        assert!(!n.not_asked.contains(&"answer.txt".to_string()), "{n:?}");
        assert!(!n.not_asked.contains(&"report.md".to_string()), "{n:?}");
        // An example the request asks for elsewhere is still asked.
        let n = named("For example, the given /app/data.txt has two rows. Create /app/data.txt.");
        assert!(n.not_asked.is_empty(), "{n:?}");
    }

    #[test]
    fn a_name_inside_a_named_archive_is_a_member_unless_a_verb_asks_for_it() {
        let n = named("The password is in notes.txt inside backup.zip. Write it to /app/pw.txt.");
        assert_eq!(n.files, ["notes.txt", "backup.zip", "/app/pw.txt"]);
        assert_eq!(n.not_asked, ["notes.txt"]);
        assert_eq!(not_asked("Extract notes.txt from /data/backup.tar.gz and read it."), ["notes.txt"]);
        assert_eq!(not_asked("Create out.txt with the word found in notes.txt in the data.7z archive."), ["notes.txt"]);
        assert_eq!(
            not_asked("Read the line in \"notes.txt\" inside a backup.tar file, then write out.txt."),
            ["notes.txt"]
        );
        // A verb that makes things governs the name, in an archive or not.
        for ask in [
            "Package the app: put the README.md in the release.zip and also write CHANGELOG.md.",
            "Write notes.txt, then zip it into backup.zip.",
            "Create backup.zip. Make notes.txt in the project.",
            "Read notes.txt inside backup.zip. Write notes.txt with the result.",
            "Create out.txt with the word found in notes.txt in the data.csv file.",
        ] {
            assert!(not_asked(ask).is_empty(), "{ask}");
        }
    }

    #[test]
    fn the_person_saying_what_they_will_do_names_without_asking() {
        for ask in ["I will run /app/a.out on it.", "I'll run /app/a.out on it.", "I'm going to run /app/a.out on it."]
        {
            assert_eq!(not_asked(ask), ["/app/a.out"], "{ask}");
        }
        // What the person reads, or what the tests read or run: deliverables. "I can" in prose
        // promises nothing.
        for ask in [
            "You can run /app/a.out on it.",
            "I can't say whether /app/a.out is right, so write /app/a.out.",
            "I can run it if you write /app/a.out.",
            "Compute the total so that I can read it from /app/total.txt.",
            "Parse the log. The tests will read /app/rows.json.",
            "Implement a solver. Your solution will be tested by running /app/solve.py.",
            "The checker will run /app/check.sh on your result.",
            "I will need you to write /app/a.out.",
            "I'll run your script /app/a.out.",
            "Write /app/p/main.rs so that I will run /app/p/main.rs with rustc.",
        ] {
            assert!(not_asked(ask).is_empty(), "{ask}");
        }
    }

    /// A file said to be in a git branch is in that branch's commits, like a member of an archive:
    /// named, not a file of the working tree to make. An ask verb still asks for it.
    #[test]
    fn a_name_in_a_git_branch_is_named_unless_a_verb_asks_for_it() {
        for only in [
            "The site should serve an index.html file from the main branch.",
            "Serve docs/guide.md from the gh-pages branch.",
            "The tests will push a dev branch with an index.html file containing a greeting.",
            "Show the config.yml on the release-2 branch.",
            "Compare settings.json in the main and dev branches.",
        ] {
            assert_eq!(not_asked(only).len(), 1, "{only}: {:?}", named(only));
        }
        for asked in [
            "Add index.html to the dev branch.",
            "Write index.html, then push it to the main branch.",
            "Create an index.html file on the dev branch.",
            "The branch needs an index.html file.",
            "Write a page that lists the branches in branches.html.",
            "Commit report.md from the build step.",
        ] {
            let n = named(asked);
            assert!(n.not_asked.is_empty() && !n.files.is_empty(), "{asked}: {n:?}");
        }
    }

    /// The eval task's request is read as its check expects: everyday deliverables (a suggested
    /// name, a file the tests read, a file to save a value in, the program the solution is tested
    /// by running) are asked; a route, a home file, a name inside an archive or a git branch and an
    /// example are named only.
    #[test]
    fn the_named_not_files_task_reads_as_its_check_expects() {
        let task = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/tasks/named-not-files/task.json");
        let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(task).unwrap()).unwrap();
        let n = named(spec["instruction"].as_str().unwrap());
        let asked: Vec<&String> = n.files.iter().filter(|f| !n.not_asked.contains(f)).collect();
        for want in ["helpers.py", "report.json", "parser.py", "version.txt", "solve.py"] {
            assert!(asked.iter().any(|f| f.ends_with(want)), "{want} should be asked: {n:?}");
        }
        for only in ["/health", "/404.html", "~/.settings.ini", "run.log", "landing.html"] {
            assert!(!asked.iter().any(|f| *f == only), "{only} is only named: {n:?}");
        }
    }

    /// The lines of an indented block go on with the sentence before them: what the person lists
    /// they can run is theirs; what is said to the model, or a list item, is not.
    #[test]
    fn an_indented_block_goes_on_with_the_sentence_that_introduces_it() {
        let n =
            named("Set the service up so that I can run\n    ./start.sh input.txt\n    ./stop.sh\nand report back.");
        assert_eq!(n.files, ["./start.sh", "input.txt", "./stop.sh"], "{n:?}");
        assert_eq!(n.not_asked, n.files, "the person's own commands");
        // Prose after "I can" is no command: asked.
        assert_eq!(asked("Set it up so that I can read it\n    from page.html\n"), ["page.html"]);
        // Addressed to the model, the block is its work: asked.
        let n = named("Set it up so that I can run it, and you run these first:\n    ./prep.sh out.txt\n");
        assert!(n.not_asked.is_empty(), "{n:?}");
        let n = named("Run these:\n    python3 make.py > report.txt\n");
        assert!(n.not_asked.is_empty(), "{n:?}");
        // A line that isn't indented is a sentence of its own, as before.
        let n = named("Set the service up so that I can run it.\n./start.sh input.txt\n");
        assert!(n.not_asked.is_empty(), "{n:?}");
        assert_eq!(sentences("a one\n    b two\n\tc three\nd four").len(), 2);
    }

    /// A bullet list is sentences of its own, whatever the indent, and a "not" in one item takes
    /// nothing from the others.
    #[test]
    fn a_bullet_list_is_not_glued_to_the_line_before_it() {
        let n = named(
            "Your task is to:\n  - Move the files.\n  - For each order:\n    - Use 0 when a tax is not listed\n    \
             - Create a CSV file called '/app/out/totals.csv' with the sums.\n    1) Write notes.txt\n",
        );
        assert_eq!(n.files, ["/app/out/totals.csv", "notes.txt"], "{n:?}");
        assert!(n.not_asked.is_empty(), "{n:?}");
        // A block line with "not" in it doesn't take the introducing line's names with it.
        let n = named("Set it up so that I can run page.html\n    echo not found\n");
        assert_eq!(n.files, ["page.html"], "{n:?}");
        // After a full stop the block is no continuation.
        let n = named("I can run it.\n    echo hi > page.html\n");
        assert!(n.not_asked.is_empty(), "{n:?}");
    }

    #[test]
    fn the_arguments_of_a_quoted_invocation_are_inputs_not_files_to_make() {
        for ask in [
            "The tool should be called with \"./tool in.json out.png\".",
            "The tool is invoked with \"./tool in.json out.png\".",
            "The tool is invoked as \"./tool in.json out.png\".",
            "The tool can be run with \"./tool in.json out.png\".",
        ] {
            let n = named(ask);
            assert_eq!(n.files, ["./tool", "in.json", "out.png"], "{ask}");
            assert_eq!(n.not_asked, ["in.json", "out.png"], "{ask}: the program stays asked");
        }
        // An argument the request asks for elsewhere stays asked.
        let n = named("The tool is called with \"./tool in.json out.png\". Write in.json first.");
        assert_eq!(n.not_asked, ["out.png"], "{n:?}");
        // Not a stated invocation: "run as", an unquoted command, names far from it.
        for ask in [
            "Write server.py so that it can run as a daemon using config.ini and writes log.txt.",
            "The tool is invoked with ./tool in.json out.png.",
            "Write ./tool, then in.json and out.png.",
            "Call the tool, then write out.png and in.json.",
        ] {
            assert!(not_asked(ask).is_empty(), "{ask}");
        }
        assert_eq!(
            asked("Write server.py so that it can run as a daemon using config.ini and writes log.txt."),
            ["server.py", "config.ini", "log.txt"]
        );
    }

    /// A name given without its folder, or relative to the project, may have been made where the
    /// request says the outputs go, or written by the turn under the project or there.
    #[test]
    fn a_name_is_not_missing_under_an_output_folder_or_where_the_turn_wrote_it() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let www = root.join("www");
        std::fs::create_dir_all(www.join("site/en")).unwrap();
        let ask = format!("Put the site in {}/ and create index.html and lib/util.py there.", www.display());
        let n = Named::from_request(&ask, root);
        let w = Watched::at_start(&n, root);
        assert_eq!(w.still_missing(), ["index.html", "lib/util.py"]);
        std::fs::write(www.join("site/en/index.html"), "").unwrap();
        assert_eq!(w.still_missing(), ["lib/util.py"]);
        std::fs::create_dir_all(www.join("lib")).unwrap();
        std::fs::write(www.join("lib/util.py"), "").unwrap();
        assert!(w.still_missing().is_empty());
        // Written by the turn under the project: a name ending with it is covered, another is not;
        // elsewhere, and a root path, are not.
        let n = Named::from_request("Create report.txt and out/table.csv and /app/exact.txt.", root);
        let mut w = Watched::at_start(&n, root);
        w.note_written(vec![root.join("sub/report.txt"), root.join("other/table.csv")]);
        assert_eq!(w.still_missing(), ["out/table.csv", "/app/exact.txt"]);
        w.note_written(vec![
            root.join("sub/report.txt"),
            root.join("sub/out/table.csv"),
            PathBuf::from("/srv/exact.txt"),
        ]);
        assert_eq!(w.still_missing(), ["/app/exact.txt"], "a root path is exact");
        w.note_written(vec![PathBuf::from("/tmp/elsewhere/report.txt")]);
        assert_eq!(w.still_missing(), ["report.txt", "out/table.csv", "/app/exact.txt"], "not under the project");
    }

    /// A folder named as an input is not where the request's files go.
    #[test]
    fn a_folder_named_as_an_input_is_not_searched() {
        let (d, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, other) = (d.path(), other.path());
        std::fs::create_dir_all(other.join("templates")).unwrap();
        std::fs::write(other.join("templates/index.html"), "").unwrap();
        let ask = format!("The templates are in {}/templates/. Create index.html in the project.", other.display());
        let n = Named::from_request(&ask, root);
        assert_eq!(Watched::at_start(&n, root).still_missing(), ["index.html"]);
        // The same folder as the place the output goes is searched.
        let ask = format!("Create index.html in {}/templates/.", other.display());
        let n = Named::from_request(&ask, root);
        assert!(Watched::at_start(&n, root).still_missing().is_empty());
        // Cloning to a path puts files there.
        let ask = format!("Clone the repo to {}/templates and read the file index.html.", other.display());
        let n = Named::from_request(&ask, root);
        assert!(Watched::at_start(&n, root).still_missing().is_empty());
    }

    #[test]
    fn the_search_under_an_output_folder_is_bounded() {
        let (d, site) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, site) = (d.path(), site.path());
        let deep = (0..MAX_DEPTH + 3).fold(site.join("www"), |p, i| p.join(format!("d{i}")));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("deep.html"), "").unwrap();
        let ask = format!("Put the pages in {}/www/ and create deep.html.", site.display());
        let n = Named::from_request(&ask, root);
        let w = Watched::at_start(&n, root);
        assert_eq!(w.still_missing(), ["deep.html"], "deeper than {MAX_DEPTH} folders is not searched");
        let shallow = site.join("www/d0/d1");
        std::fs::write(shallow.join("deep.html"), "").unwrap();
        assert!(w.still_missing().is_empty());
        // Hidden folders and build folders are not the request's own files.
        std::fs::remove_file(shallow.join("deep.html")).unwrap();
        std::fs::create_dir_all(site.join("www/node_modules")).unwrap();
        std::fs::write(site.join("www/node_modules/deep.html"), "").unwrap();
        assert_eq!(w.still_missing(), ["deep.html"]);
    }

    /// A folder the turn makes after the start is searched too: the request names where files
    /// go before the folder exists.
    #[test]
    fn a_folder_made_after_the_start_is_looked_in() {
        let (d, site) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, site) = (d.path(), site.path());
        let repo = site.join("cloned");
        let ask = format!("Clone it to {} and create conf/run.cfg and notes.txt there.", repo.display());
        let n = Named::from_request(&ask, root);
        let w = Watched::at_start(&n, root);
        assert_eq!(
            w.still_missing(),
            [repo.display().to_string(), "conf/run.cfg".to_string(), "notes.txt".to_string()]
        );
        std::fs::create_dir_all(repo.join("conf")).unwrap();
        std::fs::write(repo.join("conf/run.cfg"), "").unwrap();
        assert_eq!(w.still_missing(), ["notes.txt"], "found in the folder, made since the start");
        // The folder an output path is in counts too.
        let n = Named::from_request(&format!("Write {}/out.txt and notes.md next to it.", repo.display()), root);
        let w = Watched::at_start(&n, root);
        assert_eq!(w.still_missing(), [format!("{}/out.txt", repo.display()), "notes.md".to_string()]);
        std::fs::write(repo.join("notes.md"), "").unwrap();
        assert_eq!(w.still_missing(), [format!("{}/out.txt", repo.display())]);
    }

    #[test]
    fn the_notes_say_where_a_file_was_looked_for() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let n = Named::from_request("Create index.html and /app/out/exact.txt.", root);
        let w = Watched::at_start(&n, root);
        let missing = w.still_missing();
        assert_eq!(missing, ["index.html", "/app/out/exact.txt"]);
        let at = root.join("index.html");
        assert_eq!(w.looked_for("index.html"), Some(at.clone()));
        assert_eq!(w.looked_for("/app/out/exact.txt"), None, "a full path stands alone");
        assert_eq!(
            w.describe_missing(&missing),
            [format!("index.html (looked for at {})", at.display()), "/app/out/exact.txt".to_string()]
        );
        let (text, record) = report_at(&n, missing.clone(), &w.looked_for_each(&missing), root, &[]).unwrap();
        assert!(
            text.contains(&format!("`index.html` (looked for at `{}`), `/app/out/exact.txt`.", at.display())),
            "{text}"
        );
        assert_eq!(record["missing_files"], serde_json::json!(missing), "the record keeps the names");
    }

    /// The request of the `named-not-files` eval task: what it only names is not asked, and what
    /// it asks for is, with the files made where an ask verb sends them.
    #[test]
    fn a_request_mixing_named_and_asked_files_asks_for_exactly_the_deliverables() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("site")).unwrap();
        for f in ["app.py", "docs.zip"] {
            std::fs::write(d.path().join(f), "").unwrap();
        }
        let n = Named::from_request(
            "app.py maps paths to replies in ROUTES. Add a /health route that replies ok; unknown paths, \
             /about.html among them, keep their reply. The notes are in notes.txt inside docs.zip: write the \
             first line of notes.txt to summary.txt in the site/ folder. I'll keep my own settings in \
             ~/.settings.ini. Name the log file by date, for example run.log. Write the totals to /totals.txt.",
            d.path(),
        );
        for f in ["/health", "/about.html", "notes.txt", "~/.settings.ini"] {
            assert!(n.not_asked.contains(&f.to_string()) || !n.files.contains(&f.to_string()), "{f}: {n:?}");
        }
        assert!(n.not_asked.contains(&"/about.html".to_string()), "{n:?}");
        assert!(!n.not_asked.contains(&"/totals.txt".to_string()) && n.files.contains(&"/totals.txt".to_string()));
        let w = Watched::at_start(&n, d.path());
        assert_eq!(w.still_missing(), ["summary.txt", "/totals.txt"]);
    }

    /// Replays the requests of a folder of runs (`KODACT_REPLAY_JOBS`: any folder holding trial
    /// folders with an `agent/instruction.txt`) and prints, per task, what `Named` reads from
    /// each: the files asked for, those only named, the removals and the commands. Run before and
    /// after a change to the reading and diff the two outputs:
    /// `KODACT_REPLAY_JOBS=<dir> cargo test -p kodact-engine replay_jobs -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn replay_jobs() {
        let Some(dir) = std::env::var_os("KODACT_REPLAY_JOBS") else { return };
        let mut found = vec![];
        let mut todo = vec![PathBuf::from(dir)];
        while let Some(d) = todo.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    todo.push(path);
                } else if e.file_name() == "instruction.txt" && path.parent().is_some_and(|p| p.ends_with("agent")) {
                    found.push(path);
                }
            }
        }
        // One line group per task: a task run twice has the same request.
        let task = |p: &Path| {
            let trial = p.parent().and_then(Path::parent).and_then(Path::file_name).unwrap_or_default();
            let trial = trial.to_string_lossy().into_owned();
            trial.rsplit_once("__").map_or(trial.clone(), |(t, _)| t.to_string())
        };
        found.sort_by_key(|p| (task(p), p.clone()));
        found.dedup_by_key(|p| task(p));
        let empty = tempfile::tempdir().unwrap();
        for path in found {
            let Ok(request) = std::fs::read_to_string(&path) else { continue };
            let n = Named::from_request(&request, empty.path());
            let asked: Vec<&String> = n.files.iter().filter(|f| !n.not_asked.contains(f)).collect();
            let list = |v: &[String]| v.join(", ");
            println!("{}", task(&path));
            println!("  asked: {}", asked.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
            println!("  named: {}", list(&n.not_asked));
            if !n.removed.is_empty() {
                println!("  removed: {}", list(&n.removed));
            }
            if !n.commands.is_empty() {
                println!("  commands: {}", list(&n.commands));
            }
        }
    }
}
