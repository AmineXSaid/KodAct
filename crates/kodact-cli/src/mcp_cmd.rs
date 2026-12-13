//! `kodact mcp`: add, remove, list, inspect and approve MCP servers, and serve
//! KodAct's own tools over MCP.

use std::collections::BTreeMap;
use std::path::PathBuf;

use kodact_mcp::config::{self, ServerConfig};
use serde_json::{json, Value};

use crate::args::{McpAction, Opts};
use crate::exit::{self, Fail};
use crate::term;

/// The file a scope writes to.
fn scope_file(scope: &str, cwd: &std::path::Path) -> Result<PathBuf, Fail> {
    match scope {
        "local" => Ok(kodact_config::project_dir(cwd).join("settings.local.json")),
        "project" => Ok(config::project_file(cwd)),
        "user" => Ok(kodact_config::config_dir().join("settings.json")),
        other => Err(Fail::usage(format!("invalid --scope {other:?}: expected local, project or user"))),
    }
}

fn parse_pairs(items: &[String], sep: char, what: &str) -> Result<BTreeMap<String, String>, Fail> {
    items
        .iter()
        .map(|i| match i.split_once(sep) {
            Some((k, v)) if !k.trim().is_empty() => Ok((k.trim().to_string(), v.trim().to_string())),
            _ => Err(Fail::usage(format!("invalid {what} {i:?}: expected KEY{sep}value"))),
        })
        .collect()
}

fn check_name(name: &str) -> Result<(), Fail> {
    if config::valid_name(name) {
        Ok(())
    } else {
        Err(Fail::usage(format!("invalid server name {name:?}: use letters, digits, '-' and '_'")))
    }
}

/// A config with secret values hidden, for printing.
fn redacted(c: &ServerConfig) -> Value {
    let mut v = c.to_json();
    for key in ["env", "headers"] {
        if let Some(m) = v.get_mut(key).and_then(Value::as_object_mut) {
            for val in m.values_mut() {
                *val = json!("***");
            }
        }
    }
    v
}

pub async fn run(action: McpAction, opts: &Opts) -> Result<i32, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::config(format!("cannot read the current directory: {e}")))?;
    match action {
        McpAction::Serve => serve(&cwd).await,
        McpAction::Add { scope, transport, env, header, name, command_or_url, args } => {
            check_name(&name)?;
            let is_url = command_or_url.starts_with("http://") || command_or_url.starts_with("https://");
            let kind = transport.unwrap_or_else(|| if is_url { "http".into() } else { "stdio".into() });
            let cfg = match kind.as_str() {
                "stdio" => {
                    if !header.is_empty() {
                        return Err(Fail::usage("--header is for http and sse servers"));
                    }
                    ServerConfig::Stdio { command: command_or_url, args, env: parse_pairs(&env, '=', "--env")? }
                }
                "http" | "sse" => {
                    if !is_url {
                        return Err(Fail::usage(format!("{kind} servers need a URL, got {command_or_url:?}")));
                    }
                    if !args.is_empty() || !env.is_empty() {
                        return Err(Fail::usage("arguments and --env are for stdio servers"));
                    }
                    let headers = parse_pairs(&header, ':', "--header")?;
                    if kind == "http" {
                        ServerConfig::Http { url: command_or_url, headers }
                    } else {
                        ServerConfig::Sse { url: command_or_url, headers }
                    }
                }
                other => {
                    return Err(Fail::usage(format!("invalid --transport {other:?}: expected stdio, http or sse")))
                }
            };
            add(&cwd, &scope, &name, &cfg)
        }
        McpAction::AddJson { scope, name, json } => {
            check_name(&name)?;
            let v: Value = serde_json::from_str(&json).map_err(|e| Fail::usage(format!("not valid JSON: {e}")))?;
            let cfg = config::parse_server(&v).map_err(Fail::usage)?;
            add(&cwd, &scope, &name, &cfg)
        }
        McpAction::Remove { scope, name } => {
            let scopes: Vec<String> = match scope {
                Some(s) => vec![s],
                None => vec!["local".into(), "project".into(), "user".into()],
            };
            let mut removed = vec![];
            for s in &scopes {
                let file = scope_file(s, &cwd)?;
                if file.exists() && config::write_server(&file, &name, None).map_err(|e| Fail::config(e.to_string()))? {
                    removed.push(format!("{s} ({})", file.display()));
                }
            }
            if removed.is_empty() {
                eprintln!("kodact: no MCP server named {name} in {} scope", scopes.join(", "));
                return Ok(exit::FAILED);
            }
            outln!("Removed MCP server {name} from {}", removed.join(" and "));
            Ok(exit::OK)
        }
        McpAction::Login { name, client_id, callback_port, no_browser } => {
            login(&cwd, opts, &name, client_id, callback_port, no_browser).await
        }
        McpAction::Logout { name } => {
            let url = http_url(&cwd, opts, &name)?;
            let store = kodact_mcp::oauth::store_at(None);
            let had = store.get(&url).is_some();
            store.put(&url, None).map_err(|e| Fail::config(format!("cannot update the saved tokens: {e}")))?;
            outln!("{}", if had { format!("Signed out of {name}.") } else { format!("No sign-in saved for {name}.") });
            Ok(exit::OK)
        }
        McpAction::List => list(&cwd, opts).await,
        McpAction::Get { name } => get(&cwd, opts, &name).await,
        McpAction::Approve { name, all } => approve(&cwd, name, all),
        McpAction::Search { query } => search(&query.join(" ")).await,
        McpAction::Install { server, name, scope, env, header, package, yes } => {
            let env = parse_pairs(&env, '=', "--env")?;
            let headers = parse_pairs(&header, ':', "--header")?;
            install(&cwd, &server, name, &scope, &env, &headers, package, yes).await
        }
    }
}

