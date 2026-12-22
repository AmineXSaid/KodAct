//! The UI's state: what is being typed, what streams in, the dialog that is
//! open, and the lines waiting to go into the terminal's scrollback. Keys and
//! session events change it; the screen is drawn from it.

use kodact_core::glyphs;
use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use kodact_core::commands::picker::{Choice, Pick, Picker};
use kodact_core::commands::screens::{FieldKind, Form, RowAction, Screen};
use kodact_engine::{EngineEvent, NoticeLevel, PermissionAnswer, PermissionPrompt};
use kodact_permissions::PermissionMode;
#[cfg(test)]
use kodact_permissions::Suggestion;
use kodact_types::{ApiMessage, ContentBlock, Delta, Role, StreamEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::editor::Editor;
use super::text::{Markdown, Theme};

pub use super::format::*;
pub use super::layout::*;

/// A slash command for the `/` menu.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandInfo {
    pub name: String,
    pub args: String,
    pub description: String,
}

/// Options a dialog's selection moves by on PageUp and PageDown.
const DIALOG_PAGE: usize = 10;

/// What the status line shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusView {
    pub model: String,
    pub mode: String,
    pub cwd: String,
    /// The git branch checked out in `cwd` now (empty outside a repository). Read with
    /// each snapshot: the session changes directory (`/cd`) and branches change under it.
    pub branch: String,
    pub cost: f64,
    /// Some usage came from a model without a known price: `cost` is a lower bound.
    pub cost_unknown: bool,
    /// Context used, in percent of the model's window.
    pub context_pct: Option<u8>,
    /// Some context is in use (so 0% means "under 1%").
    pub context_used: bool,
    /// The model's context window, so the meter can follow a turn's requests.
    pub window: u64,
    /// Tokens in context now, and where automatic compaction runs: the gauge shows the
    /// room left between them.
    pub context_tokens: u64,
    pub compact_at: u64,
    /// The window is KodAct's guess (an unknown model the endpoint gave no size for).
    pub window_guessed: bool,
    /// Tokens this session has used so far (every request's input and output), for
    /// a model without a price.
    pub session_tokens: u64,
}

/// From the session task to the UI.
pub enum UiEvent {
    Engine(EngineEvent),
    /// A question for the person (permission, AskUserQuestion, plan approval).
    Ask {
        prompt: PermissionPrompt,
        reply: oneshot::Sender<PermissionAnswer>,
    },
    /// An interactive terminal prompt (password, passphrase, confirmation) from a running command.
    ShellInput {
        prompt: String,
        masked: bool,
        reply: oneshot::Sender<Option<String>>,
    },
    /// A local answer (a slash command) or an error to show.
    Reply {
        text: String,
        is_error: bool,
    },
    /// The answer of an action command (`/status`, `/plugin`, `/reload-plugins`): shown as a
    /// toast or a panel, never written into the conversation.
    Action {
        text: String,
        is_error: bool,
    },
    Status(StatusView),
    Commands(Vec<CommandInfo>),
    /// Every skill's name (at the start, and after `/reload-skills` or a plugin change).
    Skills(Vec<String>),
    /// The project's files, for `@` completion.
    Files(Vec<String>),
    /// The `theme` setting changed (`/theme`).
    Theme(String),
    /// The UI's style (`tuiStyle`): how its pages and lines are laid out.
    Look(String),
    /// The session's name (`--name`, `/rename`), for the terminal title.
    Title(String),
    /// Open this file in the person's editor, then reload memory (`/memory edit`).
    EditMemory(std::path::PathBuf),
    /// Run `kodact <args>` on the terminal, then reload plugins (`/plugin add`, ...).
    PluginCommand(Vec<String>),
    /// Put this text on the clipboard (`/copy`).
    Copy(String),
    /// The `statusLine` command's output, or `None` when there is none.
    StatusLine(Option<String>),
    /// Choices for a command typed without its argument (`/model`, `/resume`, ...).
    Picker(Picker),
    /// A screen for a command typed without arguments (`/diff`, `/context`, `/hooks`, `/agents`).
    Screen(Screen),
    /// The conversation on screen was replaced (`/clear`, `/resume`, `/rewind`, or one
    /// loaded at start): the screen starts over and shows `replay`, the conversation
    /// as it is now. `recent` is the newest other conversations here, for the front
    /// page; `echo` is the command that did it, written again after the replay.
    Reset {
        replay: Vec<kodact_types::Message>,
        recent: Vec<(String, String)>,
        echo: Option<String>,
    },
    /// The session started work by itself (a scheduled task).
    Busy,
    /// The session is ready for the next input.
    Idle,
    /// The session ended (`/exit`).
    Exit,
}

/// An `API Error: ...` notice as a person would say it: a headline (what went wrong,
#[derive(Debug, PartialEq)]
pub enum Action {
    Send(String),
    /// Send a prompt with attached images (`--image` or clipboard paste).
    SendWithImages(String, Vec<super::clipboard::AttachedImage>),
    /// Read an image from the system clipboard (`Ctrl+V` / `Alt+V`).
    PasteImage,
    /// Ask the session for the picker of this command text (a second step).
    Picker(String),
    Interrupt,
    SetMode(PermissionMode),
    Exit,
}

/// One AskUserQuestion question.
#[derive(Debug, Clone)]
struct Question {
    question: String,
    options: Vec<(String, String)>,
    multi: bool,
}

#[derive(Debug)]
enum DialogKind {
    Permission {
        always: Option<String>,
        /// What a destructive command would do (`deletes files: build/`): the answer
        /// starts on Deny, and only `y` allows it.
        danger: Option<String>,
        /// A file or folder that holds credentials (`~/.ssh/id_rsa`): allowed once at most, and
        /// the answer starts on Deny.
        secret: Option<String>,
    },
    Plan,
    Questions {
        questions: Vec<Question>,
        at: usize,
        answers: serde_json::Map<String, Value>,
        picked: Vec<bool>,
    },
    /// Typing filters the rows.
    Picker {
        picker: Picker,
        filter: String,
    },
    /// `/manager`: the session's agents (tui/manager.rs). `sel` is the highlighted agent's id:
    /// the highlight stays on that agent when the list's order changes (one that finishes moves
    /// below the running ones). `confirm` is the question waiting for y/n and the command a yes runs.
    Manager {
        sel: String,
        confirm: Option<(String, String)>,
    },
    /// A screen: scrolling rows, some with an action (docs/TUI.md, "Screens").
    Viewer {
        screen: Screen,
        /// The highlighted row.
        cursor: usize,
        /// The first row shown.
        top: usize,
        /// Rows jumped from, for Esc.
        back: Vec<usize>,
    },
    /// Inputs that fill in a command.
    Form {
        form: Form,
        /// The field being edited.
        at: usize,
    },
    /// Interactive terminal input (password, passphrase, confirmation).
    ShellInput {
        prompt: String,
        masked: bool,
        input: String,
        reply: Option<oneshot::Sender<Option<String>>>,
    },
}

/// An open question for the person.
pub struct Dialog {
    /// The question being answered (none for a picker).
    prompt: Option<PermissionPrompt>,
    reply: Option<oneshot::Sender<PermissionAnswer>>,
    kind: DialogKind,
    selected: usize,
    /// Preview scroll offset (used by permission dialogs).
    scroll: usize,
    /// "Type an answer" in a question.
    typing: Option<Editor>,
}

/// Ctrl+R: a search back through prompt history.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Search {
    pub query: String,
    /// The history entry shown.
    pub hit: Option<usize>,
    /// What was typed before the search, for Esc.
    draft: String,
}

/// Ctrl+F: search through the discussion transcript.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Find {
    pub query: String,
    /// 0-based index into matching wrapped lines (newest-first).
    pub current: usize,
    /// Total matching wrapped lines (updated by `Full`).
    pub total: usize,
}

/// The keyboard shortcuts (`?` on an empty prompt, `/keybindings`).
/// Each row: its default keys, what they do, and the actions it covers (a row may
/// cover two, as "start / end of line" does).
pub const KEYS: &[(&str, &str, &[&str])] = &[
    ("Enter", "Send (queued while a turn runs)", &["submit"]),
    ("Shift+Enter, Alt+Enter, Ctrl+J, \\ Enter", "New line", &["newline"]),
    ("Esc", "Interrupt the turn; close a menu; cancel a dialog", &["cancel"]),
    ("Esc Esc", "On an empty prompt: rewind (/rewind)", &[]),
    ("Ctrl+C", "Clear the input; interrupt the turn; twice on an empty prompt: exit", &["interrupt"]),
    ("Ctrl+D", "Exit (empty prompt)", &["exit"]),
    ("Shift+Tab", "Cycle the permission mode: default, accept edits, plan", &["cycleMode"]),
    ("Up / Down", "Move between lines; earlier prompts", &[]),
    ("Ctrl+R", "Search earlier prompts", &["historySearch"]),
    ("Ctrl+F", "Search in the discussion", &[]),
    ("Tab", "Complete a / command or an @ path", &["complete"]),
    ("@", "Mention a file (a menu of project paths)", &[]),
    ("!", "At the start: run a shell command", &[]),
    ("/", "At the start: a command (the menu lists them)", &[]),
    ("Ctrl+A / Ctrl+E, Home / End", "Start / end of line", &["lineStart", "lineEnd"]),
    ("Ctrl+W, Alt+Backspace", "Delete the word before the cursor", &["deleteWord"]),
    ("Ctrl+U / Ctrl+K", "Delete to the start / end of the line", &["killToStart", "killToEnd"]),
    ("Alt+B / Alt+F, Ctrl+Left / Ctrl+Right", "Word left / right", &["wordLeft", "wordRight"]),
    ("Ctrl+L", "Redraw the screen", &["redraw"]),
    ("Ctrl+B", "Show or hide the sidebar (full screen, 140+ columns)", &["toggleSidebar"]),
    ("Ctrl+O", "Show or hide thoughts and full tool output", &["toggleDetails"]),
    ("Alt+C", "Copy the latest fenced code block (/copy code picks when multiple)", &[]),
];

/// The shortcuts in effect, one per line: the defaults, or with `keybindings.json`
/// the keys each action has now, and the user's own bindings.
pub fn keys_text(keymap: &super::keys::Keymap) -> String {
    let rows: Vec<(String, String)> = KEYS
        .iter()
        .map(|(k, what, actions)| {
            // With bindings of the user's, every action of the row shows the keys it has
            // now. A row of two actions used to keep its default text, so a key bound to
            // "lineStart" or "wordLeft" was missing from the table that lists the keys.
            let keys = if actions.is_empty() || keymap.is_default() {
                k.to_string()
            } else {
                actions.iter().map(|a| keymap.keys_for(a).join(", ")).collect::<Vec<_>>().join(" / ")
            };
            (keys, what.to_string())
        })
        .collect();
    let w = rows.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0);
    let mut lines: Vec<String> = rows.iter().map(|(k, what)| format!("{k:<w$}  {what}")).collect();
    if !keymap.is_default() {
        lines.push(String::new());
        lines.push(format!("Custom bindings from {}.", kodact_config::config_dir().join("keybindings.json").display()));
        let unbound = keymap.unbound();
        if !unbound.is_empty() {
            lines.push(format!("Unbound: {}.", unbound.join(", ")));
        }
    }
    lines.join("\n")
}

const TERMINAL_SETUP: &str = "Shift+Enter starts a new line when the terminal reports it as its own key. KodAct asks \
for this through the keyboard protocol that kitty, WezTerm, foot, Ghostty, Alacritty and iTerm2 (with \
\"Report keys using CSI u\" on) support.\n\nWhere it isn't available, these always start a new line: Alt+Enter \
(Option+Enter on macOS, with \"Use Option as Meta key\" on), Ctrl+J, or \\ then Enter.\n\nInside tmux, add \
`set -s extended-keys on` and `set -as terminal-features 'xterm*:extkeys'` to ~/.tmux.conf.";

/// `/terminal-setup`: whether Shift+Enter works here, and the ways around it.
/// `install` says what `/terminal-setup install` would change here (empty: nothing it can).
pub fn terminal_setup_text(keyboard_protocol: bool, install: &str) -> String {
    let now = if keyboard_protocol {
        "This terminal has the keyboard protocol on: Shift+Enter works."
    } else {
        "This terminal didn't turn the keyboard protocol on, so Shift+Enter may arrive as Enter."
    };
    match install {
        "" => format!("{now}\n\n{TERMINAL_SETUP}"),
        _ => format!("{now}\n\n{install}\n\n{TERMINAL_SETUP}"),
    }
}

/// Rows the `@` menu offers at most.
const FILE_MATCHES: usize = 50;

/// Two presses of Esc or Ctrl-C within this make the second one count.
const DOUBLE_PRESS: Duration = Duration::from_millis(800);

/// How much of a command its approval shows, to scroll through. What is left out is counted.
const COMMAND_LINES: usize = 2000;

pub struct App {
    /// Tool calls of this turn by id (name, input), so each result is shown the way its tool needs.
    calls: std::collections::HashMap<String, (String, Value)>,
    /// What each finished sub-agent ran on, by its call's id, for its row's badge.
    ran_on: std::collections::HashMap<String, RanOn>,
    /// Calls the person refused in the permission dialog: shown as refused, not as failed runs.
    denied: std::collections::HashSet<String>,
    /// An outage's first retry is in the scrollback: the next ones are counted on the spinner.
    retry_noted: bool,
    /// Every sub-agent of the session, in the order started, for `/manager`.
    pub agent_log: Vec<AgentRecord>,
    /// Where the latest turn's agents start in [`agent_log`](Self::agent_log): the sidebar's
    /// lanes show them (and any still running) until the next turn begins.
    pub agents_from: usize,
    /// The mode and the model the last turn's summary named: the next names them again only
    /// when they change, since the input's panel always shows them.
    summary_named: Option<(String, String)>,
    /// The open screen is an action command's answer, to read: typing goes on in the input.
    answer_panel: bool,
    /// Tool calls still running, in call order: their header waits in the live
    /// region with a turning dot, and goes to scrollback with its result.
    pub running: Vec<Running>,
    pub theme: Theme,
    pub editor: Editor,
    /// Big pastes, folded in the input to `[Pasted text #N …]` and put back when sent.
    pastes: Vec<String>,
    /// A conversation is being drawn again (a resume, a rewind): its calls' times aren't known.
    replaying: bool,
    pub status: StatusView,
    pub busy: bool,
    pub busy_since: Option<Instant>,
    /// When the main session last heard from the endpoint (a stream event, a reply, a tool
    /// result): the spinner says how long the endpoint has been silent, so a stuck request
    /// doesn't read as a model at work.
    pub last_data: Option<Instant>,
    /// The endpoint call being retried: attempt, the most allowed, and when the next try goes.
    pub retry: Option<(u64, u64, Instant)>,
    /// What the session is doing, for the spinner: "Thinking", "Running Bash", ...
    pub activity: String,
    pub queued: VecDeque<String>,
    /// Lines waiting to be written into scrollback.
    pub pending: Vec<Line<'static>>,
    /// The current answer's unfinished last line.
    pub live: String,
    md: Markdown,
    /// The next answer line is the first of its block (it gets the marker).
    first_line: bool,
    /// Text streamed for the current message (its complete copy isn't written again).
    streamed: bool,
    /// The usage the current request reported so far (its start, then its deltas).
    request_usage: kodact_types::Usage,
    /// The current request's reply has thinking in it: its output isn't carried into the next
    /// request (over chat completions), so the live meter leaves it out.
    request_thought: bool,
    /// The model's reasoning as it streams, shown under the prompt while it thinks,
    /// then folded into the transcript when its answer or a step begins.
    pub thought: String,
    /// When the current reasoning began, for "Thought for 4s".
    pub thought_since: Option<Instant>,
    /// When the open question was asked: the wait shown is the person's, not the turn's.
    pub asked_at: Option<Instant>,
    /// The last line already written to the terminal is blank.
    printed_blank: bool,
    pub dialog: Option<Dialog>,
    commands: Vec<CommandInfo>,
    files: Vec<String>,
    pub search: Option<Search>,
    pub find: Option<Find>,
    pub menu_selected: usize,
    menu_dismissed: bool,
    last_esc: Option<Instant>,
    last_ctrl_c: Option<Instant>,
    /// A short hint in the status line ("Press Ctrl-C again to exit").
    pub hint: Option<(String, Instant)>,
    /// An action command's one-line answer, in the status line for `TOAST_FOR`: its text,
    /// whether it is an error, and when it came.
    pub toast: Option<(String, bool, Instant)>,
    /// A built-in command sent but not shown: it is written as a prompt only if it turns into
    /// one (the engine accepts a prompt for it), and stays out of the conversation otherwise.
    unechoed: Option<String>,
    /// The action command whose answer is awaited, for the panel's title.
    action: Option<String>,
    /// A mode change not yet noted in the transcript: the mode it left, and whether a turn
    /// was running. Shift+Tab cycles through several modes; only where it lands is written,
    /// once, when the next prompt goes out or the running turn prints again.
    mode_note: Option<(PermissionMode, Instant, bool)>,
    /// Shift+Tab reached Dangerous and waits for `y` before turning it on.
    pub danger_armed: bool,
    /// Dangerous mode was confirmed this session (or the session was launched in it, or
    /// with `--allow-dangerously-skip-permissions`): Shift+Tab goes to it without asking.
    pub danger_confirmed: bool,
    /// Managed settings disable Dangerous mode (`disableBypassPermissionsMode`): the cycle skips it.
    pub danger_blocked: bool,
    pub exit: bool,
    pub dirty: bool,
    /// Colour is allowed at all (not `NO_COLOR` or `--color never`).
    color_ok: bool,
    /// Text for the loop to put on the clipboard.
    pub clipboard: Option<String>,
    /// The `statusLine` command's output.
    pub status_text: Option<String>,
    /// Rows a screen showed last time it was drawn (PageUp/PageDown move by this).
    pub viewer_page: std::cell::Cell<usize>,
    /// Rows the open screen took when last drawn, after wrapping: what its scroll keys count.
    pub viewer_rows: std::cell::Cell<usize>,
    /// Inner width a screen was last drawn at (the `/diff` viewer lays its rows out at it).
    pub viewer_inner_w: std::cell::Cell<usize>,
    /// The change the open approval dialog's edit would make, as `structuredPatch` hunks with
    /// the file's line numbers: worked out once when the dialog opens (`diff::proposed_hunks`).
    edit_hunks: Option<Vec<Value>>,
    /// How far the open approval dialog's preview scrolls, as last drawn: its rows past the ones
    /// shown at once. Set by the drawing, which alone knows the width and so the rows.
    pub dialog_preview_scroll: std::cell::Cell<usize>,
    /// `/diff` shows the old and new sides left and right (`s` toggles unified).
    pub diff_split: bool,
    /// Key bindings in effect (`keybindings.json`).
    pub keymap: super::keys::Keymap,
    /// The UI's style.
    pub look: super::look::Look,
    /// Sub-agents that finished this turn, for the line that waits on the rest.
    pub agents_done: usize,
    /// The endpoint said the model isn't there: the session row marks it until a
    /// request gets through or the model changes.
    pub model_down: bool,
    /// The turn so far: model requests, and the spend and tokens when it began.
    turn_requests: usize,
    turn_tokens_from: u64,
    /// The tool call the model is writing now: its name and its input so far.
    preparing: Option<(String, String)>,
    /// Something has been sent this session (the placeholder then asks for a reply).
    pub talked: bool,
    /// Columns the full screen sets the transcript in (0 inline): the live rows follow it.
    pub transcript_indent: usize,
    /// The front screen is showing: nothing sent yet. The input is a centred box under the wordmark.
    pub front: bool,
    /// The welcome page's suggestion card that has the keyboard (Tab or ↓ from an empty prompt).
    pub card: Option<usize>,
    /// The last full-screen draw showed the suggestion cards (a short window, an inline
    /// screen or a long note leave them out, and then they must not take keys).
    pub cards_drawn: std::cell::Cell<bool>,
    /// The full screen's transcript is scrolled up from its end: the agents board folds to one
    /// line so the conversation gets the window (set by the full screen before each draw).
    pub scrolled_up: std::cell::Cell<bool>,
    /// No earlier conversation in this folder: the welcome shows an example request.
    pub first_run: bool,
    /// The sidebar is open (Ctrl+B, full screen from [`SIDEBAR_MIN_COLS`] columns).
    pub sidebar: bool,
    /// The session's title for the sidebar: its first prompt, on one line.
    pub title: String,
    /// MCP servers and their state: (name, status).
    pub mcp: Vec<(String, String)>,
    /// How many tools each MCP server brings, by server name, for the sidebar.
    pub mcp_tools: std::collections::HashMap<String, usize>,
    /// Every skill's name: the sidebar counts them, and a typed `/name` that is one counts as used.
    pub skills: Vec<String>,
    /// Skills used this session, most recent first, with how many times.
    pub skills_used: Vec<(String, usize)>,
    /// The model's latest plan (TodoWrite): (status, content).
    pub todos: Vec<(String, String)>,
    /// A terminal title to set before the next frame (the session's name changed).
    pub pending_title: Option<String>,
    /// A memory file to open in the editor, with the UI suspended (`/memory edit`).
    pub pending_edit: Option<std::path::PathBuf>,
    /// A `kodact plugin ...` command to run with the UI suspended (`/plugin add`, ...).
    pub pending_plugin: Option<Vec<String>>,
    /// The plan's task in progress, as the spinner says it while the model works: its
    /// `activeForm` ("Running the tests"), or its content when it has none.
    pub todo_active: Option<String>,
    /// Where requests go (`127.0.0.1:11434`), for the line under the front screen's input.
    pub endpoint: String,
    /// The git branch, for the status style's bar (empty outside a repository).
    pub branch: String,
    /// `/focus`: tool calls and their results stay out of the scrollback.
    pub focus: bool,
    /// Show expanded thoughts, uncropped diffs, and longer shell outputs (`Ctrl+O`).
    pub verbose: bool,
    /// Incremented whenever detail expansion toggles so full-screen views re-wrap in place.
    pub layout_version: u64,
    /// Whether any collapsible block (thought, truncated diff, long shell tail) was emitted.
    pub has_collapsible: bool,
    /// Whether any fenced code block was emitted in the current transcript.
    pub has_code: bool,
    /// A screen or picker waiting for an open question to be answered.
    held: Option<Dialog>,
    /// Images attached to the next prompt (`--image` or clipboard paste).
    pub pending_images: Vec<super::clipboard::AttachedImage>,
    /// True after the user forced a queued message while waiting for `TurnEnd`.
    pub forcing_queue: bool,
    /// Last rendered inner text width of the input box (0 = unbounded).
    pub input_width: usize,
    /// The conversation on screen was replaced: the loop starts the screen over before it
    /// writes [`App::pending`]. Holds the newest other conversations, for the front page.
    pub reset: Option<Vec<(String, String)>>,
}

