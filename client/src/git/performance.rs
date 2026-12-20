//! Session-only counters. Never retain command arguments, paths or output.
use std::{
    collections::BTreeMap,
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Metric {
    Queue,
    Stage,
    Unstage,
    Commit,
    IndexReady,
    CommitReady,
    Changes,
    Diff,
    History,
    IndexRead,
    IndexParse,
    ApplyChanges,
    Render,
    Git(&'static str),
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub count: u64,
    pub last: Duration,
    pub total: Duration,
    pub peak: Duration,
}

// Odd generations are recording. Clearing or pausing discards in-flight samples.
static SESSION: AtomicU64 = AtomicU64::new(1);
static STATS: Mutex<BTreeMap<Metric, Stats>> = Mutex::new(BTreeMap::new());

pub fn enabled() -> bool {
    SESSION.load(Ordering::Relaxed) % 2 == 1
}

pub fn toggle() {
    let _guard = STATS.lock().unwrap_or_else(|e| e.into_inner());
    SESSION.fetch_add(1, Ordering::Relaxed);
}

pub fn clear() {
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    SESSION.fetch_add(2, Ordering::Relaxed);
    stats.clear();
}

pub fn snapshot() -> Vec<(Metric, Stats)> {
    let stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    stats.iter().map(|(&key, &value)| (key, value)).collect()
}

pub(crate) struct Sample {
    metric: Metric,
    session: u64,
    start: Instant,
}

impl Sample {
    pub(crate) fn begin(metric: Metric) -> Option<Self> {
        let session = SESSION.load(Ordering::Relaxed);
        (session % 2 == 1).then(|| Self {
            metric,
            session,
            start: Instant::now(),
        })
    }

    pub(crate) fn finish(&self) {
        let elapsed = self.start.elapsed();
        let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
        if SESSION.load(Ordering::Relaxed) != self.session {
            return;
        }
        let row = stats.entry(self.metric).or_default();
        row.count += 1;
        row.last = elapsed;
        row.total += elapsed;
        row.peak = row.peak.max(elapsed);
    }
}

pub struct Timer(Sample);

impl Timer {
    pub fn start(metric: Metric) -> Option<Self> {
        Sample::begin(metric).map(Self)
    }

    pub(crate) fn git(command: &Command) -> Option<Self> {
        if !enabled() {
            return None;
        }
        Self::start(Metric::Git(command_name(command)))
    }
}

fn command_name(command: &Command) -> &'static str {
    const NAMES: &[&str] = &[
        "add",
        "apply",
        "blame",
        "branch",
        "cat-file",
        "check-ignore",
        "check-ref-format",
        "checkout",
        "cherry-pick",
        "clean",
        "clone",
        "commit",
        "commit-tree",
        "config",
        "diff",
        "diff-tree",
        "fetch",
        "for-each-ref",
        "format-patch",
        "hash-object",
        "init",
        "log",
        "ls-files",
        "ls-remote",
        "ls-tree",
        "merge",
        "merge-base",
        "merge-file",
        "pull",
        "push",
        "read-tree",
        "rebase",
        "remote",
        "reset",
        "restore",
        "rev-list",
        "rev-parse",
        "revert",
        "rm",
        "show",
        "show-ref",
        "stash",
        "status",
        "switch",
        "symbolic-ref",
        "tag",
        "update-index",
        "update-ref",
        "worktree",
        "write-tree",
    ];
    let mut args = command.get_args();
    while let Some(arg) = args.next() {
        match arg.as_encoded_bytes() {
            b"-c" | b"-C" | b"--git-dir" | b"--work-tree" | b"-d" | b"--cd" | b"--exec" => {
                args.next();
            }
            b"--version" => return "--version",
            [b'-', ..] => continue,
            _ => {
                return NAMES
                    .iter()
                    .copied()
                    .find(|&name| arg == name)
                    .unwrap_or("…");
            }
        }
    }
    "…"
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.0.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_exclude_paths_config_and_user_arguments() {
        assert_eq!(
            command_name(
                Command::new("git").args(["-C", "commit", "-c", "a=b", "status", "--", "log"])
            ),
            "status"
        );
        assert_eq!(
            command_name(Command::new("wsl").args([
                "-d", "branch", "--cd", "/", "--exec", "git", "add", "--", "status"
            ])),
            "add"
        );
        assert_eq!(
            command_name(Command::new("git").args(["custom-hook", "commit"])),
            "…"
        );
    }
}