// ---- the MCP registry ----

/// The registry `kodact mcp search` and `install` read: `KODACT_MCP_REGISTRY_URL`, else the
/// official one.
fn registry_url() -> String {
    std::env::var("KODACT_MCP_REGISTRY_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "https://registry.modelcontextprotocol.io".into())
        .trim_end_matches('/')
        .to_string()
}

/// The registry's latest version of each server matching `query`.
async fn registry_search(query: &str, limit: usize) -> Result<Vec<Value>, Fail> {
    let base = registry_url();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| Fail::config(format!("cannot make an HTTP client: {e}")))?;
    let limit = limit.to_string();
    let resp = client
        .get(format!("{base}/v0/servers"))
        .query(&[("search", query), ("version", "latest"), ("limit", limit.as_str())])
        .send()
        .await
        .map_err(|e| Fail::config(format!("cannot reach the MCP registry at {base}: {e}")))?;
    if !resp.status().is_success() {
        return Err(Fail::config(format!("the MCP registry at {base} answered {}", resp.status())));
    }
    let body: Value =
        resp.json().await.map_err(|e| Fail::config(format!("the MCP registry's answer isn't JSON: {e}")))?;
    Ok(body
        .get("servers")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|s| s.get("server").cloned().unwrap_or_else(|| s.clone())).collect())
        .unwrap_or_default())
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// How a registry entry runs: its hosted endpoint, or its packages.
fn runs(server: &Value) -> String {
    let mut ways = vec![];
    for r in server.get("remotes").and_then(Value::as_array).into_iter().flatten() {
        ways.push(format!("hosted ({})", text(r, "type")));
    }
    for p in server.get("packages").and_then(Value::as_array).into_iter().flatten() {
        ways.push(format!("{} {}", text(p, "registryType"), text(p, "identifier")));
    }
    if ways.is_empty() {
        "no way to run it listed".into()
    } else {
        ways.join(", ")
    }
}

async fn search(query: &str) -> Result<i32, Fail> {
    let found = registry_search(query, 30).await?;
    if found.is_empty() {
        outln!("No MCP servers in the registry match {query:?}.");
        return Ok(exit::FAILED);
    }
    for s in &found {
        outln!("{} {}", text(s, "name"), term::dim(text(s, "version")));
        let d = text(s, "description");
        if !d.is_empty() {
            outln!("    {d}");
        }
        outln!("    {}", term::dim(&runs(s)));
    }
    outln!("\nAdd one with `kodact mcp install <name>`.");
    Ok(exit::OK)
}