/// What the status line says while Dangerous waits for its confirmation (fits 80 cols).
pub const DANGER_PROMPT: &str = "! Dangerous (no prompts): press y to enable, or any other key to skip";

impl App {
    pub fn new(theme: Theme, history: Vec<String>) -> Self {
        App {
            calls: Default::default(),
            ran_on: Default::default(),
            denied: Default::default(),
            retry_noted: false,
            agent_log: Vec::new(),
            agents_from: 0,
            summary_named: None,
            answer_panel: false,
            running: vec![],
            theme,
            editor: Editor::with_history(history),
            pastes: Vec::new(),
            replaying: false,
            status: StatusView::default(),
            busy: false,
            busy_since: None,
            last_data: None,
            retry: None,
            activity: String::new(),
            queued: VecDeque::new(),
            pending: vec![],
            live: String::new(),
            md: Markdown::default(),
            first_line: true,
            streamed: false,
            request_usage: Default::default(),
            request_thought: false,
            thought: String::new(),
            thought_since: None,
            asked_at: None,
            printed_blank: false,
            dialog: None,
            commands: vec![],
            files: vec![],
            search: None,
            find: None,
            menu_selected: 0,
            menu_dismissed: false,
            last_esc: None,
            last_ctrl_c: None,
            hint: None,
            toast: None,
            unechoed: None,
            action: None,
            mode_note: None,
            danger_armed: false,
            danger_confirmed: false,
            danger_blocked: false,
            exit: false,
            dirty: true,
            color_ok: theme.color,
            clipboard: None,
            status_text: None,
            viewer_page: std::cell::Cell::new(10),
            viewer_rows: std::cell::Cell::new(0),
            viewer_inner_w: std::cell::Cell::new(0),
            edit_hunks: None,
            dialog_preview_scroll: std::cell::Cell::new(0),
            diff_split: true,
            keymap: Default::default(),
            look: Default::default(),
            transcript_indent: 0,
            agents_done: 0,
            model_down: false,
            turn_requests: 0,
            turn_tokens_from: 0,
            preparing: None,
            talked: false,
            front: false,
            card: None,
            cards_drawn: std::cell::Cell::new(false),
            scrolled_up: std::cell::Cell::new(false),
            first_run: false,
            sidebar: false,
            title: String::new(),
            mcp: vec![],
            mcp_tools: Default::default(),
            skills: vec![],
            skills_used: vec![],
            todos: vec![],
            pending_title: None,
            pending_edit: None,
            pending_plugin: None,
            todo_active: None,
            endpoint: String::new(),
            branch: String::new(),
            focus: false,
            verbose: false,
            layout_version: 0,
            has_collapsible: false,
            has_code: false,
            held: None,
            pending_images: Vec::new(),
            forcing_queue: false,
            input_width: 0,
            reset: None,
        }
    }

    // ---- scrollback ----

    /// A blank line between items, unless one is already there.
    fn gap(&mut self) {
        let last_blank = match self.pending.last() {
            Some(l) => blank(l),
            None => self.printed_blank,
        };
        if !last_blank {
            self.pending.push(Line::default());
        }
    }

