//! The names of KodAct's settings, to say when a file spells one wrong: `permisions.allow` set
//! nothing, and nothing said so.

use serde_json::Value;

/// Settings at the top of a settings file.
const TOP: &[&str] = &[
    "$schema",
    "advisorModel",
    "alwaysThinkingEnabled",
    "apiKeyHelper",
    "autoCompactEnabled",
    "autoCompactWindow",
    "autonomous",
    "baseUrl",
    "carryReasoning",
    "compaction",
    "disableAllHooks",
    "disableSkillShellExecution",
    "disabledMcpjsonServers",
    "edit",
    "effortLevel",
    "enableAllProjectMcpServers",
    "enabledMcpjsonServers",
    "endpoints",
    "env",
    "fastMode",
    "gemini",
    "goalCheckModel",
    "hooks",
    "maxConcurrentRequests",
    "maxParallelAgents",
    "mcpServers",
    "model",
    "modelLimits",
    "modelPricing",
    "nudges",
    "openai",
    "outputStyle",
    "permissions",
    "pluginDirs",
    "prompt",
    "reminders",
    "requestParams",
    "respondToBashCommands",
    "sandbox",
    "skillOverrides",
    "smallFastModel",
    "statusLine",
    "theme",
    "tools",
    "tuiStyle",
    "verification",
    "webSearch",
];

/// What the settings that are groups of others hold. The rest take names of the person's own.
const GROUPS: &[(&str, &[&str])] = &[
    ("compaction", &["background", "keepRecent", "model"]),
    ("edit", &["lineRanges", "withoutRead"]),
    ("gemini", &["apiKeyHelper", "authHeader", "baseUrl"]),
    ("openai", &["apiKeyHelper", "authHeader", "baseUrl"]),
    ("permissions", &["additionalDirectories", "allow", "ask", "defaultMode", "deny", "disableBypassPermissionsMode"]),
    ("prompt", &["envSnapshot", "short"]),
    ("sandbox", &["mode", "network", "writableRoots"]),
    ("tools", &["checkpoint", "notes", "tasks"]),
    (
        "verification",
        &[
            "commands",
            "enabled",
            "finishCheck",
            "format",
            "formatters",
            "languageServer",
            "languageServerWaitMs",
            "languageServers",
            "maxReminders",
            "syntaxCheck",
        ],
    ),
    ("webSearch", &["provider", "toolType", "url"]),
];

/// A setting in `v` that KodAct doesn't have, and the one its name is a slip of, if any.
pub fn unknown_settings(v: &Value) -> Vec<(String, Option<String>)> {
    let mut out = vec![];
    for (name, value) in v.as_object().into_iter().flatten() {
        if !TOP.contains(&name.as_str()) {
            out.push((name.clone(), nearest(name, TOP).map(str::to_string)));
        }
        let Some((_, known)) = GROUPS.iter().find(|(g, _)| g == name) else { continue };
        for inner in value.as_object().into_iter().flatten().map(|(k, _)| k) {
            if !known.contains(&inner.as_str()) {
                let near = nearest(inner, known).map(|n| format!("{name}.{n}"));
                out.push((format!("{name}.{inner}"), near));
            }
        }
    }
    out
}

/// What to say about the settings in `v` whose name is a slip of a known one's. Others may be
/// another CLI's: files written for it load unchanged.
pub fn misspelled(v: &Value) -> Vec<String> {
    let slips = unknown_settings(v).into_iter().filter_map(|(name, near)| Some((name, near?)));
    slips.map(|(name, near)| format!("there is no setting {name}, so it does nothing. Did you mean {near}?")).collect()
}

fn nearest(name: &str, known: &[&'static str]) -> Option<&'static str> {
    let typed = name.to_lowercase();
    let reach = if typed.chars().count() < 5 { 1 } else { 2 };
    let by = known.iter().map(|k| (distance(&typed, &k.to_lowercase()), *k)).min()?;
    (by.0 <= reach).then_some(by.1)
}

/// How many letters to add, drop or change to turn `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let changed = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = changed.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_slip_is_named_and_a_strange_name_is_only_unknown() {
        let v = json!({"modle": "x", "permisions": {}, "permissions": {"alow": []}, "cleanupPeriodDays": 3,
            "env": {"modle": "1"}, "carryreasoning": true, "nudges": {"clock": true}});
        let said = misspelled(&v);
        assert_eq!(said.len(), 4, "{said:?}");
        for near in ["mean model?", "mean permissions?", "mean permissions.allow?", "mean carryReasoning?"] {
            assert!(said.iter().any(|s| s.contains(near)), "{near}: {said:?}");
        }
        assert!(unknown_settings(&v).contains(&("cleanupPeriodDays".into(), None)));
    }

    /// Every setting the code reads has its name here: one left out would be called unknown.
    #[test]
    fn every_setting_read_is_listed() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut read = vec![];
        let mut dirs: Vec<_> = std::fs::read_dir(crates).unwrap().flatten().map(|e| e.path().join("src")).collect();
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()) {
                if e.is_dir() {
                    dirs.push(e);
                } else if let Ok(text) = std::fs::read_to_string(&e) {
                    for call in ["settings.get(\"/", "settings.str(\"/", "settings.bool(\"/", "settings.strings(\"/"] {
                        read.extend(text.split(call).skip(1).filter_map(|t| t.split('"').next()).map(str::to_string));
                    }
                }
            }
        }
        assert!(read.len() > 20, "{read:?}");
        for r in read {
            let keys: Vec<&str> = r.split('/').take(2).collect();
            let whole = keys.iter().rev().fold(json!({}), |v, k| json!({ *k: v }));
            assert!(unknown_settings(&whole).is_empty(), "{r} is read but not listed in names.rs");
        }
    }
}
