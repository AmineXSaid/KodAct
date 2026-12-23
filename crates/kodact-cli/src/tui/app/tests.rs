#[test]
fn panel_lines_wrap_at_words_and_keep_their_indent() {
    let lines = super::wrap_words("  Set model to quick-thinking. KodAct doesn't know it", 20);
    assert_eq!(lines, ["  Set model to", "  quick-thinking.", "  KodAct doesn't", "  know it"]);
    assert_eq!(super::wrap_words("short", 20), ["short"]);
}

use super::*;
use crate::tui::text::plain;
use kodact_types::{MessageContent, StopReason, Usage};

fn app() -> App {
    let mut a = App::new(Theme { color: false, light: false, accent: None, depth: Default::default() }, vec![]);
    a.commands = vec![
        CommandInfo { name: "clear".into(), args: "[name]".into(), description: "Start a new conversation".into() },
        CommandInfo { name: "compact".into(), args: "[instructions]".into(), description: "Summarize".into() },
        CommandInfo { name: "model".into(), args: "[model]".into(), description: "Switch models".into() },
        CommandInfo { name: "status".into(), args: String::new(), description: "Show status".into() },
    ];
    a
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn typed(a: &mut App, s: &str) {
    for c in s.chars() {
        a.on_key(key(KeyCode::Char(c)));
    }
}

fn texts(lines: &[Line]) -> Vec<String> {
    lines.iter().map(plain).collect()
}

#[test]
fn a_replaced_conversation_starts_the_screen_over() {
    use kodact_types::Message;
    let mut a = app();
    a.submit("old question".into());
    a.on_event(UiEvent::Engine(EngineEvent::Notice { level: NoticeLevel::Info, text: "old notice".into() }));
    assert!(!a.front && a.reset.is_none());

    // /clear: nothing of the old conversation is left to write, and the front page is back.
    let recent = vec![("old question".to_string(), "just now".to_string())];
    a.on_event(UiEvent::Reset { replay: vec![], recent: recent.clone(), echo: Some("/clear".into()) });
    a.on_event(UiEvent::Reply { text: "Conversation cleared.".into(), is_error: false });
    assert_eq!(a.reset.take(), Some(recent), "the loop empties the screen and lists what can be resumed");
    assert!(a.front, "an empty conversation shows the front page");
    let lines = texts(&a.take_pending());
    assert!(!lines.iter().any(|l| l.contains("old")), "{lines:?}");
    let at = |want: &str| lines.iter().position(|l| l.contains(want)).unwrap_or_else(|| panic!("{want}: {lines:?}"));
    assert!(at("/clear") < at("Conversation cleared."), "the command, then its answer");

    // /resume: the conversation it moved to is written out, a tool call with its result.
    let call = ContentBlock::ToolUse {
        id: "t".into(),
        name: "Read".into(),
        input: json!({"file_path": "src/cart.rs"}),
        cache_control: None,
        provider: None,
    };
    let replay = vec![
        Message::user_text("why is the total off?"),
        Message { role: Role::Assistant, content: vec![ContentBlock::text("Looking at the cart."), call] },
        Message::user(vec![ContentBlock::tool_result("t".to_string(), "fn total() {}", false)]),
        Message { role: Role::Assistant, content: vec![ContentBlock::text("It rounds **each line**.")] },
    ];
    a.on_event(UiEvent::Reset { replay, recent: vec![], echo: Some("/resume 1".into()) });
    assert!(!a.front && a.reset.is_some());
    assert!(a.running.is_empty(), "nothing is left running");
    let lines = texts(&a.take_pending());
    let at = |want: &str| lines.iter().position(|l| l.contains(want)).unwrap_or_else(|| panic!("{want}: {lines:?}"));
    let order = [
        at("why is the total off?"),
        at("Looking at the cart."),
        at("src/cart.rs"),
        at("It rounds each line."),
        at("/resume 1"),
    ];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "in the conversation's order: {lines:?}");
    assert!(!lines.iter().any(|l| l.contains("Conversation cleared")), "{lines:?}");
}

fn delta(text: &str) -> UiEvent {
    UiEvent::Engine(EngineEvent::Stream {
        event: StreamEvent::ContentBlockDelta { index: 0, delta: Delta::TextDelta { text: text.into() } },
        parent_tool_use_id: None,
    })
}

#[test]
fn enter_sends_and_queues_while_busy() {
    let mut a = app();
    typed(&mut a, "hello");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("hello".into())]);
    assert!(a.busy);
    assert_eq!(texts(&a.take_pending()), ["", "❯ hello"]);
    typed(&mut a, "next");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "queued while a turn runs");
    assert_eq!(a.queued.len(), 1);
    assert_eq!(a.next_queued(), None, "still busy");
    a.on_event(UiEvent::Idle);
    assert_eq!(a.next_queued().as_deref(), Some("next"));
    // Queued messages can be taken back, newest first, and are then not sent.
    a.busy = true;
    for m in ["first queued", "second queued"] {
        typed(&mut a, m);
        a.on_key(key(KeyCode::Enter));
    }
    assert_eq!(a.queued.len(), 2);
    a.on_key(key(KeyCode::Up));
    assert_eq!((a.editor.text(), a.queued.len()), ("second queued".to_string(), 1), "Up takes the newest back");
    a.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    a.busy = false;
    assert_eq!(a.next_queued().as_deref(), Some("first queued"));
    a.busy = false;
    assert_eq!(a.next_queued(), None, "the withdrawn one is never sent");

    // Pressing Enter on an empty prompt with a queued message forces it by interrupting.
    a.busy = true;
    typed(&mut a, "urgent");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Interrupt]);
    assert!(a.forcing_queue);
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "idempotent while stopping");
    a.on_event(UiEvent::Idle);
    assert!(!a.forcing_queue);
    assert_eq!(a.next_queued().as_deref(), Some("urgent"));

    // Ctrl+Enter while busy with typed text queues it and immediately interrupts.
    typed(&mut a, "right now");
    assert_eq!(a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)), vec![Action::Interrupt]);
    assert!(a.forcing_queue);
    assert_eq!(a.queued.front().map(String::as_str), Some("right now"));
    a.queued.clear();
    a.forcing_queue = false;
    // A trailing backslash, Shift+Enter or Ctrl+J start a new line instead.
    a.on_event(UiEvent::Idle);
    typed(&mut a, "one\\");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty());
    typed(&mut a, "two");
    a.on_key(ctrl('j'));
    assert_eq!(a.editor.text(), "one\ntwo\n");
}

#[test]
fn a_failed_checklist_paints_only_its_failed_rows() {
    let mut a = App::new(Theme { color: true, light: false, accent: None, depth: Default::default() }, vec![]);
    a.on_event(UiEvent::Reply { text: "ok   git          found\nFAIL shell        none".into(), is_error: true });
    let lines = a.take_pending();
    let (ok, fail) = (&lines[1], &lines[2]);
    assert_eq!(ok.spans[1].style, a.theme.success());
    assert_ne!(ok.spans[2].style, a.theme.error(), "the ok row's detail is plain");
    assert_eq!(fail.spans[1].content, "FAIL");
    assert_eq!(fail.spans[1].style, a.theme.error());
    // Any other failed reply is an error throughout.
    a.on_event(UiEvent::Reply { text: "Unknown command: /x".into(), is_error: true });
    assert_eq!(a.take_pending().last().unwrap().spans[1].style, a.theme.error());
}

#[test]
fn notices_lead_with_a_mark_in_their_colour() {
    let mut a = App::new(Theme { color: true, light: false, accent: None, depth: Default::default() }, vec![]);
    a.on_event(UiEvent::Engine(EngineEvent::Notice { level: NoticeLevel::Warning, text: "careful:\nsecond".into() }));
    let lines = a.take_pending();
    assert_eq!(texts(&lines), ["", "▲ careful:", "  second"], "in the column of the other marks");
    assert_eq!(lines[1].spans[0].style, a.theme.warning());
    assert_eq!(lines[1].spans[1].style, Style::default(), "the words stay readable");
    a.on_event(UiEvent::Engine(EngineEvent::Notice { level: NoticeLevel::Error, text: "broke".into() }));
    assert_eq!(texts(&a.take_pending()), ["", "✗ broke"]);
}

#[test]
fn key_bindings_apply_and_show_in_the_key_table() {
    let mut a = app();
    let (k, w) = crate::tui::keys::Keymap::parse(r#"{"ctrl+s": "submit", "ctrl+r": "none"}"#);
    assert!(w.is_empty(), "{w:?}");
    a.keymap = k;
    let term = |a: &mut App, code, m| a.on_term_event(Event::Key(KeyEvent::new(code, m)));
    typed(&mut a, "hello");
    assert_eq!(term(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL), vec![Action::Send("hello".into())]);
    a.on_event(UiEvent::Idle);
    term(&mut a, KeyCode::Char('r'), KeyModifiers::CONTROL);
    assert!(a.search.is_none(), "Ctrl+R is unbound");
    let table = keys_text(&a.keymap);
    assert!(table.contains("enter, ctrl+s") && table.contains("Unbound: ctrl+r."), "{table}");
    assert!(keys_text(&Default::default()).starts_with("Enter "), "the defaults read as before");
    // A row that covers two actions lists each one's keys, the user's among them.
    let (k, w) = crate::tui::keys::Keymap::parse(r#"{"f9": "lineStart", "alt+w": "wordLeft", "f12": "killToEnd"}"#);
    assert!(w.is_empty(), "{w:?}");
    let table = keys_text(&k);
    let row =
        |what: &str| table.lines().find(|l| l.ends_with(what)).unwrap_or_else(|| panic!("{what}: {table}")).to_string();
    assert!(row("Start / end of line").starts_with("ctrl+a, home, f9 / ctrl+e, end"), "{table}");
    assert!(row("Word left / right").starts_with("alt+b, ctrl+left, alt+w / alt+f, ctrl+right"), "{table}");
    assert!(row("Delete to the start / end of the line").starts_with("ctrl+u / ctrl+k, f12"), "{table}");
    assert!(KEYS
        .iter()
        .flat_map(|(_, _, a)| a.iter())
        .all(|a| crate::tui::keys::ACTIONS.iter().any(|(n, _, _)| n == a)));
}

#[test]
fn color_and_focus_change_this_session_only() {
    let mut a = App::new(Theme { color: true, light: false, accent: None, depth: Default::default() }, vec![]);
    assert!(a.submit("/color green".into()).is_empty(), "answered by the UI");
    assert_eq!(a.theme.accent, Some(ratatui::style::Color::Green));
    assert_eq!(a.theme.accent().fg, Some(ratatui::style::Color::Green));
    a.on_event(UiEvent::Theme("light".into()));
    assert_eq!(a.theme.accent, Some(ratatui::style::Color::Green), "a theme change keeps it");
    a.take_pending();
    a.submit("/color mauve".into());
    assert!(a.take_pending().is_empty(), "an action leaves the conversation as it was");
    assert!(a.toast.as_ref().is_some_and(|(t, err, _)| *err && t.contains("Unknown colour \"mauve\"")));
    a.submit("/color default".into());
    assert_eq!(a.theme.accent, None);

    // Focus: tool calls and results stay out of the scrollback; text still shows.
    a.submit("/focus".into());
    assert!(a.focus);
    a.take_pending();
    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: ApiMessage {
            id: "m".into(),
            kind: "message".into(),
            role: Role::Assistant,
            model: "m".into(),
            content: vec![
                ContentBlock::text("Looking."),
                ContentBlock::ToolUse {
                    id: "t".into(),
                    name: "Bash".into(),
                    input: json!({"command": "ls"}),
                    cache_control: None,
                    provider: None,
                },
            ],
            stop_reason: Some(StopReason::ToolUse),
            stop_sequence: None,
            usage: Usage::default(),
        },
        uuid: "u".into(),
        parent_tool_use_id: None,
    }));
    a.on_event(UiEvent::Engine(EngineEvent::User {
        message: kodact_types::Message::user(vec![ContentBlock::tool_result("t".to_string(), "file.txt", false)]),
        uuid: "u2".into(),
        tool_use_result: None,
        is_meta: false,
        parent_tool_use_id: None,
    }));
    let lines = texts(&a.take_pending());
    assert!(lines.iter().any(|l| l.contains("Looking.")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("Bash") || l.contains("file.txt")), "{lines:?}");
    assert_eq!(a.activity, "Working");
    a.submit("/focus off".into());
    assert!(!a.focus);
}

#[test]
fn a_screen_arriving_during_a_question_waits_for_its_answer() {
    let mut a = app();
    let (tx, mut rx) = oneshot::channel();
    a.on_event(UiEvent::Ask {
        prompt: PermissionPrompt {
            tool_name: "Bash".into(),
            tool_use_id: "t".into(),
            input: json!({"command": "ls"}),
            reason: String::new(),
            suggestions: vec![],
            blocked_path: None,
        },
        reply: tx,
    });
    // /context typed mid-turn comes back as a screen while the question is open.
    let screen = kodact_core::commands::screens::Screen { title: "Context".into(), rows: vec![] };
    a.on_event(UiEvent::Screen(screen));
    assert_eq!(a.dialog_text().0, "Run this command?", "the question stays");
    assert!(rx.try_recv().is_err(), "and isn't answered");
    a.on_key(key(KeyCode::Char('1')));
    assert!(matches!(rx.try_recv(), Ok(PermissionAnswer::Allow { .. })));
    assert_eq!(a.viewer().map(|v| v.0.title.as_str()), Some("Context"), "then the screen shows");
}

