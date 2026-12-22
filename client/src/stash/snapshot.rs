//! Build trees without checking files out or writing the user's index.
use super::{CheckoutIdentity, StashEntry, StashSaveOptions, StashSaveOutcome, StashSnapshot};
use crate::{
    git::{checked, line_content, object_id},
    platform::git_path_for,
    tr,
    worktree::WorktreeTarget,
};
use std::{
    fs,
    io::{self, Seek, Write},
    process::{Command, Stdio},
};

struct ScratchIndex<'a> {
    identity: &'a CheckoutIdentity,
    dir: tempfile::TempDir,
}

fn io_error(error: io::Error) -> String {
    format!("{}: {error}", tr!(STASH_SNAPSHOT_FAILED))
}

fn oid(cmd: &mut Command) -> Result<String, String> {
    object_id(line_content(&checked(cmd, tr!(STASH_SNAPSHOT_FAILED))?)?)
}

impl<'a> ScratchIndex<'a> {
    fn new(identity: &'a CheckoutIdentity) -> Result<Self, String> {
        Ok(Self {
            identity,
            dir: tempfile::tempdir_in(&identity.git.git_dir).map_err(io_error)?,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = self.identity.command();
        cmd.env(
            "GIT_INDEX_FILE",
            git_path_for(&self.identity.worktree.root, &self.dir.path().join("index")),
        )
        .args([
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ]);
        cmd
    }

    fn tree(&self) -> Result<String, String> {
        oid(self.command().arg("write-tree"))
    }

    fn add(&self, records: &[u8], args: &[&str]) -> Result<(), String> {
        let mut file = tempfile::tempfile().map_err(io_error)?;
        file.write_all(records)
            .and_then(|_| file.rewind())
            .map_err(io_error)?;
        checked(
            self.command()
                .arg("update-index")
                .args(args)
                .stdin(Stdio::from(file)),
            tr!(STASH_SNAPSHOT_FAILED),
        )?;
        Ok(())
    }

    fn commit(&self, tree: &str, parents: &[&str], message: &str) -> Result<String, String> {
        let mut cmd = self.command();
        cmd.args(["commit-tree", tree]);
        for parent in parents {
            cmd.args(["-p", parent]);
        }
        oid(cmd.args(["-m", message]))
    }
}

pub(super) fn save_copy(
    snapshot: &StashSnapshot,
    head: &str,
    options: &StashSaveOptions,
) -> Result<StashSaveOutcome, String> {
    let identity = &snapshot.identity;
    let index = ScratchIndex::new(identity)?;
    let source = identity.git.git_dir.join("index");
    if source.try_exists().map_err(io_error)? {
        fs::copy(source, index.dir.path().join("index")).map_err(io_error)?;
    }
    let staged = index.tree()?;
    let untracked = if options.include_untracked {
        let paths = checked(
            index
                .command()
                .args(["ls-files", "--others", "--exclude-standard", "-z", "--"]),
            tr!(STASH_SNAPSHOT_FAILED),
        )?;
        if paths.is_empty() {
            None
        } else {
            let extra = ScratchIndex::new(identity)?;
            extra.add(&paths, &["--add", "-z", "--stdin"])?;
            Some(extra.tree()?)
        }
    } else {
        None
    };
    checked(
        index.command().args(["add", "-u", "--", "."]),
        tr!(STASH_SNAPSHOT_FAILED),
    )?;
    let working = index.tree()?;
    if untracked.is_none()
        && working == staged
        && staged
            == oid(index
                .command()
                .args(["rev-parse", &format!("{head}^{{tree}}")]))?
    {
        return Ok(StashSaveOutcome::NoChanges);
    }
    let branch = snapshot
        .branch_ref()
        .and_then(|r| r.to_str())
        .and_then(|r| r.strip_prefix("refs/heads/"))
        .unwrap_or("HEAD");
    let message = if options.message.trim().is_empty() {
        format!("WIP on {branch}: {}", &head[..8])
    } else {
        format!("On {branch}: {}", options.message.trim())
    };
    let second = index.commit(&staged, &[head], &format!("index on {branch}"))?;
    let third = untracked
        .map(|tree| index.commit(&tree, &[], &format!("untracked files on {branch}")))
        .transpose()?;
    let mut parents = vec![head, second.as_str()];
    parents.extend(third.as_deref());
    let oid = index.commit(&working, &parents, &message)?;
    identity.verify_head(&snapshot.head)?;
    super::ensure_direct_stash(identity)?;
    checked(
        identity
            .command()
            .args(["stash", "store", "-m", &message, &oid]),
        tr!(STASH_SAVE_FAILED_SAVE_STASH),
    )?;
    Ok(StashSaveOutcome::Saved { oid })
}

/// An ordinary Git tree works for the file list, patch cache, image and fullscreen diffs.
pub fn comparison_tree(target: &WorktreeTarget, entry: &StashEntry) -> Result<String, String> {
    entry.verify_target(target)?;
    if entry.parent_count == 2 {
        return Ok(entry.oid.clone());
    }
    if entry.parent_count != 3 || !crate::git::is_oid(entry.oid.as_bytes()) {
        return Err(tr!(STASH_CONTENT_STASH_COMMIT_HAS_INVALID_PARENTS).into());
    }
    let index = ScratchIndex::new(&entry.identity)?;
    checked(
        index.command().args(["read-tree", &entry.oid]),
        tr!(STASH_SNAPSHOT_FAILED),
    )?;
    let added = checked(
        index
            .command()
            .args(["ls-tree", "-r", "-z", &format!("{}^3", entry.oid), "--"]),
        tr!(STASH_SNAPSHOT_FAILED),
    )?;
    index.add(&added, &["-z", "--index-info"])?;
    index.tree()
}