    pub fn take_pending(&mut self) -> Vec<Line<'static>> {
        if let Some(l) = self.pending.last() {
            self.printed_blank = blank(l);
        }
        std::mem::take(&mut self.pending)
    }

    fn commit_text_line(&mut self, raw: &str) {
        let t = self.theme;
        let lines = self.md.push(raw, &t);
        self.commit_answer_lines(lines);
    }

    /// The mark before an answer's first line: KodAct's dot, or two spaces in styles that head
    /// the answer with a time (Ledger) or keep it plain (Glow, Bare).
    fn answer_mark(&self) -> Span<'static> {
        use super::look::Look;
        match self.look {
            Look::Frame | Look::Status | Look::Card => Span::styled(format!("{} ", glyphs::ANSWER), self.theme.dim()),
            _ => Span::raw("  "),
        }
    }

    /// The local time, for the Ledger style's column.
    fn clock() -> String {
        chrono::Local::now().format("%H:%M").to_string()
    }

    /// Answer lines into scrollback: the first of a block gets the answer mark.
    fn commit_answer_lines(&mut self, lines: Vec<Line<'static>>) {
        use super::look::Look;
        let t = self.theme;
        for line in lines {
            if line.spans.first().is_some_and(|s| s.content == "╭─") {
                self.has_code = true;
            }
            // Blank lines before the answer's first words (models often open with "\n\n")
            // would get the answer mark alone on its row.
            if self.first_line && blank(&line) {
                continue;
            }
            let marker = if self.first_line { self.answer_mark() } else { Span::raw("  ") };
            if self.first_line {
                self.gap();
                // Card and Ledger head KodAct's turn.
                match self.look {
                    Look::Card => self.pending.push(Line::from(Span::styled("  kodact", t.accent()))),
                    Look::Ledger => self.pending.push(Line::from(vec![
                        Span::styled(format!("  {}  ", Self::clock()), t.subtle()),
                        Span::styled("kodact", t.accent()),
                    ])),
                    _ => {}
                }
            }
            self.first_line = false;
            let mut line = t.answer(line);
            line.spans.insert(0, marker);
            self.pending.push(line);
        }
    }

    /// The unfinished answer line as it will look in scrollback.
    pub fn live_line(&self) -> Option<Line<'static>> {
        if self.live.is_empty() {
            return None;
        }
        let t = self.theme;
        let mut line = t.answer(self.md.clone().line(&self.live, &t)?);
        let marker = if self.first_line { self.answer_mark() } else { Span::raw("  ") };
        line.spans.insert(0, marker);
        Some(line)
    }

    fn flush_live(&mut self) {
        self.flush_thought();
        if !self.live.is_empty() {
            let rest = std::mem::take(&mut self.live);
            self.commit_text_line(&rest);
        }
        // A table that ended the block is drawn now.
        let t = self.theme;
        let held = self.md.finish(&t);
        self.commit_answer_lines(held);
    }

    /// The reasoning that just ended goes into the transcript as a collapsible
    /// placeholder line, collapsed to a 1-line summary until toggled via `Ctrl+O`.
    fn flush_thought(&mut self) {
        let since = self.thought_since.take();
        let text = std::mem::take(&mut self.thought);
        if self.activity == "Thinking" {
            self.activity = "Working".into();
        }
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let t = self.theme;
        let secs = since.map(|s| s.elapsed().as_secs()).unwrap_or(0).max(1);
        let lines = text.lines().map(str::trim).filter(|l| !l.is_empty()).count().max(1);
        self.has_collapsible = true;
        self.gap();
        self.pending.push(Line::from(vec![
            Span::styled(THOUGHT_MARK, t.subtle()),
            Span::styled("", t.subtle().add_modifier(Modifier::ITALIC)),
            Span::raw(serde_json::json!({ "secs": secs, "lines": lines, "body": text }).to_string()),
        ]));
        self.first_line = true;
    }

    /// A skill was used (by the model, a sub-agent, or typed as `/name`): it goes to the
    /// top of the sidebar's list, with how many times it has been used.
    pub fn used_skill(&mut self, name: &str) {
        let name = name.trim().trim_start_matches('/');
        if name.is_empty() {
            return;
        }
        let times = match self.skills_used.iter().position(|(s, _)| s == name) {
            Some(i) => self.skills_used.remove(i).1 + 1,
            None => 1,
        };
        self.skills_used.insert(0, (name.to_string(), times));
    }

    /// Write the person's prompt into scrollback.
    pub fn echo_prompt(&mut self, text: &str) {
        if self.title.is_empty() {
            self.title = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        }
        // Skills typed anywhere in the prompt (`/simplify the parser` or `check /simplify`).
        for (_, token) in kodact_core::commands::inline_tokens(text) {
            let trimmed = token.trim_end_matches(['.', ',', ':', ';', ')', ']', '!', '?', '"', '\'']);
            if let Some(skill) = self
                .skills
                .iter()
                .find(|s| s.eq_ignore_ascii_case(token) || (!trimmed.is_empty() && s.eq_ignore_ascii_case(trimmed)))
                .cloned()
            {
                self.used_skill(&skill);
            }
        }
        use super::look::Look;
        self.gap();
        let t = self.theme;
        match self.look {
            // A warm band, no mark.
            Look::Glow => {
                let st = if t.color {
                    Style::default().bg(super::palette::WARM_BG.color(t.depth, t.light))
                } else {
                    t.user()
                };
                for l in text.lines() {
                    self.pending.push(Line::from(Span::styled(format!("  {l}  "), st)));
                }
            }
            // A header line, then the words.
            Look::Card => {
                self.pending.push(Line::from(Span::styled(format!("  you · {}", Self::clock()), t.subtle())));
                for l in text.lines() {
                    self.pending.push(Line::from(format!("  {l}")));
                }
            }
            // The time and the voice in a column.
            Look::Ledger => {
                for (i, l) in text.lines().enumerate() {
                    let lead = if i == 0 {
                        vec![
                            Span::styled(format!("  {}  ", Self::clock()), t.subtle()),
                            Span::styled("you    ", t.dim()),
                        ]
                    } else {
                        vec![Span::raw(" ".repeat(16))]
                    };
                    let mut spans = lead;
                    spans.push(Span::raw(l.to_string()));
                    self.pending.push(Line::from(spans));
                }
            }
            // Bold, after a plain mark.
            Look::Bare => {
                for (i, l) in text.lines().enumerate() {
                    let mark = if i == 0 { "› " } else { "  " };
                    self.pending
                        .push(Line::from(vec![Span::styled(mark, t.subtle()), Span::styled(l.to_string(), t.bold())]));
                }
            }
            // The input's own mark, in the colour of the mode the words were sent in, on a
            // subtle raised surface band so user turns separate cleanly from replies.
            Look::Frame => {
                let mark = if t.color { t.mode(&self.status.mode) } else { t.bold() };
                let band = (t.color && t.depth != super::palette::Depth::Ansi16)
                    .then(|| Style::default().bg(super::palette::PROMPT_BG.color(t.depth, t.light)));
                let words = if t.color {
                    Style::default()
                        .fg(super::palette::PROMPT_FG.color(t.depth, t.light))
                        .add_modifier(ratatui::style::Modifier::BOLD)
                } else {
                    t.bold()
                };
                for (i, l) in text.lines().enumerate() {
                    let lead =
                        if i == 0 { Span::styled(format!("{} ", glyphs::PROMPT), mark) } else { Span::raw("  ") };
                    let mut line = Line::from(vec![lead, Span::styled(l.to_string(), words)]);
                    if let Some(st) = band {
                        line = line.style(st);
                    }
                    self.pending.push(line);
                }
            }
            Look::Status => {
                let st = t.user();
                // The mark in brand colour on the prompt's own surface.
                let mark_st = if t.color { st.patch(t.accent()) } else { st };
                for (i, l) in text.lines().enumerate() {
                    let marker = if i == 0 { format!("{} ", glyphs::PROMPT) } else { "  ".into() };
                    self.pending
                        .push(Line::from(vec![Span::styled(marker, mark_st), Span::styled(format!("{l} "), st)]));
                }
            }
        }
    }

    fn reply_lines(&mut self, text: &str, is_error: bool) {
        // A checklist (`/doctor`): only its failed rows are errors.
        let checklist = text.lines().next().is_some_and(|l| check_mark(&self.theme, l).is_some());
        let st = if is_error && !checklist { self.theme.error() } else { Style::default() };
        self.gap();
        for (i, l) in text.lines().enumerate() {
            let marker = Span::styled(if i == 0 { RESULT_MARK } else { RESULT_INDENT }, self.theme.hairline());
            let line = match check_mark(&self.theme, l) {
                Some((mark, ms)) => {
                    Line::from(vec![marker, Span::styled(mark, ms), Span::raw(l[mark.len()..].to_string())])
                }
                None => Line::from(vec![marker, Span::styled(l.to_string(), st)]),
            };
            self.pending.push(line);
        }
    }

    /// A call the person refused: what it would have done, and that it didn't run.
    /// `✗ Denied rm -rf ./*` / `└ You said no; nothing was run.`
    fn commit_denied(&mut self, r: &Running, verb: &str, why: &str) {
        let style = self.theme.warning();
        self.commit_aside(r, "✗ ", verb, style, why);
    }

    /// A call that didn't run the usual way (refused, blocked, started in the background): a
    /// mark, what it was, and one line saying what happened, in place of a result box.
    fn commit_aside(&mut self, r: &Running, mark: &str, verb: &str, style: Style, why: &str) {
        self.gap();
        let t = self.theme;
        let what = summarize(&r.name, &r.input);
        let mut spans = vec![Span::styled(mark.to_string(), style), Span::styled(verb.to_string(), style)];
        if !matches!(r.name.as_str(), "Bash" | "BashOutput") {
            spans.push(Span::raw(format!(" {}", tool_display_name(&r.name))));
        }
        if !what.is_empty() {
            spans.push(Span::raw(format!(" {what}")));
        }
        self.pending.push(Line::from(spans));
        self.pending
            .push(Line::from(vec![Span::styled(RESULT_MARK, t.subtle()), Span::styled(why.to_string(), t.subtle())]));
    }

    /// A tool call's header into scrollback, its dot in the colour of how it ended.
    fn commit_tool(&mut self, r: Running, end: ToolEnd) {
        let failed = end == ToolEnd::Failed;
        use super::look::Look;
        self.gap();
        let t = self.theme;
        let line = match self.look {
            // Plain, quiet lines: `ran cargo test`.
            l if l.plain_steps() => {
                let mut text = tool_verb(&r.name, true).to_lowercase();
                if tool_verb(&r.name, true) == "Called" {
                    text.push(' ');
                    text.push_str(&tool_display_name(&r.name));
                }
                let arg = summarize(&r.name, &r.input);
                if !arg.is_empty() {
                    text.push(' ');
                    text.push_str(&arg);
                }
                let lead = if failed { Span::styled("✗ ", t.error()) } else { Span::raw("  ") };
                Line::from(vec![lead, Span::styled(text, if failed { t.error() } else { t.subtle() })])
            }
            // A ✓ in the brand colour, a ✗ when it failed.
            Look::Glow => {
                let mut spans =
                    vec![if failed { Span::styled("✗ ", t.error()) } else { Span::styled("✓ ", t.accent()) }];
                spans.extend(self.header(&r.name, &r.input, true));
                Line::from(spans)
            }
            // The state as a glyph and, unless it went well, a word: never colour alone.
            _ => {
                let (mark, st) = match end {
                    ToolEnd::Done => ("✓", t.success()),
                    ToolEnd::Failed => ("✗", t.error()),
                    ToolEnd::Stopped => ("■", t.dim()),
                };
                let mut spans = vec![Span::styled(format!("{mark} "), st)];
                spans.extend(self.header(&r.name, &r.input, true));
                Line::from(spans)
            }
        };
        let mut line = line;
        // A sub-agent on another model says which, and where: `[ ◆ haiku ]`.
        if let Some(ran) = self.ran_on.remove(&r.id) {
            line.spans.extend(model_badge(&t, &ran));
        }
        // A command keeps how long it ran, in brackets; its box below holds the command itself.
        // Drawn again from a saved conversation, how long it ran isn't known: no time is shown.
        let boxed = shell_box(self.look, &r.name, &r.input).is_some();
        if boxed && !self.replaying {
            line.spans.push(Span::styled(format!("  [ {} ]", seconds(r.since.elapsed())), t.subtle()));
        }
        // Then how it ended, unless it went well: `[ failed ]`, `[ stopped ]`, never colour alone.
        if !self.look.plain_steps() && self.look != Look::Glow {
            match end {
                ToolEnd::Failed => line.spans.push(Span::styled("  [ failed ]", t.error())),
                ToolEnd::Stopped => line.spans.push(Span::styled("  [ stopped ]", t.dim())),
                ToolEnd::Done => {}
            }
        }
        self.pending.push(line);
        if let Some(rec) = self.agent_log.iter_mut().find(|a| a.id == r.id) {
            rec.trail = r.trail.clone();
            if end == ToolEnd::Stopped && rec.state == AgentState::Running {
                rec.state = AgentState::Stopped;
            }
        }
        // A sub-agent's work, kept small: its first step, how many more, its last two.
        if !self.look.plain_steps() && is_agent_tool(&r.name) && !r.trail.is_empty() {
            self.pending.extend(agent_tree(&t, &r.trail, false));
        }
        // A described command: the command itself under its purpose, as a terminal shows it.
        if !boxed && !self.look.plain_steps() && shell_description(&r.name, &r.input).is_some() {
            self.pending.push(shell_command_line(&t, &r.input));
        }
    }

    fn notice(&mut self, level: NoticeLevel, text: &str) {
        let t = self.theme;
        // An outage's retries: the first goes into the scrollback, the next ones only move the
        // spinner's count ("retry 3 of 10 in 21s"), instead of two lines each. The last failure,
        // and a new outage after the model answered, are written again.
        let retrying = text.starts_with("API Error") && text.contains(". Retrying in ");
        if retrying && self.retry_noted {
            return;
        }
        self.retry_noted = retrying;
        // A mark in the level's colour; the words stay readable.
        let (mark, mark_st, st) = match level {
            NoticeLevel::Info => ("·", t.dim(), t.dim()),
            NoticeLevel::Warning => ("▲", t.warning(), Style::default()),
            NoticeLevel::Error => ("✗", t.error(), t.error()),
        };
        self.gap();
        // An API error, rewritten for a person: what went wrong in a line, then what to do.
        let human = human_api_error(text, &self.status.model, &self.endpoint);
        if human.as_ref().is_some_and(|(head, _)| head.contains("isn't available on")) {
            self.model_down = true;
        }
        let text = human.as_ref().map(|(head, _)| head.as_str()).unwrap_or(text);
        // A shell command's transcript (`!git status`: `$ cmd` then its output) keeps its lines; prose
        // is reflowed, which would join the command with its output's first lines.
        let rows: Vec<String> = if text.starts_with("$ ") {
            text.lines().map(str::to_string).collect()
        } else {
            super::format::reflow(text)
        };
        // The mark in the column of every other mark (❯, ●, ✓), the words in the text's.
        for (i, l) in rows.iter().enumerate() {
            let lead = if i == 0 { Span::styled(format!("{mark} "), mark_st) } else { Span::raw("  ") };
            self.pending.push(Line::from(vec![lead, Span::styled(l.to_string(), st)]));
        }
        if let Some((_, next)) = human {
            self.pending.push(Line::from(vec![Span::raw("  "), Span::styled(next, t.dim())]));
        }
    }

    // ---- session events ----

    pub fn on_event(&mut self, ev: UiEvent) {
        self.dirty = true;
        // A running turn prints again: note the mode it now runs under, once Shift+Tab rests.
        if self.mode_note.is_some_and(|(_, at, _)| at.elapsed() >= super::render::HINT_FOR) {
            self.note_mode();
        }
        match ev {
            UiEvent::Engine(e) => self.on_engine(e),
            UiEvent::Ask { prompt, reply } => self.open_dialog(prompt, reply),
            UiEvent::ShellInput { prompt, masked, reply } => {
                self.flush_live();
                self.show(Dialog {
                    prompt: None,
                    reply: None,
                    kind: DialogKind::ShellInput { prompt, masked, input: String::new(), reply: Some(reply) },
                    selected: 0,
                    scroll: 0,
                    typing: None,
                });
            }
            UiEvent::Reply { text, is_error } => {
                if !text.trim().is_empty() {
                    self.reply_lines(&text, is_error);
                }
            }
            UiEvent::Action { text, is_error } => {
                self.unechoed = None;
                self.show_action(&text, is_error);
            }
            UiEvent::Status(s) => {
                if s.model != self.status.model {
                    self.model_down = false;
                }
                self.branch = s.branch.clone();
                self.status = s;
            }
            UiEvent::Commands(c) => self.commands = c,
            UiEvent::Skills(names) => self.skills = names,
            UiEvent::Files(f) => self.files = f,
            UiEvent::Theme(name) => {
                // The session's /color stays.
                let accent = self.theme.accent;
                self.theme = Theme::named(&name, self.color_ok, self.theme.depth);
                self.theme.accent = accent;
            }
            UiEvent::Look(name) => self.look = super::look::Look::named(&name).unwrap_or_default(),
            UiEvent::Title(name) => self.pending_title = Some(name),
            UiEvent::EditMemory(path) => self.pending_edit = Some(path),
            UiEvent::PluginCommand(args) => self.pending_plugin = Some(args),
            UiEvent::Copy(text) => self.clipboard = Some(text),
            UiEvent::StatusLine(text) => self.status_text = text,
            UiEvent::Picker(picker) => self.open_picker(picker),
            UiEvent::Screen(screen) => self.open_screen(screen),
            UiEvent::Reset { replay, recent, echo } => self.reset_to(replay, recent, echo),
            UiEvent::Busy => {
                if !self.busy {
                    self.busy = true;
                    self.busy_since = Some(Instant::now());
                    self.activity = "Running a scheduled task".into();
                    self.first_line = true;
                    self.agents_from = self.agent_log.len();
                }
            }
            UiEvent::Idle => {
                // A command that answered nothing leaves nothing behind.
                self.unechoed = None;
                self.action = None;
                self.flush_live();
                for r in std::mem::take(&mut self.running) {
                    self.commit_tool(r, ToolEnd::Stopped);
                }
                self.turn_summary();
                // The summary belongs to this turn alone: a command run after it (`/model`,
                // `/status`) reaches no model, and must not print this turn's line again.
                self.turn_requests = 0;
                self.turn_tokens_from = self.status.session_tokens;
                self.busy = false;
                self.forcing_queue = false;
                self.busy_since = None;
                self.activity.clear();
            }
            UiEvent::Exit => self.exit = true,
        }
    }

    /// Start the screen over with `replay`, the conversation as it is now: nothing
    /// written before stays, and an empty conversation goes back to the front page.
    fn reset_to(&mut self, replay: Vec<kodact_types::Message>, recent: Vec<(String, String)>, echo: Option<String>) {
        self.pending.clear();
        // A conversation started over names its mode and model again on its first summary.
        self.summary_named = None;
        self.printed_blank = true;
        self.running.clear();
        self.calls.clear();
        self.live.clear();
        self.thought.clear();
        self.thought_since = None;
        self.md.reset();
        self.first_line = true;
        self.streamed = false;
        self.todos.clear();
        self.todo_active = None;
        self.skills_used.clear();
        self.agents_done = 0;
        self.forcing_queue = false;
        self.title.clear();
        self.talked = !replay.is_empty();
        self.front = replay.is_empty();
        self.first_run = false;
        self.has_collapsible = false;
        self.has_code = false;
        self.reset = Some(recent);
        // Tool calls show in a replay even in focus mode, which is for the work under way.
        let focus = std::mem::take(&mut self.focus);
        self.replaying = true;
        for m in replay {
            if m.role == Role::User {
                let said: Vec<&str> = m.content.iter().filter_map(ContentBlock::as_text).collect();
                if !said.is_empty() {
                    self.flush_live();
                    self.echo_prompt(&said.join("\n"));
                    self.first_line = true;
                }
                if m.content.iter().any(|b| matches!(b, ContentBlock::ToolResult { .. })) {
                    self.on_engine(EngineEvent::User {
                        message: m,
                        uuid: String::new(),
                        tool_use_result: None,
                        is_meta: false,
                        parent_tool_use_id: None,
                    });
                }
            } else {
                self.on_engine(EngineEvent::Assistant {
                    message: ApiMessage {
                        id: String::new(),
                        kind: "message".into(),
                        role: Role::Assistant,
                        model: String::new(),
                        content: m.content,
                        stop_reason: None,
                        stop_sequence: None,
                        usage: Default::default(),
                    },
                    uuid: String::new(),
                    parent_tool_use_id: None,
                });
            }
        }
        self.flush_live();
        // A call the conversation never got a result for (it was interrupted).
        for r in std::mem::take(&mut self.running) {
            self.commit_tool(r, ToolEnd::Stopped);
        }
        self.replaying = false;
        self.focus = focus;
        self.activity.clear();
        if let Some(text) = echo {
            self.echo_prompt(&text);
        }
    }

    /// The next queued message, once the session is idle.
    pub fn next_queued(&mut self) -> Option<String> {
        if self.busy {
            return None;
        }
        let text = self.queued.pop_front()?;
        Some(self.start(text))
    }

    /// A message goes to the session: echo it and mark the session busy.
    fn start(&mut self, text: String) -> String {
        self.echo_prompt(&text);
        let text = self.unfold_pastes(&text);
        self.busy = true;
        self.busy_since = Some(Instant::now());
        self.last_data = self.busy_since;
        self.retry = None;
        self.activity = "Working".into();
        self.first_line = true;
        self.agents_from = self.agent_log.len();
        self.agents_done = 0;
        self.turn_requests = 0;
        self.turn_tokens_from = self.status.session_tokens;
        self.talked = true;
        text
    }

    /// The context meter follows each request of a turn, not only its end.
    fn meter(&mut self) {
        // What the next request carries: the input, and the output unless it was thinking.
        // The engine's own measure replaces this when the turn ends.
        let u = &self.request_usage;
        let input = u.input_tokens + u.cache_read_input_tokens + u.cache_creation_input_tokens;
        let shown = u.output_tokens.saturating_sub(u.reasoning_output_tokens);
        let used = if self.request_thought { input } else { input + shown };
        if used > 0 {
            self.status.context_tokens = used;
        }
        if used > 0 && self.status.window > 0 {
            self.status.context_pct = Some((used * 100 / self.status.window).min(100) as u8);
            self.status.context_used = true;
        }
    }

    fn on_engine(&mut self, e: EngineEvent) {
        // Anything the main session hears ends a silence; a retry ends once a reply streams.
        match &e {
            EngineEvent::Stream { parent_tool_use_id: None, .. } => {
                self.last_data = Some(Instant::now());
                self.retry = None;
                self.retry_noted = false;
            }
            EngineEvent::Assistant { parent_tool_use_id: None, .. }
            | EngineEvent::User { parent_tool_use_id: None, .. }
            | EngineEvent::PromptAccepted { .. }
            | EngineEvent::ToolProgress { .. } => self.last_data = Some(Instant::now()),
            // A sub-agent sent something: it is not silent.
            EngineEvent::Stream { parent_tool_use_id: Some(p), .. }
            | EngineEvent::Assistant { parent_tool_use_id: Some(p), .. }
            | EngineEvent::User { parent_tool_use_id: Some(p), .. } => {
                if let Some(rec) = self.agent_log.iter_mut().find(|a| &a.id == p) {
                    rec.heard = Instant::now();
                }
            }
            _ => {}
        }
        match e {
            // Sub-agents' own messages stay in their transcripts; their steps show on the
            // row of the call that runs them, so delegated work is never a silent wait.
            EngineEvent::Assistant { message, parent_tool_use_id: Some(parent), .. } => {
                // Its task list, for its progress bar in /manager.
                if let Some(rec) = self.agent_log.iter_mut().find(|a| a.id == parent) {
                    // Its last message: a reply that asks for no tool ends its turn, so it is done
                    // now, though its result comes back with its batch's. One that speaks again (a
                    // finish check sent it back to work) is at work again.
                    if !rec.settled {
                        let calls = message.content.iter().any(|b| matches!(b, ContentBlock::ToolUse { .. }));
                        let ended = matches!(message.stop_reason, Some(kodact_types::StopReason::EndTurn));
                        if ended && !calls {
                            rec.state = AgentState::Done;
                            rec.report = message
                                .content
                                .iter()
                                .filter_map(|b| match b {
                                    ContentBlock::Text { text, .. } => Some(text.as_str()),
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                        } else {
                            rec.state = AgentState::Running;
                        }
                    }
                    let u = &message.usage;
                    rec.read_tokens +=
                        u.input_tokens + u.output_tokens + u.cache_read_input_tokens + u.cache_creation_input_tokens;
                    if let Some(t) = message.content.iter().rev().find_map(|b| match b {
                        ContentBlock::ToolUse { name, input, .. } if name == "TodoWrite" => todo_counts(input),
                        _ => None,
                    }) {
                        rec.todos = Some(t);
                    }
                }
                // Its steps, on the row of the call that runs it.
                if let Some(r) = self.running.iter_mut().find(|r| r.id == parent) {
                    for b in &message.content {
                        if let ContentBlock::ToolUse { name, input, .. } = b {
                            let header = relative_spans(tool_header(&self.theme, name, input, false), &self.status.cwd);
                            let words: String = header.iter().map(|s| s.content.as_ref()).collect();
                            r.step = Some(words.clone());
                            r.steps += 1;
                            r.trail.push(words);
                        }
                    }
                }
                // A skill a sub-agent used is used in this session too.
                for b in &message.content {
                    if let ContentBlock::ToolUse { name, input, .. } = b {
                        if let Some(skill) = skill_of(name, input) {
                            self.used_skill(&skill);
                        }
                    }
                }
            }
            EngineEvent::Stream { parent_tool_use_id: Some(_), .. }
            | EngineEvent::User { parent_tool_use_id: Some(_), .. } => {}
            EngineEvent::Stream { event, .. } => match event {
                StreamEvent::MessageStart { message } => {
                    self.streamed = false;
                    self.request_thought = false;
                    self.model_down = false;
                    self.turn_requests += 1;
                    self.request_usage = message.usage;
                    self.meter();
                }
                StreamEvent::MessageDelta { usage, .. } => {
                    // Deltas carry the output so far, and the input when the endpoint sends it late.
                    let u = &mut self.request_usage;
                    if usage.input_tokens + usage.cache_read_input_tokens + usage.cache_creation_input_tokens > 0 {
                        u.input_tokens = usage.input_tokens;
                        u.cache_read_input_tokens = usage.cache_read_input_tokens;
                        u.cache_creation_input_tokens = usage.cache_creation_input_tokens;
                    }
                    u.output_tokens = u.output_tokens.max(usage.output_tokens);
                    u.reasoning_output_tokens = u.reasoning_output_tokens.max(usage.reasoning_output_tokens);
                    self.meter();
                }
                StreamEvent::ContentBlockStart { content_block: ContentBlock::Text { .. }, .. } => {
                    self.flush_live();
                    self.first_line = true;
                    self.md.reset();
                    self.activity = "Writing".into();
                }
                StreamEvent::ContentBlockDelta { delta: Delta::TextDelta { text }, .. } => {
                    self.streamed = true;
                    self.live.push_str(&text);
                    // The answer's blank line goes above its first words, before its first line ends.
                    if self.first_line && !self.live.trim().is_empty() {
                        self.gap();
                    }
                    while let Some(i) = self.live.find('\n') {
                        let line: String = self.live[..i].to_string();
                        self.live.drain(..=i);
                        self.commit_text_line(&line);
                    }
                }
                // A tool call the model is still writing: say what it is preparing, and
                // for which file once its path has arrived, so a long Write or a big edit
                // reads as work in progress, not as a stall.
                StreamEvent::ContentBlockStart { content_block: ContentBlock::ToolUse { name, .. }, .. } => {
                    self.flush_live();
                    self.activity = Self::preparing(&name, None);
                    self.preparing = Some((name, String::new()));
                }
                StreamEvent::ContentBlockDelta { delta: Delta::InputJsonDelta { partial_json }, .. } => {
                    if let Some((name, json)) = self.preparing.as_mut() {
                        json.push_str(&partial_json);
                        let target = ["file_path", "notebook_path", "path"]
                            .iter()
                            .find_map(|k| Self::json_string_value(json, k));
                        self.activity = Self::preparing(name, target.as_deref());
                    }
                }
                StreamEvent::ContentBlockDelta { delta: Delta::ThinkingDelta { thinking }, .. } => {
                    self.thought_since.get_or_insert_with(Instant::now);
                    self.thought.push_str(&thinking);
                    self.activity = "Thinking".into();
                    self.request_thought = true;
                }
                StreamEvent::ContentBlockStop { .. } | StreamEvent::MessageStop => {
                    self.preparing = None;
                    self.flush_live()
                }
                _ => {}
            },
            EngineEvent::Assistant { message, .. } => {
                self.flush_live();
                for b in &message.content {
                    // The model's plan and the skills it uses, for the sidebar.
                    if let ContentBlock::ToolUse { name, input, .. } = b {
                        if name == "TodoWrite" {
                            self.set_plan(input);
                        }
                        if let Some(skill) = skill_of(name, input) {
                            self.used_skill(&skill);
                        }
                    }
                    match b {
                        ContentBlock::Text { text, .. } if !self.streamed && !text.trim().is_empty() => {
                            self.first_line = true;
                            self.md.reset();
                            for l in text.lines() {
                                self.commit_text_line(l);
                            }
                        }
                        ContentBlock::ToolUse { name, .. } if self.focus => self.activity = format!("Running {name}"),
                        ContentBlock::ToolUse { id, name, input, .. } => {
                            self.calls.insert(id.clone(), (name.clone(), input.clone()));
                            if is_agent_tool(name) {
                                let mut rec = AgentRecord::started(id, input);
                                rec.plan_step =
                                    self.todos.iter().find(|(st, _)| st == "in_progress").map(|(_, c)| c.clone());
                                self.agent_log.push(rec);
                            }
                            let header = self.header(name, input, false);
                            self.running.push(Running {
                                id: id.clone(),
                                header,
                                name: name.clone(),
                                input: input.clone(),
                                since: Instant::now(),
                                step: None,
                                steps: 0,
                                trail: Vec::new(),
                            });
                            // In words: "Running pytest -q", "Reading src/lib.rs".
                            let words: String =
                                self.header(name, input, false).iter().map(|s| s.content.as_ref()).collect();
                            self.activity = fit_words(&words, 48);
                        }
                        _ => {}
                    }
                }
                self.streamed = false;
            }
            EngineEvent::User { message, is_meta: false, tool_use_result, .. } => {
                if self.focus {
                    self.activity = "Working".into();
                    return;
                }
                for b in &message.content {
                    if let ContentBlock::ToolResult { tool_use_id, content, is_error, .. } = b {
                        let (tool, input) = self.calls.remove(tool_use_id).unwrap_or_default();
                        let failed = *is_error == Some(true);
                        // The task tools change the list one task at a time; their result holds all of it.
                        if matches!(tool.as_str(), "TaskCreate" | "TaskUpdate") && !failed {
                            if let Some(list) = tool_use_result.as_ref().filter(|r| r["todos"].is_array()) {
                                self.set_plan(list);
                            }
                        }
                        if matches!(tool.as_str(), "Task" | "Agent") {
                            self.agents_done += 1;
                            if let Some(rec) = self.agent_log.iter_mut().find(|a| a.id == *tool_use_id) {
                                rec.finished(&content.to_text(), failed, tool_use_result.as_ref());
                            }
                            // The model it really ran on, from its result.
                            if let Some(ran) =
                                tool_use_result.as_ref().and_then(|v| RanOn::from_result(&input, v, &self.status.model))
                            {
                                self.ran_on.insert(tool_use_id.clone(), ran);
                            }
                        }
                        // Refused in the dialog: it never ran, and the note to the model is the model's.
                        if self.denied.remove(tool_use_id) {
                            if let Some(i) = self.running.iter().position(|r| r.id == *tool_use_id) {
                                let r = self.running.remove(i);
                                self.commit_denied(&r, "Denied", "You said no; nothing was run.");
                            }
                            continue;
                        }
                        // Blocked by a hook: the same, with the hook's reason in place of the
                        // note that tells the model not to try again.
                        if let Some(reason) =
                            failed.then(|| content.to_text()).as_deref().and_then(kodact_engine::hook_block_reason)
                        {
                            if let Some(i) = self.running.iter().position(|r| r.id == *tool_use_id) {
                                let r = self.running.remove(i);
                                self.commit_denied(
                                    &r,
                                    "Blocked",
                                    &format!("A hook stopped it; nothing was run: {reason}"),
                                );
                            }
                            continue;
                        }
                        // Started in the background: still running, so no exit code and no output yet.
                        if let Some(task) = tool_use_result
                            .as_ref()
                            .and_then(|v| v["backgroundTaskId"].as_str())
                            .filter(|_| !failed && tool == "Bash")
                        {
                            if let Some(i) = self.running.iter().position(|r| r.id == *tool_use_id) {
                                let r = self.running.remove(i);
                                let why = format!(
                                    "Running in the background as {task}: /tasks shows it, /tasks stop {task} ends it."
                                );
                                let style = self.theme.info();
                                self.commit_aside(&r, "◇ ", "Started", style, &why);
                            }
                            continue;
                        }
                        // Stopped by the user (Esc, Ctrl+C): stopped, not failed.
                        let stopped = failed && content.to_text().trim() == kodact_tools::INTERRUPTED;
                        if let Some(i) = self.running.iter().position(|r| r.id == *tool_use_id) {
                            let r = self.running.remove(i);
                            let end = match (stopped, failed) {
                                (true, _) => ToolEnd::Stopped,
                                (_, true) => ToolEnd::Failed,
                                _ => ToolEnd::Done,
                            };
                            self.commit_tool(r, end);
                        }
                        // A shell command: its command and output in one box, laid out at the
                        // width of the moment.
                        let shell = shell_box(self.look, &tool, &input);
                        // The text as a person reads it: the tags the model's copy carries off.
                        let shown = super::format::without_model_tags(&content.to_text());
                        let lines = if let Some(cmd) = shell {
                            let (code, output) = super::shellbox::split_exit(&shown);
                            if super::shellbox::is_collapsible(&output) {
                                self.has_collapsible = true;
                            }
                            let state = if stopped {
                                super::shellbox::State::Stopped
                            } else {
                                super::shellbox::State::Ended { code, failed }
                            };
                            vec![super::shellbox::placeholder(&self.theme, &cmd, &output, state)]
                        } else {
                            let is_collapsible_diff = matches!(tool.as_str(), "Edit" | "MultiEdit" | "Write")
                                && tool_use_result
                                    .as_ref()
                                    .and_then(|v| v.get("structuredPatch"))
                                    .and_then(Value::as_array)
                                    .is_some_and(|hunks| super::diff::is_collapsible(hunks));
                            if is_collapsible_diff {
                                self.has_collapsible = true;
                            }
                            result_lines(&self.theme, &tool, &shown, *is_error == Some(true), tool_use_result.as_ref())
                        };
                        // Plain styles drop the result's `└` and keep it quiet, under the step.
                        let lines = if self.look.plain_steps() {
                            lines
                                .into_iter()
                                .map(|mut l| {
                                    if let Some(first) = l.spans.first_mut() {
                                        if first.content == RESULT_MARK {
                                            *first = Span::raw(RESULT_INDENT);
                                        }
                                    }
                                    l
                                })
                                .collect()
                        } else {
                            lines
                        };
                        self.pending.extend(lines);
                        self.activity = "Working".into();
                    }
                }
            }
            EngineEvent::PromptAccepted { message, .. } => {
                // A built-in that sent a prompt (`/plan <description>`) is part of the conversation.
                if let Some(text) = self.unechoed.take() {
                    self.action = None;
                    self.echo_prompt(&text);
                    self.activity = "Working".into();
                    self.first_line = true;
                    self.talked = true;
                }
                let names: Vec<String> = message
                    .content
                    .iter()
                    .filter_map(ContentBlock::as_text)
                    .flat_map(kodact_agents::attach::attached_paths)
                    .map(|p| Path::new(&p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(p))
                    .collect();
                if !names.is_empty() {
                    let line = format!("  (attached: {})", names.join(", "));
                    self.pending.push(Line::from(Span::styled(line, self.theme.dim())));
                }
            }
            EngineEvent::Notice { level, text } => self.notice(level, &text),
            EngineEvent::System { subtype, data } => match subtype.as_str() {
                "compact_boundary" => self.notice(NoticeLevel::Info, "Conversation compacted."),
                // A PreToolUse hook changed the call: the card shows what runs.
                "tool_input_updated" => {
                    let id = data.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                    let input = data.get("input").cloned().unwrap_or(Value::Null);
                    if let Some(call) = self.calls.get_mut(id) {
                        call.1 = input.clone();
                    }
                    if let Some(i) = self.running.iter().position(|r| r.id == id) {
                        let name = self.running[i].name.clone();
                        self.running[i].header = self.header(&name, &input, false);
                        self.running[i].input = input;
                    }
                }
                // Background agents (`/subtask`), for /manager.
                "subtask" => self.on_subtask(&data),
                "subtask_step" => {
                    let id = data.get("id").and_then(Value::as_str).unwrap_or("");
                    if let Some(rec) = self.agent_log.iter_mut().find(|a| a.id == id) {
                        let tool = data.get("tool").and_then(Value::as_str).unwrap_or("a tool");
                        let arg = data.get("arg").and_then(Value::as_str).unwrap_or("");
                        rec.trail.push(if arg.is_empty() { tool.to_string() } else { format!("{tool} {arg}") });
                        if let Some([done, total]) =
                            data.get("todos").and_then(|t| serde_json::from_value::<[usize; 2]>(t.clone()).ok())
                        {
                            rec.todos = Some((done, total));
                        }
                    }
                }
                // A failed call waits to be sent again: the spinner says so, and when.
                "api_retry" => {
                    let n = |k: &str| data.get(k).and_then(Value::as_u64).unwrap_or(0);
                    let at = Instant::now() + Duration::from_millis(n("retry_delay_ms"));
                    self.retry = Some((n("attempt"), n("max_retries"), at));
                    // The silence counts again from the new request.
                    self.last_data = Some(at);
                }
                "model_fallback" => self.notice(
                    NoticeLevel::Warning,
                    &format!(
                        "Switched to {} for this turn.",
                        data.get("to").and_then(Value::as_str).unwrap_or("another model")
                    ),
                ),
                _ => {}
            },
            EngineEvent::ToolProgress { tool_name, elapsed_secs, .. } => {
                self.activity = format!("Running {tool_name} ({}s)", elapsed_secs as u64);
            }
            _ => {}
        }
    }

    // ---- dialogs ----

    fn open_dialog(&mut self, prompt: PermissionPrompt, reply: oneshot::Sender<PermissionAnswer>) {
        self.danger_armed = false;
        self.flush_live();
        let mut typing = None;
        let kind = match prompt.tool_name.as_str() {
            "AskUserQuestion" => {
                let questions: Vec<Question> = kodact_tools::builtin::parse_questions(&prompt.input)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|q| Question { question: q.question, options: q.options, multi: q.multi })
                    .collect();
                let Some(first) = questions.first() else {
                    let _ = reply.send(PermissionAnswer::Deny {
                        message: "No questions were provided.".into(),
                        interrupt: false,
                    });
                    return;
                };
                if first.options.is_empty() {
                    typing = Some(Editor::default());
                }
                let picked = vec![false; first.options.len()];
                DialogKind::Questions { questions, at: 0, answers: serde_json::Map::new(), picked }
            }
            "ExitPlanMode" => {
                // The plan goes into scrollback, so the dialog stays small.
                self.gap();
                self.pending.push(Line::from(Span::styled("Here is the plan:", self.theme.bold())));
                let plan = prompt.input["plan"].as_str().unwrap_or("").to_string();
                let mut md = Markdown::default();
                let mut lines: Vec<Line<'static>> = plan.lines().flat_map(|l| md.push(l, &self.theme)).collect();
                lines.extend(md.finish(&self.theme));
                for mut line in lines {
                    line.spans.insert(0, Span::raw("  "));
                    self.pending.push(line);
                }
                DialogKind::Plan
            }
            _ => {
                let danger = danger_of(&prompt.tool_name, &prompt.input, &self.status.cwd);
                // What can't be undone is allowed once or not at all: an "always" rule for
                // `rm -rf ./*` would run every later deletion like it without a question.
                // Nor are credentials: "allow ~/.ssh for this session" would hand every key in
                // it to whatever the model does next.
                let secret = secret_of(&prompt);
                let always = if danger.is_some() || secret.is_some() {
                    None
                } else {
                    prompt.suggestions.first().and_then(rule_text)
                };
                DialogKind::Permission { always, danger, secret }
            }
        };
        // A destructive command starts on Deny, so a stray Enter never runs it.
        let selected = match &kind {
            DialogKind::Permission { always, danger, secret } if danger.is_some() || secret.is_some() => {
                1 + usize::from(always.is_some())
            }
            _ => 0,
        };
        // An edit is shown as the change it makes to the file, worked out once, here.
        self.edit_hunks = super::diff::proposed_hunks(&prompt.tool_name, &prompt.input, &self.status.cwd);
        self.dialog_preview_scroll.set(0);
        self.dialog = Some(Dialog { prompt: Some(prompt), reply: Some(reply), kind, selected, scroll: 0, typing });
        self.asked_at = Some(Instant::now());
    }

    fn answer(&mut self, a: PermissionAnswer) {
        self.asked_at = None;
        let permission = matches!(self.dialog.as_ref().map(|d| &d.kind), Some(DialogKind::Permission { .. }));
        if permission && matches!(a, PermissionAnswer::Deny { .. }) {
            if let Some(id) = self.asking_for() {
                self.denied.insert(id.to_string());
            }
        }
        // The step's time counts from its answer: the wait for you isn't its run.
        let asked = self.asking_for().map(str::to_string);
        for r in self.running.iter_mut().filter(|r| Some(&r.id) == asked.as_ref()) {
            r.since = Instant::now();
        }
        if let Some(mut d) = self.dialog.take() {
            if let Some(tx) = d.reply.take() {
                let _ = tx.send(a);
            }
        }
        // A screen or picker that arrived while the question was open shows now.
        self.dialog = self.held.take();
    }

    /// Show a screen or picker, unless a question is waiting for its answer: replacing that
    /// dialog would drop its reply, which the engine reads as "the UI closed" (deny and
    /// interrupt). It is held until the question is answered.
    fn show(&mut self, d: Dialog) {
        let waits =
            |open: &Dialog| open.reply.is_some() || matches!(&open.kind, DialogKind::ShellInput { reply: Some(_), .. });
        if self.dialog.as_ref().is_some_and(waits) {
            self.held = Some(d);
        } else {
            self.dialog = Some(d);
        }
    }

    /// The rows of the open dialog: (label, description).
    pub fn dialog_options(&self) -> Vec<(String, String)> {
        let Some(d) = &self.dialog else { return vec![] };
        match &d.kind {
            DialogKind::Permission { always, .. } => {
                let mut v = vec![("Allow once".to_string(), "y".to_string())];
                if let Some(r) = always {
                    v.push((r.clone(), "a".to_string()));
                }
                v.push(("Deny, and tell KodAct what to do".to_string(), "n".to_string()));
                v
            }
            DialogKind::Plan => vec![
                ("Yes, and switch to Auto".into(), String::new()),
                ("Yes, and ask before each edit".into(), String::new()),
                ("No, keep planning".into(), "esc".into()),
            ],
            DialogKind::ShellInput { .. } => vec![],
            DialogKind::Questions { questions, at, picked, .. } => {
                let Some(q) = questions.get(*at) else { return vec![] };
                if q.options.is_empty() {
                    return vec![];
                }
                let mut v: Vec<(String, String)> = q
                    .options
                    .iter()
                    .enumerate()
                    .map(|(i, (l, desc))| {
                        let checked = picked.get(i).copied().unwrap_or(false);
                        let label =
                            if q.multi { format!("[{}] {l}", if checked { "x" } else { " " }) } else { l.clone() };
                        (label, desc.clone())
                    })
                    .collect();
                v.push(("Type an answer".into(), String::new()));
                v
            }
            DialogKind::Viewer { .. } | DialogKind::Form { .. } | DialogKind::Manager { .. } => vec![],
            DialogKind::Picker { .. } => self
                .picker_rows()
                .into_iter()
                .map(|c| (if c.current { format!("{} ✓", c.label) } else { c.label.clone() }, c.detail.clone()))
                .collect(),
        }
    }

    /// A question to the person is open (permission, plan approval, AskUserQuestion):
    /// the turn waits on them, not on the model.
    /// After a turn that reached the model, quietly under it: the mode it ran in
    /// (its square and name in the mode's colour), the model, how long it took and
    /// the tokens it used: `■ Default · opus · 12s · 1.2k tokens`. No money: `/cost`
    /// gives that when asked. In plan mode, how to go on.
    fn turn_summary(&mut self) {
        let (Some(since), true) = (self.busy_since, self.turn_requests > 0) else { return };
        let t = self.theme;
        let secs = since.elapsed().as_secs();
        let mode = t.mode(&self.status.mode);
        let sep = || Span::styled(" · ", t.subtle());
        // The mode and the model only on the first summary and when they change: the input's
        // panel shows them all the time, so every turn repeating "Manual · model" said nothing.
        let (last_mode, last_model) = self.summary_named.clone().unwrap_or_default();
        let first = self.summary_named.is_none();
        let name_mode = first || last_mode != self.status.mode;
        let name_model = !self.status.model.is_empty() && (first || last_model != self.status.model);
        self.summary_named = Some((self.status.mode.clone(), self.status.model.clone()));
        let mut spans = vec![Span::raw("  ")];
        if name_mode {
            spans.push(Span::styled(if t.color { "■ " } else { "" }, mode));
            spans.push(Span::styled(super::render::mode_name(&self.status.mode), mode));
        }
        if name_model {
            if spans.len() > 1 {
                spans.push(sep());
            }
            spans.push(Span::styled(self.status.model.clone(), t.dim()));
        }
        if spans.len() > 1 {
            spans.push(sep());
        }
        spans.push(Span::styled(format!("{secs}s"), t.subtle()));
        let n = self.status.session_tokens.saturating_sub(self.turn_tokens_from);
        if n > 0 {
            spans.extend([sep(), Span::styled(format!("{} tokens", short_count(n)), t.subtle())]);
        }
        self.pending.push(Line::from(spans));
        if self.status.mode == "plan" && self.dialog.is_none() {
            self.gap();
            self.pending.push(Line::from(vec![
                Span::styled("◆ ", t.teal()),
                Span::styled("Plan ready", t.bold()),
                Span::styled(" · shift+tab to leave plan mode and run it · type to revise", t.dim()),
            ]));
        }
    }

    /// What the model is preparing while it writes a tool call, in words:
    /// `Preparing an edit to cart.py`, `Writing notes.md`, `Preparing a command`.
    pub fn preparing(name: &str, target: Option<&str>) -> String {
        let file = target.map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()).filter(|f| !f.is_empty());
        match (name, file) {
            ("Edit" | "MultiEdit", Some(f)) => format!("Preparing an edit to {f}"),
            ("Edit" | "MultiEdit", None) => "Preparing an edit".into(),
            ("Write", Some(f)) => format!("Writing {f}"),
            ("Write", None) => "Writing a file".into(),
            ("NotebookEdit", Some(f)) => format!("Preparing an edit to {f}"),
            ("Bash" | "PowerShell", _) => "Preparing a command".into(),
            ("Task" | "Agent", _) => "Briefing an agent".into(),
            ("TodoWrite", _) => "Updating the plan".into(),
            ("AskUserQuestion", _) => "Preparing a question".into(),
            _ => "Preparing the next step".into(),
        }
    }

    /// The value of string field `key` in a JSON object still being streamed, once
    /// its closing quote has arrived (escapes kept simple: `\"` and `\\`).
    pub fn json_string_value(json: &str, key: &str) -> Option<String> {
        let at = json.find(&format!("\"{key}\""))? + key.len() + 2;
        let rest = json[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => out.push(chars.next()?),
                c => out.push(c),
            }
        }
        None
    }

    /// A tool call's header with its paths relative to the session's folder.
    fn header(&self, name: &str, input: &Value, done: bool) -> Vec<Span<'static>> {
        // A boxed command without a description: the box shows the command, so the
        // header names only the program it runs (`Ran cargo`).
        if let Some(cmd) = shell_box(self.look, name, input).filter(|_| shell_description(name, input).is_none()) {
            let program = cmd.split_whitespace().find(|w| !w.contains('=')).unwrap_or("").to_string();
            return vec![
                Span::styled(tool_verb(name, done).to_string(), verb_tone(&self.theme, name)),
                Span::raw(" "),
                Span::raw(program),
            ];
        }
        // A sub-agent: its kind in the kind's colour, then what it was asked: `explore · map it`.
        if is_agent_tool(name) {
            let t = self.theme;
            let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
            let kind = s("subagent_type").unwrap_or("general-purpose").to_string();
            let hue = t.role(self.agent_hue(&kind)).add_modifier(Modifier::BOLD);
            let mut v = vec![Span::styled(kind, if t.color { hue } else { t.bold() }), Span::styled(" · ", t.subtle())];
            v.push(Span::raw(s("description").unwrap_or("(no description)").to_string()));
            return v;
        }
        relative_spans(tool_header(&self.theme, name, input, done), &self.status.cwd)
    }

    /// The credentials the open question would reach (`/root/.ssh/id_rsa`), if any.
    pub fn dialog_secret(&self) -> Option<&str> {
        match &self.dialog.as_ref()?.kind {
            DialogKind::Permission { secret, .. } => secret.as_deref(),
            _ => None,
        }
    }

    /// The destructive effect of the command the open question is about, if any.
    pub fn dialog_danger(&self) -> Option<&str> {
        match &self.dialog.as_ref()?.kind {
            DialogKind::Permission { danger, .. } => danger.as_deref(),
            _ => None,
        }
    }

    /// Custom footer hint for question dialogs (typing mode, multi-select).
    pub fn dialog_question_hint(&self) -> Option<&'static str> {
        let d = self.dialog.as_ref()?;
        let DialogKind::Questions { questions, at, .. } = &d.kind else { return None };
        let q = questions.get(*at)?;
        if d.typing.is_some() {
            Some(if q.options.is_empty() {
                "Enter to submit · Esc to cancel"
            } else {
                "Enter to submit · Esc to go back"
            })
        } else if q.multi {
            Some("Space to toggle · Enter to confirm · Esc to cancel")
        } else {
            Some("Enter to select · Esc to cancel")
        }
    }

    /// The tool call the open question is about.
    pub fn asking_for(&self) -> Option<&str> {
        let d = self.dialog.as_ref()?;
        matches!(d.kind, DialogKind::Permission { .. } | DialogKind::Plan | DialogKind::Questions { .. })
            .then(|| d.prompt.as_ref().map(|p| p.tool_use_id.as_str()))?
    }

    pub fn waiting_for_answer(&self) -> bool {
        self.dialog.as_ref().is_some_and(|d| {
            matches!(d.kind, DialogKind::Permission { .. } | DialogKind::Plan | DialogKind::Questions { .. })
        })
    }

    /// The open picker's rows that match its filter.
    fn picker_rows(&self) -> Vec<&kodact_core::commands::picker::Choice> {
        let Some(Dialog { kind: DialogKind::Picker { picker, filter }, .. }) = &self.dialog else { return vec![] };
        let f = filter.to_lowercase();
        picker
            .choices
            .iter()
            .filter(|c| f.is_empty() || c.label.to_lowercase().contains(&f) || c.detail.to_lowercase().contains(&f))
            .collect()
    }

    /// The dialog's title and body lines.
    pub fn dialog_text(&self) -> (String, Vec<String>) {
        let Some(d) = &self.dialog else { return (String::new(), vec![]) };
        match &d.kind {
            DialogKind::Picker { picker, filter } => {
                let body = if filter.is_empty() {
                    vec!["❯ type to filter".to_string()]
                } else {
                    vec![format!("❯ {filter}▏")]
                };
                (picker.title.clone(), body)
            }
            DialogKind::ShellInput { prompt, masked, input, .. } => {
                let shown = if *masked { "*".repeat(input.chars().count()) } else { input.clone() };
                (
                    "Terminal input required".to_string(),
                    vec![prompt.clone(), format!("❯ {shown}▏"), "Enter to send · Esc to cancel".to_string()],
                )
            }
            DialogKind::Permission { .. } => {
                let Some(p) = &d.prompt else { return (String::new(), vec![]) };
                let arg = summarize(&p.tool_name, &p.input);
                let mut body = vec![];
                if p.tool_name == "Bash" {
                    let command = p.input["command"].as_str().unwrap_or("");
                    body.extend(command.lines().take(COMMAND_LINES).map(|l| format!("  {l}")));
                    let more = command.lines().count().saturating_sub(COMMAND_LINES);
                    if more > 0 {
                        body.push(format!("  … {more} more lines, not shown here"));
                    }
                    // Where it runs: a relative path means nothing without it.
                    if !self.status.cwd.is_empty() {
                        body.push(format!("  in {}", super::short_path(&self.status.cwd)));
                    }
                    if let Some(d) = p.input["description"].as_str().filter(|d| !d.trim().is_empty()) {
                        body.push(format!("  {d}"));
                    }
                } else if tool_verb(&p.tool_name, true) == "Called" {
                    // An outside tool: everything it will be sent, so nothing is approved unseen.
                    let fields = p.input.as_object().cloned().unwrap_or_default();
                    let pad = fields.keys().map(|k| k.chars().count()).max().unwrap_or(0).min(16);
                    for (k, v) in fields.iter().take(16) {
                        let v = match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        for (i, l) in v.lines().enumerate().take(12) {
                            let key = if i == 0 { k.as_str() } else { "" };
                            body.push(format!("  {key:<pad$}  {l}"));
                        }
                    }
                } else if !arg.is_empty() {
                    body.push(format!("  {arg}"));
                }
                body.extend(edit_preview(&p.tool_name, &p.input));
                // The generic reason says nothing the title doesn't.
                if !p.reason.is_empty() && p.reason != "this tool requires permission" {
                    body.push(p.reason.clone());
                }
                let title = if p.tool_name == "Bash" {
                    "Run this command?".to_string()
                } else {
                    format!("Approve {}?", tool_display_name(&p.tool_name))
                };
                (title, body)
            }
            DialogKind::Plan => ("Go ahead with this plan?".into(), vec![]),
            DialogKind::Viewer { screen, .. } => (screen.title.clone(), vec![]),
            DialogKind::Manager { .. } => ("Agents".into(), vec![]),
            DialogKind::Form { form, .. } => (form.title.clone(), vec![]),
            DialogKind::Questions { questions, at, .. } => {
                let Some(q) = questions.get(*at) else { return (String::new(), vec![]) };
                let n = questions.len();
                let title = if n > 1 { format!("{} ({}/{n})", q.question, at + 1) } else { q.question.clone() };
                let mut body = vec![];
                if let Some(e) = &d.typing {
                    body.push(format!("❯ {}", e.text_with_cursor()));
                }
                (title, body)
            }
        }
    }

    /// Number of leading command lines in `dialog_text().1` when prompting for `Bash`.
    pub fn dialog_bash_cmd_lines(&self) -> usize {
        let Some(d) = &self.dialog else { return 0 };
        let DialogKind::Permission { .. } = d.kind else { return 0 };
        let Some(p) = &d.prompt else { return 0 };
        if p.tool_name != "Bash" {
            return 0;
        }
        p.input["command"].as_str().unwrap_or("").lines().take(COMMAND_LINES).count()
    }

    /// The edit an open permission dialog asks about (`Edit`, `MultiEdit`, `Write`): the tool,
    /// its input, the path as shown, and the reason when it says more than the title.
    /// The open approval dialog's edit as the change it makes to the file (`edit_hunks`), when
    /// that could be worked out.
    pub fn dialog_edit_hunks(&self) -> Option<&[Value]> {
        self.dialog_edit()?;
        self.edit_hunks.as_deref()
    }

    pub fn dialog_edit(&self) -> Option<(String, Value, String, Option<String>)> {
        let d = self.dialog.as_ref()?;
        let DialogKind::Permission { .. } = d.kind else { return None };
        let p = d.prompt.as_ref()?;
        if !matches!(p.tool_name.as_str(), "Edit" | "MultiEdit" | "Write") {
            return None;
        }
        let shown = summarize(&p.tool_name, &p.input);
        let reason = (!p.reason.is_empty() && p.reason != "this tool requires permission").then(|| p.reason.clone());
        Some((p.tool_name.clone(), p.input.clone(), shown, reason))
    }

    pub fn dialog_selected(&self) -> usize {
        self.dialog.as_ref().map(|d| d.selected).unwrap_or(0)
    }

    pub fn dialog_scroll(&self) -> usize {
        self.dialog.as_ref().map(|d| d.scroll).unwrap_or(0)
    }

    pub fn scroll_dialog(&mut self, delta: isize) -> bool {
        let Some(d) = self.dialog.as_ref() else { return false };
        if !matches!(d.kind, DialogKind::Permission { .. }) {
            return false;
        }
        // What it asks about is drawn in rows that depend on the width: the drawing says how far
        // it scrolls.
        let max_scroll = self.dialog_preview_scroll.get();
        if let Some(d) = self.dialog.as_mut() {
            d.scroll = d.scroll.saturating_add_signed(delta).min(max_scroll);
        }
        self.dirty = true;
        true
    }

    fn cancel_question_dialog(&mut self) {
        self.answer(PermissionAnswer::Deny {
            message: "The user cancelled the question. Wait for their instructions on what to do instead.".into(),
            interrupt: true,
        });
    }

    fn dialog_key(&mut self, key: KeyEvent) -> Vec<Action> {
        if matches!(self.dialog.as_ref().map(|d| &d.kind), Some(DialogKind::Manager { .. })) {
            return self.manager_key(key);
        }
        if matches!(self.dialog.as_ref().map(|d| &d.kind), Some(DialogKind::Viewer { .. })) {
            // An answer is there to read, not to hold the keyboard: a character typed closes it and
            // goes to the input (`q` and Space keep their meaning there: close, next page).
            let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            if let (true, true, KeyCode::Char(c)) = (self.answer_panel, plain, key.code) {
                if c != 'q' && c != ' ' {
                    self.dialog = None;
                    self.answer_panel = false;
                    return self.on_key(key);
                }
            }
            return self.viewer_key(key);
        }
        if matches!(self.dialog.as_ref().map(|d| &d.kind), Some(DialogKind::Form { .. })) {
            return self.form_key(key);
        }
        let n = self.dialog_options().len();
        let Some(d) = self.dialog.as_mut() else { return vec![] };
        if let DialogKind::ShellInput { input, reply, .. } = &mut d.kind {
            match key.code {
                KeyCode::Enter => {
                    let text = std::mem::take(input);
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(Some(text));
                    }
                    self.dialog = self.held.take();
                }
                KeyCode::Esc => {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(None);
                    }
                    self.dialog = self.held.take();
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input.push(c);
                }
                _ => {}
            }
            return vec![];
        }
        if let DialogKind::Picker { picker, filter } = &mut d.kind {
            // The rows are numbered: a digit no row contains picks that row, where filtering by
            // it would empty the list.
            let numbered = match key.code {
                KeyCode::Char(c @ '1'..='9') if filter.is_empty() => {
                    let i = c as usize - '1' as usize;
                    let named = picker.choices.iter().any(|ch| ch.label.contains(c) || ch.detail.contains(c));
                    (i < picker.choices.len() && !named).then_some(i)
                }
                _ => None,
            };
            if let Some(i) = numbered {
                return self.choose(i);
            }
            match key.code {
                KeyCode::Up => d.selected = d.selected.checked_sub(1).unwrap_or(n.saturating_sub(1)),
                KeyCode::Down | KeyCode::Tab => d.selected = (d.selected + 1) % n.max(1),
                KeyCode::PageUp => d.selected = d.selected.saturating_sub(DIALOG_PAGE),
                KeyCode::PageDown => d.selected = (d.selected + DIALOG_PAGE).min(n.saturating_sub(1)),
                KeyCode::Home => d.selected = 0,
                KeyCode::End => d.selected = n.saturating_sub(1),
                KeyCode::Enter if n > 0 => {
                    let i = d.selected.min(n - 1);
                    return self.choose(i);
                }
                KeyCode::Esc => self.dialog = None,
                KeyCode::Backspace => {
                    filter.pop();
                    d.selected = 0;
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    filter.push(c);
                    d.selected = 0;
                }
                _ => {}
            }
            return vec![];
        }
        // Typing a free-form answer.
        if d.typing.is_some() {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            let no_options = match &d.kind {
                DialogKind::Questions { questions, at, .. } => questions.get(*at).is_none_or(|q| q.options.is_empty()),
                _ => false,
            };
            match key.code {
                KeyCode::Enter => {
                    let text = d.typing.as_ref().map(Editor::text).unwrap_or_default();
                    let trimmed = text.trim().to_string();
                    if !trimmed.is_empty() {
                        d.typing = None;
                        self.answer_question(trimmed);
                    } else {
                        self.set_hint("Type an answer first, or press Esc");
                    }
                }
                KeyCode::Esc => {
                    if no_options {
                        self.cancel_question_dialog();
                    } else {
                        d.typing = None;
                    }
                }
                KeyCode::Backspace if alt || ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.delete_word();
                    }
                }
                KeyCode::Backspace => {
                    if let Some(e) = d.typing.as_mut() {
                        e.backspace();
                    }
                }
                KeyCode::Delete => {
                    if let Some(e) = d.typing.as_mut() {
                        e.delete();
                    }
                }
                KeyCode::Left if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.word_left();
                    }
                }
                KeyCode::Right if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.word_right();
                    }
                }
                KeyCode::Left => {
                    if let Some(e) = d.typing.as_mut() {
                        e.left();
                    }
                }
                KeyCode::Right => {
                    if let Some(e) = d.typing.as_mut() {
                        e.right();
                    }
                }
                KeyCode::Home => {
                    if let Some(e) = d.typing.as_mut() {
                        e.home();
                    }
                }
                KeyCode::End => {
                    if let Some(e) = d.typing.as_mut() {
                        e.end();
                    }
                }
                KeyCode::Char('a') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.home();
                    }
                }
                KeyCode::Char('e') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.end();
                    }
                }
                KeyCode::Char('w') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.delete_word();
                    }
                }
                KeyCode::Char('u') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.kill_to_start();
                    }
                }
                KeyCode::Char('k') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.kill_to_end();
                    }
                }
                KeyCode::Char('z') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        e.undo();
                    }
                }
                KeyCode::Char('y') if ctrl => {
                    if let Some(e) = d.typing.as_mut() {
                        if !e.redo() {
                            e.yank();
                        }
                    }
                }
                KeyCode::Char('b') if alt => {
                    if let Some(e) = d.typing.as_mut() {
                        e.word_left();
                    }
                }
                KeyCode::Char('f') if alt => {
                    if let Some(e) = d.typing.as_mut() {
                        e.word_right();
                    }
                }
                KeyCode::Char(c) if !ctrl && c != '\n' && c != '\r' => {
                    if let Some(e) = d.typing.as_mut() {
                        e.insert(&c.to_string());
                    }
                }
                _ => {}
            }
            return vec![];
        }
        if let DialogKind::Permission { always, danger, .. } = &d.kind {
            if key.code == KeyCode::BackTab {
                return self.cycle_mode();
            }
            if matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
                let delta = if key.code == KeyCode::PageUp { -(DIALOG_PAGE as isize) } else { DIALOG_PAGE as isize };
                self.scroll_dialog(delta);
                return vec![];
            }
            // A destructive command is allowed with `y` only: Enter on Allow just says so.
            if danger.is_some() && key.code == KeyCode::Enter && d.selected + 1 < n {
                self.hint = Some(("Press y to allow it; Enter or n denies".into(), Instant::now()));
                return vec![];
            }
            let pick = match key.code {
                KeyCode::Char('y') => Some(0),
                KeyCode::Char('a') if always.is_some() => Some(1),
                KeyCode::Char('n') => Some(n.saturating_sub(1)),
                _ => None,
            };
            if let Some(i) = pick.filter(|_| !key.modifiers.contains(KeyModifiers::CONTROL)) {
                d.selected = i;
                return self.choose(i);
            }
        }
        match key.code {
            KeyCode::Up => d.selected = d.selected.checked_sub(1).unwrap_or(n.saturating_sub(1)),
            KeyCode::Down | KeyCode::Tab => d.selected = (d.selected + 1) % n.max(1),
            // A long list (an endpoint's models, a folder's conversations) by the page.
            KeyCode::PageUp => d.selected = d.selected.saturating_sub(DIALOG_PAGE),
            KeyCode::PageDown => d.selected = (d.selected + DIALOG_PAGE).min(n.saturating_sub(1)),
            KeyCode::Home => d.selected = 0,
            KeyCode::End => d.selected = n.saturating_sub(1),
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' && !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let i = c as usize - '1' as usize;
                if i < n {
                    if let DialogKind::Questions { questions, at, picked, .. } = &mut d.kind {
                        if questions.get(*at).is_some_and(|q| q.multi) && i < picked.len() {
                            d.selected = i;
                            picked[i] = !picked[i];
                            return vec![];
                        }
                    }
                    d.selected = i;
                    return self.choose(i);
                }
            }
            KeyCode::Char(' ') => {
                if let DialogKind::Questions { questions, at, picked, .. } = &mut d.kind {
                    if questions.get(*at).is_some_and(|q| q.multi) && d.selected < picked.len() {
                        picked[d.selected] = !picked[d.selected];
                    }
                }
            }
            KeyCode::Enter => {
                let i = d.selected;
                return self.choose(i);
            }
            KeyCode::Esc => {
                if matches!(d.kind, DialogKind::Questions { .. }) {
                    self.cancel_question_dialog();
                    return vec![];
                }
                return self.choose(n.saturating_sub(1));
            }
            _ => {}
        }
        vec![]
    }

    fn choose(&mut self, i: usize) -> Vec<Action> {
        let n = self.dialog_options().len();
        let Some(d) = self.dialog.as_mut() else { return vec![] };
        let allow = |updated_permissions| PermissionAnswer::Allow { updated_input: None, updated_permissions };
        let stop = |message: &str| PermissionAnswer::Deny { message: message.to_string(), interrupt: true };
        match &mut d.kind {
            DialogKind::Picker { .. } => {
                let Some(pick) = self.picker_rows().get(i).map(|c| c.pick.clone()) else { return vec![] };
                self.dialog = None;
                return match pick {
                    Pick::Run(text) => self.submit(text),
                    Pick::RunThenEdit { command, edit } => {
                        let a = self.submit(command);
                        self.editor.set(&edit);
                        a
                    }
                    Pick::Step(text) => vec![Action::Picker(text)],
                    Pick::Edit(text) => {
                        self.editor.set(&text);
                        vec![]
                    }
                };
            }
            DialogKind::Viewer { .. }
            | DialogKind::Form { .. }
            | DialogKind::Manager { .. }
            | DialogKind::ShellInput { .. } => {}
            DialogKind::Permission { always, .. } => {
                let always_row = always.is_some();
                let suggestions = d.prompt.as_ref().map(|p| p.suggestions.clone()).unwrap_or_default();
                let a = match (i, always_row) {
                    (0, _) => allow(vec![]),
                    // Accept edits is not offered here: its "always" switches to Auto.
                    (1, true) => allow(
                        suggestions
                            .iter()
                            .filter_map(|s| serde_json::to_value(s).ok())
                            .map(|mut v| {
                                if v["type"] == "setMode" && v["mode"] == "acceptEdits" {
                                    v["mode"] = json!("auto");
                                }
                                v
                            })
                            .collect(),
                    ),
                    _ => stop(
                        "The user said no; nothing was run. Don't run it again or reach the same result another way \
                         (another command, shell or tool). Wait for them to say what to do instead.",
                    ),
                };
                self.answer(a);
            }
            DialogKind::Plan => {
                let a = match i {
                    0 => allow(vec![json!({"type": "setMode", "mode": "auto", "destination": "session"})]),
                    1 => allow(vec![]),
                    _ => stop("The user wants to keep planning. Wait for their feedback on the plan."),
                };
                self.answer(a);
            }
            DialogKind::Questions { questions, at, picked, .. } => {
                let Some(q) = questions.get(*at) else { return vec![] };
                if i >= q.options.len() || i + 1 == n {
                    if d.typing.is_none() {
                        d.typing = Some(Editor::default());
                    }
                    return vec![];
                }
                let answer = if q.multi {
                    let mut chosen: Vec<String> =
                        q.options.iter().zip(picked.iter()).filter(|(_, p)| **p).map(|(o, _)| o.0.clone()).collect();
                    if chosen.is_empty() {
                        chosen.push(q.options[i].0.clone());
                    }
                    chosen.join(", ")
                } else {
                    q.options[i].0.clone()
                };
                self.answer_question(answer);
            }
        }
        vec![]
    }

    fn answer_question(&mut self, answer: String) {
        let Some(d) = self.dialog.as_mut() else { return };
        let DialogKind::Questions { questions, at, answers, picked } = &mut d.kind else { return };
        let Some(cur) = questions.get(*at) else { return };
        answers.insert(cur.question.clone(), json!(answer));
        if *at + 1 < questions.len() {
            *at += 1;
            let next_opts = questions[*at].options.len();
            *picked = vec![false; next_opts];
            d.selected = 0;
            d.typing = (next_opts == 0).then(Editor::default);
            return;
        }
        let mut input = d.prompt.as_ref().map(|p| p.input.clone()).unwrap_or_else(|| json!({}));
        if !input.is_object() {
            input = json!({});
        }
        input["answers"] = Value::Object(std::mem::take(answers));
        self.answer(PermissionAnswer::Allow { updated_input: Some(input), updated_permissions: vec![] });
    }

    fn open_picker(&mut self, picker: Picker) {
        self.flush_live();
        let selected = picker.choices.iter().position(|c| c.current).unwrap_or(0);
        self.show(Dialog {
            prompt: None,
            reply: None,
            kind: DialogKind::Picker { picker, filter: String::new() },
            selected,
            scroll: 0,
            typing: None,
        });
    }

    // ---- screens ----

    /// Show a screen (`/diff`, `/context`, `/hooks`, `/agents`).
    pub fn open_screen(&mut self, screen: Screen) {
        self.answer_panel = false;
        self.flush_live();
        let kind = DialogKind::Viewer { screen, cursor: 0, top: 0, back: vec![] };
        self.show(Dialog { prompt: None, reply: None, kind, selected: 0, scroll: 0, typing: None });
    }

    /// The open screen: its rows, the highlighted row and the first row shown.
    pub fn viewer(&self) -> Option<(&Screen, usize, usize)> {
        match &self.dialog.as_ref()?.kind {
            DialogKind::Viewer { screen, cursor, top, .. } => Some((screen, *cursor, *top)),
            _ => None,
        }
    }

    /// The open form and the field being edited.
    pub fn form(&self) -> Option<(&Form, usize)> {
        match &self.dialog.as_ref()?.kind {
            DialogKind::Form { form, at } => Some((form, *at)),
            _ => None,
        }
    }

    /// The rows a `/diff` screen draws as a code preview: each row's action and the screen row it
    /// came from. `None` when the screen draws its rows as they are.
    fn viewer_layout(&self, split: bool) -> Option<Vec<(Option<RowAction>, usize)>> {
        let inner = self.viewer_inner_w.get();
        if inner == 0 {
            return None;
        }
        let (screen, _, _) = self.viewer()?;
        let rows = super::diff::viewer_diff_rows(screen, &self.theme, inner, split)?;
        Some(rows.into_iter().map(|r| (r.action, r.src_idx)).collect())
    }

    fn viewer_key(&mut self, key: KeyEvent) -> Vec<Action> {
        let page = self.viewer_page.get().max(1);
        let layout = self.viewer_layout(self.diff_split);
        // `s` swaps a diff between side by side and unified, keeping the same change in view.
        if key.code == KeyCode::Char('s') && layout.is_some() {
            let flipped = self.viewer_layout(!self.diff_split);
            if let (Some(old), Some(new)) = (layout.as_ref(), flipped) {
                self.diff_split = !self.diff_split;
                if let Some(Dialog { kind: DialogKind::Viewer { cursor, top, back, .. }, .. }) = self.dialog.as_mut() {
                    let src = old.get(*cursor).map(|r| r.1).unwrap_or(0);
                    let at = new.iter().position(|r| r.1 >= src).unwrap_or(new.len().saturating_sub(1));
                    *cursor = at;
                    *top = at;
                    back.clear();
                }
                self.dirty = true;
            }
            return vec![];
        }
        let Some(Dialog { kind: DialogKind::Viewer { screen, cursor, top, back }, .. }) = self.dialog.as_mut() else {
            return vec![];
        };
        let actions: Vec<Option<RowAction>> = match layout {
            Some(l) => l.into_iter().map(|r| r.0).collect(),
            None => screen.rows.iter().map(|r| r.action.clone()).collect(),
        };
        let last = actions.len().saturating_sub(1);
        // Nothing to choose: the keys scroll the page, and no row is highlighted.
        if actions.iter().all(|a| a.is_none()) {
            // The rows as drawn, wrapped to the box: more than the screen's own when lines wrap.
            let drawn = self.viewer_rows.get().max(actions.len());
            let bottom = drawn.saturating_sub(page);
            *top = match key.code {
                KeyCode::Up => top.saturating_sub(1),
                KeyCode::Down => (*top + 1).min(bottom),
                KeyCode::PageUp => top.saturating_sub(page),
                KeyCode::PageDown | KeyCode::Char(' ') => (*top + page).min(bottom),
                KeyCode::Home => 0,
                KeyCode::End => bottom,
                KeyCode::Esc | KeyCode::Left | KeyCode::Char('q') | KeyCode::Enter => {
                    self.dialog = None;
                    return vec![];
                }
                _ => *top,
            };
            *cursor = *top;
            return vec![];
        }
        match key.code {
            KeyCode::Up => *cursor = cursor.saturating_sub(1),
            KeyCode::Down => *cursor = (*cursor + 1).min(last),
            KeyCode::PageUp => *cursor = cursor.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => *cursor = (*cursor + page).min(last),
            KeyCode::Home => *cursor = 0,
            KeyCode::End => *cursor = last,
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('q') => match back.pop() {
                Some(from) if key.code != KeyCode::Char('q') => *cursor = from,
                _ => {
                    self.dialog = None;
                    return vec![];
                }
            },
            KeyCode::Enter | KeyCode::Right => match actions.get(*cursor).cloned().flatten() {
                Some(RowAction::Jump(to)) => {
                    back.push(*cursor);
                    *cursor = to.min(last);
                    // The target goes to the top, so what follows it shows.
                    *top = *cursor;
                }
                Some(RowAction::Run(text)) if key.code == KeyCode::Enter => {
                    self.dialog = None;
                    return self.submit(text);
                }
                Some(RowAction::Confirm { question, command }) if key.code == KeyCode::Enter => {
                    let choices = vec![
                        Choice {
                            label: "Yes".into(),
                            detail: command.clone(),
                            pick: Pick::Run(command),
                            current: false,
                        },
                        Choice {
                            label: "No".into(),
                            detail: String::new(),
                            pick: Pick::Edit(String::new()),
                            current: false,
                        },
                    ];
                    self.dialog = None;
                    self.open_picker(Picker { title: question, choices });
                    return vec![];
                }
                Some(RowAction::Form(form)) if key.code == KeyCode::Enter => {
                    self.dialog = Some(Dialog {
                        prompt: None,
                        reply: None,
                        kind: DialogKind::Form { form, at: 0 },
                        selected: 0,
                        scroll: 0,
                        typing: None,
                    });
                    return vec![];
                }
                _ => {}
            },
            _ => {}
        }
        // Keep the highlighted row in view.
        if *cursor < *top {
            *top = *cursor;
        } else if *cursor >= *top + page {
            *top = *cursor + 1 - page;
        }
        vec![]
    }

    fn form_key(&mut self, key: KeyEvent) -> Vec<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(Dialog { kind: DialogKind::Form { form, at }, .. }) = self.dialog.as_mut() else { return vec![] };
        let n = form.fields.len();
        match key.code {
            KeyCode::Esc => self.dialog = None,
            KeyCode::Enter => {
                let text = form.command();
                self.dialog = None;
                return self.submit(text);
            }
            KeyCode::Tab | KeyCode::Down => *at = (*at + 1) % n.max(1),
            KeyCode::BackTab | KeyCode::Up => *at = at.checked_sub(1).unwrap_or(n.saturating_sub(1)),
            code => match form.fields.get_mut(*at).map(|f| &mut f.kind) {
                Some(FieldKind::Text(t)) => match code {
                    KeyCode::Backspace => {
                        t.pop();
                    }
                    KeyCode::Char('u') if ctrl => t.clear(),
                    KeyCode::Char(c) if !ctrl => t.push(c),
                    _ => {}
                },
                Some(FieldKind::Choice { options, at: i }) => match code {
                    KeyCode::Left => *i = i.checked_sub(1).unwrap_or(options.len().saturating_sub(1)),
                    KeyCode::Right | KeyCode::Char(' ') => *i = (*i + 1) % options.len().max(1),
                    _ => {}
                },
                Some(FieldKind::Multi { options, picked, at: i }) => match code {
                    KeyCode::Left => *i = i.checked_sub(1).unwrap_or(options.len().saturating_sub(1)),
                    KeyCode::Right => *i = (*i + 1) % options.len().max(1),
                    KeyCode::Char(' ') if *i < picked.len() => picked[*i] = !picked[*i],
                    _ => {}
                },
                None => {}
            },
        }
        vec![]
    }

    /// Esc on a dialog that the reply can't reach any more (the turn was interrupted).
    pub fn close_dialog_if_stale(&mut self) {
        // A question the engine withdrew (a mode switch allowed the call), or a command's prompt
        // that no longer waits (it ended, was interrupted, or went on in the background).
        let stale = |d: &Dialog| match &d.kind {
            DialogKind::ShellInput { reply, .. } => reply.as_ref().is_some_and(|r| r.is_closed()),
            _ => d.reply.as_ref().is_some_and(|r| r.is_closed()),
        };
        if self.dialog.as_ref().is_some_and(stale) {
            self.dialog = self.held.take();
            self.dirty = true;
        }
    }

    // ---- the `/` menu ----

    /// Commands matching the `/word` before the cursor. At the start of the prompt, all
    /// commands are offered; mid-prompt, only skills, custom commands, and MCP prompts.
    pub fn menu(&self) -> Vec<&CommandInfo> {
        if self.menu_dismissed || self.dialog.is_some() || self.search.is_some() || self.find.is_some() {
            return vec![];
        }
        let (_, word) = self.editor.word_before_cursor();
        let Some(q) = word.strip_prefix('/') else { return vec![] };
        if q.contains('/') || q.contains('\\') {
            return vec![];
        }
        let q = q.to_lowercase();
        let sole = self.editor.word_is_sole_prompt();
        let is_skill = |name: &str| self.skills.iter().any(|s| s.eq_ignore_ascii_case(name));
        let eligible = |c: &&CommandInfo| sole || is_skill(&c.name) || kodact_core::commands::lookup(&c.name).is_none();
        let skill_kw = q.len() >= 2 && ("skill".starts_with(&q) || q == "skills");
        let mut starts: Vec<&CommandInfo> =
            self.commands.iter().filter(eligible).filter(|c| c.name.to_lowercase().starts_with(&q)).collect();
        // The name typed in full first, then the project's and the person's own skills and commands
        // before the built-ins: "/rel" toward a skill /release offered /release-notes, /reload-plugins
        // and /reload-skills above it, and Enter ran /release-notes. Otherwise the list's order.
        starts.sort_by_key(|c| (c.name.to_lowercase() != q, kodact_core::commands::lookup(&c.name).is_some()));
        let contains = self
            .commands
            .iter()
            .filter(eligible)
            .filter(|c| !c.name.to_lowercase().starts_with(&q) && c.name.to_lowercase().contains(&q));
        starts.extend(contains);
        if skill_kw {
            let by_skill = self.commands.iter().filter(eligible).filter(|c| {
                is_skill(&c.name) && !c.name.to_lowercase().starts_with(&q) && !c.name.to_lowercase().contains(&q)
            });
            starts.extend(by_skill);
        }
        starts
    }

    fn complete_command(&mut self, name: &str, trailing_space: bool) {
        let (_, word) = self.editor.word_before_cursor();
        let has_h_space = matches!(self.editor.char_after_cursor(), Some(' ' | '\t'));
        let replacement = if trailing_space && !has_h_space { format!("/{name} ") } else { format!("/{name}") };
        self.editor.replace_back(word.chars().count(), &replacement);
        if trailing_space && has_h_space {
            self.editor.right();
        }
    }

    /// Files matching the `@word` before the cursor: name matches first, then shorter paths.
    pub fn file_menu(&self) -> Vec<&str> {
        if self.menu_dismissed || self.dialog.is_some() || self.search.is_some() {
            return vec![];
        }
        let (_, word) = self.editor.word_before_cursor();
        let Some(q) = word.strip_prefix('@') else { return vec![] };
        let q = q.to_lowercase();
        let mut hits: Vec<(bool, usize, &str)> = self
            .files
            .iter()
            // What is typed already (a completed directory) isn't offered again.
            .filter(|f| f.to_lowercase().contains(&q) && f.to_lowercase() != q)
            .map(|f| {
                let name = f.trim_end_matches('/').rsplit('/').next().unwrap_or(f).to_lowercase();
                (!name.starts_with(&q), f.len(), f.as_str())
            })
            .collect();
        hits.sort();
        hits.into_iter().take(FILE_MATCHES).map(|(_, _, f)| f).collect()
    }

    fn complete_file(&mut self, path: &str) {
        let (_, word) = self.editor.word_before_cursor();
        // A path with spaces is quoted, the way `@` mentions read it. A directory
        // gets no trailing space, so Tab can go on into it.
        let end = if path.ends_with('/') { "" } else { " " };
        let mention =
            if path.contains(char::is_whitespace) { format!("@\"{path}\"{end}") } else { format!("@{path}{end}") };
        self.editor.replace_back(word.chars().count(), &mention);
    }

    // ---- history search (Ctrl+R) ----

    /// The newest history entry at or before `from` that contains `query`.
    fn find_history(&self, query: &str, from: Option<usize>) -> Option<usize> {
        let h = self.editor.history();
        let end = from.map(|f| f + 1).unwrap_or(h.len()).min(h.len());
        let q = query.to_lowercase();
        (0..end).rev().find(|&i| h[i].to_lowercase().contains(&q))
    }

    /// All history entries matching the active `Ctrl+R` query, newest first.
    pub fn search_matches(&self) -> Vec<(usize, &str)> {
        let Some(s) = &self.search else { return vec![] };
        let q = s.query.to_lowercase();
        self.editor
            .history()
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, entry)| entry.to_lowercase().contains(&q))
            .map(|(i, entry)| (i, entry.as_str()))
            .collect()
    }

    fn search_key(&mut self, key: KeyEvent) -> Option<Vec<Action>> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut s = self.search.take()?;
        match key.code {
            KeyCode::Char('r') if ctrl => {
                let older = s.hit.and_then(|h| h.checked_sub(1)).and_then(|o| self.find_history(&s.query, Some(o)));
                s.hit = older.or(s.hit).or_else(|| self.find_history(&s.query, None));
            }
            KeyCode::Up => {
                let older = s.hit.and_then(|h| h.checked_sub(1)).and_then(|o| self.find_history(&s.query, Some(o)));
                s.hit = older.or(s.hit);
            }
            KeyCode::Down => {
                let h = self.editor.history();
                let q = s.query.to_lowercase();
                if let Some(cur) = s.hit {
                    let newer = ((cur + 1)..h.len()).find(|&i| h[i].to_lowercase().contains(&q));
                    if let Some(n) = newer {
                        s.hit = Some(n);
                    }
                }
            }
            // Esc or Ctrl+G: back to what was typed.
            KeyCode::Esc => {
                self.editor.set(&s.draft);
                return Some(vec![]);
            }
            KeyCode::Char('g') if ctrl => {
                self.editor.set(&s.draft);
                return Some(vec![]);
            }
            KeyCode::Backspace => {
                s.query.pop();
                s.hit = self.find_history(&s.query, None);
            }
            KeyCode::Char(c) if !ctrl => {
                s.query.push(c);
                s.hit = self.find_history(&s.query, None);
            }
            // Enter takes the match into the input box; any other key takes it and then acts.
            KeyCode::Enter => return Some(vec![]),
            _ => return None,
        }
        match s.hit {
            Some(h) => {
                let text = self.editor.history()[h].clone();
                self.editor.set(&text);
            }
            None => self.editor.set(&s.draft),
        }
        self.search = Some(s);
        Some(vec![])
    }

    fn find_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let Some(mut f) = self.find.take() else { return false };
        match key.code {
            KeyCode::Esc => return true,
            KeyCode::Char('g') | KeyCode::Char('c') if ctrl => return true,
            KeyCode::Char('f') | KeyCode::Char('n') if ctrl => {
                if f.total > 0 {
                    f.current = (f.current + 1) % f.total;
                }
            }
            KeyCode::Char('p') if ctrl => {
                if f.total > 0 {
                    f.current = f.current.checked_sub(1).unwrap_or(f.total - 1);
                }
            }
            KeyCode::Enter | KeyCode::Up => {
                if f.total > 0 {
                    f.current = (f.current + 1) % f.total;
                }
            }
            KeyCode::Down => {
                if f.total > 0 {
                    f.current = f.current.checked_sub(1).unwrap_or(f.total - 1);
                }
            }
            KeyCode::Backspace => {
                f.query.pop();
                f.current = 0;
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                f.query.push(c);
                f.current = 0;
            }
            _ => {
                self.find = Some(f);
                return false;
            }
        }
        self.find = Some(f);
        true
    }

    // ---- keys ----

    pub fn on_term_event(&mut self, ev: Event) -> Vec<Action> {
        self.dirty = true;
        match ev {
            // Through the user's key bindings first (keybindings.json).
            Event::Key(k) if k.kind != KeyEventKind::Release => match self.keymap.translate(k) {
                Some(k) => self.on_key(k),
                None => vec![],
            },
            Event::Paste(text) => {
                self.danger_armed = false;
                if let Some(e) = self.dialog.as_mut().and_then(|d| d.typing.as_mut()) {
                    e.insert(&text);
                } else if self.dialog.is_none() {
                    // A file dragged onto the terminal arrives as its path, pasted: an image's is
                    // attached, as `--image` would, instead of sent as text the model can't open.
                    if let Some(path) = dropped_image_path(&text) {
                        match super::clipboard::AttachedImage::from_path(&path).and_then(|img| {
                            let name = img.name.clone();
                            self.attach_image(img).map(|_| name)
                        }) {
                            Ok(name) => self.flash_hint(format!("Attached {name}")),
                            Err(e) => self.flash_hint(e),
                        }
                        self.dirty = true;
                        return vec![];
                    }
                    let text = self.fold_paste(text);
                    self.editor.insert(&text);
                }
                vec![]
            }
            _ => vec![],
        }
    }

    /// A paste too big to read in the input box stands there as one line, `[Pasted text #1
    /// +400 lines]`; the prompt sent carries the whole text (`unfold_pastes`).
    fn fold_paste(&mut self, text: String) -> String {
        const MAX_LINES: usize = 10;
        const MAX_CHARS: usize = 1000;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines = text.trim_end_matches('\n').lines().count();
        let chars = text.chars().count();
        if lines <= MAX_LINES && chars <= MAX_CHARS {
            return text;
        }
        self.pastes.push(text);
        let n = self.pastes.len();
        let size = if lines > 1 {
            format!("+{} lines", kodact_core::commands::thousands(lines as u64))
        } else {
            format!("{} chars", kodact_core::commands::thousands(chars as u64))
        };
        format!("[Pasted text #{n} {size}]")
    }

    /// The prompt as sent: each folded paste put back in its place.
    fn unfold_pastes(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (i, paste) in self.pastes.iter().enumerate() {
            let n = i + 1;
            let Some(at) = out.find(&format!("[Pasted text #{n} ")) else { continue };
            let Some(len) = out[at..].find(']') else { continue };
            out.replace_range(at..at + len + 1, paste);
        }
        out
    }

    fn set_hint(&mut self, text: &str) {
        self.hint = Some((text.to_string(), Instant::now()));
    }

    fn cycle_mode(&mut self) -> Vec<Action> {
        let cur = PermissionMode::parse(&self.status.mode).unwrap_or(PermissionMode::Default);
        let next = cur.next(!self.danger_blocked);
        if next == PermissionMode::BypassPermissions && !self.danger_confirmed {
            self.danger_armed = true;
            return vec![];
        }
        self.set_mode(next)
    }

    fn set_mode(&mut self, mode: PermissionMode) -> Vec<Action> {
        let from = PermissionMode::parse(&self.status.mode).unwrap_or_default();
        self.status.mode = mode.as_str().to_string();
        // The status line names the mode at once; the transcript waits until the cycling stops.
        let left = self.mode_note.map_or(from, |(left, _, _)| left);
        let busy = self.busy || self.mode_note.is_some_and(|(_, _, b)| b);
        self.mode_note = Some((left, Instant::now(), busy));
        self.set_hint(&format!("{} mode · {}", mode.label(), mode.definition()));

        // An open prompt the new mode allows is withdrawn by the engine, which re-checks it.
        vec![Action::SetMode(mode)]
    }

    /// Write the pending mode change into the transcript, once: nothing when Shift+Tab came
    /// back to the mode it started from.
    fn note_mode(&mut self) {
        let Some((left, _, busy)) = self.mode_note.take() else { return };
        let mode = PermissionMode::parse(&self.status.mode).unwrap_or_default();
        if mode == left {
            return;
        }
        let m_str = mode.as_str();
        self.gap();
        let t = self.theme;
        let mut spans = vec![
            Span::styled("── ", t.hairline()),
            Span::styled("◆ ", t.mode(m_str)),
            Span::styled(format!("{} mode", mode.label()), t.mode(m_str).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" · {}", mode.short_rule()), t.subtle()),
            Span::styled(format!(" - {}", mode.definition()), t.dim()),
        ];
        if busy {
            spans.push(Span::styled(" (active immediately)", t.subtle()));
        }
        spans.push(Span::styled(" ──", t.hairline()));
        self.pending.push(Line::from(spans));
    }

    /// The welcome page's suggestion cards. From an empty prompt Tab or ↓ gives the
    /// keyboard to the first card; ←/→ (or Tab) move along; Enter sends the
    /// card's prompt; Esc or ↑ hands the keyboard back to the prompt, and so does typing,
    /// with the key typed. `None` when the cards don't take the key.
    fn card_key(&mut self, key: KeyEvent, modified: bool) -> Option<Vec<Action>> {
        let cards_shown = self.front && self.look == super::look::Look::Frame && !self.busy && self.cards_drawn.get();
        if !cards_shown || !self.editor.is_empty() {
            self.card = None;
            return None;
        }
        let n = super::front::CARDS.len();
        let Some(i) = self.card else {
            if !modified && matches!(key.code, KeyCode::Tab | KeyCode::Down) && key.modifiers.is_empty() {
                self.card = Some(0);
                return Some(vec![]);
            }
            return None;
        };
        match key.code {
            KeyCode::Right | KeyCode::Tab => self.card = Some((i + 1) % n),
            KeyCode::Left => self.card = Some((i + n - 1) % n),
            KeyCode::Esc | KeyCode::Up => self.card = None,
            KeyCode::Enter => {
                self.card = None;
                return Some(self.submit(super::front::CARDS[i].3.to_string()));
            }
            // Anything else goes to the prompt, which has the keyboard again.
            _ => {
                self.card = None;
                return None;
            }
        }
        Some(vec![])
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Vec<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let now = Instant::now();
        // Dangerous mode waits for `y` the first time in a session: `y` turns it on,
        // and any other key skips past Dangerous to Manual (`default`). A letter other than
        // `n` (an answer) is also typed: someone who went one Shift+Tab too far and started
        // their prompt keeps its first letter.
        if self.danger_armed && (!ctrl || key.code != KeyCode::Char('c')) {
            self.danger_armed = false;
            if key.code == KeyCode::Char('y') && !ctrl && !alt {
                self.danger_confirmed = true;
                return self.set_mode(PermissionMode::BypassPermissions);
            }
            let mut actions = self.set_mode(PermissionMode::Default);
            if matches!(key.code, KeyCode::Char(c) if !matches!(c, 'n' | 'N')) && !ctrl && !alt {
                actions.extend(self.on_key(key));
            }
            return actions;
        }
        // Ctrl-C: clear, interrupt, or (twice) exit; it works in dialogs too.
        if ctrl && key.code == KeyCode::Char('c') {
            self.danger_armed = false;
            self.search = None;
            self.find = None;
            if self.dialog.is_some() {
                self.answer(PermissionAnswer::Deny { message: "The user interrupted.".into(), interrupt: true });
                return vec![Action::Interrupt];
            }
            if !self.editor.is_empty() {
                self.editor.clear();
                return vec![];
            }
            if self.busy {
                return vec![Action::Interrupt];
            }
            if self.last_ctrl_c.is_some_and(|t| now.duration_since(t) < DOUBLE_PRESS) {
                return vec![Action::Exit];
            }
            self.last_ctrl_c = Some(now);
            self.set_hint("Press Ctrl-C again to exit");
            return vec![];
        }
        if self.dialog.is_some() {
            return self.dialog_key(key);
        }
        if self.find.is_some() && self.find_key(key) {
            return vec![];
        }
        if self.search.is_some() {
            if let Some(a) = self.search_key(key) {
                return a;
            }
        }
        if let Some(a) = self.card_key(key, ctrl || alt) {
            return a;
        }
        if ctrl && key.code == KeyCode::Char('b') {
            self.sidebar = !self.sidebar;
            return vec![];
        }
        if ctrl && key.code == KeyCode::Char('o') {
            self.verbose = !self.verbose;
            self.layout_version = self.layout_version.wrapping_add(1);
            self.set_hint(if self.verbose {
                "Expanded thoughts and outputs (ctrl+o to collapse)"
            } else {
                "Collapsed thoughts and outputs"
            });
            return vec![];
        }
        if ctrl && key.code == KeyCode::Char('f') {
            self.search = None;
            self.find = Some(Find::default());
            return vec![];
        }
        if ctrl && key.code == KeyCode::Char('r') {
            self.find = None;
            let draft = self.editor.text();
            self.search = Some(Search { query: String::new(), hit: None, draft });
            return vec![];
        }
        if ctrl && key.code == KeyCode::Char('d') && self.editor.is_empty() {
            // A running turn stops first, so the session can end cleanly.
            return if self.busy { vec![Action::Interrupt, Action::Exit] } else { vec![Action::Exit] };
        }
        let files = self.file_menu().len();
        if files > 0 {
            match key.code {
                KeyCode::Up => {
                    self.menu_selected = self.menu_selected.checked_sub(1).unwrap_or(files - 1);
                    return vec![];
                }
                KeyCode::Down => {
                    self.menu_selected = (self.menu_selected + 1) % files;
                    return vec![];
                }
                KeyCode::Tab | KeyCode::Enter if !key.modifiers.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) => {
                    let path = self.file_menu()[self.menu_selected.min(files - 1)].to_string();
                    self.complete_file(&path);
                    self.menu_selected = 0;
                    return vec![];
                }
                KeyCode::Esc => {
                    self.menu_dismissed = true;
                    return vec![];
                }
                _ => {}
            }
        }
        if key.code == KeyCode::BackTab {
            return self.cycle_mode();
        }
        if key.code == KeyCode::Char('?') && self.editor.is_empty() && !ctrl && !alt {
            self.reply_lines(&keys_text(&self.keymap), false);
            return vec![];
        }
        let menu_len = self.menu().len();
        match key.code {
            KeyCode::Esc => {
                if menu_len > 0 {
                    self.menu_dismissed = true;
                    return vec![];
                }
                if self.busy {
                    return vec![Action::Interrupt];
                }
                if self.editor.is_empty() && self.last_esc.is_some_and(|t| now.duration_since(t) < DOUBLE_PRESS) {
                    self.last_esc = None;
                    return self.submit("/rewind".into());
                }
                self.last_esc = Some(now);
                if !self.editor.is_empty() {
                    self.set_hint("Esc again on an empty prompt opens /rewind");
                }
                return vec![];
            }
            KeyCode::Enter | KeyCode::Char('\n') | KeyCode::Char('\r')
                if key.modifiers.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.editor.insert("\n")
            }
            KeyCode::Char('j') if ctrl => self.editor.insert("\n"),
            KeyCode::Char('c') if alt && !ctrl => return vec![Action::Send("/copy code last".into())],
            KeyCode::Enter if ctrl && self.busy && menu_len == 0 => {
                let text = self.editor.text();
                if !text.trim().is_empty() {
                    let text = self.editor.take();
                    let actions = self.submit(text);
                    if !actions.is_empty() {
                        return actions;
                    }
                }
                if !self.queued.is_empty() && !self.forcing_queue {
                    self.forcing_queue = true;
                    self.flash_hint("Stopping current turn to send queued message");
                    return vec![Action::Interrupt];
                }
                return vec![];
            }
            KeyCode::Enter => {
                if menu_len > 0 {
                    let c = self.menu()[self.menu_selected.min(menu_len - 1)].clone();
                    let (_, word) = self.editor.word_before_cursor();
                    let typed = word.strip_prefix('/').unwrap_or(&word);
                    if self.editor.word_is_sole_prompt() {
                        // A command that takes arguments waits for them; one that doesn't runs now.
                        if c.args.is_empty() || (typed == c.name && c.args.starts_with('[')) {
                            self.complete_command(&c.name, false);
                        } else {
                            self.complete_command(&c.name, true);
                            return vec![];
                        }
                    } else if !typed.eq_ignore_ascii_case(&c.name) {
                        self.complete_command(&c.name, true);
                        self.menu_selected = 0;
                        return vec![];
                    }
                }
                let text = self.editor.text();
                if let Some(stripped) = text.strip_suffix('\\') {
                    self.editor.set(&format!("{stripped}\n"));
                    return vec![];
                }
                if text.trim().is_empty() {
                    if self.busy && !self.queued.is_empty() && !self.forcing_queue {
                        self.forcing_queue = true;
                        self.flash_hint("Stopping current turn to send queued message");
                        return vec![Action::Interrupt];
                    }
                    return vec![];
                }
                let text = self.editor.take();
                return self.submit(text);
            }
            KeyCode::Tab if menu_len > 0 => {
                let c = self.menu()[self.menu_selected.min(menu_len - 1)].clone();
                self.complete_command(&c.name, true);
            }
            KeyCode::Up if menu_len > 0 => {
                self.menu_selected = self.menu_selected.checked_sub(1).unwrap_or(menu_len - 1);
                return vec![];
            }
            KeyCode::Down if menu_len > 0 => {
                self.menu_selected = (self.menu_selected + 1) % menu_len;
                return vec![];
            }
            // A message waiting behind the turn can be taken back: Up on an empty prompt
            // puts the newest one in the input, to change or to drop (Ctrl+U). Before,
            // a queued message could only be sent.
            KeyCode::Up if self.editor.is_empty() && !self.queued.is_empty() => {
                if let Some(text) = self.queued.pop_back() {
                    self.editor.set(&text);
                    if self.queued.is_empty() {
                        self.forcing_queue = false;
                    }
                }
            }
            KeyCode::Up => {
                let w = if self.input_width > 0 { self.input_width } else { usize::MAX };
                self.editor.up_wrapped(w);
            }
            KeyCode::Down => {
                let w = if self.input_width > 0 { self.input_width } else { usize::MAX };
                self.editor.down_wrapped(w);
            }
            KeyCode::Char('p') if ctrl => {
                let w = if self.input_width > 0 { self.input_width } else { usize::MAX };
                self.editor.up_wrapped(w);
            }
            KeyCode::Char('n') if ctrl => {
                let w = if self.input_width > 0 { self.input_width } else { usize::MAX };
                self.editor.down_wrapped(w);
            }
            KeyCode::Left if ctrl => self.editor.word_left(),
            KeyCode::Right if ctrl => self.editor.word_right(),
            KeyCode::Left => self.editor.left(),
            KeyCode::Right => self.editor.right(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            KeyCode::Char('v') if alt || ctrl => return vec![Action::PasteImage],
            KeyCode::Backspace if self.editor.is_empty() && !self.pending_images.is_empty() => {
                self.pending_images.pop();
                self.flash_hint("Removed attached image");
            }
            KeyCode::Backspace if alt || ctrl => self.editor.delete_word(),
            KeyCode::Backspace => self.editor.backspace(),
            KeyCode::Delete => self.editor.delete(),
            KeyCode::Char('a') if ctrl => self.editor.home(),
            KeyCode::Char('e') if ctrl => self.editor.end(),
            KeyCode::Char('w') if ctrl => self.editor.delete_word(),
            KeyCode::Char('u') if ctrl => self.editor.kill_to_start(),
            KeyCode::Char('k') if ctrl => self.editor.kill_to_end(),
            KeyCode::Char('z') if ctrl && key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.editor.redo();
            }
            KeyCode::Char('Z') if ctrl => {
                self.editor.redo();
            }
            KeyCode::Char('z') if ctrl => {
                self.editor.undo();
            }
            KeyCode::Char('y') if ctrl => {
                if !self.editor.redo() {
                    self.editor.yank();
                }
            }
            KeyCode::Char('b') if alt => self.editor.word_left(),
            KeyCode::Char('f') if alt => self.editor.word_right(),
            KeyCode::Char(c) if !ctrl => self.editor.insert(&c.to_string()),
            _ => {}
        }
        // Typing changes the menu: show it again from the top.
        self.menu_dismissed = false;
        if self.menu().len() != menu_len || self.file_menu().len() != files {
            self.menu_selected = 0;
        }
        vec![]
    }

    /// `/color [name|default]`: the accent colour for this session.
    fn color_command(&mut self, arg: &str) -> (String, bool) {
        let names: Vec<&str> = super::text::ACCENTS.iter().map(|(n, _)| *n).collect();
        let list = format!("Colours: {}, default.", names.join(", "));
        match arg {
            "" => (format!("The accent colour marks prompts, answers and selections. {list} /color <name> sets it for this session."), false),
            "default" | "reset" => {
                self.theme.accent = None;
                ("Accent colour: KodAct's own.".into(), false)
            }
            name => match super::text::ACCENTS.iter().find(|(n, _)| *n == name) {
                Some((n, c)) => {
                    self.theme.accent = Some(*c);
                    let note = if self.theme.color { "" } else { " (Colour is off, so it shows once colour is on.)" };
                    (format!("Accent colour: {n}, for this session.{note}"), false)
                }
                None => (format!("Unknown colour {name:?}. {list}"), true),
            },
        }
    }

    /// `/focus [on|off]`: keep tool calls out of the scrollback.
    fn focus_command(&mut self, arg: &str) -> (String, bool) {
        let on = match arg {
            "" => !self.focus,
            "on" => true,
            "off" => false,
            _ => return ("Usage: /focus [on|off]".into(), true),
        };
        self.focus = on;
        let text = if on {
            "Focus on: tool calls and their results stay out of the scrollback (the spinner still names the tool). /focus again turns it off."
        } else {
            "Focus off: tool calls show again."
        };
        (text.into(), false)
    }

    /// Send `text` as if typed (queued while a turn runs).
    /// Show an action command's answer without writing it into the conversation: one short
    /// line is a toast in the status line, anything longer a panel that closes with Esc.
    fn show_action(&mut self, text: &str, is_error: bool) {
        let title = self.action.take().unwrap_or_default();
        let text = text.trim_end();
        if text.trim().is_empty() {
            return;
        }
        if !text.contains('\n') && text.chars().count() <= TOAST_MAX_CHARS {
            self.toast = Some((text.trim().to_string(), is_error, Instant::now()));
            return;
        }
        self.open_screen(action_panel(&title, text, is_error));
        self.answer_panel = true;
    }

    /// Show a transient status hint for `HINT_FOR` seconds.
    pub fn flash_hint(&mut self, msg: impl Into<String>) {
        self.hint = Some((msg.into(), Instant::now()));
    }

    /// Attach an image to the next prompt (enforcing `MAX_IMAGES`).
    pub fn attach_image(&mut self, img: super::clipboard::AttachedImage) -> Result<(), String> {
        if self.pending_images.len() >= super::clipboard::MAX_IMAGES {
            return Err(format!("at most {} images can be attached per prompt", super::clipboard::MAX_IMAGES));
        }
        let label = img.pill_label(self.pending_images.len() + 1);
        self.pending_images.push(img);
        self.flash_hint(format!("Attached {label}"));
        Ok(())
    }

    pub fn submit(&mut self, text: String) -> Vec<Action> {
        self.note_mode();
        self.front = false;
        self.menu_selected = 0;
        self.menu_dismissed = false;
        // The UI's own immediate commands answer at once, even while a turn runs.
        let local = match text.trim() {
            "/keybindings" => Some((keys_text(&self.keymap), false)),
            "/terminal-setup" => {
                let install = super::terminal_setup::install_note(&super::terminal_setup::Env::current());
                Some((terminal_setup_text(super::keyboard_protocol(), &install), false))
            }
            t if t == "/color" || t.starts_with("/color ") => Some(self.color_command(t["/color".len()..].trim())),
            t if t == "/focus" || t.starts_with("/focus ") => Some(self.focus_command(t["/focus".len()..].trim())),
            // The agents' manager: a screen of what the UI saw, at once, even mid-turn.
            "/manager" => {
                self.open_manager();
                return vec![];
            }
            _ => None,
        };
        if let Some((answer, is_error)) = local {
            self.action = Some(text.trim().to_string());
            self.show_action(&answer, is_error);
            return vec![];
        }
        if self.busy {
            // Immediate commands (/status, /usage, /btw ...) are answered from the session view
            // while the turn runs (C17), as a toast or a panel; anything else waits for the
            // turn to end.
            if kodact_core::commands::immediate(&text, &kodact_core::commands::Catalog::default()) {
                self.action = Some(text.trim().to_string());
                return vec![Action::Send(self.unfold_pastes(&text))];
            }
            self.queued.push_back(text);
            return vec![];
        }
        if is_action_candidate(&text) && self.pending_images.is_empty() {
            // A built-in: shown only if it turns into a prompt (see `unechoed`).
            self.action = Some(text.trim().to_string());
            self.unechoed = Some(text.clone());
            self.busy = true;
            self.busy_since = Some(Instant::now());
            self.activity = format!("Running {}", text.split_whitespace().next().unwrap_or(""));
            return vec![Action::Send(self.unfold_pastes(&text))];
        }
        if !self.pending_images.is_empty() {
            let imgs = std::mem::take(&mut self.pending_images);
            let badges: Vec<String> =
                imgs.iter().enumerate().map(|(i, img)| format!("[{}]", img.pill_label(i + 1))).collect();
            let sent = self.start(text);
            self.pending.push(Line::from(Span::styled(format!("  {}", badges.join(" ")), self.theme.dim())));
            return vec![Action::SendWithImages(sent, imgs)];
        }
        vec![Action::Send(self.start(text))]
    }
}

