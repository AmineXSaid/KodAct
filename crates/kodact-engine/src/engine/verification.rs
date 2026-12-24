//! The engine's checks on the work: verification runs, finish checks, the notes they add.

use super::*;

impl Engine {
    pub(super) fn verifying(&self) -> bool {
        self.cfg.verify.is_some() && !self.cfg.is_subagent
    }

    /// The conversation was rewritten (compaction, rewind, `/clear`): the model no longer sees
    /// earlier tool results. Forget them where KodAct tracks them, so re-reading a file is neither
    /// refused as unread-before-write nor called a loop by the guard.
    pub(super) fn forget_seen_results(&mut self) {
        self.shared.tool_ctx.files.forget_all_views();
        self.guard = Default::default();
    }

    /// The verification loop's view of the files: the worktree's files in a git repository,
    /// plus the files written this turn (so a shell rewrite of one is seen outside git too).
    /// How much a file read may bring in (field test M6): the room the context window has left
    /// after the conversation and a reply (at most a quarter of the window), shared among this batch's reads, never under 8 KB
    /// (a read too small to use is a wasted call; compaction makes room after it).
    pub(super) fn set_read_room(&self, model: &str, calls: &[(String, String, Value)]) {
        let reads = calls.iter().filter(|(_, name, _)| name == "Read").count().max(1);
        let window = self.compact_window(model);
        let reply = u64::from(self.output_cap.unwrap_or_else(|| self.base_output_cap(model))).min(window / 4);
        let room = window.saturating_sub(self.projected_context_tokens()).saturating_sub(reply);
        let bytes = usize::try_from(room).unwrap_or(usize::MAX).saturating_mul(kodact_compact::BYTES_PER_TOKEN) / reads;
        self.shared.tool_ctx.read_room.store(bytes.max(8 << 10), std::sync::atomic::Ordering::Relaxed);
    }

    /// The worktree as it is now becomes what shell changes are measured from: at the turn's
    /// start and after each check.
    pub(super) async fn refresh_verify_baseline(&mut self) {
        self.verify.fingerprint = self.worktree_fingerprint().await;
        let dir = self.shared.tool_ctx.project_dir.clone();
        self.verify.files = tokio::task::spawn_blocking(move || kodact_git::worktree_files(&dir)).await.ok().flatten();
    }

    pub(super) async fn worktree_fingerprint(&self) -> Option<u64> {
        let dir = self.shared.tool_ctx.project_dir.clone();
        let written = self.shared.history.writes_since(0);
        tokio::task::spawn_blocking(move || kodact_git::worktree_fingerprint(&dir, &written)).await.ok().flatten()
    }

