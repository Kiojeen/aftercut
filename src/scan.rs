use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rayon::prelude::*;
use serde::Serialize;
use walkdir::{DirEntry, WalkDir};

use crate::check::{Verdict, check};

/// Rebuilt by their owners, so damage there costs nothing.
const DISPOSABLE: &[&str] = &["node_modules", "target", ".cache", "Cache", "CacheStorage", "Code Cache", "GPUCache", "__pycache__", ".gradle", "Trash"];

#[derive(Debug, Serialize)]
pub struct Finding {
    pub path: PathBuf,
    pub modified: i64,
    #[serde(flatten)]
    pub verdict: Verdict,
    pub advice: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    /// Damaged first, then suspect.
    pub findings: Vec<Finding>,
    pub intact: usize,
    pub unknown: Vec<PathBuf>,
    pub unreadable: usize,
}

impl Report {
    pub fn damaged(&self) -> usize {
        self.findings.iter().filter(|f| matches!(f.verdict, Verdict::Damaged(_))).count()
    }
}

/// Only build output when they sit next to one of these.
const OUTPUT: &[&str] = &["build", "dist", ".svelte-kit", ".next"];
const MANIFESTS: &[&str] = &["package.json", "build.gradle", "build.gradle.kts", "CMakeLists.txt", "pyproject.toml", "Cargo.toml"];

fn wanted(e: &DirEntry, all: bool) -> bool {
    if all || e.depth() == 0 || !e.file_type().is_dir() {
        return true;
    }
    let Some(name) = e.file_name().to_str() else { return true };
    let output = OUTPUT.contains(&name) && MANIFESTS.iter().any(|m| e.path().with_file_name(m).exists());
    !DISPOSABLE.contains(&name) && !output
}

/// Check every file under `roots` last modified between `from` and `to` (unix seconds).
pub fn scan(roots: &[PathBuf], from: i64, to: i64, all: bool) -> Report {
    let mut report = Report::default();
    let mut files = Vec::new();
    for root in roots {
        for entry in WalkDir::new(root).same_file_system(true).into_iter().filter_entry(|e| wanted(e, all)) {
            let Ok(entry) = entry else {
                report.unreadable += 1;
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
            let Some(t) = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64) else { continue };
            if (from..=to).contains(&t) {
                files.push((entry.into_path(), t));
            }
        }
    }
    let results: Vec<_> = files.into_par_iter().map(|(p, t)| (check(&p), p, t)).collect();
    for (result, path, modified) in results {
        match result {
            Ok(Verdict::Intact) => report.intact += 1,
            Ok(Verdict::Unknown) => report.unknown.push(path),
            Ok(verdict) => {
                let advice = advice(&path);
                report.findings.push(Finding { path, modified, verdict, advice });
            }
            Err(_) => report.unreadable += 1,
        }
    }
    report.findings.sort_by_key(|f| (!matches!(f.verdict, Verdict::Damaged(_)), f.path.clone()));
    report.unknown.sort();
    report
}

fn advice(path: &Path) -> String {
    if let Some(git) = path.ancestors().find(|a| a.file_name().is_some_and(|n| n == ".git"))
        && let Some(repo) = git.parent()
    {
        let repo = repo.display();
        let inside = path.strip_prefix(git).unwrap_or(path);
        if inside == Path::new("index") {
            return format!("Move this file away, then run: git -C '{repo}' reset");
        }
        return format!("Copy the whole repository first. Move this file away, then run: git -C '{repo}' fetch && git -C '{repo}' fsck --full");
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return String::new() };
    let copies = [format!("{name}~"), format!("{name}.bak"), format!("{name}.old"), format!("{name}.backup"), format!("{name}.orig")];
    for c in copies {
        let c = path.with_file_name(c);
        if c.metadata().is_ok_and(|m| m.len() > 0) && !matches!(check(&c), Ok(Verdict::Damaged(_)) | Err(_)) {
            return format!("An older copy exists: {}", c.display());
        }
    }
    let tracked = path.ancestors().skip(1).find(|a| a.join(".git").exists());
    if let Some(repo) = tracked {
        return format!("Inside a git repository. If it was committed: git -C '{}' checkout -- '{}'", repo.display(), path.display());
    }
    "Restore it from a backup or snapshot, or let the program recreate it.".into()
}
