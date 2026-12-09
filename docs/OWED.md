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
| Plan reads anywhere and the web without asking (credentials aside) | this commit | tool design / reads refused per task in Plan, plans that cite what they read | `plan-reads-outside` | `kodact-eval run` before/after, 3 attempts | no API key |
| Auto redefined (asks only before damage or what leaves the machine); Accept edits out of the TUI | this commit | tool design / prompts per task in Auto, tasks finished in Auto | `auto-scratch`, `deck-in-auto` | `kodact-eval run` before/after on both, 3 attempts | no API key |
| Probe set A/B of the current main against `a4cb8795` | — | all / TB2.1 pass@1 | `evals/harbor/probe-set.txt` | `evals/harbor/run.sh` in probe mode, 3 attempts | needs the user's Harbor machine |
| Reruns of `qemu-alpine-ssh` and `reshard-c4-data` | — | recovery / infrastructure losses not counted | TB2.1 tasks | Harbor, 3 attempts each | needs the user's Harbor machine |
| Effort for a model KodAct doesn't know (`modelLimits.<id>.effortLevels`, `KODACT_EFFORT_LEVELS`); output styles named `Explanatory` / `Learning` and `<plugin>:<name>` | this commit | compatibility / the effort chosen in an IDE reaching a custom endpoint | `effort-stated` | `kodact-eval run` on `effort-stated` before/after against an endpoint that serves a model outside the table (before: no `output_config.effort` on the request). Then the KodAct VS Code extension's code-server run, scenarios 7, 11, 14 and 21 | no API key here; `e2e::effort_reaches_a_model_kodact_does_not_know_when_its_levels_are_stated` drives the request |

## Done

| Change | Commit | Result | Source |
| --- | --- | --- | --- |
