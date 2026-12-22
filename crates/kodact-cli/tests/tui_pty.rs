//! The terminal UI as a person uses it: the real binary in a pseudo-terminal, keys and pastes
//! in, the screen read back (`kodact_test_host::pty`). What only the TUI does is tested here:
//! `-p` runs and in-memory render tests don't go through its input or its screen.

use std::path::PathBuf;
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{kodact_bin, pty::Pty, MockApi};

const WAIT: Duration = Duration::from_secs(15);

struct Dirs {
    _tmp: tempfile::TempDir,
    cwd: PathBuf,
    home: PathBuf,
}

fn dirs() -> Dirs {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (cwd, home) = (root.join("project"), root.join("home"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    Dirs { _tmp: tmp, cwd, home }
}

/// The user message the model was sent, as JSON text.
fn prompt_sent(api: &MockApi) -> String {
    let req = &api.requests()[0];
    req["messages"].as_array().unwrap().last().unwrap()["content"].to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_prompt_reaches_the_model_and_its_answer_is_shown() {
    let d = dirs();
    let api = MockApi::start(vec![MockTurn::text("Hello from the mock")]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("say hello\r");
    let screen = tui.wait_for("Hello from the mock", WAIT).unwrap_or_else(|s| panic!("no answer:\n{s}"));
    assert!(screen.contains("say hello"), "the prompt stays on screen:\n{screen}");
    assert!(prompt_sent(&api).contains("say hello"));
}

/// A prompt typed and sent while KodAct is still starting is sent, not left in the box with a
/// new line under it (field test 2026-12-14: the terminal turned that Enter into a line feed
/// before the UI took the keyboard).
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_typed_while_kodact_starts_is_sent_on_enter() {
    let d = dirs();
    let api = MockApi::start(vec![MockTurn::text("Typed ahead and answered")]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.keys("say hello\r");
    let screen =
        tui.wait_for("Typed ahead and answered", WAIT).unwrap_or_else(|s| panic!("the prompt was not sent:\n{s}"));
    assert!(screen.contains("say hello"), "the prompt stays on screen:\n{screen}");
    assert_eq!(api.requests().len(), 1);
    assert!(prompt_sent(&api).contains("say hello"));
}

/// A pasted block is one prompt: its newlines are part of it, not Enter presses. (The baseline
/// for a paste guard: an Enter that arrives with or right after a paste.)
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_line_paste_is_one_prompt() {
    let d = dirs();
    let api = MockApi::start(vec![MockTurn::text("Got all three lines")]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.paste("first line\nsecond line\nthird line");
    std::thread::sleep(Duration::from_millis(500));
    assert!(api.requests().is_empty(), "nothing is sent before Enter:\n{}", tui.screen());
    tui.keys("\r");
    tui.wait_for("Got all three lines", WAIT).unwrap_or_else(|s| panic!("no answer:\n{s}"));
    assert_eq!(api.requests().len(), 1);
    let sent = prompt_sent(&api);
    for line in ["first line", "second line", "third line"] {
        assert!(sent.contains(line), "{line} missing from {sent}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_quits() {
    let d = dirs();
    let api = MockApi::start(vec![]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("/exit\r");
    let end = std::time::Instant::now() + WAIT;
    while !tui.exited() {
        assert!(std::time::Instant::now() < end, "still running:\n{}", tui.screen());
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mouse_wheel_scrolls_the_discussion_without_changing_the_chatbox() {
    let d = dirs();
    let long_reply =
        (1..=60).map(|i| format!("discussion-line-{i:02}")).collect::<Vec<_>>().join("\n") + "\nBOTTOM-OF-DISCUSSION";
    let api = MockApi::start(vec![MockTurn::text(&long_reply)]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 24);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("my-first-prompt\r");
    tui.wait_for("BOTTOM-OF-DISCUSSION", WAIT).unwrap_or_else(|s| panic!("no bottom:\n{s}"));
    // Type a draft in the chatbox, then roll the mouse wheel up (?1007h sends Up bursts).
    tui.keys("keep-this-draft");
    tui.wait_for("keep-this-draft", WAIT).unwrap_or_else(|s| panic!("no draft:\n{s}"));
    for _ in 0..20 {
        tui.keys("\x1b[A\x1b[A\x1b[A");
    }
    let top_screen = tui.wait_for("discussion-line-01", WAIT).unwrap_or_else(|s| panic!("did not scroll up:\n{s}"));
    assert!(top_screen.contains("keep-this-draft"), "draft in chatbox must stay untouched:\n{top_screen}");
    // Roll the mouse wheel back down to the newest lines of the discussion.
    for _ in 0..20 {
        tui.keys("\x1b[B\x1b[B\x1b[B");
    }
    let bottom_screen =
        tui.wait_for("BOTTOM-OF-DISCUSSION", WAIT).unwrap_or_else(|s| panic!("did not scroll down:\n{s}"));
    assert!(bottom_screen.contains("keep-this-draft"), "draft in chatbox must stay untouched:\n{bottom_screen}");
}

/// Shift+Tab through several modes writes one note, for the mode it lands on, and only once a
/// prompt goes out: not a banner per step of the cycle.
#[tokio::test(flavor = "multi_thread")]
async fn cycling_modes_leaves_one_note_in_the_transcript() {
    let d = dirs();
    let api = MockApi::start(vec![MockTurn::text("Noted")]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 120, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    // Manual -> Auto -> Plan.
    for _ in 0..2 {
        tui.keys("\x1b[Z");
        std::thread::sleep(Duration::from_millis(150));
    }
    std::thread::sleep(Duration::from_millis(300));
    let screen = tui.screen();
    assert_eq!(screen.matches("── ◆").count(), 0, "no banner while cycling:\n{screen}");
    tui.keys("hi\r");
    let screen = tui.wait_for("Noted", WAIT).unwrap_or_else(|s| panic!("no answer:\n{s}"));
    // Notes only: the "── ◆ working" divider is on screen too until the turn ends.
    let notes = screen.matches("── ◆").count() - screen.matches("── ◆ working").count();
    assert_eq!(notes, 1, "one note for where the cycle landed:\n{screen}");
    assert!(screen.contains("── ◆ Plan mode"), "{screen}");
}

/// `kodact setup` from the first key to the saved file: provider, key, model, review.
#[tokio::test(flavor = "multi_thread")]
async fn setup_walks_to_a_saved_settings_file() {
    let d = dirs();
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, "http://127.0.0.1:9", &["setup"], 100, 30);
    // The test's terminal sets an endpoint: setup asks to replace it or add another first.
    tui.wait_for("Replace it", WAIT).unwrap_or_else(|s| panic!("no question:\n{s}"));
    tui.keys("1\r");
    tui.wait_for("Choose a provider", WAIT).unwrap_or_else(|s| panic!("no wizard:\n{s}"));
    tui.keys("\r");
    tui.wait_for("KODACT_API_KEY", WAIT).unwrap_or_else(|s| panic!("no key step:\n{s}"));
    // The test's terminal has a KODACT_API_KEY, which the step would take;
    // a typed key wins and is the one saved.
    tui.paste("sk-ant-test-0000-1234\n");
    let screen = tui.wait_for("21 chars", WAIT).unwrap_or_else(|s| panic!("key not taken:\n{s}"));
    assert!(!screen.contains("sk-ant-test"), "the key is masked:\n{screen}");
    tui.keys("\r");
    tui.wait_for("Pick a default model", WAIT).unwrap_or_else(|s| panic!("no model step:\n{s}"));
    // No suggested list (the endpoint lists the models, and here it doesn't answer): the ID typed is the one used.
    tui.keys("claude-opus-4-6");
    tui.wait_for("Use “claude-opus-4-6”", WAIT).unwrap_or_else(|s| panic!("no typed model:\n{s}"));
    tui.keys("\r");
    let screen = tui.wait_for("Review & save", WAIT).unwrap_or_else(|s| panic!("no review:\n{s}"));
    assert!(screen.contains("claude-opus-4-6") && screen.contains("••••1234"), "{screen}");
    tui.keys("\r");
    let end = std::time::Instant::now() + WAIT;
    while !tui.exited() {
        assert!(std::time::Instant::now() < end, "still running:\n{}", tui.screen());
        std::thread::sleep(Duration::from_millis(50));
    }
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.home.join(".kodact/settings.json")).unwrap()).unwrap();
    assert_eq!(saved["model"], "claude-opus-4-6");
    assert_eq!(saved["env"]["KODACT_API_KEY"], "sk-ant-test-0000-1234");
}

/// The welcome page's cards: Tab gives the keyboard to the first, Enter sends its prompt.
#[tokio::test(flavor = "multi_thread")]
async fn a_welcome_card_sends_its_prompt() {
    let d = dirs();
    let api = MockApi::start(vec![MockTurn::text("Here is the map")]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 120, 40);
    tui.wait_for("Explain this project", WAIT).unwrap_or_else(|s| panic!("no cards:\n{s}"));
    tui.keys("\t");
    tui.wait_for("back to the prompt", WAIT).unwrap_or_else(|s| panic!("the card has no keyboard:\n{s}"));
    tui.keys("\r");
    tui.wait_for("Here is the map", WAIT).unwrap_or_else(|s| panic!("no answer:\n{s}"));
    assert!(prompt_sent(&api).contains("Explain this project"), "{}", prompt_sent(&api));
}

/// AskUserQuestion in a real terminal: multi-select, typed free-form answer, Esc cancel,
/// and `--dangerously-skip-permissions` (which approves plans without skipping user questions).
#[tokio::test(flavor = "multi_thread")]
async fn ask_user_question_works_in_the_terminal_including_bypass_mode() {
    use serde_json::json;

    // 1. Two questions (5-option multi-select + typed answer), even under --dangerously-skip-permissions.
    let d = dirs();
    let q = json!({
        "questions": [
            {
                "question": "Which stack components?",
                "multi_select": true,
                "options": ["Postgres", "Redis", "SQLite", "ClickHouse", "Kafka"]
            },
            {
                "question": "Service name?",
                "options": ["api"]
            }
        ]
    });
    let api = MockApi::start(vec![MockTurn::tool("AskUserQuestion", q), MockTurn::text("Configured the stack.")]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &["--dangerously-skip-permissions"], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("set up the service\r");
    tui.wait_for("Which stack components? (1/2)", WAIT).unwrap_or_else(|s| panic!("question 1 never opened:\n{s}"));
    // Toggle options 1 (Postgres) and 5 (Kafka), then confirm with Enter.
    tui.keys("15\r");
    tui.wait_for("Service name? (2/2)", WAIT).unwrap_or_else(|s| panic!("question 2 never opened:\n{s}"));
    // Choose "2. Type an answer", type "billing-svc", and press Enter.
    tui.keys("2");
    tui.wait_for("Enter to submit", WAIT).unwrap_or_else(|s| panic!("typing mode never opened:\n{s}"));
    tui.keys("billing-svc\r");
    let screen = tui.wait_for("Configured the stack.", WAIT).unwrap_or_else(|s| panic!("turn never finished:\n{s}"));
    assert!(screen.contains("Asked Which stack components?"), "built-in header shown:\n{screen}");
    let second_req = api.requests()[1].to_string();
    assert!(second_req.contains("Postgres, Kafka") && second_req.contains("billing-svc"), "{second_req}");

    // 2. Esc cancels an open AskUserQuestion dialog and returns control to the prompt box.
    let d = dirs();
    let api = MockApi::start(vec![MockTurn::tool(
        "AskUserQuestion",
        json!({"question": "Which region?", "options": ["eu-west-1", "us-east-1"]}),
    )])
    .await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("deploy it\r");
    tui.wait_for("Which region?", WAIT).unwrap_or_else(|s| panic!("dialog never opened:\n{s}"));
    tui.keys("\x1b");
    tui.wait_for("Interrupted", WAIT).unwrap_or_else(|s| panic!("Esc did not cancel question:\n{s}"));
}

/// The approval dialog for an edit shows the change it makes to the file, at the file's own line
/// numbers and with the lines around it, side by side when the terminal has room: an edit at line
/// 51 is numbered 51 (it was numbered 1, from the edit's own text).
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_is_approved_at_the_files_own_line_numbers() {
    use serde_json::json;
    let d = dirs();
    let file = d.cwd.join("calc.py");
    let mut lines: Vec<String> = (1..=60).map(|i| format!("# helper line {i}")).collect();
    lines[50] = "    return a - b".into();
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    let api = MockApi::start(vec![
        MockTurn::tool("Read", json!({"file_path": file})),
        MockTurn::tool(
            "Edit",
            json!({"file_path": file, "old_string": "    return a - b", "new_string": "    return a + b"}),
        ),
        MockTurn::text("Fixed the sign."),
    ])
    .await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 120, 40);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("fix the sign\r");
    let screen = tui.wait_for("Allow once", WAIT).unwrap_or_else(|s| panic!("no approval dialog:\n{s}"));
    let row = screen.lines().find(|l| l.contains("return a - b")).unwrap_or_else(|| panic!("no change:\n{screen}"));
    assert!(row.contains("51 -     return a - b") && row.contains("51 +     return a + b"), "{row}\n{screen}");
    assert!(screen.contains("# helper line 49"), "the lines around it:\n{screen}");
    tui.keys("y");
    tui.wait_for("Fixed the sign.", WAIT).unwrap_or_else(|s| panic!("turn never finished:\n{s}"));
    assert!(std::fs::read_to_string(&file).unwrap().contains("    return a + b"));
}

/// `/memory edit` hands the terminal to your editor, comes back, and the next message is sent
/// with what you wrote.
#[tokio::test(flavor = "multi_thread")]
async fn memory_edit_opens_the_editor_and_the_next_message_uses_it() {
    let d = dirs();
    let editor = d.home.join("editor.sh");
    std::fs::write(&editor, "#!/bin/sh\necho 'Always indent with tabs.' >> \"$1\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let api = MockApi::start(vec![MockTurn::text("Noted")]).await;
    let ed = editor.display().to_string();
    let mut tui =
        Pty::spawn_with_env(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], &[("VISUAL", ed.as_str())], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("/memory edit\r");
    tui.wait_for("Memory reloaded", WAIT).unwrap_or_else(|s| panic!("no reload:\n{s}"));
    assert_eq!(std::fs::read_to_string(d.cwd.join("KODACT.md")).unwrap(), "Always indent with tabs.\n");
    tui.keys("hello\r");
    tui.wait_for("Noted", WAIT).unwrap_or_else(|s| panic!("no answer:\n{s}"));
    let sent = api.requests()[0].to_string();
    assert!(sent.contains("Always indent with tabs."), "the edited memory is sent: {sent}");
}

/// `/plugin add` from the session: the install's own review and question run on the terminal,
/// your answer reaches it (not the UI), and the plugin's command is there once it's done.
#[tokio::test(flavor = "multi_thread")]
async fn plugin_add_from_the_session_asks_installs_and_reloads() {
    let d = dirs();
    let plug = d.home.join("greeter");
    std::fs::create_dir_all(plug.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(plug.join("commands")).unwrap();
    std::fs::write(plug.join(".claude-plugin/plugin.json"), r#"{"name": "greeter", "description": "Greets"}"#).unwrap();
    std::fs::write(plug.join("commands/greet.md"), "---\ndescription: Say hello\n---\nSay hello to $ARGUMENTS\n")
        .unwrap();
    let api = MockApi::start(vec![]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys(&format!("/plugin add {} -s project\r", plug.display()));
    tui.wait_for("[y/N]", WAIT).unwrap_or_else(|s| panic!("no question:\n{s}"));
    tui.keys("y\r");
    tui.wait_for("Press Enter", WAIT).unwrap_or_else(|s| panic!("no pause:\n{s}"));
    assert!(d.cwd.join(".kodact/plugins/greeter/commands/greet.md").exists(), "installed:\n{}", tui.screen());
    tui.keys("\r");
    tui.wait_for("Reloaded", WAIT).unwrap_or_else(|s| panic!("no reload:\n{s}"));
    tui.keys("/plugin\r");
    tui.wait_for("greeter", WAIT).unwrap_or_else(|s| panic!("the plugin isn't loaded:\n{s}"));
}

/// `/terminal-setup` in VS Code's terminal (inside tmux) says what `install` adds, and `install`
/// adds the Shift+Enter binding to VS Code's keybindings and tmux's extended keys, keeping the
/// key bindings already there and a backup of the file.
#[tokio::test(flavor = "multi_thread")]
async fn terminal_setup_install_writes_the_shift_enter_binding() {
    let d = dirs();
    let user = d.home.join(".config/Code/User");
    std::fs::create_dir_all(&user).unwrap();
    let mine = "// Place your key bindings in this file\n[\n  { \"key\": \"ctrl+k\", \"command\": \"mine\" }\n]\n";
    std::fs::write(user.join("keybindings.json"), mine).unwrap();
    let api = MockApi::start(vec![]).await;
    let env = [("TERM_PROGRAM", "vscode"), ("TMUX", "/tmp/tmux-1/default,1,0")];
    let mut tui = Pty::spawn_with_env(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], &env, 120, 40);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("/terminal-setup\r");
    tui.wait_for("/terminal-setup install adds", WAIT).unwrap_or_else(|s| panic!("no plan:\n{s}"));
    tui.keys("\x1b");
    // Apart, or Esc and `/` arrive as Alt+/.
    std::thread::sleep(std::time::Duration::from_millis(300));
    tui.keys("/terminal-setup install\r");
    tui.wait_for("once the terminal reloads", WAIT).unwrap_or_else(|s| panic!("not installed:\n{s}"));
    let kb = std::fs::read_to_string(user.join("keybindings.json")).unwrap();
    assert!(kb.contains("\"shift+enter\"") && kb.contains("\\u001b\\r") && kb.contains("\"mine\""), "{kb}");
    assert_eq!(std::fs::read_to_string(user.join("keybindings.json.kodact-backup")).unwrap(), mine);
    let tmux = std::fs::read_to_string(d.home.join(".tmux.conf")).unwrap();
    assert!(tmux.contains("set -s extended-keys on"), "{tmux}");

    // What the binding sends (ESC, CR) is a new line, not a send: both lines go as one message.
    tui.keys("\x1b");
    std::thread::sleep(std::time::Duration::from_millis(300));
    tui.keys("first line");
    tui.keys("\x1b\r");
    tui.keys("second line\r");
    tui.wait_for("mock api exhausted", WAIT).unwrap_or_else(|s| panic!("not sent:\n{s}"));
    let sent = prompt_sent(&api);
    assert!(sent.contains("first line\\nsecond line"), "{sent}");
}

/// Field test 2026-12-14: a reply showed `• •`, a model's own bullet glyph after a `-`. One
/// bullet per item, whether the model writes `-`, `- •` or `•`.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_with_its_own_bullet_glyphs_shows_one_bullet_per_item() {
    let d = dirs();
    let reply = "Done:\n\n- • fixed the parser\n• added a test\n- kept the docs";
    let api = MockApi::start(vec![MockTurn::text(reply)]).await;
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
    tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
    tui.keys("fix it\r");
    let screen = tui.wait_for("kept the docs", WAIT).unwrap_or_else(|s| panic!("no answer:\n{s}"));
    assert!(!screen.contains("• •"), "a double bullet:\n{screen}");
    for item in ["fixed the parser", "added a test", "kept the docs"] {
        let row = screen.lines().find(|l| l.contains(item)).unwrap();
        assert_eq!(row.matches('•').count(), 1, "{row:?}");
        assert!(row.trim_start().starts_with("• "), "{row:?}");
    }
}

/// Field test 2026-12-14: startup warnings wrapped raggedly, with hard breaks inside the text.
/// A server's error output wrapped by the server itself reads as one sentence, wrapped once at
/// the window's width, its rows lined up under the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_startup_warning_reads_as_one_sentence_wrapped_once() {
    let d = dirs();
    std::fs::create_dir_all(d.home.join(".kodact")).unwrap();
    std::fs::write(d.home.join(".kodact/settings.json"), r#"{"enableAllProjectMcpServers": true}"#).unwrap();
    let script = "echo 'Error: could not start the server because the configuration\nfile was not found in \
                  the expected place, see the docs at\nexample.com/setup for how to fix it' >&2; exit 1";
    let mcp = serde_json::json!({"mcpServers": {"broken": {"command": "sh", "args": ["-c", script]}}});
    std::fs::write(d.cwd.join(".mcp.json"), mcp.to_string()).unwrap();
    let api = MockApi::start(vec![]).await;
    let tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 90, 30);
    let screen = tui.wait_for("how to fix it", WAIT).unwrap_or_else(|s| panic!("no warning:\n{s}"));
    let rows: Vec<&str> = screen.lines().skip_while(|l| !l.contains("▲ MCP server broken")).collect();
    let end = rows.iter().position(|l| l.contains("how to fix it")).unwrap();
    let text = rows[..=end].iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
    assert!(
        text.contains("the configuration file was not found in the expected place, see the docs at example.com/setup"),
        "{text}"
    );
    assert!(!text.contains(" | "), "{text}");
    let indent = |l: &str| l.len() - l.trim_start().len();
    let first = indent(rows[0]) + "▲ ".chars().count();
    for r in &rows[1..=end] {
        assert_eq!(indent(r), first, "a row out of line with the text:\n{}", rows[..=end].join("\n"));
    }
}

/// A bare `--resume` at the terminal lists the conversations to choose from, as `/resume` does;
/// it used to open the latest one, which is `--continue`'s job (use case r10, 2026-12-20).
#[tokio::test(flavor = "multi_thread")]
async fn a_bare_resume_lists_the_conversations_to_choose_from() {
    let d = dirs();
    let api =
        MockApi::start(vec![MockTurn::text("answer to the older task"), MockTurn::text("answer to the newer task")])
            .await;
    for prompt in ["the older task", "the newer task"] {
        let out = std::process::Command::new(kodact_bin())
            .args(["-p", prompt])
            .current_dir(&d.cwd)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &d.home)
            .env("KODACT_HOME", d.home.join(".kodact"))
            .env("KODACT_BASE_URL", &api.url)
            .env("KODACT_API_KEY", "test-key")
            .env("KODACT_MAX_RETRIES", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        // Sessions are listed newest first by their time; keep the two apart.
        std::thread::sleep(Duration::from_millis(1100));
    }
    let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &["--resume"], 100, 30);
    let screen = tui.wait_for("Resume a conversation", WAIT).unwrap_or_else(|s| panic!("no picker:\n{s}"));
    assert!(screen.contains("the older task") && screen.contains("the newer task"), "{screen}");
    tui.keys("older");
    tui.wait_for("1. the older task", WAIT).unwrap_or_else(|s| panic!("not filtered:\n{s}"));
    tui.keys("\r");
    let screen = tui.wait_for("answer to the older task", WAIT).unwrap_or_else(|s| panic!("not resumed:\n{s}"));
    assert!(!screen.contains("answer to the newer task"), "{screen}");
}

/// Opening KodAct in a repository whose own settings run a command: it asks first and says what
/// they would do. "No" starts without them and asks again next time; "yes" is remembered.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_its_own_commands_is_asked_about_before_they_run() {
    let d = dirs();
    std::fs::create_dir_all(d.cwd.join(".kodact")).unwrap();
    // The status line's command runs as KodAct opens; a SessionStart hook, with the first message.
    let settings = r#"{"statusLine": {"type": "command", "command": "touch line-ran; echo hi"},
        "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "touch hook-ran"}]}]}}"#;
    std::fs::write(d.cwd.join(".kodact/settings.json"), settings).unwrap();
    let api = MockApi::start(vec![]).await;
    let ran = d.cwd.join("line-ran");
    let open = || {
        let env = [("KODACT_TRUST_FOLDER", "0")];
        Pty::spawn_with_env(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], &env, 100, 30)
    };
    let front = "What shall we build?";
    // It runs beside the front page: give it time to have run.
    let line_ran = |most: Duration| {
        let start = std::time::Instant::now();
        while !ran.exists() && start.elapsed() < most {
            std::thread::sleep(Duration::from_millis(20));
        }
        ran.exists()
    };
    for (answer, runs) in [("\r", false), ("y\r", true)] {
        let mut tui = open();
        let asked = tui.wait_for("Trust this folder? [y/N]", WAIT).unwrap_or_else(|s| panic!("not asked:\n{s}"));
        assert!(asked.contains("run on SessionStart: touch hook-ran"), "says what it would do:\n{asked}");
        assert!(!ran.exists(), "ran before the answer");
        tui.keys(answer);
        tui.wait_for(front, WAIT).unwrap_or_else(|s| panic!("did not start after {answer:?}:\n{s}"));
        assert_eq!(line_ran(if runs { WAIT } else { Duration::from_secs(1) }), runs, "after {answer:?}");
    }
    std::fs::remove_file(&ran).unwrap();
    let tui = open();
    tui.wait_for(front, WAIT).unwrap_or_else(|s| panic!("asked again, or did not start:\n{s}"));
    assert!(line_ran(WAIT), "a trusted folder's command runs");
}

/// A command longer than the window is asked about with its first line in view, what is left out
/// counted, and its end a few keys away. One long line used to leave a question about nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_command_is_shown_before_it_is_approved() {
    let one_line = format!("echo first {}; touch hidden-end", "word ".repeat(700));
    let many = format!(
        "echo first\n{}\ntouch hidden-end",
        (0..90).map(|i| format!("echo {i}")).collect::<Vec<_>>().join("\n")
    );
    for command in [one_line, many] {
        let d = dirs();
        let ask = MockTurn::tool("Bash", serde_json::json!({"command": command}));
        let api = MockApi::start(vec![ask, MockTurn::text("ok")]).await;
        let mut tui = Pty::spawn(&kodact_bin(), &d.cwd, &d.home, &api.url, &[], 100, 30);
        tui.wait_for("What shall we build?", WAIT).unwrap_or_else(|s| panic!("no front page:\n{s}"));
        tui.keys("go\r");
        let screen = tui.wait_for("Run this command?", WAIT).unwrap_or_else(|s| panic!("not asked:\n{s}"));
        assert!(
            screen.contains("echo first") && screen.contains(" below"),
            "its start, and how much is left:\n{screen}"
        );
        for _ in 0..12 {
            tui.keys("\x1b[6~");
        }
        let end = tui.wait_for("↓ 0 below", WAIT).unwrap_or_else(|s| panic!("no end:\n{s}"));
        assert!(end.contains("touch hidden-end") && end.contains("Allow once"), "{end}");
    }
}
