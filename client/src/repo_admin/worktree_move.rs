use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use super::{list_worktrees, operation_failure};
use crate::{
    git::{self, run},
    platform::{filesystem_path, git_path_for},
    tr, tr_format,
    worktree::WorktreeTarget,
};

/// Move a linked worktree to an unused path without overriding Git's safeguards.
pub fn move_linked_worktree(
    owner: &WorktreeTarget,
    source: &Path,
    destination: &Path,
) -> Result<PathBuf, String> {
    WorktreeMove::prepare(owner, destination)?.execute(owner, source)
}

pub(crate) struct WorktreeMove {
    destination: PathBuf,
}

impl WorktreeMove {
    pub(crate) fn prepare(owner: &WorktreeTarget, destination: &Path) -> Result<Self, String> {
        let invalid = || tr!(REPO_WORKTREE_MOVE_INVALID_PATH).to_owned();
        if !destination.is_absolute() {
            return Err(invalid());
        }
        #[cfg(windows)]
        let mapped = crate::wsl::worktree_destination(&owner.root, destination.to_owned())?;
        #[cfg(windows)]
        let destination = mapped.as_path();
        #[cfg(not(windows))]
        let _ = owner;
        let name = destination.file_name().ok_or_else(invalid)?;
        #[cfg(windows)]
        if !crate::wsl::is_wsl_path(destination) && name.to_string_lossy().ends_with(['.', ' ']) {
            return Err(invalid());
        }
        let parent = destination.parent().ok_or_else(invalid)?;
        let parent = filesystem_path(parent).canonicalize().map_err(|error| {
            tr_format!(RepoWorktreeMoveReadPath, path = parent.display(), error)
        })?;
        if !parent.is_dir() {
            return Err(invalid());
        }
        let destination = parent.join(name);
        ensure_unused(&destination)?;
        Ok(Self { destination })
    }

    pub(crate) fn destination(&self) -> &Path {
        &self.destination
    }

    pub(crate) fn execute(self, owner: &WorktreeTarget, source: &Path) -> Result<PathBuf, String> {
        let source = filesystem_path(source).canonicalize().map_err(|error| {
            tr_format!(RepoWorktreeMoveReadPath, path = source.display(), error)
        })?;
        let entries = list_worktrees(owner)?;
        let entry = entries
            .iter()
            .find(|entry| entry.path == source)
            .ok_or_else(|| tr!(REPO_WORKTREE_MOVE_UNKNOWN_SOURCE).to_owned())?;
        if entry.is_main || entry.bare {
            return Err(tr!(REPO_WORKTREE_MOVE_REQUIRES_LINKED).into());
        }
        if let Some(reason) = &entry.locked {
            return Err(if reason.is_empty() {
                tr!(REPO_WORKTREE_MOVE_LOCKED).into()
            } else {
                tr_format!(RepoWorktreeMoveLockedReason, reason)
            });
        }

        let (identity, common) = git::worktree_and_common(&source)?;
        if git::common_dir(&owner.root)? != common
            || identity.git_dir.parent() != Some(common.join("worktrees").as_path())
        {
            return Err(tr!(REPO_WORKTREE_MOVE_UNKNOWN_SOURCE).into());
        }
        if self.destination.starts_with(&source) || common.starts_with(&source) {
            return Err(tr!(REPO_WORKTREE_MOVE_NESTED_PATH).into());
        }

        let mut command = git::common_dir_command(&owner.root, &common);
        command.env("LC_ALL", "C");
        if !crate::wsl::is_wsl_path(&owner.root) {
            // Windows cannot rename a directory while a process uses it as its working directory.
            command.current_dir(&common);
        }
        command
            .args(["worktree", "move", "--"])
            .arg(git_path_for(&owner.root, &source))
            .arg(git_path_for(&owner.root, &self.destination));

        let expected = (identity, common);
        let mut retry_delays = [25, 75, 150, 300, 500].into_iter();
        loop {
            // Git treats an existing directory as a parent, so recheck the exact destination.
            ensure_unused(&self.destination)?;
            let output = run(&mut command)?;
            if output.status.success() {
                break;
            }
            let stderr = output.stderr.trim_ascii_end();
            if cfg!(windows)
                && !crate::wsl::is_wsl_path(&owner.root)
                && stderr.starts_with(b"fatal: failed to move ")
                && stderr.ends_with(b": Permission denied")
                && let Some(delay) = retry_delays.next()
                && git::worktree_and_common(&source).ok().as_ref() == Some(&expected)
            {
                // A background reader can briefly prevent a directory rename on Windows.
                std::thread::sleep(std::time::Duration::from_millis(delay));
                continue;
            }
            return Err(operation_failure(tr!(REPO_FAILED_MOVE_WORKTREE), &output));
        }

        let relocated = self
            .destination
            .canonicalize()
            .ok()
            .filter(|root| git::worktree_and_common(root).ok().as_ref() == Some(&expected))
            .ok_or_else(|| {
                tr_format!(
                    RepoWorktreeMoveUnverified,
                    path = self.destination.display()
                )
            })?;
        let moved = WorktreeTarget {
            root: relocated.clone(),
            ..owner.clone()
        };
        if !list_worktrees(&moved)?
            .iter()
            .any(|entry| !entry.is_main && entry.path == relocated)
        {
            return Err(tr_format!(
                RepoWorktreeMoveUnverified,
                path = relocated.display()
            ));
        }
        Ok(relocated)
    }
}

fn ensure_unused(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(tr_format!(RepoWorktreeMoveOccupied, path = path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(tr_format!(
            RepoWorktreeMoveReadPath,
            path = path.display(),
            error
        )),
    }
}