/// Where a sub-agent is, for `/manager`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Running,
    Done,
    Failed,
    Stopped,
}

/// One sub-agent of the session, as the UI saw it: its call, its steps and its result.
#[derive(Debug, Clone)]
pub struct AgentRecord {
    /// Its Task call's id, or its subtask id (what `/tasks stop` takes).
    pub id: String,
    /// Started by `/subtask`: in the background, from the whole conversation.
    pub background: bool,
    pub description: String,
    pub agent_type: String,
    /// The model its call asked for, and the one (and endpoint) its result says it ran on.
    pub asked_model: Option<String>,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub state: AgentState,
    pub started: Instant,
    pub duration_ms: Option<u64>,
    pub tool_calls: Option<u64>,
    pub trail: Vec<String>,
    /// Its report (or why it failed), as returned.
    pub report: String,
    /// Its task list (TodoWrite), as done of total: a measured progress bar.
    pub todos: Option<(usize, usize)>,
    /// Its own git worktree when it had one: the branch, the folder, and whether it was kept.
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub kept: bool,
    /// The tokens it has read (its requests' input, cached or not, and its output): counted from
    /// its messages while it runs, then from its result's `subagentUsage`.
    pub read_tokens: u64,
    /// The plan's step in progress when it was sent, if the main session kept a plan.
    pub plan_step: Option<String>,
    /// When it last sent anything (a streamed token, a message, a tool result): how long a
    /// running agent has been silent.
    pub heard: Instant,
    /// Its result has come back. Until then a state of done comes from its own last message:
    /// parallel calls hand back their results together, when the slowest ends, so an agent
    /// that finished early would otherwise show as working until then.
    pub settled: bool,
}

