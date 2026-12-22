//! Which folders the person trusts. A project's own files can run commands and grant permissions
//! (hooks, allow rules, bypass mode, a key helper), and a cloned repository brings its own: until
//! its folder is trusted, only what can't do that is used ([`split`]).
//!
//! The list is kept in the state directory, never in the project, where the repository could
//! write it. Trusting a folder covers the folders below it (its worktrees, its packages).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::SettingSource;

/// Folders trusted for this process only (`--trust`).
static THIS_RUN: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn file() -> PathBuf {
    crate::state_dir().join("trusted-folders.json")
}

/// The folder a question about `dir` is for: its repository's root, or itself outside one.
pub fn root(dir: &Path) -> PathBuf {
    crate::project_chain(&canonical(dir)).remove(0)
}

/// The folders trusted so far.
pub fn list() -> Vec<PathBuf> {
    let text = std::fs::read_to_string(file()).unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or_default();
    v["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect()
}

/// Is `dir`, or a folder above it, trusted? The home folder covers only itself: everything a
/// person downloads is below it. `KODACT_TRUST_FOLDER=1` trusts every folder, for CI.
pub fn is_trusted(dir: &Path) -> bool {
    if std::env::var("KODACT_TRUST_FOLDER").is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes" | "on")) {
        return true;
    }
    let dir = canonical(dir);
    let home = canonical(&crate::home());
    let mut known = THIS_RUN.lock().unwrap().clone();
    known.extend(list());
    let covered =
        |dir: &Path| known.iter().any(|t| dir.starts_with(t) && (dir == t || (*t != home && t.parent().is_some())));
    covered(&dir) || worktree_of(&root(&dir)).is_some_and(|main| covered(&main))
}

/// The repository whose worktree `root` is, when both say so. A `.git` file alone proves nothing:
/// a folder from elsewhere can hold one that points at a trusted repository.
fn worktree_of(root: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(root.join(".git")).ok()?;
    let own = canonical(&root.join(link.strip_prefix("gitdir:")?.trim()));
    let back = std::fs::read_to_string(own.join("gitdir")).ok()?;
    if canonical(&own.join(back.trim())) != canonical(&root.join(".git")) {
        return None;
    }
    let worktrees = own.parent().filter(|p| p.file_name().is_some_and(|n| n == "worktrees"))?;
    let git = worktrees.parent().filter(|p| p.file_name().is_some_and(|n| n == ".git"))?;
    git.parent().map(Path::to_path_buf)
}

/// Trust `dir`'s folder for this process only.
pub fn trust_this_run(dir: &Path) {
    THIS_RUN.lock().unwrap().push(root(dir));
}

/// Remember that `dir`'s folder is trusted. Returns the folder.
pub fn trust(dir: &Path) -> std::io::Result<PathBuf> {
    let root = root(dir);
    let _lock = crate::lock::edit_lock();
    let mut folders = list();
    if !folders.contains(&root) {
        folders.push(root.clone());
        save(&folders)?;
    }
    Ok(root)
}

/// Forget it. Returns whether it was there.
pub fn forget(dir: &Path) -> std::io::Result<bool> {
    let (root, dir) = (root(dir), canonical(dir));
    let _lock = crate::lock::edit_lock();
    let mut folders = list();
    let before = folders.len();
    folders.retain(|f| *f != root && *f != dir);
    if folders.len() == before {
        return Ok(false);
    }
    save(&folders)?;
    Ok(true)
}

fn save(folders: &[PathBuf]) -> std::io::Result<()> {
    crate::private_state_dir()?;
    let all: Vec<String> = folders.iter().map(|f| f.display().to_string()).collect();
    crate::settings::write_whole(&file(), &json!({ "folders": all }))
}

/// Settings that change how KodAct looks, spends or words things, and no more: used from a folder
/// that isn't trusted. A setting not listed is held back, so a new one is until it is judged.
const HARMLESS: &[&str] = &[
    "$schema",
    "model",
    "smallFastModel",
    "effortLevel",
    "outputStyle",
    "theme",
    "tuiStyle",
    "alwaysThinkingEnabled",
    "autoCompactEnabled",
    "autoCompactWindow",
    "compaction",
    "prompt",
    "reminders",
    "nudges",
    "carryReasoning",
    "modelLimits",
    "modelPricing",
    "maxParallelAgents",
    "maxConcurrentRequests",
    "skillOverrides",
    "disableSkillShellExecution",
    "disabledMcpjsonServers",
];
/// The same, one level down.
const HARMLESS_IN: &[(&str, &[&str])] = &[
    ("permissions", &["deny", "ask", "disableBypassPermissionsMode"]),
    ("verification", &["enabled", "commands", "maxReminders", "finishCheck", "syntaxCheck"]),
];
/// Never used from a project's shared settings, trusted or not: left for those who say so.
const NEVER_SHARED: &[&str] = &["apiKeyHelper", "baseUrl", "enableAllProjectMcpServers", "enabledMcpjsonServers"];

