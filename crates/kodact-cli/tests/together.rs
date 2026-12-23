//! Several KodActs at once on one project, and a conversation whose file was damaged: nothing
//! said or set is lost.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{command, kodact_bin, MockApi};
use serde_json::{json, Value};

struct Env {
    _dir: tempfile::TempDir,
    cwd: PathBuf,
    home: PathBuf,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (cwd, home) = (root.join("project"), root.join("home"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(home.join(".kodact")).unwrap();
    Env { _dir: dir, cwd, home }
}

fn start(e: &Env, api: &MockApi, args: &[&str]) -> tokio::process::Command {
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, &api.url, args);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    c
}

async fn end(mut c: tokio::process::Command) -> (i32, String, String) {
    let out = tokio::time::timeout(Duration::from_secs(20), c.output()).await.expect("it ends").unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
    (out.status.code().unwrap_or(-1), text(&out.stdout), text(&out.stderr))
}

fn sessions(e: &Env) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut dirs = vec![e.home.clone()];
    while let Some(d) = dirs.pop() {
        for f in std::fs::read_dir(d).unwrap().flatten().map(|f| f.path()) {
            if f.is_dir() {
                dirs.push(f);
            } else if f.extension().is_some_and(|x| x == "jsonl") && f.to_string_lossy().contains("/projects/") {
                found.push(f);
            }
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn two_runs_that_continue_one_conversation_keep_both() {
    let e = env();
    let api = MockApi::start(vec![
        MockTurn::text("one"),
        MockTurn::text("left").with_delay(Duration::from_millis(500)),
        MockTurn::text("right"),
    ])
    .await;
    assert_eq!(end(start(&e, &api, &["-p", "base"])).await.0, 0);
    let slow = tokio::spawn(end(start(&e, &api, &["-p", "to the left", "-c"])));
    while api.requests().len() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (code, _, err) = end(start(&e, &api, &["-p", "to the right", "-c"])).await;
    assert_eq!((code, slow.await.unwrap().0), (0, 0));
    assert!(err.contains("open in another KodAct: going on in a copy"), "{err}");
    let all: Vec<String> = sessions(&e).iter().map(|f| std::fs::read_to_string(f).unwrap()).collect();
    assert_eq!(all.len(), 2, "the second went on in its own file");
    for (mine, other) in [("to the left", "to the right"), ("to the right", "to the left")] {
        assert!(all.iter().any(|s| s.contains("base") && s.contains(mine) && !s.contains(other)), "{mine}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_line_costs_the_conversation_only_that_line() {
    let e = env();
    let api = MockApi::start(["one", "two", "three"].map(MockTurn::text).to_vec()).await;
    end(start(&e, &api, &["-p", "first question"])).await;
    end(start(&e, &api, &["-p", "second question", "-c"])).await;
    let file = sessions(&e).remove(0);
    let text = std::fs::read(&file).unwrap();
    let mut lines: Vec<Vec<u8>> = text.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect();
    let at = lines.iter().position(|l| String::from_utf8_lossy(l).contains("\"text\":\"one\"")).unwrap();
    lines[at] = b"{\"type\":\"assist\xff\xfe\0\0".to_vec();
    std::fs::write(&file, lines.join(&b'\n')).unwrap();
    let (code, _, err) = end(start(&e, &api, &["-p", "third question", "-c"])).await;
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("1 damaged line"), "{err}");
    let sent = api.requests().last().unwrap()["messages"].to_string();
    for kept in ["first question", "second question", "two", "third question"] {
        assert!(sent.contains(kept), "{kept} is still there: {sent}");
    }
}

/// A bad byte in an entry's id leaves a line that reads well and a chain that is cut.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_byte_in_an_id_keeps_what_was_said_before() {
    let e = env();
    let api = MockApi::start(["one", "two", "three"].map(MockTurn::text).to_vec()).await;
    end(start(&e, &api, &["-p", "first question"])).await;
    end(start(&e, &api, &["-p", "second question", "-c"])).await;
    let file = sessions(&e).remove(0);
    let mut text = std::fs::read(&file).unwrap();
    let line = String::from_utf8_lossy(&text).find("second question").unwrap();
    let start_of_line = text[..line].iter().rposition(|b| *b == b'\n').unwrap() + 1;
    let id = String::from_utf8_lossy(&text[start_of_line..]).find("\"parentUuid\":\"").unwrap();
    text[start_of_line + id + 16] = 0xff;
    std::fs::write(&file, text).unwrap();
    let (code, _, err) = end(start(&e, &api, &["-p", "third question", "-c"])).await;
    assert!(code == 0 && err.contains("1 damaged line"), "{code} {err}");
    let sent = api.requests().last().unwrap()["messages"].to_string();
    assert!(sent.contains("first question") && sent.contains("second question"), "{sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_and_sessions_made_at_once_are_all_kept() {
    let e = env();
    let api = MockApi::start((0..12).map(|_| MockTurn::text("ok")).collect()).await;
    let edits: Vec<_> = (0..16)
        .map(|i| {
            let rule = format!("Bash(tool{i}:*)");
            tokio::spawn(end(start(&e, &api, &["config", "add", "permissions.allow", &rule])))
        })
        .collect();
    for r in edits {
        assert_eq!(r.await.unwrap().0, 0);
    }
    let v: Value = serde_json::from_slice(&std::fs::read(e.home.join(".kodact/settings.json")).unwrap()).unwrap();
    assert_eq!(v["permissions"]["allow"].as_array().unwrap().len(), 16, "{v}");

    let runs: Vec<_> = (0..12).map(|_| tokio::spawn(end(start(&e, &api, &["-p", "hello"])))).collect();
    for r in runs {
        let (code, _, err) = r.await.unwrap();
        assert!(code == 0 && !err.contains("not being saved"), "{err}");
    }
    assert_eq!(sessions(&e).len(), 12);
}

/// A deny rule written as text instead of a list was ignored, and so was a whole file saved by
/// an editor that marks its encoding.
#[tokio::test(flavor = "multi_thread")]
async fn a_deny_rule_given_as_text_counts_and_a_wrong_type_is_said() {
    let e = env();
    let settings = json!({"permissions": {"deny": "Bash(touch:*)", "allow": {"a": 1}}, "env": ["A"]});
    std::fs::write(e.home.join(".kodact/settings.json"), format!("\u{feff}{settings}")).unwrap();
    let api =
        MockApi::start(vec![MockTurn::tool("Bash", json!({"command": "touch made"})), MockTurn::text("ok")]).await;
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--dangerously-skip-permissions"])).await;
    assert!(!e.cwd.join("made").exists(), "denied: {err}");
    assert!(err.contains("permissions.allow must be a list") && err.contains("env must be an object"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forbidding_flag_with_a_slip_stops_the_run() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, _, err) = end(start(&e, &api, &["-p", "go", "--disallowedTools", "Bash(rm"])).await;
    assert!(code != 0 && err.contains("missing closing parenthesis"), "{code} {err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn slips_in_flags_are_said_before_they_cost_anything() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--disallowedTools", "Bsah(rm:*)"])).await;
    assert!(err.contains("Did you mean Bash?"), "{err}");
    let asked = api.requests().len();
    let schema = r#"{"type":"object","properties":{"n":{"type":"int"}}}"#;
    let (code, _, err) = end(start(&e, &api, &["-p", "go", "--json-schema", schema])).await;
    assert!(code == 2 && err.contains("properties.n has type \"int\""), "{code} {err}");
    let (code, _, err) = end(start(&e, &api, &["-p", "go", "--max-turns", "-1"])).await;
    assert!(code == 2 && err.contains("invalid value '-1' for '--max-turns"), "{code} {err}");
    assert_eq!(api.requests().len(), asked, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_folder_is_gone_says_how_to_go_on() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok"), MockTurn::text("again")]).await;
    end(start(&e, &api, &["-p", "hello"])).await;
    let id = sessions(&e)[0].file_stem().unwrap().to_string_lossy().into_owned();
    let other = Env { cwd: e.home.join("other"), home: e.home.clone(), _dir: tempfile::tempdir().unwrap() };
    std::fs::create_dir(&other.cwd).unwrap();
    std::fs::rename(&e.cwd, e.home.join("moved")).unwrap();
    let (_, _, err) = end(start(&other, &api, &["-p", "go", "--resume", &id])).await;
    assert!(err.contains("which is gone: add --fork-session"), "{err}");
    let (code, _, err) = end(start(&other, &api, &["-p", "go", "--resume", &id, "--fork-session"])).await;
    assert_eq!(code, 0, "{err}");
}

/// A worktree of a trusted repository is that repository; a folder that only claims to be isn't.
#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_is_trusted_with_its_repository() {
    let e = env();
    let sh = |line: &str| {
        let ok = std::process::Command::new("sh").args(["-ec", line]).current_dir(&e.cwd).status().unwrap();
        assert!(ok.success(), "{line}");
    };
    sh("git init -q; mkdir .kodact; echo '{\"permissions\":{\"allow\":[\"Bash(touch:*)\"]}}' > .kodact/settings.json
        git add -A; git -c user.name=a -c user.email=a@b.c commit -qm one; git worktree add -q ../tree
        mkdir ../claims; cp -r .kodact ../tree/.git ../claims/");
    let turns = || vec![MockTurn::tool("Bash", json!({"command": "touch made"})), MockTurn::text("ok")];
    assert_eq!(end(start(&e, &MockApi::start(vec![]).await, &["trust"])).await.0, 0);
    for (dir, trusted) in [("tree", true), ("claims", false)] {
        let there = Env { cwd: e.cwd.with_file_name(dir), home: e.home.clone(), _dir: tempfile::tempdir().unwrap() };
        let api = MockApi::start(turns()).await;
        let mut c = start(&there, &api, &["-p", "go"]);
        c.env("KODACT_TRUST_FOLDER", "0");
        let (_, _, err) = end(c).await;
        assert_eq!(there.cwd.join("made").exists(), trusted, "{dir}: {err}");
    }
}

/// Each was saved with success, and then stopped later runs or never held.
#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_could_not_work_is_refused() {
    let e = env();
    let api = MockApi::start(vec![]).await;
    let file = e.home.join(".kodact/settings.json");
    let before = std::fs::read_to_string(&file).ok();
    for (verb, key, value) in [
        ("set", "model", "5"),
        ("set", "permissions", "all"),
        ("set", "hooks", "x"),
        ("set", "permissions.defaultMode", "yolo"),
        ("set", "autoCompactEnabled", "maybe"),
        ("set", "a..b", "1"),
        ("add", "permissions.allow", "Bash(rm"),
    ] {
        let (code, out, err) = end(start(&e, &api, &["config", verb, key, value])).await;
        assert!(code != 0 && !err.is_empty(), "{key} {value}: {out}{err}");
        assert_eq!(std::fs::read_to_string(&file).ok(), before, "{key} {value}");
    }
    for (verb, key, value) in [
        ("set", "model", "some-model"),
        ("set", "permissions.defaultMode", "acceptEdits"),
        ("set", "autoCompactWindow", "200000"),
        ("set", "env.PORT", "\"80\""),
        ("add", "permissions.deny", "mcp__github"),
    ] {
        let (code, _, err) = end(start(&e, &api, &["config", verb, key, value])).await;
        assert!(code == 0 && err.is_empty(), "{key} {value}: {err}");
    }
    let (code, _, err) = end(start(&e, &api, &["config", "add", "permissions.deny", "Bsah(rm:*)"])).await;
    assert!(code == 0 && err.contains("Did you mean Bash?"), "{err}");
    // One written by hand: the run that stops names the setting.
    std::fs::write(&file, r#"{"permissions":{"defaultMode":"yolo"}}"#).unwrap();
    let (_, _, err) = end(start(&e, &api, &["-p", "go"])).await;
    assert!(err.contains("permissions.defaultMode"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_misnamed_in_tools_is_said() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok"), MockTurn::text("ok")]).await;
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--tools", "bash"])).await;
    assert!(err.contains("Did you mean Bash?"), "{err}");
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--tools", "Bash,Read"])).await;
    assert!(!err.contains("--tools"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_past_the_time_limit_ends_at_it() {
    let e = env();
    let turn = MockTurn::tool("CronCreate", json!({"cron": "0 0 1 1 *", "prompt": "later", "recurring": false}));
    let api = MockApi::start(vec![turn, MockTurn::text("planned")]).await;
    let began = std::time::Instant::now();
    let args = ["-p", "/loop 1h check the build", "--max-time", "10", "--dangerously-skip-permissions"];
    let (code, out, err) = end(start(&e, &api, &args)).await;
    assert!(code != 0 && err.contains("--max-time"), "{code} {out}{err}");
    assert!(began.elapsed() < Duration::from_secs(12));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_is_shown_renamed_and_copied_by_its_name() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("the reply")]).await;
    assert_eq!(end(start(&e, &api, &["-p", "hello", "--name", "my work"])).await.0, 0);
    let (code, out, err) = end(start(&e, &api, &["sessions", "show", "my work"])).await;
    assert!(code == 0 && out.contains("the reply"), "{out}{err}");
    assert_eq!(end(start(&e, &api, &["sessions", "fork", "My Work"])).await.0, 0);
    assert_eq!(sessions(&e).len(), 2);
    assert_eq!(end(start(&e, &api, &["sessions", "rename", "my work", "done"])).await.0, 0);
    let (code, _, err) = end(start(&e, &api, &["sessions", "show", "no such"])).await;
    assert!(code != 0 && err.contains("kodact sessions list"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_without_a_terminal_says_what_to_do() {
    let e = env();
    let (code, _, err) = end(start(&e, &MockApi::start(vec![]).await, &["setup"])).await;
    assert!(code == 2 && err.contains("at a terminal") && err.contains("KODACT_API_KEY"), "{code} {err}");
}

/// A misspelled setting did nothing, and nothing said so; `Task` was called a tool that doesn't exist.
#[tokio::test(flavor = "multi_thread")]
async fn a_misspelled_setting_is_said_and_a_task_rule_is_not() {
    let e = env();
    let api = MockApi::start(vec![MockTurn::text("ok"), MockTurn::text("ok"), MockTurn::text("ok")]).await;
    let (code, _, err) = end(start(&e, &api, &["config", "add", "permisions.deny", "Read"])).await;
    assert!(code == 0 && err.contains("no setting permisions") && err.contains("mean permissions?"), "{err}");
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--disallowedTools", "Task(Explore)"])).await;
    assert!(err.contains("Did you mean permissions?") && !err.contains("the tool Task"), "{err}");
    let (_, out, _) = end(start(&e, &api, &["doctor"])).await;
    assert!(out.contains("Did you mean permissions?"), "{out}");
    let (code, _, err) = end(start(&e, &api, &["config", "set", "cleanupPeriodDays", "9"])).await;
    assert!(code == 0 && err.contains("KodAct has no setting cleanupPeriodDays"), "{err}");
}

/// `app/[slug]` is a folder's name; the search tools read it as one letter of "slug".
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_in_brackets_is_found_by_its_name() {
    let e = env();
    for d in ["app/[slug]", "app/s"] {
        std::fs::create_dir_all(e.cwd.join(d)).unwrap();
        std::fs::write(e.cwd.join(d).join("page.tsx"), "needle").unwrap();
    }
    let api = MockApi::start(vec![
        MockTurn::tool("Glob", json!({"pattern": "app/[slug]/*"})),
        MockTurn::tool("Grep", json!({"pattern": "needle", "glob": "app/[slug]/*.tsx"})),
        MockTurn::text("ok"),
    ])
    .await;
    end(start(&e, &api, &["-p", "go"])).await;
    let sent = api.requests().last().unwrap().to_string();
    assert_eq!(sent.matches("/app/[slug]/page.tsx").count(), 2, "{sent}");
}

/// In a subfolder, the repository's `.claude/commands` were found and its `.kodact/commands` not;
/// `/REVIEW` ran the bundled skill instead of the project's `review.md`; `(@f)` and `@f#L2`
/// attached nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_subfolder_has_the_repositorys_commands_and_mentions_take_lines() {
    let e = env();
    let sub = e.cwd.join("packages/web");
    std::fs::create_dir_all(&sub).unwrap();
    for (f, text) in [
        (".git/HEAD", "ref: refs/heads/main\n"),
        (".kodact/commands/hi.md", "FROMROOT"),
        (".kodact/commands/review.md", "OWNREVIEW"),
        (".kodact/skills/sk/SKILL.md", "---\nname: sk\ndescription: d\n---\nROOTSKILL"),
        (".kodact/agents/ag.md", "---\nname: ag\ndescription: ROOTAGENT\n---\nx"),
        ("packages/web/f.txt", "one\ntwo\nthree\n"),
    ] {
        std::fs::create_dir_all(e.cwd.join(f).parent().unwrap()).unwrap();
        std::fs::write(e.cwd.join(f), text).unwrap();
    }
    for (prompt, has, not) in [
        ("/hi", "FROMROOT", "one"),
        ("/REVIEW", "OWNREVIEW", "one"),
        ("/sk", "ROOTSKILL", "one"),
        ("look", "ROOTAGENT", "one\\n"),
        ("see (@f.txt)", "one\\ntwo", "\\ttwo"),
        ("see @f.txt#L2", "\\ttwo", "three"),
        ("see @gone.txt", "there is no such file", "one\\n"),
    ] {
        let api = MockApi::start(vec![MockTurn::text("ok")]).await;
        let mut c = start(&e, &api, &["-p", prompt]);
        c.current_dir(&sub);
        let (code, _, err) = end(c).await;
        assert_eq!(code, 0, "{prompt}: {err}");
        let sent = api.requests()[0].to_string();
        assert!(sent.contains(has), "{prompt}: {sent}");
        let messages = api.requests()[0]["messages"].to_string();
        assert!(!messages.contains(not), "{prompt}: {messages}");
    }
}

/// `tools: Bash(ls:*)` left an agent with no tool at all, and a misspelled tool said nothing.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_gets_the_part_of_a_tool_its_file_names() {
    let e = env();
    let dir = e.cwd.join(".kodact/agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("b.md"), "---\nname: b\ndescription: d\ntools: Bash(ls:*), Raed\n---\nAGENT").unwrap();
    std::fs::write(dir.join("none.md"), "---\nname: none\ndescription: d\ntools: Zzzzzzzz\n---\nx").unwrap();
    let calls = |c: &str| MockTurn::tool("Bash", json!({"command": c}));
    for args in [
        &["-p", "go", "--dangerously-skip-permissions"][..],
        &["-p", "go", "--dangerously-skip-permissions", "--agent", "b"],
    ] {
        let main = args.contains(&"--agent");
        let mut turns = vec![calls("ls"), calls("touch made"), MockTurn::text("report")];
        if !main {
            turns.insert(0, MockTurn::tool("Task", json!({"description": "d", "prompt": "p", "subagent_type": "b"})));
            turns.push(MockTurn::text("ok"));
        }
        let api = MockApi::start(turns).await;
        let (_, _, err) = end(start(&e, &api, args)).await;
        assert!(err.contains("agent b names the tool Raed") && err.contains("mean Read?"), "{err}");
        assert!(err.contains("agent none has no tools: there is no Zzzzzzzz"), "{err}");
        let sent = api.requests()[if main { 2 } else { 3 }].to_string();
        assert!(sent.contains("gives it only Bash(ls:*)"), "{sent}");
        assert!(!e.cwd.join("made").exists());
    }
}