/// A value the person has to give for a server to work, read from their environment.
#[derive(Debug, PartialEq)]
struct Needed {
    var: String,
    description: String,
}

/// An environment variable's name for a header: `X-Api-Key` -> `X_API_KEY`.
fn var_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

/// What the person passed with `-e`, and which of it filled a placeholder (so it isn't also
/// set as an environment variable).
struct Given<'a> {
    map: &'a BTreeMap<String, String>,
    used: std::cell::RefCell<std::collections::BTreeSet<String>>,
}

/// A registry value with its `{name}` placeholders filled: from what the person passed (by the
/// variable's name, any case), else as `${NAME}` read from the environment when the server
/// starts if the value is required. `None`: an optional value nobody gave, left out.
fn fill(v: &str, item: &Value, given: &Given, needed: &mut Vec<Needed>) -> Option<String> {
    let required = item.get("isRequired") == Some(&Value::Bool(true));
    let mut out = String::new();
    let mut rest = v;
    let mut wanted = vec![];
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}') else { break };
        let name = &rest[start + 1..start + end];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            out.push_str(&rest[..start + end + 1]);
        } else {
            out.push_str(&rest[..start]);
            let var = var_name(name);
            let found = given.map.iter().find(|(k, _)| k.as_str() == name || var_name(k) == var);
            if let Some((k, _)) = found {
                given.used.borrow_mut().insert(k.clone());
            }
            match found.map(|(_, v)| v.clone()) {
                Some(g) => out.push_str(&g),
                None => {
                    let meta = item.pointer(&format!("/variables/{name}")).unwrap_or(&Value::Null);
                    if let Some(d) = meta.get("default").and_then(Value::as_str) {
                        out.push_str(d);
                    } else {
                        let must = required || meta.get("isRequired") == Some(&Value::Bool(true));
                        if !must {
                            return None;
                        }
                        out.push_str(&format!("${{{var}}}"));
                        let description = meta.get("description").or(item.get("description"));
                        wanted.push(Needed {
                            var,
                            description: description.and_then(Value::as_str).unwrap_or_default().into(),
                        });
                    }
                }
            }
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    for w in wanted {
        if !needed.iter().any(|n| n.var == w.var) {
            needed.push(w);
        }
    }
    Some(out)
}

/// Arguments as a registry package lists them.
fn arguments(list: Option<&Value>, given: &Given, needed: &mut Vec<Needed>) -> Vec<String> {
    let mut out = vec![];
    for a in list.and_then(Value::as_array).into_iter().flatten() {
        let value = a.get("value").or(a.get("default")).and_then(Value::as_str);
        match text(a, "type") {
            "named" => match value {
                Some(v) => {
                    if let Some(v) = fill(v, a, given, needed) {
                        out.extend([text(a, "name").to_string(), v]);
                    }
                }
                None => out.push(text(a, "name").to_string()),
            },
            _ => match value {
                Some(v) => out.extend(fill(v, a, given, needed)),
                None if a.get("isRequired") == Some(&Value::Bool(true)) => {
                    let var = var_name(a.get("valueHint").and_then(Value::as_str).unwrap_or("ARG"));
                    out.push(format!("${{{var}}}"));
                    needed.push(Needed { var, description: text(a, "description").to_string() });
                }
                None => {}
            },
        }
    }
    out
}

