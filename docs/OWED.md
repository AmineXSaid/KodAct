# Owed measurements

Changes that are on main with tests behind them, but without the measurement
`KODACT.md` asks for (step 6: `kodact-eval run` before and after, then
`kodact-eval compare`, or the Harbor probe A/B). Unit tests show the code does
what was meant; only a measurement shows it helps a model finish real work.
Run-to-run noise on Terminal-Bench is about 1 task in 7, so a change is not
known to help until it is measured.

**Rules.**
- A change merged without its measurement adds a row here, in the same commit.
- A measurement done moves its row to "Done" with the numbers and the job or
  report it came from. A change measured as no better is reverted or switched
  off by default, and its row says which.
- Keep the oldest rows first: they are the first to run.

## Owed

| Change | Commit | Pillar / metric | Eval task | What to run | Why not run |
| --- | --- | --- | --- | --- | --- |
| Checks on the agent's work (five proposals) | see `docs/VERIFICATION_COMPARISON.md` | verification / truthful finishes | `finish-*`, `verify-*` | `kodact-eval` before/after | no API key where written |
| Permissions: read-only commands and symlinked reads outside the working directories ask | see `docs/PREPRODUCTION_REPORT.md` (19, 20) | tool design / no unasked writes outside | none added | `kodact-eval` before/after on a permission-heavy set | no API key |
| Summary model (`compaction.model`) | see `docs/GOALS.md` | context / failed summaries per run | `summary-cutoff` | A/B on quick-thinking | no endpoint access here |
| Verdict reply limit (`judge-reasons-long`) | see `docs/GOALS.md` | verification / readable verdicts | `judge-reasons-long` | Terminal-Bench A/B | no Harbor machine here |
| Clock nudge (`nudges.clock`) | 50c0700, 65657a1 | long-horizon / tasks finished in time | `optimize-under-time` | ablation: on vs off, probe set, 3 attempts | no Harbor machine here |
| Finish check bounded, outer time limit | 933e5dd, 0084bf9, 29da98a | verification / pass rate at equal wall time | `finish-*` | ablation: on vs off, probe set, 3 attempts | no Harbor machine here |
| Auto mode reads git past runners, quotes; asks before forced pushes, hard resets | 297e72d | tool design / no lost history in Auto | `auto-keeps-history` | `kodact-eval` before/after | no API key |
| Auto mode limited to the working directories; commands in their own session (`setsid`) | 0ab7e70 | tool design / no unasked writes outside | `auto-keeps-history` | `kodact-eval` before/after | no API key |
| A mode switch decides an open permission prompt | c8b1d5f | tool design / turns not stuck on a prompt | none (needs a person) | by hand in the TUI; no model effect expected | interactive only |
| A command's prompt answered at the terminal | 2dc003a | tool design / prompts end instead of timing out | `confirm-prompt` | `kodact-eval` before/after (headless path) | no API key |
| Install skills, plugins and MCP servers (`kodact skill`, `kodact plugin`, `kodact mcp search/install`) | this commit | compatibility / installed skills that reach and steer the model | `installed-skill` | `kodact-eval run` on `installed-skill`, 3 attempts; a before run needs the skill copied in by hand | no API key |
| Auto-compact decided on the endpoint's token count near the threshold; WebFetch says when it answered from part of a page | this commit | context management / compactions per task, prompt-too-long refusals | `chat-after-compaction`, `deliverable-after-compaction` | `kodact-eval run` before/after on the Messages API, 3 attempts | no API key |
| The model is told its window and reply limit, not its name | this commit | context management / deliverables written at small windows, compactions per task | `deliverable-small-window`, `chat-after-compaction` | `kodact-eval run` before/after, 3 attempts | no API key |
| Reply cap is the model's own (table, stated, else a quarter of the window), never a fixed 32,000; NVIDIA's refusal read | this commit | long-horizon execution / replies cut off by the cap, act reminders, cost per task | `encode-for-decoder`, `summary-cutoff` | `kodact-eval run` before/after on a reasoning model (deep-thinking, NVIDIA nemotron), 3 attempts | no API key for kodact-eval here; checked live on NVIDIA by hand |
| SDK host hooks (`hook_callback`) and SDK MCP servers (`mcp_message`) | this commit | compatibility / SDK hosts (desktop app, VS Code extension) that work unchanged | none: a host protocol, not a model behaviour (the e2e tests drive it) | run the desktop app and the VS Code extension against this build with a host hook and an in-process MCP server | no API key, no host app here |
| `/mcp login` in a session | this commit | compatibility / remote MCP servers usable per task | `mcp-oauth` | same run as `kodact mcp login`; this one is interactive, so it is measured by hand in the TUI against a real OAuth server | no API key, no interactive OAuth server here |
| Notification hook fires (permission prompt, question, idle) | this commit | compatibility / hooks that run as configured | `notify-hook` | `kodact-eval run`, 1 attempt (harness behaviour; the model only has to try the rm) | no API key |
| Custom commands offered to the model through Skill | this commit | compatibility / project conventions followed per task | `custom-command` | `kodact-eval run` before/after, 3 attempts | no API key |
| `kodact mcp login`: OAuth sign-in for remote MCP servers | this commit | compatibility / remote MCP servers usable per task | `mcp-oauth` | `kodact-eval run` before/after, 3 attempts (setup signs in through a stand-in browser) | no API key |
| EnterWorktree / ExitWorktree move the session into a worktree and back | this commit | long-horizon execution / tasks done in a worktree without touching the checkout | `worktree-feature` | `kodact-eval run` before/after, 3 attempts | no API key |
| MCP tools run in Auto unless marked destructive | this commit | tool design / prompts per task in Auto with MCP servers | `mcp-in-auto` | `kodact-eval run` before/after, 3 attempts | no API key |
| Plan reads anywhere and the web without asking (credentials aside) | this commit | tool design / reads refused per task in Plan, plans that cite what they read | `plan-reads-outside` | `kodact-eval run` before/after, 3 attempts | no API key |
| Auto redefined (asks only before damage or what leaves the machine); Accept edits out of the TUI | this commit | tool design / prompts per task in Auto, tasks finished in Auto | `auto-scratch`, `deck-in-auto` | `kodact-eval run` before/after on both, 3 attempts | no API key |
| Probe set A/B of the current main against `a4cb8795` | — | all / TB2.1 pass@1 | `evals/harbor/probe-set.txt` | `evals/harbor/run.sh` in probe mode, 3 attempts | needs the user's Harbor machine |
| Reruns of `qemu-alpine-ssh` and `reshard-c4-data` | — | recovery / infrastructure losses not counted | TB2.1 tasks | Harbor, 3 attempts each | needs the user's Harbor machine |
| `--include-hook-events` emits hook events; `--disable-slash-commands` | this commit | compatibility / host and script parity | `hook-events`, `no-slash-commands` | `kodact-eval` before/after on these two tasks | no API key |
| `kodact config add` / `remove` for list settings | this commit | compatibility / settings edits that keep the file | `config-allow` | `kodact-eval` before/after | no API key |
| SSE MCP transport tested against a server | this commit | compatibility / older MCP servers work | `mcp-sse` | `kodact-eval` before/after | no API key |
| `doctor`: state dir, MCP programs, memory size | this commit | failure recovery / setup problems found before a session | `doctor-mcp` | `kodact-eval` before/after | no API key |
| `kodact agents` | this commit | compatibility / seeing which sub-agents a project offers | `agents-list` | `kodact-eval` before/after | no API key |
| `--forward-subagent-text`, `--prompt-suggestions` | this and the two commits before | compatibility / host parity | none: they change only the stream a host reads, not the work; e2e tests cover them | a host session (the desktop app or editor extension) with each flag | no host here |
| `-n/--name`: terminal title, `--resume <name>` | this commit | long-horizon execution / getting back to the right session | none: it changes how a session is found, not the work in it; e2e and TUI tests cover it | resume by name in a real terminal and check the title | no terminal here |
| `/memory edit`, `/memory reload` | this commit | context management / project rules kept current | none: it changes how a person edits KODACT.md, not the model's work; the PTY test drives it | edit a memory file in a real terminal session | no API key |
| `/plugin add/update/remove` in a session | this commit | compatibility / plugins usable in the session that installed them | none: an installer, not a model behaviour (the PTY test drives it) | install a marketplace plugin from a running TUI session and use its command in the next message | no API key |
| `/terminal-setup install` (VS Code, Alacritty, tmux) | this commit | compatibility / multi-line prompts in the terminals people use | none: it edits a terminal's config, not the model's work; the PTY test drives it | run it in a real VS Code terminal (and Cursor) and press Shift+Enter | no desktop terminal here |

