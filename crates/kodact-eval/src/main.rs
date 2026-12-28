use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use kodact_eval::{load_tasks, render_compare, render_markdown, run_suite, Report, RunOptions};

/// Measure KodAct on a task suite (see docs/GOALS.md).
#[derive(Debug, Parser)]
#[command(name = "kodact-eval")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Run the suite and write report.json and report.md
    Run {
        /// Task directory
        #[arg(long, default_value = "evals/tasks")]
        tasks: PathBuf,
        /// The kodact binary under test
        #[arg(long, default_value = "target/release/kodact")]
        kodact: PathBuf,
        /// Name of this configuration (e.g. "baseline", "verify-loop")
        #[arg(long, default_value = "run")]
        label: String,
        /// Runs per task
        #[arg(long, default_value_t = 1)]
        repeat: u32,
        /// Tasks in parallel
        #[arg(short = 'j', long, default_value_t = 2)]
        jobs: usize,
        /// Output directory (default: evals/results/<label>)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Only tasks whose id, tag or pillar matches
        #[arg(long)]
        only: Vec<String>,
        /// Arguments passed to every kodact run (after `--`)
        #[arg(last = true)]
        kodact_args: Vec<String>,
    },
    /// Compare two reports (B relative to A)
    Compare { a: PathBuf, b: PathBuf },
    /// Check every task: fails before its reference solution, passes after
    Validate {
        #[arg(long, default_value = "evals/tasks")]
        tasks: PathBuf,
        #[arg(long)]
        only: Vec<String>,
    },
    /// List the tasks
    List {
        #[arg(long, default_value = "evals/tasks")]
        tasks: PathBuf,
    },
    /// Ask the finish check again on archived Harbor runs, and set its verdicts against the tests
    ReplayCheck {
        /// Harbor job folders, each with the report.md that evals/harbor/report.py writes
        #[arg(required = true, value_name = "JOB")]
        job_dirs: Vec<PathBuf>,
        /// The checking model (default: each run's own, from its agent/run.json)
        #[arg(long)]
        model: Option<String>,
        /// A file with the checker's rules in place of the check's own: a variant to measure
        #[arg(long)]
        prompt: Option<PathBuf>,
        /// Name of this replay; its results go to evals/results/<label>/
        #[arg(long, default_value = "replay")]
        label: String,
        /// Output directory (default: evals/results/<label>)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Checks in parallel
        #[arg(short = 'j', long, default_value_t = 4)]
        jobs: usize,
        /// Only trials with this outcome: passed, false-success or failed (repeatable)
        #[arg(long)]
        outcome: Vec<String>,
        /// At most this many checks: the first ones, after --outcome
        #[arg(long)]
        max: Option<usize>,
        /// The reply cap of every check (default: the live check's, else the model's)
        #[arg(long)]
        max_tokens: Option<u32>,
        /// Seconds a check may take
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// Settings for the endpoint, as kodact's --settings takes them (a path or inline JSON)
        #[arg(long)]
        settings: Option<String>,
        /// Say what would be asked, without asking the model
        #[arg(long)]
        dry_run: bool,
    },
}