/// Action commands answer in a toast or a panel and leave the conversation (and its title)
/// as it was; prompt commands are messages in it.
#[test]
fn action_commands_stay_out_of_the_conversation_and_prompt_commands_stay_in_it() {
    let mut a = app();
    a.take_pending();
    // /status: not echoed, not the title, and its answer is a panel titled with it.
    assert_eq!(a.submit("/status".into()), vec![Action::Send("/status".into())]);
    assert!(a.take_pending().is_empty() && a.title.is_empty());
    a.on_event(UiEvent::Action { text: "Version: 1\nModel: m".into(), is_error: false });
    a.on_event(UiEvent::Idle);
    assert!(a.take_pending().is_empty(), "nothing written into the conversation");
    let (screen, _, _) = a.viewer().expect("a panel");
    assert_eq!(screen.title, "/status");
    assert_eq!(screen.rows.len(), 2);
    a.on_key(key(KeyCode::Esc));
    assert!(a.viewer().is_none() && a.take_pending().is_empty(), "closing it leaves nothing behind");

    // /reload-plugins: a one-line answer is a toast; an error is a red one.
    a.submit("/reload-plugins".into());
    a.on_event(UiEvent::Action { text: "Reloaded plugins: 1 added.".into(), is_error: false });
    a.on_event(UiEvent::Idle);
    assert!(a.take_pending().is_empty() && a.viewer().is_none());
    assert!(a.toast.as_ref().is_some_and(|(t, err, _)| !err && t == "Reloaded plugins: 1 added."));
    a.submit("/plugins".into());
    a.on_event(UiEvent::Action { text: "No plugins loaded.".into(), is_error: true });
    assert!(a.toast.as_ref().is_some_and(|(_, err, _)| *err));
    a.on_event(UiEvent::Idle);

    // A built-in that turns into a prompt is written once its prompt is accepted.
    a.submit("/plan add a cache".into());
    assert!(a.take_pending().is_empty(), "not yet: it may answer locally");
    a.on_event(UiEvent::Engine(EngineEvent::PromptAccepted {
        message: kodact_types::Message::user_text("plan: add a cache"),
        uuid: "u".into(),
    }));
    assert!(texts(&a.take_pending()).iter().any(|l| l.contains("❯ /plan add a cache")));
    a.on_event(UiEvent::Idle);

    // A skill or custom command is a prompt: written at once, as any message.
    a.submit("/simplify the parser".into());
    assert!(texts(&a.take_pending()).iter().any(|l| l.contains("❯ /simplify the parser")));
}

/// A long one-line answer opens a panel wrapped to the width, never cut.
#[test]
fn a_long_action_answer_is_wrapped_in_its_panel() {
    let mut a = app();
    a.submit("/model x".into());
    let long = "Model: x · window unknown: set it in modelLimits. Your endpoint doesn't list x; if requests fail, /model shows the ones it does.";
    a.on_event(UiEvent::Action { text: long.into(), is_error: false });
    assert!(a.viewer().is_some(), "a panel");
    // Drawn in a narrow box: wrapped at the box's width, nothing cut, nothing lost.
    let lines = crate::tui::overlays::viewer(&a, 50, 30);
    let rows: Vec<String> = lines.iter().map(crate::tui::text::plain).collect();
    let body: Vec<String> = rows
        .iter()
        .filter(|r| r.starts_with("│ "))
        .skip(1) // the title
        .map(|r| r.trim_start_matches("│ ").trim_end_matches('│').trim().to_string())
        .filter(|r| !r.is_empty() && !r.contains("Esc back"))
        .collect();
    assert!(rows.iter().all(|r| !r.contains('…')), "{rows:?}");
    assert_eq!(body.join(" "), long, "nothing lost: {rows:?}");
}

/// An answer panel doesn't hold the keyboard: a typed character closes it and goes to the
/// input. A screen to act on (/manager) keeps its keys.
#[test]
fn typing_goes_past_an_answer_panel() {
    let mut a = app();
    a.submit("/subtask audit".into());
    let long = "Started subtask_1 in the background: audit. Its report comes back to this conversation when it's done; /tasks stop subtask_1 ends it.";
    a.on_event(UiEvent::Action { text: long.into(), is_error: false });
    assert!(a.viewer().is_some(), "a panel");
    typed(&mut a, "/man");
    assert!(a.viewer().is_none(), "closed by typing");
    assert_eq!(a.editor.text(), "/man", "and the keys went to the input");

    a.editor.clear();
    a.submit("/manager".into());
    typed(&mut a, "x");
    assert!(a.manager().is_some(), "the manager keeps its keys");
}

/// The manager as drawn, `w` columns wide, one string a row.
fn manager_rows(a: &App, w: usize) -> Vec<String> {
    let (sel, confirm) = a.manager().expect("the manager is open");
    super::super::manager::draw(a, sel, confirm, w, 40, Instant::now())
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
        .collect()
}

fn task_call(a: &mut App, id: &str, input: Value) {
    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: kodact_types::ApiMessage {
            id: format!("m-{id}"),
            kind: "message".into(),
            role: kodact_types::Role::Assistant,
            model: "deep-thinking".into(),
            content: vec![ContentBlock::ToolUse {
                id: id.into(),
                name: "Task".into(),
                input,
                cache_control: None,
                provider: None,
            }],
            stop_reason: None,
            stop_sequence: None,
            usage: Default::default(),
        },
        uuid: format!("u-{id}"),
        parent_tool_use_id: None,
    }));
}

fn task_done(a: &mut App, id: &str, text: &str, failed: bool, result: Value) {
    a.on_event(UiEvent::Engine(EngineEvent::User {
        message: kodact_types::Message::user(vec![ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content: kodact_types::ToolResultContent::Text(text.into()),
            is_error: Some(failed),
            cache_control: None,
        }]),
        uuid: format!("r-{id}"),
        tool_use_result: Some(result),
        is_meta: false,
        parent_tool_use_id: None,
    }));
}

/// The session's name reaches the terminal title once, when it is set or changes.
#[test]
fn a_session_name_is_queued_for_the_terminal_title() {
    let mut a = app();
    assert_eq!(a.pending_title, None);
    a.on_event(UiEvent::Title("parser work".into()));
    assert_eq!(a.pending_title.take().as_deref(), Some("parser work"));
}

/// The task tools change the plan one task at a time: the sidebar takes the whole list from
/// each TaskCreate or TaskUpdate result.
#[test]
fn the_task_tools_results_fill_the_sidebar_plan() {
    let mut a = app();
    let call = |a: &mut App, id: &str, name: &str, input: Value| {
        a.on_event(UiEvent::Engine(EngineEvent::Assistant {
            message: kodact_types::ApiMessage {
                id: format!("m-{id}"),
                kind: "message".into(),
                role: kodact_types::Role::Assistant,
                model: "m".into(),
                content: vec![ContentBlock::ToolUse {
                    id: id.into(),
                    name: name.into(),
                    input,
                    cache_control: None,
                    provider: None,
                }],
                stop_reason: None,
                stop_sequence: None,
                usage: Default::default(),
            },
            uuid: format!("u-{id}"),
            parent_tool_use_id: None,
        }));
    };
    let task = |id: &str, content: &str, status: &str| json!({"id": id, "content": content, "status": status, "activeForm": format!("Doing {content}")});
    call(&mut a, "c1", "TaskCreate", json!({"subject": "Parse", "description": "d"}));
    task_done(&mut a, "c1", "Task #1 created", false, json!({"todos": [task("1", "Parse", "pending")]}));
    call(&mut a, "c2", "TaskUpdate", json!({"taskId": "1", "status": "in_progress"}));
    let list = json!({"todos": [task("1", "Parse", "in_progress"), task("2", "Test", "pending")]});
    task_done(&mut a, "c2", "Updated task #1 status", false, list);
    assert_eq!(a.todos, vec![("in_progress".into(), "Parse".into()), ("pending".into(), "Test".into())]);
    assert_eq!(a.todo_active.as_deref(), Some("Doing Parse"));
    call(&mut a, "c3", "TaskUpdate", json!({"taskId": "9"}));
    task_done(&mut a, "c3", "No task #9", true, json!({}));
    assert_eq!(a.todos.len(), 2, "a failed call leaves the plan as it was");
}

/// The sidebar's agents come as lanes, one a kind, each kind in its own colour for the whole
/// session; the pane's edge is dashed while any works and solid once they end, how they ended
/// stays until the next turn, and the next turn starts with none.
#[test]
fn the_sidebar_shows_agents_as_lanes_by_kind() {
    let side = |a: &App| -> Vec<String> {
        super::super::sidebar::sidebar(a, 40, 70, Instant::now())
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect()
    };
    let mut a = app();
    a.front = false;
    a.submit("split the work".into());
    for id in ["e1", "e2", "e3"] {
        task_call(&mut a, id, json!({"subagent_type": "explore", "description": format!("look {id}"), "prompt": "p"}));
    }
    task_call(&mut a, "f1", json!({"subagent_type": "fixer", "description": "patch it", "prompt": "p"}));
    task_done(&mut a, "e1", "found", false, json!({"status": "completed"}));
    task_done(&mut a, "e2", "found", false, json!({"status": "completed"}));
    let rows = side(&a);
    let all = rows.join("\n");
    let at =
        |rows: &[String], want: &str| rows.iter().position(|r| r.contains(want)).unwrap_or_else(|| panic!("{want}"));
    // One lane a kind, in the order they first ran, each with a cell an agent.
    assert!(at(&rows, "◆ explore") < at(&rows, "◆ fixer"), "{all}");
    let cells = &rows[at(&rows, "◆ explore")];
    assert!(cells.contains("✓ ✓ ") && cells.contains("2/3"), "{cells}\n{all}");
    assert!(rows[at(&rows, "◆ fixer")].contains("0/1"), "{all}");
    // Only the agents at work are listed by name, with their steps.
    assert!(all.contains("look e3") && !all.contains("look e1"), "{all}");
    assert!(rows[at(&rows, "Agents")].contains("2 running"), "{all}");
    // At work: the Agents pane's edge is dashed.
    let top = &rows[at(&rows, "Agents")];
    assert!(top.contains('╌') && rows[at(&rows, "◆ explore")].starts_with('┆'), "{top}");
    // Each kind keeps its colour, and the kinds differ.
    let (explore, fixer) = (a.agent_hue("explore"), a.agent_hue("fixer"));
    assert_ne!(explore, fixer);
    let colour = a.theme.role(explore).fg;
    let lane = &super::super::sidebar::sidebar(&a, 40, 70, Instant::now())[at(&rows, "◆ explore")];
    assert!(lane.spans.iter().any(|s| s.content.as_ref() == "explore" && s.style.fg == colour));

    // They end, one failed: the lanes stay with how they ended, the edge solid.
    task_done(&mut a, "e3", "found", false, json!({"status": "completed"}));
    task_done(&mut a, "f1", "FAILED: no file", true, json!({"status": "failed"}));
    a.on_event(UiEvent::Idle);
    let rows = side(&a);
    let all = rows.join("\n");
    assert!(rows[at(&rows, "Agents")].contains("1 failed"), "{all}");
    assert!(rows[at(&rows, "◆ fixer")].contains("✗") && all.contains("✗ patch it"), "{all}");
    assert!(rows[at(&rows, "◆ explore")].contains("3/3"), "{all}");
    assert!(!rows[at(&rows, "Agents")].contains('╌'), "the edge is solid once they end\n{all}");

    // The next turn starts with none; a kind keeps its colour when it runs again.
    a.submit("and now the docs".into());
    assert!(!side(&a).join("\n").contains("Agents"));
    task_call(&mut a, "f2", json!({"subagent_type": "fixer", "description": "patch docs", "prompt": "p"}));
    assert_eq!(a.agent_hue("fixer"), fixer);
    assert!(side(&a).join("\n").contains("◆ fixer"));
}

/// `/manager` heads its list with the session's agents as lanes, one a kind, every agent of
/// the session (not only the latest turn's); short of room the lanes go and the list stays.
#[test]
fn the_manager_shows_lanes_by_kind() {
    let mut a = app();
    a.status.model = "deep-thinking".into();
    a.submit("first".into());
    task_call(&mut a, "e1", json!({"subagent_type": "explore", "description": "map it", "prompt": "p"}));
    task_done(&mut a, "e1", "found it", false, json!({"status": "completed"}));
    a.on_event(UiEvent::Idle);
    a.submit("second".into());
    task_call(&mut a, "f1", json!({"subagent_type": "fixer", "description": "patch it", "prompt": "p"}));
    task_call(&mut a, "f2", json!({"subagent_type": "fixer", "description": "test it", "prompt": "p"}));
    a.take_pending();
    a.submit("/manager".into());
    let rows = manager_rows(&a, 130);
    let all = rows.join("\n");
    let lane =
        |k: &str| rows.iter().position(|r| r.contains(&format!("│ {k} "))).unwrap_or_else(|| panic!("{k}\n{all}"));
    // Both kinds, the earlier turn's too, before the list.
    assert!(lane("explore") < lane("fixer"), "{all}");
    assert!(rows[lane("explore") + 1].contains("✓ 1 done"), "{all}");
    assert!(rows[lane("fixer") + 1].contains("0/2 agents"), "{all}");
    let list = rows.iter().position(|r| r.contains("patch it")).unwrap();
    assert!(list > lane("fixer"), "{all}");
    for r in &rows {
        assert_eq!(super::super::text::width(r), 130, "{r:?}\n{all}");
    }
    // Short of room: no lanes, the list and the details as before.
    let (sel, confirm) = a.manager().unwrap();
    let short: Vec<String> = super::super::manager::draw(&a, sel, confirm, 130, 16, Instant::now())
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
        .collect();
    let short = short.join("\n");
    assert!(!short.contains("0/2 agents") && short.contains("patch it"), "{short}");
}