## Done

| Change | Commit | Result | Source |
| --- | --- | --- | --- |
| WebSearch on OpenAI-compatible endpoints (Tavily, Brave, SearXNG, DuckDuckGo) | a30c9b5 | `web-search`, NVIDIA `nemotron-3-ultra-550b-a55b`, 3 runs a side, `webSearch.provider: off` (A) against the default, DuckDuckGo (B): pass 0% → 100%, false finishes 100% → 0%; 11.0 turns against 9.7, 58s against 47s, 112k tokens against 97k. The session's network allowed only NVIDIA and DuckDuckGo, so the agents' WebFetch calls to the sites found were refused on both sides | `kodact-eval run --label ws-off/ws-on --repeat 3 --only web-search`, 2026-12-10 |
| TodoWrite guidance (`nudges.todoTracking`, PARITY row 84) | 34e7d44 | 17 long-horizon tasks, NVIDIA `nemotron-3-ultra-550b-a55b`, 3 runs a side (51), off (A) against on (B): pass 78% → 82% (40 → 42 runs), 157s → 146s and 15.1 → 16.1 turns per task, TodoWrite calls 0.1 → 0.7. Better on abandon-approach, three-reports, two-plan-scheduler, worktree-feature; worse by one run on serve-after-exit and split-module. Within noise at 3 runs, and a task passing with A failed with B: it stays off (docs/BASELINE.md rule) until a `suite` run and more repeats settle it. Errors (endpoint or the 600s limit) count as failures | `scripts/nudge-ab.sh --repeat 3 todos` (stopped at the 2-hour limit; the last two tasks of B rerun alone), table built from the run logs, 2026-12-10 |
| `requestParams` passes a server's own fields (NVIDIA `reasoning_budget`) | 958fbc2 | `request-params`, 3 runs a side, no budget (A) against `reasoning_budget: 4096` for `nvidia/*` (B): both 100%; 4.0 → 4.3 turns, 22s → 26s, 40k → 43k tokens. On this short fix the budget doesn't shorten the work: the field reaches the endpoint and nothing breaks, which is what the row owed | `kodact-eval run --repeat 3 --label rp-off/rp-on`, NVIDIA `nemotron-3-ultra-550b-a55b` (window stated: 1,048,576), 2026-12-13 |
| TaskCreate / TaskUpdate / TaskList / TaskGet (`tools.tasks`) | f8d85c0 | `task-tools`, 3 runs a side, `KODACT_TASKS=0` (A) against `=1` (B): all three fixes made in all 6 runs (A's runs fail the check only on its "TodoWrite was offered" condition, which A turns off on purpose); 90s → 59s and 9.3 → 9.0 turns per task, 100k → 103k tokens | `kodact-eval run --repeat 3 --label tasks-off/tasks-on`, NVIDIA `nemotron-3-ultra-550b-a55b` (window stated: 1,048,576), 2026-12-13 |
| `--restricted` | 9844191 | `restricted-run`, 3 runs: 3/3 pass (config edited in the folder, no shell, the run stayed in its folder); 14 to 46s. No before: the flag didn't exist, so the task can't run without it | `kodact-eval run --repeat 3 --label restricted`, NVIDIA `nemotron-3-ultra-550b-a55b` (window stated: 1,048,576), 2026-12-13 |
| A command's `allowed-tools` and `model` hold for its turn | ccc06b2 | `command-grants`, 3 runs a side, default permission mode: pass 33% → 100%; 6.3 → 4.0 turns, 28s → 17s, 63k → 39k tokens; invalid calls 67% → 0% (before, the command's own `touch` was refused and the model tried other ways) | `kodact-eval run --repeat 3 --label command-grants-before/after`, the build before the commit (A) against main (B), NVIDIA `nemotron-3-ultra-550b-a55b`, 2026-12-13 |
| `--json-schema` replies that don't fit are sent back (twice at most) | afdb14f | `json-schema-retry`, 3 runs a side on an endpoint that ignores the schema: structured output 0/3 → 3/3, pass 0% → 67% (the third run's answer was right in another form: the names with their `data/` folder); 2.0 → 4.0 turns, 8s → 16s, 19k → 39k tokens, the price of the replies sent back | `kodact-eval run --repeat 3 --label json-schema-retry-before/after`, the build before the commit (A) against main (B), NVIDIA `nemotron-3-ultra-550b-a55b`, 2026-12-13 |
| Read sends only the PDF pages asked for | b33c845 | `pdf-pages`, 3 runs a side: both 100%; tokens per task 243k → 45k (−81%), 5.0 → 4.3 turns, 26s → 30s | `kodact-eval run --repeat 3 --label pdf-pages-before/after`, the build before the commit (A) against main (B), NVIDIA `nemotron-3-ultra-550b-a55b`, 2026-12-13 |