impl AgentRecord {
    /// A record for tests: an agent of `kind` that has just started.
    #[cfg(test)]
    pub fn for_tests(id: &str, kind: &str) -> Self {
        Self::started(id, &json!({"subagent_type": kind, "description": format!("job {id}"), "prompt": "p"}))
    }

    fn started(id: &str, input: &Value) -> Self {
        let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
        AgentRecord {
            id: id.to_string(),
            background: false,
            description: s("description").unwrap_or("(no description)").to_string(),
            agent_type: s("subagent_type").unwrap_or("general-purpose").to_string(),
            asked_model: s("model").map(str::to_string),
            model: None,
            endpoint: None,
            state: AgentState::Running,
            started: Instant::now(),
            duration_ms: None,
            tool_calls: None,
            trail: vec![],
            report: String::new(),
            todos: None,
            branch: None,
            worktree: None,
            kept: false,
            read_tokens: 0,
            plan_step: None,
            heard: Instant::now(),
            settled: false,
        }
    }

    fn finished(&mut self, text: &str, failed: bool, result: Option<&Value>) {
        self.settled = true;
        self.report = text.to_string();
        let status = result.and_then(|r| r.get("status")).and_then(Value::as_str);
        self.state = match (failed, status) {
            (_, Some("stopped")) => AgentState::Stopped,
            (true, _) => AgentState::Failed,
            _ => AgentState::Done,
        };
        if let Some(r) = result {
            // What it read in all, as its run counted it.
            if let Some(u) = r.pointer("/subagentUsage/usage") {
                let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let all = n("input_tokens")
                    + n("output_tokens")
                    + n("cache_read_input_tokens")
                    + n("cache_creation_input_tokens");
                if all > 0 {
                    self.read_tokens = all;
                }
            }
            self.model = r.get("model").and_then(Value::as_str).map(str::to_string);
            self.endpoint = r.get("endpoint").and_then(Value::as_str).map(str::to_string);
            self.duration_ms = r.get("totalDurationMs").and_then(Value::as_u64);
            self.tool_calls = r.get("totalToolUseCount").and_then(Value::as_u64);
            if let Some(w) = r.get("worktree") {
                self.branch = w.get("branch").and_then(Value::as_str).map(str::to_string);
                self.worktree = w.get("path").and_then(Value::as_str).map(str::to_string);
                self.kept = w.get("kept").and_then(Value::as_bool).unwrap_or(false);
            }
        }
    }
}

