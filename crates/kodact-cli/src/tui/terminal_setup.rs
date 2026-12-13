//! `/terminal-setup install`: make Shift+Enter start a new line in terminals that don't report
//! it as its own key, by having the terminal send Alt+Enter (ESC, CR) for it, which KodAct
//! always reads as a new line. It edits only config files with a known, safe shape: VS Code's
//! (and its forks') `keybindings.json`, Alacritty's `alacritty.toml`, and `~/.tmux.conf`. A file
//! it changes is first copied to `<file>.kodact-backup`.

use std::path::{Path, PathBuf};

/// A terminal KodAct can configure, found from the environment it runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminal {
    /// VS Code or a fork; the name is its folder under the user config dir (`Code`, `Cursor`...).
    VsCode(&'static str),
    Alacritty,
}

/// What `/terminal-setup install` would add here, for `/terminal-setup` to show (empty when
/// KodAct can't set up this terminal itself).
pub fn install_note(env: &Env) -> String {
    let plan = env.plan();
    if plan.is_empty() {
        return String::new();
    }
    let mut out = "/terminal-setup install adds:".to_string();
    for c in plan {
        out.push_str(&format!("\n- {} to {}", c.what, c.path.display()));
    }
    out
}

/// What `install` would change, or changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub what: &'static str,
}

/// The environment the edits depend on: variables, home and platform.
pub struct Env<'a> {
    pub var: &'a dyn Fn(&str) -> Option<String>,
    pub home: PathBuf,
    pub os: &'static str,
}

impl Env<'_> {
    pub fn current() -> Env<'static> {
        Env {
            var: &|k| std::env::var(k).ok().filter(|v| !v.is_empty()),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_default(),
            os: std::env::consts::OS,
        }
    }

    fn config_dir(&self) -> PathBuf {
        match self.os {
            "macos" => self.home.join("Library/Application Support"),
            "windows" => (self.var)("APPDATA").map(PathBuf::from).unwrap_or_else(|| self.home.join("AppData/Roaming")),
            _ => (self.var)("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| self.home.join(".config")),
        }
    }

    /// The terminal this runs in, when KodAct knows how to set it up.
    pub fn terminal(&self) -> Option<Terminal> {
        let v = |k: &str| (self.var)(k);
        if v("TERM_PROGRAM").as_deref() == Some("vscode") {
            // The forks all say `vscode`: their own variables, or the path of their helper, tell them apart.
            let hint = [v("VSCODE_GIT_ASKPASS_NODE"), v("VSCODE_IPC_HOOK_CLI"), v("GIT_ASKPASS")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            let fork = if v("CURSOR_TRACE_ID").is_some() || hint.contains("cursor") {
                "Cursor"
            } else if hint.contains("windsurf") {
                "Windsurf"
            } else if hint.contains("vscodium") {
                "VSCodium"
            } else if hint.contains("code - insiders") || hint.contains("code-insiders") {
                "Code - Insiders"
            } else {
                "Code"
            };
            return Some(Terminal::VsCode(fork));
        }
        if v("ALACRITTY_SOCKET").is_some() || v("ALACRITTY_LOG").is_some() || v("TERM").as_deref() == Some("alacritty")
        {
            return Some(Terminal::Alacritty);
        }
        None
    }

    /// The files `install` would change here, with what it adds to each.
    pub fn plan(&self) -> Vec<Change> {
        let mut out = vec![];
        match self.terminal() {
            Some(Terminal::VsCode(app)) => out.push(Change {
                path: self.config_dir().join(app).join("User/keybindings.json"),
                what: "a Shift+Enter key binding for the integrated terminal",
            }),
            Some(Terminal::Alacritty) => out.push(Change {
                path: self.config_dir().join("alacritty/alacritty.toml"),
                what: "a Shift+Enter key binding",
            }),
            None => {}
        }
        if (self.var)("TMUX").is_some() {
            out.push(Change { path: self.home.join(".tmux.conf"), what: "tmux's extended keys" });
        }
        out
    }
}

const VSCODE_BINDING: &str = r#"{
    "key": "shift+enter",
    "command": "workbench.action.terminal.sendSequence",
    "args": { "text": "\u001b\r" },
    "when": "terminalFocus"
  }"#;

