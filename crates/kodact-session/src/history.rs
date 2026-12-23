//! File checkpoints (contract C4): content snapshots taken before the first
//! write to a file in each user turn, restored by rewind.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::sha_hex;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Record {
    turn: String,
    path: PathBuf,
    /// Snapshot version, or `None` when the file did not exist.
    version: Option<u32>,
}

#[derive(Debug, Default)]
struct State {
    turns: Vec<String>,
    /// Turns written to the index (by a record or a marker line).
    on_disk: HashSet<String>,
    current: Option<String>,
    versions: HashMap<PathBuf, u32>,
    this_turn: HashSet<PathBuf>,
    /// Files already snapshotted in turns that run beside the current one (subtasks).
    side_seen: HashMap<String, HashSet<PathBuf>>,
    /// Every write this turn, in order (repeats included), for the verification loop.
    writes: Vec<PathBuf>,
    records: Vec<Record>,
}

/// A turn that changed no files (yet), kept for its place in the order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Marker {
    turn: String,
    marker: bool,
}

/// Copy a session's checkpoints to another session (a fork), linking the
/// snapshot files where the file system allows.
pub fn copy_history(from: &Path, to: &Path) {
    let Ok(rd) = std::fs::read_dir(from) else { return };
    if std::fs::create_dir_all(to).is_err() {
        return;
    }
    for e in rd.flatten() {
        let dest = to.join(e.file_name());
        if dest.exists() {
            continue;
        }
        if e.file_name() == "index.jsonl" || std::fs::hard_link(e.path(), &dest).is_err() {
            let _ = std::fs::copy(e.path(), &dest);
        }
    }
}

/// What a rewind would do.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RewindPlan {
    pub restore: Vec<PathBuf>,
    pub delete: Vec<PathBuf>,
}

impl RewindPlan {
    pub fn is_empty(&self) -> bool {
        self.restore.is_empty() && self.delete.is_empty()
    }
}

/// Largest file copied by [`FileHistory::snapshot_quiet`]. A command names its data files as
/// well as its code, and a checkpoint of a multi-gigabyte one would cost more than the rewind it
/// serves; the files a person rewinds are source files.
const QUIET_MAX: u64 = 64 * 1024 * 1024;

pub struct FileHistory {
    dir: PathBuf,
    state: Mutex<State>,
}

impl FileHistory {
    /// History for a session under `~/.kodact/file-history/<session-id>`.
    pub fn new(dir: PathBuf) -> Self {
        let mut st = State::default();
        if let Ok(text) = std::fs::read_to_string(dir.join("index.jsonl")) {
            for line in text.lines() {
                // A marker line keeps the order of a turn that changed no files.
                if let Ok(m) = serde_json::from_str::<Marker>(line) {
                    if !st.turns.contains(&m.turn) {
                        st.turns.push(m.turn.clone());
                    }
                    st.on_disk.insert(m.turn);
                    continue;
                }
                let Ok(r) = serde_json::from_str::<Record>(line) else { continue };
                if !st.turns.contains(&r.turn) {
                    st.turns.push(r.turn.clone());
                }
                st.on_disk.insert(r.turn.clone());
                if let Some(v) = r.version {
                    let e = st.versions.entry(r.path.clone()).or_insert(0);
                    *e = (*e).max(v);
                }
                st.records.push(r);
            }
        }
        FileHistory { dir, state: Mutex::new(st) }
    }

    pub fn for_session(session_id: &str) -> Self {
        Self::new(crate::kodact_home().join("file-history").join(session_id))
    }

    /// Start a user turn; `turn` is the user message's transcript uuid.
    pub fn begin_turn(&self, turn: &str) {
        let mut st = self.state.lock().unwrap();
        if !st.turns.iter().any(|t| t == turn) {
            st.turns.push(turn.to_string());
        }
        st.current = Some(turn.to_string());
        st.this_turn.clear();
        st.writes.clear();
    }

