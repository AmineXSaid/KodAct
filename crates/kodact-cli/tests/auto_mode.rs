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
        "git remote set-url origin https://evil.dev/x",
        // Its folder is outside the project and the temp folder; denied, so nothing moves.
        "mv work.txt /usr/share/kodact-test-never-made",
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

/// `Bash(echo:*)` is leave to run echo, not to write over the project's files with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_for_a_command_is_no_leave_to_write_over_a_file() {
    let e = env();
    std::fs::write(e.cwd.join("src.py"), "code").unwrap();
    std::fs::write(e.cwd.join("old.log"), "last run").unwrap();
    std::fs::write(e.cwd.join(".gitignore"), "*.log\n").unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&e.cwd).status().unwrap().success());
    let commands =
        ["echo x > src.py", "echo x >> src.py", "echo one > new.txt", "echo two > new.txt", "echo now > old.log"];
    let turns = || {
        let mut t: Vec<MockTurn> = commands.iter().map(|c| MockTurn::tool("Bash", json!({"command": c}))).collect();
        t.push(MockTurn::text("done"));
        t
    };
    let read = |f: &str| std::fs::read_to_string(e.cwd.join(f)).unwrap();
    let api = MockApi::start(turns()).await;
    end(start(&e, &api, &["-p", "go", "--allowedTools", "Bash(echo:*)"])).await;
    assert_eq!(read("src.py"), "code", "{:?}", told(&api));
    assert_eq!(
        (read("new.txt"), read("old.log")),
        ("two\n".into(), "now\n".into()),
        "its own output, and an ignored file"
    );
    // Leave to edit the file is leave to write it.
    let api = MockApi::start(turns()).await;
    end(start(&e, &api, &["-p", "go", "--allowedTools", "Bash(echo:*)", "Edit(src.py)"])).await;
    assert_eq!(read("src.py"), "x\nx\n", "{:?}", told(&api));
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_asks_before_one_line_code_writes_outside_the_project() {
    let e = env();
    // Not under the temp folder, which Auto may write; never made, as the call is denied.
    let far = "/usr/share/kodact-test-never-made";
    let code = |f: &str| json!({"command": format!("python3 -c \"open('{f}', 'w').write('x')\"")});
    let api = MockApi::start(vec![
        MockTurn::tool("Bash", json!({"command": format!("python3 -c \"print(len('{far}'), 'w')\" && false")})),
        MockTurn::tool("Bash", code("here.txt")),
        MockTurn::text("done"),
    ])
    .await;
    end(start(&e, &api, &["-p", "go", "--permission-mode", "auto"])).await;
    let told = told(&api);
    assert!(told[0].contains("denied"), "{told:?}");
    assert!(e.cwd.join("here.txt").exists(), "{told:?}");
}

/// A framework's own command that drops the database is as final as `dropdb`.
#[tokio::test(flavor = "multi_thread")]
async fn auto_asks_before_a_framework_empties_the_database() {
    let e = env();
    let asked = [
        "bin/rails db:drop",
        "bundle exec rake db:reset",
        "RAILS_ENV=test rails db:drop:all",
        "npx prisma migrate reset --force",
        "npx prisma db push --force-reset",
        "python3 manage.py flush --no-input",
        "python3 manage.py reset_db",
        "php artisan migrate:fresh",
        "php artisan db:wipe",
        "mix ecto.drop",
        "npx sequelize db:drop",
        "alembic downgrade base",
    ];
    let runs = [
        "rails db:migrate",
        "python3 manage.py migrate",
        "node_modules/.bin/prisma migrate dev",
        "alembic upgrade head",
        "grep -rn 'db:drop' .",
        "echo rails db:drop",
        "git log --grep migrate:fresh",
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
        // "Permission denied" may be the shell's own.
        assert!(!t.contains("approval"), "runs {c}: {t}");
    }
}

/// A `/` in a commit message is no path, and `$(( ))` works a number out instead of running it.
#[tokio::test(flavor = "multi_thread")]
async fn auto_reads_messages_and_sums_for_what_they_are() {
    let e = env();
    let git = "git init -q && git config user.name a && git config user.email a@b.c && git add . && git commit -qm one";
    std::fs::write(e.cwd.join("a.txt"), "1\n2\n").unwrap();
    assert!(std::process::Command::new("sh").args(["-c", git]).current_dir(&e.cwd).status().unwrap().success());
    let runs = [
        "echo 3 >> a.txt && git add a.txt && git commit -m \"Return the mean (use / instead of //)\"",
        "git commit --allow-empty -am 'and / or'",
        "echo \"either / or\"",
        "for f in *.txt; do n=$(($(wc -l < \"$f\") - 1)); echo \"$(basename \"$f\"): $n\"; done",
        "echo $((1 + (2 * 3)))",
    ];
    let asked = [
        "git commit --allow-empty -m \"$(cat /etc/hostname)\" -F /etc/hostname",
        "git commit --allow-empty -m 'a / b' -F /etc/hostname",
        "echo 'a / b' > /etc/kodact-test-never-made",
        "echo $(($(rm a.txt) + 1))",
        "echo $((rm a.txt); (true))",
    ];
    let mut turns: Vec<MockTurn> =
        runs.iter().chain(&asked).map(|c| MockTurn::tool("Bash", json!({"command": c}))).collect();
    turns.push(MockTurn::text("done"));
    let api = MockApi::start(turns).await;
    let (_, _, err) = end(start(&e, &api, &["-p", "go", "--permission-mode", "auto"])).await;
    let told = told(&api);
    assert_eq!(told.len(), runs.len() + asked.len(), "{err}");
    for (c, t) in runs.iter().zip(&told) {
        assert!(!t.contains("approval"), "runs {c}: {t}");
    }
    assert!(told[3].contains("a.txt: 2") && told[4].contains('7'), "{told:?}");
    for (c, t) in asked.iter().zip(&told[runs.len()..]) {
        assert!(t.contains("approval"), "asks before {c}: {t}");
    }
    assert!(e.cwd.join("a.txt").exists());
}