/// The config a registry entry gives, with the values the person passed. A required value they
/// didn't pass is written as `${NAME}`, read from their environment when the server starts, so
/// no secret has to be typed on the command line or saved in a file.
fn from_registry(
    server: &Value,
    package_first: bool,
    env: &BTreeMap<String, String>,
    headers: &BTreeMap<String, String>,
) -> Result<(ServerConfig, Vec<Needed>), Fail> {
    let mut needed = vec![];
    let given = Given { map: env, used: Default::default() };
    let remote = server
        .get("remotes")
        .and_then(Value::as_array)
        .and_then(|r| r.iter().find(|r| matches!(text(r, "type"), "streamable-http" | "http" | "sse")));
    let package = server.get("packages").and_then(Value::as_array).and_then(|p| {
        p.iter().find(|p| {
            matches!(text(p, "registryType"), "npm" | "pypi" | "oci")
                && p.pointer("/transport/type").and_then(Value::as_str).unwrap_or("stdio") == "stdio"
        })
    });
    let use_remote = remote.is_some() && (!package_first || package.is_none());
    if use_remote {
        let r = remote.unwrap_or(&Value::Null);
        let all = Value::Bool(true);
        let url_item = json!({"isRequired": all, "variables": r.get("variables").cloned().unwrap_or(Value::Null)});
        let url = fill(text(r, "url"), &url_item, &given, &mut needed).unwrap_or_default();
        let mut hs = BTreeMap::new();
        for h in r.get("headers").and_then(Value::as_array).into_iter().flatten() {
            let name = text(h, "name");
            if let Some(v) = headers.get(name) {
                hs.insert(name.to_string(), v.clone());
            } else if let Some(v) = h.get("value").and_then(Value::as_str) {
                if let Some(v) = fill(v, h, &given, &mut needed) {
                    hs.insert(name.to_string(), v);
                }
            } else if h.get("isRequired") == Some(&Value::Bool(true)) {
                let var = var_name(name);
                hs.insert(name.to_string(), format!("${{{var}}}"));
                needed.push(Needed { var, description: text(h, "description").to_string() });
            }
        }
        for (k, v) in headers {
            hs.entry(k.clone()).or_insert_with(|| v.clone());
        }
        let cfg = if text(r, "type") == "sse" {
            ServerConfig::Sse { url, headers: hs }
        } else {
            ServerConfig::Http { url, headers: hs }
        };
        return Ok((cfg, needed));
    }
    let Some(p) = package else {
        return Err(Fail::config(format!(
            "{} lists no hosted endpoint and no npm, PyPI or container package KodAct can run ({})",
            text(server, "name"),
            runs(server)
        ))
        .with_hint("add it by hand with `kodact mcp add`"));
    };
    let mut vars = BTreeMap::new();
    let mut env_names = vec![];
    for e in p.get("environmentVariables").and_then(Value::as_array).into_iter().flatten() {
        let name = text(e, "name").to_string();
        if let Some(v) = env.get(&name) {
            vars.insert(name.clone(), v.clone());
        } else if let Some(v) = e.get("value").and_then(Value::as_str) {
            match fill(v, e, &given, &mut needed) {
                Some(v) => vars.insert(name.clone(), v),
                None => continue,
            };
        } else if e.get("isRequired") == Some(&Value::Bool(true)) {
            vars.insert(name.clone(), format!("${{{name}}}"));
            needed.push(Needed { var: name.clone(), description: text(e, "description").to_string() });
        } else {
            continue;
        }
        env_names.push(name);
    }
    let id = text(p, "identifier");
    let version = text(p, "version");
    let hint = p.get("runtimeHint").and_then(Value::as_str);
    let mut args = vec![];
    let command = match text(p, "registryType") {
        "oci" => {
            let runtime = arguments(p.get("runtimeArguments"), &given, &mut needed);
            // Older entries list the whole `run ... image` line; newer ones only what goes
            // between `run -i --rm` and the image.
            let whole = runtime.first().map(String::as_str) == Some("run");
            if !whole {
                args.extend(["run", "-i", "--rm"].map(String::from));
            }
            args.extend(runtime);
            for n in &env_names {
                if !args.windows(2).any(|w| w[0] == "-e" && (w[1] == *n || w[1].starts_with(&format!("{n}=")))) {
                    args.extend(["-e".to_string(), n.clone()]);
                }
            }
            let image = id.split(':').next().unwrap_or(id);
            if !args.iter().any(|a| a == id || a == image) {
                args.push(id.to_string());
            }
            hint.unwrap_or("docker").to_string()
        }
        kind => {
            let cmd = hint.unwrap_or(if kind == "npm" { "npx" } else { "uvx" }).to_string();
            let runtime = arguments(p.get("runtimeArguments"), &given, &mut needed);
            if runtime.is_empty() && cmd == "npx" {
                args.push("-y".into());
            }
            args.extend(runtime);
            args.push(if version.is_empty() { id.to_string() } else { format!("{id}@{version}") });
            cmd
        }
    };
    args.extend(arguments(p.get("packageArguments"), &given, &mut needed));
    // Other values passed with -e are environment variables of their own.
    let used = given.used.borrow();
    for (k, v) in env.iter().filter(|(k, _)| !used.contains(*k)) {
        if vars.insert(k.clone(), v.clone()).is_none() && text(p, "registryType") == "oci" {
            // Into the container too, before the image.
            let at = args.iter().position(|a| a == id || a == id.split(':').next().unwrap_or(id)).unwrap_or(args.len());
            args.splice(at..at, ["-e".to_string(), k.clone()]);
        }
    }
    drop(used);
    Ok((ServerConfig::Stdio { command, args, env: vars }, needed))
}