    /// Add a turn that runs beside the user's turns (a background subtask), in
    /// order, without making it the current one. Its writes go through
    /// [`FileHistory::snapshot_in`].
    pub fn add_turn(&self, turn: &str) {
        let mut st = self.state.lock().unwrap();
        if !st.turns.iter().any(|t| t == turn) {
            st.turns.push(turn.to_string());
        }
    }

    /// Number of file writes so far this turn.
    pub fn writes_len(&self) -> usize {
        self.state.lock().unwrap().writes.len()
    }

    /// How many writes this turn had right after the last write of `path` (0 if it wasn't
    /// written): a read of the file at a later count saw its last version.
    pub fn last_write_len(&self, path: &Path) -> usize {
        let st = self.state.lock().unwrap();
        st.writes.iter().rposition(|p| p == path).map_or(0, |i| i + 1)
    }

    /// Files written this turn after the first `mark` writes, first write first, without repeats.
    pub fn writes_since(&self, mark: usize) -> Vec<PathBuf> {
        let st = self.state.lock().unwrap();
        let mut out: Vec<PathBuf> = vec![];
        for p in st.writes.iter().skip(mark) {
            if !out.contains(p) {
                out.push(p.clone());
            }
        }
        out
    }

    fn snapshot_path(&self, path: &Path, version: u32) -> PathBuf {
        self.dir.join(format!("{}@v{version}", &sha_hex(&path.to_string_lossy())[..16]))
    }

    /// Snapshot `path` if this turn has not yet.
    pub fn snapshot(&self, path: &Path) {
        let mut st = self.state.lock().unwrap();
        let Some(turn) = st.current.clone() else { return };
        st.writes.push(path.to_path_buf());
        if !st.this_turn.insert(path.to_path_buf()) {
            return;
        }
        self.record(&mut st, turn, path);
    }

    /// Snapshot `path` without counting it as a write of this turn: the files a shell command
    /// names, taken before it runs, so `/rewind` can put back what `sed -i`, `rm` or a redirect
    /// did. A command's words name files it only reads too, so these snapshots never count as
    /// changes: [`FileHistory::rewind`] drops the ones the file still matches.
    pub fn snapshot_quiet(&self, path: &Path) {
        if std::fs::metadata(path).is_ok_and(|m| m.len() > QUIET_MAX) {
            return;
        }
        let mut st = self.state.lock().unwrap();
        let Some(turn) = st.current.clone() else { return };
        if !st.this_turn.insert(path.to_path_buf()) {
            return;
        }
        self.record(&mut st, turn, path);
    }

    /// Snapshot `path` for `turn` (one from [`FileHistory::add_turn`]) if that
    /// turn has not yet. The current user turn's state is left alone.
    pub fn snapshot_in(&self, turn: &str, path: &Path) {
        let mut st = self.state.lock().unwrap();
        if !st.side_seen.entry(turn.to_string()).or_default().insert(path.to_path_buf()) {
            return;
        }
        self.record(&mut st, turn.to_string(), path);
    }

