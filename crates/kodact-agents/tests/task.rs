//! Sub-agents run in their own context and report back (docs/GOALS.md, pillar 1).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use kodact_agents::{builtin_agents, AgentRuntime, ChildSpec, ParentLink, TaskTool};
use kodact_api::{MockProvider, MockTurn};
use kodact_engine::{DenyPrompter, Engine, EngineConfig, EngineEvent, EngineParts, VecSink};
use kodact_hooks::{HookBase, HookRunner, HooksConfig};
use kodact_permissions::{PermissionMode, RuleSet};
use kodact_session::{FileHistory, SessionStore, Transcript};
use kodact_tools::{ToolContext, ToolRegistry};
use kodact_types::{ContentBlock, MessageContent, MessagesRequest};
use serde_json::json;

const SID: &str = "00000000-0000-4000-8000-0000000000aa";

fn is_child(req: &MessagesRequest) -> bool {
    req.system.first().map(|s| s.text.contains("sub-agent")).unwrap_or(false)
}

struct Setup {
    _dir: tempfile::TempDir,
    cwd: std::path::PathBuf,
    sink: Arc<VecSink>,
    engine: Engine,
    provider: Arc<MockProvider>,
    rt: Arc<AgentRuntime>,
}

fn setup(responder: impl Fn(&MessagesRequest) -> MockTurn + Send + Sync + 'static, hooks: serde_json::Value) -> Setup {
    setup_with_cfg(EngineConfig::default(), responder, hooks)
}

fn setup_with_cfg(
    mut base: EngineConfig,
    responder: impl Fn(&MessagesRequest) -> MockTurn + Send + Sync + 'static,
    hooks: serde_json::Value,
) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap().join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("lib.rs"), "fn secret_answer() -> u32 { 42 }\n").unwrap();
    let provider = Arc::new(MockProvider::with_responder(responder));
    let sink = Arc::new(VecSink::default());
    let (hcfg, _) = HooksConfig::from_settings(Some(&hooks));
    let hooks = HookRunner::new(
        hcfg,
        HookBase { session_id: SID.into(), transcript_path: None, cwd: cwd.clone(), project_dir: cwd.clone() },
    );
    let tool_ctx = ToolContext::new(&cwd);
    let history = Arc::new(FileHistory::new(dir.path().join("hist")));
    let rt = Arc::new(AgentRuntime {
        provider: provider.clone(),
        agents: builtin_agents(),
        project_dir: cwd.clone(),
        working_dirs: tool_ctx.working_dirs.clone(),
        env: tool_ctx.env.clone(),
        sandbox: Default::default(),
        shell: kodact_platform::shell::detect().clone(),
        line_edits: false,
        unread_edits: false,
        agent_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        extra_tools: vec![],
        store: Some(SessionStore::new(dir.path().join("agents"))),
        spill_dir: Some(dir.path().join("spill")),
        session_id: SID.into(),
        hooks: hooks.clone(),
        sink: sink.clone(),
        base: base.clone(),
        memory_context: None,
        parent: OnceLock::new(),
    });
    let mut tools = ToolRegistry::new();
    kodact_tools::builtin::register_core(&mut tools);
    tools.register(Arc::new(TaskTool { rt: rt.clone() }));
    let store = SessionStore::new(dir.path().join("store"));
    if let Some(t) = base.time_limit.as_mut() {
        t.started = Instant::now();
    }
    let engine = Engine::new(
        base,
        EngineParts {
            provider: provider.clone(),
            tools,
            tool_ctx,
            permissions: kodact_permissions::Engine::new(PermissionMode::Default, RuleSet::default(), &cwd, &[]),
            hooks,
            prompter: Arc::new(DenyPrompter),
            sink: sink.clone(),
            transcript: Arc::new(Transcript::create(&store, &cwd, SID, None, true).unwrap()),
            history: history.clone(),
            system: vec![kodact_types::SystemBlock::text("You are the main agent.")],
        },
    )
    .unwrap();
    let _ = rt.parent.set(ParentLink { handle: engine.handle(), prompter: engine.prompter(), history });
    Setup { _dir: dir, cwd, sink, engine, provider, rt }
}