#[allow(clippy::too_many_arguments)]
async fn install(
    cwd: &std::path::Path,
    server: &str,
    name: Option<String>,
    scope: &str,
    env: &BTreeMap<String, String>,
    headers: &BTreeMap<String, String>,
    package: bool,
    yes: bool,
) -> Result<i32, Fail> {
    let found = registry_search(server, 30).await?;
    let Some(entry) = found.iter().find(|s| text(s, "name") == server) else {
        let close: Vec<&str> = found.iter().map(|s| text(s, "name")).take(10).collect();
        let mut f = Fail::usage(format!("no server named {server:?} in the MCP registry ({})", registry_url()));
        if !close.is_empty() {
            f = f.with_hint(format!("its names are exact; close ones: {}", close.join(", ")));
        }
        return Err(f);
    };
    let local = name.unwrap_or_else(|| {
        let last = server.rsplit('/').next().unwrap_or(server);
        last.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect()
    });
    check_name(&local)?;
    let (cfg, needed) = from_registry(entry, package, env, headers)?;
    scope_file(scope, cwd)?;
    outln!("{} {}", text(entry, "name"), text(entry, "version"));
    let d = text(entry, "description");
    if !d.is_empty() {
        outln!("  {d}");
    }
    match &cfg {
        ServerConfig::Stdio { command, args, .. } => {
            outln!("  {} {command} {}", term::yellow("runs on your machine:"), args.join(" "))
        }
        other => outln!("  connects to: {}", other.summary()),
    }
    for n in &needed {
        outln!(
            "  needs {} from your environment{}",
            n.var,
            if n.description.is_empty() { String::new() } else { format!(": {}", n.description) }
        );
    }
    outln!("  saved as {local} in {scope} scope\n");
    if !crate::install::confirm(&format!("Add MCP server {local}?"), yes)? {
        outln!("Nothing was added.");
        return Ok(exit::FAILED);
    }
    add(cwd, scope, &local, &cfg)?;
    if !needed.is_empty() {
        let vars: Vec<&str> = needed.iter().map(|n| n.var.as_str()).collect();
        outln!(
            "Before it starts, set {} in your environment (or add again with -e NAME=value). `kodact mcp get {local}` checks it.",
            vars.join(", ")
        );
    }
    Ok(exit::OK)
}

fn add(cwd: &std::path::Path, scope: &str, name: &str, cfg: &ServerConfig) -> Result<i32, Fail> {
    let file = scope_file(scope, cwd)?;
    let replaced = config::write_server(&file, name, Some(cfg)).map_err(|e| Fail::config(e.to_string()))?;
    outln!(
        "{} MCP server {name} ({}) in {scope} scope: {}",
        if replaced { "Updated" } else { "Added" },
        cfg.transport(),
        file.display()
    );
    if scope == "project" {
        outln!("It is shared through .mcp.json; each person trusts it with `kodact mcp approve {name}`.");
        // The person adding it trusts it.
        approve(cwd, Some(name.to_string()), false)?;
    }
    Ok(exit::OK)
}

fn launch(cwd: &std::path::Path, opts: &Opts) -> kodact_core::LaunchOptions {
    kodact_core::LaunchOptions {
        cwd: cwd.to_path_buf(),
        settings: opts.settings.clone(),
        mcp_configs: opts.mcp_config.clone(),
        strict_mcp_config: opts.strict_mcp_config,
        ..Default::default()
    }
}

