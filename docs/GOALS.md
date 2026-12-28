# KodAct goals

## Objective

The goal is the best terminal coding agent per model. Success means the
highest measured task success, at the lowest cost and wall time, with any
given model.

The reference CLI (v2.1.290) is the **compatibility baseline**: its flags,
stream-json protocol, settings, hooks and tools are matched so that KodAct
can replace it. It is not the ceiling. A better harness can beat a weaker one
running the same model, so the harness gets designed, measured and improved as
the product.

## Target: a top-3 harness on Terminal-Bench, for the best everyday CLI

KodAct aims to be among the three best-scoring harnesses on Terminal-Bench,
and to be a reference for a strong, efficient CLI agent. The score is the
proof, not the purpose: the purpose is the best everyday CLI, one that solves
a person's daily and complex problems at the terminal. Terminal-Bench is the
external measure because its tasks are that work (build, debug, configure,
recover, analyse) in real containers, graded by hidden tests a harness can't
see. A gain that would not also help a person at their own terminal is not
taken (see "Fix, don't fit" below and rule 7 in `docs/goal.md`).

**How the target is measured.**
- Terminal-Bench 2.1 (the 89 tasks of 2.0, 28 of them repaired) through
  Harbor (`evals/harbor/`, its default since 2026-11-23), with the model as
  published by the comparison it is held against: a harness is compared with
  others on the same model, never across models. 2.0's board stopped taking
  submissions in May 2026, and 2.1's adds only runs by its maintainers, so the
  comparison is with published results and with harnesses run here on the
  same model.
- At least 3 attempts per task. Two runs on the same endpoint (2026-11-16 and
  17) changed result on 8 of the 53 tasks both judged: about 1 in 7, more than
  most changes move the score. Their code differed by 948 lines in the
  crates, mostly provider fixes, among them how requests reach the endpoint
  measured, so part of that spread may be the code.
- The score is passes over all 89 tasks. Trials the infrastructure lost
  (endpoint, Docker, verifier) are run again, never counted as passes.
- A trial whose agent fetched the benchmark's own files (hidden tests,
  reference solution, a task's README or page) is left out of the score:
  `report.py` marks it contaminated when something came in from a source that
  names the benchmark, or a file with its canary line came in from the
  network. During a Harbor run the network guard refuses both.
- Cost and wall time per passed task are reported with the score: a top
  score bought with time a person wouldn't wait is not the target.

**Where KodAct stands (three TB2.1 runs on deep-thinking, deepseek-v4-flash
with a 524,288-token window, one attempt each).** `3ee4c55` twice
(2026-11-24): 70/89 each; `a4cb8795` (2026-11-27): 75/89. Mean pass@1 71.7/89
(80.5%), pass@3 78/89. 64 tasks pass in all three runs, 11 fail in all
three, and 14 vary: the 14 are where a change shows first, the probe set
(`evals/harbor/probe-set.txt`): the 12 that differ between the two runs of
`3ee4c55` (both in `jobs/jobs_latest_4.zip`), and 2 that failed in both and
passed in `a4cb8795`'s (job `…-20261126-190724`, kept outside the
repository). These runs are on an
endpoint no public comparison uses, so they place KodAct against itself, not
yet against other harnesses.