fn results(e: &Engine) -> Vec<(String, bool)> {
    e.state
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::ToolResult { content, is_error, .. } => Some((content.to_text(), is_error.unwrap_or(false))),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn explore_agent_reports_back_in_its_own_context() {
    let parent_calls = AtomicUsize::new(0);
    let child_calls = AtomicUsize::new(0);
    let s = setup(
        move |req| {
            if is_child(req) {
                match child_calls.fetch_add(1, Ordering::SeqCst) {
                    0 => MockTurn::tool("Grep", json!({"pattern": "secret_answer", "output_mode": "content"})),
                    _ => MockTurn::text("secret_answer is defined in lib.rs:1 and returns 42."),
                }
            } else {
                match parent_calls.fetch_add(1, Ordering::SeqCst) {
                    0 => MockTurn::tool(
                        "Task",
                        json!({"description": "find the answer", "prompt": "Find where secret_answer is defined and what it returns.", "subagent_type": "Explore"}),
                    ),
                    _ => MockTurn::text("It returns 42."),
                }
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    let r = e.submit(MessageContent::Text("what does secret_answer return?".into())).await;
    assert_eq!(r.result.as_deref(), Some("It returns 42."));

    let reqs = s.provider.requests();
    let child: Vec<&MessagesRequest> = reqs.iter().filter(|r| is_child(r)).collect();
    let parent: Vec<&MessagesRequest> = reqs.iter().filter(|r| !is_child(r)).collect();
    assert_eq!((child.len(), parent.len()), (2, 2));
    let child_tools: Vec<&str> = child[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(
        child_tools.contains(&"Grep") && !child_tools.contains(&"Task") && !child_tools.contains(&"Edit"),
        "{child_tools:?}"
    );
    assert!(child[0].messages[0].text().contains("Find where secret_answer"), "the child sees only its prompt");
    // Explore searches at low effort; the parent keeps its own (here, the model default).
    assert_eq!(child[0].output_config.as_ref().map(|c| c["effort"].clone()), Some(json!("low")));
    assert!(parent[0].output_config.is_none(), "{:?}", parent[0].output_config);
    assert_eq!(results(&e)[0].0, "secret_answer is defined in lib.rs:1 and returns 42.");
    assert!(
        !format!("{:?}", parent[1].messages).contains("output_mode"),
        "child tool calls stay out of the parent context"
    );
    // Budgets include sub-agents: four mock calls of 100 input tokens each.
    assert_eq!(e.state.model_usage["claude-opus-5-5"]["inputTokens"].as_u64(), Some(400));
    // The host sees the child's messages tagged with the Task call.
    let events = s.sink.take();
    assert!(events.iter().any(|ev| matches!(ev, EngineEvent::Assistant { parent_tool_use_id: Some(_), .. })));
}

#[tokio::test]
async fn parallel_agents_run_concurrently() {
    let s = setup(
        |req| {
            if is_child(req) {
                MockTurn::text("done").with_delay(Duration::from_millis(60))
            } else if req.messages.len() == 1 {
                MockTurn::tools(&[
                    ("Task", json!({"description": "a", "prompt": "task a"})),
                    ("Task", json!({"description": "b", "prompt": "task b"})),
                    ("Task", json!({"description": "c", "prompt": "task c"})),
                ])
            } else {
                MockTurn::text("all done")
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    let start = Instant::now();
    let r = e.submit(MessageContent::Text("go".into())).await;
    assert_eq!(r.result.as_deref(), Some("all done"));
    // Each child streams 7 events 60 ms apart; three in sequence would take over 1.2 s.
    assert!(start.elapsed() < Duration::from_millis(1100), "{:?}", start.elapsed());
}

#[tokio::test]
async fn unknown_agent_is_rejected_and_subagent_stop_hook_runs() {
    let marker = tempfile::NamedTempFile::new().unwrap();
    let path = marker.path().display().to_string();
    let hooks = json!({"SubagentStop": [{"hooks": [{"type": "command", "command": format!("cat > '{path}'")}]}]});
    let s = setup(
        |req| {
            if is_child(req) {
                MockTurn::text("child finished")
            } else if req.messages.len() == 1 {
                MockTurn::tools(&[
                    ("Task", json!({"description": "x", "prompt": "p", "subagent_type": "Nonexistent"})),
                    ("Task", json!({"description": "y", "prompt": "p", "subagent_type": "Plan"})),
                ])
            } else {
                MockTurn::text("ok")
            }
        },
        hooks,
    );
    let mut e = s.engine;
    e.submit(MessageContent::Text("go".into())).await;
    let r = results(&e);
    assert!(r[0].1 && r[0].0.contains("Unknown subagent_type"), "{r:?}");
    assert_eq!(r[1], ("child finished".to_string(), false));
    let hook_input = std::fs::read_to_string(marker.path()).unwrap();
    assert!(hook_input.contains("\"hook_event_name\":\"SubagentStop\""), "{hook_input}");
}

#[tokio::test]
async fn child_edits_are_checkpointed_in_the_parent_turn() {
    let s = setup(
        |req| {
            if is_child(req) {
                let dir =
                    req.system[0].text.lines().find_map(|l| l.strip_prefix("Working directory: ")).unwrap().to_string();
                if req.messages.len() == 1 {
                    MockTurn::tool("Write", json!({"file_path": format!("{dir}/made_by_child.txt"), "content": "x"}))
                } else {
                    MockTurn::text("wrote it")
                }
            } else if req.messages.len() == 1 {
                MockTurn::tool("Task", json!({"description": "w", "prompt": "write a file"}))
            } else {
                MockTurn::text("ok")
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    e.handle().set_permission_mode(PermissionMode::AcceptEdits);
    e.submit(MessageContent::Text("go".into())).await;
    let f = s.cwd.join("made_by_child.txt");
    assert!(f.exists(), "{:?}", results(&e));
    let turn = e.state.uuids[0].clone();
    e.history().rewind(&turn, false).unwrap();
    assert!(!f.exists(), "rewinding the parent turn removes the child's file");
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Two agents started together each rewrite the same file. With `isolation: "worktree"` each
/// works in its own copy: neither overwrites the other, the session's tree is untouched, and
/// each result says where the work is. An agent that changed nothing leaves no copy behind.
#[tokio::test]
async fn isolated_agents_work_in_their_own_worktrees() {
    let s = setup(
        |req| {
            if is_child(req) {
                let dir =
                    req.system[0].text.lines().find_map(|l| l.strip_prefix("Working directory: ")).unwrap().to_string();
                let task = req.messages[0].text();
                if task.contains("look only") {
                    MockTurn::text("looked")
                } else if req.messages.len() == 1 {
                    MockTurn::tool("Read", json!({"file_path": format!("{dir}/lib.rs")}))
                } else if req.messages.len() == 3 {
                    let who = if task.contains("alpha") { "alpha" } else { "beta" };
                    MockTurn::tool("Write", json!({"file_path": format!("{dir}/lib.rs"), "content": who}))
                } else {
                    MockTurn::text("rewrote lib.rs")
                }
            } else if req.messages.len() == 1 {
                MockTurn::tools(&[
                    ("Task", json!({"description": "a", "prompt": "rewrite as alpha", "isolation": "worktree"})),
                    ("Task", json!({"description": "b", "prompt": "rewrite as beta", "isolation": "worktree"})),
                    ("Task", json!({"description": "c", "prompt": "look only", "isolation": "worktree"})),
                ])
            } else {
                MockTurn::text("ok")
            }
        },
        json!({}),
    );
    git(&s.cwd, &["init", "-q", "-b", "main"]);
    git(&s.cwd, &["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"]);
    git(&s.cwd, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "start"]);
    let before = std::fs::read_to_string(s.cwd.join("lib.rs")).unwrap();
    let mut e = s.engine;
    e.handle().set_permission_mode(PermissionMode::AcceptEdits);
    e.submit(MessageContent::Text("go".into())).await;

    assert_eq!(std::fs::read_to_string(s.cwd.join("lib.rs")).unwrap(), before, "the session's tree is untouched");
    let res = results(&e);
    assert_eq!(res.len(), 3, "{res:?}");
    let mut seen = vec![];
    for (text, is_error) in &res[..2] {
        assert!(!is_error && text.contains("worked in its own worktree"), "{text}");
        let path = text.split("worktree: ").nth(1).unwrap().split(" (branch ").next().unwrap();
        seen.push(std::fs::read_to_string(std::path::Path::new(path).join("lib.rs")).unwrap());
    }
    seen.sort();
    assert_eq!(seen, ["alpha", "beta"], "each agent's change is whole, in its own copy");
    assert_eq!(res[2].0, "looked", "nothing changed: nothing to say");
    let left = std::fs::read_dir(s.cwd.join(".kodact/worktrees")).unwrap().count();
    assert_eq!(left, 2, "the unchanged copy was removed");
    assert_eq!(git(&s.cwd, &["branch", "--list", "kodact/agent-*"]).lines().count(), 2);
    assert_eq!(git(&s.cwd, &["status", "--porcelain"]), "", "the copies don't show up as changes");
}

#[tokio::test]
async fn isolation_outside_a_repository_is_refused_with_the_way_out() {
    let s = setup(
        |req| {
            if req.messages.len() == 1 {
                MockTurn::tool("Task", json!({"description": "a", "prompt": "x", "isolation": "worktree"}))
            } else {
                MockTurn::text("ok")
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    e.submit(MessageContent::Text("go".into())).await;
    let res = results(&e);
    assert!(res[0].1 && res[0].0.contains("needs a git repository"), "{res:?}");
}

/// A sub-agent saves what doesn't fit its results and reminders where the session does: long
/// output, and reasoning a cut-off reply loses, are never dropped for good in a sub-agent either.
#[tokio::test]
async fn a_child_saves_what_does_not_fit_in_the_sessions_spill_directory() {
    let s = setup(|_| MockTurn::text("ok"), json!({}));
    let child =
        s.rt.child(ChildSpec {
            cfg: EngineConfig::default(),
            tools: ToolRegistry::new(),
            system: vec![],
            prompter: Arc::new(DenyPrompter),
            sink: s.sink.clone(),
            seed: None,
            checkpoint_turn: None,
            dir: None,
        })
        .unwrap();
    assert!(s.rt.spill_dir.is_some());
    assert_eq!(child.engine.tool_ctx().spill_dir, s.rt.spill_dir);
}

/// The orchestrating model chooses each agent's model; a Claude shorthand runs where an endpoint
/// serves it, on the parent's model elsewhere, and the result says what the agent ran on.
#[tokio::test]
async fn the_parent_chooses_each_agents_model_and_the_result_says_what_ran() {
    let parent_calls = AtomicUsize::new(0);
    let task = |model: Option<&str>| {
        let mut input = json!({"description": "look", "prompt": "Say hi.", "subagent_type": "general-purpose"});
        if let Some(m) = model {
            input["model"] = json!(m);
        }
        MockTurn::tool("Task", input)
    };
    let s = setup(
        move |req| {
            if is_child(req) {
                return MockTurn::text("hi");
            }
            match parent_calls.fetch_add(1, Ordering::SeqCst) {
                0 => task(Some("kgpt-reasoning-text")),
                1 => task(Some("sonnet")),
                2 => task(None),
                3 => task(Some("two words")),
                _ => MockTurn::text("done"),
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    e.submit(MessageContent::Text("delegate".into())).await;
    let children: Vec<String> = s.provider.requests().iter().filter(|r| is_child(r)).map(|r| r.model.clone()).collect();
    assert_eq!(children, ["kgpt-reasoning-text", "claude-opus-5-5", "claude-opus-5-5"], "asked, shorthand, none");
    let r = results(&e);
    assert!(r[0].0.ends_with("(The agent ran on kgpt-reasoning-text.)"), "{}", r[0].0);
    assert!(r[1].0.contains("`sonnet` names a Claude model none of your endpoints serves"), "{}", r[1].0);
    assert_eq!(r[2].0, "hi", "nothing asked: nothing added");
    assert!(r[3].1 && r[3].0.contains("one word"), "{:?}", r[3]);

    // Once an endpoint lists the Claude model, the shorthand runs on it.
    e.handle().set_known_models(vec!["claude-sonnet-5-5".into()]);
    assert_eq!(s.rt.choose_model(Some("sonnet"), "kgpt").0, "claude-sonnet-5-5");
    assert_eq!(s.rt.choose_model(None, "kgpt"), ("kgpt".to_string(), None));
}

#[tokio::test]
async fn max_time_keeps_finished_subagent_reports_and_names_time_limit() {
    let cfg = EngineConfig {
        time_limit: Some(kodact_engine::TimeLimit::starting_now(Duration::from_millis(300))),
        ..Default::default()
    };
    let s = setup_with_cfg(
        cfg,
        |req| {
            if is_child(req) {
                if req.messages[0].text().contains("slow") {
                    MockTurn::text("too late").with_delay(Duration::from_millis(1200))
                } else {
                    MockTurn::text("AUDIT: lib.rs missing bounds check")
                }
            } else if req.messages.len() == 1 {
                MockTurn::tools(&[
                    ("Task", json!({"description": "fast audit", "prompt": "fast audit of lib.rs"})),
                    ("Task", json!({"description": "slow audit", "prompt": "slow audit of lib.rs"})),
                ])
            } else {
                MockTurn::text("unreachable synthesis")
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    let r = e.submit(MessageContent::Text("audit both files".into())).await;
    assert_eq!(r.stop_reason.as_deref(), Some("max_time"), "result={:?}", r.result);
    let result_text = r.result.as_deref().unwrap_or("");
    assert!(
        result_text.contains("AUDIT: lib.rs missing bounds check"),
        "finished sub-agent report must be preserved in TurnResult.result: {result_text:?}"
    );
    assert!(
        result_text.contains("time limit") || result_text.contains("--max-time"),
        "partial result must name the time limit: {result_text:?}"
    );
    let res = results(&e);
    assert_eq!(res.len(), 2, "{res:?}");
    assert!(
        !res[1].0.contains("Interrupted by user")
            && (res[1].0.contains("time limit") || res[1].0.contains("--max-time")),
        "cut sub-agent tool result must name the time limit, not Interrupted by user: {:?}",
        res[1]
    );
}

#[tokio::test]
async fn interrupt_keeps_finished_subagent_reports() {
    let s = setup(
        |req| {
            if is_child(req) {
                if req.messages[0].text().contains("slow") {
                    MockTurn::text("too late").with_delay(Duration::from_millis(600))
                } else {
                    MockTurn::text("AUDIT: finished before interrupt")
                }
            } else if req.messages.len() == 1 {
                MockTurn::tools(&[
                    ("Task", json!({"description": "fast agent", "prompt": "fast check"})),
                    ("Task", json!({"description": "slow agent", "prompt": "slow check"})),
                ])
            } else {
                MockTurn::text("done")
            }
        },
        json!({}),
    );
    let mut e = s.engine;
    let handle = e.handle();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        handle.interrupt();
    });
    let r = e.submit(MessageContent::Text("check both".into())).await;
    assert_eq!(r.stop_reason.as_deref(), Some("interrupted"));
    let result_text = r.result.as_deref().unwrap_or("");
    assert!(
        result_text.contains("AUDIT: finished before interrupt"),
        "finished sub-agent report must be preserved on interrupt: {result_text:?}"
    );
    let res = results(&e);
    assert!(res[1].0.contains(kodact_tools::INTERRUPTED), "{res:?}");
}

#[tokio::test]
async fn task_tool_and_explore_prompt_delegate_cleanly_and_keep_format() {
    use kodact_tools::Tool;
    let cfg = EngineConfig { max_thinking_tokens: Some(16_000), effort: Some("high".into()), ..Default::default() };
    let s = setup_with_cfg(
        cfg,
        |req| {
            if is_child(req) {
                MockTurn::text("done")
            } else if req.messages.len() == 1 {
                MockTurn::tool(
                    "Task",
                    json!({"description": "inspect", "prompt": "Read lib.rs.", "subagent_type": "Explore"}),
                )
            } else {
                MockTurn::text("done")
            }
        },
        json!({}),
    );
    let task_tool = TaskTool { rt: s.rt.clone() };
    let desc = task_tool.description().to_lowercase();
    assert!(
        desc.contains("without reading") || desc.contains("don't read") || desc.contains("do not read"),
        "Task description should tell main not to pre-read delegated files: {desc}"
    );
    assert!(
        desc.contains("conclusion"),
        "Task description should tell main to pass the task, not its conclusions: {desc}"
    );
    assert!(
        desc.contains("format") || desc.contains("verbatim"),
        "Task description should tell main to keep a sub-agent's output format intact: {desc}"
    );

    let explore = s.rt.agents.iter().find(|a| a.name == "Explore").unwrap();
    assert!(
        explore.prompt.contains("Read") && (explore.prompt.contains("specific") || explore.prompt.contains("explicit")),
        "Explore prompt should direct reading named file paths directly: {}",
        explore.prompt
    );

    let mut e = s.engine;
    e.submit(MessageContent::Text("check lib.rs".into())).await;
    let child_reqs: Vec<MessagesRequest> = s.provider.requests().into_iter().filter(is_child).collect();
    assert_eq!(child_reqs.len(), 1);
    assert!(
        child_reqs[0].thinking.is_none(),
        "Explore sub-agent sets effort=low and must clear parent max_thinking_tokens: {:?}",
        child_reqs[0].thinking
    );
}