impl App {
    /// A background agent (`/subtask`) started or finished: kept with the others for /manager.
    fn on_subtask(&mut self, data: &Value) {
        let id = data.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        if id.is_empty() {
            return;
        }
        let status = data.get("status").and_then(Value::as_str).unwrap_or("");
        if status == "started" {
            let task = data.get("task").and_then(Value::as_str).unwrap_or("(no task)");
            let mut rec = AgentRecord::started(&id, &json!({"description": task.lines().next().unwrap_or(task)}));
            rec.background = true;
            rec.agent_type = "subtask".into();
            self.agent_log.push(rec);
            return;
        }
        let Some(rec) = self.agent_log.iter_mut().find(|a| a.id == id) else { return };
        rec.report = data.get("result").and_then(Value::as_str).unwrap_or("").to_string();
        rec.duration_ms = data.get("duration_ms").and_then(Value::as_u64);
        rec.tool_calls = data.get("num_tool_calls").and_then(Value::as_u64);
        rec.state = match status {
            "completed" => AgentState::Done,
            "stopped" | "interrupted" => AgentState::Stopped,
            _ => AgentState::Failed,
        };
    }

    /// /manager is open while an agent runs: the UI keeps ticking, so its spinners, bars and
    /// times move.
    pub fn manager_live(&self) -> bool {
        self.manager().is_some() && self.agent_log.iter().any(|a| a.state == AgentState::Running)
    }

