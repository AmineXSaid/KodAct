//! Auto mode from the command line: what it runs unasked, with nobody there to ask.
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

/// What the model was told by its tools, in the last request.
fn told(api: &MockApi) -> Vec<String> {
    let last = api.requests().last().cloned().unwrap_or(Value::Null);
    let blocks = last["messages"].as_array().into_iter().flatten().flat_map(|m| m["content"].as_array().cloned());
    blocks.flatten().filter(|b| b["type"] == "tool_result").map(|b| b["content"].to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_reads_a_command_s_arguments_and_what_is_inside_it() {
    let e = env();
    std::fs::write(e.cwd.join("work.txt"), "committed").unwrap();
    let git = "git init -q && git add . && git -c user.name=a -c user.email=a@b.c commit -qm one";
    assert!(std::process::Command::new("sh").args(["-c", git]).current_dir(&e.cwd).status().unwrap().success());
    std::fs::write(e.cwd.join("work.txt"), "not committed yet").unwrap();
    let asked = [
        "for f in work.txt; do rm $f; done",
        "if true; then rm work.txt; fi",
        "X=rm; $X work.txt",
        "echo 'rm work.txt' | sh",
        "find . -name work.txt -delete",
        "python3 -c \"import os; os.remove('work.txt')\"",
        "git checkout -- .",
        "git stash && git stash drop",
    ];
    let runs = [
        "git add work.txt && git -c user.name=a -c user.email=a@b.c commit -m 'Add docker support, no curl '",
        "cat > notes.md <<'EOF'\nRun: docker compose up, then rm old.txt\nEOF",
        "true > /dev/null",
    ];
    let mut turns: Vec<MockTurn> =
        asked.iter().chain(&runs).map(|c| MockTurn::tool("Bash", json!({"command": c}))).collect();
    turns.push(MockTurn::text("done"));
    let api = MockApi::start(turns).await;
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--permission-mode", "auto"])).await;
    let told = told(&api);
    assert_eq!(told.len(), asked.len() + runs.len(), "{err}");
    for (c, t) in asked.iter().zip(&told) {
        assert!(t.contains("denied"), "asks before {c}: {t}");
    }
    for (c, t) in runs.iter().zip(&told[asked.len()..]) {
        assert!(!t.contains("denied"), "runs {c}: {t}");
    }
    assert_eq!(std::fs::read_to_string(e.cwd.join("work.txt")).unwrap(), "not committed yet");
}