fn read_report(p: &std::path::Path) -> anyhow::Result<Report> {
    let p = if p.is_dir() { p.join("report.json") } else { p.to_path_buf() };
    serde_json::from_str(&std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?)
        .with_context(|| format!("invalid report {}", p.display()))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Run { tasks, kodact, label, repeat, jobs, out, only, kodact_args } => {
            let mut list = load_tasks(&tasks, &only)?;
            anyhow::ensure!(!list.is_empty(), "no tasks found in {}", tasks.display());
            list.retain(|t| match kodact_eval::unmet(t) {
                Some(why) => {
                    eprintln!("kodact-eval: skipped {}: {why}", t.spec.id);
                    false
                }
                None => true,
            });
            let kodact = kodact_platform::path::canonicalize(&kodact)
                .with_context(|| format!("kodact binary not found: {}", kodact.display()))?;
            let out_dir = out.unwrap_or_else(|| PathBuf::from("evals/results").join(&label));
            std::fs::create_dir_all(&out_dir)?;
            let opts = RunOptions {
                kodact,
                args: kodact_args,
                env: vec![],
                label,
                out_dir: kodact_platform::path::canonicalize(&out_dir)?,
                repeat,
                jobs,
            };
            eprintln!("kodact-eval: {} task(s) x {} run(s), {} in parallel", list.len(), repeat, jobs);
            let report = run_suite(&list, &opts).await;
            std::fs::write(opts.out_dir.join("report.json"), serde_json::to_string_pretty(&report)?)?;
            let md = render_markdown(&report);
            std::fs::write(opts.out_dir.join("report.md"), &md)?;
            println!("{md}");
        }
        Cmd::Compare { a, b } => println!("{}", render_compare(&read_report(&a)?, &read_report(&b)?)),
        Cmd::Validate { tasks, only } => {
            let scratch = std::env::temp_dir().join(format!("kodact-eval-validate-{}", std::process::id()));
            let mut failed = 0;
            for t in load_tasks(&tasks, &only)? {
                if let Some(why) = kodact_eval::unmet(&t) {
                    println!("skip  {}: {why}", t.spec.id);
                    continue;
                }
                match kodact_eval::validate_task(&t, &scratch).await {
                    Ok(()) => println!("ok    {}", t.spec.id),
                    Err(e) => {
                        failed += 1;
                        println!("FAIL  {}: {e}", t.spec.id);
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&scratch);
            anyhow::ensure!(failed == 0, "{failed} task(s) invalid");
        }
        Cmd::List { tasks } => {
            for t in load_tasks(&tasks, &[])? {
                println!("{:<32} {:<14} {}", t.spec.id, t.spec.pillar, t.spec.instruction.lines().next().unwrap_or(""));
            }
        }
        Cmd::ReplayCheck {
            job_dirs,
            model,
            prompt,
            label,
            out,
            jobs,
            outcome,
            max,
            max_tokens,
            timeout,
            settings,
            dry_run,
        } => {
            use kodact_eval::replay;
            let wanted = outcome
                .iter()
                .map(|o| match o.as_str() {
                    "passed" => Ok("passed"),
                    "false-success" | "false success" => Ok("false success"),
                    "failed" | "failed otherwise" => Ok("failed otherwise"),
                    other => anyhow::bail!("--outcome {other}: passed, false-success or failed"),
                })
                .collect::<anyhow::Result<Vec<&str>>>()?;
            let loaded = job_dirs.iter().map(|d| replay::load_job(d)).collect::<anyhow::Result<Vec<_>>>()?;
            let mut cases: Vec<replay::Case> = loaded
                .iter()
                .flat_map(|j| j.cases.iter().cloned())
                .filter(|c| wanted.is_empty() || wanted.contains(&c.outcome.as_str()))
                .collect();
            if let Some(n) = max {
                cases.truncate(n);
            }
            if let Some(c) = cases.iter().find(|c| model.is_none() && c.model.is_none()) {
                anyhow::bail!("{}: its agent/run.json names no model; pass --model", c.trial);
            }
            eprintln!("kodact-eval: {}", replay::render_plan(&loaded, &cases));
            if dry_run {
                return Ok(());
            }
            let (rules, named) = match &prompt {
                Some(p) => (
                    std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display()))?,
                    format!("the file `{}`", p.display()),
                ),
                None => (kodact_engine::judge::EVALUATOR_PROMPT.to_string(), "the check's own".to_string()),
            };
            // The endpoint as a session in this folder would ask it: its settings, the model
            // limits and request fields they state.
            let mut so = kodact_config::SettingsOptions::new(&std::env::current_dir()?);
            so.flag = settings;
            let loaded_settings = kodact_config::load_settings(&so);
            for w in kodact_core::configure_endpoint(&loaded_settings, true) {
                eprintln!("kodact-eval: {w}");
            }
            let provider = kodact_core::make_provider(&loaded_settings, &[])
                .map_err(|e| anyhow::anyhow!("no endpoint for the check: {e}"))?;
            let opts = replay::Options { rules, model, max_tokens, timeout: Duration::from_secs(timeout), jobs };
            let results = replay::replay(cases, provider, &opts).await;
            let out_dir = out.unwrap_or_else(|| PathBuf::from("evals/results").join(&label));
            std::fs::create_dir_all(&out_dir)?;
            let mut lines = String::new();
            for r in &results {
                lines += &serde_json::to_string(r)?;
                lines.push('\n');
            }
            std::fs::write(out_dir.join("replay.jsonl"), lines)?;
            let md = replay::render(&results, &loaded, &named);
            std::fs::write(out_dir.join("replay.md"), &md)?;
            println!("{md}");
        }
    }
    Ok(())
}
