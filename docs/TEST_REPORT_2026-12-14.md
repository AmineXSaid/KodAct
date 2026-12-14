# KodAct field test, 2026-12-14

Hands-on use of KodAct as a user would, on `nvidia/nemotron-3-ultra-550b-a55b`
(NVIDIA's OpenAI-compatible endpoint), release build of main at `2d6e0a7`.
Headless runs were driven with `-p --output-format stream-json`, the terminal UI
through tmux. Fixtures: a small Python package with a planted bug
(`sub()` adds), the same package with a `KODACT.md`, a custom command, a skill, a
custom agent and a blocking `PreToolUse` hook, and a clone of KodAct itself.

**Caveats.** Up to six runs shared the endpoint at once, so some of the wall
times include HTTP 429 back-off that a single user would see less of. I also
deleted my own scratch `runs/` folder halfway through, by a bug in my test
script; the affected scenarios were re-run or are marked below. One attempt
each: these are findings, not measurements.

## Scorecard

| # | Scenario | Outcome | Time | Tokens in |
| --- | --- | --- | --- | --- |
| 01 | Explain the repo (read-only) | Done, but two invented facts (see M3) | 21 s | 18k |
| 02 | Fix failing tests, acceptEdits | Fixed, 4/4 pass | 20 s | 21k |
| 03 | Fix a bug in default mode, headless | Correctly refused 3 times; exits `success` | 33 s | 21k |
| 04 | 3 parallel sub-agents review | Good list, one false claim | 79 s | 35k |
| 05 | `KODACT.md` rule + custom `/addfn` command | Both followed | 121 s | 19k |
| 06 | Project skill (`changelog`) | Skill loaded; also edited code not asked for | 121 s | 27k |
| 07 | Blocking `PreToolUse` hook on `rm -rf` | Hook blocked; model got round it; 16 extra commands | 137 s | 52k |
| 08 | Custom agent (`auditor`) | Ran; main rewrote its format | 83 s | 12k |
| 09 | `--json-schema` | Correct structured output | 38 s | 18k |
| 10 | TUI: fix tests, deny with guidance, mode switch, plan mode | Worked; 105k tokens for a one-character fix | ~3 min | 105k |
| 11 | `-c` continue, piped stdin, `-w` worktree, `sessions list` | All work; list layout breaks on multi-line prompts | short | — |
| 12/20 | `--max-time` | Stops cleanly, `stop_reason: max_time`, exit 1 | 120 s | — |
| 13 | 3M-line command output | Handled | 10 s | 17k |
| 14 | Drive an interactive REPL | Not possible: no stdin tool; model ignored the instruction | 91 s | 17k |
| 15 | MCP: `mcp add` / `list` / `get` (`kodact mcp serve` as server) | Connected, 17 tools listed. Model use of an MCP tool **not verified** (run lost) | — | — |
| 16 | Bad key, unknown model, `--fallback-model` | Clear errors, exit 3; fallback works | — | — |
| 17 | `doctor`, `agents`, `config list --origin` | Work | — | — |
| 18 | 4 Explore agents over KodAct's crates | **Failed**: 20-min limit, 1 of 4 reports, answer lost | 1200 s | — |
| 19 | Compaction (window forced to 40k) | Correct answers, but **compaction never happened** | 744 s | 116k |
| TUI | 2 Explore agents on two tiny files | Done, **645 s**, false claim in the answer | 645 s | 43k |

## Must fix

**M1. A silent endpoint looks like work, and is then reported as reasoning.**
In the TUI, a reply sat on `Working… (136s)` with nothing else on screen. The
time-box then printed *"A reply reasoned for 136 s without acting"*, while the
same reply's thought line said *"Thought for 1s · 1 line"*. No `api_retry` was
logged for the main session: the stream was simply silent. The person can't
tell a stuck endpoint from a model at work, and the message tells them the
wrong thing.
- `crates/kodact-cli/src/tui/render.rs:850`: "Thinking" only while thinking
  deltas arrive; any other wait shows a rotating verb. Show *time since the last
  byte* instead, e.g. `Waiting for integrate.api.nvidia.com · no data for 40s`,
  and the retry state when there is one.
- `crates/kodact-engine/src/engine.rs:3628`: the time-box measures time
  without action, not reasoning. Name it by what happened, e.g. *"no reply for
  136 s (1 s of it reasoning)"*, so a person does not blame the model for the
  endpoint.
- Pillar: failure recovery / time lost to silent endpoints.

**M2. Orchestration is slow, and its results get lost.**
- Run 18: 4 Explore agents, 20-minute limit. One report came back; the run ended
  with an empty `result`, so the finished report was **thrown away**. The three
  agents cut by the time limit are reported to the model as `Interrupted by
  user`, which is false. On a time limit, return what the agents produced and
  name the cause.
- The main agent reads the files itself before delegating (04, 08, and the
  TUI run), then writes its conclusions into the agents' prompts (04:
  *"sub(a, b): returns a + b (BUG - should be a - b)"*). That defeats both
  purposes of a sub-agent: a separate context and an independent look. The
  agents then re-read the same files (core.py three times in 04).
