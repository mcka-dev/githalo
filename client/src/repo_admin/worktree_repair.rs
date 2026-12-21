use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use super::{Checkout, operation_failure, parse_worktrees_porcelain};
use crate::{
    git::{self, checked, os_string, run},
    platform::{filesystem_path, git_path_for, resolve_git_output_path},
    tr, tr_format,
    worktree::WorktreeTarget,
};

/// Reconnect a manually moved linked worktree to its existing administration directory.
pub fn repair_linked_worktree(
    owner: &WorktreeTarget,
    old: &Path,
    destination: &Path,
) -> Result<PathBuf, String> {
    let destination = worktree_repair_destination(owner, destination)?;
    let repair = Repair::read(owner)?;
    if marker_exists(old)? {
        return Err(tr!(REPO_WORKTREE_REPAIR_ORIGINAL_EXISTS).into());
    }

    let (identity, common) = git::worktree_and_common(&destination)
        .map_err(|_| tr!(REPO_WORKTREE_REPAIR_WRONG_WORKTREE).to_owned())?;
    if common != repair.common
        || identity.git_dir.parent() != Some(repair.common.join("worktrees").as_path())
        || !same_path(
            &owner.root,
            &read_link(&identity.git_dir, &identity.git_dir.join("gitdir"), b"")?,
            &old.join(".git"),
        )
        || !repair
            .paths
            .iter()
            .any(|path| same_path(&owner.root, path, old))
    {
        return Err(tr!(REPO_WORKTREE_REPAIR_WRONG_WORKTREE).into());
    }
    if read_link(&destination, &destination.join(".git"), b"gitdir: ")?
        .canonicalize()
        .ok()
        .as_ref()
        != Some(&identity.git_dir)
    {
        return Err(tr!(REPO_WORKTREE_REPAIR_WRONG_WORKTREE).into());
    }

    repair.check_backlinks(Some(old), false)?;
    repair.run(Some(&destination))?;
    if !same_path(
        &owner.root,
        &read_link(&identity.git_dir, &identity.git_dir.join("gitdir"), b"")?,
        &destination.join(".git"),
    ) || git::worktree_and_common(&destination)? != (identity, common)
    {
        return Err(tr!(REPO_WORKTREE_REPAIR_UNVERIFIED).into());
    }
    Ok(destination)
}

pub(crate) fn worktree_repair_destination(
    owner: &WorktreeTarget,
    destination: &Path,
) -> Result<PathBuf, String> {
    let destination = owner.root.join(destination);
    #[cfg(windows)]
    let destination = crate::wsl::worktree_destination(&owner.root, destination)?;
    filesystem_path(&destination)
        .canonicalize()
        .map_err(|error| read_error(&destination, error))
}

/// Restore linked worktrees that still refer to the former location of the main repository.
pub fn repair_worktree_links(main: &WorktreeTarget) -> Result<(), String> {
    let repair = Repair::read(main)?;
    if repair.checkout.identity.git_dir != repair.common {
        return Err(tr!(REPO_WORKTREE_REPAIR_REQUIRES_MAIN).into());
    }
    repair.check_backlinks(None, true)?;
    repair.run(None)?;
    repair.check_backlinks(None, false)
}

struct Repair {
    checkout: Checkout,
    common: PathBuf,
    paths: Vec<PathBuf>,
}

impl Repair {
    fn read(target: &WorktreeTarget) -> Result<Self, String> {
        let checkout = Checkout::read(target)?;
        let common = git::common_dir(&target.root)?;
        let data = checked(
            checkout
                .command()
                .args(["worktree", "list", "--porcelain", "-z"]),
            tr!(REPO_FAILED_LIST_WORKTREES),
        )?;
        let paths = parse_worktrees_porcelain(&target.root, &data)?
            .into_iter()
            .filter(|entry| !entry.is_main)
            .map(|entry| entry.path)
            .collect();
        Ok(Self {
            checkout,
            common,
            paths,
        })
    }

    // Git sweeps all registered links even when an explicit path was supplied.
    // Check existing destinations so Git cannot overwrite an unrelated .git file.
    fn check_backlinks(&self, moved: Option<&Path>, main_moved: bool) -> Result<(), String> {
        let root = self.common.join("worktrees");
        let context = &self.checkout.worktree.root;
        if self.paths.is_empty() {
            return Ok(());
        }
        for entry in fs::read_dir(&root).map_err(|error| read_error(&root, error))? {
            let admin = entry.map_err(|error| read_error(&root, error))?.path();
            if !admin.is_dir() {
                continue;
            }
            let backlink = read_link(&admin, &admin.join("gitdir"), b"")?;
            let Some(worktree) = backlink.parent().filter(|_| backlink.ends_with(".git")) else {
                return Err(tr!(REPO_WORKTREE_REPAIR_WRONG_WORKTREE).into());
            };
            if moved.is_some_and(|path| same_path(context, worktree, path)) {
                continue;
            }
            match fs::symlink_metadata(worktree) {
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(read_error(worktree, error)),
                Ok(_) => {}
            }
            let link = read_link(worktree, &backlink, b"gitdir: ")?;
            match link.canonicalize() {
                Ok(actual) if admin.canonicalize().ok().as_ref() == Some(&actual) => continue,
                Err(error)
                    if main_moved
                        && error.kind() == ErrorKind::NotFound
                        && link.ends_with(
                            Path::new(".git")
                                .join("worktrees")
                                .join(admin.file_name().unwrap_or_default()),
                        ) => {}
                _ => {
                    return Err(tr_format!(
                        RepoWorktreeRepairUnsafeLink,
                        path = backlink.display()
                    ));
                }
            }
        }
        Ok(())
    }

    fn run(&self, path: Option<&Path>) -> Result<(), String> {
        let mut command = self.checkout.command();
        command.args(["worktree", "repair"]);
        if let Some(path) = path {
            command
                .arg("--")
                .arg(git_path_for(&self.checkout.worktree.root, path));
        }
        let output = run(&mut command)?;
        if !output.status.success() {
            return Err(operation_failure(tr!(REPO_FAILED_REPAIR_WORKTREE), &output));
        }
        Ok(())
    }
}

fn same_path(context: &Path, a: &Path, b: &Path) -> bool {
    git_path_for(context, a) == git_path_for(context, b)
}

fn marker_exists(worktree: &Path) -> Result<bool, String> {
    let path = worktree.join(".git");
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(read_error(&path, error)),
    }
}

fn read_link(base: &Path, path: &Path, prefix: &[u8]) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| read_error(path, error))?;
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    if !metadata.is_file() || reparse || metadata.len() > 64 * 1024 {
        return Err(tr_format!(
            RepoWorktreeRepairUnsafeLink,
            path = path.display()
        ));
    }
    let bytes = fs::read(path).map_err(|error| read_error(path, error))?;
    let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let link = line
        .strip_prefix(prefix)
        .filter(|link| !link.is_empty() && !link.contains(&0))
        .ok_or_else(|| tr_format!(RepoWorktreeRepairUnsafeLink, path = path.display()))?;
    Ok(base.join(resolve_git_output_path(base, &os_string(link)?)))
}

fn read_error(path: &Path, error: std::io::Error) -> String {
    tr_format!(RepoWorktreeRepairReadPath, path = path.display(), error)
}