**Contamination (found 2026-12-23).** Agents can search for and fetch the
benchmark's hidden tests and reference solutions from public repositories and
mirrors. Counted again with that left out, the first run of `3ee4c55` is
68/89, not 70 (dna-insert and mteb-retrieve fetched them); the second is 69
(mteb-retrieve cloned the benchmark's first repository: found once the report
went by the benchmark's name too, 2026-12-28). `a4cb8795`'s job is not in the
repository and wasn't checked. The run of
`f9971c34` (2026-12-22, same endpoint, reply cap 65,536) is 74/89: 79 trials
passed, but 5 passes had the answers (count-dataset-tokens, db-wal-recovery,
mteb-retrieve, raman-fitting, video-processing), and 2 trials are verifier
errors to run again (reshard-c4-data, and qemu-alpine-ssh, which the report
took for the agent's failure until `b42fe99`). Its report:
`kodact-full-tb2.1-deep-thinking-f9971c34-…-20261222-175936`, kept outside
the repository. Its 74 is within the noise of the earlier runs: no gain is
shown yet. Read again by hand on 2026-12-26, it is 73: mteb-leaderboard read
the answer on a page with no canary line.

The run of `f564234b` (2026-12-24, same endpoint and reply cap, reasoning
carried by default, 2 attempts per task) is 152 of 178, or 76.0/89 per
attempt; 71 tasks passed both times, 81 at least once. One more pass had the
answers (dna-insert), and 4 trials are verifier errors to run again
(qemu-alpine-ssh and reshard-c4-data, both attempts). 14 failures were false
successes. Its report:
`kodact-full-tb2.1-deep-thinking-f564234b-…-20261224-172150`, kept outside the
repository. Two tasks more than 74 is within the noise too, and 2 attempts are
fewer than the 3 asked for above: still no gain shown on the full set. Read
again by hand on 2026-12-26, it is 145 to 149: three more passes had the
answer from pages with no canary line, and four had details of the hidden
tests. Neither job is here to count again with the report of 2026-12-28.

The run of `5db8ed5f` (2026-12-25, same settings as `f564234b`, behind the
network guard) read 146 of 178. The guard then refused only what carried the
canary line, and 17 more trials got the benchmark's own pages from sources
that named it: a task's README, a folder's listing, a raw test file, a
reference image, a clone, a task page, a search. Counted with those left out
(the report of 2026-12-28), it is 131 of 178, or 65.5/89 per attempt; 7 of
the 15 passes among them had the answer or the hidden tests outright. Among
its 157 clean trials, 131 passed (83%), against 146 of 174 (84%) as first
counted. Its report: `kodact-full-tb2.1-deep-thinking-5db8ed5f-…-20261225-180831`,
kept outside the repository.

**What closes the gap, by failure class.**
1. *Truthful finishes* (verification pillar): a claim of done is checked
   against the request by a separate check, and the model can't call work
   verified without listing what it checked.
2. *Time* (long-horizon and context pillars): compaction that works on
   reasoning models and small windows, a wind-down that leaves the best
   working version on disk, no time lost to stalled commands or silent
   endpoints.
3. *Tools that do what they say* (tool design pillar): no silent cuts,
   no prompts that wait for a person, no repeated failures unnoticed.
4. *Environment tasks* (long-horizon pillar): interactive programs
   (consoles, VMs, REPLs) driven through a running command's input.
5. *A lean harness*: every reminder, tool and prompt rule earns its place in
   an ablation on the probe set, or goes.

**How progress is run.**
- A probe set: the tasks whose outcome depends on the run, 3 attempts each,
  for every harness change; the full 89 at milestones.
- Every Harbor job keeps its report in `jobs/`; a change is credited only
  when its A/B on the probe set beats the noise.
- Other harnesses (`evals/harbor/*_agent.py`) run on the same model and
  probe set, so a task KodAct fails and another passes points at the harness,
  and one all fail points at the model.
- Each step is a commit with its pillar and metric (`Goals:` line), its eval
  task, and the measurement, or the statement that it is still owed.

## Rule: measure, don't assume

A change that claims to improve the harness must show it on the evaluation
suite (`kodact-eval`). It is compared A/B against the previous build, using the
same model, the same tasks and repeated runs.

| Metric | Definition |
| --- | --- |
| Pass rate | Share of tasks whose checker passes (pass@1, averaged over N runs) |
| Cost | USD per task, and per *passed* task |
| Turns | Model calls per task |
| Wall time | Seconds per task |
| Recovery rate | Share of runs that hit a tool or API failure and still pass |
| False finish | Share of runs that report success while their checker fails |

## Rule: fix, don't fit (read before every fix)

KodAct runs on whatever model the person chooses, from a small model behind
a company gateway (a 100k window, a 32k reply cap) to a large one with a
window of 200k to 1M tokens. A problem found on one model, run or benchmark
task is fixed in the harness for every model, never tuned to the case that
showed it: limits come from the model, a fix says how it behaves on a large
model and must help there or stay out of the way, it fixes a mechanism and
not a task, and the tests cover a small and a large window. The full rule,
and how it is checked without a large model at hand, is in `docs/goal.md`.

## The five pillars

Each pillar lists what KodAct does about it and what shows that it works.

### 1. Context management

- **Done** (contract C15):
  - compaction in tiers: sticky micro-compaction of stale tool results,
    summarization near the limit, and compact-and-retry when a prompt is too
    long;
  - a summary written ahead (`compaction.background`, off until measured):
    started in the background near the limit from the cached request, held
    until compaction is due, then applied with the messages since kept word
    for word and their reasoning left out. The lead grows with how fast the
    run grows, so a conversation that jumps by large reads still gets it in
    time (`scripts/check-window-scaling.py --env KODACT_BACKGROUND_SUMMARY=1`);
  - sub-agents, so exploration runs in a separate context and only its result
    comes back;
  - budgets on tool output: long Bash output (30k characters), and any other
    tool's output over 50k, keeps its head and tail. The full text is saved
    under the cache directory, which can be read back without a prompt, and
    the result names the file;
  - reasoning a reply loses to the reply cap or the thinking time limit, where
    it isn't sent back (by the provider, or `carryReasoning`), is handed back
    as far as the room before compaction holds (half of it, and at least a
    quarter of the reply cap when it fits), never so much that the next
    request compacts it away; when part is left out, the whole of it is saved
    with the tool output, by sub-agents too, and the reminder names the file.
    Measured in bytes, as the context is. A paragraph it repeats is shown
    once, at the last place shown, one an earlier handback gave is marked, not
    repeated, fenced code comes back as written, and whenever anything is left
    out the whole is saved (task `reasoning-cutoff-resume`,
    `scripts/act-after-cutoff.py`);
  - the model's reasoning carried (`carryReasoning`, on by default in the
    terminal UI, `-p` and its hosts; 16/18 against 11/18 without it on six
    TB2.1 tasks, `docs/OWED.md`):
    where the endpoint drops it between requests (chat completions), every
    reply's reasoning still in the conversation goes back with each request,
    as DeepSeek's thinking mode asks when tools are used. It counts toward the
    context and is compacted with the rest. Without it, a deep-thinking model
    that writes its conclusions only in its reasoning worked the same tensor
    layout out again in 23 of 38 replies (gpt2-codegolf, 2026-11-16).
    `scripts/probe-reasoning.py` tells whether an endpoint passes it to the
    model (task `layer-order`);
  - no repeated reads: reading the same range of unchanged content returns a
    short note. That stops once the earlier result was cleared by compaction;
  - memory files, the task list and the files read or written re-attached
    after compaction; a model whose replies carry reasoning is asked for its
    summary without the written analysis pass;
  - the person's requests carried word for word through every compaction and
    a resume, within a tenth of the model's window, whatever the summary kept
    (task `deliverable-after-compaction`);
  - each model's own window: `modelLimits`, then what its endpoint lists, then
    the built-in table. `KODACT_CONTEXT_WINDOW`, one value for every model, only
    fills in for a model with none of these, so a value set for a small model
    never shrinks a large one (`evals/context-window/`, in every mode);
  - a window the endpoint states anywhere is learned: its model list,
    LiteLLM's `/model/info`, or a refusal for length ("maximum context length
    is N tokens"), after which the request goes again sized to fit, instead of
    compacting on a guessed window;
  - a window or reply limit learned from a refusal is kept for a week, per
    endpoint and model, so the next session starts with it: on 2026-11-17, 36
    of 89 quick-thinking trials sent a 68,001-token prompt to a 100,000-token
    window first (`evals/context-window/`, cases `learned-window-*`: before,
    the second session started at the 1,000,000-token guess; after, at
    100,000). A model never refused keeps nothing;
  - a summary model (`compaction.model`): on an endpoint that won't let a
    reasoning model's level be turned down, a model that answers directly
    writes the summaries, and one it can't write falls back to the session's
    model (task `summary-cutoff`, scripted: failed summaries 1 per run → 0;
    the A/B on quick-thinking is owed);
  - each model's own reply limit: `modelLimits`, then what its endpoint states
    (its model list, LiteLLM's `/model/info`, or a refusal that names the
    limit, after which the request goes again asking no more), is the cap of
    every request, above the 32,000 default too; `KODACT_MAX_OUTPUT_TOKENS`
    still wins (`evals/context-window/`, cases `max-output-*`).
- **Measured by:** pass rate and cost on long tasks, and context tokens per
  turn (task `log-needle`); after a reasoning handback, the share of next
  replies that act instead of reasoning to the limit again
  (`scripts/act-after-cutoff.py`); with the reasoning carried, turns and wall
  time per task on a reasoning model over chat completions (task
  `layer-order`, against `KODACT_CARRY_REASONING=0`).

### 2. Failure recovery

- **Done** (contract C13):
  - a fallback model takes the turn when the first is limited in a way a
    short wait doesn't lift (three rate limits waited out in a row, a long
    `retry-after`, a spent quota), as it does on overload;
  - a reply that is one passage over and over is stopped while it streams and
    the model is told, instead of running to the output cap;
  - API retries with backoff, fallback models, and interrupt with rewind. A
    429 or an outage is waited out in every run. A spent quota is told from a
    throttle and not retried, and a `retry-after` longer than a retry sleeps
    is taken in full when it fits the run's time, or stated and the turn
    ends: never shortened to a minute and tried again;
  - Edit applies a near match instead of failing when one transformation maps
    `old_string` exactly onto one place in the file: trailing whitespace, a
    uniform indentation offset, spaces for the file's tabs (or tabs for its
    spaces), or ASCII quotes, dashes and spaces for typographic ones. The text
    `new_string` kept from `old_string` gets the file's own indentation and
    characters; the text it added is written as given, and the result says
    what differed and where (tasks `edit-curly-quotes`, `edit-tabs`). A match
    that is not unique, or a difference no single transformation explains, is
    not guessed;
  - Edit's "not found" error gives the next step:
    - `new_string` already in the file: the edit has most likely been made
      already (a result lost to a crash, a retried call), and nothing is
      applied (task `edit-already-applied`);
    - text that matches except for whitespace, quoted with line numbers;
    - Read's line-number prefixes copied into `old_string`;
    - otherwise the closest window, scored.
    Ambiguous matches name their lines;
  - Stuck-loop detection (a call is its tool and input, a Bash call's
    free-text `description` left out): the same failing call three times, the same result
    three times, edits that undo each other, or five failures in a row each
    trigger a reminder to change approach, told again at 5 and at 8 when the
    repeat goes on. After the first reminder, the same
    failing call to a tool whose result depends only on the call and the
    files (file tools, an unknown tool name) is answered without being run,
    until something changes; shell, web and MCP calls are only reminded;
  - Truncated output:
    - a tool call cut off by `max_tokens` is answered with an error, not
      sent as a failed turn;
    - cut-off text is continued, up to 3 times;
    - the output cap is raised to 64k for the rest of the turn;
    - no request asks for more reply than the model's window has left after
      its prompt, so endpoints that count the reply against the window don't
      refuse it; on a large window the cap goes out unchanged;
  - A turn the process died in is told on resume: the transcript records
    where each turn starts and ends, so resuming a session whose last turn
    never ended (a kill, a crash, a closed terminal) tells the model which
    tool calls returned nothing and to look at the real state before
    continuing, instead of trusting or repeating them (`system/turn_recovered`).
    A turn that ended, an interrupt included, says nothing;
  - A stop doesn't break the machine where a gentler one avoids it: an install
    or removal KodAct stops (KillShell, `/tasks stop`, an interrupt,
    `--max-time`, the end of a sub-agent or of the session) is sent SIGINT and
    finishes the step it is on, with nothing forcing it; KillShell waits up to
    10 s and says how it ended, and asked again stops it at once with the
    repair. On a real apt install stopped mid-configure through KodAct's stop
    (`real_apt_stopped_by_kodact_keeps_its_database`, root, apt 2.8.3, dpkg
    1.22.6): the previous stop (SIGTERM, then SIGKILL) left 3 unmerged dpkg
    journal files and the packages unpacked and half-configured, so the next
    install failed with "dpkg was interrupted"; SIGINT left them installed.
    At the end of the session the person is told what was cut short (task
    `stopped-install`; CLI.md, "Stopping a command");
  - what a command's output says is left broken or locked is told with what
    the session knows, whatever the exit code (`apt-get … | tail` ends 0): the
    repair for "dpkg was interrupted" and the stop that caused it, a package
    lock held by the session's own background install or by another program,
    git's stale `index.lock` or one a running git command of the session holds,
    and pacman's lock; a stopped git command that left its lock is named with
    it (git removes it on SIGTERM; SIGKILL leaves it, measured);
  - A session isn't ended by its own `pkill -f server.py`, nor is the shell that
    runs it (Linux): neither command line holds the prompt, a host's system
    prompt or the command's text any more, so the rest of the command runs and
    `pgrep -f` finds only what is running. With a scripted model that restarts
    the server it fixed (task `restart-server`): 0/3 → 3/3, and the restart done
    in one call instead of two (CLI.md, "Shells"). No limit is involved, so it is
    the same on every model and window; an ordinary turn pays no model call, token
    or process for it, and under 0.1 ms a command (bash).
