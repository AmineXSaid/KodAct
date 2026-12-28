# KodAct command-line contract

This document is a public interface. Changing documented syntax, exit
statuses, machine output or config precedence is a breaking change and needs
a note in `CHANGELOG.md`.

## Conventions

| Topic | Contract |
| --- | --- |
| Executable | `kodact` (and `kodact-eval` for evaluation) |
| Help and version | `kodact --help`, `kodact <command> --help`, `kodact help <command>`, `kodact --version`. They need no credentials, no network and no config, and print to stdout. |
| Option style | Descriptive long options, with short aliases only for frequent ones (`-p`, `-c`, `-r`, `-n`, `-q`, `-d`, `-v`, `-h`). `--` ends option parsing: `kodact -p -- "-v means?"` |
| Streams | **stdout** carries results only: the answer, a JSON document, an NDJSON stream, or `config` output. **stderr** carries diagnostics, warnings, progress and errors. |
| Machine output | `--output-format json` writes exactly one JSON document; `--output-format stream-json` writes NDJSON. Neither ever contains banners, colors or logs. |
| Color | Color is on when stdout and stderr are terminals and `TERM` isn't `dumb`. `NO_COLOR` (non-empty) turns it off, and `FORCE_COLOR` / `CLICOLOR_FORCE` turn it on. `--color auto\|always\|never` overrides all of these. Machine output is never colored. |
| Quiet and verbose | `-q/--quiet`: errors only on stderr. `--verbose`: adds informational diagnostics. Both affect stderr only, never stdout. `-d/--debug` and `--debug-file <path>` turn on debug logs. |
| No terminal UI | `--no-tui` (or `KODACT_TUI=0`): interactive mode uses the line-based prompt. |
| No input | `--no-input` (or `KODACT_NO_INPUT=1`): KodAct never waits for a person. Permission prompts are denied, and interactive mode refuses to start. The flag takes a value only with `=` (`--no-input=false`), so a prompt after it is the prompt. |
| Confirmations | KodAct has no `--yes`. Tool permissions are granted only by `--permission-mode`, `--allowedTools` or settings rules, never by a blanket yes. |
| Secrets | Values whose key looks secret (`*key*`, `*token*`, `*secret*`, `*password*`, `*auth*`, ...) and values that look like credentials (`sk-…`, `Bearer …`) are printed as `<redacted>` in `config` output and diagnostics. |

## Exit statuses

| Status | Meaning |
| --- | --- |
| `0` | Success. This includes a turn interrupted by an IDE host over the control channel. |
| `1` | The run failed: an API error, a tool or agent failure, or a prompt blocked by a hook. Also `config get` on a key that isn't set. |
| `2` | Usage error: an unknown flag, an invalid value, a missing prompt, or a command that needs a terminal (or input) and has none. |
| `3` | Configuration or credentials are missing or invalid: no API key, a key the endpoint refuses (HTTP 401 or 403, also mid-run), an invalid endpoint URL, a key helper that fails, an unreadable `--settings`, a session that doesn't exist, or an unknown model with a budget. Also `doctor` when it finds a problem. |
| `4` | A limit ended the run: `--max-turns` or `--max-budget-usd`. |
| `5` | Nothing was changed because a change the run needed was denied: a `-p` run with no host answering prompts, at least one denied call that wasn't read-only (nobody could approve it, a deny rule, or a hook blocked it), and no call that wasn't read-only ran (an edit, a command, an MCP tool). A denied read alone doesn't count. The result's `subtype` stays `success` for SDK hosts; `permission_denials` lists the calls, and in text mode stderr names them. |
| `130` | Interrupted by Ctrl-C (SIGINT). The current turn's result is still written. |
| `129`, `143` | Ended by SIGHUP or SIGTERM (128 plus the signal, as a shell reports it). With `-p`, the turn stops, the command it was running stops with it, and the result is written. The terminal UI closes as `/exit` does: the terminal is restored, the conversation is saved and the resume hint is printed. |

## Commands

### `kodact [prompt]`: interactive session

- **Purpose:** work with the agent in a project, in conversation.
- **Example:** `kodact "add a --dry-run flag to the export command"`
- **Input:** the optional first prompt, then what you type. Slash commands
  work here and in `-p` (see "Slash commands" below); `/exit` quits.
- **Needs a terminal on stdin.** Without one, or with `--no-input`, KodAct exits
  with status `2` and suggests `-p`.
- **Side effects:**
  - files change as the agent's tools allow;
  - a session transcript and file checkpoints are written to the state
    directory;
  - each prompt you send is added to `<state>/history.jsonl` (mode 0600),
    which Up and Down browse, per project directory.

**The terminal UI** opens when stdin and stdout are both terminals. Finished
output (your prompts, answers, tool calls) goes into the terminal's own
scrollback, so scrolling and search work as in any shell. A small region at
the bottom shows the answer being written, a spinner, dialogs, queued
messages, the input box, the `/` menu and a status line (permission mode,
model, context used, cost). Design and key table: `docs/TUI.md`.

| Key | Does |
| --- | --- |
| Enter | Send. While a turn runs, the message is queued and sent when it ends |
| Shift+Enter, Alt+Enter, Ctrl+J, `\` then Enter | New line |
| Esc | Interrupt the turn; close the menu; cancel a dialog. Twice on an empty prompt: `/rewind` |
| Ctrl+C | Clear the input; interrupt the turn; twice on an empty prompt: exit |
| Ctrl+D | Exit (empty prompt) |
| Shift+Tab | Cycle the permission mode: manual (`default`), auto, plan, dangerous (`bypassPermissions`). Auto does the job and asks only before damage (deletes, `sudo`, history rewrites, writes outside the project and the temp folder, reading credentials) or something leaving the machine (push, publish, uploads, `ssh`, remote `curl`, changes through `docker`/`kubectl`). MCP tools run in Auto, except one its server marks destructive (`destructiveHint`), which asks. Plan reads anything without asking (the project, the rest of the machine, the web through WebFetch, WebSearch or a `curl`/`wget` that only prints) and changes nothing; reading credentials still asks. `acceptEdits` is no longer in the cycle; `--permission-mode acceptEdits`, a host or a setting can still start a session in it |
| Up / Down | Move between lines; earlier prompts from the first or last line; move in menus and dialogs |
| Tab | Complete the highlighted command or `@` path |
| Ctrl+R | Search earlier prompts; Ctrl+R again for older ones, Esc to cancel |
| Ctrl+L | Redraw |
| PgUp / PgDn, Home / End | In a picker or question: move by ten rows, to the first or last. A list longer than the window scrolls around the selected row |
| Up (empty prompt, a message queued) | Take the newest queued message back into the input |

Control characters in what you type or paste (a tab, an escape) are drawn as
their pictures (`␉`, `␛`) and sent as they are: nothing typed, pasted or
printed is written to the terminal as a command to it.

`/model`, `/resume`, `/rewind`, `/output-style` and `/permissions` without
an argument open a picker (type to filter, Enter to choose). Each choice runs
the same command with its argument, as you could type it. Typing `@` and part
of a path lists matching project files.

**Key bindings.** `keybindings.json` in the config directory (`kodact config
paths` shows it; `$KODACT_HOME` when set) maps keys to actions:

```json
{"ctrl+s": "submit", "alt+r": "historySearch", "ctrl+g": "none"}
```

A key is modifiers (`ctrl`, `alt` or `meta`, `shift`) and a key name joined
by `+`: a character, `enter`, `tab`, `esc`, `backspace`, `delete`, `up`,
`down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `space`,
`f1`-`f12`. `"none"` unbinds a key. A bound key does what the action's
default key does, everywhere (dialogs and screens too); default keys keep
working unless they are bound to something else or to `"none"`. A bad entry
(unknown key or action, invalid JSON) is a warning at start and is skipped.
`/keybindings` (and `?`) show the keys in effect. The actions:

| Action | Default keys | Does |
| --- | --- | --- |
| `submit` | Enter | Send the prompt |
| `newline` | Shift+Enter, Alt+Enter, Ctrl+J | New line |
| `cancel` | Esc | Interrupt the turn; close a menu; cancel a dialog; twice: `/rewind` |
| `interrupt` | Ctrl+C | Clear the input; interrupt the turn; twice on an empty prompt: exit |
| `exit` | Ctrl+D | Exit (empty prompt) |
| `cycleMode` | Shift+Tab | Cycle the permission mode |
| `historySearch` | Ctrl+R | Search earlier prompts |
| `complete` | Tab | Complete a `/` command or an `@` path |
| `lineStart`, `lineEnd` | Ctrl+A / Home, Ctrl+E / End | Start, end of line |
| `deleteWord` | Ctrl+W, Alt+Backspace | Delete the word before the cursor |
| `killToStart`, `killToEnd` | Ctrl+U, Ctrl+K | Delete to the start, end of the line |
| `wordLeft`, `wordRight` | Alt+B / Ctrl+Left, Alt+F / Ctrl+Right | Word left, right |
| `redraw` | Ctrl+L | Redraw the screen |
| `toggleSidebar` | Ctrl+B | Show or hide the sidebar (full screen, 140+ columns) |
| `showKeys` | `?` | Show the shortcuts (empty prompt) |

When you leave, KodAct prints `Resume this conversation with: kodact --resume <id>`.

`-n/--name <name>` names the session (as `/rename` does later): the name shows
in the session list and the terminal title (`KodAct · <name>`), and
`kodact --resume <name>` finds the newest session of that name in this project,
ignoring case. A name no session has is an error, not a new session.

**The line REPL** (`--no-tui`, or `KODACT_TUI=0`, or when stdout isn't a
terminal) reads one line at a time and prints the conversation on stdout;
warnings go to stderr. Ctrl-C interrupts the current turn without killing
the process; `/exit` or end-of-file quits. It reads input only between
turns, so a command typed during a turn runs after it. In the terminal UI,
`/status`, `/usage`, `/tasks`, `/context`, `/mcp` and `/btw` answer at once,
even mid-turn.

**`@` mentions** (every mode: TUI, REPL, `-p`, stream-json). A prompt that
names `@path` (at the start, or after a space or `(`; `@"name with spaces.md"`
quoted; `~/` for the home directory, other paths from the working directory)
gets that file's contents attached, so the model needn't Read it. Your text
is kept as typed (history, `/rewind` and hooks see it so); the contents
follow in a separate system-reminder block, one `<file path="...">` each.
`@path#L3-5`, `@path#L3` and `@path:3` attach those lines, numbered.
A directory gets a listing (at most 200 entries, `.gitignore` respected).
Images, PDFs and binary files aren't inlined: a note tells the model to use
Read. Limits: 50,000 characters per file (the middle is cut), 10 files and
200,000 characters per message; what doesn't fit gets a note. An attachment
is a read: it follows Read's permission rules without prompting, so a file
outside the working directories or matched by an ask or deny rule isn't
attached (the note says why). Attached files count as read, so the model can
Edit them at once. A file name that isn't there (`@gone.txt`) gets a note saying
so; emails and other names (`@types/node`, `@alice`) are left alone. In
stream-json only a message that is a single text block is scanned. A
`/loop` prompt and each scheduled run of it are scanned too (each run reads
the files as they are then). Other slash commands and `!shell` lines aren't scanned (custom commands attach the
`@path`s in their own body).

### `kodact -p [prompt]`: print mode, for scripts and CI

- **Purpose:** run one task without supervision and print the result.
- **Examples:**
  - `kodact -p "explain src/main.rs"`
  - `git diff | kodact -p "review this"`
  - `kodact -p --output-format json --max-budget-usd 0.50 "fix the failing test"`
- **Input:** the prompt argument, piped stdin, or both. With both, stdin comes
  first, then the prompt.
- **Output, per `--output-format`:**
  - `text`: on success, the final answer on stdout; on failure, nothing on
    stdout and the error on stderr.
  - `json`: one result document (schema below), plus `exit_code`. If the run
    can't start, one error document instead.
  - `stream-json`: NDJSON. A `system/init` line, then `assistant`, `user` and
    `system` lines (plus `stream_event` lines with
    `--include-partial-messages`), and a `result` line after each turn.
    A sub-agent's messages carry its Task call's id in `parent_tool_use_id`:
    its tool calls and results always, its text and thinking only with
    `--forward-subagent-text` (or `KODACT_FORWARD_SUBAGENT_TEXT=1`). Each
    hook's `system/hook_started` and `system/hook_response` come with
    `--include-hook-events`.
    With `--prompt-suggestions` (and `--verbose`), each turn is followed by
    `{"type":"prompt_suggestion","suggestion":"run the tests",...}`: one
    short extra model call, with no tools, predicts the next prompt for a host
    to offer. None comes when the model sees no likely next step; its tokens
    aren't counted in the turn's `result`.
- **Structured output:** `--json-schema '<schema>'` asks for the final answer as
  JSON fitting the schema; it comes back in `structured_output`. A reply that
  isn't JSON (one fenced JSON block counts) or doesn't fit is sent back to the
  model with what's wrong, at most twice; then the run ends
  `error_max_structured_output_retries`.
- **Permissions:** tool calls that need approval are denied, and the model is
  told how to allow them (contract C1). They are listed in
  `result.permission_denials`. To allow them, use `--allowedTools`,
  `--permission-mode` or settings rules, or run shell commands in the
  sandbox (`--sandbox workspace-write`, below), where they need no approval.
