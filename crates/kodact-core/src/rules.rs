//! Permission rules as a host sees them: each rule with the place it comes from
//! (`list_permission_rules`), and the edit an IDE makes to one settings file
//! (`kodact edit-permission-rules --json`).
//!
//! The running session re-reads the rule files when a host lists its rules, so
//! a rule an IDE just saved is in effect, and listed, from that moment.

use std::path::{Path, PathBuf};

use kodact_config::{LoadedSettings, SettingSource};
use kodact_permissions::{Behavior, Rule, RuleSet};
use serde_json::{json, Value};

use crate::LaunchOptions;

const BEHAVIORS: [&str; 3] = ["allow", "ask", "deny"];

/// The settings file a rule edit writes: `userSettings`, `projectSettings` or `localSettings`.
pub fn rule_file(destination: &str, cwd: &Path) -> Option<PathBuf> {
    match destination {
        "userSettings" => Some(kodact_config::kodact_home().join("settings.json")),
        "projectSettings" => Some(kodact_config::project_dir(cwd).join("settings.json")),
        "localSettings" => Some(kodact_config::project_dir(cwd).join("settings.local.json")),
        _ => None,
    }
}

fn editability(source: SettingSource) -> &'static str {
    match source {
        SettingSource::User | SettingSource::Project | SettingSource::Local => "persistent",
        _ => "readonly",
    }
}

/// The rules `--allowedTools` / `--disallowedTools` add, as `(behavior, rule)`.
fn cli_rules(lo: &LaunchOptions) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = vec![];
    for r in lo.allowed_tools.iter().flat_map(|s| kodact_permissions::split_rule_list(s)) {
        out.push(("allow", r));
    }
    for r in lo.disallowed_tools.iter().flat_map(|s| kodact_permissions::split_rule_list(s)).filter(|r| r.contains('('))
    {
        out.push(("deny", r));
    }
    out
}

/// Re-read the settings files and put the session's rules back together from them, the
/// command line and the rules added while it runs, as [`crate::build_session`] does at launch.
/// Returns the settings it read.
pub fn refresh_rules(lo: &LaunchOptions, perms: &mut kodact_permissions::Engine) -> LoadedSettings {
    let settings = crate::session_settings(lo, &lo.cwd);
    let mut lists: [Vec<String>; 3] = Default::default();
    for (i, b) in BEHAVIORS.iter().enumerate() {
        lists[i] = settings.strings(&format!("/permissions/{b}"));
    }
    for (b, r) in cli_rules(lo) {
        let i = BEHAVIORS.iter().position(|x| *x == b).unwrap();
        lists[i].push(r);
    }
    let (mut rules, _) = RuleSet::from_strings(&lists[0], &lists[1], &lists[2]);
    for (behavior, list) in
        [(Behavior::Allow, &perms.added.allow), (Behavior::Ask, &perms.added.ask), (Behavior::Deny, &perms.added.deny)]
    {
        for rule in list {
            rules.add(behavior, rule.clone());
        }
    }
    perms.rules = rules;
    settings
}