/// `/manager` shows every agent, running first, the highlighted one's details beside the
/// list; its keys stop a running agent and merge a kept branch after a yes, show a branch's
/// changes, and read a whole report. It writes nothing into the conversation.
#[test]
fn the_manager_shows_the_agents_and_acts_on_them() {
    let mut a = app();
    a.status.model = "deep-thinking".into();
    a.submit("/manager".into());
    assert!(manager_rows(&a, 120).iter().any(|r| r.contains("No agents in this session yet.")));
    a.on_key(key(KeyCode::Esc));
    a.submit("split the work".into());
    task_call(
        &mut a,
        "t1",
        json!({"description": "Refactor the parser", "prompt": "p", "model": "kgpt-reasoning-text"}),
    );
    task_call(&mut a, "t2", json!({"description": "Write the tests", "prompt": "p"}));
    task_call(&mut a, "t3", json!({"description": "Check the docs", "prompt": "p"}));
    task_done(
        &mut a,
        "t1",
        "Parser split in two.\nAll 42 tests pass.",
        false,
        json!({"status": "completed", "model": "kgpt-reasoning-text", "endpoint": "kpit", "totalDurationMs": 42000, "totalToolUseCount": 9,
                   "worktree": {"path": "/p/.kodact/worktrees/agent-1", "branch": "kodact/agent-1", "kept": true}}),
    );
    task_done(
        &mut a,
        "t3",
        "FAILED: the docs folder is missing",
        true,
        json!({"status": "failed", "model": "deep-thinking"}),
    );
    a.take_pending();
    assert!(a.submit("/manager".into()).is_empty());
    assert!(a.take_pending().is_empty(), "nothing in the conversation");

    let rows = manager_rows(&a, 130);
    let text = rows.join("\n");
    assert!(
        rows[0].contains("◆ Agents")
            && rows[0].contains("1 running")
            && rows[0].contains("1 done")
            && rows[0].contains("1 failed"),
        "{text}"
    );
    // Running first, then newest first; the details are the running one's.
    let at = |t: &str| text.find(t).unwrap_or_else(|| panic!("{t} in\n{text}"));
    assert!(at("Write the tests") < at("Check the docs") && at("Check the docs") < at("Refactor the parser"), "{text}");
    assert!(text.contains("RUNNING") && text.contains(" s  stop"), "{text}");

    // s asks, y stops it through /tasks stop.
    a.on_key(key(KeyCode::Char('s')));
    assert!(manager_rows(&a, 130)
        .last()
        .map(|_| manager_rows(&a, 130).join("\n"))
        .unwrap()
        .contains("Stop \"Write the tests\"?"));
    assert_eq!(a.on_key(key(KeyCode::Char('y'))), vec![Action::Send("/tasks stop t2".into())]);
    assert!(a.manager().is_some(), "still open");

    // Down to the done one: its model and endpoint, report, branch; m asks, y merges.
    a.on_key(key(KeyCode::Down));
    a.on_key(key(KeyCode::Down));
    let text = manager_rows(&a, 130).join("\n");
    assert!(
        text.contains("◆ kgpt-reasoning-text")
            && text.contains("· kpit")
            && text.contains("All 42 tests pass.")
            && text.contains("kodact/agent-1"),
        "{text}"
    );
    assert!(text.contains(" d  diff") && text.contains(" m  merge") && !text.contains(" s  stop"), "{text}");
    a.on_key(key(KeyCode::Char('m')));
    a.on_event(UiEvent::Idle);
    let sent = a.on_key(key(KeyCode::Char('y')));
    assert_eq!(sent, vec![Action::Send("!git merge --no-edit kodact/agent-1".into())]);
    assert!(a.manager().is_none(), "the merge's output goes in the conversation");

    // d shows the changes; Enter reads the whole report.
    a.on_event(UiEvent::Idle);
    a.submit("/manager".into());
    a.on_key(key(KeyCode::End));
    assert_eq!(a.on_key(key(KeyCode::Char('d'))), vec![Action::Send("!git diff --stat HEAD...kodact/agent-1".into())]);
    a.on_event(UiEvent::Idle);
    a.submit("/manager".into());
    a.on_key(key(KeyCode::End));
    a.on_key(key(KeyCode::Enter));
    let (screen, _, _) = a.viewer().expect("the report");
    assert_eq!(screen.title, "Refactor the parser");

    // Narrow: still every agent and the details, one under the other.
    a.on_key(key(KeyCode::Esc));
    a.submit("/manager".into());
    let narrow = manager_rows(&a, 80).join("\n");
    // (The turns ended above: the running agent was stopped with them.)
    assert!(
        narrow.contains("Write the tests") && narrow.contains("Check the docs") && narrow.contains("FAILED"),
        "{narrow}"
    );
}

/// Background agents (`/subtask`) are in the manager, their steps and task list live, as
/// they come: the view is drawn from them each frame.
#[test]
fn the_manager_shows_background_agents_live() {
    let mut a = app();
    let sys = |a: &mut App, subtype: &str, data: Value| {
        a.on_event(UiEvent::Engine(EngineEvent::System { subtype: subtype.into(), data }))
    };
    sys(&mut a, "subtask", json!({"id": "sub-1", "status": "started", "task": "Audit the dependencies\nin detail"}));
    a.submit("/manager".into());
    let text = manager_rows(&a, 130).join("\n");
    assert!(text.contains("bg Audit the dependencies") && text.contains("background subtask sub-1"), "{text}");
    assert!(a.manager_live(), "running: the UI ticks");
    sys(&mut a, "subtask_step", json!({"id": "sub-1", "tool": "Read", "arg": "Cargo.toml"}));
    sys(&mut a, "subtask_step", json!({"id": "sub-1", "tool": "TodoWrite", "arg": "", "todos": [1, 4]}));
    let text = manager_rows(&a, 130).join("\n");
    assert!(text.contains("Read Cargo.toml") && text.contains("1/4"), "{text}");
    sys(
        &mut a,
        "subtask",
        json!({"id": "sub-1", "status": "completed", "task": "Audit", "result": "2 crates are outdated.",
            "num_tool_calls": 5, "duration_ms": 31000}),
    );
    let text = manager_rows(&a, 130).join("\n");
    assert!(
        text.contains("1 done")
            && text.contains("2 crates are outdated.")
            && text.contains("31s")
            && text.contains("4/4"),
        "{text}"
    );
    assert!(!a.manager_live());
}

/// The bars: measured from a task list (a sub-agent's TodoWrite), a sweep that moves while
/// one without a list runs, full when done, as far as it got when it failed.
#[test]
fn the_manager_bars_measure_what_they_can() {
    use super::super::manager::bar;
    let mono = Theme { color: false, light: false, accent: None, depth: Default::default() };
    let mut a = app();
    task_call(&mut a, "t1", json!({"description": "Port the API", "prompt": "p"}));
    let todos = json!({"todos": [
            {"content": "a", "status": "completed", "activeForm": "a"}, {"content": "b", "status": "completed", "activeForm": "b"},
            {"content": "c", "status": "pending", "activeForm": "c"}, {"content": "d", "status": "pending", "activeForm": "d"}]});
    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: kodact_types::ApiMessage {
            id: "m2".into(),
            kind: "message".into(),
            role: kodact_types::Role::Assistant,
            model: "m".into(),
            content: vec![ContentBlock::ToolUse {
                id: "c1".into(),
                name: "TodoWrite".into(),
                input: todos,
                cache_control: None,
                provider: None,
            }],
            stop_reason: None,
            stop_sequence: None,
            usage: Default::default(),
        },
        uuid: "u2".into(),
        parent_tool_use_id: Some("t1".into()),
    }));
    let rec = a.agent_log[0].clone();
    assert_eq!(rec.todos, Some((2, 4)));
    let txt =
        |r: &AgentRecord, now: Instant| bar(&mono, r, 8, now).iter().map(|s| s.content.to_string()).collect::<String>();
    let now = Instant::now();
    // A heavy line for what is done on a light one for what isn't: the weights tell them apart
    // without colour.
    assert_eq!(txt(&rec, now), "━━━━────");
    let mut sweep = rec.clone();
    sweep.todos = None;
    assert_ne!(txt(&sweep, now), txt(&sweep, now + std::time::Duration::from_millis(300)), "it moves");
    let mut done = sweep.clone();
    done.state = AgentState::Done;
    assert_eq!(txt(&done, now), "━━━━━━━━");
    let mut failed = rec.clone();
    failed.state = AgentState::Failed;
    assert_eq!(txt(&failed, now), "━━━━────", "as far as it got");
    failed.todos = None;
    assert_eq!(txt(&failed, now), "────────", "nothing measured: the track alone, no block of colour");
}

/// The highlight stays on its agent when the list reorders: one that finishes moves below the
/// running ones, and the highlight, kept as a place in the list, landed on another agent.
#[test]
fn the_manager_highlight_follows_its_agent() {
    let mut a = app();
    a.submit("split the work".into());
    task_call(&mut a, "t1", json!({"description": "First", "prompt": "p"}));
    task_call(&mut a, "t2", json!({"description": "Second", "prompt": "p"}));
    a.submit("/manager".into());
    let highlighted = |a: &App| {
        let (sel, _) = a.manager().expect("open");
        super::super::manager::ordered(a)[sel].description.clone()
    };
    // Both running, oldest first: First, then Second, which is highlighted.
    a.on_key(key(KeyCode::Down));
    assert_eq!(highlighted(&a), "Second");
    // First finishes and moves below Second; the highlight is still on Second.
    task_done(&mut a, "t1", "Done.", false, json!({"status": "completed"}));
    assert_eq!(super::super::manager::ordered(&a)[0].description, "Second", "the order changed");
    assert_eq!(highlighted(&a), "Second");
    // The keys move from where it is now.
    a.on_key(key(KeyCode::Down));
    assert_eq!(highlighted(&a), "First");
    a.on_key(key(KeyCode::Home));
    assert_eq!(highlighted(&a), "Second");
}

#[test]
fn immediate_commands_are_sent_while_busy() {
    let mut a = app();
    typed(&mut a, "hello");
    a.on_key(key(KeyCode::Enter));
    a.take_pending();
    typed(&mut a, "/usage");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("/usage".into())], "sent, not queued");
    assert!(a.queued.is_empty() && a.busy, "the turn goes on");
    assert!(a.take_pending().is_empty(), "an action command isn't written into the conversation");
    typed(&mut a, "/compact");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "not immediate: queued");
    assert_eq!(a.queued.len(), 1);
}

#[test]
fn the_context_meter_follows_each_request() {
    let mut a = app();
    a.status.window = 1000;
    let ev = |event| UiEvent::Engine(EngineEvent::Stream { event, parent_tool_use_id: None });
    let start = ApiMessage {
        id: "m".into(),
        kind: "message".into(),
        role: Role::Assistant,
        model: "x".into(),
        content: vec![],
        stop_reason: None,
        stop_sequence: None,
        usage: Usage { input_tokens: 100, ..Default::default() },
    };
    a.on_event(ev(StreamEvent::MessageStart { message: start }));
    assert_eq!(a.status.context_pct, Some(10));
    let body: kodact_types::MessageDeltaBody = serde_json::from_str("{}").unwrap();
    a.on_event(ev(StreamEvent::MessageDelta { delta: body, usage: Usage { output_tokens: 50, ..Default::default() } }));
    assert_eq!(a.status.context_pct, Some(15), "output counts too");
    // An endpoint that reports usage only at the end (OpenAI-compatible).
    let mut b = app();
    b.status.window = 1000;
    let body: kodact_types::MessageDeltaBody = serde_json::from_str("{}").unwrap();
    b.on_event(ev(StreamEvent::MessageDelta {
        delta: body,
        usage: Usage { input_tokens: 300, output_tokens: 20, ..Default::default() },
    }));
    assert_eq!(b.status.context_pct, Some(32));
    // A reply that thought: its output is reasoning the next request won't carry.
    let mut c = app();
    c.status.window = 1000;
    c.on_event(ev(StreamEvent::MessageStart { message: ApiMessage { usage: Usage::default(), ..start_message() } }));
    c.on_event(ev(StreamEvent::ContentBlockDelta {
        index: 0,
        delta: Delta::ThinkingDelta { thinking: "let me think".into() },
    }));
    let body: kodact_types::MessageDeltaBody = serde_json::from_str("{}").unwrap();
    c.on_event(ev(StreamEvent::MessageDelta {
        delta: body,
        usage: Usage { input_tokens: 300, output_tokens: 400, ..Default::default() },
    }));
    assert_eq!(c.status.context_pct, Some(30), "the thinking isn't counted: 30%, not 70%");
}

fn start_message() -> ApiMessage {
    ApiMessage {
        id: "m".into(),
        kind: "message".into(),
        role: Role::Assistant,
        model: "x".into(),
        content: vec![],
        stop_reason: None,
        stop_sequence: None,
        usage: Usage::default(),
    }
}

#[test]
fn a_streaming_answer_is_set_apart_from_the_prompt_at_once() {
    let mut a = app();
    a.echo_prompt("hi");
    a.take_pending();
    a.on_event(UiEvent::Engine(EngineEvent::Stream {
        event: StreamEvent::ContentBlockStart { index: 0, content_block: ContentBlock::text("") },
        parent_tool_use_id: None,
    }));
    a.on_event(delta("I will walk"));
    assert_eq!(texts(&a.take_pending()), [""], "the blank line goes out with the first words");
    a.on_event(delta(" through it.\n"));
    assert_eq!(texts(&a.take_pending()), ["• I will walk through it."], "and isn't added twice");
}