- **Limits:**
  - `--max-turns N` caps model calls;
  - `--max-budget-usd X` caps spend; it fails closed when the model's pricing
    is unknown;
  - `--autonomous` (or `KODACT_AUTONOMOUS=1`) is for runs nobody watches. It
    removes the question, plan-approval and scheduling tools (Cron*,
    ScheduleWakeup: `/loop` and scheduled prompts need a run without
    `--autonomous`), tells the model to finish
    without asking, reminds it once to make a real attempt if it tries to
    end a turn without using any tool, and retries model calls that fail for a
    reason that passes (rate limit, overload, server error, lost connection)
    instead of ending the run (contract C21);
  - `--max-time T` (`900`, `15m`, `1h`) tells the model its time limit up
    front, warns it when a fifth of the time (at least a minute) is left and
    again, more firmly, in the last twelfth (at least 90 seconds), and
    stops the run at the limit: a model call or a tool in flight is cut, the
    work done so far stays in place, and the result is an error with
    `stop_reason: "max_time"` (KodAct extension; a script gets a result instead
    of an outside kill);
  - `--fallback-model M` switches models, for the turn, when the first can't serve
    it: overloaded, not found, or limited in a way a short wait doesn't lift (a
    rate limit waited out three times in a row, a `retry-after` over a minute,
    a spent quota).
- **Interrupting:** Ctrl-C stops the run; the result is written and the exit
  status is `130`. SIGTERM and SIGHUP do the same with `143` and `129`, and
  force the exit after 5 seconds. Under `nohup`, SIGHUP stays ignored.
- **Worktree:** `-w/--worktree [name]` runs the session in
  `.kodact/worktrees/<name>`, on a new branch `kodact/<name>` (the name is
  generated when left out). The worktree is kept afterwards, and the main
  checkout is untouched. Mid-session, the model can do the same with the
  `EnterWorktree` tool (when asked to work in a worktree): the session moves
  there when that step ends and the task goes on in the same prompt.
  `ExitWorktree` moves it back, keeping the worktree (`action: "keep"`) or
  removing it and its branch (`"remove"`, which refuses while they hold
  uncommitted changes or unmerged commits unless `discard_changes` is true).
  They are offered only inside a git repository, and not to sub-agents,
  background subtasks or `--autonomous` runs.
- **Web:**
  - `WebFetch` answers its `prompt` from the page with the small model
    (`smallFastModel` setting), so whole pages stay out of the context. The
    small model reads the first 100,000 characters; for a longer page the
    answer says so and where the whole page is saved, to Grep for what it
    lacks.
    Without a `prompt` it returns the page itself (cut when long, and saved in
    full to a file), for exact text such as code or flags. A failed fetch
    quotes the start of the error page; a URL without a scheme is taken as
    https (http for localhost or a loopback address). A page is read in the
    encoding it names; one that JavaScript builds has no text, and the answer
    says so.
  - `WebSearch` uses the provider's web-search server tool on the Messages API.
    On an OpenAI-compatible endpoint, which has none, KodAct runs the search
    itself and gives the model the results as a list (title, URL, snippet),
    with no model call in between. It uses the SearXNG instance at
    `webSearch.url` when that is set, else Tavily with
    `KODACT_TAVILY_API_KEY`, else Brave with `KODACT_BRAVE_API_KEY`, else
    DuckDuckGo, which needs no key but may refuse automated queries (the
    error then says what to set). The setting `webSearch.provider`
    (`tavily`, `brave`, `searxng`, `duckduckgo`, `off`, or `server` on the
    Messages API) picks one; `webSearch.url` is then that engine's address.
    `allowed_domains` and `blocked_domains` hold for every engine, written as
    `docs.rs`, `https://docs.rs/`, `*.docs.rs` or `docs.rs/tokio` (one section).
  - Both need permission. Allow sites with rules like
    `WebFetch(domain:docs.rs)`.

### `kodact -p --input-format stream-json --output-format stream-json`: IDE host protocol

- **Purpose:** let an editor or other program drive KodAct.
- **Input:** NDJSON on stdin:
  - `user` messages;
  - `control_request` messages: `initialize`, `interrupt`,
    `set_permission_mode`, `set_model`, `set_max_thinking_tokens`,
    `mcp_status`, `mcp_reconnect` (`serverName`), `mcp_toggle`
    (`serverName`, `enabled`), `rewind_files`, `stop_task`.
    `stop_task` stops one Task agent (`task_id`: its Task call's
    `tool_use_id`) or all of them (`all: true`) and answers
    `{"stopped": n}`; the turn goes on, and the model gets each agent's
    result beginning `Stopped by user`. An unknown id is answered with the
    error `No running agent <id>`. `set_permission_mode` to
    `bypassPermissions` needs `--allow-dangerously-skip-permissions` (or a
    launch in that mode) and is refused when managed settings disable it;
  - `control_response` answers to KodAct's `can_use_tool`, `hook_callback`
    and `mcp_message` requests.
- **Hooks in the host:** `initialize` may carry `hooks`, shaped
  `{"PreToolUse": [{"matcher": "Bash", "hookCallbackIds": ["hook_0"],
  "timeout": 30}]}`. When one matches, KodAct sends `hook_callback`
  (`callback_id`, the hook's `input`, `tool_use_id`) and reads the answer as
  a command hook's JSON output (`decision`, `hookSpecificOutput`,
  `continue`...). They run beside the settings' hooks and last the session,
  across `/clear` and `/resume`.
- **MCP servers in the host:** `--mcp-config` entries
  `{"type": "sdk", "name": "calc"}` run inside the host. KodAct sends each
  JSON-RPC message as `mcp_message` (`server_name`, `message`); the answer
  is `{"mcp_response": <the server's reply>}`. They connect once the host is
  reading, and the first prompt waits for them (a minute at most).
- **Output:** NDJSON on stdout, as in print mode, plus `control_request` and
  `control_response` lines.
- **Permission prompts** go to the host when
  `--permission-prompt-tool stdio` is given, or by default. With
  `--permission-prompts none` or `--no-input` they are denied.
- **Ends** at end-of-file on stdin. `--replay-user-messages` echoes each user
  message with the uuid it was stored under; `rewind_files` takes that uuid.
- **Immediate commands:** a `user` message that is one of `/status`,
  `/usage` (`/cost`, `/stats`), `/tasks`, `/context`, `/mcp`, `/btw` (one
  text block) is answered at once, even while a turn runs, and never queues
  behind it. The answer is a `result` line with `num_turns: 0`, the current
  `session_id` and `"immediate": true`; the running turn's own result comes
  later without that field. `/btw`'s cost and `/mcp`'s effect on the system
  prompt and `system/init` are applied when the turn ends.

### `kodact doctor [--probe]`

Checks the local setup:
- settings files;
- `provider`: the Messages API or an OpenAI-compatible endpoint, and what chose it;
- `endpoint`: the URL and the variable or settings file it came from;
- `variables`: any `KODACT_*` number or switch whose value can't be read, so counts
  for nothing;
- `endpoints`: each endpoint named in `endpoints`, its URL, its key and what is
  wrong with its entry;
- `credentials`: which variable or helper supplies the key and how it is sent,
  masked to its last four characters; a key set for the other provider is
  named as the likely mistake;
- git, and the shell commands will run in;
- the sandbox, and the config directory;
- `state dir`: fails when it can't be written, since sessions, history and
  checkpoints are saved there;
- `mcp`: the servers a session here would start, `.mcp.json` servers waiting
  for approval, and fails on a stdio server whose program isn't installed (no
  server is started);
- `memory`: the memory files a session here loads and roughly how many tokens
  they add to every request.