    /// The model's plan for the sidebar, from a TodoWrite call or a task tool's result (`todos`).
    fn set_plan(&mut self, list: &Value) {
        self.todos = todo_items(list);
        self.todo_active = active_task(list);
    }

    /// The colour of a kind of agent: the next of [`super::palette::AGENT_HUES`] as each kind first
    /// runs in the session, kept for the rest of it. A kind not seen yet takes the next one.
    pub fn agent_hue(&self, kind: &str) -> super::palette::Role {
        let mut seen: Vec<&str> = vec![];
        for a in &self.agent_log {
            if !seen.contains(&a.agent_type.as_str()) {
                seen.push(&a.agent_type);
            }
        }
        super::palette::agent_hue(seen.iter().position(|k| *k == kind).unwrap_or(seen.len()))
    }

    /// The open manager: where the highlighted agent is in `manager::ordered`'s order now, and
    /// the question waiting for y/n, if any.
    pub fn manager(&self) -> Option<(usize, Option<&str>)> {
        match &self.dialog.as_ref()?.kind {
            DialogKind::Manager { sel, confirm } => {
                let at = super::manager::ordered(self).iter().position(|a| a.id == *sel).unwrap_or(0);
                Some((at, confirm.as_ref().map(|(q, _)| q.as_str())))
            }
            _ => None,
        }
    }