/// `list_permission_rules`' `state` (the SDK's `SDKControlPermissionRulesState`).
pub fn rules_state(lo: &LaunchOptions, perms: &mut kodact_permissions::Engine) -> Value {
    let settings = refresh_rules(lo, perms);
    let mut rules = vec![];
    let mut seen: Vec<(String, String)> = vec![];
    for layer in &settings.layers {
        for b in BEHAVIORS {
            for r in layer.value.pointer(&format!("/permissions/{b}")).and_then(Value::as_array).into_iter().flatten() {
                let Some(r) = r.as_str() else { continue };
                seen.push((b.to_string(), r.to_string()));
                rules.push(json!({"behavior": b, "source": layer.source.as_str(), "rule": r,
                                  "editability": editability(layer.source)}));
            }
        }
    }
    for (b, r) in cli_rules(lo) {
        rules.push(json!({"behavior": b, "source": "cliArg", "rule": r, "editability": "session"}));
    }
    for (b, list) in [("allow", &perms.added.allow), ("ask", &perms.added.ask), ("deny", &perms.added.deny)] {
        for rule in list {
            let r = rule.to_string();
            if !seen.iter().any(|(sb, sr)| sb == b && *sr == r) {
                rules.push(json!({"behavior": b, "source": "session", "rule": r, "editability": "session"}));
            }
        }
    }
    // Extra working directories, with the layer that names them; else the command line.
    let mut dirs = vec![];
    for d in perms.working_dirs.iter().skip(1) {
        let named = |l: &&kodact_config::SettingsLayer| {
            l.value.pointer("/permissions/additionalDirectories").and_then(Value::as_array).is_some_and(|a| {
                a.iter().filter_map(Value::as_str).any(|s| kodact_permissions::normalize(Path::new(s), &lo.cwd) == *d)
            })
        };
        let source = settings.layers.iter().find(named).map(|l| l.source.as_str()).unwrap_or("cliArg");
        dirs.push(json!({"path": d, "source": source}));
    }
    let errors: Vec<Value> = settings.errors.iter().map(|e| json!({"message": e})).collect();
    json!({
        "rules": rules,
        "workspaceDirectories": dirs,
        "originalCwd": lo.cwd,
        "managedOnly": false,
        "errors": errors,
    })
}

/// One edit, as an IDE sends it on stdin: `{op:"add", rules, behavior, destination}` or
/// `{op:"remove", rule, behavior, source}`. Returns `{ok, warnings, stored}`; an `Err` is
/// the reason it refused, and nothing was written.
pub fn edit_rules(edit: &Value, cwd: &Path) -> Result<Value, String> {
    let behavior = edit.get("behavior").and_then(Value::as_str).filter(|b| BEHAVIORS.contains(b));
    let Some(behavior) = behavior else {
        return Err("behavior must be allow, ask or deny".into());
    };
    let place = match edit.get("op").and_then(Value::as_str) {
        Some("add") => edit.get("destination"),
        Some("remove") => edit.get("source"),
        _ => return Err("op must be add or remove".into()),
    };
    let Some(file) = place.and_then(Value::as_str).and_then(|p| rule_file(p, cwd)) else {
        return Err("the rule's settings file must be userSettings, projectSettings or localSettings".into());
    };
    let current: Value = match std::fs::read_to_string(&file) {
        Ok(t) if !t.trim().is_empty() => {
            serde_json::from_str(&t).map_err(|e| format!("{} is not valid JSON ({e}); fix it first", file.display()))?
        }
        _ => json!({}),
    };
    let mut list: Vec<Value> =
        current.pointer(&format!("/permissions/{behavior}")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut warnings = vec![];
    let mut stored = vec![];
    if edit["op"] == "add" {
        let rules = edit.get("rules").and_then(Value::as_array).filter(|r| !r.is_empty());
        for r in rules.ok_or("rules must be a non-empty list")? {
            let Some(raw) = r.as_str() else { return Err("every rule must be a string".into()) };
            match Rule::parse(raw) {
                Err(e) => warnings.push(e.to_string()),
                Ok(_) => {
                    let s = json!(raw.trim());
                    if !list.contains(&s) {
                        list.push(s);
                    }
                    stored.push(raw.trim().to_string());
                }
            }
        }
        if stored.is_empty() {
            return Err(format!("No rule was saved: {}", warnings.join("; ")));
        }
    } else {
        let rule = edit.get("rule").and_then(Value::as_str).ok_or("rule must be a string")?;
        let before = list.len();
        list.retain(|v| v.as_str() != Some(rule));
        if list.len() == before {
            return Err(format!("{rule} is not a {behavior} rule in {}", file.display()));
        }
    }
    kodact_config::write_setting(&file, &["permissions", behavior], Value::Array(list))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(json!({"ok": true, "warnings": warnings, "stored": stored}))
}