- **Measured by:** recovery rate, and turns wasted after the first error
  (tasks `build-recovery`, `makefile-tabs`, `resume-after-kill`,
  `stopped-install`, `restart-server`).

### 3. Verification

- **Done** (contract C12):
  - check commands detected from manifests (Cargo, package.json scripts, Go,
    Python, Make, scripts, Maven/Gradle and more) or set in
    `verification.commands`, and listed in the environment prompt;
  - a built-in check before a turn ends: with changes unchecked since the
    last change, the model gets a reminder (once by default) naming the files
    and the checks;
  - the reminder asks the final message to state what was verified and what
    was not;
  - one reminder per set of changes, and an answer or data file read back
    after its last change counts as checked (task `answer-file`);
  - a program a passing check built (`gcc -o app app.c`) and nothing ran
    since is asked to run once before the turn ends;
  - `"reminders": false` or `KODACT_REMINDERS=0` turns all of KodAct's
    reminders off (this one, the loop guard, the act, attempt, next-step and
    todo reminders, the budget and time wrap-up), for A/B runs against the
    model alone;
  - It is on by default; `KODACT_VERIFY=0` turns this one off, and
    `kodact-eval` records `verify_reminders` per run;
  - how the last check ended is not part of the result: `verification.status`
    was removed after recorded runs showed `passed` on work that was wrong
    (a check piped into `tail` ends 0 whatever it did; a check that passes may
    cover one case of many). KodAct still follows the checks to decide on the
    reminder above and on what `/goal`'s check is told, where a check whose
    exit code the command hides counts as run, not as passed;
  - `verification.missing` names the files the request asks to be made that
    don't exist when the turn ends
    (which files are asked for is read from the request's words); a false
    finish with it was announced too (`kodact-eval` records
    `verification_missing`, task `named-deliverables`). Words joined by a
    slash (`and/or`, `missing/duplicate`) aren't read as files, and a file
    named alone (`parser.py`) is the one elsewhere in the project
    (`src/parser.py`): both were listed missing, so the model was told to
    make them (task `named-elsewhere`: three names listed in 3/3 scripted
    runs before, none after). A file named only where the person says what
    they will do with it ("I will run it /app/a.out") or in a sentence that
    says what was ("the file was named launchcode.txt") isn't listed either:
    on recorded runs both were (gpt2-codegolf 2026-11-16, password-recovery
    2026-11-15, a run that passed); across the 31 recorded Terminal-Bench
    requests and the eval tasks the reading changed for those, path-tracing's
    `./image`, and files there at the start (never listed);
  - `verification.over_limit` names the files over the size the request
    states for them when the turn ends, with their size and the limit:
    gpt2-codegolf (2026-11-15) left its C file at 5,093 bytes for "<5000
    bytes" and the result said `success` with nothing flagged, though KodAct
    had read the limit. It is the caller's to read, so it doesn't wait for
    the `constraints` nudge (which tells the model); `kodact-eval` records
    `verification_over_limit` (task `size-limit`), and the Harbor kit shows
    it live and in a trial's details;
  - a tool asked only about itself (`gcc --version`, `pytest --help`,
    `gcc -v`) is not a check and builds nothing: before, a version probe after
    an edit marked the change as tested and silenced the reminder;
  - a process looked up or signalled (`pgrep -af "python3 server.py"`,
    `pkill`, `ps`, `kill`) is not a check of the file its pattern names and
    changes no file, and a check whose own program isn't installed (exit 127)
    ran nothing: on kv-store-grpc (2026-11-23) a missing `pgrep` was taken
    for a failed check of server.py, and the model was sent back after its
    Finish to explain it (task `verify-process-lookup`, scripted: 1 reminder
    and 6 turns → 0 and 5, with pgrep present and missing alike);
  - a run of a program a compile built in the turn is a check (by its path,
    from inline code that starts it, or from a script that does), while the
    program is newer than its sources and the turn's edits: before, a build and
    test that failed on its own test code stayed the last check after the
    program ran cleanly, and the model was reminded to fix it; and a
    comparison script failing after a passing build went unseen (task
    `verify-built-program`);
  - a file an edit leaves unparseable is said with the edit's result, by the
    language's own parser when installed (`verification.syntaxCheck`;
    `edit_diagnostics` per run, task `syntax-after-edit`);
  - language-server diagnostics after edits (`verification.languageServer`,
    off by default until measured): the errors a server reports for the new
    text, in that file and others, within a share of the model's window (task
    `change-signature`);
    only the errors the edit added are told: the file's text before the edit
    is the baseline (then what the server last said of it), so a project the
    server can't fully resolve doesn't repeat its standing errors;
  - formatting after edits (`verification.format`, off by default until
    measured): the edited file is run through its formatter and the result
    says what moved, so a project whose checks reject unformatted code
    doesn't cost a turn to find out. Only a file that was already in the
    formatter's style before the edit is touched, so a project that doesn't
    use the formatter is never rewritten by it (task `format-after-edit`);
  - `/goal`'s check is told the same record (`HARNESS:` line), with what
    the tracker counts as a check, so the checker can weigh a run the
    tracker did not recognize;
  - what counts as a check is read from how a command is used, not from the
    program's name: a program handed a changed file as its script (`awk -f`,
    `sed -f`, `jq -f`, `vim -S`) runs it, though `vim f` alone checks
    nothing; inline code of R, Julia and Lua that names a changed file; a
    script the command runs whose text names one (bounded read); and a
    config under `etc/<program>/` is checked by running that program on it
    (`nginx -t`, `systemctl reload`). A run the tracker missed told the model
    its changes were unchecked and cost a turn (task `checks-by-script`);
  - the check of a `verified` Finish, and `/goal`'s, run under the run's own
    time box for a reply: a check that stalls or gives no verdict is asked
    once more for the JSON verdict alone, within a share of the time left,
    and the claim stands when the second fails; an outer limit on each ask
    (five boxes, or its share of a quarter of the time left) cuts even an
    answer's text, so an endpoint that streams its reasoning as text is
    bounded; a first ask that timed out before anything streamed is asked
    again with the same wait; each check records its seconds, tokens
    (estimated for an ask cut short) and attempts (`finish_check` events);
  - an action that can't be undone (rewriting history, deleting data,
    force-pushing) is taken only when the request names it: an unattended run
    says in its summary what more may be needed, the finish check judges the
    reading that needs no such action, and Auto mode asks before a history
    rewrite, a forced push (`-f`, `--force…`, `+ref`) or `reset --hard`, read
    past `VAR=value`, runners (`env`, `nice`, `nohup`, `xargs`…), git's own
    options and quotes (tasks `finish-leaves-history`, `auto-keeps-history`);
  - the separate check of a `verified` Finish, and `/goal`'s check, reply
    within the checking model's own reply limit, fitted to its window: with
    a fixed 8,000 (800 for `/goal`) a reasoning model's verdict was cut off
    unwritten, the Finish claim stood and `/goal` read it as "not met". A
    verdict that can't be read is `unclear`: `/goal` asks once more, then
    pauses (task `judge-reasons-long`, scripted: 0/3 before, 3/3 after;
    the Terminal-Bench A/B is owed);
  - a file a shell command rewrote (`sed -i`, a generator, `git checkout`)
    gets the language server's check too, when the session had already had it
    checked: told with the command's result. Formatting is not applied to
    what a command wrote: its output is its own, and the project's checks
    cover it.