const ALACRITTY_BINDING: &str = "\n# Added by KodAct's /terminal-setup: Shift+Enter sends Alt+Enter, a new line.\n\
[[keyboard.bindings]]\nkey = \"Return\"\nmods = \"Shift\"\nchars = \"\\u001B\\r\"\n";

const TMUX_LINES: &[&str] = &["set -s extended-keys on", "set -as terminal-features 'xterm*:extkeys'"];

/// `text` with its `//` and `/* */` comments blanked out (same length, newlines kept), so
/// brackets can be found outside them.
fn mask_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        if in_str {
            if b[i] == b'\\' {
                i += 1;
            } else if b[i] == b'"' {
                in_str = false;
            }
            i += 1;
        } else if b[i] == b'"' {
            in_str = true;
            i += 1;
        } else if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            let end = text[i + 2..].find("*/").map(|e| i + 2 + e + 2).unwrap_or(b.len());
            for c in &mut out[i..end] {
                if *c != b'\n' {
                    *c = b' ';
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    // Only ASCII bytes were replaced, by spaces: still UTF-8 where the text was.
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// The file's new text, or `None` when it already has the setting.
fn edited(path: &Path, old: &str) -> Result<Option<String>, String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name == "keybindings.json" {
        if old.contains("workbench.action.terminal.sendSequence") && old.contains("shift+enter") {
            return Ok(None);
        }
        let body = old.trim();
        if body.is_empty() {
            return Ok(Some(format!("[\n  {VSCODE_BINDING}\n]\n")));
        }
        // The file may hold comments (it's JSONC, VS Code's own starts with one): the binding
        // goes first in the list, found outside comments and strings, the text around it untouched.
        let code = mask_comments(old);
        let (Some(open), Some(close)) = (code.find('['), code.rfind(']')) else {
            return Err(format!(
                "{} isn't a list of key bindings; add this to it yourself:\n{VSCODE_BINDING}",
                path.display()
            ));
        };
        let empty = code[open + 1..close].trim().is_empty();
        let sep = if empty { "" } else { "," };
        return Ok(Some(format!("{}\n  {VSCODE_BINDING}{sep}{}", &old[..=open], &old[open + 1..])));
    }
    if name == "alacritty.toml" {
        let lower = old.to_ascii_lowercase();
        if lower.contains("\\u001b\\r") && lower.contains("shift") {
            return Ok(None);
        }
        return Ok(Some(format!("{}{ALACRITTY_BINDING}", old)));
    }
    // ~/.tmux.conf
    let missing: Vec<&str> = TMUX_LINES.iter().copied().filter(|l| !old.contains(l)).collect();
    if missing.is_empty() {
        return Ok(None);
    }
    let lead = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
    Ok(Some(format!(
        "{old}{lead}# Added by KodAct's /terminal-setup: Shift+Enter reaches programs.\n{}\n",
        missing.join("\n")
    )))
}

/// Make the changes [`Env::plan`] lists; what was done, file by file.
pub fn install(env: &Env) -> Result<String, String> {
    let plan = env.plan();
    if plan.is_empty() {
        return Err("KodAct can't set up this terminal itself (it edits VS Code and its forks, Alacritty and \
                    tmux). Run /terminal-setup for what to change by hand."
            .into());
    }
    let mut lines = vec![];
    for c in plan {
        let old = match std::fs::read_to_string(&c.path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("Could not read {}: {e}", c.path.display())),
        };
        let Some(new) = edited(&c.path, &old)? else {
            lines.push(format!("{}: already set.", c.path.display()));
            continue;
        };
        if let Some(dir) = c.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        }
        let mut note = String::new();
        if !old.is_empty() {
            let backup = PathBuf::from(format!("{}.kodact-backup", c.path.display()));
            std::fs::write(&backup, &old).map_err(|e| format!("Could not back up {}: {e}", c.path.display()))?;
            note = format!(" (the old file is at {})", backup.display());
        }
        std::fs::write(&c.path, new).map_err(|e| format!("Could not write {}: {e}", c.path.display()))?;
        lines.push(format!("{}: added {}{note}.", c.path.display(), c.what));
    }
    let tmux = env.plan().iter().any(|c| c.path.ends_with(".tmux.conf"));
    let mut out = lines.join("\n");
    out.push_str("\n\nShift+Enter starts a new line once the terminal reloads its settings");
    out.push_str(if tmux { " (for tmux: `tmux source-file ~/.tmux.conf`)." } else { "." });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(vars: &'static [(&'static str, &'static str)], home: &Path) -> Env<'static> {
        let var: &'static dyn Fn(&str) -> Option<String> =
            Box::leak(Box::new(move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())));
        Env { var, home: home.to_path_buf(), os: "linux" }
    }

    #[test]
    fn forks_of_vs_code_and_alacritty_are_told_apart() {
        let home = Path::new("/h");
        assert_eq!(env_of(&[("TERM_PROGRAM", "vscode")], home).terminal(), Some(Terminal::VsCode("Code")));
        let cursor = env_of(&[("TERM_PROGRAM", "vscode"), ("VSCODE_GIT_ASKPASS_NODE", "/opt/Cursor/cursor")], home);
        assert_eq!(cursor.terminal(), Some(Terminal::VsCode("Cursor")));
        assert_eq!(env_of(&[("ALACRITTY_SOCKET", "/s")], home).terminal(), Some(Terminal::Alacritty));
        assert_eq!(env_of(&[("TERM_PROGRAM", "WezTerm")], home).terminal(), None);
        let plan = env_of(&[("TERM_PROGRAM", "vscode"), ("TMUX", "/t")], home).plan();
        assert_eq!(plan[0].path, Path::new("/h/.config/Code/User/keybindings.json"));
        assert_eq!(plan[1].path, Path::new("/h/.tmux.conf"));
    }

    #[test]
    fn edits_keep_what_is_there_and_happen_once() {
        let kb = Path::new("keybindings.json");
        // VS Code's own file starts with a comment holding a `[`; the last entry ends in a comment.
        let with_comments =
            "// Place your key bindings [here]\n[\n  { \"key\": \"ctrl+k\", \"command\": \"x\" } // mine\n]\n";
        let new = edited(kb, with_comments).unwrap().unwrap();
        assert!(new.starts_with("// Place your key bindings [here]\n[\n  {\n    \"key\": \"shift+enter\""), "{new}");
        assert!(new.contains("\"when\": \"terminalFocus\"\n  },\n  { \"key\": \"ctrl+k\""), "{new}");
        assert!(new.ends_with("} // mine\n]\n"), "{new}");
        let parsed: serde_json::Value =
            serde_json::from_str(&mask_comments(&new)).expect("still valid once comments go");
        assert_eq!(parsed.as_array().unwrap().len(), 2);
        assert_eq!(edited(kb, &new).unwrap(), None, "a second run changes nothing");
        let fresh = edited(kb, "").unwrap().unwrap();
        let v: serde_json::Value = serde_json::from_str(&fresh).unwrap();
        assert_eq!(v[0]["args"]["text"], "\u{1b}\r");
        let v: serde_json::Value = serde_json::from_str(&edited(kb, "[]").unwrap().unwrap()).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);

        let tmux = Path::new(".tmux.conf");
        let new = edited(tmux, "set -g mouse on").unwrap().unwrap();
        assert!(new.starts_with("set -g mouse on\n#") && new.contains("extended-keys on"), "{new}");
        assert_eq!(edited(tmux, &new).unwrap(), None);

        let ala = Path::new("alacritty.toml");
        let new = edited(ala, "[font]\nsize = 12\n").unwrap().unwrap();
        assert!(new.starts_with("[font]\nsize = 12\n") && new.contains("[[keyboard.bindings]]"));
        assert_eq!(edited(ala, &new).unwrap(), None);
    }
}
