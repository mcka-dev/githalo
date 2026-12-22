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
    operation_name: &str,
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
        Ok(Finish::Stopped) => {
            record(&before, &oid, operation_name)
                .map_err(|error| tr_format!(AutoStashRestoreFailed, oid, error))?;
            return result;
        }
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

use super::StashSnapshot;
use std::{fs, io::Write};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSave {
    pub operation: String,
    pub oid: String,
    pub base: String,
}

fn branch_key(snapshot: &StashSnapshot) -> String {
    snapshot
        .branch_ref()
        .map(|name| {
            name.as_encoded_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        })
        .unwrap_or_default()
}

fn record(before: &StashSnapshot, oid: &str, operation: &str) -> Result<(), String> {
    let dir = before.identity.git.git_dir.join("githalo-pending");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    writeln!(
        tmp,
        "{operation}\n{}\n{}",
        before.head_oid().unwrap_or_default(),
        branch_key(before)
    )
    .map_err(|e| e.to_string())?;
    tmp.persist_noclobber(dir.join(oid))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn pending_saves(target: &WorktreeTarget) -> Result<Vec<PendingSave>, String> {
    let git = crate::git::worktree_identity(&target.root)?;
    if !git
        .git_dir
        .join("githalo-pending")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(Vec::new());
    }
    let snapshot = read_stashes(target)?;
    pending(&snapshot)
}

fn pending(snapshot: &StashSnapshot) -> Result<Vec<PendingSave>, String> {
    let dir = snapshot.identity.git.git_dir.join("githalo-pending");
    let branch = branch_key(snapshot);
    let mut saves = Vec::new();
    for entry in snapshot.entries() {
        let data = match fs::read_to_string(dir.join(&entry.oid)) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        let mut lines = data.lines();
        let operation = lines.next().unwrap_or_default();
        if lines.next() == Some(&entry.base_oid) && lines.next() == Some(&branch) {
            saves.push(PendingSave {
                operation: operation.into(),
                oid: entry.oid.clone(),
                base: entry.base_oid.clone(),
            });
        }
    }
    Ok(saves)
}

pub fn restore_pending(target: &WorktreeTarget, oid: &str) -> Result<(), String> {
    crate::merge_ops::ensure_idle(target)?;
    let snapshot = read_stashes(target)?;
    if !pending(&snapshot)?.iter().any(|e| e.oid == oid) {
        return Err(STALE_ENTRY.get().into());
    }
    let entry = snapshot
        .entries()
        .iter()
        .find(|e| e.oid == oid)
        .ok_or(STALE_ENTRY.get())?;
    let path = snapshot
        .identity
        .git
        .git_dir
        .join("githalo-pending")
        .join(oid);
    restore_stash(
        &snapshot,
        entry,
        &StashRestoreMode::Pop {
            restore_index: true,
        },
    )?;
    fs::remove_file(path).map_err(|e| e.to_string())
}