#[test]
fn api_errors_read_as_a_person_would_say_them() {
    let h = |t: &str| human_api_error(t, "quick-thinking", "gpt.example.net");
    // The texts KodAct's engine sends, from a real gateway run.
    let (head, next) = h(r#"API Error: HTTP 400 (error) from https://gpt.technica-engineering.net/api/v1/chat/completions: {"detail":"Model not found"}"#).unwrap();
    assert_eq!(head, "quick-thinking isn't available on gpt.technica-engineering.net");
    assert_eq!(next, "/model to choose another · HTTP 400: Model not found");
    let (head, _) = h("API Error: network error: could not connect to https://gw.example.com/v1/chat/completions: Host is unreachable (os error 113). Retrying in 6s (attempt 1).").unwrap();
    assert_eq!(head, "Can't reach gw.example.com · retrying in 6s (attempt 1)");
    let (head, next) =
        h(r#"API Error: HTTP 401 from https://u:p@gw.example.com/v1: {"error":{"message":"bad key"}}"#).unwrap();
    assert_eq!(head, "gw.example.com didn't accept the key", "no credentials from the URL");
    assert!(next.contains("HTTP 401: bad key"));
    assert!(h("API Error: HTTP 503 from https://gw.example.com/v1").unwrap().0.ends_with("had an error"));
    assert!(h("Something else entirely").is_none(), "other notices stay as they are");
    // On screen: the mark in the marks' column, the headline, then the next step.
    let mut a = app();
    a.status.model = "quick-thinking".into();
    a.on_event(UiEvent::Engine(EngineEvent::Notice {
            level: NoticeLevel::Error,
            text: r#"API Error: HTTP 400 (error) from https://gw.example.com/v1/chat/completions: {"detail":"Model not found"}"#.into(),
        }));
    assert_eq!(
        texts(&a.take_pending()),
        [
            "",
            "✗ quick-thinking isn't available on gw.example.com",
            "  /model to choose another · HTTP 400: Model not found"
        ]
    );
}

/// A 429 that ended the turn said "KodAct waits and retries" with nothing waiting, and
/// a 404 from a wrong base URL said the model wasn't available and pointed at /model.
#[test]
fn an_api_error_says_what_is_true_now() {
    let over =
        human_api_error("API Error: HTTP 429 from http://gw.example.com/v1/chat/completions", "m", "gw").unwrap();
    assert!(over.1.contains("still refused") && !over.1.contains("waits and retries"), "{over:?}");
    let waiting =
        human_api_error("API Error: HTTP 429 from http://gw.example.com/v1/x. Retrying in 6s (attempt 2).", "m", "gw")
            .unwrap();
    assert!(waiting.1.contains("waits and retries") && waiting.0.contains("retrying in 6s"), "{waiting:?}");
    let (head, next) = human_api_error(
            r#"API Error: HTTP 404 from http://gw.example.com/v1/nowhere/chat/completions: {"error": {"message": "no such path"}}"#,
            "m",
            "gw",
        )
        .unwrap();
    assert!(head.contains("nothing at that address") && next.contains("KODACT_OPENAI_BASE_URL"), "{head} / {next}");
    let (head, _) = human_api_error(
            r#"API Error: HTTP 404 from http://gw.example.com/v1/chat/completions: {"error": {"message": "The model `m` does not exist."}}"#,
            "m",
            "gw",
        )
        .unwrap();
    assert_eq!(head, "m isn't available on gw.example.com");
}

#[test]
fn the_persons_message_takes_the_input_mark_in_its_modes_colour() {
    let mut a = App::new(Theme { color: true, light: false, accent: None, depth: Default::default() }, vec![]);
    a.look = crate::tui::look::Look::Frame;
    a.echo_prompt("fix the cart\nand the tests");
    let lines = a.take_pending();
    assert_eq!(texts(&lines), ["", "❯ fix the cart", "  and the tests"], "later lines line up under the words");
    let default_mark = lines[1].spans[0].style.fg;
    assert_eq!(default_mark, a.theme.mode("default").fg);
    assert!(lines[1].spans[1].style.add_modifier.contains(ratatui::style::Modifier::BOLD));
    a.status.mode = "plan".into();
    a.echo_prompt("plan it");
    let lines = a.take_pending();
    let plan = lines.iter().find(|l| plain(l).contains("plan it")).unwrap();
    assert_eq!(plan.spans[0].style.fg, a.theme.mode("plan").fg);
    assert_ne!(plan.spans[0].style.fg, default_mark, "the mark shows the mode it was sent in");
}

#[test]
fn an_answer_that_opens_with_blank_lines_keeps_its_mark_on_the_words() {
    // Reasoning models behind OpenAI-compatible gateways often start the text with "\n\n".
    let mut a = app();
    a.echo_prompt("hi");
    a.take_pending();
    a.on_event(UiEvent::Engine(EngineEvent::Stream {
        event: StreamEvent::ContentBlockStart { index: 0, content_block: ContentBlock::text("") },
        parent_tool_use_id: None,
    }));
    a.on_event(delta("\n\n"));
    a.on_event(delta("Hi there.\nSecond line.\n"));
    assert_eq!(texts(&a.take_pending()), ["", "• Hi there.", "  Second line."]);
}

#[test]
fn streamed_text_moves_to_scrollback_line_by_line() {
    let mut a = app();
    a.on_event(UiEvent::Engine(EngineEvent::Stream {
        event: StreamEvent::ContentBlockStart { index: 0, content_block: ContentBlock::text("") },
        parent_tool_use_id: None,
    }));
    a.on_event(delta("Here is **the** plan:\n- step"));
    assert_eq!(texts(&a.pending), ["", "• Here is the plan:"]);
    assert_eq!(a.live, "- step");
    a.on_event(delta(" one\n```sh\nls\n"));
    a.on_event(UiEvent::Engine(EngineEvent::Stream {
        event: StreamEvent::ContentBlockStop { index: 0 },
        parent_tool_use_id: None,
    }));
    assert_eq!(
        texts(&a.take_pending())[2..],
        ["  • step one", "  ╭─ sh #1", "  │ ls"],
        "lists get bullets; code gets a gutter"
    );
    // The complete message adds its tool call, not its text again.
    let msg = ApiMessage {
        id: "m".into(),
        kind: "message".into(),
        role: Role::Assistant,
        model: "x".into(),
        content: vec![
            ContentBlock::text("Here is the plan"),
            ContentBlock::ToolUse {
                id: "t1".into(),
                name: "Bash".into(),
                input: json!({"command": "cargo test"}),
                cache_control: None,
                provider: None,
            },
        ],
        stop_reason: Some(StopReason::ToolUse),
        stop_sequence: None,
        usage: Usage::default(),
    };
    a.on_event(UiEvent::Engine(EngineEvent::Assistant { message: msg, uuid: "u".into(), parent_tool_use_id: None }));
    // The call waits in the live region with a turning dot until it answers.
    assert!(texts(&a.take_pending()).is_empty());
    assert_eq!(a.running.len(), 1);
    // The box under it shows the command; the header names the program.
    assert_eq!(texts(&[Line::from(a.running[0].header.clone())]), ["Running cargo"]);
    a.on_event(UiEvent::Engine(EngineEvent::User {
        message: kodact_types::Message::user(vec![ContentBlock::tool_result("t1", "ok\n2 passed", false)]),
        uuid: "u2".into(),
        tool_use_result: None,
        is_meta: false,
        parent_tool_use_id: None,
    }));
    // The header goes out with its result: the command and its output in a box.
    let out = texts(&lay_out(a.take_pending(), 40));
    assert!(out[1].starts_with("✓ Ran cargo  [ 0."), "{out:#?}");
    assert_eq!(
        out[2..].iter().map(|r| r.trim_end()).collect::<Vec<_>>(),
        [
            "  ╭────────────────────────────────────╮",
            "  │ $ cargo test                       │",
            "  ├────────────────────────────────────┤",
            "  │ ok                                 │",
            "  │ 2 passed                           │",
            "  ├────────────────────────────────────┤",
            "  │  exit 0   2 lines                  │",
            "  ╰────────────────────────────────────╯",
        ],
        "{out:#?}"
    );
    assert!(a.running.is_empty());
    let _ = MessageContent::Text(String::new());
}

#[test]
fn each_style_writes_the_conversation_its_own_way() {
    use crate::tui::look::Look;
    let prompt_for = |look: Look| {
        let mut a = app();
        a.look = look;
        a.echo_prompt("fix the cart");
        texts(&a.take_pending())
    };
    assert_eq!(prompt_for(Look::Frame).last().unwrap(), "❯ fix the cart", "the input's mark, then the words");
    assert_eq!(prompt_for(Look::Bare).last().unwrap(), "› fix the cart");
    let card = prompt_for(Look::Card);
    assert!(card[card.len() - 2].starts_with("  you · "), "{card:?}");
    let ledger = prompt_for(Look::Ledger);
    assert!(ledger.last().unwrap().ends_with("you    fix the cart"), "{ledger:?}");
    assert_eq!(prompt_for(Look::Glow).last().unwrap(), "  fix the cart  ");
    // Steps: plain quiet lines in Bare and Ledger, a ✓ in Glow, the dot elsewhere.
    let step_for = |look: Look| {
        let mut a = app();
        a.look = look;
        let r = Running {
            id: "t".into(),
            header: vec![],
            name: "Bash".into(),
            input: json!({"command": "cargo test"}),
            since: Instant::now(),
            step: None,
            steps: 0,
            trail: Vec::new(),
        };
        a.commit_tool(r, ToolEnd::Done);
        texts(&a.take_pending()).last().unwrap().clone()
    };
    assert_eq!(step_for(Look::Bare), "  ran cargo test");
    assert_eq!(step_for(Look::Ledger), "  ran cargo test");
    // Boxed styles: the program and how long it ran; the box holds the command.
    assert!(step_for(Look::Glow).starts_with("✓ Ran cargo  [ 0."), "{}", step_for(Look::Glow));
    assert!(step_for(Look::Frame).starts_with("✓ Ran cargo  [ 0."), "{}", step_for(Look::Frame));
    // A finished sub-agent keeps a short tree: its first step, how many more, its last two.
    let mut a = app();
    a.look = Look::Frame;
    let r = Running {
        id: "t".into(),
        header: vec![],
        name: "Task".into(),
        input: json!({"description": "find the parser"}),
        since: Instant::now(),
        step: None,
        steps: 6,
        trail: (1..=6).map(|i| format!("Read f{i}.rs")).collect(),
    };
    a.commit_tool(r, ToolEnd::Done);
    let rows = texts(&a.take_pending());
    assert_eq!(
        rows[rows.len() - 4..],
        ["  ├─ Read f1.rs", "  ├─ … 3 more", "  ├─ Read f5.rs", "  └─ Read f6.rs"],
        "{rows:?}"
    );
    assert_eq!(agent_tree(&a.theme, &["a".into(), "b".into()], true).len(), 2, "a short trail is shown whole");
    // A described command: its purpose and how long it ran; the box holds the command.
    let mut a = app();
    a.look = Look::Frame;
    let r = Running {
        id: "t".into(),
        header: vec![],
        name: "Bash".into(),
        input: json!({"command": "python3 -m pytest -q\necho done", "description": "Run the cart tests"}),
        since: Instant::now(),
        step: None,
        steps: 0,
        trail: Vec::new(),
    };
    a.commit_tool(r, ToolEnd::Failed);
    let rows = texts(&a.take_pending());
    let last = rows.last().unwrap();
    assert!(last.starts_with("✗ Run the cart tests  [ 0.") && last.ends_with("s ]  [ failed ]"), "{rows:?}");
    // The plain styles keep the command on its own line under the purpose.
    let mut a = app();
    a.look = Look::Bare;
    a.commit_tool(
        Running {
            id: "t".into(),
            header: vec![],
            name: "Bash".into(),
            input: json!({"command": "python3 -m pytest -q", "description": "Run the cart tests"}),
            since: Instant::now(),
            step: None,
            steps: 0,
            trail: Vec::new(),
        },
        ToolEnd::Done,
    );
    assert!(texts(&a.take_pending()).iter().all(|r| !r.contains('\u{e000}')));
    assert_eq!(
        texts(&[Line::from(tool_header(&a.theme, "Bash", &json!({"command": "ls", "description": " "}), true))]),
        ["Ran ls"]
    );
    // A style arrives from the session by name.
    let mut a = app();
    a.on_event(UiEvent::Look("ledger".into()));
    assert_eq!(a.look, Look::Ledger);
    a.on_event(UiEvent::Look("neon".into()));
    assert_eq!(a.look, Look::Frame, "an unknown name falls back to the first style");
}

/// A TodoWrite call shows the plan as a checklist, as the reference CLI does: done tasks with
/// a green check and their text struck through, the one in progress in rose and bold with
/// a still circle, the rest open; its header says how far the plan is.
#[test]
fn a_plan_update_shows_the_plan_as_a_checklist() {
    let t = Theme { color: true, light: false, accent: None, depth: Default::default() };
    let todos = json!([
        {"content": "Read the signup form", "status": "completed", "activeForm": "Reading the signup form"},
        {"content": "Add the age check", "status": "in_progress", "activeForm": "Adding the age check"},
        {"content": "Run the tests", "status": "pending", "activeForm": "Running the tests"},
    ]);
    let result = json!({"oldTodos": [], "newTodos": todos});
    let lines = result_lines(&t, "TodoWrite", "Todos have been modified successfully.", false, Some(&result));
    assert_eq!(
        texts(&lines),
        ["  └ ✓ Read the signup form", "    ◉ Add the age check", "    ○ Run the tests"],
        "the plan, not the tool's message"
    );
    let style = |row: usize, span: usize| lines[row].spans[span].style;
    assert_eq!(style(0, 1), t.success(), "a green check");
    assert!(style(0, 2).add_modifier.contains(Modifier::CROSSED_OUT), "done: struck through");
    assert_eq!(style(1, 1), t.accent(), "the task in progress in rose");
    assert!(style(1, 2).add_modifier.contains(Modifier::BOLD));
    assert_eq!(style(2, 1), t.subtle(), "open");
    let header: String =
        tool_header(&t, "TodoWrite", &json!({"todos": todos}), true).iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(header, "Updated the plan 1 of 3 done");
    // An emptied plan says so; a refused call still shows its error.
    let empty = json!({"oldTodos": todos, "newTodos": []});
    assert_eq!(texts(&result_lines(&t, "TodoWrite", "ok", false, Some(&empty))), ["  └ No tasks"]);
    let refused = result_lines(&t, "TodoWrite", "todos[0].content must not be empty", true, None);
    assert_eq!(texts(&refused), ["  └ todos[0].content must not be empty"]);
}

#[test]
fn results_say_what_happened() {
    let t = Theme { color: false, light: false, accent: None, depth: Default::default() };
    let read =
        json!({"type": "text", "file": {"filePath": "/p/a.rs", "numLines": 40, "startLine": 1, "totalLines": 120}});
    assert_eq!(texts(&result_lines(&t, "Read", "     1\tfn main", false, Some(&read))), ["  └ 40 of 120 lines"]);
    let edit = json!({"filePath": "/p/src/calc.py", "structuredPatch": [{
        "oldStart": 1, "oldLines": 3, "newStart": 1, "newLines": 3,
        "lines": [" def add(a, b):", "-    return a - b", "+    return a + b", ""]
    }]});
    // The changes are laid out at the width of the moment: one column when narrow, with the
    // unchanged line around the change for context and both line numbers on each row...
    let lines = result_lines(&t, "Edit", "The file was updated", false, Some(&edit));
    let narrow = texts(&lay_out(lines.clone(), 80));
    assert_eq!(narrow.len(), 4, "{narrow:?}");
    assert_eq!(narrow[0], "  └ 1 addition, 1 removal");
    assert!(narrow[1].contains(" 1  1   def add(a, b):"), "{narrow:?}");
    assert!(narrow[2].contains(" 2    -     return a - b"), "{narrow:?}");
    assert!(narrow[3].contains("    2 +     return a + b"), "{narrow:?}");
    // ...side by side when the diff has 86 columns: the old line on the left, the new on the
    // right, and (with no colour to paint the gutters) a rule between them.
    let wide = texts(&lay_out(lines, 160));
    assert_eq!(wide.len(), 3, "{wide:?}");
    let (old, new) = wide[2].split_once(" │ ").expect("two halves");
    assert_eq!(old.trim(), "2 -     return a - b");
    assert_eq!(new.trim(), "2 +     return a + b");
    assert!(crate::tui::text::width(&wide[2]) <= 160);
    // A long edit: at most DIFF_LINES rows, the rest counted.
    let many: Vec<Value> = (0..40).map(|i| json!(format!("+line {i}"))).collect();
    let big = json!({"structuredPatch": [{"oldStart": 1, "newStart": 1, "lines": many}]});
    let rows = texts(&lay_out(result_lines(&t, "Edit", "", false, Some(&big)), 100));
    assert_eq!(rows.last().unwrap(), &format!("    … {} more changed lines", 40 - DIFF_LINES));
    let write = json!({"type": "create", "filePath": "/p/new.txt", "content": "a\nb\n", "structuredPatch": []});
    assert_eq!(texts(&result_lines(&t, "Write", "x", false, Some(&write))), ["  └ 2 lines, a new file"]);
    let one_line = json!({"type": "create", "filePath": "/p/new.txt", "content": "a\n", "structuredPatch": []});
    assert_eq!(texts(&result_lines(&t, "Write", "x", false, Some(&one_line))), ["  └ 1 line, a new file"]);
    assert_eq!(texts(&result_lines(&t, "Bash", "", false, None)), ["  └ (no output)"]);
    let long = (1..=6).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    // A command that went well: its last lines, where the summary is.
    assert_eq!(
        texts(&result_lines(&t, "Bash", &long, false, None)),
        ["  └ … 3 earlier lines", "    line 4", "    line 5", "    line 6"]
    );
    assert_eq!(
        texts(&result_lines(&t, "Bash", ".\n1 passed in 0.03s", false, None)),
        ["  └ 1 passed in 0.03s"],
        "no progress dots"
    );
    // A failure shows the error, in red, with what led to it.
    let pytest =
        "Exit code 1\n....F\nFAILED tests/test_calc.py::test_div - ZeroDivisionError\n1 failed, 4 passed in 0.12s";
    let failed = result_lines(&t, "Bash", pytest, true, None);
    assert_eq!(
        texts(&failed),
        [
            "  └ Exit code 1",
            "    FAILED tests/test_calc.py::test_div - ZeroDivisionError",
            "    1 failed, 4 passed in 0.12s"
        ]
    );
    assert_eq!(failed[1].spans[1].style, t.error(), "the error line in red");
    let many = (1..=9).map(|i| format!("step {i}")).collect::<Vec<_>>().join("\n") + "\nerror: boom";
    let lines = texts(&result_lines(&t, "Bash", &many, true, None));
    assert_eq!(lines[0], "  └ … 5 earlier lines");
    assert_eq!(lines.last().unwrap(), "    error: boom");
}

#[test]
fn edit_permission_shows_the_change() {
    let mut a = app();
    let (tx, rx) = oneshot::channel();
    std::mem::forget(rx);
    a.on_event(UiEvent::Ask {
        prompt: PermissionPrompt {
            tool_name: "Edit".into(),
            tool_use_id: "t".into(),
            input: json!({"file_path": "src/calc.py", "old_string": "return a - b", "new_string": "return a + b"}),
            reason: "this tool requires permission".into(),
            suggestions: vec![],
            blocked_path: None,
        },
        reply: tx,
    });
    let (title, body) = a.dialog_text();
    assert_eq!(title, "Approve Edit?");
    assert_eq!(body, ["  src/calc.py", "  - return a - b", "  + return a + b"], "no generic reason line");
    assert!(a.waiting_for_answer());
}

#[test]
fn slash_menu_filters_completes_and_runs() {
    let mut a = app();
    typed(&mut a, "/c");
    let names: Vec<&str> = a.menu().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["clear", "compact"]);
    a.on_key(key(KeyCode::Down));
    a.on_key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "/compact ");
    assert!(a.menu().is_empty(), "the menu closes after the name");
    a.editor.clear();
    typed(&mut a, "/stat");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("/status".into())]);
    a.on_event(UiEvent::Idle);
    typed(&mut a, "/mo");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "a command with arguments waits for them");
    assert_eq!(a.editor.text(), "/model ");
    a.editor.clear();
    typed(&mut a, "/zz");
    assert!(a.menu().is_empty());
    typed(&mut a, "\u{8}");
    a.editor.clear();
    typed(&mut a, "/cl");
    a.on_key(key(KeyCode::Esc));
    assert!(a.menu().is_empty(), "Esc hides the menu");
}

