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
| A prompt keeps the host's uuid (stored and echoed under it) | this commit | compatibility / host prompts shown once | none: a wire-protocol change with no model in the loop; covered by `e2e::a_retried_request_echoes_the_prompt_once` | the extension's code-server scenario 17 (prompt bubble shown once while the endpoint retries) | no model metric moves; no API key here |
| Checks on the agent's work (five proposals) | see `docs/VERIFICATION_COMPARISON.md` | verification / truthful finishes | `finish-*`, `verify-*` | `kodact-eval` before/after | no API key where written |
| Permissions: read-only commands and symlinked reads outside the working directories ask | see `docs/PREPRODUCTION_REPORT.md` (19, 20) | tool design / no unasked writes outside | none added | `kodact-eval` before/after on a permission-heavy set | no API key |
| Summary model (`compaction.model`) | see `docs/GOALS.md` | context / failed summaries per run | `summary-cutoff` | A/B on quick-thinking | no endpoint access here |
| Verdict reply limit (`judge-reasons-long`) | see `docs/GOALS.md` | verification / readable verdicts | `judge-reasons-long` | Terminal-Bench A/B | no Harbor machine here |
| Clock nudge (`nudges.clock`) | 50c0700, 65657a1 | long-horizon / tasks finished in time | `optimize-under-time` | ablation: on vs off, probe set, 3 attempts | no Harbor machine here |
| IDE hosts on the Agent SDK: host hooks (`hook_callback`), the SDK's launch flags, stream-json without `-p` | this commit | compatibility / IDE sessions that start and keep their guards | `ide-launch` | `kodact-eval run` on `ide-launch` before/after (before: the launch line fails to parse), then the KodAct VS Code extension's e2e run against this `kodact` | no API key here; the hook path needs a host, measured by the extension's run, not by `kodact-eval` |
| IDE controls: `get_settings`, `apply_flag_settings`, `update_settings`, `list_permission_rules` with `edit-permission-rules`, `mcp_set_servers` | this commit | compatibility / IDE controls that reach the session | `ide-saved-rule` | `kodact-eval run` on `ide-saved-rule` before/after. Not run: no API key in this container. The controls themselves are host requests that `kodact-eval` cannot send; the end-to-end tests drive them |
| `kodact sessions … --json`: history, rename, fork and subagent transcripts for an IDE | this commit | compatibility / IDE history that matches the CLI's | `ide-session-history` | `kodact-eval run` on `ide-session-history` before/after. Not run: no API key in this container. The subcommand reads and writes transcripts and makes no model call, so `kodact-eval` can't measure it; `e2e::sessions_json_round_trip` drives it on a real session |
| `KODACT_ENTRYPOINT` on rows and the user agent; `kodact doctor --json` with an MCP check | this commit | compatibility / an IDE that reports real health and tags its sessions | `ide-session-history` | Nothing for `kodact-eval` to measure: no model call changes. `e2e::entrypoint_tags_rows_and_user_agent` and `contract::doctor_json` drive both |
| Stop hooks that continue the turn with `additionalContext` (with `last_assistant_message` in the input), and HTTP hooks | this commit | verification / turns that end on an unchecked claim | `stop-hook-review` | `kodact-eval run` on `stop-hook-review` before/after (before: the hook's request is dropped and the turn ends without the check's output), then `test/cliGuardsE2E.spec.ts` in the KodAct VS Code extension against this `kodact` (10/11 pass here; the 11th waits for transcripts in the reference layout) | no API key here |
| Finish check bounded, outer time limit | 933e5dd, 0084bf9, 29da98a | verification / pass rate at equal wall time | `finish-*` | ablation: on vs off, probe set, 3 attempts | no Harbor machine here |
| Auto mode reads git past runners, quotes; asks before forced pushes, hard resets | 297e72d | tool design / no lost history in Auto | `auto-keeps-history` | `kodact-eval` before/after | no API key |
| Auto mode limited to the working directories; commands in their own session (`setsid`) | 0ab7e70 | tool design / no unasked writes outside | `auto-keeps-history` | `kodact-eval` before/after | no API key |
| A mode switch decides an open permission prompt | c8b1d5f | tool design / turns not stuck on a prompt | none (needs a person) | by hand in the TUI; no model effect expected | interactive only |
| A command's prompt answered at the terminal | 2dc003a | tool design / prompts end instead of timing out | `confirm-prompt` | `kodact-eval` before/after (headless path) | no API key |
| Install skills, plugins and MCP servers (`kodact skill`, `kodact plugin`, `kodact mcp search/install`) | this commit | compatibility / installed skills that reach and steer the model | `installed-skill` | `kodact-eval run` on `installed-skill`, 3 attempts; a before run needs the skill copied in by hand | no API key |
| Auto-compact decided on the endpoint's token count near the threshold; WebFetch says when it answered from part of a page | this commit | context management / compactions per task, prompt-too-long refusals | `chat-after-compaction`, `deliverable-after-compaction` | `kodact-eval run` before/after on the Messages API, 3 attempts | no API key |
| The model is told its window and reply limit, not its name | this commit | context management / deliverables written at small windows, compactions per task | `deliverable-small-window`, `chat-after-compaction` | `kodact-eval run` before/after, 3 attempts | no API key |
| Reply cap is the model's own (table, stated, else a quarter of the window), never a fixed 32,000; NVIDIA's refusal read | this commit | long-horizon execution / replies cut off by the cap, act reminders, cost per task | `encode-for-decoder`, `summary-cutoff` | `kodact-eval run` before/after on a reasoning model (deep-thinking, NVIDIA nemotron), 3 attempts | no API key for kodact-eval here; checked live on NVIDIA by hand |
| `requestParams` passes a server's own fields (NVIDIA `reasoning_budget`) | this commit | compatibility / cost and time per task on reasoning models with a budget | `request-params` | `kodact-eval run` on NVIDIA's endpoint with and without a `reasoning_budget`, 3 attempts | key pasted in chat only; checked live by hand (budget 200 cut the reasoning, as the API does directly) |
| SDK host hooks (`hook_callback`) and SDK MCP servers (`mcp_message`) | this commit | compatibility / SDK hosts (desktop app, VS Code extension) that work unchanged | none: a host protocol, not a model behaviour (the e2e tests drive it) | run the desktop app and the VS Code extension against this build with a host hook and an in-process MCP server | no API key, no host app here |
| `/mcp login` in a session | this commit | compatibility / remote MCP servers usable per task | `mcp-oauth` | same run as `kodact mcp login`; this one is interactive, so it is measured by hand in the TUI against a real OAuth server | no API key, no interactive OAuth server here |
| Notification hook fires (permission prompt, question, idle) | this commit | compatibility / hooks that run as configured | `notify-hook` | `kodact-eval run`, 1 attempt (harness behaviour; the model only has to try the rm) | no API key |
| Custom commands offered to the model through Skill | this commit | compatibility / project conventions followed per task | `custom-command` | `kodact-eval run` before/after, 3 attempts | no API key |
| Read sends only the PDF pages asked for | this commit | context management / input tokens and cost per task with long PDFs | `pdf-pages` | `kodact-eval run` before/after, 3 attempts; compare input tokens | no API key |
| `--json-schema` replies that don't fit are sent back (twice at most) | this commit | verification / runs with a usable structured output | `json-schema-retry` | `kodact-eval run` before/after, 3 attempts, on an OpenAI-compatible endpoint (one that ignores the schema) | no API key |
| `kodact mcp login`: OAuth sign-in for remote MCP servers | this commit | compatibility / remote MCP servers usable per task | `mcp-oauth` | `kodact-eval run` before/after, 3 attempts (setup signs in through a stand-in browser) | no API key |
| EnterWorktree / ExitWorktree move the session into a worktree and back | this commit | long-horizon execution / tasks done in a worktree without touching the checkout | `worktree-feature` | `kodact-eval run` before/after, 3 attempts | no API key |
| MCP tools run in Auto unless marked destructive | this commit | tool design / prompts per task in Auto with MCP servers | `mcp-in-auto` | `kodact-eval run` before/after, 3 attempts | no API key |
| Plan reads anywhere and the web without asking (credentials aside) | this commit | tool design / reads refused per task in Plan, plans that cite what they read | `plan-reads-outside` | `kodact-eval run` before/after, 3 attempts | no API key |
| Auto redefined (asks only before damage or what leaves the machine); Accept edits out of the TUI | this commit | tool design / prompts per task in Auto, tasks finished in Auto | `auto-scratch`, `deck-in-auto` | `kodact-eval run` before/after on both, 3 attempts | no API key |
| Probe set A/B of the current main against `a4cb8795` | — | all / TB2.1 pass@1 | `evals/harbor/probe-set.txt` | `evals/harbor/run.sh` in probe mode, 3 attempts | needs the user's Harbor machine |
| Reruns of `qemu-alpine-ssh` and `reshard-c4-data` | — | recovery / infrastructure losses not counted | TB2.1 tasks | Harbor, 3 attempts each | needs the user's Harbor machine |
| Effort for a model KodAct doesn't know (`modelLimits.<id>.effortLevels`, `KODACT_EFFORT_LEVELS`); output styles named `Explanatory` / `Learning` and `<plugin>:<name>` | this commit | compatibility / the effort chosen in an IDE reaching a custom endpoint | `effort-stated` | `kodact-eval run` on `effort-stated` before/after against an endpoint that serves a model outside the table (before: no `output_config.effort` on the request). Then the KodAct VS Code extension's code-server run, scenarios 7, 11, 14 and 21 | no API key here; `e2e::effort_reaches_a_model_kodact_does_not_know_when_its_levels_are_stated` drives the request |
| `--include-hook-events` emits hook events; `--disable-slash-commands` | this commit | compatibility / host and script parity | `hook-events`, `no-slash-commands` | `kodact-eval` before/after on these two tasks | no API key |
| `kodact config add` / `remove` for list settings | this commit | compatibility / settings edits that keep the file | `config-allow` | `kodact-eval` before/after | no API key |
| SSE MCP transport tested against a server | this commit | compatibility / older MCP servers work | `mcp-sse` | `kodact-eval` before/after | no API key |
| `doctor`: state dir, MCP programs, memory size | this commit | failure recovery / setup problems found before a session | `doctor-mcp` | `kodact-eval` before/after | no API key |
| TaskCreate / TaskUpdate / TaskList / TaskGet (`tools.tasks`) | this commit | long-horizon execution / no step of a multi-step task dropped | `task-tools` | `kodact-eval` before/after, and TodoWrite against the task tools on the same set | no API key |
| `kodact agents` | this commit | compatibility / seeing which sub-agents a project offers | `agents-list` | `kodact-eval` before/after | no API key |
| `--restricted` | this commit | tool design / runs that stay in their folder | `restricted-run` | `kodact-eval` before/after with `--restricted` | no API key |
| `--forward-subagent-text`, `--prompt-suggestions` | this and the two commits before | compatibility / host parity | none: they change only the stream a host reads, not the work; e2e tests cover them | a host session (the desktop app or editor extension) with each flag | no host here |
| `-n/--name`: terminal title, `--resume <name>` | this commit | long-horizon execution / getting back to the right session | none: it changes how a session is found, not the work in it; e2e and TUI tests cover it | resume by name in a real terminal and check the title | no terminal here |
| `/memory edit`, `/memory reload` | this commit | context management / project rules kept current | none: it changes how a person edits KODACT.md, not the model's work; the PTY test drives it | edit a memory file in a real terminal session | no API key |
| `/plugin add/update/remove` in a session | this commit | compatibility / plugins usable in the session that installed them | none: an installer, not a model behaviour (the PTY test drives it) | install a marketplace plugin from a running TUI session and use its command in the next message | no API key |
| WebSearch on OpenAI-compatible endpoints (Tavily, Brave, SearXNG, DuckDuckGo) | this commit | tool design / tasks that need facts from the web, on NVIDIA and gateway endpoints | `web-search` | `kodact-eval run` on an OpenAI-compatible endpoint before/after, 3 attempts, with and without a search key | no API key for a model here; the search itself checked live against DuckDuckGo |
| A command's `allowed-tools` and `model` hold for its turn | this commit | compatibility / commands written for the reference CLI that run without prompts | `command-grants` | `kodact-eval run`, 1 attempt (harness behaviour: the model only has to run the command's step) | no API key |
| `/terminal-setup install` (VS Code, Alacritty, tmux) | this commit | compatibility / multi-line prompts in the terminals people use | none: it edits a terminal's config, not the model's work; the PTY test drives it | run it in a real VS Code terminal (and Cursor) and press Shift+Enter | no desktop terminal here |

## Done

| Change | Commit | Result | Source |
| --- | --- | --- | --- |