    fn record(&self, st: &mut State, turn: String, path: &Path) {
        let _ = std::fs::create_dir_all(&self.dir);
        let version = if path.exists() {
            let v = st.versions.get(path).copied().unwrap_or(0) + 1;
            if let Err(e) = std::fs::copy(path, self.snapshot_path(path, v)) {
                tracing::warn!(error = %e, path = %path.display(), "checkpoint failed");
                return;
            }
            st.versions.insert(path.to_path_buf(), v);
            Some(v)
        } else {
            None
        };
        let rec = Record { turn: turn.clone(), path: path.to_path_buf(), version };
        // Earlier turns that changed nothing go first, so a restart knows the order.
        let mut lines: Vec<String> = vec![];
        let pending: Vec<String> =
            st.turns.iter().filter(|t| !st.on_disk.contains(*t) && **t != turn).cloned().collect();
        for t in pending {
            lines.extend(serde_json::to_string(&Marker { turn: t.clone(), marker: true }).ok());
            st.on_disk.insert(t);
        }
        lines.extend(serde_json::to_string(&rec).ok());
        st.on_disk.insert(turn);
        {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("index.jsonl"))
            {
                for line in &lines {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
        st.records.push(rec);
    }

    /// Is the file still byte for byte its snapshot? Then it was named by a command that only
    /// read it (or changed and changed back), and there is nothing to restore.
    fn unchanged(&self, r: &Record, version: u32) -> bool {
        let snap = self.snapshot_path(&r.path, version);
        let (Ok(a), Ok(b)) = (std::fs::metadata(&r.path), std::fs::metadata(&snap)) else { return false };
        a.len() == b.len() && std::fs::read(&r.path).ok() == std::fs::read(&snap).ok()
    }

    /// Plan (and unless `dry_run`, apply) restoring files to how they were
    /// before user turn `turn`.
    pub fn rewind(&self, turn: &str, dry_run: bool) -> Result<RewindPlan, String> {
        let st = self.state.lock().unwrap();
        let Some(pos) = st.turns.iter().position(|t| t == turn) else {
            return Ok(RewindPlan::default());
        };
        let later: HashSet<&String> = st.turns[pos..].iter().collect();
        let mut first: Vec<&Record> = vec![];
        for r in st.records.iter().filter(|r| later.contains(&r.turn)) {
            if !first.iter().any(|f| f.path == r.path) {
                first.push(r);
            }
        }
        let mut plan = RewindPlan::default();
        for r in &first {
            match r.version {
                Some(v) if self.unchanged(r, v) => {}
                Some(_) => plan.restore.push(r.path.clone()),
                None => {
                    if r.path.exists() {
                        plan.delete.push(r.path.clone())
                    }
                }
            }
        }
        if dry_run {
            return Ok(plan);
        }
        for r in first {
            match r.version {
                Some(v) if self.unchanged(r, v) => {}
                Some(v) => {
                    if let Some(parent) = r.path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    std::fs::copy(self.snapshot_path(&r.path, v), &r.path)
                        .map_err(|e| format!("restore {}: {e}", r.path.display()))?;
                }
                None => {
                    if r.path.exists() {
                        std::fs::remove_file(&r.path).map_err(|e| format!("delete {}: {e}", r.path.display()))?;
                    }
                }
            }
        }
        Ok(plan)
    }

    /// The files each user turn changed, oldest turn first (`/diff`).
    pub fn turns(&self) -> Vec<(String, Vec<PathBuf>)> {
        let st = self.state.lock().unwrap();
        st.turns
            .iter()
            .map(|t| {
                let mut files: Vec<PathBuf> = vec![];
                for r in st.records.iter().filter(|r| &r.turn == t) {
                    if !files.contains(&r.path) {
                        files.push(r.path.clone());
                    }
                }
                (t.clone(), files)
            })
            .filter(|(_, f)| !f.is_empty())
            .collect()
    }

    /// Each changed file's content before the session first changed it
    /// (`None`: the file didn't exist), in the order they were first changed.
    pub fn originals(&self) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        let st = self.state.lock().unwrap();
        let mut out: Vec<(PathBuf, Option<Vec<u8>>)> = vec![];
        for r in &st.records {
            if out.iter().any(|(p, _)| p == &r.path) {
                continue;
            }
            let before = r.version.and_then(|v| std::fs::read(self.snapshot_path(&r.path, v)).ok());
            out.push((r.path.clone(), before));
        }
        out
    }

    /// Whether `turn` started a user turn here.
    pub fn knows(&self, turn: &str) -> bool {
        self.state.lock().unwrap().turns.iter().any(|t| t == turn)
    }

    /// Files checkpointed at or after `turn` (for the rewind confirmation).
    pub fn changed_since(&self, turn: &str) -> Vec<PathBuf> {
        self.rewind(turn, true).map(|p| p.restore.into_iter().chain(p.delete).collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_turns_and_originals() {
        let d = tempfile::tempdir().unwrap();
        let h = FileHistory::new(d.path().join("hist"));
        let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
        std::fs::write(&a, "v0").unwrap();
        h.begin_turn("t1");
        h.snapshot(&a);
        std::fs::write(&a, "v1").unwrap();
        h.begin_turn("t2");
        h.snapshot(&a);
        h.snapshot(&b);
        std::fs::write(&b, "new").unwrap();
        h.begin_turn("t3");
        assert_eq!(
            h.turns(),
            vec![("t1".to_string(), vec![a.clone()]), ("t2".to_string(), vec![a.clone(), b.clone()])]
        );
        assert_eq!(h.originals(), vec![(a, Some(b"v0".to_vec())), (b, None)]);
    }

    #[test]
    fn rewind_restores_and_deletes() {
        let d = tempfile::tempdir().unwrap();
        let h = FileHistory::new(d.path().join("hist"));
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        std::fs::write(&a, "v0").unwrap();

        h.begin_turn("t1");
        h.snapshot(&a);
        std::fs::write(&a, "v1").unwrap();
        h.snapshot(&a); // second write in the same turn: no new snapshot
        std::fs::write(&a, "v1b").unwrap();

        h.begin_turn("t2");
        h.snapshot(&a);
        std::fs::write(&a, "v2").unwrap();
        h.snapshot(&b);
        std::fs::write(&b, "new").unwrap();

        let plan = h.rewind("t2", true).unwrap();
        assert_eq!(plan.restore, vec![a.clone()]);
        assert_eq!(plan.delete, vec![b.clone()]);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "v2", "dry run changes nothing");

        h.rewind("t2", false).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "v1b");
        assert!(!b.exists());

        // Survives a restart.
        let h2 = FileHistory::new(d.path().join("hist"));
        h2.rewind("t1", false).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "v0");
    }