/// `value`, a project's settings, as (what is used without trust, what is held back).
pub fn split(source: SettingSource, value: &Value) -> (Value, Value) {
    let (mut used, mut held) = (Map::new(), Map::new());
    for (k, v) in value.as_object().into_iter().flatten() {
        let inner = HARMLESS_IN.iter().find(|(n, _)| n == k).map(|(_, keys)| *keys);
        if let (Some(keys), Some(o)) = (inner, v.as_object()) {
            let (ok, not): (Map<_, _>, Map<_, _>) =
                o.clone().into_iter().partition(|(k, _)| keys.contains(&k.as_str()));
            for (part, into) in [(ok, &mut used), (not, &mut held)] {
                if !part.is_empty() {
                    into.insert(k.clone(), Value::Object(part));
                }
            }
        } else if HARMLESS.contains(&k.as_str())
            || (source == SettingSource::Project && NEVER_SHARED.contains(&k.as_str()))
        {
            used.insert(k.clone(), v.clone());
        } else {
            held.insert(k.clone(), v.clone());
        }
    }
    (Value::Object(used), Value::Object(held))
}

/// The names of what is held back, as `kodact config` spells them: `hooks`, `permissions.allow`.
pub fn names(held: &Value) -> Vec<String> {
    let mut out = vec![];
    for (k, v) in held.as_object().into_iter().flatten() {
        match v.as_object().filter(|_| HARMLESS_IN.iter().any(|(n, _)| n == k)) {
            Some(o) => out.extend(o.keys().map(|i| format!("{k}.{i}"))),
            None => out.push(k.clone()),
        }
    }
    out
}

/// Before a settings file is written for the person (`kodact config set`, "always allow"): does
/// the folder it belongs to hold nothing of anyone else's that trust would turn on? Then what is
/// written is the person's own, and the folder becomes theirs once it is there.
pub(crate) fn becomes_own(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let project = dir.parent()?;
    let is_project = matches!(path.file_name()?.to_str()?, "settings.json" | "settings.local.json")
        && matches!(dir.file_name()?.to_str()?, ".kodact" | ".forge")
        && canonical(dir) != canonical(&crate::kodact_home());
    if !is_project || is_trusted(project) {
        return None;
    }
    let brings = ["skills", "commands", "agents", "plugins"]
        .iter()
        .any(|kind| crate::resource_dirs(kind, project).iter().any(|(s, d)| *s == crate::Scope::Project && d.exists()));
    let holds = [("settings.json", SettingSource::Project), ("settings.local.json", SettingSource::Local)].iter().any(
        |(f, source)| {
            let Ok(text) = std::fs::read_to_string(dir.join(f)) else { return false };
            serde_json::from_str::<Value>(&text).is_ok_and(|v| split(*source, &v).1 != json!({}))
        },
    );
    (!brings && !holds).then(|| project.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_runs_or_grants_is_held_back_and_what_restricts_is_used() {
        let v = json!({
            "model": "m",
            "hooks": {"SessionStart": []},
            "permissions": {"allow": ["Bash"], "deny": ["Read(.env)"], "defaultMode": "bypassPermissions"},
            "verification": {"commands": ["make test"], "formatters": {"py": ["x"]}},
            "disableAllHooks": true,
            "somethingNew": 1,
            "apiKeyHelper": "x",
        });
        let (used, held) = split(SettingSource::Project, &v);
        assert_eq!(
            used,
            json!({"model": "m", "permissions": {"deny": ["Read(.env)"]}, "verification": {"commands": ["make test"]}, "apiKeyHelper": "x"})
        );
        let mut n = names(&held);
        n.sort();
        assert_eq!(
            n,
            [
                "disableAllHooks",
                "hooks",
                "permissions.allow",
                "permissions.defaultMode",
                "somethingNew",
                "verification.formatters"
            ]
        );
        // The same helper in the local file would run, so a repository that ships one is held back.
        assert_eq!(names(&split(SettingSource::Local, &json!({"apiKeyHelper": "x"})).1), ["apiKeyHelper"]);
    }
}