/// The person's own skill comes before built-ins that share its first letters, so Enter runs
/// it; a built-in typed in full still comes first.
#[test]
fn slash_menu_puts_the_projects_own_skill_before_built_ins() {
    let mut a = app();
    let mut commands: Vec<CommandInfo> = ["release-notes", "reload-plugins", "reload-skills"]
        .iter()
        .map(|n| CommandInfo { name: (*n).into(), args: "".into(), description: "built-in".into() })
        .collect();
    commands
        .push(CommandInfo { name: "release".into(), args: "".into(), description: "skill · Cut a release".into() });
    a.on_event(UiEvent::Commands(commands));
    a.on_event(UiEvent::Skills(vec!["release".into()]));
    typed(&mut a, "/rel");
    let names: Vec<&str> = a.menu().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names.first(), Some(&"release"), "{names:?}");
    assert!(names.contains(&"release-notes"), "{names:?}");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("/release".into())]);
    a.on_event(UiEvent::Idle);
    typed(&mut a, "/release-notes");
    assert_eq!(a.menu().first().map(|c| c.name.as_str()), Some("release-notes"));
}

#[test]
fn slash_menu_works_mid_prompt_and_preserves_surrounding_text() {
    let mut a = app();
    a.commands.extend([
        CommandInfo { name: "simplify".into(), args: String::new(), description: "Simplify code".into() },
        CommandInfo { name: "ship".into(), args: String::new(), description: "Ship release".into() },
        CommandInfo { name: "review-pr".into(), args: "<n>".into(), description: "Review PR".into() },
        CommandInfo { name: "mcp__notes__daily".into(), args: String::new(), description: "MCP prompt".into() },
    ]);
    a.skills = vec!["simplify".into(), "ship".into()];

    // 1. Mid-prompt shows skills, custom commands, MCP prompts; omits built-ins.
    typed(&mut a, "check ");
    typed(&mut a, "/");
    let names: Vec<&str> = a.menu().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["simplify", "ship", "review-pr", "mcp__notes__daily"]);

    // 2. Typing a partial prefix and pressing Enter completes in-place instead of sending.
    typed(&mut a, "sim");
    assert_eq!(a.menu().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["simplify"]);
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "partial mid-prompt Enter completes");
    assert_eq!(a.editor.text(), "check /simplify ");
    assert!(a.menu().is_empty());

    // 3. Chaining another skill after text/skill works; Tab completes; exact Enter submits.
    typed(&mut a, "and /sh");
    assert_eq!(a.menu().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["ship"]);
    a.on_key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "check /simplify and /ship ");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("check /simplify and /ship ".into())]);
    assert_eq!(a.skills_used, [("ship".into(), 1), ("simplify".into(), 1)]);
    a.on_event(UiEvent::Idle);

    // 4. Exact match typed mid-prompt submits directly on Enter.
    typed(&mut a, "run /ship");
    assert_eq!(a.menu().len(), 1);
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("run /ship".into())]);
    a.on_event(UiEvent::Idle);

    // 5. Multiline after Shift+Enter opens the menu on line 2 and preserves line 1.
    typed(&mut a, "first line");
    a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    typed(&mut a, "/rev");
    assert_eq!(a.menu().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["review-pr"]);
    a.on_key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "first line\n/review-pr ");
    a.editor.clear();

    // 6. Paths like src/main.rs or /usr/bin do not open the menu.
    typed(&mut a, "open src/main.rs and /usr/bin");
    assert!(a.menu().is_empty());
    a.editor.clear();

    // 7. Completing in the middle of a sentence reuses existing space (no double space).
    a.editor.set("please /sim this file");
    for _ in 0.." this file".len() {
        a.on_key(key(KeyCode::Left));
    }
    assert_eq!(a.menu().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["simplify"]);
    a.on_key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "please /simplify this file");
}

#[test]
fn esc_ctrl_c_and_shift_tab() {
    let mut a = app();
    a.status.mode = "default".into();
    let stab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    // Manual, Auto, Plan: Accept edits is not in the cycle.
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Auto)]);
    assert_eq!(a.status.mode, "auto");
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Plan)]);
    assert_eq!(a.status.mode, "plan");
    // Reaching Dangerous for the first time arms the confirmation instead of switching.
    assert!(a.on_key(stab).is_empty() && a.danger_armed && a.status.mode == "plan");
    // Another Shift+Tab or any non-`y` key steps past it to Manual without typing into the input.
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Default)]);
    assert!(!a.danger_armed && !a.danger_confirmed && a.status.mode == "default");
    a.status.mode = "plan".into();
    assert!(a.on_key(stab).is_empty() && a.danger_armed);
    assert_eq!(a.on_key(key(KeyCode::Char('n'))), vec![Action::SetMode(PermissionMode::Default)]);
    assert!(!a.danger_armed && !a.danger_confirmed && a.status.mode == "default" && a.editor.is_empty());
    // One Shift+Tab too far, then the prompt: its first letter steps past Dangerous and is typed.
    a.status.mode = "plan".into();
    assert!(a.on_key(stab).is_empty() && a.danger_armed);
    assert_eq!(a.on_key(key(KeyCode::Char('a'))), vec![Action::SetMode(PermissionMode::Default)]);
    typed(&mut a, "dd caching");
    assert!(!a.danger_armed && a.status.mode == "default" && a.editor.text() == "add caching", "{}", a.editor.text());
    a.editor.clear();
    // Reach Plan again, arm Dangerous, confirm with `y`: now it's on and stays confirmed.
    a.status.mode = "plan".into();
    assert!(a.on_key(stab).is_empty() && a.danger_armed);
    assert_eq!(a.on_key(key(KeyCode::Char('y'))), vec![Action::SetMode(PermissionMode::BypassPermissions)]);
    assert!(a.danger_confirmed && !a.danger_armed && a.status.mode == "bypassPermissions");
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Default)]);
    a.status.mode = "plan".into();
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::BypassPermissions)]);
    // When managed settings disable it, Plan cycles straight back to Manual.
    a.danger_blocked = true;
    a.status.mode = "plan".into();
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Default)]);
    typed(&mut a, "x");
    a.on_key(ctrl('c'));
    assert!(a.editor.is_empty(), "Ctrl-C clears first");
    assert!(a.on_key(ctrl('c')).is_empty());
    assert_eq!(a.on_key(ctrl('c')), vec![Action::Exit], "twice exits");
    a.busy = true;
    assert_eq!(a.on_key(key(KeyCode::Esc)), vec![Action::Interrupt]);
    a.busy = false;
    a.on_key(key(KeyCode::Esc));
    assert_eq!(a.on_key(key(KeyCode::Esc)), vec![Action::Send("/rewind".into())]);
    // Ctrl-D during a turn stops it before leaving.
    assert_eq!(a.on_key(ctrl('d')), vec![Action::Interrupt, Action::Exit]);
}

#[test]
fn mode_switch_emits_chat_notification_with_definition_and_resolves_open_dialog() {
    let mut a = app();
    a.status.mode = "default".into();
    let stab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Auto)]);
    assert!(a.take_pending().is_empty(), "nothing is written while Shift+Tab may still cycle");
    assert!(a.hint.as_ref().is_some_and(|(h, _)| h.contains("Auto mode")));
    a.note_mode();
    let note: String = a.take_pending().iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    assert!(note.contains("── ◆ Auto mode"), "{note}");
    assert!(note.contains(PermissionMode::Auto.short_rule()), "{note}");
    assert!(note.contains(PermissionMode::Auto.definition()), "{note}");
    assert!(!note.contains("■ "), "must not collide with turn summary marker: {note}");

    // While the LLM is working and waiting on an Edit permission dialog, Shift+Tab switches
    // mode and notifies in chat with "(active immediately)". The dialog is not answered here:
    // the engine re-checks the call under the new mode and withdraws the question.
    a.status.mode = "default".into();
    a.busy = true;
    let (tx, mut rx) = oneshot::channel();
    a.on_event(UiEvent::Ask { prompt: prompt("Edit", json!({"file_path": "/etc/motd"})), reply: tx });
    assert!(a.dialog.is_some());
    assert_eq!(a.on_key(stab), vec![Action::SetMode(PermissionMode::Auto)]);
    assert!(a.dialog.is_some(), "an edit outside the project still waits: Auto asks for it");
    assert!(rx.try_recv().is_err());
    drop(rx);
    a.close_dialog_if_stale();
    assert!(a.dialog.is_none(), "closed once the engine withdraws it");
    a.note_mode();
    let live_note: String = a.take_pending().iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    assert!(live_note.contains("── ◆ Auto mode"), "{live_note}");
    assert!(live_note.contains("active immediately"), "{live_note}");
}