async fn list(cwd: &std::path::Path, opts: &Opts) -> Result<i32, Fail> {
    let lo = launch(cwd, opts);
    let resolved = kodact_core::resolve_mcp(&lo);
    for w in &resolved.warnings {
        eprintln!("{} {w}", term::yellow("kodact: warning:"));
    }
    if resolved.servers.is_empty() && resolved.skipped.is_empty() {
        outln!("No MCP servers configured. Add one with `kodact mcp add`.");
        return Ok(exit::OK);
    }
    outln!("Checking MCP server health...\n");
    let m = kodact_mcp::McpManager::connect(&resolved, &kodact_mcp::ConnectOptions::new(cwd)).await;
    let mut failed = false;
    for s in &m.servers() {
        // From the entry's own config: a disabled settings server isn't in `resolved.servers`.
        let summary = s.config.as_ref().map(|n| n.config.summary()).unwrap_or_else(|| ".mcp.json".into());
        let status = match s.status() {
            kodact_mcp::Status::Connected => term::green(&format!("connected, {} tools", s.tools().len())),
            kodact_mcp::Status::Failed(e) => {
                failed = true;
                term::red(&format!("failed: {e}"))
            }
            kodact_mcp::Status::Skipped(r) => term::yellow(&r),
            kodact_mcp::Status::Pending => term::yellow("pending"),
        };
        outln!("{}: {summary} - {status}", s.name);
    }
    m.shutdown().await;
    Ok(if failed { exit::FAILED } else { exit::OK })
}

async fn get(cwd: &std::path::Path, opts: &Opts, name: &str) -> Result<i32, Fail> {
    let lo = launch(cwd, opts);
    let mut resolved = kodact_core::resolve_mcp(&lo);
    if let Some(s) = resolved.skipped.iter().find(|s| s.name == name) {
        match &s.config {
            Some(c) => outln!(
                "{name}:\n  Scope: {}\n  Config: {}\n  Status: {}",
                c.scope.as_str(),
                serde_json::to_string(&redacted(&c.config)).unwrap_or_default(),
                s.reason
            ),
            None => outln!("{name}:\n  Scope: project (.mcp.json)\n  Status: {}", s.reason),
        }
        return Ok(exit::OK);
    }
    let Some(server) = resolved.servers.iter().find(|s| s.name == name).cloned() else {
        eprintln!("kodact: no MCP server named {name}");
        return Ok(exit::FAILED);
    };
    resolved.servers.retain(|s| s.name == name);
    let m = kodact_mcp::McpManager::connect(&resolved, &kodact_mcp::ConnectOptions::new(cwd)).await;
    let list = m.servers();
    let entry = &list[0];
    outln!("{name}:");
    outln!("  Scope: {}", server.scope.as_str());
    outln!("  Config: {}", serde_json::to_string(&redacted(&server.config)).unwrap_or_default());
    match entry.status() {
        kodact_mcp::Status::Connected => {
            outln!("  Status: connected");
            if let Some(c) = entry.client() {
                outln!("  Server: {}", c.server_info);
                outln!("  Protocol: {}", c.protocol_version);
            }
            let tools = entry.tools();
            outln!("  Tools ({}):", tools.len());
            for t in &tools {
                outln!(
                    "    {} - {}",
                    kodact_mcp::tools::tool_name(name, &t.name),
                    t.description.lines().next().unwrap_or("")
                );
            }
        }
        kodact_mcp::Status::Failed(e) => outln!("  Status: failed: {e}"),
        kodact_mcp::Status::Skipped(r) => outln!("  Status: {r}"),
        kodact_mcp::Status::Pending => outln!("  Status: pending"),
    }
    m.shutdown().await;
    Ok(exit::OK)
}

