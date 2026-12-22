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