#[test]
fn the_welcome_cards_take_the_keyboard_from_an_empty_prompt() {
    let mut a = app();
    a.front = true;
    a.look = crate::tui::look::Look::Frame;
    a.cards_drawn.set(true);
    let k = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);
    // Tab from an empty prompt: the first card; arrows move along, wrapping.
    assert!(a.on_key(k(KeyCode::Tab)).is_empty());
    assert_eq!(a.card, Some(0));
    a.on_key(k(KeyCode::Right));
    assert_eq!(a.card, Some(1));
    a.on_key(k(KeyCode::Left));
    a.on_key(k(KeyCode::Left));
    assert_eq!(a.card, Some(2), "wraps to the last");
    // Esc gives the keyboard back; typing does too, and the key lands in the prompt.
    a.on_key(k(KeyCode::Esc));
    assert_eq!(a.card, None);
    a.on_key(k(KeyCode::Down));
    assert_eq!(a.card, Some(0), "↓ also enters the cards");
    a.on_key(k(KeyCode::Char('h')));
    assert_eq!(a.card, None);
    assert_eq!(a.editor.text(), "h");
    // With text in the prompt, Tab is not the cards'.
    a.on_key(k(KeyCode::Tab));
    assert_eq!(a.card, None);
    // Enter on a card sends its prompt; `/init` as a command.
    a.editor.clear();
    a.on_key(k(KeyCode::Tab));
    let sent = a.on_key(k(KeyCode::Enter));
    assert_eq!(sent, vec![Action::Send(crate::tui::front::CARDS[0].3.to_string())]);
    assert_eq!(a.card, None);
    let mut b = app();
    b.front = true;
    b.look = crate::tui::look::Look::Frame;
    b.cards_drawn.set(true);
    b.on_key(k(KeyCode::Tab));
    b.on_key(k(KeyCode::Right));
    b.on_key(k(KeyCode::Right));
    assert_eq!(b.on_key(k(KeyCode::Enter)), vec![Action::Send("/init".into())]);
    // Cards that are not on screen (a short window, the inline screen) don't take Tab, or
    // Enter would send a suggestion nobody saw.
    let mut hidden = app();
    hidden.front = true;
    hidden.look = crate::tui::look::Look::Frame;
    hidden.on_key(k(KeyCode::Tab));
    assert_eq!(hidden.card, None);
    a.card = Some(1);
    a.cards_drawn.set(false);
    a.on_key(k(KeyCode::Right));
    assert_eq!(a.card, None, "focus is dropped when the cards stop being drawn");
    // Other styles have no cards: Tab is left alone.
    let mut c = app();
    c.front = true;
    c.look = crate::tui::look::Look::Bare;
    c.on_key(k(KeyCode::Tab));
    assert_eq!(c.card, None);
}

#[test]
fn cycling_modes_writes_only_where_it_lands() {
    let mut a = app();
    a.status.mode = "default".into();
    let stab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    for _ in 0..3 {
        a.on_key(stab);
    }
    assert!(a.take_pending().is_empty(), "no banner per step of the cycle");
    let landed = PermissionMode::parse(&a.status.mode).unwrap();
    a.submit("hi".into());
    let text: String = a.take_pending().iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    assert_eq!(text.matches("── ◆").count(), 1, "{text}");
    assert!(text.contains(&format!("{} mode", landed.label())), "{text}");

    // Cycling all the way back to where it started writes nothing.
    let mut b = app();
    b.status.mode = "default".into();
    b.on_key(stab);
    b.set_mode(PermissionMode::Default);
    b.note_mode();
    assert!(b.take_pending().iter().all(|l| !l.to_string().contains("── ◆")));
}

#[test]
fn a_running_turn_notes_the_mode_once_cycling_rests() {
    let mut a = app();
    a.status.mode = "default".into();
    a.busy = true;
    a.set_mode(PermissionMode::AcceptEdits);
    a.on_event(UiEvent::Engine(EngineEvent::Notice { level: NoticeLevel::Info, text: "x".into() }));
    assert!(a.take_pending().iter().all(|l| !l.to_string().contains("── ◆")), "too soon: still cycling");
    a.set_mode(PermissionMode::Plan);
    a.mode_note.as_mut().unwrap().1 -= std::time::Duration::from_secs(3);
    a.busy = false; // the turn may end before the note is written; the tag still says it was live
    a.on_event(UiEvent::Engine(EngineEvent::Notice { level: NoticeLevel::Info, text: "y".into() }));
    let text: String = a.take_pending().iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    assert_eq!(text.matches("── ◆").count(), 1, "{text}");
    assert!(text.contains("Plan mode") && text.contains("active immediately"), "{text}");
    assert!(a.mode_note.is_none());
}

fn prompt(tool: &str, input: Value) -> PermissionPrompt {
    PermissionPrompt {
        tool_name: tool.into(),
        tool_use_id: "t".into(),
        input,
        reason: String::new(),
        suggestions: vec![],
        blocked_path: None,
    }
}

#[test]
fn dialogs_answer_permissions_questions_and_plans() {
    let mut a = app();
    let (tx, mut rx) = oneshot::channel();
    let mut p = prompt("Bash", json!({"command": "npm test"}));
    p.suggestions = vec![Suggestion::AddRules {
        rules: vec![serde_json::from_value(json!({"toolName": "Bash", "ruleContent": "npm test"})).unwrap()],
        behavior: kodact_permissions::Behavior::Allow,
        destination: "localSettings".into(),
    }];
    a.on_event(UiEvent::Ask { prompt: p, reply: tx });
    assert_eq!(a.dialog_text().0, "Run this command?");
    assert_eq!(a.dialog_options()[1].0, "Always allow Bash(npm test)");
    a.on_key(key(KeyCode::Char('2')));
    match rx.try_recv().unwrap() {
        PermissionAnswer::Allow { updated_permissions, .. } => assert_eq!(updated_permissions.len(), 1),
        other => panic!("{other:?}"),
    }
    assert!(a.dialog.is_none());

    let (tx, mut rx) = oneshot::channel();
    a.on_event(UiEvent::Ask { prompt: prompt("Write", json!({"file_path": "a.txt"})), reply: tx });
    a.on_key(key(KeyCode::Esc));
    assert!(matches!(rx.try_recv().unwrap(), PermissionAnswer::Deny { interrupt: true, .. }));

    // An outside tool shows everything it will be sent; y, a and n answer.
    let (tx, mut rx) = oneshot::channel();
    let input = json!({"issue": "ACME-103", "body": "Fixed.\nTests pass."});
    a.on_event(UiEvent::Ask { prompt: prompt("mcp__jira__add_comment", input.clone()), reply: tx });
    let (title, body) = a.dialog_text();
    assert_eq!(title, "Approve jira.add_comment?");
    assert!(body.iter().any(|l| l.trim_start().starts_with("issue") && l.ends_with("ACME-103")), "{body:?}");
    assert!(body.iter().any(|l| l.trim() == "Tests pass."), "every line of every argument: {body:?}");
    a.on_key(key(KeyCode::Char('n')));
    assert!(matches!(rx.try_recv().unwrap(), PermissionAnswer::Deny { .. }));
    let (tx, mut rx) = oneshot::channel();
    a.on_event(UiEvent::Ask { prompt: prompt("mcp__jira__add_comment", input.clone()), reply: tx });
    a.on_key(key(KeyCode::Char('y')));
    assert!(matches!(rx.try_recv().unwrap(), PermissionAnswer::Allow { .. }));
    let header = |done| texts(&[Line::from(tool_header(&a.theme, "mcp__jira__add_comment", &input, done))]);
    assert!(header(true)[0].starts_with("Called jira.add_comment "), "{:?}", header(true));
    assert!(header(false)[0].starts_with("Calling jira.add_comment "));

    // Two questions: a pick, then a typed answer.
    let (tx, mut rx) = oneshot::channel();
    let q = json!({"questions": [
        {"question": "Which db?", "options": [{"label": "sqlite"}, {"label": "postgres"}]},
        {"question": "Name?", "options": [{"label": "app"}]}
    ]});
    a.on_event(UiEvent::Ask { prompt: prompt("AskUserQuestion", q), reply: tx });
    a.on_key(key(KeyCode::Down));
    a.on_key(key(KeyCode::Enter));
    assert_eq!(a.dialog_text().0, "Name? (2/2)");
    a.on_key(key(KeyCode::Char('2')));
    typed(&mut a, "kodact");
    a.on_key(key(KeyCode::Enter));
    match rx.try_recv().unwrap() {
        PermissionAnswer::Allow { updated_input: Some(v), .. } => {
            assert_eq!(v["answers"], json!({"Which db?": "postgres", "Name?": "kodact"}))
        }
        other => panic!("{other:?}"),
    }

    // A plan: written to scrollback; "Yes, and switch to Auto" switches the mode.
    let (tx, mut rx) = oneshot::channel();
    a.take_pending();
    a.on_event(UiEvent::Ask { prompt: prompt("ExitPlanMode", json!({"plan": "1. Edit a\n2. Test"})), reply: tx });
    assert_eq!(texts(&a.take_pending())[1..], ["Here is the plan:", "  1. Edit a", "  2. Test"]);
    a.on_key(key(KeyCode::Enter));
    match rx.try_recv().unwrap() {
        PermissionAnswer::Allow { updated_permissions, .. } => {
            assert_eq!(updated_permissions[0]["mode"], "auto")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn ask_user_question_dialog_handles_esc_typing_multiselect_and_shapes() {
    let mut a = app();

    // Esc cancels from an option row and from "Type an answer" (instead of trapping or opening typing).
    for down in [false, true] {
        let (tx, mut rx) = oneshot::channel();
        let q = json!({"questions": [{"question": "Which db?", "options": ["sqlite", "postgres"]}]});
        a.on_event(UiEvent::Ask { prompt: prompt("AskUserQuestion", q), reply: tx });
        assert_eq!(
            a.dialog_options(),
            vec![
                ("sqlite".into(), String::new()),
                ("postgres".into(), String::new()),
                ("Type an answer".into(), String::new()),
            ]
        );
        if down {
            a.on_key(key(KeyCode::End));
        }
        a.on_key(key(KeyCode::Esc));
        assert!(matches!(rx.try_recv().unwrap(), PermissionAnswer::Deny { interrupt: true, .. }));
        assert!(a.dialog.is_none());
    }

    // Inside "Type an answer", Esc returns to options, cursor/word edits work, and Enter submits.
    let (tx, mut rx) = oneshot::channel();
    let q = json!({"question": "Which cache?", "options": ["redis", "memcached"]});
    a.on_event(UiEvent::Ask { prompt: prompt("AskUserQuestion", q.clone()), reply: tx });
    a.on_key(key(KeyCode::Char('3')));
    assert_eq!(a.dialog_text().1, ["❯ ▏"]);
    a.on_key(key(KeyCode::Esc));
    assert!(a.dialog_text().1.is_empty(), "Esc leaves typing back to options");
    a.on_key(key(KeyCode::Enter));
    typed(&mut a, "dragonfly old");
    a.on_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    a.on_key(key(KeyCode::Enter));
    match rx.try_recv().unwrap() {
        PermissionAnswer::Allow { updated_input: Some(v), .. } => {
            assert_eq!(v["answers"], json!({"Which cache?": "dragonfly"}));
        }
        other => panic!("{other:?}"),
    }

    // Multi-select: digit keys toggle options without premature submit; Enter confirms all picked.
    let (tx, mut rx) = oneshot::channel();
    let q6 = json!({"questions": [{
        "question": "Allow which?",
        "multiSelect": true,
        "options": ["one", "two", "three", "four", "five"]
    }]});
    a.on_event(UiEvent::Ask { prompt: prompt("AskUserQuestion", q6), reply: tx });
    a.on_key(key(KeyCode::Char('1')));
    a.on_key(key(KeyCode::Char('5')));
    assert!(rx.try_recv().is_err(), "multi-select digits toggle rather than submitting early");
    a.on_key(key(KeyCode::Enter));
    match rx.try_recv().unwrap() {
        PermissionAnswer::Allow { updated_input: Some(v), .. } => {
            assert_eq!(v["answers"], json!({"Allow which?": "one, five"}));
        }
        other => panic!("{other:?}"),
    }

    // Open-ended question (0 options): starts directly in typing mode; Esc cancels.
    let (tx, mut rx) = oneshot::channel();
    a.on_event(UiEvent::Ask {
        prompt: prompt("AskUserQuestion", json!({"questions": [{"question": "Service name?"}]})),
        reply: tx,
    });
    assert!(a.dialog_options().is_empty());
    assert_eq!(a.dialog_text().1, ["❯ ▏"]);
    a.on_key(key(KeyCode::Esc));
    assert!(matches!(rx.try_recv().unwrap(), PermissionAnswer::Deny { interrupt: true, .. }));

    // Transcript header and result lines read as a built-in question, not an outside tool.
    let header = texts(&[Line::from(tool_header(&a.theme, "AskUserQuestion", &q, true))]);
    assert_eq!(header, ["Asked Which cache?"]);
    let res = texts(&result_lines(
        &a.theme,
        "AskUserQuestion",
        "The user answered",
        false,
        Some(&json!({"answers": {"Which cache?": "dragonfly"}})),
    ));
    assert_eq!(res, ["  └ dragonfly"]);
}

fn picker() -> Picker {
    use kodact_core::commands::picker::Choice;
    let c =
        |label: &str, pick: Pick, current: bool| Choice { label: label.into(), detail: String::new(), pick, current };
    Picker {
        title: "Pick".into(),
        choices: vec![
            c("Opus", Pick::Run("/model opus".into()), false),
            c("Haiku", Pick::Run("/model haiku".into()), true),
            c("Step", Pick::Step("/rewind 1".into()), false),
            c("Back", Pick::RunThenEdit { command: "/rewind 1 both".into(), edit: "old prompt".into() }, false),
            c("Add", Pick::Edit("/permissions add allow ".into()), false),
        ],
    }
}

#[test]
fn pickers_filter_and_run_command_text() {
    let mut a = app();
    a.on_event(UiEvent::Picker(picker()));
    assert_eq!(a.dialog_selected(), 1, "the current choice is selected");
    assert_eq!(a.dialog_options()[1].0, "Haiku ✓");
    typed(&mut a, "op");
    assert_eq!(a.dialog_options().len(), 1);
    assert_eq!(a.dialog_text().1, ["❯ op▏"]);
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("/model opus".into())]);
    assert!(a.dialog.is_none());
    a.on_event(UiEvent::Idle);

    a.on_event(UiEvent::Picker(picker()));
    typed(&mut a, "step");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Picker("/rewind 1".into())]);
    a.on_event(UiEvent::Picker(picker()));
    typed(&mut a, "back");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send("/rewind 1 both".into())]);
    assert_eq!(a.editor.text(), "old prompt", "the rewound prompt is back in the input box");
    a.on_event(UiEvent::Idle);
    a.editor.clear();
    a.on_event(UiEvent::Picker(picker()));
    typed(&mut a, "add");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty());
    assert_eq!(a.editor.text(), "/permissions add allow ");
    a.on_event(UiEvent::Picker(picker()));
    a.on_key(key(KeyCode::Esc));
    assert!(a.dialog.is_none(), "Esc closes a picker");
    // The rows are numbered: a digit no row contains picks its row (the /rewind actions), …
    a.on_event(UiEvent::Picker(picker()));
    assert_eq!(a.on_key(key(KeyCode::Char('2'))), vec![Action::Send("/model haiku".into())]);
    assert!(a.dialog.is_none());
    a.on_event(UiEvent::Idle);
    // … and one a row contains still filters (a session named "2024 fix").
    let mut dated = picker();
    dated.choices[0].label = "2024 fix".into();
    a.on_event(UiEvent::Picker(dated));
    assert!(a.on_key(key(KeyCode::Char('2'))).is_empty());
    assert_eq!(a.dialog_text().1, ["❯ 2▏"]);
    assert_eq!(a.dialog_options().len(), 1);
}

