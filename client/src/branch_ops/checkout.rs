use super::*;
use crate::conflict_ops::{FileState, fingerprint};
use crate::{
    conflict_ops,
    repository_settings::{Key, Settings, Values},
    staging::{self, ChangeKind, ChangesSnapshot, DiffSide},
    stash,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type BlockingFiles = BTreeMap<PathBuf, FileState>;

#[derive(Debug)]
pub(crate) struct Checkout {
    pub snapshot: Arc<BranchSnapshot>,
    pub reference: OsString,
    pub local_name: Option<String>,
}

pub(crate) enum CheckoutResult {
    Switched(String),
    Blocked(Arc<BlockedCheckout>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckoutChoice {
    SaveStash,
    SaveStashAndRemember,
    Discard,
}

#[derive(Debug)]
pub struct BlockedCheckout {
    checkout: Checkout,
    changes: ChangesSnapshot,
    files: BlockingFiles,
}

impl Checkout {
    fn command(&self) -> Result<Command, String> {
        match &self.local_name {
            Some(name) => remote_switch(&self.snapshot, &self.reference, name),
            None => local_switch(&self.snapshot, &self.reference),
        }
    }

    fn branch(&self) -> String {
        self.local_name.clone().unwrap_or_else(|| {
            self.reference
                .to_string_lossy()
                .trim_start_matches("refs/heads/")
                .to_owned()
        })
    }

    fn success(&self) -> String {
        match &self.local_name {
            Some(name) => tr_format!(
                OperationCheckedOutTrackingBranch,
                remote_display = self
                    .reference
                    .to_string_lossy()
                    .trim_start_matches("refs/remotes/"),
                local_display = name
            ),
            None => tr_format!(WorkingSwitched, value = self.branch()),
        }
    }

    fn failure(&self, output: &Output) -> String {
        if self.local_name.is_some() {
            operation_failure(tr!(BRANCH_FAILED_CHECK_OUT_REMOTE_BRANCH), output)
        } else {
            switch_failure(&self.snapshot, &self.reference, output)
        }
    }

    pub(crate) fn attempt(self) -> Result<CheckoutResult, String> {
        let output = run(&mut self.command()?)?;
        if output.status.success() {
            return Ok(CheckoutResult::Switched(self.success()));
        }
        let Some((changes, files)) = self.obstructions(&output.stderr) else {
            return Err(self.failure(&output));
        };
        let request = BlockedCheckout {
            checkout: self,
            changes,
            files,
        };
        if Values::checkout_auto_stash(&request.worktree().root) {
            return request
                .resolve(CheckoutChoice::SaveStash)
                .map(CheckoutResult::Switched);
        }
        Ok(CheckoutResult::Blocked(Arc::new(request)))
    }

    // Only offer destructive recovery for paths independently reported by Git status.
    fn obstructions(&self, stderr: &[u8]) -> Option<(ChangesSnapshot, BlockingFiles)> {
        let paths = blocked_paths(stderr)?;
        self.snapshot.verify_checkout().ok()?;
        let target = self.snapshot.worktree();
        let changes = staging::changes(target).ok()?;
        let mut files = BTreeMap::new();
        for file in changes.staged.iter().chain(&changes.unstaged) {
            if !paths.contains(&file.path) {
                continue;
            }
            if file.previous_path.is_some() || matches!(file.kind, ChangeKind::Conflicted(_)) {
                return None;
            }
            if !files.contains_key(&file.path) {
                files.insert(file.path.clone(), fingerprint(target, &file.path)?);
            }
        }
        (files.len() == paths.len()).then_some((changes, files))
    }

    fn retry(&self) -> Result<String, String> {
        let output = run(&mut self.command()?)?;
        if !output.status.success() {
            return Err(self.failure(&output));
        }
        Ok(self.success())
    }
}

fn blocked_paths(stderr: &[u8]) -> Option<BTreeSet<PathBuf>> {
    let mut lines = std::str::from_utf8(stderr).ok()?.lines().peekable();
    let mut paths = BTreeSet::new();
    while let Some(line) = lines.next() {
        match line {
            "error: Your local changes to the following files would be overwritten by checkout:"
            | "error: The following untracked working tree files would be overwritten by checkout:"
            | "error: The following untracked working tree files would be removed by checkout:" => {
                let first = paths.len();
                while let Some(path) = lines.peek().and_then(|l| l.strip_prefix('\t')) {
                    paths.insert(PathBuf::from(path));
                    lines.next();
                }
                if paths.len() == first {
                    return None;
                }
            }
            "Aborting" if lines.peek().is_none() && !paths.is_empty() => return Some(paths),
            _ if line.starts_with("error:") || line.starts_with("fatal:") => return None,
            _ => {}
        }
    }
    None
}

impl BlockedCheckout {
    pub fn worktree(&self) -> &WorktreeTarget {
        self.checkout.snapshot.worktree()
    }
    pub fn branch(&self) -> String {
        self.checkout.branch()
    }
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.keys()
    }
    pub fn includes_untracked(&self) -> bool {
        self.changes
            .unstaged
            .iter()
            .any(|f| f.kind == ChangeKind::Untracked && self.files.contains_key(&f.path))
    }

    pub(crate) fn resolve(&self, choice: CheckoutChoice) -> Result<String, String> {
        let current = read_branches(self.worktree())?;
        if !current.matches_action_target(&self.checkout.snapshot, Some(&self.checkout.reference)) {
            return Err(STALE.get().into());
        }
        // Validate the tracking name as well before changing the worktree.
        self.checkout.command()?;
        if staging::changes(self.worktree())? != self.changes {
            return Err(tr!(WORKING_TREE_CHANGES_WERE_UPDATED_TRY_AGAIN).into());
        }
        match choice {
            CheckoutChoice::Discard => {
                if self
                    .files
                    .iter()
                    .any(|(path, hash)| fingerprint(self.worktree(), path) != Some(*hash))
                {
                    return Err(tr!(WORKING_TREE_CHANGES_WERE_UPDATED_TRY_AGAIN).into());
                }
                let items = [
                    (DiffSide::Staged, &self.changes.staged),
                    (DiffSide::Unstaged, &self.changes.unstaged),
                ]
                .into_iter()
                .flat_map(|(side, files)| {
                    files
                        .iter()
                        .filter(|f| self.files.contains_key(&f.path))
                        .map(move |f| (side, f.clone()))
                })
                .collect::<Vec<_>>();
                conflict_ops::rollback_files(self.worktree(), &self.changes.head, &items)?;
                self.checkout.retry()
            }
            CheckoutChoice::SaveStash => self.stash_and_retry(),
            CheckoutChoice::SaveStashAndRemember => {
                Settings::load(&self.worktree().root)?
                    .save([(Key::CheckoutAutoStash, "true".into())].into(), false)?;
                self.stash_and_retry()
            }
        }
    }

    fn stash_and_retry(&self) -> Result<String, String> {
        let before = stash::read_stashes(self.worktree())?;
        self.checkout.snapshot.verify_checkout()?;
        let options = stash::StashSaveOptions {
            message: format!("GitHalo checkout {}", self.branch()),
            include_untracked: self.includes_untracked(),
            keep_index: false,
        };
        let stash::StashSaveOutcome::Saved { oid } = stash::save_stash(&before, &options)? else {
            return Err(tr!(WORKING_TREE_CHANGES_WERE_UPDATED_TRY_AGAIN).into());
        };
        let message = self
            .checkout
            .retry()
            .map_err(|error| tr_format!(CheckoutRetryFailed, oid, error))?;
        // Git can reuse an identical stash object created within the same second.
        let mode = if before.entries().iter().any(|e| e.oid == oid) {
            stash::StashRestoreMode::Apply {
                restore_index: true,
            }
        } else {
            stash::StashRestoreMode::Pop {
                restore_index: true,
            }
        };
        self.restore(&oid, &mode).map_err(|error| {
            tr_format!(CheckoutRestoreFailed, branch = self.branch(), oid, error)
        })?;
        Ok(message)
    }

    fn restore(&self, oid: &str, mode: &stash::StashRestoreMode) -> Result<(), String> {
        let after = stash::read_stashes(self.worktree())?;
        let snapshot = &self.checkout.snapshot;
        let expected = if self.checkout.local_name.is_some() {
            snapshot
                .remote_branches
                .iter()
                .find(|b| b.reference == self.checkout.reference)
                .map(|b| b.oid.as_str())
        } else {
            snapshot
                .branches
                .iter()
                .find(|b| b.reference == self.checkout.reference)
                .map(|b| b.oid.as_str())
        };
        let local_ref = self
            .checkout
            .local_name
            .as_ref()
            .map(|name| OsString::from(format!("refs/heads/{name}")));
        if after.branch_ref() != Some(local_ref.as_deref().unwrap_or(&self.checkout.reference))
            || after.head_oid() != expected
        {
            return Err(STALE.get().into());
        }
        let entry = after
            .entries()
            .iter()
            .find(|e| e.oid == oid)
            .ok_or(tr!(STASH_SELECTED_STASH_WAS_REMOVED_OR_SAVED_AGAIN))?;
        stash::restore_stash(&after, entry, mode)?;
        Ok(())
    }
}
