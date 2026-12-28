//! Finds the moments when the machine went down without shutting down.

use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// journald flushes to disk every 5 minutes, so the last entry can be this much older than the cut.
const JOURNAL_LAG: i64 = 5 * 60;

#[derive(Deserialize)]
struct Boot {
    boot_id: String,
    first_entry: i64,
    last_entry: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Cut {
    /// Last sign of life, in unix seconds.
    pub last_seen: i64,
    /// When the machine came back.
    pub back_at: i64,
}

impl Cut {
    /// Files last written in this window were in flight, or may still have been in memory.
    pub fn window(&self, minutes_before: i64) -> (i64, i64) {
        (self.last_seen - minutes_before * 60, (self.last_seen + JOURNAL_LAG).min(self.back_at))
    }
}

fn journal(args: &[&str]) -> Result<String> {
    let out = Command::new("journalctl")
        .args(["--no-pager", "-q"])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .context("cannot run journalctl (aftercut needs systemd, or use --since and --until)")?;
    if !out.status.success() {
        bail!("journalctl failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// True if the end of a boot's log shows an orderly shutdown.
pub fn ended_cleanly(tail: &str) -> bool {
    tail.lines().any(|l| {
        l.starts_with("Journal stopped")
            || l.contains("Shutting down.")
            || l.contains("System is rebooting")
            || l.contains("System is powering down")
            || l.starts_with("Unmounted /")
            || (l.starts_with("Reached target ")
                && ["Shutdown", "Power Off", "Power-Off", "Reboot", "Halt", "Unmount All"].iter().any(|t| l.contains(t)))
    })
}

/// Every unclean end the journal remembers, newest first.
pub fn find_cuts() -> Result<Vec<Cut>> {
    let boots: Vec<Boot> = serde_json::from_str(&journal(&["--list-boots", "-o", "json"])?)
        .context("cannot read the boot list from journalctl")?;
    let mut cuts = Vec::new();
    for pair in boots.windows(2) {
        let tail = journal(&["-b", &pair[0].boot_id, "-n", "300", "-o", "cat"])?;
        if !ended_cleanly(&tail) {
            cuts.push(Cut { last_seen: pair[0].last_entry / 1_000_000, back_at: pair[1].first_entry / 1_000_000 });
        }
    }
    cuts.reverse();
    Ok(cuts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_shutdown_messages() {
        assert!(ended_cleanly("foo\nUnmounted /home.\nboot.mount: Deactivated successfully."));
        assert!(ended_cleanly("Reached target System Power Off."));
        assert!(!ended_cleanly("wlan0: connected\nReached target Bluetooth Support."));
    }

    #[test]
    fn window_never_passes_the_next_boot() {
        let c = Cut { last_seen: 10_000, back_at: 10_060 };
        assert_eq!(c.window(10), (9_400, 10_060));
    }
}