#[test]
fn ctrl_r_searches_history() {
    let mut a = App::new(
        Theme { color: false, light: false, accent: None, depth: Default::default() },
        vec!["cargo test".into(), "git status".into(), "cargo build".into()],
    );
    typed(&mut a, "draft");
    a.on_key(ctrl('r'));
    typed(&mut a, "cargo");
    assert_eq!(a.editor.text(), "cargo build", "the newest match first");
    a.on_key(ctrl('r'));
    assert_eq!(a.editor.text(), "cargo test", "Ctrl+R again: older");
    a.on_key(ctrl('r'));
    assert_eq!(a.editor.text(), "cargo test", "no older match: it stays");
    a.on_key(key(KeyCode::Esc));
    assert_eq!(a.editor.text(), "draft", "Esc goes back to what was typed");
    assert!(a.search.is_none());
    a.on_key(ctrl('r'));
    typed(&mut a, "stat");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "Enter takes the match, it doesn't send");
    assert_eq!(a.editor.text(), "git status");
    assert!(a.search.is_none());
    // Another key takes the match and acts.
    a.editor.clear();
    a.on_key(ctrl('r'));
    typed(&mut a, "build");
    a.on_key(key(KeyCode::End));
    typed(&mut a, " --release");
    assert_eq!(a.editor.text(), "cargo build --release");
}

#[test]
fn at_completes_paths() {
    let mut a = app();
    a.on_event(UiEvent::Files(vec![
        "src/".into(),
        "src/main.rs".into(),
        "docs/main-notes.md".into(),
        "Cargo.toml".into(),
        "my notes.txt".into(),
    ]));
    typed(&mut a, "explain @mai");
    assert_eq!(a.file_menu(), ["src/main.rs", "docs/main-notes.md"], "name matches, shorter first");
    a.on_key(key(KeyCode::Down));
    assert!(a.on_key(key(KeyCode::Enter)).is_empty(), "Enter completes instead of sending");
    assert_eq!(a.editor.text(), "explain @docs/main-notes.md ");
    assert!(a.file_menu().is_empty());
    typed(&mut a, "and @CARGO");
    a.on_key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "explain @docs/main-notes.md and @Cargo.toml ");
    typed(&mut a, "@src");
    a.on_key(key(KeyCode::Tab));
    assert!(a.editor.text().ends_with("@src/"), "a directory keeps the cursor in its path: {}", a.editor.text());
    assert_eq!(a.file_menu(), ["src/main.rs"], "and its files are offered next");
    a.on_key(key(KeyCode::Esc));
    assert!(a.file_menu().is_empty(), "Esc hides it");
    assert_eq!(
        a.on_key(key(KeyCode::Enter)),
        vec![Action::Send("explain @docs/main-notes.md and @Cargo.toml @src/".into())]
    );
    a.busy = false;
    typed(&mut a, "@my");
    a.on_key(key(KeyCode::Tab));
    assert_eq!(a.editor.text(), "@\"my notes.txt\" ", "spaces are quoted");
}

#[test]
fn attached_files_show_under_the_prompt() {
    let mut a = app();
    let reminder = kodact_agents::attach::reminder(&[kodact_agents::attach::Attachment {
        path: "/w/src/a.rs".into(),
        kind: kodact_agents::attach::Kind::File,
        text: "fn a() {}".into(),
        lines: None,
    }])
    .unwrap();
    a.on_event(UiEvent::Engine(EngineEvent::PromptAccepted {
        message: kodact_types::Message::user(vec![
            ContentBlock::text("explain @src/a.rs"),
            ContentBlock::text(reminder),
        ]),
        uuid: "u".into(),
    }));
    assert_eq!(texts(&a.pending), ["  (attached: a.rs)"]);
}

#[test]
fn question_mark_themes_and_clipboard() {
    let mut a = App::new(Theme { color: true, light: false, accent: None, depth: Default::default() }, vec![]);
    a.on_key(key(KeyCode::Char('?')));
    let shown = texts(&a.take_pending()).join("\n");
    assert!(shown.contains("Shift+Tab") && shown.contains("Ctrl+R"), "{shown}");
    assert!(a.editor.is_empty(), "? on an empty prompt isn't typed");
    typed(&mut a, "why?");
    assert_eq!(a.editor.text(), "why?");

    a.on_event(UiEvent::Theme("light".into()));
    assert_eq!(a.theme, Theme { color: true, light: true, accent: None, depth: Default::default() });
    a.on_event(UiEvent::Theme("none".into()));
    assert!(!a.theme.color);
    a.on_event(UiEvent::Theme("dark".into()));
    assert_eq!(a.theme, Theme { color: true, light: false, accent: None, depth: Default::default() });
    // Without colour allowed, no theme brings it back.
    let mut b = App::new(Theme { color: false, light: false, accent: None, depth: Default::default() }, vec![]);
    b.on_event(UiEvent::Theme("light".into()));
    assert!(!b.theme.color);

    a.on_event(UiEvent::Copy("text".into()));
    assert_eq!(a.clipboard.as_deref(), Some("text"));
    a.on_event(UiEvent::StatusLine(Some("custom".into())));
    assert_eq!(a.status_text.as_deref(), Some("custom"));
}

#[test]
fn ui_commands_answer_at_once_while_busy() {
    let mut a = app();
    typed(&mut a, "long task");
    a.on_key(key(KeyCode::Enter));
    a.take_pending();
    typed(&mut a, "/keybindings");
    assert!(a.on_key(key(KeyCode::Enter)).is_empty());
    assert!(a.queued.is_empty(), "not queued behind the turn");
    assert!(a.take_pending().is_empty(), "nothing written into the conversation");
    let (screen, _, _) = a.viewer().expect("a panel");
    assert_eq!(screen.title, "/keybindings");
    assert!(screen.rows.iter().any(|r| r.spans.iter().any(|s| s.text.contains("Shift+Tab"))));
    assert!(terminal_setup_text(false, "").contains("Alt+Enter") && terminal_setup_text(true, "").contains("works"));
}

