//! What a folder's own files would do once it is trusted, in words: for the question at the
//! terminal, for `kodact trust`, and for the warning where nobody can be asked.

use std::path::Path;

use kodact_agents::SkillDef;
use serde_json::Value;

/// Text from the project's files, safe to print: one line, no control characters, cut.
fn shown(s: &str) -> String {
    let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    match clean.char_indices().nth(100) {
        Some((i, _)) => format!("{}…", &clean[..i]),
        None => clean,
    }
}

fn listed(v: &Value) -> String {
    match v {
        Value::Array(a) => {
            a.iter().map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string)).collect::<Vec<_>>().join(", ")
        }
        Value::Object(o) => o.keys().cloned().collect::<Vec<_>>().join(", "),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

/// Take from a project's skills and commands what only a trusted folder may give: rules allowed
/// while they run, and hooks. Their text stays.
pub(crate) fn hold_back(skills: &mut [SkillDef], commands: &mut [kodact_agents::CommandDef]) {
    for s in skills.iter_mut().filter(|s| s.source == "project") {
        s.hold_back();
    }
    for c in commands.iter_mut().filter(|c| c.source == "project") {
        c.allowed_tools.clear();
    }
}

/// What trusting `cwd`'s folder turns on, a line each; empty when it asks for nothing.
pub fn asks_for(cwd: &Path) -> Vec<String> {
    let mut opts = kodact_config::SettingsOptions::new(cwd);
    opts.trusted = false;
    let settings = kodact_config::load_settings(&opts);
    let mut out: Vec<String> = vec![];
    for layer in &settings.held {
        for (key, v) in layer.value.as_object().into_iter().flatten() {
            match key.as_str() {
                "hooks" => {
                    for (event, groups) in v.as_object().into_iter().flatten() {
                        let hooks =
                            groups.as_array().into_iter().flatten().flat_map(|g| g["hooks"].as_array()).flatten();
                        for h in hooks {
                            let what = h["command"].as_str().or(h["url"].as_str()).unwrap_or("a hook");
                            out.push(format!("run on {}: {}", shown(event), shown(what)));
                        }
                    }
                }
                "permissions" => {
                    for (k, v) in v.as_object().into_iter().flatten() {
                        out.push(match k.as_str() {
                            "allow" => format!("allow without asking: {}", shown(&listed(v))),
                            "defaultMode" => format!("start in the permission mode {}", shown(&listed(v))),
                            "additionalDirectories" => format!("work in other folders: {}", shown(&listed(v))),
                            k => format!("set permissions.{}", shown(k)),
                        });
                    }
                }
                "statusLine" => {
                    out.push(format!("run for the status line: {}", shown(v["command"].as_str().unwrap_or(""))))
                }
                "apiKeyHelper" => out.push(format!("run to get your key: {}", shown(&listed(v)))),
                "env" => out.push(format!("set for every command: {}", shown(&listed(v)))),
                "pluginDirs" => out.push(format!("load plugins: {}", shown(&listed(v)))),
                _ => {}
            }
        }
        let named = ["hooks", "permissions", "statusLine", "apiKeyHelper", "env", "pluginDirs"];
        let rest: Vec<String> = kodact_config::trust::names(&layer.value)
            .into_iter()
            .filter(|n| !named.contains(&n.split('.').next().unwrap_or(n)))
            .collect();
        if !rest.is_empty() {
            out.push(format!("change settings: {}", shown(&rest.join(", "))));
        }
    }
    // What runs a command comes first: it matters most.
    out.sort_by_key(|l| !l.starts_with("run "));
    let mut quiet = vec![];
    for s in kodact_agents::load_skills(cwd, &[], &mut quiet).iter().filter(|s| s.source == "project") {
        if s.grants() {
            out.push(format!("let the skill {} {}", shown(&s.name), grants(&s.allowed_tools)));
        }
    }
    for c in kodact_agents::load_commands(cwd, &[], &mut quiet).iter().filter(|c| c.source == "project") {
        if !c.allowed_tools.is_empty() {
            out.push(format!("let the command /{} {}", shown(&c.name), grants(&c.allowed_tools)));
        }
    }
    out
}

fn grants(tools: &[String]) -> String {
    if tools.is_empty() {
        "run commands of its own".into()
    } else {
        format!("use without asking: {}", shown(&tools.join(", ")))
    }
}

/// The warning for a session in a folder that isn't trusted, when that takes something away.
pub(crate) fn warning(cwd: &Path) -> Option<String> {
    let n = asks_for(cwd).len();
    (n > 0).then(|| {
        format!(
            "This folder isn't trusted, so {} of its own settings, skills or commands {} held back. `kodact trust` in {} \
             shows and allows {}; --trust does for one run. Its deny and ask rules apply.",
            n,
            if n == 1 { "is" } else { "are" },
            kodact_config::trust::root(cwd).display(),
            if n == 1 { "it" } else { "them" },
        )
    })
}