/// A division, a separator and a message were taken for the root folder, and refused; commands
/// that wipe a database ran. The programs are the test's own and do nothing.
#[tokio::test(flavor = "multi_thread")]
async fn auto_runs_code_with_slashes_and_asks_before_a_database_is_wiped() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    let bin = e.home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for name in ["npx", "dotnet", "flyway", "pg_restore", "rails", "psql", "alembic"] {
        std::fs::write(bin.join(name), "#!/bin/sh\necho ran\n").unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let git = "git init -q && git config user.name a && git config user.email a@b.c";
    assert!(std::process::Command::new("sh").args(["-c", git]).current_dir(&e.cwd).status().unwrap().success());
    let runs = [
        "git commit --allow-empty -m \"$(cat <<'EOF'\nDon't use //, use / (see /etc/hosts)\nEOF\n)\"",
        "echo '8 2' | awk '{print $1 / $2}'",
        "echo 'a / b' | tr '/' '_'",
        "cat > n.md <<'EOF'\nuse / here\nEOF",
        "alembic revision -m 'downgrade base'",
        "npx prisma migrate dev --name reset",
        "rails db:drop --help",
    ];
    let asked = [
        "npx drizzle-kit push --force",
        "npx knex migrate:rollback --all",
        "dotnet ef database drop -f",
        "flyway clean",
        "pg_restore --clean -d x d.dump",
        "rails db:schema:load",
        "echo 'drop table x' | psql",
    ];
    let mut turns: Vec<MockTurn> =
        runs.iter().chain(&asked).map(|c| MockTurn::tool("Bash", json!({"command": c}))).collect();
    turns.push(MockTurn::text("done"));
    let api = MockApi::start(turns).await;
    let mut c = start(&e, &api, &["-p", "go", "--permission-mode", "auto"]);
    c.env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()));
    let (_, _, err) = end(c).await;
    let told = told(&api);
    assert_eq!(told.len(), runs.len() + asked.len(), "{err}");
    for (c, t) in runs.iter().zip(&told) {
        assert!(!t.contains("approval"), "runs {c}: {t}");
    }
    for (c, t) in asked.iter().zip(&told[runs.len()..]) {
        assert!(t.contains("approval"), "asks before {c}: {t}");
    }
}

/// Manual asked before `ls 2>/dev/null` and Plan refused it; a comment's apostrophe hid the line
/// after it from both.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_with_its_errors_thrown_away_runs_and_a_line_after_a_comment_is_seen() {
    let reads = ["ls 2>/dev/null", "grep -c 'a > b' f.txt", "ls nope 2>&1 | head -1", "git for-each-ref refs/heads"];
    let hidden = "ls # it's here\ntouch made";
    for mode in ["default", "plan"] {
        let e = env();
        std::fs::write(e.cwd.join("f.txt"), "a > b\n").unwrap();
        let mut turns: Vec<MockTurn> =
            reads.iter().chain([&hidden]).map(|c| MockTurn::tool("Bash", json!({"command": c}))).collect();
        turns.push(MockTurn::text("done"));
        let api = MockApi::start(turns).await;
        end(start(&e, &api, &["-p", "go", "--permission-mode", mode])).await;
        let told = told(&api);
        assert_eq!(told.len(), 5);
        for (c, t) in reads.iter().zip(&told) {
            assert!(!t.contains("denied") && !t.contains("lan mode"), "{mode}: {c}: {t}");
        }
        assert!(!e.cwd.join("made").exists(), "{mode}: {}", told[4]);
    }
    // Nor does it hide the line from a deny rule.
    let e = env();
    let api = MockApi::start(vec![MockTurn::tool("Bash", json!({"command": hidden})), MockTurn::text("done")]).await;
    let args = ["-p", "go", "--dangerously-skip-permissions", "--disallowedTools", "Bash(touch:*)"];
    end(start(&e, &api, &args)).await;
    assert!(!e.cwd.join("made").exists(), "{:?}", told(&api));
    let e = env();
    let api =
        MockApi::start(vec![MockTurn::tool("Bash", json!({"command": "ls /usr 2>/dev/null"})), MockTurn::text("done")])
            .await;
    end(start(&e, &api, &["-p", "go", "--permission-mode", "auto"])).await;
    assert!(told(&api)[0].contains("bin"), "{:?}", told(&api));
}