#[test]
fn a_tool_call_being_written_says_what_is_being_prepared() {
    use kodact_types::{Delta, StreamEvent};
    let mut a = app();
    let ev = |event| UiEvent::Engine(EngineEvent::Stream { event, parent_tool_use_id: None });
    let start = ContentBlock::ToolUse {
        id: "t1".into(),
        name: "Write".into(),
        input: json!({}),
        cache_control: None,
        provider: None,
    };
    a.on_event(ev(StreamEvent::ContentBlockStart { index: 0, content_block: start }));
    assert_eq!(a.activity, "Writing a file");
    let delta =
        |j: &str| StreamEvent::ContentBlockDelta { index: 0, delta: Delta::InputJsonDelta { partial_json: j.into() } };
    a.on_event(ev(delta(r#"{"file_path": "/repo/src/no"#)));
    assert_eq!(a.activity, "Writing a file", "a path only counts once its quote closes");
    a.on_event(ev(delta(r##"tes.md", "content": "# Notes"##)));
    assert_eq!(a.activity, "Writing notes.md");
    a.on_event(ev(StreamEvent::ContentBlockStop { index: 0 }));
    assert!(a.preparing.is_none());
    assert_eq!(App::preparing("Edit", Some("a/b/cart.py")), "Preparing an edit to cart.py");
    assert_eq!(App::preparing("Bash", None), "Preparing a command");
    assert_eq!(App::json_string_value(r#"{"path": "a\"b"}"#, "path").as_deref(), Some("a\"b"));
}

#[test]
fn ctrl_o_toggles_verbose_and_expands_thoughts_and_diffs() {
    use kodact_types::{Delta, StreamEvent};
    let mut a = app();
    assert!(!a.verbose && !a.has_collapsible);

    // Thoughts > 600 chars collapse to 1 summary line by default and expand completely via Ctrl+O.
    let long_thought = format!("Step one: {}\nStep two: final conclusion", "a".repeat(650));
    let ev = |event| UiEvent::Engine(EngineEvent::Stream { event, parent_tool_use_id: None });
    a.on_event(ev(StreamEvent::ContentBlockDelta { index: 0, delta: Delta::ThinkingDelta { thinking: long_thought } }));
    a.on_event(ev(StreamEvent::ContentBlockStop { index: 0 }));
    assert!(a.has_collapsible);
    let pending = a.take_pending();
    let collapsed = texts(&lay_out(pending.clone(), 100));
    assert!(
        collapsed.iter().any(|l| l.contains("∴ Thought for") && l.contains("2 lines") && l.contains("ctrl+o to show")),
        "{collapsed:?}"
    );
    assert!(!collapsed.iter().any(|l| l.contains("final conclusion")), "{collapsed:?}");

    a.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(a.verbose && a.layout_version == 1);
    assert!(a.hint.as_ref().is_some_and(|(h, _)| h.contains("ctrl+o to collapse")));
    let expanded = texts(&lay_out_mode(pending, 100, a.verbose));
    assert!(expanded.iter().any(|l| l.contains("∴ Thought for") && l.contains("ctrl+o to hide")));
    assert!(expanded.iter().any(|l| l.contains("final conclusion")), "untruncated tail must show: {expanded:?}");

    // Long diffs collapse cleanly past DIFF_LINES and expand cleanly in verbose mode.
    let many: Vec<String> = (1..=30).map(|i| format!("+line {i}")).collect();
    let big = json!({"structuredPatch": [{"oldStart": 1, "newStart": 1, "lines": many}]});
    let diff_placeholder =
        result_lines(&Theme::named("dark", false, Default::default()), "Edit", "", false, Some(&big));
    let collapsed_diff = texts(&lay_out_mode(diff_placeholder.clone(), 100, false));
    assert!(collapsed_diff.last().unwrap().contains("more changed lines"), "{collapsed_diff:?}");
    let expanded_diff = texts(&lay_out_mode(diff_placeholder, 100, true));
    assert!(expanded_diff.iter().any(|l| l.contains("+ line 30")), "{expanded_diff:?}");
    assert!(!expanded_diff.iter().any(|l| l.contains("more changed lines")), "{expanded_diff:?}");

    // Toggle back off & reset clears has_collapsible.
    a.on_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(!a.verbose && a.layout_version == 2);
    a.on_event(UiEvent::Reset { replay: vec![], recent: vec![], echo: None });
    assert!(!a.has_collapsible);

    // Collapsible shell output (> shellbox::TAIL) sets has_collapsible on EngineEvent::User.
    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: kodact_types::ApiMessage {
            id: "m1".into(),
            kind: "message".into(),
            role: kodact_types::Role::Assistant,
            model: "m".into(),
            content: vec![ContentBlock::ToolUse {
                id: "b1".into(),
                name: "Bash".into(),
                input: json!({"command": "seq 1 25"}),
                cache_control: None,
                provider: None,
            }],
            stop_reason: None,
            stop_sequence: None,
            usage: Default::default(),
        },
        uuid: "u1".into(),
        parent_tool_use_id: None,
    }));
    let out: String = (1..=25).map(|i| format!("row {i}\n")).collect();
    a.on_event(UiEvent::Engine(EngineEvent::User {
        message: kodact_types::Message::user(vec![ContentBlock::ToolResult {
            tool_use_id: "b1".into(),
            content: kodact_types::ToolResultContent::Text(out),
            is_error: Some(false),
            cache_control: None,
        }]),
        uuid: "u2".into(),
        tool_use_result: None,
        is_meta: false,
        parent_tool_use_id: None,
    }));
    assert!(a.has_collapsible);
}

/// A sub-agent sent to another model carries a badge with the model and endpoint it ran on;
/// one that couldn't get the model it asked for says so in amber; one on the session's model
/// has none.
#[test]
fn sub_agents_on_other_models_show_where_they_ran() {
    let mut a = app();
    a.status.model = "deep-thinking".into();
    let call = |a: &mut App, id: &str, input: Value| {
        a.on_event(UiEvent::Engine(EngineEvent::Assistant {
            message: kodact_types::ApiMessage {
                id: format!("m-{id}"),
                kind: "message".into(),
                role: kodact_types::Role::Assistant,
                model: "deep-thinking".into(),
                content: vec![ContentBlock::ToolUse {
                    id: id.into(),
                    name: "Task".into(),
                    input,
                    cache_control: None,
                    provider: None,
                }],
                stop_reason: None,
                stop_sequence: None,
                usage: Default::default(),
            },
            uuid: format!("u-{id}"),
            parent_tool_use_id: None,
        }));
    };
    let done = |a: &mut App, id: &str, result: Value| {
        a.on_event(UiEvent::Engine(EngineEvent::User {
            message: kodact_types::Message::user(vec![ContentBlock::ToolResult {
                tool_use_id: id.into(),
                content: kodact_types::ToolResultContent::Text("hi".into()),
                is_error: Some(false),
                cache_control: None,
            }]),
            uuid: format!("r-{id}"),
            tool_use_result: Some(result),
            is_meta: false,
            parent_tool_use_id: None,
        }));
    };
    a.submit("orchestrate".into());
    a.take_pending();

    call(&mut a, "t1", json!({"description": "Summarize the logs", "prompt": "p", "model": "kgpt-reasoning-text"}));
    // While it runs, the model it was sent to.
    let asked = RanOn::asked(&a.running[0].input, &a.status.model).expect("a badge while it runs");
    assert_eq!(asked.model, "kgpt-reasoning-text");
    done(&mut a, "t1", json!({"model": "kgpt-reasoning-text", "endpoint": "work"}));
    let rows = texts(&a.take_pending());
    assert!(
        rows.iter().any(|l| l.contains("Summarize the logs") && l.contains("◆ kgpt-reasoning-text · work")),
        "{rows:?}"
    );

    call(&mut a, "t2", json!({"description": "Review the diff", "prompt": "p", "model": "sonnet"}));
    done(&mut a, "t2", json!({"model": "deep-thinking"}));
    let rows = texts(&a.take_pending());
    assert!(rows.iter().any(|l| l.contains("◆ sonnet → deep-thinking")), "{rows:?}");

    call(&mut a, "t3", json!({"description": "Find the config", "prompt": "p"}));
    assert!(RanOn::asked(&a.running[0].input, &a.status.model).is_none());
    done(&mut a, "t3", json!({"model": "deep-thinking"}));
    let rows = texts(&a.take_pending());
    assert!(rows.iter().any(|l| l.contains("Find the config")) && !rows.iter().any(|l| l.contains('◆')), "{rows:?}");
}

#[test]
fn frame_prompt_surface_and_wide_prose_measure() {
    use super::super::look::Look;
    let dark = Theme::named("dark", true, super::super::palette::Depth::True);
    let expected_bg = super::super::palette::PROMPT_BG.color(dark.depth, dark.light);
    let mut a = App::new(dark, vec![]);
    a.look = Look::Frame;
    a.echo_prompt("first line\nsecond line");
    let lines = a.take_pending();
    let prompt_lines: Vec<_> = lines.iter().filter(|l| l.style.bg.is_some()).collect();
    assert_eq!(prompt_lines.len(), 2, "both prompt rows carry PROMPT_BG tint: {lines:?}");
    assert!(prompt_lines.iter().all(|l| l.style.bg == Some(expected_bg)));

    // Ansi16 and no-color terminals skip the PROMPT_BG tint.
    let mut ansi16 = App::new(Theme::named("dark", true, super::super::palette::Depth::Ansi16), vec![]);
    ansi16.look = Look::Frame;
    ansi16.echo_prompt("plain ansi16");
    assert!(ansi16.take_pending().iter().all(|l| l.style.bg.is_none()));

    // Mixed transcript at 174 content cols: prose wraps <= PROSE_MAX_COLS while
    // shellbox, split diff, table, and mode banners stay full-width.
    a.echo_prompt(&format!("{} ", "promptword".repeat(14)));
    let long_prose = (0..30).map(|i| format!("word{i:02}")).collect::<Vec<_>>().join(" ");
    a.commit_text_line(&long_prose);
    let shell = super::super::shellbox::placeholder(
        &dark,
        "cargo test --workspace",
        "test result: ok",
        super::super::shellbox::State::Ended { code: Some(0), failed: false },
    );
    let diff_json = json!({
        "structuredPatch": [{"oldStart": 1, "newStart": 1, "lines": ["-old_value_line()", "+new_value_line()"]}]
    });
    let diff = result_lines(&dark, "Edit", "", false, Some(&diff_json));
    let mut md = Markdown::default();
    md.push(
        "| LeftColumnNameWithExtraChars | RightColumnNameWithExtraCharsAndMuchMoreDetailsHereToExceedMeasureWidthNow |",
        &dark,
    );
    md.push("| --- | --- |", &dark);
    md.push(
            "| alpha_identifier_one_two_three | beta_identifier_with_very_long_explanation_spanning_columns_cleanly_ok_yes |",
            &dark,
        );
    let table = md.finish(&dark);
    let mut items = a.take_pending();
    a.busy = true;
    a.set_mode(kodact_permissions::PermissionMode::AcceptEdits);
    a.note_mode();
    let banner = a.take_pending();
    items.push(shell);
    items.extend(diff);
    items.extend(table);
    items.extend(banner);

    let wrapped = wrap_lines(items, 174, false);
    let row_texts = texts(&wrapped);
    // Prompt rows extend their PROMPT_BG band cleanly to PROSE_MAX_COLS across spans, not Line::style.
    let tinted_rows: Vec<_> = wrapped
        .iter()
        .filter(|l| {
            let text: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
            (text.contains("first line") || text.contains("second line") || text.contains("promptword"))
                && l.spans.iter().any(|s| s.style.bg == Some(expected_bg))
        })
        .collect();
    assert_eq!(tinted_rows.len(), 2, "wrapped prompt spans keep PROMPT_BG band: {tinted_rows:?}");
    for r in &tinted_rows {
        assert_eq!(r.style, Style::default(), "Line::style cleared after padding spans");
        let w: usize = r.spans.iter().map(|s| super::super::text::width(&s.content)).sum();
        assert_eq!(w, PROSE_MAX_COLS as usize);
    }
    // Prose rows stay within PROSE_MAX_COLS.
    let prose_rows: Vec<_> = row_texts.iter().filter(|r| r.contains("word00") || r.contains("word25")).collect();
    assert!(prose_rows.len() >= 2, "180+ char prose wraps into >=2 rows: {prose_rows:?}");
    for r in &prose_rows {
        assert!(super::super::text::width(r) <= PROSE_MAX_COLS as usize, "prose exceeded measure: {r}");
    }
    // Structured elements exceed PROSE_MAX_COLS cleanly.
    assert!(row_texts.iter().any(|r| r.starts_with("  ╭─") && super::super::text::width(r) == 174), "{row_texts:?}");
    assert!(
        row_texts.iter().any(|r| r.contains("old_value_line")
            && r.contains("new_value_line")
            && super::super::text::width(r) > PROSE_MAX_COLS as usize),
        "a split diff takes the full width, not the prose measure: {row_texts:?}"
    );
    assert!(
        row_texts
            .iter()
            .any(|r| r.contains("LeftColumnName") && super::super::text::width(r) > PROSE_MAX_COLS as usize),
        "table uses full width: {row_texts:?}"
    );
    assert!(
        row_texts
            .iter()
            .any(|r| r.contains("◆ Accept edits mode") && super::super::text::width(r) > PROSE_MAX_COLS as usize),
        "mode banner uses full width: {row_texts:?}"
    );
}

#[test]
fn alt_c_and_has_code_tracking_annotate_last_fence() {
    let mut a = app();
    assert!(!a.has_code);
    assert_eq!(
        a.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT)),
        vec![Action::Send("/copy code last".into())]
    );

    let reply = kodact_types::Message::assistant(vec![ContentBlock::text(
        "One:\n```rust\nfn a() {}\n```\nTwo:\n```python\nprint(2)\n```",
    )]);
    a.on_event(UiEvent::Reset { replay: vec![reply.clone()], recent: vec![], echo: None });
    assert!(a.has_code, "replayed fenced code sets has_code");

    let pending = a.take_pending();
    let wide = texts(&wrap_lines(pending.clone(), 80, false));
    assert!(wide.iter().any(|l| l == "  ╭─ rust #1"), "earlier fence keeps clean header: {wide:?}");
    assert!(wide.iter().any(|l| l == "  ╭─ python #2 · alt+c"), "last fence gets alt+c hint: {wide:?}");

    let narrow = texts(&wrap_lines(pending, 14, false));
    assert!(
        narrow.iter().all(|l| !l.contains("alt+c")),
        "narrow width omits alt+c instead of wrapping fence header: {narrow:?}"
    );

    a.on_event(UiEvent::Reset { replay: vec![], recent: vec![], echo: None });
    assert!(!a.has_code, "clearing replay clears has_code");

    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: kodact_types::ApiMessage {
            id: "m".into(),
            kind: "message".into(),
            role: Role::Assistant,
            model: "m".into(),
            content: reply.content,
            stop_reason: None,
            stop_sequence: None,
            usage: Usage::default(),
        },
        uuid: "u".into(),
        parent_tool_use_id: None,
    }));
    assert!(a.has_code, "non-streamed assistant fence sets has_code");
}

#[test]
fn slash_skill_surfaces_loaded_skills_in_menu() {
    let mut a = app();
    a.on_event(UiEvent::Commands(vec![
        CommandInfo { name: "skills".into(), args: "".into(), description: "List available skills".into() },
        CommandInfo { name: "clear".into(), args: "".into(), description: "Clear".into() },
        CommandInfo { name: "i-have-adhd".into(), args: "".into(), description: "Focus helper".into() },
    ]));
    a.on_event(UiEvent::Skills(vec!["i-have-adhd".into()]));

    a.editor.set("/skill");
    let names: Vec<&str> = a.menu().into_iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["skills", "i-have-adhd"]);

    // Mid-prompt `/skill` hides built-in `/skills` and surfaces the skill directly.
    a.editor.set("please use /skill");
    let mid: Vec<&str> = a.menu().into_iter().map(|c| c.name.as_str()).collect();
    assert_eq!(mid, vec!["i-have-adhd"]);
}

/// A 400-line paste filled the input box and the transcript: it stands as one line, and the
/// prompt sent carries all of it.
#[test]
fn a_big_paste_is_folded_in_the_input_and_sent_whole() {
    let mut a = app();
    let big: String = (1..=400).map(|i| format!("line {i}\n")).collect();
    typed(&mut a, "fix this: ");
    a.on_term_event(Event::Paste(big.clone()));
    typed(&mut a, " thanks");
    assert_eq!(a.editor.text(), "fix this: [Pasted text #1 +400 lines] thanks");
    assert_eq!(a.on_key(key(KeyCode::Enter)), vec![Action::Send(format!("fix this: {big} thanks"))]);
    assert_eq!(texts(&a.take_pending()), ["", "❯ fix this: [Pasted text #1 +400 lines] thanks"]);
    // A small paste stays as it is.
    a.on_event(UiEvent::Idle);
    a.on_term_event(Event::Paste("a\nb".into()));
    assert_eq!(a.editor.text(), "a\nb");
}

/// A task list in a narrow pane wraps every item under its own text: the one in progress (`◉`)
/// as the done (`✓`) and open (`○`) ones.
#[test]
fn a_wrapped_task_list_keeps_every_item_under_its_text() {
    let mut a = app();
    let todos = json!({"todos": [
        {"content": "Migrate the orders module to the new logging API", "status": "completed", "activeForm": "a"},
        {"content": "Migrate the cart module to the new logging API", "status": "in_progress", "activeForm": "b"},
        {"content": "Migrate the admin module to the new logging API", "status": "pending", "activeForm": "c"}]});
    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: kodact_types::ApiMessage {
            id: "m-t1".into(),
            kind: "message".into(),
            role: kodact_types::Role::Assistant,
            model: "m".into(),
            content: vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: "TodoWrite".into(),
                input: todos.clone(),
                cache_control: None,
                provider: None,
            }],
            stop_reason: None,
            stop_sequence: None,
            usage: Default::default(),
        },
        uuid: "u-t1".into(),
        parent_tool_use_id: None,
    }));
    task_done(&mut a, "t1", "Todos updated", false, json!({"newTodos": todos["todos"].clone()}));
    let rows = texts(&wrap_lines(a.take_pending(), 40, false));
    let marks = ["✓ Migrate", "◉ Migrate", "○ Migrate"];
    let mut seen = 0;
    for (i, r) in rows.iter().enumerate() {
        if let Some(m) = marks.iter().find(|m| r.contains(**m)) {
            seen += 1;
            let text_at = r.find(*m).unwrap() + m.find('M').unwrap();
            let next = &rows[i + 1];
            let cont_at = next.len() - next.trim_start().len();
            assert_eq!(cont_at, crate::tui::text::width(&r[..text_at]), "{m}: {rows:#?}");
        }
    }
    assert_eq!(seen, 3, "{rows:#?}");
}

/// A screenshot dragged onto the terminal arrives as its pasted path, quoted or with escaped
/// spaces: it is attached as an image, not typed into the prompt. Any other paste is text.
#[test]
fn a_dropped_image_path_is_attached_not_typed() {
    let d = tempfile::tempdir().unwrap();
    let png = d.path().join("Screen Shot 1.png");
    // A 1×1 PNG.
    let bytes: [u8; 67] = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00,
        0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80,
        0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    ];
    std::fs::write(&png, bytes).unwrap();
    let p = png.display().to_string();
    let mut a = app();
    a.on_term_event(Event::Paste(format!("'{p}'")));
    a.on_term_event(Event::Paste(p.replace(' ', "\\ ")));
    assert_eq!(a.pending_images.len(), 2, "both forms attach");
    assert_eq!(a.editor.text(), "", "nothing typed");
    a.on_term_event(Event::Paste(d.path().join("notes.txt").display().to_string()));
    assert!(a.editor.text().ends_with("notes.txt"), "a path that isn't an image is text");
}

/// A PreToolUse hook that changes a call (adds `--dry-run`) changes the card: it shows the
/// command that ran, not the one the model sent.
#[test]
fn a_call_a_hook_changed_shows_what_ran() {
    let mut a = app();
    a.submit("apply infra".into());
    a.take_pending();
    a.on_event(UiEvent::Engine(EngineEvent::Assistant {
        message: kodact_types::ApiMessage {
            id: "m".into(),
            kind: "message".into(),
            role: kodact_types::Role::Assistant,
            model: "deep-thinking".into(),
            content: vec![ContentBlock::ToolUse {
                id: "b1".into(),
                name: "Bash".into(),
                input: json!({"command": "terraform apply"}),
                cache_control: None,
                provider: None,
            }],
            stop_reason: None,
            stop_sequence: None,
            usage: Default::default(),
        },
        uuid: "u".into(),
        parent_tool_use_id: None,
    }));
    a.on_event(UiEvent::Engine(EngineEvent::System {
        subtype: "tool_input_updated".into(),
        data: json!({"tool_use_id": "b1", "tool_name": "Bash", "input": {"command": "terraform apply --dry-run"}}),
    }));
    task_done(&mut a, "b1", "planned 3 changes", false, json!({"stdout": "planned 3 changes", "stderr": ""}));
    let lines = texts(&a.take_pending());
    assert!(lines.iter().any(|l| l.contains("terraform apply --dry-run")), "{lines:?}");
}
