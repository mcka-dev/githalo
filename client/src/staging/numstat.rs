//! Optional Working Tree decorations. Never used to authorize an index operation.
use super::{ChangeKind, ChangesSnapshot, DiffSide, git, nul_records, path_bytes};
use crate::project_files;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 16 * 1024 * 1024;
const MAX_UNTRACKED_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineCounts {
    pub added: u64,
    pub deleted: u64,
}

type Paths = HashMap<PathBuf, LineCounts>;

pub struct LineStats {
    staged: Paths,
    unstaged: Paths,
}

impl LineStats {
    pub fn get(&self, side: DiffSide, path: &Path) -> Option<LineCounts> {
        match side {
            DiffSide::Staged => &self.staged,
            DiffSide::Unstaged => &self.unstaged,
        }
        .get(path)
        .copied()
    }

    pub fn read(snapshot: &ChangesSnapshot, current: impl Fn() -> bool + Sync) -> Self {
        let start = Instant::now();
        let live = || current() && start.elapsed() < Duration::from_secs(10);
        let root = &snapshot.worktree.root;
        let tracked = |side| {
            let files = snapshot.files(side);
            if !files
                .iter()
                .any(|f| !matches!(f.kind, ChangeKind::Untracked | ChangeKind::Conflicted(_)))
            {
                return Paths::new();
            }
            let mut command = git::read_command(root);
            command.args([
                "diff",
                "--numstat",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--ignore-submodules=all",
            ]);
            if side == DiffSide::Staged {
                command.arg("--cached");
            }
            command.arg("--");
            project_files::git_paths::read(command, None, MAX_OUTPUT, &live)
                .filter(|data| data.len() <= MAX_OUTPUT)
                .and_then(|data| parse(&data))
                .unwrap_or_default()
        };
        let staged = tracked(DiffSide::Staged);
        let mut unstaged = tracked(DiffSide::Unstaged);
        // Git diff omits untracked files. Stream regular files only, sharing one buffer.
        let mut buffer = [0; 32 * 1024];
        let mut budget = MAX_UNTRACKED_BYTES;
        for file in &snapshot.unstaged {
            if !live() || budget == 0 {
                break;
            }
            if file.kind == ChangeKind::Untracked
                && !snapshot.is_untracked_directory(&file.path)
                && let Some(added) =
                    new_file_lines(root, &file.path, &mut buffer, &mut budget, &live)
            {
                unstaged.insert(file.path.clone(), LineCounts { added, deleted: 0 });
            }
        }
        Self { staged, unstaged }
    }
}

fn parse(data: &[u8]) -> Option<Paths> {
    let mut records = nul_records(data).ok()?;
    let mut counts = Paths::new();
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |&b| b == b'\t');
        let added = fields.next()?;
        let deleted = fields.next()?;
        let mut name = fields.next()?;
        // With -z a rename has an empty name field followed by two NUL-delimited paths.
        if name.is_empty() {
            records.next()?;
            name = records.next()?;
        }
        if added == b"-" && deleted == b"-" {
            continue;
        }
        let path = path_bytes(name).ok()?;
        let number = |bytes| std::str::from_utf8(bytes).ok()?.parse::<u64>().ok();
        counts.insert(
            path,
            LineCounts {
                added: number(added)?,
                deleted: number(deleted)?,
            },
        );
    }
    Some(counts)
}

fn new_file_lines(
    root: &Path,
    path: &Path,
    buffer: &mut [u8],
    budget: &mut u64,
    live: &impl Fn() -> bool,
) -> Option<u64> {
    let meta = fs::symlink_metadata(root.join(path)).ok()?;
    if !meta.is_file() || meta.len() > *budget {
        return None;
    }
    let resolved = project_files::resolve_existing(root, path).ok()?;
    let mut file = File::open(resolved).ok()?;
    let mut lines = 0;
    let mut bytes = 0;
    let mut partial = false;
    while live() {
        let n = file.read(buffer).ok()?;
        if n == 0 {
            return (bytes == meta.len()).then_some(lines + u64::from(partial));
        }
        *budget = budget.checked_sub(n as u64)?;
        bytes += n as u64;
        if bytes > meta.len() || buffer[..n].contains(&0) {
            return None;
        }
        lines += buffer[..n].iter().filter(|&&b| b == b'\n').count() as u64;
        partial = buffer[n - 1] != b'\n';
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nul_format_handles_binary_renames_and_tabs_in_names() {
        let map = parse(b"-\t-\t\0old\0new\0\x31\t2\t\0from\0to\tfile\0\x30\t0\tmode\0").unwrap();
        assert_eq!(map.len(), 2);
        assert_eq!(
            map[Path::new("to\tfile")],
            LineCounts {
                added: 1,
                deleted: 2
            }
        );
        assert_eq!(map[Path::new("mode")], LineCounts::default());
        assert!(parse(b"1\t2\t\0from\0").is_none());
        assert!(parse(b"1\t2\tpath").is_none());
    }
}