- **Looked into and not built:** a note naming the files the agent's own test
  runs left behind (2026-12-25). It was meant for five failed trials of two
  sibling Terminal-Bench tasks, whose checker takes the output file of the
  agent's last run for a new one. In all five the agent knew: it had deleted
  and remade that file itself, and named it in its Finish, once as "left in
  place". The note would have been advice, not a fact the model lacked
  (goal.md, rule 8), the evidence is one checker (rule 4), and one of the two
  requests names the file, so the note would have asked to remove what the
  person asked for (rule 10). Files the agent didn't know of are rare and
  mostly wanted: of 85 archived runs that list a folder twice, 20 show one that
  neither the request nor a call had named, 11 of them only caches, lock files
  or a service's own data, and none lost its result to one.
- **Measured by:** false-finish rate and pass rate (tasks `fix-median`,
  `slugify-trap`, `invoice-rounding`). On Harbor, the report's "Finish check"
  table sets the check's verdicts against the tests: in three runs on
  `deep-thinking` it sent back 3 of the 28 false successes it checked and 12 of
  the 241 passes (`docs/OWED.md`, "Finish check bounded"). `kodact-eval
  replay-check` asks the check again on those runs, to measure a change to it
  without running the agent (its first run is owed).

### 4. Tool design

- **Done:** precise errors, read-before-write, CRLF-safe Edit, parallel
  read-only batches, results returned in call order, and repair of invalid
  tool-call JSON (open-weight models' most common invalid call), and a tool
  call written as text (`<tool_call>…</tool_call>`, or a reply that is only
  the call's JSON) run as the call it is.
  With `edit.lineRanges` (off by default until measured), Edit can also name
  the lines to replace (`start_line`, `end_line`, and `anchor`, the text of
  the first line) instead of retyping them as `old_string`: a large
  replacement costs a few tokens of input and can't fail on whitespace. The
  anchor catches line numbers that moved since the model read them, before
  anything is written (task `rewrite-block`).
  Every built-in tool returns a structured result next to its text (LS and
  NotebookEdit were the last without one). A call that fails or finds
  nothing says the next step: a path that isn't there names the nearest
  directory that is and the close names in it (another case, extension or
  spelling); an empty Glob or Grep says what was searched, with which
  filter, and the usual cause (a pattern without `**`, a case-sensitive
  search, an unescaped regex character, an offset past the end); LS counts
  its entries; NotebookEdit lists the cell ids it has (task
  `near-miss-paths`).
  A shorter system prompt (`prompt.short`, off until measured) keeps harness
  facts, rules about the person's own work and the rules eval tasks show
  models need, each with its reason, in about a third of the length; it
  replaces the full one only if the quiet check and the suite show equal or
  better pass rate on a small and a large model (`KODACT_SHORT_PROMPT=0`
  against `=1`).
  Tool descriptions are tuned by measurement: `scripts/eval-descriptions.sh`
  runs the suite with and without a set of descriptions and prints the A/B
  table, and a description changes only when the table says so. The first
  pass (2026-11-11, `evals/baselines/2026-11-11-tool-descriptions/`: a small
  model, 7 tasks, 21 runs a side) tried a TodoWrite and a Glob text; the
  pass rate stayed at 81% and turns moved from 10.0 to 9.7, within noise, so
  neither was adopted. Each later pass is recorded the same way.
  A line that stands for text left out (`// ... rest of the code ...`) is
  not written over the code it stands for: Write over an existing file, Edit
  and MultiEdit refuse it once, naming the line, and take the same call
  again when the line is meant.
  With `edit.withoutRead` (off by default until measured), Edit changes a
  file never read when the call holds its exact text, inside the working
  directories: a line a search already showed is edited without a Read
  first, one model call fewer per small fix (task `edit-from-search`).
  A file a shell command printed whole (`cat pack.py`), in output still in
  the conversation, counts as read: on 2026-11-16 a deep-thinking model that
  read files with `cat` was refused an Edit or Write as "not read" or
  "modified since read" three times in 15 long-horizon runs, each a model
  call spent reading what it had just seen. A file printed in part, changed
  since, or whose output compaction cleared must still be read.
  A missing path also names a file with a close name elsewhere below the
  nearest directory that exists (the request named another folder or case),
  found in that pass.
  What a request names is read for the files it asks for, and a wrong guess
  costs a false "names files that don't exist" note, or files made where
  nobody wanted them. Named, not asked: a path of one part at the root (a
  route, `/health`), a name introduced as an example (`e.g.`, `for example`,
  `such as`), a name inside an archive the sentence names or in a git branch
  ("an index.html file from the main branch"), and what the person says they
  can or will do or the tests will do; `~/…` is the home
  folder's. A name that looks missing is looked for under the folders the
  request names and among the files the turn wrote first, and the note says
  where it was looked for. Replayed on the 89 requests of two runs
  (`KODACT_REPLAY_JOBS`, the `replay_jobs` test): the false names went. That
  real deliverables stay asked is checked for the everyday cases the unit
  tests and the task `named-not-files` cover (a suggested name, a file the
  tests read or run, a file to save a value in), not across the replay.
- **Measured by:** turns per task and invalid-call rate, and false
  missing-file notes.

### 5. Long-horizon execution

- **Done:**
  - nudges, **off until measured** (`nudges` in settings, `KODACT_NUDGES`;
    CLI.md, "Nudges"): a parse check after shell edits that break a file, a
    report of what the request names and isn't there, the request's own checks
    named by the verification loop, passing versions saved and reported (never
    restored). Tasks `rename-keyword`, `named-deliverables`, `rename-file`,
    `optimize-under-time`, `two-plan-scheduler`; each turns on only after its
    before/after shows it helps. First A/B (`evals/baselines/2026-11-12-nudges/`,
    a small model, 2 runs a side, 5 groups): one nudge given in 20 runs, none
    where nothing went wrong, so they stay out of the way; no effect could be
    measured, and none is on;
  - the pacing nudges were removed (2026-11-13): `progress` (a long stretch
    with nothing written or checked), `progressEarly`, `pace` (the steps left
    at the run's pace) and `backOff`. On a small model (5 runs a side) the
    pacing nudge spoke in 2 of 7 runs where it could, and the shorter runs with
    it on were not its doing; on Terminal-Bench (15 runs with it on) it spoke 3
    times: twice in runs that passed, on a task that passes about 4 times in 5
    without it, and once in a run that then failed. Its note was advice the
    model could give itself, not a fact it lacked (goal.md, rule 8). What
    counts as progress stays, for `adaptiveEffort`;
  - the task list (TodoWrite) survives compaction: it is re-attached to the
    summary and recorded as `system/todos`. It also survives resume: it is
    rebuilt from the last TodoWrite call or that record;
  - budget awareness: one reminder to wrap up when 3 model calls (of at least
    6) or 15% of the budget are left;
  - unattended runs (`--autonomous`, contract C21): no question tools, and a
    reminder to attempt before giving up. In the first Terminal-Bench subset,
    3 of 4 failures ended after 3 turns or fewer, without a real attempt;
  - unattended runs end with the Finish tool (KodAct's own form of Cline's
    `submit_and_exit`): a summary, and the model's `verified` claim. A lone
    call goes through the same end-of-turn checks as a reply (an unchecked
    change still gets its reminder, and the claim is then dropped); called
    with other tools it is refused. The result carries `finish` beside
    `verification`, and `kodact-eval` records `claimed_verified` and the share
    of runs that claimed verified while their check failed (tasks
    `finish-claim`, `finish-guess`). `verified` is asked for only when a
    check run after the last change would have failed had the work been
    wrong; a check that passes whatever was chosen verifies nothing, and the
    guess is named in the summary instead (7 of 8 pytorch-model-cli runs
    claimed it after such checks; the 3 that were scored failed). The claim
    lists the request's requirements, each with its evidence and `met`
    (Codex's goal audit); `verified` is false while one isn't met, and the
    first Finish of a turn that lists one, with more than the run's last
    fifth left, is answered with them (task `finish-unmet`). In the
    deep-thinking runs of 2026-11-16 and 17, 15 of 94 `verified` claims
    failed their tests, most after checks of something other than what the
    request states. A reply without the tool ends as before;
  - unattended finish checks (C21): a reply that announces a next step without
    a tool call, or ends with open todos, is sent back once or twice. In the
    quick-thinking run of 2026-10-09, gpt2-codegolf ended "success" on "Let me
    examine the context around those markers." with no file written;
  - unattended API retries (C21): a failed model call waits and tries again
    while the run has time. In the deep-thinking run of 2026-10-09, 7 of 10
    trials ended after 0 turns on HTTP 429, and 6 runs across the jobs ended on
    a connection lost mid-reply;
  - time awareness (`--max-time`): the limit is stated up front, one
    reminder comes when a fifth of the time is left, and the run stops at the
    limit with an error result (`stop_reason: "max_time"`), a call in flight
    included. Benchmark tasks have hard time limits; a run cut off mid-change
    scores nothing;
  - a `-p` run with its prompt given up front ends with its turn: about to
    end with todo items open, it is sent back once (not in a session with a
    person or a host, where stopping to ask is right);
  - resumable sessions, and unattended headless runs;
  - isolated sub-agents: `isolation: "worktree"` on a Task call runs the
    agent in its own git worktree (a copy of HEAD on a new branch under
    `.kodact/worktrees/`), so agents changing files in parallel can't
    overwrite each other or the session's tree. The result names the branch
    and directory when the agent changed something; an untouched copy is
    removed (task `parallel-plugins`);
  - both tools below are opt-in (`tools.notes`, `tools.checkpoint`): they add
    about 1,900 characters to every request, and in the first 79 measured
    runs models called Notes never and Checkpoint twice (docs/goal.md, point 9);
  - a notes file (the Notes tool): what the model writes there is given back
    after every compaction, whole within a twentieth of the model's window
    and otherwise its latest part with the way to read the rest, and is kept
    next to the transcript (`<session>.notes.md`), so a resumed session and
    the person have it (task `notes-across-compaction`);
  - checkpoints the model rolls back to itself (the Checkpoint tool): `save`
    before an approach that may fail, `restore` to put the files back as
    they were and remove the ones created since, instead of undoing changes
    one by one (task `abandon-approach`). In a git repository a checkpoint
    is the whole working tree (every file git does not ignore), kept under a
    ref of the session's own: it covers what shell commands changed, leaves
    the index and the branches alone, and a resumed session still has it.
    Outside a repository it covers the files changed with the edit tools,
    for the run of the session.
- **Measured by:** pass rate on multi-step tasks, and success after a resume.

## Priority order

1. `kodact-eval`: the task suite, the runner and A/B reports. **Done.** There
   are 40 validated tasks across the pillars, plus `validate`, `run` and
   `compare`. No measured baseline exists yet: the first `kodact-eval run` with
   a real API key sets it. How to record it, what to commit and how to read
   the A/B report: docs/BASELINE.md, "Recording the first real baseline"
   (its commands are checked against `kodact-eval` by a test).
2. Sub-agents (the Task tool, built-in Explore and Plan agents), to isolate
   context.
3. The verification loop. **Done**; language-server and formatter feedback are
   opt-in.
4. Recovery: Edit match suggestions, stuck-loop detection, `max_tokens`
   recovery. **Done.**
5. Budgets on tool output, and no repeated reads. **Done.**
6. A plan that survives compaction. **Done** (the task list and the notes
   file).
7. Parity features in order of use:
   - **Done:** MCP (stdio, HTTP and SSE client, `kodact mcp`, `kodact mcp
     serve`), web tools, plan mode and AskUserQuestion, skills, output styles.
   - **Mostly done:** slash commands, with one registry, goals (C18) and
     scheduled prompts (C19), and background subtasks (C20).
   - **Mostly done:** the terminal UI (docs/TUI.md): an inline viewport over
     the terminal's scrollback, dialogs, pickers, Ctrl+R, `@` completion
     and `@file` attachments in every mode, immediate commands mid-turn
     (TUI and stream-json),
     `/theme`, `/copy`, `/keybindings`, `/statusline`, `/terminal-setup`.
     Checked against mocks and in a pseudo-terminal; the real-terminal checks
     are in docs/CHECKLIST.md.
   - **Checks:** the real-API and real-terminal checks are one ordered run of
     55 (docs/CHECKLIST.md: print mode, interactive, special setups), set up
     by `scripts/check-setup.sh`; a test keeps every command in it valid.
     They haven't been run with a real key yet.
   - **Done since:** the editor-style screens (`/diff` viewer, `/context`
     grid, `/hooks` editor, `/agents` wizard), key rebinding
     (`keybindings.json`), `/color` and `/focus`. `/tui` and `/scroll-speed`
     are out (PARITY).
   - **Still to build:** nothing from the TUI list; see PARITY for smaller
     gaps. Earlier list, kept for reference: key rebinding, `/color`, `/focus`, `/tui`, `/scroll-speed`, and the
     editor-style dialogs (`/hooks`, `/agents` wizard, `/diff` viewer,
     `/context` grid).
8. Remaining flags and polish.
