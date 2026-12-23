//! Plugins: a directory bundling commands, agents, skills, output styles,
//! hooks and MCP servers, loaded with `--plugin-dir` (or the `pluginDirs`
//! setting). Its manifest is `.kodact-plugin/plugin.json`, the reference CLI's
//! `.claude-plugin/plugin.json`, or `plugin.json` (`name`, `description`,
//! `version`, and optionally `hooks` and `mcpServers`, inline or as a path);
//! without one, the directory's name is used.
//!
//! `${KODACT_PLUGIN_ROOT}` (or `${CLAUDE_PLUGIN_ROOT}`) in its hooks and MCP
//! servers is the plugin's folder, and `${KODACT_PLUGIN_DATA}` (or
//! `${CLAUDE_PLUGIN_DATA}`) a folder of its own that survives updates.
//!
//! The layout:
//! - `commands/*.md` become `/<plugin>:<name>`;
//! - `agents/*.md`;
//! - `skills/<name>/SKILL.md` become `<plugin>:<name>`;
//! - `output-styles/*.md`;
//! - `hooks/hooks.json`, shaped like the settings `hooks` object;
//! - `.mcp.json`. These servers start without the `.mcp.json` approval
//!   step, since the user chose the plugin.

use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub version: Option<String>,
    pub dir: PathBuf,
    /// The manifest as written (`Null` without one).
    pub manifest: Value,
}

impl Plugin {
    /// The plugin's hooks (the settings `hooks` shape): those the manifest gives (inline, a path in
    /// the plugin, or a list of them) and `hooks/hooks.json`.
    pub fn hooks(&self) -> Option<Value> {
        let mut out = serde_json::Map::new();
        for v in self.parts("hooks", "hooks/hooks.json").into_iter().flatten() {
            let v = v.get("hooks").cloned().unwrap_or(v);
            for (event, list) in v.as_object().into_iter().flatten() {
                match (out.get_mut(event).and_then(Value::as_array_mut), list) {
                    (Some(have), Value::Array(more)) => {
                        for m in more {
                            if !have.contains(m) {
                                have.push(m.clone());
                            }
                        }
                    }
                    (Some(_), _) => {}
                    // The reference CLI's files carry a `description` beside the events.
                    (None, Value::String(_)) if event == "description" => {}
                    (None, l) => {
                        out.insert(event.clone(), l.clone());
                    }
                }
            }
        }
        let mut v = Value::Object(out);
        self.fill(&mut v, true);
        v.as_object().is_some_and(|o| !o.is_empty()).then_some(v)
    }

    /// The plugin's MCP servers as `--mcp-config` JSON text: those of the manifest's `mcpServers`
    /// (inline, a path in the plugin, or a list of them), then those of `.mcp.json`.
    pub fn mcp_config(&self) -> Option<String> {
        let parts: Vec<Value> = self.parts("mcpServers", ".mcp.json").into_iter().flatten().collect();
        if parts.is_empty() {
            return None;
        }
        let mut servers = serde_json::Map::new();
        for v in parts {
            let v = v.get("mcpServers").cloned().unwrap_or(v);
            for (name, server) in v.as_object().into_iter().flatten() {
                servers.entry(name.clone()).or_insert_with(|| server.clone());
            }
        }
        let mut v = serde_json::json!({ "mcpServers": servers });
        self.fill(&mut v, false);
        Some(v.to_string())
    }

    /// What the manifest gives under `key`, then the plugin's `usual` file; or why one can't be read.
    fn parts(&self, key: &str, usual: &str) -> Vec<Result<Value, String>> {
        let mut out = vec![];
        let mut files = vec![];
        match self.manifest.get(key) {
            Some(Value::Array(a)) => a.iter().collect(),
            Some(v) => vec![v],
            None => vec![],
        }
        .into_iter()
        .for_each(|v| match v {
            Value::String(p) => files.push(p.trim_start_matches("./").to_string()),
            Value::Object(_) => out.push(Ok(v.clone())),
            _ => out.push(Err(format!("{key} in its manifest is neither an object nor a path"))),
        });
        if !files.iter().any(|f| f == usual) && self.dir.join(usual).is_file() {
            files.push(usual.to_string());
        }
        out.extend(files.iter().map(|f| self.read_json(f)));
        out
    }

    /// What of the plugin can't be loaded, and why: a broken `hooks.json` was skipped in silence,
    /// and the guard in it never ran.
    pub fn problems(&self) -> Vec<String> {
        let mut out = vec![];
        for (key, usual, what) in [("hooks", "hooks/hooks.json", "hooks"), ("mcpServers", ".mcp.json", "MCP servers")] {
            let bad = self.parts(key, usual).into_iter().filter_map(Result::err);
            out.extend(bad.map(|e| format!("{e}; its {what} there are not loaded")));
        }
        for kind in ["commands", "agents", "skills", "output-styles"] {
            let missing = self.component_dirs(kind).into_iter().skip(1).filter(|d| !d.exists());
            out.extend(missing.map(|d| {
                let rel = d.strip_prefix(&self.dir).unwrap_or(&d).display().to_string();
                format!("{rel}, which its manifest lists under {kind}, is not there")
            }));
        }
        out
    }

