//! `kodact skill`, `kodact plugin` and `kodact mcp search/install`, end to end: installed from
//! local git repositories (over `file://`, as from a remote) and a stand-in MCP registry, then
//! loaded by a session.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use kodact_api::MockTurn;
use kodact_test_host::{command, kodact_bin, MockApi};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    cwd: PathBuf,
    home: PathBuf,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (cwd, home) = (root.join("project"), root.join("home"));
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    Env { _dir: dir, root, cwd, home }
}

async fn kodact_with(e: &Env, api: &str, args: &[&str], vars: &[(&str, &str)]) -> (i32, String, String) {
    let mut c = command(&kodact_bin(), &e.cwd, &e.home, api, args);
    for (k, v) in vars {
        c.env(k, v);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let out = tokio::time::timeout(Duration::from_secs(60), c.output()).await.unwrap().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

async fn kodact(e: &Env, args: &[&str]) -> (i32, String, String) {
    kodact_with(e, "http://unused", args, &[]).await
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn skill_md(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nSteps for {name}.\n")
}

/// A git repository made of `files`, committed; its `file://` URL.
fn repo(root: &Path, name: &str, files: &[(&str, &str)]) -> (PathBuf, String) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet", "--initial-branch=main"]);
    for (path, text) in files {
        write(&dir.join(path), text);
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "--quiet", "-m", "first"]);
    let url = format!("file://{}", dir.display());
    (dir, url)
}

fn exists(p: PathBuf) -> bool {
    p.exists()
}

/// The skills a session offers the model, read from its first request.
async fn offered(e: &Env) -> String {
    let api = MockApi::start(vec![MockTurn::text("ok")]).await;
    let (code, _, err) = kodact_with(e, &api.url, &["-p", "hello"], &[]).await;
    assert_eq!(code, 0, "{err}");
    api.requests()[0].to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_skill_from_a_repository_is_reviewed_installed_used_updated_and_removed() {
    let e = env();
    let (dir, url) = repo(
        &e.root,
        "skills-repo",
        &[
            ("skills/tidy-notes/SKILL.md", &skill_md("tidy-notes", "Tidy a notes file into sections")),
            ("skills/tidy-notes/scripts/sort.py", "print('sorted')\n"),
            ("skills/release-check/SKILL.md", &skill_md("release-check", "Check a release before tagging")),
            ("README.md", "two skills\n"),
        ],
    );
    let skills = e.home.join(".kodact/skills");

    // Two skills and none named: nothing is installed, and both are listed.
    let (code, _, err) = kodact(&e, &["skill", "add", &url, "--yes"]).await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("tidy-notes") && err.contains("release-check") && err.contains("--skill"), "{err}");
    assert!(!exists(skills.clone()));

    // Without a terminal to ask on and without --yes: shown, not installed.
    let (code, out, err) = kodact(&e, &["skill", "add", &url, "--skill", "tidy-notes"]).await;
    assert_eq!(code, 2, "{err}");
    assert!(out.contains("tidy-notes - Tidy a notes file into sections"), "{out}");
    assert!(out.contains("scripts (they can run on your machine): scripts/sort.py"), "{out}");
    assert!(err.contains("--yes"), "{err}");
    assert!(!exists(skills.join("tidy-notes")));

    // Installed, with where it came from.
    let (code, out, err) = kodact(&e, &["skill", "add", &url, "--skill", "tidy-notes", "--yes"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Installed skill tidy-notes (user)"), "{out}");
    assert!(skills.join("tidy-notes/scripts/sort.py").is_file());
    assert!(!exists(skills.join("release-check")), "only the skill asked for");
    let rec: Value =
        serde_json::from_str(&std::fs::read_to_string(skills.join("tidy-notes/.kodact-source.json")).unwrap()).unwrap();
    assert_eq!(rec["url"], json!(url));
    assert_eq!(rec["path"], json!("skills/tidy-notes"));
    assert_eq!(rec["commit"], json!(git(&dir, &["rev-parse", "HEAD"])));

    // A session offers it to the model.
    let sent = offered(&e).await;
    assert!(sent.contains("tidy-notes") && sent.contains("Tidy a notes file"), "the skill reaches the model");
    assert!(!sent.contains("release-check"));

    // Adding it again doesn't overwrite it.
    let (code, _, err) = kodact(&e, &["skill", "add", &url, "--skill", "tidy-notes", "--yes"]).await;
    assert_eq!(code, 2);
    assert!(err.contains("already") && err.contains("kodact skill update tidy-notes"), "{err}");

    let (code, out, _) = kodact(&e, &["skill", "list"]).await;
    assert_eq!(code, 0);
    assert!(out.contains(&format!("tidy-notes (user) - {url} at ")), "{out}");

    // Nothing new upstream: up to date.
    let (code, out, err) = kodact(&e, &["skill", "update"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("tidy-notes (user) is up to date"), "{out}");

    // A new commit: the change is shown, and only applied with a yes.
    write(&dir.join("skills/tidy-notes/SKILL.md"), &skill_md("tidy-notes", "Tidy notes, now with dates"));
    write(&dir.join("skills/tidy-notes/scripts/dates.sh"), "date\n");
    git(&dir, &["commit", "--quiet", "-am", "dates"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "--quiet", "-m", "script"]);
    let (code, out, err) = kodact(&e, &["skill", "update", "tidy-notes"]).await;
    assert_eq!(code, 2, "{err}");
    assert!(out.contains("+scripts/dates.sh") && out.contains("SKILL.md"), "{out}");
    assert!(!std::fs::read_to_string(skills.join("tidy-notes/SKILL.md")).unwrap().contains("dates"));
    let (code, out, err) = kodact(&e, &["skill", "update", "tidy-notes", "--yes"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Updated skill tidy-notes"), "{out}");
    assert!(std::fs::read_to_string(skills.join("tidy-notes/SKILL.md")).unwrap().contains("with dates"));
    assert!(skills.join("tidy-notes/scripts/dates.sh").is_file());

    // A skill made by hand isn't removed without --force; an installed one is.
    write(&skills.join("mine/SKILL.md"), &skill_md("mine", "My own"));
    let (code, _, err) = kodact(&e, &["skill", "remove", "mine"]).await;
    assert_eq!(code, 2, "{err}");
    assert!(skills.join("mine/SKILL.md").is_file());
    let (code, out, err) = kodact(&e, &["skill", "remove", "tidy-notes"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Removed skill tidy-notes"), "{out}");
    assert!(!exists(skills.join("tidy-notes")));

    // A folder of a repository, into the project.
    let (code, _, err) = kodact(
        &e,
        &["skill", "add", &dir.join("skills/release-check").display().to_string(), "-s", "project", "--yes"],
    )
    .await;
    assert_eq!(code, 0, "{err}");
    assert!(e.cwd.join(".kodact/skills/release-check/SKILL.md").is_file());
    assert!(offered(&e).await.contains("release-check"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_marketplace_plugin_is_installed_with_only_what_its_entry_lists() {
    let e = env();
    // A plugin of its own elsewhere, with a hook and an MCP server.
    let (_, tools_url) = repo(
        &e.root,
        "tools-plugin",
        &[
            (".claude-plugin/plugin.json", r#"{"name": "lint-kit", "description": "Lint helpers"}"#),
            ("commands/lint.md", "Run the linter on $ARGUMENTS\n"),
            (
                "hooks/hooks.json",
                r#"{"hooks": {"PostToolUse": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "true"}]}]}}"#,
            ),
            (".mcp.json", r#"{"mcpServers": {"lint-server": {"command": "lint-mcp", "args": ["--stdio"]}}}"#),
        ],
    );
    let market = json!({
        "name": "team-market",
        "plugins": [
            {"name": "doc-kit", "description": "Document skills", "source": "./", "strict": false,
             "skills": ["./skills/report-writer"]},
            {"name": "lint-kit", "description": "Lint helpers", "source": {"source": "url", "url": tools_url}},
        ]
    });
    let (_, url) = repo(
        &e.root,
        "market",
        &[
            (".claude-plugin/marketplace.json", &market.to_string()),
            ("skills/report-writer/SKILL.md", &skill_md("report-writer", "Write a weekly report")),
            ("skills/unlisted/SKILL.md", &skill_md("unlisted", "Not in doc-kit")),
        ],
    );

    let (code, _, err) = kodact(&e, &["plugin", "add", &url, "--yes"]).await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("doc-kit") && err.contains("lint-kit") && err.contains("--plugin"), "{err}");

    let (code, out, err) = kodact(&e, &["plugin", "add", &url, "--plugin", "doc-kit", "--plugin", "lint-kit"]).await;
    assert_eq!(code, 2, "no terminal, no --yes: {err}");
    assert!(out.contains("skills: report-writer") && !out.contains("unlisted"), "{out}");
    assert!(out.contains("hook (runs on its own): on PostToolUse, true"), "{out}");
    assert!(out.contains("MCP server: lint-server, runs lint-mcp --stdio"), "{out}");
    let plugins = e.home.join(".kodact/plugins");
    assert!(!exists(plugins.clone()));

    let (code, out, err) =
        kodact(&e, &["plugin", "add", &url, "--plugin", "doc-kit", "--plugin", "lint-kit", "--yes"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Installed plugin doc-kit") && out.contains("Installed plugin lint-kit"), "{out}");
    assert!(plugins.join("doc-kit/skills/report-writer/SKILL.md").is_file());
    assert!(!exists(plugins.join("doc-kit/skills/unlisted")), "only the skills its entry lists");
    assert!(plugins.join("lint-kit/commands/lint.md").is_file());
    let settings: Value =
        serde_json::from_str(&std::fs::read_to_string(e.home.join(".kodact/settings.json")).unwrap()).unwrap();
    assert_eq!(settings["pluginDirs"].as_array().map(Vec::len), Some(2), "{settings}");

    // A session loads the plugin's skill under the plugin's name.
    let sent = offered(&e).await;
    assert!(sent.contains("doc-kit:report-writer"), "the plugin's skill reaches the model");
    assert!(!sent.contains("unlisted"));

    let (code, out, _) = kodact(&e, &["plugin", "list"]).await;
    assert_eq!(code, 0);
    assert!(out.contains("doc-kit (user)") && out.contains("lint-kit (user)"), "{out}");
    let (code, out, err) = kodact(&e, &["plugin", "update"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("doc-kit (user) is up to date") && out.contains("lint-kit (user) is up to date"), "{out}");

    let (code, _, err) = kodact(&e, &["plugin", "remove", "doc-kit"]).await;
    assert_eq!(code, 0, "{err}");
    assert!(!exists(plugins.join("doc-kit")));
    let settings: Value =
        serde_json::from_str(&std::fs::read_to_string(e.home.join(".kodact/settings.json")).unwrap()).unwrap();
    assert_eq!(settings["pluginDirs"].as_array().map(Vec::len), Some(1), "its plugin folder left the settings");
    assert!(!offered(&e).await.contains("report-writer"));
}

/// A stand-in MCP registry: answers every request with `body`, and keeps the request lines.
async fn registry(body: Value) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let mut buf = vec![0u8; 8192];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or_default().to_string();
            log.lock().unwrap().push(head);
            let text = body.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = sock.write_all(reply.as_bytes()).await;
        }
    });
    (url, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_mcp_server_from_the_registry_is_added_without_secrets_in_the_file() {
    let e = env();
    let servers = json!({"servers": [
        {"server": {
            "name": "io.example/notes", "version": "1.2.0", "description": "Notes over MCP",
            "packages": [{"registryType": "npm", "identifier": "@example/notes-mcp", "version": "1.2.0",
                "transport": {"type": "stdio"},
                "environmentVariables": [
                    {"name": "NOTES_TOKEN", "isRequired": true, "isSecret": true, "description": "API token"},
                    {"name": "NOTES_REGION", "description": "optional region"}
                ],
                "packageArguments": [{"type": "named", "name": "--workspace", "value": "{workspace}",
                    "variables": {"workspace": {"isRequired": true, "description": "workspace id"}}}]}]
        }},
        {"server": {
            "name": "io.example/notes-hosted", "version": "2.0.0", "description": "Hosted notes",
            "remotes": [{"type": "streamable-http", "url": "https://notes.example.com/mcp",
                "headers": [{"name": "X-Api-Key", "isRequired": true, "isSecret": true}]}]
        }}
    ]});
    let (reg, seen) = registry(servers).await;
    let with_reg = [("KODACT_MCP_REGISTRY_URL", reg.as_str())];

    let (code, out, err) = kodact_with(&e, "http://unused", &["mcp", "search", "notes"], &with_reg).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("io.example/notes 1.2.0") && out.contains("npm @example/notes-mcp"), "{out}");
    assert!(out.contains("io.example/notes-hosted") && out.contains("hosted (streamable-http)"), "{out}");
    assert!(seen.lock().unwrap()[0].contains("/v0/servers?search=notes&version=latest"), "{:?}", seen.lock().unwrap());

    // Shown, then only saved with a yes.
    let args = ["mcp", "install", "io.example/notes", "-e", "workspace=team-7"];
    let (code, out, err) = kodact_with(&e, "http://unused", &args, &with_reg).await;
    assert_eq!(code, 2, "{err}");
    assert!(out.contains("runs on your machine: npx -y @example/notes-mcp@1.2.0 --workspace team-7"), "{out}");
    assert!(out.contains("needs NOTES_TOKEN from your environment: API token"), "{out}");
    let local = e.cwd.join(".kodact/settings.local.json");
    assert!(!local.exists());

    let (code, out, err) = kodact_with(&e, "http://unused", &[&args[..], &["--yes"]].concat(), &with_reg).await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Added MCP server notes (stdio) in local scope"), "{out}");
    assert!(out.contains("set NOTES_TOKEN in your environment"), "{out}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&local).unwrap()).unwrap();
    assert_eq!(saved["mcpServers"]["notes"]["command"], json!("npx"));
    assert_eq!(
        saved["mcpServers"]["notes"]["args"],
        json!(["-y", "@example/notes-mcp@1.2.0", "--workspace", "team-7"])
    );
    assert_eq!(
        saved["mcpServers"]["notes"]["env"],
        json!({"NOTES_TOKEN": "${NOTES_TOKEN}"}),
        "read from the environment"
    );

    // A hosted server: its required header comes from the environment too.
    let (code, _, err) = kodact_with(
        &e,
        "http://unused",
        &["mcp", "install", "io.example/notes-hosted", "-s", "user", "--yes"],
        &with_reg,
    )
    .await;
    assert_eq!(code, 0, "{err}");
    let user: Value =
        serde_json::from_str(&std::fs::read_to_string(e.home.join(".kodact/settings.json")).unwrap()).unwrap();
    assert_eq!(user["mcpServers"]["notes-hosted"]["url"], json!("https://notes.example.com/mcp"));
    assert_eq!(user["mcpServers"]["notes-hosted"]["headers"], json!({"X-Api-Key": "${X_API_KEY}"}));

    // A name that isn't exact: nothing saved, close names offered.
    let (code, _, err) = kodact_with(&e, "http://unused", &["mcp", "install", "notes", "--yes"], &with_reg).await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("io.example/notes"), "{err}");
}

/// `kodact skill remove ../../project --force` deleted the project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_takes_a_name_never_a_path() {
    let e = env();
    write(&e.cwd.join("work.txt"), "mine");
    write(&e.home.join(".kodact/skills/by-hand/SKILL.md"), &skill_md("by-hand", "Mine"));
    write(&e.home.join(".kodact/plugins/x/plugin.json"), "{}");
    let project = e.cwd.to_string_lossy().into_owned();
    for kind in ["skill", "plugin"] {
        for name in [project.as_str(), "..", ".", "", "../skills", "by-hand/../../skills", "by-hand/"] {
            let (code, _, err) = kodact(&e, &[kind, "remove", name, "--force"]).await;
            assert!(
                code == 2 && err.contains(&format!("is not the name of a {kind}")),
                "{kind} {name:?}: {code} {err}"
            );
        }
    }
    assert!(exists(e.cwd.join("work.txt")) && exists(e.home.join(".kodact/skills/by-hand/SKILL.md")));
    let (code, _, err) = kodact(&e, &["skill", "remove", "by-hand", "--force"]).await;
    assert!(code == 0 && !exists(e.home.join(".kodact/skills/by-hand")), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_says_what_it_would_undo_and_keeps_it() {
    let e = env();
    let (dir, url) = repo(&e.root, "one", &[("tidy/SKILL.md", &skill_md("tidy", "Tidy")), ("tidy/a.txt", "one")]);
    assert_eq!(kodact(&e, &["skill", "add", &url, "--yes"]).await.0, 0);
    let mine = e.home.join(".kodact/skills/tidy/a.txt");
    write(&mine, "my own steps");
    write(&dir.join("tidy/a.txt"), "two");
    git(&dir, &["commit", "--quiet", "-am", "second"]);
    let (code, out, err) = kodact(&e, &["skill", "update", "--yes"]).await;
    assert!(code != 0 && out.contains("you changed, and the update replaces: a.txt"), "{code} {out}{err}");
    assert!(err.contains("--force"), "{err}");
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "my own steps");
    let (code, _, err) = kodact(&e, &["skill", "update", "--force"]).await;
    assert_eq!((code, std::fs::read_to_string(&mine).unwrap().as_str()), (0, "two"), "{err}");
}