fn approve(cwd: &std::path::Path, name: Option<String>, all: bool) -> Result<i32, Fail> {
    let local = kodact_config::project_dir(cwd).join("settings.local.json");
    let write =
        |ptr: &[&str], v: Value| kodact_config::write_setting(&local, ptr, v).map_err(|e| Fail::config(e.to_string()));
    if all {
        write(&["enableAllProjectMcpServers"], json!(true))?;
        outln!("Trusting every server in this project's .mcp.json ({}).", local.display());
        return Ok(exit::OK);
    }
    let Some(name) = name else {
        return Err(Fail::usage("name a server to approve, or pass --all"));
    };
    let current: Value =
        std::fs::read_to_string(&local).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    let mut list: Vec<Value> =
        current.get("enabledMcpjsonServers").and_then(Value::as_array).cloned().unwrap_or_default();
    if !list.iter().any(|v| v.as_str() == Some(&name)) {
        list.push(json!(name));
    }
    let disabled: Vec<Value> = current
        .get("disabledMcpjsonServers")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|v| v.as_str() != Some(&name)).cloned().collect())
        .unwrap_or_default();
    write(&["enabledMcpjsonServers"], json!(list))?;
    write(&["disabledMcpjsonServers"], json!(disabled))?;
    outln!("Trusting {name} from this project's .mcp.json ({}).", local.display());
    Ok(exit::OK)
}

async fn serve(cwd: &std::path::Path) -> Result<i32, Fail> {
    let mut reg = kodact_tools::ToolRegistry::new();
    kodact_tools::builtin::register_core(&mut reg);
    let ctx = kodact_tools::ToolContext::new(&kodact_platform::path::canonicalize(cwd).unwrap_or(cwd.to_path_buf()));
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    kodact_mcp::server::serve(reg, ctx, stdin, tokio::io::stdout())
        .await
        .map_err(|e| Fail::config(format!("mcp serve: {e}")))?;
    Ok(exit::OK)
}

/// The URL of the http server `name`, for signing in.
fn http_url(cwd: &std::path::Path, opts: &Opts, name: &str) -> Result<String, Fail> {
    let resolved = kodact_core::resolve_mcp(&launch(cwd, opts));
    let config = resolved.servers.iter().find(|s| s.name == name).map(|s| s.config.clone()).or_else(|| {
        resolved.skipped.iter().find(|s| s.name == name).and_then(|s| s.config.as_ref()).map(|c| c.config.clone())
    });
    match config {
        Some(ServerConfig::Http { url, .. }) => Ok(url),
        Some(ServerConfig::Sse { .. }) => Err(Fail::usage(format!(
            "{name} uses the older SSE transport: sign-in works with http servers; give its token with -H instead"
        ))),
        Some(ServerConfig::Sdk { .. }) => {
            Err(Fail::usage(format!("{name} runs inside the SDK host: the host signs it in, not KodAct")))
        }
        Some(ServerConfig::Stdio { .. }) => {
            Err(Fail::usage(format!("{name} runs locally (stdio): it has no sign-in; give it what it needs with -e")))
        }
        None => Err(Fail::usage(format!("no MCP server named {name}"))),
    }
}

