//! Trusting a folder: the question before an interactive session, and `kodact trust`.

use std::io::Write;
use std::path::{Path, PathBuf};

use kodact_config::trust;

use crate::args::Opts;
use crate::exit::{self, Fail};
use crate::term;

fn show(folder: &Path, asks: &[String]) {
    outln!("{}", term::bold(&format!("{} has its own KodAct settings. They would:", folder.display())));
    const MOST: usize = 12;
    for a in asks.iter().take(MOST) {
        outln!("  • {a}");
    }
    if asks.len() > MOST {
        outln!("  • and {} more, in its .kodact and .claude folders", asks.len() - MOST);
    }
}

/// Before an interactive session: ask about a folder whose own files would run or allow something.
/// "No" starts the session without them, and the question comes back next time.
pub fn ask(o: &Opts) -> Result<(), Fail> {
    let Ok(cwd) = std::env::current_dir() else { return Ok(()) };
    if o.bare || o.safe_mode || o.restricted || trust::is_trusted(&cwd) {
        return Ok(());
    }
    let asks = kodact_core::trust::asks_for(&cwd);
    if asks.is_empty() {
        return Ok(());
    }
    show(&trust::root(&cwd), &asks);
    outln!("Say yes only if you know who wrote them. No starts KodAct without them.");
    print!("Trust this folder? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| Fail::config(format!("cannot read the answer: {e}")))?;
    if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        if let Err(e) = trust::trust(&cwd) {
            trust::trust_this_run(&cwd);
            eprintln!("{} trusted for this session only: {e}", term::yellow("kodact: warning:"));
        }
    }
    Ok(())
}

/// `kodact trust [PATH] [--remove | --list]`.
pub fn run(path: Option<PathBuf>, remove: bool, list: bool) -> Result<i32, Fail> {
    if list {
        for f in trust::list() {
            outln!("{}", f.display());
        }
        return Ok(exit::OK);
    }
    let dir = path.unwrap_or_else(|| PathBuf::from("."));
    if !dir.is_dir() {
        return Err(Fail::usage(format!("{} is not a folder", dir.display())));
    }
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    let failed = |e: std::io::Error| Fail::config(format!("cannot write the list of trusted folders: {e}"));
    if remove {
        let was = trust::forget(&dir).map_err(failed)?;
        let root = trust::root(&dir);
        if !was {
            outln!("{} was not trusted.", root.display());
        } else if trust::is_trusted(&dir) {
            outln!(
                "{} is off the list, and still trusted: a folder above it is, or KODACT_TRUST_FOLDER is set.",
                root.display()
            );
        } else {
            outln!("{} is no longer trusted.", root.display());
        }
        return Ok(exit::OK);
    }
    let asks = kodact_core::trust::asks_for(&dir);
    if !asks.is_empty() {
        show(&trust::root(&dir), &asks);
    }
    let root = trust::trust(&dir).map_err(failed)?;
    outln!("Trusted {} and the folders in it. `kodact trust --remove` undoes it.", root.display());
    Ok(exit::OK)
}