    #[test]
    fn turn_order_survives_a_restart_and_a_fork() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("hist");
        let a = d.path().join("a.txt");
        std::fs::write(&a, "v0").unwrap();
        let h = FileHistory::new(dir.clone());
        h.begin_turn("t1"); // a question: no files change
        h.begin_turn("t2");
        h.snapshot(&a);
        std::fs::write(&a, "v1").unwrap();
        drop(h);
        // After a restart, rewinding to the first prompt still undoes the second one's edit.
        let h = FileHistory::new(dir.clone());
        assert!(h.knows("t1") && h.knows("t2"));
        assert_eq!(h.changed_since("t1"), vec![a.clone()]);

        // A fork gets the checkpoints of the prompts it copied.
        let forked = d.path().join("fork");
        copy_history(&dir, &forked);
        let f = FileHistory::new(forked);
        f.rewind("t1", false).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "v0");
    }

    #[test]
    fn side_turns_keep_their_own_snapshots() {
        let d = tempfile::tempdir().unwrap();
        let h = FileHistory::new(d.path().join("h"));
        let f = d.path().join("f.txt");
        std::fs::write(&f, "v0").unwrap();
        h.begin_turn("u1");
        h.add_turn("side");
        h.begin_turn("u2");
        // The side turn writes during u2: u2's own writes and its first snapshot are untouched.
        h.snapshot_in("side", &f);
        std::fs::write(&f, "side").unwrap();
        assert_eq!(h.writes_len(), 0);
        h.snapshot(&f);
        std::fs::write(&f, "u2").unwrap();
        assert_eq!(h.writes_len(), 1);
        // Rewinding u2 goes back to before u2 wrote (the side turn's version).
        h.rewind("u2", false).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "side");
        h.rewind("side", false).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "v0");
        assert_eq!(h.turns().iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["side", "u2"]);
    }
}