    /// Open `/manager` on the first agent.
    pub fn open_manager(&mut self) {
        self.flush_live();
        self.answer_panel = false;
        let first = super::manager::ordered(self).first().map(|a| a.id.clone()).unwrap_or_default();
        let kind = DialogKind::Manager { sel: first, confirm: None };
        self.show(Dialog { prompt: None, reply: None, kind, selected: 0, scroll: 0, typing: None });
    }

    /// The manager's keys: ↑↓ (j k) select; s stops a running agent and m merges a kept branch,
    /// each after a y; d shows the branch's changes; ⏎ (o) reads the whole report; esc (q) closes.
    fn manager_key(&mut self, key: KeyEvent) -> Vec<Action> {
        // What the highlighted agent allows, decided before anything changes.
        let (id, confirm) = match &self.dialog.as_ref().map(|d| &d.kind) {
            Some(DialogKind::Manager { sel, confirm }) => (sel.clone(), confirm.clone()),
            _ => return vec![],
        };
        let agents: Vec<AgentRecord> = super::manager::ordered(self).into_iter().cloned().collect();
        let n = agents.len();
        // Where the highlighted agent is now (the order changes as agents finish), and the id of
        // the agent at a place in the list.
        let pos = agents.iter().position(|a| a.id == id).unwrap_or(0);
        let here = agents.get(pos).cloned();
        let at = |i: usize| agents.get(i.min(n.saturating_sub(1))).map(|a| a.id.clone()).unwrap_or_default();
        let set = |app: &mut App, sel: String, confirm: Option<(String, String)>| {
            if let Some(Dialog { kind: DialogKind::Manager { sel: s, confirm: c }, .. }) = app.dialog.as_mut() {
                *s = sel;
                *c = confirm;
            }
            app.dirty = true;
        };
        let sel = at(pos);
        if let Some((_, command)) = confirm {
            match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    set(self, sel, None);
                    // A shell command's output belongs in the conversation: the manager makes way.
                    if command.starts_with('!') {
                        self.dialog = None;
                    }
                    return self.submit(command);
                }
                KeyCode::Char('n') | KeyCode::Esc => set(self, sel, None),
                _ => {}
            }
            return vec![];
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => set(self, at(pos.saturating_sub(1)), None),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => set(self, at(pos + 1), None),
            KeyCode::Home => set(self, at(0), None),
            KeyCode::End => set(self, at(n.saturating_sub(1)), None),
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left => {
                self.dialog = None;
                self.dirty = true;
            }
            KeyCode::Char('s') => {
                if let Some(a) = here.filter(|a| a.state == AgentState::Running) {
                    set(self, sel, Some((format!("Stop \"{}\"?", a.description), format!("/tasks stop {}", a.id))));
                }
            }
            KeyCode::Char('m') => {
                if let Some(b) = here.as_ref().and_then(|a| a.branch.clone().filter(|_| a.kept)) {
                    set(
                        self,
                        sel,
                        Some((format!("Merge {b} into the current branch?"), format!("!git merge --no-edit {b}"))),
                    );
                }
            }
            KeyCode::Char('d') => {
                if let Some(b) = here.as_ref().and_then(|a| a.branch.clone().filter(|_| a.kept)) {
                    self.dialog = None;
                    return self.submit(format!("!git diff --stat HEAD...{b}"));
                }
            }
            KeyCode::Enter | KeyCode::Char('o') | KeyCode::Right => {
                if let Some(a) = here.filter(|a| !a.report.trim().is_empty()) {
                    self.open_screen(action_panel(&a.description, &a.report, a.state == AgentState::Failed));
                    self.answer_panel = true;
                }
            }
            _ => {}
        }
        vec![]
    }
}

/// A TodoWrite call's list as (done, total); `None` for an empty or malformed one.
fn todo_counts(input: &Value) -> Option<(usize, usize)> {
    let list = input.get("todos")?.as_array()?;
    (!list.is_empty()).then(|| (list.iter().filter(|t| t["status"] == "completed").count(), list.len()))
}

/// The longest answer shown as a toast; a longer one opens a panel.
pub const TOAST_MAX_CHARS: usize = 100;

/// `text` runs a built-in command that answers in the UI rather than in the conversation
/// (`/status`, `/plugin`, `/reload-plugins`). Commands that put another conversation on screen
/// (`/clear`, `/resume`, `/rewind`) and `/exit` keep their own handling; custom commands,
/// skills and MCP prompts are prompts and always stay in the conversation.
pub fn is_action_candidate(text: &str) -> bool {
    use kodact_core::commands::Builtin;
    match kodact_core::commands::builtin_of(text) {
        Some(Builtin::Clear | Builtin::Resume | Builtin::Rewind | Builtin::Exit) | None => false,
        Some(_) => true,
    }
}

/// A panel for an action command's answer: its lines, titled with the command, each
/// wrapped at words to the panel's width (a screen cuts rows to fit, and a sentence cut
/// off mid-word is lost).
fn action_panel(title: &str, text: &str, is_error: bool) -> Screen {
    use kodact_core::commands::screens::{Row, Tone};
    // Rows as written: the viewer wraps them at the width it draws them (a width guessed
    // here from the terminal's was wider than the box, and the wrapped rows were cut).
    let rows = text
        .lines()
        .map(|l| {
            let tone = if is_error || l.starts_with("FAIL") {
                Tone::Removed
            } else if l.starts_with("ok ") {
                Tone::Added
            } else {
                Tone::Plain
            };
            Row::text(l, tone)
        })
        .collect();
    Screen { title: if title.is_empty() { "KodAct".into() } else { title.to_string() }, rows }
}

/// `line` broken at spaces into lines at most `width` columns wide; a word wider than that
/// gets a line of its own. A wrapped line keeps the original's indent.
pub(super) fn wrap_words(line: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthStr;
    if line.width() <= width {
        return vec![line.to_string()];
    }
    let indent: String = line.chars().take_while(|c| *c == ' ').collect();
    let mut out = vec![];
    let mut cur = String::new();
    for word in line.split(' ').filter(|w| !w.is_empty()) {
        let lead = if cur.is_empty() { indent.as_str() } else { " " };
        if !cur.is_empty() && cur.width() + lead.width() + word.width() > width {
            out.push(std::mem::take(&mut cur));
            cur.push_str(&indent);
        } else {
            cur.push_str(lead);
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests;

/// The image file a paste names, when the paste is exactly one path to an existing image: as
/// terminals paste a dropped file, quoted (`'/a/Screen Shot.png'`), with escaped spaces
/// (`/a/Screen\ Shot.png`), as a `file://` URL, or under `~`.
fn dropped_image_path(text: &str) -> Option<std::path::PathBuf> {
    let t = text.trim();
    if t.is_empty() || t.contains('\n') {
        return None;
    }
    let unquoted = match (t.chars().next(), t.chars().last()) {
        (Some(q @ ('\'' | '"')), Some(e)) if q == e && t.len() > 1 => t[1..t.len() - 1].to_string(),
        _ => {
            let mut out = String::new();
            let mut it = t.chars();
            while let Some(c) = it.next() {
                match c {
                    '\\' => out.extend(it.next()),
                    c if c.is_whitespace() => return None,
                    c => out.push(c),
                }
            }
            out
        }
    };
    let raw = unquoted.strip_prefix("file://").unwrap_or(&unquoted);
    let path = match raw.strip_prefix("~/") {
        Some(rest) => std::path::PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => std::path::PathBuf::from(raw),
    };
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    (matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") && path.is_file()).then_some(path)
}