async fn login(
    cwd: &std::path::Path,
    opts: &Opts,
    name: &str,
    client_id: Option<String>,
    port: u16,
    no_browser: bool,
) -> Result<i32, Fail> {
    let url = http_url(cwd, opts, name)?;
    let open: Box<dyn Fn(&str) + Send + Sync> = Box::new(move |u: &str| {
        if no_browser || !kodact_mcp::oauth::open_browser(u) {
            eprintln!("Open this URL to sign in to the server:\n\n  {u}\n");
        } else {
            eprintln!("Opened the browser to sign in. If it didn't open, go to:\n\n  {u}\n");
        }
    });
    let lo = kodact_mcp::oauth::LoginOptions { client_id, port, open, wait: std::time::Duration::from_secs(300) };
    match kodact_mcp::oauth::login(&url, &kodact_mcp::oauth::store_at(None), lo).await {
        Ok(saved) => {
            let refresh = if saved.refresh_token.is_some() { "; KodAct refreshes it when it expires" } else { "" };
            outln!(
                "Signed in to {name}. The token is saved in {}{refresh}.",
                kodact_mcp::oauth::default_store().display()
            );
            Ok(exit::OK)
        }
        Err(e) => {
            eprintln!("kodact: could not sign in to {name}: {e}");
            Ok(exit::FAILED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(server: Value, package: bool, env: &[(&str, &str)]) -> (ServerConfig, Vec<Needed>) {
        let env: BTreeMap<String, String> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        from_registry(&server, package, &env, &BTreeMap::new()).unwrap()
    }

    fn args(c: &ServerConfig) -> String {
        match c {
            ServerConfig::Stdio { command, args, .. } => format!("{command} {}", args.join(" ")),
            other => other.summary(),
        }
    }

    #[test]
    fn a_container_runs_with_its_own_arguments_and_an_optional_token_left_out() {
        // As the registry lists GitHub's server now: only what goes between `run -i --rm` and
        // the image, and a token that is optional (it logs in with OAuth without one).
        let new = json!({"name": "io.github.github/github-mcp-server", "packages": [{
            "registryType": "oci", "identifier": "ghcr.io/github/github-mcp-server:2.3.0",
            "transport": {"type": "stdio"},
            "runtimeArguments": [
                {"type": "named", "name": "-p", "value": "127.0.0.1:8085:8085"},
                {"type": "named", "name": "-e", "value": "GITHUB_PERSONAL_ACCESS_TOKEN={token}",
                 "variables": {"token": {"isSecret": true}}}]}]});
        let (c, needed) = cfg(new.clone(), true, &[]);
        assert_eq!(args(&c), "docker run -i --rm -p 127.0.0.1:8085:8085 ghcr.io/github/github-mcp-server:2.3.0");
        assert!(needed.is_empty());
        let (c, _) = cfg(new.clone(), true, &[("token", "pat-1"), ("GITHUB_HOST", "ghe.example.com")]);
        assert_eq!(
            args(&c),
            "docker run -i --rm -p 127.0.0.1:8085:8085 -e GITHUB_PERSONAL_ACCESS_TOKEN=pat-1 -e GITHUB_HOST ghcr.io/github/github-mcp-server:2.3.0"
        );
        let ServerConfig::Stdio { env, .. } = &c else { panic!() };
        assert_eq!(env.get("GITHUB_HOST").map(String::as_str), Some("ghe.example.com"));
        assert!(!env.contains_key("token"), "a placeholder's value is not an environment variable");

        // As it was listed before: the whole `run ... image` line, and a required variable.
        let old = json!({"name": "x", "packages": [{
            "registryType": "oci", "identifier": "ghcr.io/github/github-mcp-server:0.16.0",
            "transport": {"type": "stdio"},
            "runtimeArguments": [
                {"type": "positional", "value": "run"}, {"type": "named", "name": "-i"},
                {"type": "named", "name": "--rm"}, {"type": "named", "name": "-e"},
                {"type": "positional", "value": "GITHUB_PERSONAL_ACCESS_TOKEN"},
                {"type": "positional", "value": "ghcr.io/github/github-mcp-server"}],
            "environmentVariables": [{"name": "GITHUB_PERSONAL_ACCESS_TOKEN", "isRequired": true}]}]});
        let (c, needed) = cfg(old, true, &[]);
        assert_eq!(args(&c), "docker run -i --rm -e GITHUB_PERSONAL_ACCESS_TOKEN ghcr.io/github/github-mcp-server");
        assert_eq!(needed, [Needed { var: "GITHUB_PERSONAL_ACCESS_TOKEN".into(), description: String::new() }]);
    }

    #[test]
    fn a_hosted_server_is_preferred_and_an_optional_header_is_left_out() {
        let s = json!({"name": "x",
            "remotes": [{"type": "streamable-http", "url": "https://{tenant}.example.com/mcp",
                "variables": {"tenant": {"isRequired": true}},
                "headers": [{"name": "Authorization", "isSecret": true}]}],
            "packages": [{"registryType": "pypi", "identifier": "x-mcp", "version": "1.0", "transport": {"type": "stdio"}}]});
        let (c, needed) = cfg(s.clone(), false, &[]);
        let ServerConfig::Http { url, headers } = &c else { panic!("{c:?}") };
        assert_eq!(url, "https://${TENANT}.example.com/mcp");
        assert!(headers.is_empty(), "OAuth or nothing: an optional header isn't asked for");
        assert_eq!(needed.len(), 1);
        let (c, _) = cfg(s, true, &[]);
        assert_eq!(args(&c), "uvx x-mcp@1.0");
        let none = json!({"name": "y", "packages": [{"registryType": "nuget", "identifier": "Y"}]});
        assert!(from_registry(&none, false, &BTreeMap::new(), &BTreeMap::new()).is_err());
    }
}