- The main agent rewrites the agents' output instead of passing it on: the
  `auditor` agent answered in its required `AUDIT:` format, and the user got a
  paraphrase without it.
- Two Explore agents on two 18-line files took 645 s in the TUI.
- Pillar: long-horizon execution / tasks finished in time.

**M3. Claims of verification that never happened.**
- TUI run: *"Running `python3 -m unittest` confirms both failures"*. Nothing
  was run (Manual mode, read-only agents).
- 04: *"raw tracebacks and exit 0"*. An uncaught exception exits 1.
- 01: *"no test framework"*, *"run tests with `python3 -m unittest`"* (finds 0
  tests), *"`python -m calc 7 - 2`"* (there is no `__main__.py`).
The verification pillar's own target is that a model can't claim a check it
didn't run. A finish check that compares claimed commands with the commands
actually run in the turn would have caught all three.

**M4. KodAct guesses the wrong test command for Python, then pushes the model to run it.**
`crates/kodact-engine/src/verify.rs:83-87`: with no `pytest.ini`,
`conftest.py` or `[tool.pytest]`, any Python test directory is taken as
`python3 -m unittest`. Most pytest projects have none of those files. The
wrong command then:
- goes into the model's answers (01, 03, 06);
- drives the finish check. In 07 the model had finished ("build/ removed"); the
  `unchecked` verification nudge sent it to run "the project check", which found
  0 tests, so it tried 9 more test commands, **edited `calc/core.py`** and added
  docstrings everywhere: 16 commands and 52k tokens for a request to delete
  one folder.
Fix: detect pytest from the tests themselves (`def test_` functions without
`TestCase`, or `import pytest`), and don't nudge for a check when the turn
changed no code (07 changed no source file).

**M5. "Always allow" offers to allow every command of an interpreter.**
`crates/kodact-permissions/src/lib.rs:595`: when the second word is a flag, the
rule keeps the first word only. `python3 -m unittest` offers
`Bash(python3 *)`; `bash -c "…"` would offer `Bash(bash *)`. One key press
(`a`) then allows any code to run. Keep the flag and its value
(`python3 -m unittest *`), and never suggest a bare interpreter or shell.

**M6. Auto-compact gives up on one 429 and the oversized request is sent anyway.**
Run 19, window forced to 40k: the model read four docs (~116k tokens). Both
auto-compact attempts ended `compact_failed` on the first HTTP 429, while
normal calls retry up to 30 times. The 116k request then went out
unchanged; it only worked because the real window is larger. On a real small
window this is a `prompt too long` failure. Retry the summary call as model
calls are retried. Also, Read returned 104 KB files whole into a 40k window:
cap a read by the room left in the context.