    /// Note checks and possible shell writes among the calls just run.
    /// The project's check commands for this turn: the configured or detected ones, and with
    /// `nudges.namedChecks`, the checks the person's request names (first: they asked for them).
    pub(super) fn check_commands(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        if self.cfg.reminders && self.cfg.nudges.named_checks {
            let root = &self.shared.tool_ctx.project_dir;
            out.extend(self.named.commands.iter().filter(|c| crate::verify::named_check(c, root)).cloned());
        }
        for c in self.cfg.verify.iter().flat_map(|v| v.commands.iter()) {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
        out
    }

    pub(super) async fn track_verification(
        &mut self,
        calls: &[(String, String, Value)],
        results: &[crate::exec::CallResult],
    ) {
        let Some(mut vc) = self.cfg.verify.clone() else { return };
        vc.commands = self.check_commands();
        let mut refresh = false;
        for ((_, name, input), r) in calls.iter().zip(results) {
            // A file read back: plain data read after its last change has been checked.
            if r.denial.is_none() && !r.output.is_error {
                if name == "Read" {
                    if let Some(p) = input.get("file_path").and_then(Value::as_str) {
                        self.verify.read_back.push((p.to_string(), r.writes_after));
                    }
                } else if name == "Bash" {
                    let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
                    for f in crate::verify::files_viewed(command) {
                        self.verify.read_back.push((f, r.writes_after));
                    }
                }
            }
            if name != "Bash"
                || r.denial.is_some()
                || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            let changed = self.shared.history.writes_since(0);
            // A command whose own program isn't installed (exit 127) ran nothing: it checked
            // nothing and changed nothing, so it neither fails the last check nor unchecks it.
            let shell = r.output.structured.as_ref();
            let exit = shell.and_then(|s| s.get("exitCode")).and_then(Value::as_i64);
            let stderr = shell.and_then(|s| s.get("stderr")).and_then(Value::as_str).unwrap_or_default();
            if crate::verify::program_not_found(command, exit, stderr) {
                continue;
            }
            // Every compile is remembered, passing or not (`gcc -o app app.c && ./test.sh` fails
            // for its test as often as for the build): a later run of its program is a check
            // while the program is newer than its sources.
            if let Some(b) = crate::verify::built_program(command, &self.shared.tool_ctx.project_dir) {
                self.verify.programs.retain(|p| p.program != b.program);
                self.verify.programs.push(b);
            }
            let check = self.is_check_run(command, &vc.commands, &changed);
            // A command that outlived its timeout runs on in the background: a check counts when
            // it exits (`background_exits`).
            if let Some(id) =
                r.output.structured.as_ref().and_then(|s| s.get("backgroundTaskId")).and_then(Value::as_str)
            {
                if check {
                    self.verify.pending.push((id.to_string(), command.to_string(), r.writes_after));
                } else if !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true) {
                    self.verify.shell_may_have_changed = true;
                }
                continue;
            }
            // Running the program a passing build made: it has been seen to work, or not.
            if self.verify.built.as_ref().is_some_and(|(_, a)| crate::verify::runs_artifact(command, a)) {
                self.verify.built = None;
            }
            if check {
                // A 0 from `pytest | tail` or `make test; echo done` is the last command's, not
                // the check's: it ran, and nothing is claimed (or saved as passing) from it.
                let hidden = !r.output.is_error && self.hides_result(command, &vc.commands, &changed);
                // Unless something else tells what the check did: its place in the pipeline, the
                // code the command prints, the runner's own summary.
                let status: Vec<i64> = shell
                    .and_then(|s| s.get("pipeStatus"))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                let seen = hidden
                    .then(|| self.hidden_outcome(command, &vc.commands, &changed, &status, &r.output.text_content()))
                    .flatten();
                let failed = r.output.is_error || seen == Some(false);
                let hidden = hidden && seen.is_none();
                if !failed && !hidden {
                    self.save_passing(command).await;
                }
                self.verify.write_mark = r.writes_after;
                self.verify.shell_may_have_changed = false;
                self.verify.last_check = Some((command.to_string(), failed));
                self.verify.last_hidden = hidden;
                // A passing build is remembered until its program runs; any other passing check
                // (tests, a run of the program) stands on its own.
                if !failed {
                    // `gcc -o app app.c && ./app` builds and runs it in one go.
                    self.verify.built = crate::verify::built_artifact(command)
                        .filter(|a| !crate::verify::runs_artifact(command, a))
                        .map(|a| (command.to_string(), a));
                }
                refresh = true;
            } else if !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true)
                && !crate::verify::leaves_files_alone(command)
            {
                self.verify.shell_may_have_changed = true;
            }
        }
        if refresh {
            self.refresh_verify_baseline().await;
        }
    }

    /// Is this Bash command a check: one by [`crate::verify::is_check`], or a run of a program
    /// this turn compiled that is newer than its sources and than every file the turn changed
    /// (`./cli_tool weights.json image.png`, a script naming its path)? An older one is a stale
    /// build: running it shows nothing about the change.
    pub(super) fn is_check_run(&self, command: &str, configured: &[String], changed: &[std::path::PathBuf]) -> bool {
        crate::verify::is_check(command, configured, changed) || self.runs_counted(command, changed)
    }

    /// Does `text` run what counts as a check where it stands, beyond what [`crate::verify::is_check`]
    /// reads from the words: a program this turn compiled that is current ([`Self::runs_built`]),
    /// or a shell script with a line that checks a changed file ([`crate::verify::runs_script_naming`])?
    pub(super) fn runs_counted(&self, text: &str, changed: &[std::path::PathBuf]) -> bool {
        self.runs_built(text, changed)
            || crate::verify::runs_script_naming(text, &self.shared.tool_ctx.project_dir, changed)
    }

    /// Does `text` (a command, or a part of one) run a program this turn compiled that is still
    /// newer than its sources and the turn's changes?
    pub(super) fn runs_built(&self, text: &str, changed: &[std::path::PathBuf]) -> bool {
        let project = &self.shared.tool_ctx.project_dir;
        self.verify.programs.iter().any(|b| b.is_current(changed) && b.run_by(text, project))
    }

    /// Does this check command hide the check's exit code ([`crate::verify::hides_result`]),
    /// a run of a program the turn built counting as a check where it stands in the command?
    pub(super) fn hides_result(&self, command: &str, configured: &[String], changed: &[std::path::PathBuf]) -> bool {
        crate::verify::hides_result_with(command, configured, changed, &|text: &str| self.runs_counted(text, changed))
    }

    /// What a check whose exit code is hidden did, when something else shows it
    /// ([`crate::verify::hidden_outcome`]).
    pub(super) fn hidden_outcome(
        &self,
        command: &str,
        configured: &[String],
        changed: &[std::path::PathBuf],
        pipe_status: &[i64],
        output: &str,
    ) -> Option<bool> {
        let built = |text: &str| self.runs_counted(text, changed);
        crate::verify::hidden_outcome(command, configured, changed, &built, pipe_status, output)
    }

    /// Where the turn's changes stand now (`None` when the verification loop is off): what the
    /// reminder is decided on, and what the result reports.
    pub(super) async fn verification_state(&self) -> Option<crate::verify::Verified> {
        use crate::verify::Verified;
        if !self.verifying() {
            return None;
        }
        let writes = self.shared.history.writes_len();
        let root = &self.shared.tool_ctx.project_dir;
        let history = &self.shared.history;
        let read_since_change = |p: &std::path::Path| {
            crate::verify::is_data_file(p) && {
                let last = history.last_write_len(p);
                self.verify.read_back.iter().any(|(arg, at)| *at >= last && crate::verify::names_file(p, arg))
            }
        };
        let files: Vec<String> = history
            .writes_since(self.verify.write_mark)
            .iter()
            .filter(|p| !read_since_change(p))
            .map(|p| p.strip_prefix(root).unwrap_or(p).display().to_string())
            .collect();
        let mut shell = files.is_empty()
            && self.verify.shell_may_have_changed
            && self.verify.fingerprint.is_some()
            && self.worktree_fingerprint().await != self.verify.fingerprint;
        let mut files = files;
        // Shell changes count when they touched code: removing a build folder or rewriting a
        // log asks for no check (field test M4). Where the files can't be listed (no git), any
        // change counts, as before.
        if shell {
            if let Some(before) = self.verify.files.clone() {
                let dir = root.clone();
                let now = tokio::task::spawn_blocking(move || kodact_git::worktree_files(&dir)).await.ok().flatten();
                if let Some(now) = now {
                    files = kodact_git::changed_between(&before, &now)
                        .into_iter()
                        .filter(|f| crate::verify::is_source_change(f))
                        .collect();
                    shell = !files.is_empty();
                }
            }
        }
        Some(if !files.is_empty() || shell {
            Verified::Unchecked { files, shell }
        } else {
            match &self.verify.last_check {
                Some((command, true)) => Verified::Failed { command: command.clone() },
                Some((command, false)) if self.verify.last_hidden => Verified::Ran { command: command.clone() },
                Some((command, false)) => Verified::Passed { command: command.clone() },
                None if writes > 0 => Verified::ReadBack,
                None => Verified::NoChanges,
            }
        })
    }

    /// Did this step make progress (what `nudges.adaptiveEffort` follows)? A file the request
    /// names changed on disk (by any tool, a script's output included), or a check passed. When
    /// the request asks for no new file, any file written counts too, and when it names no file
    /// at all, so does a shell command that changed something. Helper scripts and scratch files
    /// written while the files the request asks for don't exist yet are not progress. A failed
    /// or refused call made nothing.
    pub(super) fn made_progress(
        &self,
        calls: &[(String, String, Value)],
        results: &[crate::exec::CallResult],
        writes_before: usize,
        changed_named: &[String],
    ) -> bool {
        let configured = self.check_commands();
        let changed = self.shared.history.writes_since(0);
        // A check that passed, or (no file named) a command that changed something.
        let ran = calls.iter().zip(results).any(|((_, name, input), r)| {
            if name != "Bash" || r.denial.is_some() || r.output.is_error {
                return false;
            }
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            self.is_check_run(command, &configured, &changed)
                || (!self.named.names_files()
                    && !self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true))
        });
        // Or a write: to a file the request names (by any tool), or, when it asks for no new
        // file, to any file an edit tool wrote.
        ran || !changed_named.is_empty()
            || (!self.watched.asks_for_new() && !self.shared.history.writes_since(writes_before).is_empty())
    }

    /// Shell output held against the limits the request states (`nudges.limitVerdicts`), and a
    /// result meeting all of them noted while the files the request asks for are unchanged
    /// (`nudges.staleDeliverables`).
    pub(super) fn judge_limits(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        step: u32,
        named_changed: bool,
    ) {
        let (verdicts_on, stale_on) = (self.cfg.nudges.limit_verdicts, self.cfg.nudges.stale_deliverables);
        if !self.cfg.reminders || self.cfg.is_subagent || !(verdicts_on || stale_on) || self.limits.is_empty() {
            return;
        }
        let limits = std::mem::take(&mut self.limits);
        for ((_, name, input), r) in calls.iter().zip(results.iter_mut()) {
            if name != "Bash" || r.denial.is_some() {
                continue;
            }
            let command = input.get("command").and_then(Value::as_str).unwrap_or_default();
            let measured = crate::limits::measurements(&r.output.text_content());
            let judged: Vec<(crate::limits::Verdict, &crate::limits::Measured)> =
                measured.iter().filter_map(|m| limits.judge(m, command).map(|v| (v, m))).collect();
            if judged.is_empty() {
                continue;
            }
            // A command that names a file the request asks for measured that file: nothing unsaved.
            if stale_on
                && self.named.names_files()
                && !named_changed
                && self.unsaved.is_none()
                && !self.watched.named_in(command)
            {
                if let Some((v, _)) = judged.iter().find(|(v, _)| v.all_met()) {
                    self.unsaved = Some((step, command.to_string(), v.line.clone(), v.scope.clone()));
                }
            }
            if !verdicts_on {
                continue;
            }
            let scoped: Vec<(Option<String>, &crate::limits::Measured)> =
                judged.iter().map(|(v, m)| (v.scope.clone(), *m)).collect();
            let globals = limits.global_counts(&scoped);
            let verdicts: Vec<crate::limits::Verdict> = judged.iter().map(|(v, _)| v.clone()).collect();
            self.system_event(
                "nudge",
                json!({
                    "kind": crate::nudges::Nudge::LimitVerdict.as_str(),
                    "lines": verdicts.len(),
                    "met": verdicts.iter().filter(|v| v.all_met()).count(),
                    "across": globals.iter().map(|(g, _)| g.name.clone()).collect::<Vec<_>>(),
                }),
            );
            let text = crate::limits::text(&verdicts, &globals);
            match &mut r.output.content {
                kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                kodact_types::ToolResultContent::Blocks(blocks) => blocks.push(ContentBlock::text(text.trim_start())),
            }
        }
        self.limits = limits;
    }

    /// A file the request states a size limit for went over it in this step (`nudges.constraints`):
    /// said with the result of the call that wrote it, while the model can still act on it, not
    /// only before the turn ends (a run cut by its time limit never gets there). Three times a
    /// turn per file at most.
    pub(super) fn size_limits_told(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        changed: &[String],
    ) {
        /// Notes per file a turn: one for each of the first few writes that leave it too large.
        const MAX_PER_FILE: u32 = 3;
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.constraints || changed.is_empty() {
            return;
        }
        let project = self.shared.tool_ctx.project_dir.clone();
        for (file, size, max, said) in self.named.over_limit(&project) {
            if !changed.contains(&file) || self.size_told.get(&file).copied().unwrap_or(0) >= MAX_PER_FILE {
                continue;
            }
            *self.size_told.entry(file.clone()).or_default() += 1;
            self.system_event(
                "nudge",
                json!({"kind": crate::nudges::Nudge::SizeLimit.as_str(), "file": file, "size": size, "limit": max}),
            );
            // The call that wrote it: a file tool on that path, else a shell command naming it,
            // else the step's last call (a script it ran wrote the file).
            let path = if std::path::Path::new(&file).is_absolute() {
                std::path::PathBuf::from(&file)
            } else {
                project.join(&file)
            };
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| file.clone());
            let wrote = calls.iter().position(|(_, tool, input)| {
                matches!(tool.as_str(), "Write" | "Edit" | "MultiEdit" | "NotebookEdit")
                    && ["file_path", "notebook_path"].iter().filter_map(|k| input.get(*k).and_then(Value::as_str)).any(
                        |p| {
                            let p = std::path::Path::new(p);
                            (if p.is_absolute() { p.to_path_buf() } else { project.join(p) }) == path
                        },
                    )
            });
            let named_by = || {
                calls.iter().rposition(|(_, tool, input)| {
                    tool == "Bash" && input.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(&name))
                })
            };
            let Some(at) = wrote.or_else(named_by).or(calls.len().checked_sub(1)) else { continue };
            let text = format!(
                "\n\n<system-reminder>\n`{file}` is now {size} bytes; the request says {said} ({max} bytes at most): \
                 {} bytes over.\n</system-reminder>",
                size - max
            );
            match &mut results[at].output.content {
                kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                kodact_types::ToolResultContent::Blocks(blocks) => blocks.push(ContentBlock::text(text.trim_start())),
            }
        }
    }

    /// A result met every limit for its row some steps ago and the files the request asks for
    /// haven't changed since (`nudges.staleDeliverables`): twice a turn at most, and once more
    /// when the model would finish.
    pub(super) fn stale_note(&mut self, step: u32, at_end: bool) -> Option<String> {
        /// Steps after such a result before it is called unsaved: time to write it.
        const STALE_AFTER: u32 = 3;
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.stale_deliverables {
            return None;
        }
        let (at, command, line, scope) = self.unsaved.clone()?;
        let due = if at_end { !self.stale_end_told } else { self.stale_told < 2 && step >= at + STALE_AFTER };
        if !due {
            return None;
        }
        if at_end {
            self.stale_end_told = true;
        } else {
            self.stale_told += 1;
            // Said again only after as many more steps.
            self.unsaved = Some((step, command.clone(), line.clone(), scope.clone()));
        }
        let files = self.watched.names_for(scope.as_deref());
        self.system_event(
            "nudge",
            json!({
                "kind": crate::nudges::Nudge::StaleDeliverable.as_str(),
                "steps": step.saturating_sub(at),
                "files": files,
                "at_end": at_end,
            }),
        );
        let row = scope.map(|s| format!(" for {s}")).unwrap_or_default();
        let files = files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
        Some(format!(
            "<system-reminder>\n`{command}` printed a result that meets every limit the request states{row}:\n    {line}\n\
             {files} have not changed since. If it is the best result so far, write it to the file now, so the \
             file holds it whatever happens next. Ignore this if the file already holds it.\n</system-reminder>"
        ))
    }

    /// Before a shell command that may write runs: a checkpoint of each file it names, so
    /// `/rewind` can undo what the command did to it. The file-history tool path (Edit, Write,
    /// NotebookEdit) used to be the only one, and a turn whose work went through `sed -i`,
    /// `rm`, a heredoc or a codemod rewound to "No files to restore" with every change still in
    /// place. Reads cost nothing: a snapshot the file still matches is not a change
    /// (`FileHistory::rewind`). Unlike the shell-edit nudge this does not wait to be turned on:
    /// a rewind that quietly keeps changes is worse than the copies.
    pub(super) fn shell_checkpoint(&self, name: &str, input: &Value) {
        if name != "Bash" || input.get("run_in_background").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true) {
            return;
        }
        let Some(command) = input.get("command").and_then(Value::as_str) else { return };
        if crate::verify::leaves_files_alone(command) {
            return;
        }
        let before = crate::shell_edit::Before::note(command, &self.shared.tool_ctx.project_dir);
        for path in before.paths() {
            self.shared.history.snapshot_quiet(path);
        }
    }

    /// Before a shell command that may write runs: the files it names. A file that stops parsing
    /// is reported whichever tool changed it — Write and Edit always said so, and the same change
    /// through `sed -i` or a heredoc said nothing at all. The advice that follows it (that Edit
    /// suits careful changes) is the `nudges.shellEdit` part.
    pub(super) fn shell_edit_before(&self, name: &str, input: &Value) -> Option<crate::shell_edit::Before> {
        if name != "Bash" || !self.cfg.reminders || self.cfg.is_subagent {
            return None;
        }
        if self.shared.tools.get("Bash").map(|t| t.is_read_only(input)).unwrap_or(true)
            || input.get("run_in_background").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        let command = input.get("command").and_then(Value::as_str)?;
        Some(crate::shell_edit::Before::note(command, &self.shared.tool_ctx.project_dir)).filter(|b| !b.is_empty())
    }

    /// After shell commands that changed files: a changed file that no longer parses is told
    /// with the command's result, and the first time in a turn, that Edit suits careful changes.
    pub(super) async fn shell_edits_parse(
        &mut self,
        calls: &[(String, String, Value)],
        results: &mut [crate::exec::CallResult],
        before: &[Option<crate::shell_edit::Before>],
    ) {
        let root = self.shared.tool_ctx.project_dir.clone();
        for ((_, r), b) in calls.iter().zip(results.iter_mut()).zip(before) {
            let Some(b) = b else { continue };
            if r.denial.is_some() {
                continue;
            }
            for path in b.changed() {
                let Some(d) = crate::diagnose::check(&path, None).await else { continue };
                let shown = path.strip_prefix(&root).unwrap_or(&path).display().to_string();
                let mut text = d.text(&shown);
                if self.cfg.nudges.shell_edit && !self.shell_edit_told {
                    self.shell_edit_told = true;
                    self.system_event(
                        "nudge",
                        json!({"kind": crate::nudges::Nudge::ShellEdit.as_str(), "file": shown, "parser": d.parser}),
                    );
                    text.push_str(&crate::shell_edit::suggestion(&shown));
                }
                match &mut r.output.content {
                    kodact_types::ToolResultContent::Text(s) => s.push_str(&text),
                    kodact_types::ToolResultContent::Blocks(blocks) => {
                        blocks.push(ContentBlock::text(text.trim_start()))
                    }
                }
            }
        }
    }

    /// After a check passed with changes since the last saved passing version: save this one
    /// with the Checkpoint tool (`nudges.passingSnapshots`). Saving only: KodAct never
    /// restores it by itself.
    pub(super) async fn save_passing(&mut self, command: &str) {
        if !self.cfg.reminders || self.cfg.is_subagent || !self.cfg.nudges.passing_snapshots {
            return;
        }
        let writes = self.shared.history.writes_len();
        if writes == 0 || self.passing.as_ref().is_some_and(|(_, _, at)| *at == writes) {
            return;
        }
        let Some(tool) = self.shared.tools.get("Checkpoint") else { return };
        let ctx = &self.shared.tool_ctx;
        let Some(label) = (1..=99)
            .map(|n| format!("passing-{n}"))
            .find(|l| tool.validate(&json!({"action": "save", "label": l}), ctx).is_ok())
        else {
            return;
        };
        let out = tool.call(json!({"action": "save", "label": label}), ctx).await;
        if out.is_error {
            return;
        }
        self.system_event("passing_snapshot", json!({"label": label, "command": command}));
        // One passing version is kept: the newest. The one before it is dropped, so a long
        // session doesn't leave a snapshot (and, in a repository, a ref) per passing check.
        let saved = label.clone();
        if let Some((old, ..)) = self.passing.replace((label, command.to_string(), writes)) {
            // The one before may be gone already (a restore to an earlier checkpoint removes the
            // ones saved after it) and its label taken by this one: never drop the one just saved.
            if old != saved {
                kodact_tools::builtin::drop_checkpoint(&self.shared.tool_ctx, &old);
            }
        }
    }

    /// Where the passing version is, when the files have changed since and the last check
    /// failed: for the model before it finishes, and for the result of a run cut by its limit.
    pub(super) fn passing_note(&self) -> Option<String> {
        let (label, passed, at) = self.passing.as_ref()?;
        let (failed, true) = self.verify.last_check.as_ref()? else { return None };
        (self.shared.history.writes_len() > *at).then(|| {
            format!(
                "The version that passed `{passed}` is saved as checkpoint `{label}`; the files now fail `{failed}`. \
                 `Checkpoint` with action `restore` and label `{label}` brings that version back."
            )
        })
    }

    /// The answer to a lone Finish whose claim lists requirements it doesn't show met (unattended
    /// runs): once a turn, and, in a run with a time limit, only while more than its last fifth
    /// is left (the share where the clock stops too), with the time used and left. Without a
    /// limit there is time for another try. The claim is dropped like any sent back.
    pub(super) fn unmet_note(&mut self, refused: bool) -> Option<String> {
        if !self.cfg.reminders || !self.cfg.autonomous || self.cfg.is_subagent || refused || self.unmet_told {
            return None;
        }
        let claim = self.pending_finish.as_ref()?;
        let unlisted = claim["requirements"].as_array().is_none_or(|r| r.is_empty());
        let unmet = crate::finish::unmet(claim);
        if unmet.is_empty() && !unlisted {
            return None;
        }
        let clock = match self.cfg.time_limit.as_ref() {
            Some(t) if t.remaining() <= (t.total / 5).max(Duration::from_secs(60)) => return None,
            Some(t) => {
                let used = t.started.elapsed();
                Some(format!(
                    "Time: {} of {} used, {} left.",
                    clock_time(used),
                    clock_time(t.total),
                    clock_time(Duration::from_secs(t.total.as_secs().saturating_sub(used.as_secs())))
                ))
            }
            None => None,
        };
        self.unmet_told = true;
        if unlisted {
            self.system_event("verification", json!({"kind": "no_requirements"}));
            self.notice(NoticeLevel::Info, "The finish lists no requirements: asking the model to list them.");
            return Some(crate::finish::unlisted_note(clock.as_deref()));
        }
        let listed: Vec<&str> = unmet.iter().map(|(r, _, _)| r.as_str()).collect();
        self.system_event("verification", json!({"kind": "unmet_requirements", "unmet": listed}));
        self.notice(NoticeLevel::Info, "The finish lists requirements not shown met: asking the model to meet them.");
        Some(crate::finish::unmet_note(&unmet, clock.as_deref()))
    }

    /// The separate check of a Finish that claims `verified`: once a turn, unattended, while more
    /// than the last fifth of the time is left. Only an explicit "not met" sends the model back;
    /// a check that fails or can't be read lets the claim stand (the check must never cost a run
    /// that would have passed).
    pub(super) async fn finish_check_note(
        &mut self,
        model: &str,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) -> Option<String> {
        if !self.cfg.finish_check
            || !self.cfg.reminders
            || !self.cfg.autonomous
            || self.cfg.is_subagent
            || self.finish_checked
            || self.turn_request.trim().is_empty()
        {
            return None;
        }
        if self.pending_finish.as_ref()?["verified"] != true {
            return None;
        }
        if let Some(t) = self.cfg.time_limit.as_ref() {
            if t.remaining() <= (t.total / 5).max(Duration::from_secs(60)) {
                return None;
            }
        }
        self.finish_checked = true;
        let transcript = crate::judge::evaluator_transcript(&self.state.messages);
        let state = self.verification_state().await;
        let harness =
            crate::judge::harness_note(state.as_ref(), &self.watched.describe_missing(&self.watched.still_missing()));
        // Text the request spells out that the run never produced as written: the transcript shows
        // the near miss side by side with the claim, and the checker weighs it.
        let near = crate::judge::near_miss_note(&crate::judge::literals_near_missed(
            self.turn_request.trim(),
            &self.state.messages,
        ));
        let harness = format!("{harness}{near}");
        let user = format!(
            "Goal: the request below is done as stated, every requirement it names met.\n\nRequest:\n{}\n\n\
             Transcript:\n{transcript}{harness}",
            self.turn_request.trim()
        );
        let check_model = self.cfg.check_model.clone().unwrap_or_else(|| model.to_string());
        let max_tokens = self.side_reply_cap(&check_model, crate::judge::EVALUATOR_PROMPT.len() + user.len());
        let boxes = self.finish_check_boxes();
        let budget = self.finish_check_budget();
        let started = Instant::now();
        // The first attempt timed out before any content streamed.
        let mut nothing_streamed = false;
        let (mut attempts, mut output_tokens) = (0u32, 0u64);
        // The tail of the reasoning of an attempt that ran out of time or gave no verdict.
        let mut notes: Option<String> = None;
        let (text, cut_off) = loop {
            attempts += 1;
            let again = attempts > 1;
            let mut content = vec![ContentBlock::text(user.clone())];
            if again {
                content.push(ContentBlock::text(crate::finish::reask_note(notes.as_deref())));
            }
            let req = MessagesRequest {
                model: check_model.clone(),
                max_tokens,
                messages: vec![Message::user(content)],
                system: vec![kodact_types::SystemBlock::text(crate::judge::EVALUATOR_PROMPT)],
                tools: vec![],
                tool_choice: None,
                thinking: None,
                temperature: None,
                metadata: None,
                output_config: None,
                speed: None,
                stream: true,
                betas: vec![],
                carry_reasoning: false,
            };
            let t0 = Instant::now();
            let (wait, think, hard) = if again {
                Self::finish_check_reask(boxes, nothing_streamed, budget, started.elapsed())
            } else {
                boxes[0]
            };
            let answer =
                kodact_api::complete_timed(self.shared.provider.as_ref(), req, cancel, wait, think, hard).await;
            turn.api_ms += t0.elapsed().as_millis() as u64;
            let record = |verdict: &str, reason: String, extra: Value, secs: f64, tokens: u64| {
                let mut v = json!({
                    "kind": "finish_check", "verdict": verdict, "reason": reason, "max_tokens": max_tokens,
                    "secs": (secs * 10.0).round() / 10.0, "output_tokens": tokens, "attempts": attempts,
                });
                if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
                    o.extend(e.clone());
                }
                v
            };
            let msg = match answer {
                Ok(kodact_api::Timed::Done(m)) => m,
                Ok(kodact_api::Timed::TimedOut(partial)) => {
                    // What streamed before the box ran out: its reasoning's tail goes into the
                    // re-ask, and its tokens (the endpoint's count when it sent one) are counted.
                    let seen = partial.as_ref().map(reasoning_tail_and_tokens).unwrap_or_default();
                    output_tokens += seen.1;
                    if let Some(p) = &partial {
                        self.record_usage(&check_model, &timed_out_usage(p), turn);
                    }
                    nothing_streamed = partial.as_ref().is_none_or(|p| p.content.is_empty());
                    notes = seen.0;
                    if again || boxes[1].1.is_zero() {
                        let secs = started.elapsed().as_secs_f64();
                        let reason = if boxes[1].1.is_zero() {
                            format!(
                                "the check passed its time box ({} s of reasoning, at most {} s in all, the one \
                                 attempt the time left allowed) without a verdict",
                                boxes[0].1.as_secs(),
                                boxes[0].2.as_secs()
                            )
                        } else {
                            format!(
                                "the check passed its time box ({} s, then {} s of reasoning; at most {} s and {} s \
                                 in all) without a verdict",
                                boxes[0].1.as_secs(),
                                boxes[1].1.as_secs(),
                                boxes[0].2.as_secs(),
                                boxes[1].2.as_secs()
                            )
                        };
                        self.system_event("verification", record("timeout", reason, json!({}), secs, output_tokens));
                        return None;
                    }
                    continue;
                }
                Err(e) => {
                    let secs = started.elapsed().as_secs_f64();
                    self.system_event("verification", record("error", e.to_string(), json!({}), secs, output_tokens));
                    return None;
                }
            };
            self.record_usage(&check_model, &msg.usage, turn);
            output_tokens += msg.usage.output_tokens;
            let text: String = msg.content.iter().filter_map(|b| b.as_text()).collect::<Vec<_>>().join("");
            let cut_off = msg.stop_reason == Some(kodact_types::StopReason::MaxTokens);
            let unreadable = matches!(crate::judge::parse_verdict(&text).0, crate::judge::Verdict::Unclear);
            if !unreadable || again || boxes[1].1.is_zero() {
                break (text, cut_off);
            }
            notes = reasoning_tail_and_tokens(&msg).0;
        };
        let secs = started.elapsed().as_secs_f64();
        let record = |verdict: &str, reason: String, cut_off: bool| {
            json!({
                "kind": "finish_check", "verdict": verdict, "reason": reason, "max_tokens": max_tokens,
                "cut_off": cut_off, "secs": (secs * 10.0).round() / 10.0, "output_tokens": output_tokens,
                "attempts": attempts,
            })
        };
        // Only the checker's explicit "not met" sends the model back. A parse fallback (an answer
        // cut off by the cap, a met without evidence) is recorded and lets the claim stand; a
        // verdict the cap cut off says so, since it means the check judged nothing.
        let Some(reason) = crate::judge::explicit_not_met(&text) else {
            let (verdict, mut reason) = crate::judge::parse_verdict(&text);
            let label = match verdict {
                crate::judge::Verdict::Met => "met",
                crate::judge::Verdict::Impossible => "impossible",
                crate::judge::Verdict::NotMet | crate::judge::Verdict::Unclear => "unclear",
            };
            if cut_off && label == "unclear" {
                reason = format!("{reason}: the reply reached its {max_tokens}-token cap before a verdict");
            }
            self.system_event("verification", record(label, reason, cut_off));
            return None;
        };
        self.system_event("verification", record("not_met", reason.clone(), false));
        self.notice(NoticeLevel::Info, format!("The finish check found the request not met yet: {reason}"));
        Some(crate::finish::check_note(&reason))
    }

    /// The limits of the finish check's two attempts, each as (the wait for the first content, the
    /// box for the reasoning after it, the outer limit on the whole attempt). The wait and the box
    /// count what the model does, as the main loop's time-box does: the check's prompt is the whole
    /// transcript, uncached, and reading it can take minutes on a large window before anything
    /// streams, so that time is in the wait, never in the box. Once the answer's text has started
    /// only the outer limit applies ([`kodact_api::complete_timed`]): it cuts even text, so an
    /// endpoint that streams its reasoning as plain text is bounded too.
    ///
    /// A box of time is [`Self::thinking_limit`], the run's own pace for a reply (so a fast model
    /// gets a short one and a slow one a long one, never under the floor). The wait is two boxes,
    /// the outer limit five, and the reasoning may use what is left once the answer's
    /// [`CHECK_ANSWER_BOXES`] are kept back: three. Cutting the reasoning at one box while four
    /// more went unused threw away a check that was still working — and its tokens with it. The
    /// second attempt, which asks only for the JSON verdict, has the same proportions on half the
    /// box: 2.5 boxes; when the first timed out before anything streamed, it waits as long as the
    /// first did ([`Self::finish_check_reask`]). A strong model on a big window reads its prompt in
    /// the wait and answers inside the box: the limits stay out of its way, and cost nothing on a
    /// check that answers. At worst the check takes 5 + 2.5 = 7.5 boxes, or 5 + 4.5 = 9.5 when the
    /// re-ask keeps the first wait; with a time limit, never more than a quarter of what was left
    /// of it when the check started ([`Self::finish_check_budget`]): the first attempt's outer
    /// limit is two thirds of that at most, and the second's what is left of it. A budget so small
    /// that the first attempt's reasoning would get less than one box is spent on one attempt
    /// instead of two: two asks the model cannot answer in are worth less than one it can.
    pub(crate) fn finish_check_boxes(&self) -> [(Duration, Duration, Duration); 2] {
        let thinking = self.thinking_limit();
        // (the wait, the reasoning's box, the outer limit) for a box of `b`.
        let at = |b: Duration| (b * 2, b * 3, b * (3 + CHECK_ANSWER_BOXES));
        // The attempt a budget allows: the whole of it, the answer's boxes kept back.
        let within = |budget: Duration| {
            let mut a = at(budget / (3 + CHECK_ANSWER_BOXES));
            a.2 = budget;
            a
        };
        let mut attempts = [at(thinking), at(thinking / 2)];
        if let Some(all) = self.finish_check_budget() {
            // A budget too small to leave the first attempt a box of reasoning: one attempt.
            if within(all * 2 / 3).1 < thinking {
                return [within(all), (Duration::ZERO, Duration::ZERO, Duration::ZERO)];
            }
            let budgets = [all * 2 / 3, all - all * 2 / 3];
            for (attempt, budget) in attempts.iter_mut().zip(budgets) {
                if attempt.2 > budget {
                    *attempt = within(budget);
                }
            }
        }
        attempts
    }

    /// With a time limit, the most the finish check may take in all: a quarter of the time left.
    pub(super) fn finish_check_budget(&self) -> Option<Duration> {
        self.cfg.time_limit.as_ref().map(|t| t.remaining() / 4)
    }

    /// The limits of the finish check's re-ask, `spent` into the check. A first attempt that timed
    /// out before any content streamed was still reading its prompt, and the re-ask's prompt is
    /// the same: it gets the first attempt's wait, not half, with the outer limit grown by the
    /// difference. Always within what is left of the check's budget.
    pub(crate) fn finish_check_reask(
        boxes: [(Duration, Duration, Duration); 2],
        nothing_streamed: bool,
        budget: Option<Duration>,
        spent: Duration,
    ) -> (Duration, Duration, Duration) {
        let (mut wait, think, mut hard) = boxes[1];
        if nothing_streamed && boxes[0].0 > wait {
            hard += boxes[0].0 - wait;
            wait = boxes[0].0;
        }
        if let Some(budget) = budget {
            hard = hard.min(budget.saturating_sub(spent));
        }
        (wait.min(hard), think.min(hard), hard)
    }

    /// The note for an unattended reply that ends in plain text after the turn did work: once a
    /// turn, while more than the last fifth of the time is left, and only where Finish is offered.
    pub(super) fn finish_missing_note(&mut self, refused: bool, tool_calls: u32) -> Option<String> {
        if !self.cfg.reminders
            || !self.cfg.autonomous
            || self.cfg.is_subagent
            || refused
            || self.finish_asked
            || self.pending_finish.is_some()
            || tool_calls == 0
            || self.shared.tools.get(crate::finish::NAME).is_none()
        {
            return None;
        }
        if let Some(t) = self.cfg.time_limit.as_ref() {
            if t.remaining() <= (t.total / 5).max(Duration::from_secs(60)) {
                return None;
            }
        }
        self.finish_asked = true;
        self.system_event("verification", json!({"kind": "no_finish"}));
        Some(crate::finish::FINISH_MISSING.to_string())
    }

    /// The reminder to send before the turn may end, if one is due.
    pub(super) async fn verification_reminder(&mut self) -> Option<String> {
        let mut vc = self.cfg.verify.clone()?;
        vc.commands = self.check_commands();
        if self.cfg.is_subagent || self.verify.reminders >= vc.max_reminders {
            return None;
        }
        let writes = self.shared.history.writes_len();
        let changed_this_turn = writes > 0 || self.verify.shell_may_have_changed;
        if !changed_this_turn || self.shared.tools.get("Bash").is_none() {
            return None;
        }
        // Checks that can't run make a reminder a wasted call.
        let probe = vc.commands.first().cloned().unwrap_or_else(|| "true".into());
        let req = kodact_permissions::Request::new("Bash", kodact_permissions::Subject::Command(probe), false);
        if matches!(self.shared.permissions.read().unwrap().decide(&req), kodact_permissions::Decision::Deny { .. }) {
            return None;
        }
        // One reminder per set of changes: after one, another comes only once something changed
        // since. Without this, a re-check the loop doesn't recognize brought the same reminder
        // back: 6 of the 8 trials reminded in 090446d got it twice for files that hadn't changed.
        if let Some((at, fingerprint)) = self.verify.reminded_at {
            let shell_changed = self.verify.shell_may_have_changed
                && fingerprint.is_some()
                && self.worktree_fingerprint().await != fingerprint;
            if writes == at && !shell_changed {
                return None;
            }
        }
        let reminder = match self.verification_state().await? {
            crate::verify::Verified::Unchecked { files, shell } => crate::verify::Reminder::Unchecked { files, shell },
            // The passing-version note already said the files fail this check, and what to do.
            crate::verify::Verified::Failed { .. } if self.passing_told => return None,
            crate::verify::Verified::Failed { command } if writes > 0 => {
                crate::verify::Reminder::LastCheckFailed { command }
            }
            // `Ran` adds no reminder of its own: only the result says the check's outcome is unknown.
            crate::verify::Verified::Passed { .. } | crate::verify::Verified::Ran { .. } if writes > 0 => {
                match self.verify.built.clone() {
                    Some((command, artifact)) => crate::verify::Reminder::BuiltNotRun { command, artifact },
                    None => return None,
                }
            }
            _ => return None,
        };
        self.verify.reminders += 1;
        self.verify.reminded_at = Some((writes, self.worktree_fingerprint().await));
        self.system_event("verification", reminder.record());
        self.notice(NoticeLevel::Info, "Changes not verified yet: asking the model to run the project's checks.");
        Some(reminder.text(&vc.commands))
    }

    pub(super) fn finish(
        &mut self,
        started: Instant,
        mut turn: TurnAcc,
        subtype: ResultSubtype,
        result: Option<String>,
        stop_reason: Option<String>,
        prompt_blocked: Option<String>,
    ) -> TurnResult {
        // A turn cut short keeps the reports its agents finished: the work they did is returned,
        // not lost with the answer the model never wrote.
        let result = if stop_reason.as_deref() == Some("interrupted") && !turn.reports.is_empty() {
            let mut out = result.unwrap_or_default().trim().to_string();
            let cause =
                if self.time_up.load(std::sync::atomic::Ordering::SeqCst) { "the time limit" } else { "the interrupt" };
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&format!("Reports the agents finished before {cause}:"));
            for (what, text) in std::mem::take(&mut turn.reports) {
                out.push_str(&format!("\n\n## {what}\n\n{}", text.trim()));
            }
            Some(out)
        } else {
            result
        };
        // A turn cut by `--max-time` ends as the limit: an error a script can tell from success.
        let (subtype, stop_reason) = if stop_reason.as_deref() == Some("interrupted")
            && self.time_up.load(std::sync::atomic::Ordering::SeqCst)
        {
            let text = "Reached the time limit (--max-time): the run stopped; the work done so far is left as it is.";
            self.notice(NoticeLevel::Error, text.to_string());
            turn.errors.push(text.to_string());
            (ResultSubtype::ErrorDuringExecution, Some("max_time".to_string()))
        } else {
            (subtype, stop_reason)
        };
        // A run cut short (a limit, an error) with a passing version saved and failing files:
        // the result says where that version is. It is reported, never put back silently.
        if subtype != ResultSubtype::Success {
            if let Some(note) = self.passing_note() {
                self.notice(NoticeLevel::Warning, note.clone());
                turn.errors.push(note);
            }
        }
        let structured_output = if self.cfg.json_schema.is_some() && subtype == ResultSubtype::Success {
            result.as_deref().and_then(crate::schema_check::reply_json)
        } else {
            None
        };
        let is_error = subtype != ResultSubtype::Success;
        let finish = self.pending_finish.take().filter(|_| subtype == ResultSubtype::Success);
        if let Some(claim) = &finish {
            self.system_event("finish", claim.clone());
        }
        self.publish();
        TurnResult {
            subtype,
            is_error,
            result,
            stop_reason,
            num_turns: turn.api_calls,
            duration_ms: started.elapsed().as_millis() as u64,
            duration_api_ms: turn.api_ms,
            usage: turn.usage,
            total_cost_usd: self.state.total_cost_usd,
            model_usage: self.state.model_usage.clone(),
            change_denied: turn.changes_ran == 0
                && turn
                    .denials
                    .iter()
                    .any(|d| self.shared.tools.get(&d.tool_name).is_none_or(|t| !t.is_read_only(&d.tool_input))),
            permission_denials: turn.denials,
            denied_by: turn.denied_by,
            errors: turn.errors,
            structured_output,
            prompt_blocked,
            fatal: false,
            auth_failed: false,
            tool_calls: turn.tool_calls,
            verification: None,
            finish,
            missing: vec![],
            missing_described: vec![],
            over_limit: vec![],
        }
    }
}
