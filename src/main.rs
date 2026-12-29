#[cfg(feature = "gui")]
mod bidi;
#[cfg(feature = "gui")]
mod gui;

use std::path::PathBuf;
use std::process::Command;

use aftercut::check::Verdict;
use aftercut::cut::{Cut, find_cuts};
use aftercut::scan::{Report, scan};
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};

/// Find the files a power cut damaged. Only reads, never repairs.
#[derive(Parser)]
#[command(version, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    #[command(flatten)]
    scan: ScanArgs,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check files written around a cut (this is the default)
    Scan(ScanArgs),
    /// List the power cuts and crashes the journal remembers
    List,
    /// Run at login: checks once after a cut and sends a desktop notification
    Notify,
    /// Open the window
    #[cfg(feature = "gui")]
    Gui,
}

#[derive(Args)]
struct ScanArgs {
    /// Folders to check [default: your home folder]
    paths: Vec<PathBuf>,
    /// Which cut: 1 is the latest, 2 the one before
    #[arg(short, long, default_value_t = 1)]
    cut: usize,
    /// How many minutes before the cut to include
    #[arg(short, long, default_value_t = 10)]
    minutes: i64,
    /// Check a time range instead, like 2026-12-28T21:00
    #[arg(long, requires = "until")]
    since: Option<String>,
    #[arg(long, requires = "since")]
    until: Option<String>,
    /// Include caches, node_modules and build output
    #[arg(long)]
    all: bool,
    /// Also list files that could not be judged
    #[arg(short, long)]
    verbose: bool,
    #[arg(long)]
    json: bool,
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().context("cannot find your home folder")
}

pub fn show_time(t: i64) -> String {
    jiff::Timestamp::from_second(t)
        .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn parse_time(s: &str) -> Result<i64> {
    let t: jiff::civil::DateTime = s.parse().with_context(|| format!("cannot read the time `{s}`"))?;
    Ok(t.to_zoned(jiff::tz::TimeZone::system())?.timestamp().as_second())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        None => run_scan(cli.scan),
        Some(Cmd::Scan(a)) => run_scan(a),
        Some(Cmd::List) => {
            let cuts = find_cuts()?;
            for (n, c) in cuts.iter().enumerate() {
                println!("{}  last sign of life {}, back at {}", n + 1, show_time(c.last_seen), show_time(c.back_at));
            }
            if cuts.is_empty() {
                println!("No power cuts or crashes in the journal.");
            }
            Ok(())
        }
        Some(Cmd::Notify) => notify(),
        #[cfg(feature = "gui")]
        Some(Cmd::Gui) => gui::run(),
    }
}

fn run_scan(a: ScanArgs) -> Result<()> {
    let (from, to) = match (&a.since, &a.until) {
        (Some(s), Some(u)) => (parse_time(s)?, parse_time(u)?),
        _ => {
            let cuts = find_cuts()?;
            if cuts.is_empty() {
                println!("No power cuts or crashes in the journal.");
                return Ok(());
            }
            let Some(cut) = a.cut.checked_sub(1).and_then(|n| cuts.get(n)) else {
                bail!("the journal only remembers {} cut(s)", cuts.len());
            };
            eprintln!("Cut after {}, back at {}", show_time(cut.last_seen), show_time(cut.back_at));
            cut.window(a.minutes)
        }
    };
    eprintln!("Checking files written from {} to {}", show_time(from), show_time(to));
    let roots = if a.paths.is_empty() { vec![home()?] } else { a.paths };
    if let Some(p) = roots.iter().find(|p| !p.exists()) {
        bail!("{} does not exist", p.display());
    }
    let report = scan(&roots, from, to, a.all);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print(&report, a.verbose);
    }
    if report.damaged() > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn print(r: &Report, verbose: bool) {
    for f in &r.findings {
        let (label, why) = match &f.verdict {
            Verdict::Damaged(w) => ("DAMAGED", w),
            Verdict::Suspect(w) => ("suspect", w),
            _ => continue,
        };
        println!("{label}  {}\n         {why}\n         {}", f.path.display(), f.advice);
    }
    if verbose {
        for p in &r.unknown {
            println!("unknown  {}", p.display());
        }
    }
    let damaged = r.damaged();
    println!(
        "{damaged} damaged, {} suspect, {} intact, {} of a kind aftercut cannot judge",
        r.findings.len() - damaged,
        r.intact,
        r.unknown.len()
    );
    if r.unreadable > 0 {
        println!("{} files or folders could not be read", r.unreadable);
    }
}

fn notify() -> Result<()> {
    let Some(cut) = find_cuts()?.into_iter().next() else { return Ok(()) };
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or(home()?.join(".local/state")).join("aftercut");
    let seen = state.join("last-cut");
    if std::fs::read_to_string(&seen).is_ok_and(|s| s.trim() == cut.back_at.to_string()) {
        return Ok(());
    }
    let report = scan_cut(&cut)?;
    let (title, body) = match report.damaged() {
        0 => ("No damaged files found after the power cut".to_string(), format!("{} files checked out fine.", report.intact)),
        n => (format!("The power cut damaged {n} file(s)"), "Run `aftercut` to see which ones.".to_string()),
    };
    println!("{title}. {body}");
    Command::new("notify-send").args(["-a", "aftercut", &title, &body]).status().context("cannot run notify-send")?;
    std::fs::create_dir_all(&state)?;
    std::fs::write(seen, cut.back_at.to_string())?;
    Ok(())
}

pub fn scan_cut(cut: &Cut) -> Result<Report> {
    let (from, to) = cut.window(10);
    Ok(scan(&[home()?], from, to, false))
}
