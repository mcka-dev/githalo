//! Repository-local automatic stashing around worktree-changing operations.
use super::{
    STALE_ENTRY, STALE_WORKTREE, StashRestoreMode, StashSaveOptions, StashSaveOutcome,
    read_stashes, restore_stash, save_stash,
};
use crate::{repository_settings::Values, tr_format, worktree::WorktreeTarget};
use std::ffi::OsStr;

pub(crate) enum Finish<'a> {
    Updated(&'a str),
    Unchanged,
    Stopped,
}

pub(crate) fn run<T>(
    target: &WorktreeTarget,
    switch_to: Option<&OsStr>,
    verify: impl Fn() -> Result<(), String>,
    operation: impl FnOnce() -> Result<T, String>,
    finish: fn(&T) -> Finish<'_>,
) -> Result<T, String> {
    let Some(include_untracked) = Values::auto_stash(&target.root) else {
        return operation();
    };
    let before = read_stashes(target)?;
    verify()?;
    let options = StashSaveOptions {
        message: "GitHalo Auto Stash".into(),
        include_untracked,
        ..Default::default()
    };
    let StashSaveOutcome::Saved { oid } = save_stash(&before, &options)? else {
        return operation();
    };
    let result = verify().and_then(|_| operation());
    let expected = match result.as_ref().map(finish) {
        Ok(Finish::Stopped) => return result,
        Ok(Finish::Updated(head)) => (switch_to.or(before.branch_ref()), Some(head)),
        Ok(Finish::Unchanged) | Err(_) => (before.branch_ref(), before.head_oid()),
    };
    let restore = || -> Result<(), String> {
        let after = read_stashes(target)?;
        if (after.branch_ref(), after.head_oid()) != expected {
            return Err(STALE_WORKTREE.get().into());
        }
        if result.is_err() {
            verify()?;
        }
        restore_saved(&before, &after, &oid)
    };
    if let Err(error) = restore() {
        let error = match result {
            Err(reason) => format!("{reason}\n{error}"),
            Ok(_) => error,
        };
        return Err(tr_format!(AutoStashRestoreFailed, oid, error));
    }
    result
}

pub(crate) fn restore_saved(
    before: &super::StashSnapshot,
    after: &super::StashSnapshot,
    oid: &str,
) -> Result<(), String> {
    if before.identity != after.identity {
        return Err(STALE_WORKTREE.get().into());
    }
    let entry = after
        .entries()
        .iter()
        .find(|e| e.oid == oid)
        .ok_or(STALE_ENTRY.get())?;
    // Git can reuse an identical object created within the same second.
    let mode = if before.entries().iter().any(|e| e.oid == oid) {
        StashRestoreMode::Apply {
            restore_index: true,
        }
    } else {
        StashRestoreMode::Pop {
            restore_index: true,
        }
    };
    restore_stash(after, entry, &mode)?;
    Ok(())
}