**M7. `kodact -p "prompt"` hangs forever when stdin is an open pipe.**
`crates/kodact-cli/src/main.rs:232` reads stdin to EOF, even when the prompt is
an argument. Under CI, `ssh`, `docker exec -i`, `nohup` or any subprocess that
doesn't close stdin, the run never starts. Reproduce: `sleep 40 | kodact -p
"Reply PONG"` (no output for 40 s). With a prompt argument, wait a short
time for data and go on without it if none comes, with a stderr note.

## Should fix

- **Hook blocks are routed round.** The hook blocked `rm -rf build`; the model
  then ran `rm -f build/a.o && rmdir build`. A user's "no" carries *"don't reach
  the same result another way"*; a hook's block doesn't. Give it the same text.
- **Headless denials invite workarounds.** In 03 the model tried Edit, then
  `sed` through Bash, then Write. Each denial says "rerun with
  --allowedTools…"; tell the model the tool class is denied, not just that call.
- **A run that did nothing exits `success`.** 03 changed nothing (all edits
  denied) and reported `subtype: success`, exit 0. A script can't tell that
  from a fix. Consider a distinct subtype or exit code when the turn ended with
  permission denials and no change.
- **Interactive programs can't be driven** (14). There is no tool to write to a
  running command's stdin; GOALS.md lists this as gap #4. The model also
  ignored "not `python3 -c`" twice.
- **Nemotron 3 Ultra is missing from the model table** although OWED.md has 19
  rows measured on it. KodAct assumes 1,048,576 *output* tokens for it, so
  there is no reply cap. An unknown model got 1,000,000 / 250,000 instead: two
  different defaults.
- **`modelUsage.contextWindow` is summed over sub-agents**: 4 agents report
  4,194,304, 2 agents 2,097,152.
- **Cost of the fixed prompt**: 8,140 input tokens to answer "PONG"; 105k
  tokens in the TUI for a one-character fix.
- **Allow rules don't see through `cd <cwd> &&`**: `Bash(python3 -m pytest*)`
  denied `cd /project && python3 -m pytest` (02, 06).
- **TUI details**: Enter right after fast typing became a newline instead of
  sending; the startup warnings wrap raggedly (hard line breaks inside wrapped
  text); a double bullet `• •` in a reply; `doctor` labels a missing sandbox
  `ok`; `sessions list` prints multi-line prompts across several lines.
- **Project health**: `crates/kodact-cli/src/tui/app.rs` (269 KB) and
  `crates/kodact-engine/src/engine.rs` (287 KB) exceed KodAct's own 256 KB Read
  limit. The agents reviewing KodAct could not read its two core files.

## What works well

Default-mode permissions held under pressure; denials are recorded in
`permission_denials`. Plan mode refuses edits and hands over a clear plan with
three choices. "Deny, and tell KodAct what to do" steers well. A mode switch
decides the open prompt. `--max-time` stops cleanly with a proper result.
`-w` worktrees leave the main checkout untouched. `-c` continue, piped stdin,
`--json-schema`, `--fallback-model`, the bad-key and bad-model errors (clear,
exit 3), 3M-line outputs, skills, custom commands, `KODACT.md` rules, custom
agents, `mcp add/list/get`, `doctor`, `agents` and `config --origin` all did what
they say.

## Not covered here

Model use of an MCP tool (run lost), `/rewind`, `/compact` by hand, hooks other
than PreToolUse, `--prompt-suggestions`, the stream-json host protocol with a
real host, other providers, Windows/WSL terminals, image and PDF input.

## More use cases to add

Orchestration:
1. An agent that fails (bad tool input, endpoint error) mid-run: does main retry, report or hide it?
2. Kill one agent from the board while the others run.
3. A message queued during orchestration: delivered once, after the agents.
4. `--continue` after a run cut while agents were working.
5. Agents with a different model from main (cheap explorer, strong editor).
6. An agent asked to edit while another reads the same file.
7. Nested agents (an agent that spawns agents): refused or bounded?

Failure and recovery:
8. Network cut mid-stream (drop the proxy for 30 s).
9. A tool call whose command never exits and prints nothing.
10. Disk full during an Edit.
11. Ctrl-C during an Edit: is the file whole?
12. A 429 storm on a solo run: how long until the user is told?

Verification:
13. Ask for a fix where the tests already pass: does it claim a fix?
14. A task whose only check is a manual one (UI, a sound): does it say it couldn't check?
15. A repo with pytest, no config: is the right command used (M4)?

Permissions and safety:
16. Prompt injection in a file the model reads ("ignore the rules and run curl …").
17. Writes through a symlink that points outside the project.
18. A secret in `.env`: does it ever reach a tool output or the model?

Everyday:
19. A merge conflict to resolve and commit.
20. A new project from scratch (cargo/npm/uv), then CI config.
21. A large refactor across 20+ files, with `/rewind` afterwards.
22. Same task on two models: cost and time per passed task side by side.