Prints one line per check to stdout. Exits `0` when everything passes and `3`
when anything fails. Without `--probe` it makes no network calls and runs no
key helper. `--probe` adds one authenticated request that changes nothing
(the endpoint's model list), running the key helper first if there is one, to
check that the URL and key work. Each named endpoint is asked the same with its own key.

### Several endpoints

`endpoints` in your own settings names every endpoint your models are on, as
many as you have, so `/model` (and `--model`, a sub-agent's model,
`compaction.model`) switches between models on different gateways, providers
and local servers in one session:

```json
"endpoints": {
  "work":   {"type": "openai", "baseUrl": "https://llm-proxy.example.com", "apiKeyEnv": "WORK_KEY", "models": ["kgpt-*"]},
  "google": {"type": "gemini", "apiKeyEnv": "GEMINI_KEY", "models": ["gemini-*"]},
  "local":  {"type": "openai", "baseUrl": "http://localhost:8000/v1"}
}
```

| Field | |
| --- | --- |
| `type` | `openai` (OpenAI-compatible, the default), `gemini` or `messages` |
| `baseUrl` | needed for `openai`; Gemini's and the Messages API's have defaults |
| `apiKeyEnv` | the variable that holds the key, read from the environment or the `env` block of your own settings. The key itself is never written in `endpoints` |
| `apiKeyHelper` | instead: a command that prints the key (see "Keys that expire") |
| `authHeader` | as `openai.authHeader` / `gemini.authHeader`; for `messages`, `bearer` sends the key as `Authorization: Bearer` |
| `models` | model ids or `*` patterns this endpoint serves |

A field that isn't one of these, an address that isn't one, or a key pasted where a
variable's name goes is reported at start (the key itself is never shown), and an error
from an endpoint names that endpoint's own settings.

**Keys that expire.** A helper (`apiKeyHelper`, `openai.apiKeyHelper`,
`gemini.apiKeyHelper`, or an endpoint's own) may print a token that lasts an hour. When
the endpoint refuses it (401), the command runs again and the request goes once more
with what it prints. At start it has two minutes, enough to type a passphrase; later it
runs without the terminal and has 30 seconds.

**Redirects.** A redirect is followed only on the same host. One to another host, from
an endpoint, an HTTP MCP server or an HTTP hook, is an error that names the address:
the key and the conversation would go along.

Each request goes to, in this order:
1. the endpoint its id names: `/model work/kgpt-reasoning-text` sends
   `kgpt-reasoning-text` to `work` (an id whose first part names no endpoint,
   as OpenRouter's `openai/gpt-4o`, is left whole). The name may be in any case when
   nothing else has the id;
2. the first endpoint whose `models` match;
3. the first endpoint whose model list has it (asked once, the first time a
   model is matched by nothing above);
4. the default endpoint: the one your variables and settings choose for a
   single endpoint (above), called `default`, or `defaultEndpoint` (a name),
   or else the first.

- `kodact setup` adds one without editing the file: with an endpoint already set
  up (in your settings or your shell), it asks first whether to replace it or add
  another beside it, and the new one's name. `kodact setup --add <name>` skips
  the question (for scripts). Adding: the same
  wizard (provider, URL, key, model) saves it as `endpoints.<name>`, its key in
  your settings' `env` block as `KODACT_ENDPOINT_<NAME>_KEY` (named by
  `apiKeyEnv`), and the model chosen as one it serves. Your default endpoint and
  model stay as they are. Plain `kodact setup` says which `KODACT_*` variables
  in your shell (a `~/.kodact-env`, `~/.bashrc`) win over what it just saved,
  by name: a variable is used before the settings.
- The endpoint you already had stays: `endpoints` adds to it. Without one,
  the named endpoints are enough to start.
- `/model` lists every endpoint's models; an id an earlier endpoint already
  lists is shown as `name/id`. In the terminal UI's picker they are grouped by endpoint,
  each with its endpoint's name (the default one by its host); typing a name
  filters to that endpoint's models. `/status` names the endpoint the current model
  goes to.
- Each endpoint has its own concurrency limit (`maxConcurrentRequests`): a
  gateway that answers 429 slows only the models it serves.
- An endpoint that can't be used (no `baseUrl`, its key variable unset) is
  left out with a warning, and its models go to the others.
- Only your own settings (user, `.kodact/settings.local.json`, `--settings`,
  managed) can name endpoints or `defaultEndpoint`: in a project's shared
  `.kodact/settings.json` they are ignored with a warning, or a repository
  could send your key to its own server.

### Which key goes where

| Endpoint | Chosen by | Key | Sent as |
| --- | --- | --- | --- |
| OpenAI-compatible | `KODACT_OPENAI_BASE_URL`, else `openai.baseUrl` | `KODACT_OPENAI_API_KEY`, else `openai.apiKeyHelper` | `Authorization: Bearer`; `openai.authHeader` (or `KODACT_OPENAI_AUTH_HEADER`) names another header to send the key in, as Azure OpenAI's `api-key` or a gateway's `x-api-key` |
| Gemini API | `KODACT_GEMINI_BASE_URL`, else `gemini.baseUrl`, else `KODACT_GEMINI_API_KEY` alone (Google AI Studio, when no Messages key is set) | `KODACT_GEMINI_API_KEY`, else `gemini.apiKeyHelper` | `x-goog-api-key` for Google AI Studio, `Authorization: Bearer` for Vertex AI, both for other hosts; `gemini.authHeader` (or `KODACT_GEMINI_AUTH_HEADER`) chooses: `x-goog-api-key`, `bearer`, `both` |
| Messages API | `KODACT_BASE_URL`, else `baseUrl`, else the default host | `KODACT_API_KEY` and/or `KODACT_AUTH_TOKEN`, else `apiKeyHelper` | `x-api-key` / `Authorization: Bearer` |

- Each `KODACT_*` variable above is read from the environment, else from the
  `env` block of your own settings (`settings.json` in the config folder, or a
  project's `.kodact/settings.local.json`), which is where `kodact`'s setup
  saves the endpoint you choose. A project's shared `.kodact/settings.json`
  can't set them: its `env` block only reaches tools, and KodAct says so. A
  settings file an earlier setup wrote, with `OPENAI_BASE_URL`,
  `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `GEMINI_API_KEY` in its `env`
  block, still works.
- A key is never sent to the other kind of endpoint. With an OpenAI-compatible
  endpoint and only `KODACT_API_KEY` set, KodAct warns at startup, and a 401
  names `KODACT_OPENAI_API_KEY`.
- The effort (`--effort`, `effortLevel`, `/effort`) reaches an OpenAI-compatible
  endpoint as `reasoning_effort`, for any model, the ones KodAct has no entry
  for included: `low`, `medium` and `high` as they are, `xhigh` and `max` as
  `high` (the highest level every such endpoint takes). Gemini models get
  their own levels. With no effort set, none is sent and the model reasons as
  its endpoint decides. An endpoint that refuses the level and says which it
  takes ("must be low, high, xhigh, max, or an integer within [1, 100] in
  chat_template_kwargs") gets the closest one instead, remembered for the
  model: a level it takes as it is; else, on a number scale, the matching
  point (`medium` is the middle); else the closest level below, or the lowest
  above. A level that switches thinking off (`none`) is never picked for you.
  One that refuses it without saying gets the request again without it, and
  KodAct stops sending it to that model. A
  gateway may also take it and ignore it: compare a reply's output tokens or
  time with and without `--effort low` to see whether yours honors it.
- `requestParams` adds a server's own request fields, the ones KodAct doesn't
  know, to every request for a model to an OpenAI-compatible endpoint:
  NVIDIA's `reasoning_budget` (a hard cap on reasoning tokens), vLLM's
  `chat_template_kwargs`, `top_p`, `repetition_penalty`…
  ```json
  {"requestParams": {
    "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning": {"reasoning_budget": 16384},
    "nvidia/*": {"top_p": 0.95},
    "*": {"seed": 7}
  }}
  ```
  Keys are a model id, a prefix pattern (`nvidia/*`) or `*`. Every match
  applies, the most specific last, so it wins. The fields go on over what
  KodAct set (`temperature`, `reasoning_effort`, `max_tokens`); an object merges
  field by field; `null` removes a field KodAct sends. `model`, `messages`,
  `tools`, `stream` and `stream_options` can't be set (a warning says so). A
  field the endpoint refuses is taken out of the retry like any refused
  field. A budget set too low cuts the reasoning short and can make the answer
  wrong.
- The OpenAI-compatible endpoint may need no key (a local server): KodAct
  starts without one, silently for `localhost` and private addresses, with a
  warning otherwise. The Messages API always needs one.
- The Gemini endpoint's URL ends at the API version: Google AI Studio's is
  `https://generativelanguage.googleapis.com/v1beta` (the default); Vertex
  AI's is `https://<location>-aiplatform.googleapis.com/v1/projects/<project>/locations/<location>/publishers/google`,
  with `gemini.apiKeyHelper` set to `gcloud auth print-access-token`. KodAct
  adds `/models/<model>:streamGenerateContent`. Gemini 3 and later get
  effort as their thinking level, 2.5 as a thinking budget; each tool call's
  thought signature goes back on that call.
- Values wrapped in quotes (what `set X="..."` leaves in cmd.exe) are
  unquoted, with a warning. A key with spaces or control characters, or a URL
  that isn't `http(s)://`, stops startup with exit `3`.
- `baseUrl`, `openai.baseUrl`, `gemini.baseUrl`, `apiKeyHelper`,
  `openai.apiKeyHelper` and `gemini.apiKeyHelper` are
  read from your user, local, `--settings` and managed settings only. In a
  project's checked-in `.kodact/settings.json` they are ignored with a warning:
  a repository can't choose where your key goes or run a command for it.
- A key helper must print the key and nothing else on one line; any failure
  (exit status, stderr, empty or extra output) is reported and stops startup.

### `kodact config list [--origin] | get <key> | set | add | remove | paths`

- **`list`:** the merged settings as JSON, with secrets redacted.
- **`list --origin`:** for each top-level key, its value, its source layer and
  its file.
- **`get <key>`:** takes a dotted key (`permissions.defaultMode`) or a JSON
  pointer. It prints strings raw and other values as JSON, and exits `1` when
  the key isn't set.
- **`set <key> <value> [--scope user|project|local]`:** writes one setting.
  The value is read as JSON when it parses (`true`, `42`, `["Read"]`), else as
  a string.
- **`add <key> <value>... [--scope ...]`:** appends to a list setting
  (`permissions.allow`, say), skipping values already there.
- **`remove <key> <value>... [--scope ...]`:** takes values out of a list
  setting. Exits `3` when none of them were there, or when the key isn't a
  list.
- **`paths`:** the config, state and cache directories, and the settings files
  that were read.

`set`, `add` and `remove` write only the file of the scope given (`user` by
default) and keep its other keys. The output goes to stdout.

`set` and `add` refuse a value the setting can't take (`model 5`, an unknown
permission mode, a rule without its closing parenthesis) and leave the file as it
was; a rule for a tool that doesn't exist (`Bsah`) is saved with a warning.

### `--restricted`: for evaluation harnesses

A run that can't step outside its folder or run code:
- Bash, BashOutput, KillShell and WebFetch are not offered, unless `--tools`
  names them;
- file tools never reach outside the working directories (the folder and
  `--add-dir`), whatever the permission mode or rules say;
- only managed settings and `--settings` are read, so the repository's own
  settings (its hooks, rules and permission mode) don't apply, and only
  `--mcp-config` servers start;
- skills' and commands' ``!`command` `` lines don't run;
- bypassPermissions (`--permission-mode` or `--dangerously-skip-permissions`)
  is refused with exit `2`.

### `kodact agents [--json]`

Lists the sub-agents a session in this folder can use, grouped as project
agents (`.kodact/agents`, `.claude/agents` and plugins), yours and built-in,
with each one's model when it sets one and the first line of its description.
An agent of the same name in a later group replaces the earlier one, as in a
session. A file that doesn't parse is named on stderr. `--json` prints name,
description, source, model and tools for each.

### `kodact mcp ...`: MCP servers

| Command | Does |
| --- | --- |
| `kodact mcp add [-s local\|project\|user] [-t stdio\|http\|sse] [-e K=V]... [-H "K: V"]... <name> <command-or-url> [-- args...]` | Saves a server. `local` writes `.kodact/settings.local.json` (private), `project` writes `.mcp.json` (shared) and `user` writes `<config>/settings.json` |
| `kodact mcp add-json [-s scope] <name> '<json>'` | The same, from a JSON config |
| `kodact mcp remove [-s scope] <name>` | Removes it (from every scope when none is given). Exits 1 if it was not found |
| `kodact mcp list` | Starts each server and reports `connected, N tools`, `failed: <why>` or `needs approval`. Exits 1 if any failed |
| `kodact mcp get <name>` | Config (secret values hidden), status, server info and tools |
| `kodact mcp login <name> [--client-id ID] [--callback-port N] [--no-browser]` | Signs in to an http server that uses OAuth. KodAct finds the authorization server from the server's 401, registers itself unless `--client-id` is given, and opens the browser (`$BROWSER` first). `--no-browser` prints the URL instead. The code comes back on a 127.0.0.1 callback (PKCE). Tokens are saved in `<config>/mcp-oauth.json` (mode 0600), sent on every request, and refreshed when they expire or the server refuses them. A configured `Authorization` header wins. While no sign-in is saved, the server's status says to run this. In a session, `/mcp login <name>` does the same: the URL shows at once, and the server reconnects with its tools once you've signed in |
| `kodact mcp logout <name>` | Forgets the tokens saved for a server; `/mcp logout <name>` does the same in a session |
| `kodact mcp approve <name>` / `--all` | Trusts servers from this project's `.mcp.json` (local settings) |
| `kodact mcp serve` | KodAct's built-in tools as an MCP server on stdio |
| `kodact mcp search <words>` | Searches the MCP registry (`KODACT_MCP_REGISTRY_URL`, else registry.modelcontextprotocol.io): each server's name, version, description and how it runs (hosted, npm, PyPI, container) |
| `kodact mcp install <registry-name> [--as name] [-s scope] [-e K=V]... [-H "K: V"]... [--package] [--yes]` | Adds a registry server: its hosted endpoint, else (or with `--package`) its npm (`npx`), PyPI (`uvx`) or container (`docker run`) package. Shows what will run and asks first (`--yes` without a terminal). A required value you don't pass with `-e`/`-H` is saved as `${NAME}`, read from your environment when the server starts, so no secret is typed or saved; an optional one is left out |

A server's entry may say `"disabled": true` (or `"enabled": false`): it isn't started, and
`/mcp enable <server>` starts it for the session. An HTTP server that ends its session, as
one does when it restarts, gets a new one, and the call that met it is sent again.

### `kodact skill ...` and `kodact plugin ...`: install from a repository

| Command | Does |
| --- | --- |
| `kodact skill add <source> [--skill name]... [--all] [-s user\|project] [--yes] [--force]` | Installs skills. `<source>` is `owner/repo[/path][@ref]` (GitHub), a git URL, a GitHub link to a folder (`.../tree/<ref>/<path>`) or file, or a local folder. Every `SKILL.md` folder under it is offered; with several, name them with `--skill` or take `--all`. Shows each skill's files, the scripts among them and the tools it may use without asking, and asks first (`--yes` without a terminal). `user` installs to `<config>/skills`, `project` to `.kodact/skills` |
| `kodact skill list` | Installed skills, by scope, with the repository and commit each came from (or "added by hand") |
| `kodact skill update [name] [-s scope] [--yes] [--force]` | Fetches each installed skill's source again; when its commit moved, lists the files that changed (and for a plugin the hooks and MCP servers it brings), and those you changed yourself since the install, and asks before replacing it. With `--yes` a skill you changed is left as it was (exit code not 0); `--force` replaces it |
| `kodact skill remove <name> [-s scope] [--force]` | Removes a skill `skill add` installed; one added by hand needs `--force` |
| `kodact plugin add <source> [--plugin name]... [--all] [-s user\|project] [--yes] [--force]` | Installs plugins from a marketplace (`.claude-plugin/marketplace.json` or `.kodact-plugin/marketplace.json`: pick with `--plugin`) or a plugin folder. Shows each plugin's commands, agents, skills, hooks (they run on their own) and MCP servers (what each runs), and asks first. An entry that describes its plugin itself (`strict: false`) gets only the skills, commands and agents it lists. Installs to `<config>/plugins/<name>` or `.kodact/plugins/<name>` and adds it to that scope's `pluginDirs` |
| `kodact plugin list` / `update [name]` / `remove <name>` | As for skills; `remove` also takes it out of `pluginDirs` |

A repository is cloned at one commit (`git` is needed); the commit and source are recorded
in `.kodact-source.json` beside what was installed. Links in a source are not copied.

**Config shapes:**
- `{"command": "...", "args": [...], "env": {...}}`
- `{"type": "http", "url": "...", "headers": {...}}`
- `{"type": "sse", "url": "..."}`

Values may use `${VAR}` and `${VAR:-default}`.

**In a session:**
- `--mcp-config <file-or-json>...` adds servers, and `--strict-mcp-config`
  uses only those.
- Server tools appear as `mcp__<server>__<tool>`, and are allowed with rules
  like `mcp__github` or `mcp__github__create_issue`.
- `system/init` lists each server's status.

### `kodact completion <bash|zsh|fish|elvish|powershell>`

Prints a completion script generated from the same definitions as `--help`.
For example: `kodact completion bash > ~/.local/share/bash-completion/completions/kodact`.

### `kodact-eval run | compare | validate | list`

Measures the harness; see `evals/README.md`. `run` writes `report.json` and
`report.md` under `evals/results/<label>/` and prints the Markdown report.
`validate` exits non-zero if any task is invalid.

## Machine output schemas

**Result** (`--output-format json`, and the final `result` line of stream-json):

```json
{"type": "result", "subtype": "success|error_during_execution|error_max_turns|error_max_budget_usd",
 "is_error": false, "result": "final answer text", "stop_reason": "end_turn|interrupted|max_turns|...",
 "num_turns": 3, "duration_ms": 8123, "duration_api_ms": 7012, "session_id": "uuid",
 "total_cost_usd": 0.0421, "usage": {"input_tokens": 0, "output_tokens": 0, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
 "modelUsage": {"<model>": {"inputTokens": 0, "outputTokens": 0, "costUSD": 0.0}},
 "permission_denials": [{"tool_name": "Bash", "tool_use_id": "…", "tool_input": {}}],
 "errors": [], "structured_output": null,
 "verification": {"missing": ["out/report.txt"], "over_limit": [{"file": "tiny.py", "size": 150, "limit": 99}]},
 "finish": {"summary": "…", "requirements": [{"requirement": "…", "scope": "…", "evidence": "…", "met": true}], "verified": true},
 "uuid": "uuid", "exit_code": 0}
```

`verification.missing` lists the files the request asks to be made that
don't exist when the turn ends: files it names that weren't there when the
turn started (a file named in a sentence asking to remove something isn't
one, and a request that isn't in English isn't read). A word with a slash is
a file only when it reads as a path: it exists, starts at a root (`/`, `./`,
`../`, `~/`), ends with `/`, or ends with a file name (`out/plan.jsonl`). So
`and/or` isn't one. A file named alone (`parser.py`) that isn't at the
project's root is the file of that name elsewhere in the project
(`src/parser.py`), not one to make; one made during the turn in a folder of
its own (a package's `__init__.py`, `tests/test_parser.py`) isn't missing
either. A name alone that ends a path the request also names (`algo.py`
beside `/app/repo/algo.py`) is that path. Two files named as alternatives
(`requirements.txt or pyproject.toml`) are one deliverable: when either
exists, neither is listed. A file named only where the person says what
they will do with it ("I will run it /app/a.out", "I will test it by
calling gcc -o image image.c && ./image") is theirs to build or run, and
one named only in a sentence that says what was ("the file was named
launchcode.txt") is described: neither is listed, unless another sentence
asks for it. Which files a request asks for is read
from its words, a guess.

`verification.over_limit` lists the files the request states a size limit
for that are over it when the turn ends, each with its size and the most
bytes the request allows (`under 100 bytes` and `<100 bytes`: 99). A limit is
a size with its unit after "at most", "under", "no more than", "less than",
"below", `<` and the like, for the file its sentence names, or, when the
sentence names none ("your program must be <5000 bytes"), for the one file
the request asks for. It is reported whatever the nudges:
`nudges.constraints` also tells the model, while it can still act on it.

The `verification` field is absent when nothing is missing or over its
limit, and with the verification loop off.

```bash
kodact -p "write the report to out/report.txt" --output-format json | jq -e '.verification == null'
```

The result does not say whether the last check passed. KodAct follows the
checks a turn runs to decide on its reminder, but a check's exit code says too
little about the work to hand a script as "passed": the shell reports only
its last command (`pytest | tail` ends 0 whatever the tests did), and a check
that does pass may test one case of many. To gate on a check, run it yourself
after `kodact` exits.

An unattended run (`--autonomous`) ends with the Finish tool, and the result
says so in `finish`: the model's summary, the requirements it read in the
request, each with what it covers (`scope`: every size, input, file or output
it names, and whether a limit counts them one by one or together), its
evidence and whether it is met, and its claim of whether this run's tool
output showed them met. Evidence is a check run after the last change that
would have failed had the requirement not been met, run in the form the
request describes; a guess no check could tell apart is named in the summary,
and a check of some of the cases a requirement covers shows only those.
`verified` is false whenever a requirement is listed as not met, marked met
with no evidence, or none is listed at all. The first Finish of a run that
lists one, while more than the last fifth of its `--max-time` is left (or with
no limit), is answered with those requirements and the time left, and the run
goes on; a Finish that lists none is asked for the list the same way. A reply
that ends in plain text after the turn did work is asked once to call Finish,
with the same time limit, so the result has a claim to read. A Finish that
claims `verified` is then checked by a separate request, the same check as
`/goal`'s: it reads the run's tool output as evidence and the model's words as
claims, and a "not met" sends the model back once with the reason
(`verification.finishCheck`). Where the request spells text out letter for
letter (in backticks, or in a block it lays out) and nothing the run produced
holds that text as written, while something holds the same letters with other
punctuation or in another case, the check is told so: a script that ends `wq`
where the request asked for `:wq` is a near miss the transcript alone hides.
`verified` is still the model's word, not a check KodAct ran:

```json
"finish": {"summary": "Fixed both bugs; the tests pass.", "verified": true, "requirements": [
  {"requirement": "word_count ignores empty words", "scope": "leading, trailing and repeated spaces", "evidence": "`python3 -m pytest -q` passed test_spaces, which tries all three", "met": true},
  {"requirement": "average_word_length returns the exact mean", "scope": "any text", "evidence": "`python3 -c ...` printed 1.5 for \"a ab\"", "met": true}]}
```

To see what the model did not show met:

```bash
jq -r '.finish.requirements[] | select(.met != true) | .requirement' result.json
```

Don't gate on `verified`: a model can claim it for work that fails (task
`finish-claim` sets up exactly that). Gate on your own check, as above:

```bash
kodact -p "fix both bugs" --autonomous --output-format json > result.json
pytest -q   # the gate: your check, not the model's claim
```

`exit_code` appears in `json` mode only. A turn whose last replies held only
reasoning (no text, no tool call), with the reminders to act used up, ends as
`error_during_execution` with "The model stopped without an answer: …" in
`errors` and exit code 1.

**Error before a run** (`json` and `stream-json`):

```json
{"type": "error", "error": {"message": "what failed", "hint": "the next step, or null", "exit_code": 3}}
```

The same message also goes to stderr for people.

## Configuration

**Precedence, highest first:**
1. Command-line flags.
2. Environment variables (`KODACT_MODEL`, ...).
3. Managed policy (`/etc/kodact/managed-settings.json`). An administrator's
   policy beats user files on purpose.
4. `--settings` (a file or a JSON string).
5. Project local settings: `.kodact/settings.local.json`.
6. Project settings: `.kodact/settings.json`.
7. User settings: `<config>/settings.json`.
8. Built-in defaults.

**Merging:** objects merge, arrays are concatenated, and scalars from a
higher layer replace lower ones. `--setting-sources user,project,local` limits
which file layers load.

**Invalid files** are skipped with a warning on stderr; `kodact doctor` reports
them.

**When auto-compact runs:** at the threshold `/autocompact` shows, measured
on the conversation's size: the last request's reported usage, plus an
estimate (about four bytes a token) of what came since. From four fifths of
the threshold up, with something estimated in it, KodAct asks the endpoint
to count the next request exactly where it can (the Messages API's
`count_tokens`, Gemini's `countTokens`; `system/context_counted`), and that
count decides. Chat-completions endpoints have no such call and keep the
estimate.

**Models KodAct doesn't know** (a gateway's or a local server's): KodAct needs
the context window to compact in time, and prices to show costs.
- `modelLimits`: `{"<model id>": {"contextWindow": 131072, "maxOutputTokens": 8192, "effortLevels": ["low", "medium", "high"]}}`.
  `KODACT_CONTEXT_WINDOW` sets the window for every model without one of its own.
  `effortLevels` (or `KODACT_EFFORT_LEVELS=low,medium,high` for every model
  KodAct doesn't know) states the reasoning levels the model takes: `--effort`
  and `effortLevel` then reach it as `output_config.effort` on the Messages
  wire. Without it, such a model gets no effort there (an OpenAI-compatible
  endpoint gets `reasoning_effort` anyway, and the request again without it if
  refused).
- An OpenAI-compatible endpoint's model list is read for the window when it
  reports one (`context_length`, `max_model_len`, `max_input_tokens`, ...;
  a whole number, also as text or a decimal). For a model KodAct doesn't know,
  every mode (the terminal UI, `-p` and the line prompt) waits up to 3 seconds
  for that list as it starts, so the first request uses the window; a slower
  list still sets it for the requests after. Order: `modelLimits`, then the
  endpoint's list, then the built-in table, then `KODACT_CONTEXT_WINDOW`, then
  a 1,000,000-token guess. The variable is one value for every model, so a window
  that belongs to the model wins over it: set for a small model, it never
  shrinks a large one whose endpoint reports its window. To change one model's
  window, use `modelLimits`. A LiteLLM gateway that lists no window in its
  model list is also asked at `/model/info` (`model_info.max_input_tokens`).
  And when the endpoint refuses a request as too long and states its window
  ("maximum context length is 100000 tokens", or vLLM's `max_model_len=524288`
  and "maximum model length of 524288"), KodAct uses that window from
  then on, the same as a listed one, and sends the request again sized to fit;
  it compacts only when the prompt itself doesn't fit. A later refusal whose
  prompt still fits (the server counted more than KodAct's estimate, or, like
  vLLM, states only "at least" a size that is the window less the reply asked
  for) is sent again asking for half the reply, down to 4,096 tokens, before
  anything is compacted (`system/reply_shrunk`). One turn compacts again each
  time the conversation overflows after growing, so a long `-p` run on a small
  window goes on. So a model's window is learned whatever its size, with no
  setting. `evals/context-window/` tests this end to end.
- A window or reply limit learned from a refusal is kept for the next session
  on the same endpoint and model, for a week, in `learned-limits.json` under
  the cache directory: the next session starts with it, instead of sending one
  request too long first. `modelLimits` still wins, and what the endpoint
  lists in the new session replaces it. A model whose endpoint never refuses
  keeps nothing. `KODACT_LEARNED_LIMITS=off` neither reads nor writes the file
  (`kodact-eval` sets it, so each run starts as a first session).
- The reply limit is learned the same way. A limit stated for the model
  (`modelLimits`' `maxOutputTokens`, the model list's `max_output_tokens`,
  `max_completion_tokens` or OpenRouter's `top_provider.max_completion_tokens`,
  LiteLLM's `/model/info`) is the cap of every request. When the endpoint refuses a request for asking too much and states its
  limit (OpenAI's "supports at most N completion tokens", the Messages API's
  "maximum allowed number of output tokens", DeepSeek's "valid range of
  max_tokens is [1, N]", Groq's "must be less than or equal to N", NVIDIA's
  "max tokens must not exceed N"), KodAct
  uses that limit from then on and sends the request again
  (`system/output_limit_learned`). `KODACT_MAX_OUTPUT_TOKENS` still wins over
  all of these. A server that bounds replies only by the window (vLLM) states
  no reply limit: there the cap stays a quarter of the window unless
  `modelLimits` gives one.
- Without a stated limit, the cap is the model's own: the built-in table's
  for a model KodAct knows (128,000 for the largest), else a quarter of its
  window. Never a fixed figure. A cap is a ceiling (a model that answers in
  200 tokens uses 200), and each request is fitted to the room its window has
  left. A reply limit stated while the window is only guessed lifts the guess
  to at least that limit.
- `modelPricing`: `{"<model id>": {"input": 0.3, "output": 1.2}}`, USD per
  million tokens.
- Without these, KodAct assumes 1,000,000 tokens of context (so a large model is
  never held to a small guess; a smaller model's first refusal gives its real
  window) and a quarter of the window (250,000) of output,
  says so once at startup, shows the cost as `cost ?` (or `$1.20+` when only
  part of it is known) and marks `/usage`'s context figure as a guess.

**Locations:**

| Kind | Default | Override |
| --- | --- | --- |
| Config (settings, `KODACT.md`, agents, commands) | `$XDG_CONFIG_HOME/kodact`, else `~/.config/kodact` (Linux), `~/Library/Application Support/kodact` (macOS), `%APPDATA%\kodact` (Windows) | `KODACT_HOME` |
| State (sessions, file history, debug logs, feedback bundles, prompt history) | `$XDG_STATE_HOME/kodact`, else the platform state or local-data directory. Kept to its owner (mode 0700 on Unix). If it can't be written, the session starts unsaved and says so | `KODACT_HOME/state` |
| Cache | `$XDG_CACHE_HOME/kodact`, else the platform cache directory | `KODACT_HOME/cache` |
| Project | `.kodact/` in the project, plus `KODACT.md` files from the root down to the cwd (a directory's `AGENTS.md` when it has no `KODACT.md`). Agents, commands, skills and output styles are read from `.claude/<kind>/`, then the vendor-neutral `.agents/<kind>/`, then `.kodact/<kind>/`, each from the repository's root down to the cwd: the later one wins. Settings are the cwd's own | — |

**Environment variables:**

| Variable | Purpose |
| --- | --- |
| `KODACT_API_KEY` | Messages API key |
| `KODACT_AUTH_TOKEN` | Bearer token, for gateways |
| `KODACT_BASE_URL` | API endpoint |
| `KODACT_CUSTOM_HEADERS` | Extra headers, one `Name: value` per line, sent to every endpoint (Messages, OpenAI-compatible and Gemini) |
| `KODACT_OPENAI_BASE_URL`, `KODACT_OPENAI_API_KEY`, `KODACT_OPENAI_AUTH_HEADER` | An OpenAI-compatible endpoint instead (the key in `Authorization: Bearer`, or in the header named) |
| `KODACT_GEMINI_API_KEY`, `KODACT_GEMINI_BASE_URL`, `KODACT_GEMINI_AUTH_HEADER` | Google's Gemini API instead (Google AI Studio by default, Vertex AI or a gateway by URL) |
| `KODACT_MODEL` | Default model |
| `KODACT_TUI` | `inline` keeps the interactive UI in an inline viewport at the bottom of the terminal, writing output into its scrollback as it happens; by default the UI takes the whole window and prints the conversation into the scrollback when it closes |
| `KODACT_MAX_OUTPUT_TOKENS` | Per-request output cap (wins over the model's stated limit; turns off the raise after a cut-off) |
| `KODACT_PROBE_LIMITS` | `off` (or `0`, `false`, `no`): don't send the request that asks an endpoint for an unknown model's limits. By default, a model whose window no table, setting or model list gives is asked once, at start and on `/model`: a request for an impossible reply (100,000,000 tokens) that vLLM, LiteLLM and OpenAI-compatible servers refuse before generating anything, stating the window and reply limit. What they state is kept, as a refusal's is, so the next sessions don't ask again |
| `KODACT_LEARNED_LIMITS` | `off` (or `0`, `false`, `no`): don't read or keep the limits endpoints stated by refusing a request in earlier sessions |
| `KODACT_COMPACTION_MODEL` | The model that writes compaction summaries, for A/B runs (overrides `compaction.model`) |
| `KODACT_CONTEXT_WINDOW` | Context window, in tokens, for a model with none of its own: not in `modelLimits`, the endpoint's list or the built-in table |
| `KODACT_EFFORT_LEVELS` | Effort levels (comma-separated: `low`, `medium`, `high`, `xhigh`, `max`) for a model the built-in table doesn't know and `modelLimits` gives none for; `--effort` then reaches it as `output_config.effort` |
| `KODACT_MAX_THINKING_TOKENS` | Thinking budget |
| `KODACT_MAX_RETRIES` | API retries (default 3) |
| `KODACT_MAX_CONCURRENT_REQUESTS` | Model requests in flight at once for the whole session (default 4; also `maxConcurrentRequests`) |
| `KODACT_MAX_PARALLEL_AGENTS` | Task sub-agents running at once (default 4; also `maxParallelAgents`) |
| | The counts above take `200000`, `200_000`, `200k` or `1.5m`. One that can't be read is ignored, with a warning at start |
| `KODACT_PROMPTS_DIR` | A local prompt set |
| `KODACT_HOME` | One root for config, state and cache |
| `KODACT_SANDBOX` | Same as `--sandbox` |
| `KODACT_SHELL` | The shell commands run in: a full path, or a name on PATH (bash, sh, zsh, pwsh, powershell). Also read from the settings `env` block. See "Shells" below |
| `KODACT_VERIFY` | `0` turns the verification loop off |
| `KODACT_REMINDERS` | `0` turns KodAct's own reminders to the model off (on by default; see `reminders`) |
| `KODACT_NUDGES` | Nudges for this run, instead of the `nudges` settings: a list such as `shellEdit,constraints`, or `all`, or `none` (see "Nudges") |
| `KODACT_DISABLE_CRON` | `1` turns scheduled prompts off (`/loop`, `CronCreate`, ...) |
| `MCP_TIMEOUT`, `MCP_TOOL_TIMEOUT` | MCP connect and call timeouts, in milliseconds (30 s, 10 min) |
| `KODACT_NO_INPUT` | Same as `--no-input` |
| `KODACT_TUI` | `0`, `false`, `off` or `no`: interactive mode uses the line REPL (same as `--no-tui`) |
| `KODACT_LOG` | Log filter, with `--debug` (`/debug` turns logging on partway through a session) |
| `NO_COLOR`, `FORCE_COLOR`, `CLICOLOR_FORCE` | Color |

## Slash commands

A prompt that starts with `/name` (in any mode) is a command. `/help` lists
them all. The built-ins so far:

| Command | Does |
| --- | --- |
| `/help` | Lists every command, with aliases, then custom commands, skills and MCP prompts |
| `/status` | Version, session, directories, model, permission mode, sandbox, API key source, settings files, MCP and hooks |
| `/usage` (`/cost`, `/stats`) | Cost, time, model calls, tool calls, tokens per model, and context now |
| `/compact [what to keep]` | Summarizes the conversation now |
| `/clear [name]` (`/reset`, `/new`) | Starts a new conversation (a new session id); the old one stays resumable, under `name` if given |
| `/doctor` (`/checkup`) | `kodact doctor` plus this session's MCP, model and warnings |
| `/skills`, `/agents`, `/memory`, `/hooks`, `/plugin` | What is loaded, and from where |
| `/memory edit [user\|project\|local\|n]`, `/memory reload` | Opens a memory file in `$VISUAL` or `$EDITOR` (else `vi`, Notepad on Windows), creating it if needed: by default the project's file in use, else `KODACT.md` here. The terminal UI steps aside while the editor runs; the file as saved reaches the model with the next message. `reload` reads the files again after you edit them elsewhere. Needs a terminal |
| `/plugin add <source> [-s user\|project]`, `/plugin update [name]`, `/plugin remove <name>`, `/plugin installed` | Runs `kodact plugin add`/`update`/`remove`/`list` from the session: the review and the question appear on the terminal (the UI steps aside, then waits for Enter), and the session reloads its plugins when it succeeds, so the new commands, skills, agents and hooks are there at once. `install` and `uninstall` are aliases |
| `/hooks add <Event> <matcher> <command> [--scope local\|project\|user] [--timeout <s>]` | Adds a command hook to that scope's settings file (default `local`, `.kodact/settings.local.json`) and reloads the session so it applies at once. `''` or `*` as the matcher matches everything; the words after the matcher are the command |
| `/agents create <name> --description <text> [--prompt <text>] [--tools a,b] [--model <model\|inherit>] [--scope project\|user]` | Writes `<name>.md` (project: `.kodact/agents/`, user: the config directory's `agents/`) and reloads, so the Task tool offers it at once. No tools picked means all tools; no instructions means instructions from the description. Names are lowercase letters, digits and dashes; an existing file is never overwritten |
| `/hooks remove <Event> <n>` | Removes hook `n` of that event, as `/hooks` numbers it (each line shows its source: user, project, local, flag, managed or plugin). Only user, project and local hooks can be removed |
| `/mcp [reconnect\|enable\|disable <server\|all>]` | Each MCP server's status. `reconnect` restarts a server from the config it started with; `disable` stops it, hides its tools and prompts, and saves that in `.kodact/settings.local.json` (`disabledMcpjsonServers`); `enable` reverses it. Tools a server didn't offer when the session started join after `/reload-plugins`. `--mcp-config` and plugin servers change for the session only |
| `/tasks [stop <id>]` (`/bashes`) | Background shells, scheduled tasks and subtasks; `stop` ends one |
| `/subtask <task>` | Hands the task to a background agent that starts from this conversation; you keep going. Its report reaches the model with your next prompt (and is shown when it finishes). In `-p`, KodAct waits for it, then runs one more turn with the report |
| `/manager` | Terminal UI only: every sub-agent of the session (running and done), with its model, endpoint, steps and report; stop a running one, or look at and merge the branch of one that worked in its own worktree (docs/TUI.md, "Screens") |
| `/model [model]` | Shows the current model and the models your endpoints list (`GET {baseUrl}/models` on an OpenAI-compatible endpoint; the default backend lists none; with several endpoints, all of them), or switches to the given model id, on whichever endpoint serves it ("Several endpoints"). An id is one word; one no endpoint lists still switches (a gateway may serve it) and says so |
| `/effort [low\|medium\|high\|xhigh\|max\|auto]` | Shows or sets reasoning effort; `max` lasts for the session only |
| `/fast [on\|off]` | Fast mode, on models that offer it |
| `/config [key=value ...] [--scope user\|project\|local]` (`/settings`) | Shows the settings KodAct can change, or changes them; `key=` restores the default; `/config --help` lists the keys |
| `/output-style [style]` | Lists the output styles, or switches |
| `/autocompact [on\|off\|auto\|<tokens>]` | When the conversation is summarized automatically |
| `/sandbox [on\|off\|read-only\|workspace-write]` | The OS sandbox for shell commands |
| `/permissions` (`/allowed-tools`) | Lists rules (with the layer each comes from) and working directories; `add <allow\|ask\|deny> <rule> [--scope local\|project\|user\|session]`, `remove <rule>` |
| `/add-dir <path> [--save]` | Adds a working directory; `--save` keeps it in local settings |
| `/rename [name]` | Names the session; without a name, a small model suggests one |
| `/export [file]` | The conversation as plain text, to a file. With no file, the terminal UI copies it to the clipboard (OSC 52); the line REPL and `-p` print it |
| `/diff` | Uncommitted changes (`git diff HEAD` and untracked files), or outside git the files KodAct changed; then the files each prompt changed |
| `/context [all]` | Estimated tokens for the system prompt, tools, skills, memory and messages against the window, with suggestions |
| `/rewind [<n> <action> [instructions]]` (`/checkpoint`, `/undo`) | Lists your prompts; then goes back to before prompt `n`. Actions: `both` (code and conversation, the default), `conversation`, `code`, `summarize-from`, `summarize-to`. Code covers the files KodAct's own tools wrote and the files the shell commands it ran named (`sed -i app.py`, `rm old.py`, `cat > new.py`), copied before each command: a modified file goes back, a deleted one comes back, a created one is removed. Files a command changed without naming them (a build, a glob) are not in the checkpoint; nor is a named file over 64 MB |
| `/branch [name]` | Continues in a copy of the conversation under a new id; the original stays as it was |
| `/resume [n\|id\|name]` (`/continue`) | Interactive only: lists this directory's conversations, or switches to one |
| `/cd <directory>` | Moves the conversation to another directory (a new session there) |
| `/reload-skills`, `/reload-plugins` | Re-reads skills, commands, agents, output styles, plugins and settings without leaving the conversation |
| `/loop [interval] [prompt]` | Runs a prompt now and on a schedule (`5m`, `2h`, `1h30m`, `30 minutes`, `every 20 minutes`), or self-paced when no interval is given (the model picks when to check again, or stops). No prompt: `.kodact/loop.md`, else a maintenance pass. `/tasks` lists scheduled tasks; `/tasks stop <id>` ends one |
| `/goal [condition\|clear]` | Sets a goal and keeps working until a check finds it met (see below) |
| `/plan [description]` | Plan mode; with a description, starts planning it |
| `/btw [question]` | A side question, answered from the conversation without tools; it doesn't enter the conversation |
| `/recap` | One line: what was asked, what's done, what's open |
| `!command` | In the interactive session, runs `command` in the shell as you (no prompt, no sandbox) and gives the model the command and its output; the model answers unless `respondToBashCommands` is `false`. In `-p`, `!...` is an ordinary prompt |
| `/advisor [model\|off]` | Lets KodAct consult a second model (the `Advisor` tool) before risky changes, when stuck, and before calling work done. Its cost counts toward the session |
| `/import [codex\|gemini\|cursor] [--yes]` | Shows what it would bring over from other coding agents (their MCP servers, GEMINI.md, Cursor rules); `--yes` applies it. Servers from your own configs go to your user settings; servers shipped in the repository go to `.mcp.json` and still need `kodact mcp approve` |
| `/feedback [description]` (`/bug`, `/share`) | Saves a bug-report bundle in `<state>/feedback/` (report, doctor checks, this session's transcript and settings, with secrets masked). Nothing is uploaded |
| `/debug [problem]` | Turns on a debug log for the session (`<state>/debug/<session>.txt`); with a description, KodAct reads the log and diagnoses it |
| `/release-notes` | The changelog |
| `/color [name\|default]` | Terminal UI only: the accent colour (prompt and answer markers, selections, dialog borders) for this session: red, orange, yellow, green, cyan, blue, purple, pink; `default` is KodAct's own. Not saved |
| `/focus [on\|off]` | Terminal UI only: keeps tool calls and their results out of the scrollback until turned off (the spinner still names the running tool) |
| `/diff`, `/context`, `/hooks`, `/agents` with no arguments | Terminal UI: a screen instead of the text answer (TUI.md, "Screens"): the diff viewer, the context grid, the hooks editor, the agents wizard |
| `/theme [style\|dark\|light\|none]` | Terminal UI only. A style (`frame`, `glow`, `card`, `ledger`, `status`, `bare`; ForgeCLI's `forgeframe`, `molten` and `anvil` still work) sets the front page, chat lines, approvals and prompt, saved as `tuiStyle`; `auto`, `dark`, `light` or `none` set the colours, saved as `theme`; both in user settings. Without an argument, a picker of both. `NO_COLOR` still wins |
| `/copy [n]` | Terminal UI only: the latest answer (or the nth latest) to the clipboard through the terminal (OSC 52; inside tmux, `set -g set-clipboard on`) |
| `/keybindings` | Terminal UI only: the keyboard shortcuts (also `?` on an empty prompt) |
| `/statusline [command\|off]` | Terminal UI only: shows the first output line of `command` on the right of the status line. It runs after each turn (at most 3 s) with the session as JSON on stdin: `session_id`, `cwd`, `model.id`, `model.display_name`, `workspace.current_dir`, `cost.total_cost_usd`, `context.used_percentage`, `permission_mode`, `version`. Saved as `statusLine` in user settings; off while `disableAllHooks` is set |
| `/terminal-setup [install]` | Terminal UI only: whether Shift+Enter works here, and how to get it (or use Alt+Enter, Ctrl+J or `\` Enter). `install` sets it up where KodAct can edit the config safely: in VS Code's terminal (and Cursor, Windsurf, VSCodium) a Shift+Enter key binding in the user `keybindings.json`, in Alacritty one in `alacritty.toml`, and inside tmux `extended-keys` in `~/.tmux.conf`. It keeps what is in the file (comments too), copies the old file to `<file>.kodact-backup`, and changes nothing that is already set. `/terminal-setup` lists the files first. WezTerm, kitty, Ghostty and iTerm2 are explained, not edited |
| `/exit` (`/quit`) | Ends the session |
| `/<custom> [args]` | A custom command from `commands/*.md` |
| `/<skill> [args]` | Loads a skill; `/a /b text` chains up to six |
| `/mcp__<server>__<prompt> [args]` | An MCP server's prompt |

`docs/PARITY.md` ("Slash commands") tracks the rest of the reference's
commands.

**Scheduled prompts:** `/loop` and the `CronCreate` tool schedule prompts in
the session. A schedule is five cron fields (`*/5 * * * *`) or a named one
(`@hourly`, `@daily`, `@weekly`, `@monthly`, `@yearly`). They run only between turns, recurring ones expire after
seven days, and `-p` keeps running until they are done. It stops on Ctrl-C,
at `--max-turns` (counted across the whole run) or when the budget is spent;
a limit that stops it while tasks are still scheduled exits with status 4.
Contract C19 has the details.

**Goals:** `/goal <condition>` sends the condition as the prompt. After each
turn the model checks the conversation against it, trusting tool output rather
than the agent's own summary (a pass must cite the evidence), and KodAct keeps going
until the check says it is met or can't be met. It pauses after three turns
without a tool call, an interrupt or an error, and resumes with your next
prompt. In `-p` the whole loop runs in one invocation: one `result` per turn
plus `system/goal` events in stream-json, and exit status `1` if the goal
ends unmet. `/goal` shows its status; `/goal clear` ends it. Contract C18
has the details.

The check is also told what KodAct itself recorded of the turn's changes:
files changed with no check run since,
or how the last check ended. An agent's "all tests pass" over unchecked files
is contradicted by that record. A turn whose calls were all refused by the
loop guard counts as a turn without a tool call. A goal ends on an error that
waiting won't fix (a refused key, a spent quota) and pauses on one that may
pass. In a `-p` run with a goal, the end-of-run reminder about open todos is
not sent: the run goes on, and the goal's check decides.

The check may reply at the length the checking model's own reply limit allows,
so a reasoning model has room to think before its verdict. A check that still
gives no verdict it can read is asked once more; if it again gives none, the
goal pauses instead of sending the model back to work.

**Saving defaults:** `/model`, `/effort`, `/fast`, `/output-style`,
`/autocompact` and `/sandbox` apply at once. In the REPL (and later the
TUI) they also save the choice as the default: `model`, `effortLevel`,
`fastMode` and `autoCompact*` in user settings, `outputStyle` and
`sandbox.mode` in local project settings. In `-p` and stream-json they last
for that session only, so a script never changes your defaults. `/config`
always saves, and says when a higher-precedence layer overrides the value it
wrote.

**Local commands** answer without calling the model: the result has
`num_turns: 0`, and in text mode the answer goes to stdout. A failed or
unknown command (`Unknown command: /name`) goes to stderr with exit status
`1`. Account and cloud commands such as `/login` don't exist in KodAct.

A word that looks like a path (`/usr/bin/env ...`, or any name containing
`/`) is sent as an ordinary prompt.

**Custom commands** are Markdown files in `<config>/commands/`,
`.agents/commands/` or `.kodact/commands/` (later wins). A file in a
subdirectory is named `dir:name`, and a plugin's command `plugin:name`. A plugin's command or skill also answers to its name alone
(`/greet` for `greeter:greet`) when no other command, skill or plugin has that name;
with two plugins offering a `greet`, the full name says which.

The optional frontmatter takes `description`, `argument-hint`,
`allowed-tools` and `model`. For the turn the command starts, as for a
skill, `allowed-tools` lets those tools run without asking and `model` serves
the turn (a model the endpoint can't serve is said in the command's text, and
the session's model stays); both end with the turn. In the body:
- `$ARGUMENTS` and `$1`..`$9` are replaced by the arguments;
- ``!`cmd` `` runs `cmd` and inserts its output, only when `allowed-tools`
  permits it (e.g. `Bash(git status:*)`);
- `@path` attaches a file (same rules as `@` mentions in prompts, without the
  permission check: the command's author chose the files).

**Bundled skills** ship with KodAct:
- `/init` writes KODACT.md.
- `/code-review [low|medium|high|max] [--fix] [pr|branch|path]` (also
  `/review`) and `/security-review` review changes.
- `/simplify`, `/verify` and `/run` check and tidy work.
- `/run-skill-generator` writes a project `/run` skill.
- `/batch <change>` spreads one change over many files with sub-agents.
- `/fewer-permission-prompts` proposes safe allow rules.
- `/update-config` edits settings files.

A skill of yours with the same name replaces one, and so does
`KODACT_PROMPTS_DIR/skills/<name>.md`.

**Agents** are files `agents/<name>.md` (`name`, `description`, `tools`, `model`,
`effort`, then the agent's prompt). `tools` names its tools; without it, it has all.
`Bash(git log:*)` or `Edit(docs/**)` gives it that much of the tool: any other call
of it is denied, in every permission mode. A misspelled tool, or a list that leaves
the agent none, is reported at start.

**Hooks** (`hooks` in settings, `{"PreToolUse": [{"matcher": "Bash", "hooks":
[{"type": "command", "command": "./guard.sh", "timeout": 60}]}]}`):
- `matcher` is a pattern over tool names only (`Edit|Write`, `mcp__git__.*`). A
  matcher that can't be read or names no tool, an entry in another shape and a
  timeout that isn't one are reported at start, and by `/hooks add`.
- A `PreToolUse` hook may change a call (`updatedInput`). The rules and the mode
  then judge the changed call: a deny rule or Plan mode refuses it, and a hook that
  gives no `permissionDecision` leaves it to be asked about.
- A hook ends when its own command does; what it leaves in the background runs on.
  At its timeout, or when you interrupt, it is stopped with all it started. It can
  write to the terminal (`/dev/tty`), not read from it.
- It finds the project in `KODACT_PROJECT_DIR`, and a plugin's hook its folders in
  `KODACT_PLUGIN_ROOT` and `KODACT_PLUGIN_DATA` (each also as `CLAUDE_…`).

**Skills** are folders `skills/<name>/SKILL.md`, with frontmatter `name` and
`description`. The model sees only names and descriptions, and loads a body
with the `Skill` tool when the task matches. You can load one with
`/<name>`.

**Commands** (`commands/<name>.md`) are offered to the model the same way:
those with a description are listed in the `Skill` tool, so the model can run
`/changelog` itself when the task calls for it, with its arguments.
`disable-model-invocation: true` in a command's frontmatter keeps it for you
alone.

**Output styles:** set `outputStyle` to `default`, `explanatory`, `learning`,
or a custom style from `output-styles/*.md`.

**Plugins:** `--plugin-dir <dir>...` (or the `pluginDirs` setting) loads a
plugin directory: `plugin.json` (or `.kodact-plugin/plugin.json`) plus any of
`commands/`, `agents/`, `skills/`, `output-styles/`, `hooks/hooks.json` and
`.mcp.json`. The manifest may list more under each name (`commands`, `hooks`,
`mcpServers`…): a folder, one file, or a list. Its agents are `plugin:agent`, or the
name alone when no other agent has it. A part that can't be read is reported at start
and by `kodact plugin add`.

## Verification loop

When a turn has changed files and no check has run since the last change, the
model is reminded once to run the project's checks before it finishes, and to
say in its answer what it verified (contract C12 in `docs/ARCHITECTURE.md`).
Each reminder costs one more model call; it's recorded as `system/verification`
in stream-json and in the session.

A check is a test, build or lint run (`cargo test`, `make`, `pytest`, a
configured `verification.commands` entry) or a run of the changed code. A tool
asked only about itself (`gcc --version`, `pytest --help`, `gcc -v`) is not
one: it tests nothing. A run of a program a compile built in the turn
(`gcc -o app app.c`, `rustc`, `go build -o`) is a check too: by its path
(`./app input.txt`), from inline code that starts it by its path
(`subprocess.run(['./app', ...])`), or from a script that does
(`python3 tools/compare.py`). It counts only while the program is newer than
the sources its compile named and than every file the turn's edit tools wrote:
a program not rebuilt after an edit, or whose build failed, is stale, and
running it checks nothing. So once a build-and-test command has failed on a
bug in its own test code, a clean run of the program settles it and no
reminder about the failure comes; and a comparison script that fails after a
passing build is a failed check, which the reminder asks about.

**After an edit**, a file that no longer parses is said with the edit's own
result ("notes.py does not parse (python3): …"), not turns later when a check
runs on it. It uses the language's own parser on that one file, when it is
installed: Python, JavaScript (`node --check`), shell (`sh -n`, `bash -n`),
Ruby, PHP, and JSON (files with comments are left alone). Nothing is added
when the file parses or its language has no parser here. It says nothing of
types or other files: the project's checks do, and a `PostToolUse` hook can
run a type checker after edits. Recorded as `system/diagnostics`.

**Check commands** come from `verification.commands`, or are detected from the
project's manifests: `cargo build` and `cargo test`; the package.json
`typecheck`, `lint`, `build` and `test` scripts, run with the lockfile's
package manager; `go build ./...` and `go test ./...`; pytest or unittest;
`make check` and `make test`; `./build.sh`, `./test.sh` and others. They're
listed in the system prompt's environment section.

The environment section also gives the model's context window and reply
limit as KodAct holds them (from the built-in table, `modelLimits` or the
endpoint; a guessed window is said to be a guess), so the model plans with
them instead of inventing one. It doesn't say which model is running: the
model would only repeat a name, or guess when it doesn't know it.
`{{model}}` and `{{model_name}}` still work in a `KODACT_PROMPTS_DIR` prompt.

| Setting | Default | Meaning |
| --- | --- | --- |
| `reminders` | `true` | KodAct's own reminders to the model: the verification reminder, the loop guard, the act, attempt, next-step and todo reminders, the budget and time wrap-up, and the warning about background commands. Off, the model works on its own between tool results, and only what you and the CLI did is told to it (plan mode, a mode switch, attached files, a subtask's result). `false` (or `KODACT_REMINDERS=0`) turns them all off. The ones due as a turn would end (no attempt yet, a step announced and not made, open todos, the constraint report, an unsaved result, a passing version, unchecked changes) go together in one message: one model call, not one each. |
| `verification.enabled` | `true` | `false` turns the loop off (as does `KODACT_VERIFY=0`) |
| `verification.commands` | detected | The project's check commands |
| `verification.maxReminders` | `1` | Reminders per user turn |
| `verification.finishCheck` | `true` | Unattended runs: a Finish that claims `verified` is checked by a separate request against the run's request, once a turn, while more than the last fifth of `--max-time` is left. A "not met" sends the model back with the reason; a check that fails or can't be read lets the claim stand. Its reply limit is the checking model's own, so a reasoning model can think before its verdict, and its reasoning may take the whole attempt but for the answer's room. `goalCheckModel` picks its model. `false` (or `KODACT_FINISH_CHECK=0`) turns it off, as does `reminders: false` |
| `verification.syntaxCheck` | `true` | `false` stops the parse check after edits (off too with the loop off) |
| `verification.languageServer` | `false` | `true` asks a language server for the errors after an edit (below) |
| `verification.languageServers` | built-in | Extension to command, tried before the built-in ones: `{"py": ["pylsp"]}` |
| `verification.languageServerWaitMs` | `3000` | How long an edit waits for the server's answer |
| `verification.format` | `false` | `true` runs a file through its formatter after an edit and says what moved, when the file was already in that formatter's style before the edit (a new file: only with a formatter named below). Built-in, each used when installed: `rustfmt`, `ruff format` or `black`, `gofmt`, `prettier`, `clang-format` |
| `verification.formatters` | built-in | Extension to a command that formats stdin to stdout, used instead of the built-in one: `{"py": ["black", "-q", "-"]}`. `{file}` in an argument is the file's path; an empty list turns an extension off. `"black -q -"` as one string works too. One that rewrites the file itself (`prettier --write`), prints something else or takes over 15 seconds is off for the session, with a warning, and the file stays as edited |
| `compaction.model` | the session's model | The model that writes compaction summaries (automatic, `/compact`, ahead, `/rewind` summarize). A reasoning model can spend a summary's whole reply budget reasoning and write nothing, on an endpoint that won't let its level be turned down: a model that answers directly can write them instead. A summary it can't write (cut off, refused, unreachable) is written by the session's model, as without the setting. `KODACT_COMPACTION_MODEL` overrides it for A/B runs |
| `compaction.keepRecent` | `false` | `true` keeps the most recent complete steps word for word after an automatic compaction, up to a tenth of the window, after the summary (which still covers them), without their reasoning. Each kept tool call keeps its result. A long chat keeps exactly what was just done instead of a summary of it. `KODACT_KEEP_RECENT=1` or `0` overrides the setting for A/B runs. Off until measured (task `chat-after-compaction`) |
| `compaction.background` | `false` | `true` writes the compaction summary ahead, in the background, once the conversation is within a lead of the compaction threshold (a fifth of the threshold, or twice the largest step the conversation has grown by in one request, at most half), and holds it until compaction is due. The summary request reuses the request the model just answered, so the provider reads it from its cache, and nobody waits for a summary at the limit. When compaction is due, the held summary replaces what it covers and the messages since are kept word for word, without their reasoning. A summary that falls more than two fifths of the window behind is replaced by a newer one; one for a conversation that was rewritten since (a rewind, `/compact`, `/clear`) or for another model is not used. Not with a `PreCompact` hook. `KODACT_BACKGROUND_SUMMARY=1` or `0` overrides the setting for A/B runs. Off until measured |
| `prompt.envSnapshot` | `false` | `true` adds three lines to the environment section, taken once at the start of the session: the first 20 names at the top of the working directory (not listed when it is your home directory), the languages, build tools and package managers found on `PATH`, and the CPUs and memory (on Linux, under a container's limit). It saves the turns a model spends finding these out. It runs no program and no model call, and stays fixed for the session, so the prompt cache keeps it. `KODACT_ENV_SNAPSHOT=1` or `0` overrides the setting for A/B runs. Off until measured |
| `prompt.short` | `false` | `true` uses the shorter built-in system prompt (about 2,300 characters against 6,200): facts about the harness, rules about your own work, and the rules eval tasks show models need, each with its reason. The environment, unattended, output-style and appended sections are added as with the full one; `--system-prompt` and `KODACT_PROMPTS_DIR` still replace it. `KODACT_SHORT_PROMPT=1` or `0` overrides the setting for A/B runs. Off until measured on a small and a large model |
| `nudges.shellEdit`, `.constraints`, `.namedChecks`, `.passingSnapshots`, `.limitVerdicts`, `.staleDeliverables`, `.adaptiveEffort`, `.thinkingTimeBox`, `.todoTracking`, `.clock`, `.unpinnedInstalls` | `false` | The nudges (below), each on its own |
| `tools.tasks` | `false` | `true` (or `KODACT_TASKS=1`, or `--tools` naming one of them) offers TaskCreate, TaskUpdate, TaskList and TaskGet in place of TodoWrite: the same task list one task at a time, with owners and tasks that wait for others, for skills, agents and hosts written for those tools. The list is kept in the transcript after each change, so `-c` brings it back |
| `tools.notes`, `tools.checkpoint` | `false` | `true` (or `KODACT_NOTES=1`, `KODACT_CHECKPOINTS=1`) offers the Notes tool (notes given back after compaction and kept next to the transcript) and the Checkpoint tool (save and restore the project's files). Off by default: together they add about 1,900 characters to every request, and in the first 79 measured runs models called Notes never and Checkpoint twice. `nudges.passingSnapshots` brings Checkpoint with it |
| `edit.lineRanges` | `false` | `true` (or `KODACT_EDIT_LINES=1`) lets Edit name the lines to replace (`start_line`, `end_line`, `anchor`) instead of retyping them as `old_string`. The anchor is the text of the first line: an edit whose line numbers moved since the file was read is refused with the lines as they are now |
| `carryReasoning` | `true` | `false` (or `KODACT_CARRY_REASONING=0`; `0`, `false`, `no` or `off` turn it off, `1` on): where the endpoint drops the model's reasoning between requests (chat completions, for every model but Gemini's), the reasoning of every reply still in the conversation goes back with each request, as `reasoning_content`. DeepSeek's thinking mode asks for exactly that when tools are used ("the `reasoning_content` of all previous turns should be passed back to the API"), and answers 400 without it. The reasoning counts toward the context like the rest of the conversation, and compaction summarizes it away with the rest: each reply's reasoning is added to every later request until then (with a prompt cache, read from the cache after the first). KodAct's own reminders that come with tool results then go in the last tool result, not in a user message, where a chat template that keeps reasoning only after the last user message (DeepSeek-V3.2's, Qwen3's) would drop it. Sub-agents follow the session. An endpoint that refuses the field (a 400 or 422 naming `reasoning_content`, not one asking for it) gets the request again without it, and requests to that model go without it for the rest of the session, with a warning. `scripts/probe-reasoning.py MODEL` tells whether an endpoint refuses the field, requires it, drops it or passes it to the model. On for every surface: the terminal UI, `-p`, and hosts that run `-p --input-format stream-json` (the desktop app, editor extensions). Measured by eval task `layer-order` |
| `edit.withoutRead` | `false` | `true` (or `KODACT_EDIT_UNREAD=1`) lets Edit and MultiEdit change a file that was never read when it is inside the working directories and the call's `old_string` is in the file exactly (once, or with `replace_all`; for MultiEdit, every edit's, in the file as it is): the text was copied from a search result or a command's output, so a Read first would only cost a model call. Everything else keeps the read-first rule: text that doesn't match, a file changed since it was read, a file outside the working directories, Write and line-range edits. Off until measured (task `edit-from-search`). Without it, a file a shell command printed whole (`cat pack.py`), in output still in the conversation, already counts as read for Edit, MultiEdit and Write |

**Nudges** (`nudges.<name>: true`, or `KODACT_NUDGES`). In the terminal UI,
`constraints`, `clock` and `thinkingTimeBox` are on unless `KODACT_NUDGES` or a
`nudges` setting says otherwise; `-p` and the line REPL start with none. Each follows what the
model does, never what the task is or which model runs it, and each is **off
until an eval task has measured it** (`evals/README.md`). `reminders: false`
turns them all off. Each one given is a `system/nudge` event, which
`kodact-eval` counts per run. They only ever tell the model; none runs a
command or restores a file. The pacing nudges (`progress`, `progressEarly`,
`pace`) and their `backOff` were removed: in the runs that measured them they
rarely spoke and never helped, and what they said was advice the model could
give itself. Their names now get the unknown-name warning.

| Nudge | When | What the model is told |
| --- | --- | --- |
| `shellEdit` | A shell command changed a file it names (`sed -i`, a redirect) and the file no longer parses. A clean shell edit gets nothing. The parse error itself is not part of the nudge: it is reported by default, as it is for Write and Edit | Once a turn, that the Edit tool suits careful changes |
| `constraints` | Before the turn ends, once: the request names a file that didn't exist when the turn started and still doesn't (one that was there and is gone was renamed or removed, and isn't missing), a command (in backticks) it asks to run that didn't run, or a size limit a named file exceeds. A command counts only when its sentence asks to run it or for it to pass ("run `make test`", "make `make test` pass", "verify with `pytest`", "so that `x 1` prints `y`", or a check said to fail); one only mentioned or described doesn't. A sentence that says not to do something, or sets something aside ("don't", "never", "avoid", "without", "instead of", "except"), names nothing, and a request that isn't in English names nothing at all; one asking to delete a file doesn't count it missing. A file is a path, or a `name.ext` with evidence: it exists, its extension is a common file type, a word just before it asks to write it (`Write me data.comp`), or it is where a sentence that writes files puts something (`... and the process ID to server.pid`); `np.float64`, `self.data` and `math.log` are not files. A size limit is also told at the step whose write takes the file over it (a Write or Edit on it, a shell command naming it, or a script it ran), up to 3 times a file in a turn; a run cut by its time limit never reaches the end of the turn. A limit stated without a file ("your program must be <5000 bytes") is the one new file's the request asks for, or the one of the type the sentence names | What is missing, and to do it or say why not. At the write: `` `gpt2.c` is now 6005 bytes; the request says <5000 bytes (4999 bytes at most): 1006 bytes over `` |
| `namedChecks` | A command the request names that is a check (`python3 run_checks.py`) joins the verification loop's list of checks | The verification reminder names it when it hasn't run since the last change. KodAct never runs it |
| `passingSnapshots` | A check passed after changes: the files are saved with the Checkpoint tool (`passing-1`, ...). If the files then fail the last check, before the turn ends | Where the passing version is and how to restore it. A run cut by its limit reports it in its result. KodAct never restores it |
| `limitVerdicts` | The request states numeric limits (a table whose cells or introducing sentence say "at most", "≤", "at least"…, or a sentence such as `latency_ms ≤ 250` or `at most 6 distinct sizes across both files`) and a shell command prints `key=value` numbers whose keys name them. A table row (a file, a bucket) applies to a line when its own words are in the command, the heading above the line, or the line | With the command's result: each line met or not, by how much (`cost 120 > 100`). For a limit across all files together, that per-file counts don't show the combined number |
| `staleDeliverables` | A command printed a line meeting every limit stated for it, 3 steps have passed, and none of the files the request names changed since. A command that names one of those files measured the file itself and counts for nothing. Twice a turn at most, and once when the model would finish | The line and the files: to write the result now if it is the best so far, or ignore this if the file already holds it |
| `adaptiveEffort` | Every step. The level each request asks for follows the thinking: a reply that was all thinking lowers it one step at once; two steps of long thinking (a quarter of the reply budget, at least 2,000 tokens) whose actions made no progress lower it one step; two steps in a row with progress raise it one step. Progress is a file the request names changing on disk (by any tool, a script's output too) or a check passing; when the request names files that don't exist yet, helper scripts written meanwhile are not progress; when every file it names exists, any file written counts; when it names none, a shell command that changed something does. At `low` and still nowhere, it goes back to the level set (thinking less didn't help either), then doesn't step down for 4 steps; after two such bounces it stays at the level set. Never above the level set (`--effort`, `high` without one), never below `low` | Nothing: the server holds the model to the level. The person sees "Reasoning effort high → medium: …" |
| `thinkingTimeBox` | A reply still all thinking (no answer text, no tool call started) past its limit: 3× this run's usual reply time, at least 2 minutes; with `--max-time`, at most a quarter of the time left (and at least 30 s). A reply that has started its answer or an action is never cut. At most 2 in a row | The reply is stopped (the server stops generating), its reasoning handed back, how it began and where it stopped: "this step's time is up", take one concrete step. With `adaptiveEffort`, it counts as a reply that was all thinking |
| `todoTracking` | The reference CLI's task list. TodoWrite gets its long description (when to use it, when not, worked examples, its states and rules) and the system prompt a "Task list" section with two worked examples. As a conversation starts with the list empty, a note says so with the prompt. After 10 replies (every reply of the model, with tools or without) without a TodoWrite call, and at most once every 10 replies, counted across turns, the reminder comes with the step's results or with the next prompt, whichever comes first | "The task list (TodoWrite) hasn't been updated in the last 10 replies": track work with several steps on it, bring a stale list up to date, ignore it if the work is simple; with the list as it stands. The description and the section follow the setting alone; the notes also need `reminders` |
| `clock` | A run with a time limit (`--max-time`): each time another tenth of it has gone, until the last fifth (where the wrap-up warning speaks), with the step's results. A model has no clock: told the limit at the start, it otherwise hears nothing more until the wrap-up warning. Without a time limit (everyday use): every 10 replies of a request, so a short request never hears it and each request counts from zero | "Time: 27m05s of 44m30s used, 17m25s left. Written so far: 104,565 tokens." "Replies so far: 26, 0m58s each on average." Without a limit: "Time: this request has run 9m40s. Written so far: 12,345 tokens." "Replies in this request: 10, 0m58s each on average." When replies failed partway and were sent again: "Replies that failed partway and were sent again took 9m08s more." Then, when there are any, the files the request asks for that don't exist yet and the files over the size it allows. Facts only, no advice |
| `unpinnedInstalls` | Before the turn ends, once for each package, when the turn wrote files: a Python package the model installed with pip and no version (`pip install x`, `python -m pip install`, `uv pip install`) that the project's manifests don't name (requirements*.txt, pyproject.toml, setup.cfg, setup.py, Pipfile, environment.yml, uv.lock, poetry.lock). A version, a requirements or editable file, a path, an archive or a URL is someone's pin, and says nothing | Which packages it installed that way and the version each one's checks ran against (from pip's "Successfully installed" line): the code was checked against that version only, and may meet another where it runs next |

**Language-server diagnostics** (`verification.languageServer: true`): after
an Edit, MultiEdit or Write of a file that parses, KodAct gives the file's new
text to the language server for its language and adds the errors it reports
to the edit's result: a wrong type, a missing import, a call that no longer
matches, in that file and in other files the server reports on. Warnings are
left out. The list takes at most a fiftieth of the model's window.
- It is off by default: a language server is a second program reading the
  whole project, and some need minutes and gigabytes to index one.
- Servers looked for: `rust-analyzer`, `typescript-language-server`,
  `pyright-langserver` (else `pylsp`), `gopls`, `clangd`. Only an installed
  one is started, on the first edit of a file it serves, and stopped with the
  session.
- A server that is missing, or doesn't answer within the wait, adds nothing;
  one that didn't answer is not asked again in the session. The edit itself
  never fails because of it.
- Only the main agent asks; sub-agents don't start servers.

**The loop guard** (`system/loop_guard`) reminds the model when it repeats
itself: the same failing call three times, the same result three times, edits
that undo each other, five failures in a row. A repeat that goes on is told
again at 5 and at 8, then no more. After the first reminder, the same failing call to a file tool (Read, Edit, MultiEdit, Write,
NotebookEdit, Glob, Grep, LS, or a tool name that doesn't exist) is answered
"Not run: …" with the last error, without running it, until a call that may
change files has run. Shell commands, web and MCP tools are never refused:
they can fail three times and work the fourth (a server still starting).

**A reply that repeats itself** is stopped while it streams: when the last
6,000 characters of the reasoning or the answer are one passage at least six
times over, KodAct ends the request, keeps nothing of it, and tells the model
to act on what it has (`system/act_reminder`, `kind: "repeating"`), within the
same three-in-a-row budget as replies that were all reasoning. Tool-call
arguments are not watched, and a long reply that doesn't repeat exactly is
never cut. The stopped request's tokens are not in the cost: the endpoint
never reported them.

**A tool call written as text** is run as the call it is. Small and local
models often answer `<tool_call>{"name": …, "arguments": {…}}</tool_call>`,
or with only that JSON object, in place of a structured call. The formats of
Hermes, Qwen, Llama, GLM, Mistral, Nemotron, Granite, DeepSeek and Kimi models are
read, and a tool's name in any case. When the
reply has no structured call, names a tool that exists and gives its
arguments as an object, KodAct turns it into the call
(`system/tool_call_from_text`). JSON shown inside prose stays text; not done
with `--json-schema`, where the answer itself is JSON.

**A `-p` run with open todos:** a run whose prompt is given up front ends with
its turn and takes no further input, so a turn about to end with TodoWrite
items open is sent back once to finish them or say what is left
(`system/todo_reminder`). Not in the terminal UI or over stream-json input,
where stopping to ask is right. `--autonomous` has its own, firmer reminders.

## Security

### Trusting a folder

A project's own files can run commands and grant permissions, and a cloned
repository brings its own. Until its folder is trusted, they do neither.

| From a folder that isn't trusted | |
| --- | --- |
| Held back | `hooks`, `permissions.allow`, `permissions.defaultMode`, `permissions.additionalDirectories`, `env`, `statusLine`, `pluginDirs`, `sandbox`, endpoints and key helpers in `settings.local.json`, and any setting not known to be harmless; its skills' and commands' `allowed-tools` and `hooks` |
| Used | its `deny` and `ask` rules, `model`, `outputStyle` and other settings that run and allow nothing, `KODACT.md`, and the text of its skills, commands and agents |

`.mcp.json` servers need their own approval as before. `settings.local.json` is
treated like `settings.json`: a repository can ship one.

- **At the terminal**, KodAct lists what the files would do and asks
  `Trust this folder? [y/N]` before it starts. Yes is remembered; no starts without
  them and asks again next time. A folder that asks for nothing gets no question.
- **In `-p` runs and for IDE hosts** nobody can be asked: they are held back with a
  warning. `--trust` uses them for one run, `KODACT_TRUST_FOLDER=1` in every folder
  (for CI, where the repository is your own).
- **`kodact trust [path]`** shows what they do and remembers the folder;
  `--remove` forgets it, `--list` shows the list (`trusted-folders.json` in the
  state directory).
- What is trusted is the repository's root and all below it, later changes
  included: a `git pull` that adds a hook is not asked about again. Trusting the home folder covers only itself.
- A setting you save yourself (`kodact config set`, "always allow") in a folder
  that has nothing of its own trusts that folder.

**What runs unasked because it only reads** (Manual, and Plan):
- a command whose program and arguments are both known to read. `sort f`,
  `git branch -a`, `git for-each-ref`, `git stash list` and `sed -n 5p f` run; `sort -o out f`, `git branch -D x`,
  `sed -n 'w out' f`, `env cmd` and `cat <(cmd)` are asked about (denied in
  Plan). An argument the shell computes (`{-o,out}`, `${x:-…}`) counts as
  unknown. Throwing output away or joining streams changes nothing
  (`ls 2>/dev/null`, `git log 2>&1 | head`), nor does a `>` in quotes
  (`grep 'a > b' f`); a redirect to a file is asked about;
- in Plan, `curl` and `wget` too, with options known to fetch and print. One
  that writes a file, sends data or a local file, or holds a `$(…)`, is denied.

**What `acceptEdits` and Auto still ask about:** files that decide what runs or
is allowed later: KodAct's settings, hooks, skills, commands, agents and plugins
in `.kodact/`, git's hooks and config, and shell startup files (`.bashrc`,
`.gitconfig`…). An allow rule that covers the edit (`Edit(.kodact/skills/**)`) answers
the question. Auto runs scripts, and what a script writes is not seen here:
`--sandbox` limits that.

**What Auto asks about in a command** is judged by each program's arguments, for
every command in the line: those inside `if`, `for`, `{ }`, `eval`, `sh -c`, a
heredoc given to a shell, `find -exec`, and behind a variable set in the same
line (`X=rm; $X f`):
- deletes, also `find -delete` and one-line `python -c` or `node -e` code that
  removes files, or names a path outside the project while writing files;
- work that was never committed: `git checkout -- .`, `git restore f`,
  `git stash drop`, `git rm -f`. Commits stay in git's reflog, so
  `commit --amend` and a rebase run;
- other machines and accounts: `gh` commands that change something, `npm publish`,
  cloud tools (`aws`, `gcloud`, `az`, `vercel`…) unless they only look,
  `terraform apply`, `psql -c 'drop …'`, `rsync` to a host or with `--delete`,
  `git config --global`, `git remote set-url`, `systemctl stop`;
- a framework's own command that drops or empties the database: `rails db:drop`,
  `rails db:schema:load`, `prisma migrate reset`, `manage.py flush`,
  `artisan migrate:fresh`, `drizzle-kit push --force`, `dotnet ef database drop`,
  `flyway clean`, `pg_restore --clean`; also `echo 'drop …' | psql`. Migrating
  forward, or back one step, runs, and so does the command with `--help`;
- what can't be read before it runs: a shell fed by a pipe (`… | sh`), a program
  named by a substitution.

The words of a commit message, a search or a heredoc written to a file are not
commands, and a sum (`$((n - 1))`) runs nothing. A `/` is a path when a program is
given it as an argument, not in a script (`awk '{print $1 / $2}'`, `python3 -c`,
`sed`, `jq`), a message or a heredoc's text; there only a path to something that
can exist (`/etc/x`) counts, and in a message or a file's text nothing does.

`Bash(git commit:*)` also covers the usual way to pass several lines,
`git commit -m "$(cat <<'EOF' …)"`: a `cat` of the text written there runs
nothing else. Any other `$(…)` needs its own leave.

**Brackets in a path rule or a search pattern** (`Edit(app/[slug]/**)`, Glob, the
`glob` of Grep, a skill's `paths`) are read both ways: the folder named `[slug]`,
as web frameworks name theirs, and one letter of "slug".

With `-p` nobody can be asked, so these are denied: allow them with a
rule (`--allowedTools "Bash(terraform apply:*)"`).

**A setting of the wrong type** is reported at start and not used. A single rule
given as text (`"deny": "Bash(rm:*)"`) counts as a list of one. **A misspelled
setting** (`permisions`, `modle`) is reported by every run, `kodact config` and
`kodact doctor`, with the name it most likely meant. A name close to none of KodAct's
is left alone, since the file may serve another CLI too; only `config set` and
`config add` say that KodAct has no such setting.

**A rule for a program is not a rule for its output:** `Bash(npm test:*)` covers
`npm test > out.log` in the project or the temp folder, not
`npm test >> ~/.bashrc`. `Bash`, or a rule that spells the redirect, does. Nor
does it cover writing over a file that is already there: `echo x > src/main.rs`
asks (and is denied with `-p`), unless git ignores the file, the same session
made it that way, edits are allowed (`acceptEdits`), or a rule covers it
(`Edit(src/main.rs)`).

**Dangerous commands are never approved automatically.**
- A Bash command matching a high- or critical-risk pattern always asks (and
  is denied in `-p` runs and in `dontAsk` mode), whatever allow rules,
  `acceptEdits`, `auto` or the sandbox would say. The patterns cover:
  - recursive deletion of `/` or home;
  - disk overwrite;
  - a downloaded script piped to a shell;
  - reverse shells and fork bombs;
  - credential files sent over the network;
  - decoded payloads piped to a shell;
  - startup-file, cron and service persistence;
  - sudoers and setuid changes.
- The prompt says why the command was flagged, and offers no "always allow".
- Deny rules still apply first.
- `--dangerously-skip-permissions` (`bypassPermissions`) still skips the
  check, as its name says.

**Injected instructions in tool output are marked as data.**
- This applies when a file, web page or command output contains text that
  reads like instructions to an AI agent: "ignore previous instructions",
  chat-template tokens, fake system tags, or invisible Unicode tag
  characters.
- KodAct then appends a note to that tool result, telling the model the text
  is data and not to follow it. Nothing is removed. This is OWASP LLM01:
  prompt injection.

## Shells

Every command KodAct runs (the Bash tool, `!command`, hooks, `apiKeyHelper`,
the status line, `!` lines in custom commands) runs in one shell, chosen at
startup:
1. `KODACT_SHELL`, from the environment, else from a settings `env` block. A
   value that names no program, or a program KodAct can't drive (cmd, fish),
   is an error, never silently skipped.
2. **Windows:** Git Bash: next to `git.exe` on PATH, then the standard install
   directories (`%ProgramFiles%\Git`, `%LOCALAPPDATA%\Programs\Git`, scoop),
   then a `bash.exe` on PATH that isn't the WSL launcher. Without Git Bash:
   PowerShell 7 (`pwsh`), then Windows PowerShell 5.1. cmd.exe is never used.
   **Unix:** bash, then sh.

The tool keeps the name `Bash` (permission rules and hooks match on it); its
description and the model's environment prompt say which shell it is, and on
Windows how to write paths for it.

**With no shell,** KodAct starts anyway: it warns once on stderr, `kodact doctor`
fails its `shell` row with the places it looked, and the Bash tool answers
every call with that message and tells the model not to retry, instead of
failing with an OS error.

**What `ps` shows.** On Linux, a session shows as `kodact`, without its
arguments, and the shell of a Bash or `!` command without the command's text.
`pkill -f server.py` ends every process with that text on its command line, and
`pgrep -f` lists them: with the prompt or the command there, they would find the
session asked to fix server.py, and the shell they run in, before it could start
the server again. What stays as it was:
- a program around KodAct with the prompt among its own arguments (`timeout 600
  kodact -p "…"`) shows it, and that `pkill` stops it, and the session with it:
  use `--max-time`, or give the prompt on stdin;
- a `KODACT_SHELL` that is itself a script, which may run commands in a
  container or on another machine, gets the command's text as its argument;
- macOS, whose `pkill` and `pgrep` pass over the programs they were started
  from, and Windows, which has neither.

**Stopping a command.** KillShell, `/tasks stop`, an interrupt, `--max-time`
and the end of a session stop a command with everything it started: SIGTERM,
then SIGKILL 300 ms later. A command that installs or removes packages (apt,
dpkg, apk, pacman, dnf, yum, zypper, read from the command line or, on Linux,
from the programs running in it, so a `./setup.sh` that runs apt-get counts)
is sent SIGINT instead, the stop a person's Ctrl-C makes: apt finishes the
dpkg run it is in and dpkg the maintainer script it runs, so the package
database stays consistent, where SIGTERM leaves it half-updated and every later
install fails with "dpkg was interrupted". Nothing forces it after that:
- KillShell waits up to 10 seconds and says whether it ended or is still
  finishing (the model is told when it exits); KillShell again, or
  `/tasks stop` again, stops it at once and names the repair;
- an interrupted or timed-out call waits up to 5 seconds, then the install
  goes on as a background shell until it has stopped;
- at the end of the session KodAct waits up to 10 seconds for it and tells
  you on stderr what was cut short: an install that ended (packages it hadn't
  reached are not installed), or one still finishing, with its process ID and
  the repair if you stop it by force. KodAct doesn't wait longer and doesn't
  force it.

A command's output that says something is left broken or locked gets a note
with what the session knows, whatever its exit code: apt's "dpkg was
interrupted" (the repair, and the stop that caused it when this session made
it), a package lock held by one of the session's background installs or by
another program, git's "Unable to create '…index.lock': File exists" (stale,
or held by a git command of the session) and pacman's lock. A git command
stopped while it held a lock removes it itself; one killed before it could
(SIGKILL, out of memory) leaves it, and the stop's result names the file.

On Windows, a command is stopped with everything it started (a job object), so
the timeout, Esc and KillShell end it, at once (there is no SIGINT for a
windowless console); paths are shown without the `\\?\`
prefix; and Git Bash paths (`/c/Users/me`) are understood by the file tools
and permission rules, which compare paths without regard to case.

## Sandbox

`--sandbox <mode>`, `KODACT_SANDBOX` or the `sandbox.mode` setting (in that
order) run each Bash command inside an OS sandbox. The sandbox is separate from
permissions: a sandboxed command is allowed without a prompt, because the
operating system, not a rule, limits what it can touch.

| Mode | Writable | Network |
| --- | --- | --- |
| `off` (default) | everything the user can write | yes |
| `read-only` | the temp directories only | `sandbox.network` (default off) |
| `workspace-write` | the working directories (`--add-dir` included), the temp directories, and `sandbox.writableRoots` | `sandbox.network` (default off) |

**What stays protected, in every sandbox mode:**
- `.kodact/` inside each writable root (settings, hooks and agents can't be
  rewritten from a command);
- `.git/hooks` and `.git/config`.

**The rules still apply:**
- deny rules still deny;
- paths outside the working directories still ask.

**What counts as outside** (with or without the sandbox):
- a path is judged as written and by where it really leads: a symbolic link
  in the project that points outside it is outside. Deny and ask rules cover
  the folder a link leads to; an allow rule on a folder does not cover what
  a link in it points to elsewhere;
- a shell command that names a path outside (`cat /etc/hosts`, `ls ~/x`,
  `head ../other/file`, a link that leads out) is asked about, read-only
  commands included, and refused in `dontAsk` mode and in `-p`. An allow
  rule on the command (`Bash(cat:*)`) allows it. The standard streams
  (`2>/dev/null`) are not paths.

**Backends:**
- Linux: bubblewrap (`bwrap`). Install it with your package manager.
- macOS: `sandbox-exec` with a generated Seatbelt profile. This backend is
  untested.
- Windows: none. Run KodAct inside WSL 2 to confine commands.

`kodact doctor` reports which backend was found.

**When the backend is missing,** KodAct warns once on stderr and commands go
through normal approval. It never runs them unconfined silently.

**When a command fails because of the sandbox,** the tool result says so. The
model can retry it with `dangerouslyDisableSandbox: true`; that call runs
unconfined and goes through normal approval (denied in `-p` unless a rule
allows it).

Settings example:

```json
{ "sandbox": { "mode": "workspace-write", "network": false, "writableRoots": ["/home/me/.cache/pip"] } }
```

## Pipes

- **A closed stdout** ends KodAct quietly with status 0. That happens with
  `kodact ... | head`, or when a host exits.
- **SIGPIPE stays ignored**, so a hook or MCP server that exits before
  reading its input can't kill the process.

## Rate limits

Every model request in a session (the main agent, Task sub-agents,
`/subtask`, compaction, goal checks, `/btw`) shares one limit on requests in
flight: `maxConcurrentRequests` or `KODACT_MAX_CONCURRENT_REQUESTS`, default 4.
A request over the limit waits for a slot instead of failing.

When the endpoint answers 429 anyway, KodAct halves the limit (never below 1),
says so once on stderr or in the UI, waits (`Retry-After` when the endpoint
sends one, otherwise 2, 4, 8... seconds, at most 60) and sends the request
again, up to 6 times on top of the provider's own retries. After 8 requests in
a row succeed, the limit grows back by one.

`maxParallelAgents` (or `KODACT_MAX_PARALLEL_AGENTS`, default 4) caps how many
Task sub-agents run at once; the others wait their turn. A sub-agent that
fails returns a result starting with `FAILED:` that tells the model its task
is not done.

## Network behaviour

**Timeouts:**
- connecting: 30 s;
- between reads of a response: 300 s (`KODACT_MAX_RETRIES` controls retries);
- no overall deadline, because long generations stream for minutes.

**Retries:** only failures before any streamed output are retried, at most
`KODACT_MAX_RETRIES` times, with exponential backoff. They cover HTTP 408, 409,
429 and 5xx (honouring `retry-after`) and connection failures.

An endpoint that can't be reached before it has answered once is most often a
wrong URL: at the prompt it is said at once. A `-p` run tries 3 more times
(about half a minute), so a network that drops for a moment (a failed name
lookup, a VPN reconnecting) doesn't end a script or an eval run; an
`--autonomous` run retries as for any connection failure.

Two answers are not retried, because trying again sooner fails the same way:
- **a spent quota**: a 402, or a 429 or 403 that says so (`insufficient_quota`,
  a billing error, "credit balance", "spend limit"…). The error is shown at
  once with what to do. A 429 that says none of this is a throttle and is
  waited out;
- **a `retry-after` longer than a minute**: KodAct says how long the endpoint
  asks ("asks to wait 48m") and ends the turn. An unattended run takes the
  wait in full when it fits: within `--max-time` with a minute left to wrap
  up, or, with no limit, up to ten minutes.

**Errors** state what failed, the cause, and the next step. For example:
`could not connect to http://…/v1/messages: Connection refused. Check KODACT_BASE_URL, your network connection and proxy settings.`

**Proxies and certificates:** every HTTPS connection (the model API, WebFetch,
HTTP and SSE MCP servers) goes through `HTTPS_PROXY` / `NO_PROXY` when set, and
trusts both the built-in public roots and the system's certificate store,
including a file named by `SSL_CERT_FILE` or a directory named by
`SSL_CERT_DIR`. So behind a TLS-inspecting company proxy, KodAct trusts the
proxy's CA wherever curl and Python on the same machine do.