    /// Where the plugin keeps `kind` (`skills`, `commands`, `agents`, `output-styles`): its `<kind>/`
    /// folder, plus any paths its manifest gives for that key (a string or a list), as the reference
    /// CLI reads them: a folder, one `.md` file, or one skill's own folder.
    pub fn component_dirs(&self, kind: &str) -> Vec<PathBuf> {
        let mut out = vec![self.dir.join(kind)];
        let extra: Vec<&str> = match self.manifest.get(kind) {
            Some(Value::String(p)) => vec![p.as_str()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        for p in extra {
            let d = self.dir.join(p.trim_start_matches("./"));
            // Only inside the plugin.
            if d.starts_with(&self.dir) && !p.contains("..") && !out.contains(&d) {
                out.push(d);
            }
        }
        out
    }

    /// The `.md` files of one of [`component_dirs`]: itself, or those directly in it.
    ///
    /// [`component_dirs`]: Plugin::component_dirs
    pub fn md_files(at: &Path) -> Vec<PathBuf> {
        let md = |p: &PathBuf| p.extension().is_some_and(|x| x == "md");
        let mut files: Vec<PathBuf> = match std::fs::read_dir(at) {
            Ok(rd) => rd.flatten().map(|e| e.path()).filter(md).collect(),
            Err(_) => Some(at.to_path_buf()).filter(|p| p.is_file() && md(p)).into_iter().collect(),
        };
        files.sort();
        files
    }

    /// The plugin's own folder for data that survives updates ([`data_dir`]).
    pub fn data_dir(&self) -> PathBuf {
        data_dir(&self.name)
    }

    fn read_json(&self, rel: &str) -> Result<Value, String> {
        if rel.split('/').any(|p| p == "..") || Path::new(rel).is_absolute() {
            return Err(format!("{rel} is outside the plugin"));
        }
        let text = std::fs::read_to_string(self.dir.join(rel)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{rel} is not there"),
            _ => format!("{rel} can't be read ({e})"),
        })?;
        let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{rel} is not valid JSON ({e})"))?;
        if v.is_object() {
            Ok(v)
        } else {
            Err(format!("{rel} is not a JSON object"))
        }
    }

    /// Put the plugin's folders in every string of `v`. `shell`: a `command` is a shell's, so a
    /// folder with a space in it is quoted where the command doesn't.
    fn fill(&self, v: &mut Value, shell: bool) {
        match v {
            Value::String(s) => *s = self.fill_text(s),
            Value::Array(a) => a.iter_mut().for_each(|x| self.fill(x, shell)),
            Value::Object(o) => o.iter_mut().for_each(|(k, x)| match x {
                Value::String(s) if shell && k == "command" => *s = self.fill_text(&quote_bare_folders(s, &self.dir)),
                x => self.fill(x, shell),
            }),
            _ => {}
        }
    }

    /// `text` with `${KODACT_PLUGIN_ROOT}` / `${KODACT_PLUGIN_DATA}` (and the
    /// reference CLI's names for them) replaced by the plugin's folders.
    pub fn fill_text(&self, text: &str) -> String {
        if !text.contains("_PLUGIN_") {
            return text.to_string();
        }
        let root = self.dir.display().to_string();
        let mut out = text.replace("${KODACT_PLUGIN_ROOT}", &root).replace("${CLAUDE_PLUGIN_ROOT}", &root);
        if out.contains("_PLUGIN_DATA}") {
            let data = self.data_dir();
            let _ = std::fs::create_dir_all(&data);
            let data = data.display().to_string();
            out = out.replace("${KODACT_PLUGIN_DATA}", &data).replace("${CLAUDE_PLUGIN_DATA}", &data);
        }
        out
    }
}

/// `command` with each `${…_PLUGIN_ROOT}` outside quotes in quotes, when `dir` has characters a shell
/// would split or expand.
fn quote_bare_folders(command: &str, dir: &Path) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/\\:._-+@,".contains(c);
    if dir.display().to_string().chars().all(plain) {
        return command.to_string();
    }
    let (mut out, mut rest, mut quote) = (String::new(), command, None);
    while let Some(c) = rest.chars().next() {
        let var = ["${KODACT_PLUGIN_ROOT}", "${CLAUDE_PLUGIN_ROOT}"].into_iter().find(|v| rest.starts_with(v));
        if let Some(v) = var {
            out.push_str(&if quote.is_none() { format!("\"{v}\"") } else { v.to_string() });
            rest = &rest[v.len()..];
            continue;
        }
        match quote {
            Some(q) if q == c => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            _ => {}
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A plugin's own folder for data that survives updates, by its name. Made
/// when something first refers to it.
pub fn data_dir(plugin: &str) -> PathBuf {
    kodact_config::state_dir().join("plugin-data").join(plugin)
}

pub fn load_plugin(dir: &Path) -> Result<Plugin, String> {
    let dir = kodact_platform::path::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let manifest = [
        dir.join(".kodact-plugin").join("plugin.json"),
        dir.join(".claude-plugin").join("plugin.json"),
        dir.join("plugin.json"),
    ]
    .into_iter()
    .find(|p| p.is_file());
    let meta: Value = match &manifest {
        Some(p) => {
            serde_json::from_str(std::fs::read_to_string(p).map_err(|e| e.to_string())?.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("{}: {e}", p.display()))?
        }
        None => Value::Null,
    };
    let name = meta
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_default();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("plugin name {name:?}: use letters, digits, '-' and '_'"));
    }
    Ok(Plugin {
        name,
        description: meta.get("description").and_then(Value::as_str).unwrap_or_default().to_string(),
        version: meta.get("version").and_then(Value::as_str).map(str::to_string),
        dir,
        manifest: meta,
    })
}

pub fn load_plugins(dirs: &[PathBuf], warnings: &mut Vec<String>) -> Vec<Plugin> {
    let mut out: Vec<Plugin> = vec![];
    for d in dirs {
        match load_plugin(d) {
            Ok(p) if out.iter().any(|o| o.name == p.name) => {
                warnings.push(format!("plugin {} loaded twice; keeping the first ({})", p.name, d.display()))
            }
            Ok(p) => {
                warnings.extend(p.problems().into_iter().map(|e| format!("plugin {}: {e}", p.name)));
                out.push(p)
            }
            Err(e) => warnings.push(format!("plugin: {e}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_and_components() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("my-plugin");
        std::fs::create_dir_all(p.join(".kodact-plugin")).unwrap();
        std::fs::create_dir_all(p.join("hooks")).unwrap();
        std::fs::write(p.join(".kodact-plugin/plugin.json"), r#"{"name": "tools-kit", "version": "1.0.0"}"#).unwrap();
        std::fs::write(p.join("hooks/hooks.json"), r#"{"hooks": {"Stop": []}}"#).unwrap();
        std::fs::write(p.join(".mcp.json"), "{}").unwrap();
        let bare = d.path().join("bare_one");
        std::fs::create_dir_all(&bare).unwrap();
        let mut w = vec![];
        let plugins = load_plugins(&[p.clone(), bare, d.path().join("missing")], &mut w);
        assert_eq!(plugins.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["tools-kit", "bare_one"]);
        assert_eq!(plugins[0].version.as_deref(), Some("1.0.0"));
        assert_eq!(plugins[0].hooks().unwrap(), serde_json::json!({"Stop": []}));
        assert!(plugins[0].mcp_config().is_some() && plugins[1].mcp_config().is_none());
        assert_eq!(w.len(), 1, "{w:?}");
    }

    #[test]
    fn reference_cli_plugins_load_with_their_paths_filled_in() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("cc-plugin");
        std::fs::create_dir_all(p.join(".claude-plugin")).unwrap();
        std::fs::write(
            p.join(".claude-plugin/plugin.json"),
            r#"{"name": "formatter", "version": "2.0.0",
                "hooks": {"PostToolUse": [{"matcher": "Write", "hooks": [{"type": "command", "command": "\"${CLAUDE_PLUGIN_ROOT}/fmt.sh\""}]}]},
                "mcpServers": {"db": {"command": "${CLAUDE_PLUGIN_ROOT}/db", "args": ["--data", "${KODACT_PLUGIN_DATA}"]}}}"#,
        )
        .unwrap();
        let mut w = vec![];
        let plugin = load_plugins(std::slice::from_ref(&p), &mut w).remove(0);
        assert_eq!((plugin.name.as_str(), plugin.version.as_deref()), ("formatter", Some("2.0.0")));
        let root = plugin.dir.display().to_string();
        let hooks = plugin.hooks().unwrap();
        assert_eq!(hooks["PostToolUse"][0]["hooks"][0]["command"], format!("\"{root}/fmt.sh\""));
        let mcp: Value = serde_json::from_str(&plugin.mcp_config().unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["db"]["command"], format!("{root}/db"));
        assert_eq!(mcp["mcpServers"]["db"]["args"][1], plugin.data_dir().display().to_string());
        assert!(w.is_empty(), "{w:?}");
    }
}
