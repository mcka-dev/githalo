//! Compare the selected reflog entry under the same lock Git uses for writes.

use crate::i18n::LocalizedText;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    fs::{self, OpenOptions, Permissions},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

use tempfile::{Builder, NamedTempFile};

use super::{
    CheckoutIdentity, STASH_REF, StashEntry, ensure_direct_stash, find_entry, read_entries,
};
use crate::{
    git::{checked, is_oid, line_content, object_id, split_at_byte},
    staging::ChangesHead,
};

const STALE_LOG: LocalizedText =
    msg::STASH_REMOVAL_FAILED_VERIFY_STASH_REFLOG_REFRESH_LIST_TRY_AGAIN;

pub(super) fn remove(
    identity: &Arc<CheckoutIdentity>,
    head: &ChangesHead,
    entry: &StashEntry,
) -> Result<(), String> {
    identity.verify_head(head)?;
    let entries = read_entries(identity)?;
    find_entry(&entries, entry)?;
    let files = preflight(identity, &entries)?;
    if entries.len() == 1 {
        return remove_last(identity, head, entry, files);
    }
    if files {
        edit_log(identity, head, entry, LogEdit::Remove)
    } else {
        edit_reftable(identity, head, entry, LogEdit::Remove)
    }
}

enum LogEdit<'a> {
    Remove,
    Rename(&'a str),
}

pub(super) fn rename(
    identity: &Arc<CheckoutIdentity>,
    head: &ChangesHead,
    entry: &StashEntry,
    message: &str,
) -> Result<(), String> {
    if !preflight(identity, &read_entries(identity)?)? {
        return edit_reftable(identity, head, entry, LogEdit::Rename(message));
    }
    edit_log(identity, head, entry, LogEdit::Rename(message))
}

pub(super) fn preflight(
    identity: &CheckoutIdentity,
    entries: &[StashEntry],
) -> Result<bool, String> {
    ensure_direct_stash(identity)?;
    verify_tip(identity, entries.first().ok_or(STALE_LOG.get())?)?;
    let format = checked(
        identity.command().args(["rev-parse", "--show-ref-format"]),
        tr!(STASH_REMOVAL_FAILED_READ_GIT_REFERENCE_FORMAT),
    )?;
    let format = line_content(&format)?;
    let files = matches!(format, b"files" | b"--show-ref-format");
    if format == b"reftable" {
        let list = identity.common_dir.join("reftable/tables.list");
        verify_parent(&list)?;
        verify_unlocked(&list)?;
        regular_permissions(&list)?.ok_or(STALE_LOG.get())?;
    } else if !files {
        let format = String::from_utf8_lossy(format);
        return Err(tr_format!(
            StashRemovalCannotSafelyRemoveSingleStashReferenceFormat,
            format
        ));
    }
    if files {
        let reference = identity.common_dir.join(STASH_REF);
        verify_parent(&reference)?;
        regular_permissions(&reference)?;
        verify_unlocked(&reference)?;
        let log = log_path(identity)?;
        verify_unlocked(&log)?;
        checked_rows(&fs::read(log).map_err(io_error)?, entries)?;
    }
    Ok(files)
}

fn remove_last(
    identity: &Arc<CheckoutIdentity>,
    head: &ChangesHead,
    entry: &StashEntry,
    files: bool,
) -> Result<(), String> {
    // Let Git delete the ref (including any packed copy) and its reflog. Only
    // commit after the prepared transaction locks the tip and the log still
    // contains exactly the selected entry.
    let mut stderr = tempfile::tempfile().map_err(io_error)?;
    let mut command = identity.command();
    let mut child = command
        .args(["update-ref", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr.try_clone().map_err(io_error)?)
        .git_spawn()
        .map_err(io_error)?;
    let mut input = child.stdin.take().expect("Git stdin is piped");
    let mut output = BufReader::new(child.stdout.take().expect("Git stdout is piped"));
    let result = (|| {
        write!(
            input,
            "start\noption no-deref\ndelete {STASH_REF} {}\nprepare\n",
            entry.oid
        )
        .map_err(io_error)?;
        for expected in [b"start: ok".as_slice(), b"prepare: ok".as_slice()] {
            let mut line = Vec::new();
            output.read_until(b'\n', &mut line).map_err(io_error)?;
            if line.trim_ascii_end() != expected {
                return Err(tr!(STASH_REMOVAL_GIT_COULD_NOT_LOCK_ORIGINAL_STASH_REFERENCE).into());
            }
        }
        identity.verify_head(head)?;
        ensure_direct_stash(identity)?;
        let entries = read_entries(identity)?;
        find_entry(&entries, entry)?;
        if entries.len() != 1 {
            return Err(tr!(STASH_REMOVAL_STASH_LIST_CHANGED_REFRESH_BEFORE_REMOVING_ENTRY).into());
        }
        verify_tip(identity, entry)?;
        if files {
            let log_path = log_path(identity)?;
            let _log_lock = GitLock::acquire(&log_path)?;
            // The ref transaction keeps the log protected after releasing its
            // own lock file. A complete read catches rows Git could not show.
            let data = fs::read(log_path).map_err(io_error)?;
            checked_rows(&data, &entries)?;
        }
        writeln!(input, "commit").map_err(io_error)
    })();
    // EOF aborts a prepared Git transaction if we rejected the entry.
    drop(input);
    let status = child.wait().map_err(io_error)?;
    if !status.success() {
        let mut details = Vec::new();
        stderr
            .rewind()
            .and_then(|_| stderr.read_to_end(&mut details))
            .map_err(io_error)?;
        let details = String::from_utf8_lossy(&details);
        let details = details.trim();
        let error = result
            .err()
            .unwrap_or_else(|| tr!(STASH_REMOVAL_GIT_COULD_NOT_FINISH_REMOVING_ENTRY_CHECK).into());
        return Err(if details.is_empty() {
            error
        } else {
            tr_format!(StashRemovalErrorDetails, error, details)
        });
    }
    // A diagnostic read must not turn a completed deletion into a failure.
    let mut details = Vec::new();
    if stderr
        .rewind()
        .and_then(|_| stderr.take(65536).read_to_end(&mut details))
        .is_ok()
    {
        crate::git::diagnostics::report(&command, &details);
    }
    result
}

fn edit_log(
    identity: &Arc<CheckoutIdentity>,
    head: &ChangesHead,
    selected: &StashEntry,
    edit: LogEdit<'_>,
) -> Result<(), String> {
    let ref_path = identity.common_dir.join(STASH_REF);
    let log_path = log_path(identity)?;
    verify_parent(&ref_path)?;
    let _ref_lock = GitLock::acquire(&ref_path)?;
    let _log_lock = GitLock::acquire(&log_path)?;
    identity.verify_head(head)?;
    ensure_direct_stash(identity)?;
    let entries = read_entries(identity)?;
    let selected = find_entry(&entries, selected)?;
    if matches!(edit, LogEdit::Remove) && entries.len() < 2 {
        return Err(tr!(STASH_REMOVAL_STASH_LIST_CHANGED_REFRESH_BEFORE_REMOVING_ENTRY).into());
    }
    verify_tip(identity, &entries[0])?;
    let log_permissions = regular_permissions(&log_path)?.ok_or(STALE_LOG.get())?;
    let data = fs::read(&log_path).map_err(io_error)?;
    let rows = checked_rows(&data, &entries)?;
    let remove_at = rows.len() - selected.index - 1;
    if let LogEdit::Rename(message) = edit {
        let row = rows[remove_at];
        let (header, old) = split_at_byte(row, b'\t').ok_or(STALE_LOG.get())?;
        if old.strip_suffix(b"\n") != Some(selected.log.message.as_slice()) {
            return Err(STALE_LOG.get().into());
        }
        let start = rows[..remove_at].iter().map(|r| r.len()).sum::<usize>();
        let mut edited = Vec::with_capacity(data.len() + message.len());
        edited.extend_from_slice(&data[..start + header.len() + 1]);
        edited.extend_from_slice(message.as_bytes());
        edited.extend_from_slice(&data[start + row.len() - 1..]);
        let log = replacement(&log_path, &edited, log_permissions)?;
        return install(log, &log_path);
    }
    let mut edited = Vec::with_capacity(data.len() - rows[remove_at].len());
    for (index, row) in rows.iter().enumerate() {
        if index == remove_at {
            continue;
        }
        if index == remove_at + 1 {
            let width = selected.oid.len();
            if let Some(previous) = entries.get(selected.index + 1) {
                edited.extend_from_slice(previous.oid.as_bytes());
            } else {
                edited.resize(edited.len() + width, b'0');
            }
            edited.extend_from_slice(&row[width..]);
        } else {
            edited.extend_from_slice(row);
        }
    }
    let log = replacement(&log_path, &edited, log_permissions.clone())?;
    if selected.index != 0 {
        return install(log, &log_path);
    }

    // As in Git's files backend, prepare both files before publishing the log
    // and the new tip. Keep the ref locked through both renames and roll back
    // the log if installation of the new tip fails.
    let ref_permissions =
        regular_permissions(&ref_path)?.unwrap_or_else(|| log_permissions.clone());
    let new_tip = format!("{}\n", entries[1].oid);
    let reference = replacement(&ref_path, new_tip.as_bytes(), ref_permissions)?;
    let backup = replacement(&log_path, &data, log_permissions)?;
    install(log, &log_path)?;
    if let Err(error) = install(reference, &ref_path) {
        if let Err(rollback) = backup.persist(&log_path) {
            let mut original = rollback.file;
            original.disable_cleanup(true);
            return Err(tr_format!(
                StashRemovalStashReflogUpdatedButSavingReferenceRestoring,
                error,
                error_other = rollback.error,
                value = original.path().display()
            ));
        }
        return Err(error);
    }
    Ok(())
}

// Git has no compare-and-swap operation on an individual reflog entry. Let Git
// edit an isolated stack, then publish its manifest under Git's stack lock.
// Readers see either the original or the completely verified replacement.
fn edit_reftable(
    identity: &Arc<CheckoutIdentity>,
    head: &ChangesHead,
    selected: &StashEntry,
    edit: LogEdit<'_>,
) -> Result<(), String> {
    let dir = identity.common_dir.join("reftable");
    let list = dir.join("tables.list");
    let _lock = GitLock::acquire(&list)?;
    let permissions = regular_permissions(&list)?.ok_or(STALE_LOG.get())?;
    let original = fs::read_to_string(&list).map_err(io_error)?;
    let mut expected = read_entries(identity)?;
    let index = find_entry(&expected, selected)?.index;
    ensure_direct_stash(identity)?;
    verify_tip(identity, &expected[0])?;
    identity.verify_head(head)?;
    let tmp = tempfile::tempdir_in(&identity.common_dir).map_err(io_error)?;
    let shadow = tmp.path().join("reftable");
    let command = || {
        let mut cmd = crate::git::common_dir_command(&identity.worktree.root, tmp.path());
        cmd.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "reftable.autoCompactionFactor=0",
        ])
        .env("GIT_NO_REPLACE_OBJECTS", "1");
        cmd
    };
    let hash = if selected.oid.len() == 64 {
        "sha256"
    } else {
        "sha1"
    };
    checked(
        command().args([
            "init",
            "--bare",
            "--template=",
            "--ref-format=reftable",
            &format!("--object-format={hash}"),
        ]),
        STALE_LOG.get(),
    )?;
    fs::create_dir_all(tmp.path().join("objects/info")).map_err(io_error)?;
    fs::write(
        tmp.path().join("objects/info/alternates"),
        b"../../objects\n",
    )
    .map_err(io_error)?;
    // Table files are immutable. Never interpret a manifest line as a path.
    for name in original.lines() {
        check_table_name(name)?;
        let src = dir.join(name);
        regular_permissions(&src)?.ok_or(STALE_LOG.get())?;
        let dst = shadow.join(name);
        if fs::hard_link(&src, &dst).is_err() {
            fs::copy(src, dst).map_err(io_error)?;
        }
    }
    fs::write(shadow.join("tables.list"), &original).map_err(io_error)?;
    if super::entries_from(
        identity,
        crate::git::worktree_command(&identity.worktree.root, tmp.path()),
    )? != expected
    {
        return Err(STALE_LOG.get().into());
    }
    match edit {
        LogEdit::Remove => {
            if expected.len() < 2 {
                return Err(STALE_LOG.get().into());
            }
            checked(
                command().args([
                    "reflog",
                    "delete",
                    "--rewrite",
                    "--updateref",
                    &format!("{STASH_REF}@{{{index}}}"),
                ]),
                STALE_LOG.get(),
            )?;
            expected.remove(index);
        }
        LogEdit::Rename(message) => {
            expected[index].log.message = message.as_bytes().to_vec();
            checked(
                command().args([
                    "update-ref",
                    "--no-deref",
                    "-d",
                    STASH_REF,
                    &expected[0].oid,
                ]),
                STALE_LOG.get(),
            )?;
            for entry in expected.iter().rev() {
                let log = &entry.log;
                checked(
                    command()
                        .env("GIT_COMMITTER_NAME", crate::git::os_string(&log.name)?)
                        .env("GIT_COMMITTER_EMAIL", crate::git::os_string(&log.email)?)
                        .env("GIT_COMMITTER_DATE", crate::git::os_string(&log.date)?)
                        .args(["update-ref", "--no-deref", "--create-reflog", "-m"])
                        .arg(crate::git::os_string(&log.message)?)
                        .args([STASH_REF, &entry.oid]),
                    STALE_LOG.get(),
                )?;
            }
        }
    }
    let actual = super::entries_from(
        identity,
        crate::git::worktree_command(&identity.worktree.root, tmp.path()),
    )?;
    let tip = checked(
        command().args(["show-ref", "--verify", "--hash", STASH_REF]),
        STALE_LOG.get(),
    )?;
    if actual.len() != expected.len()
        || !actual
            .iter()
            .zip(&expected)
            .all(|(a, b)| a.same_log_entry(b))
        || object_id(line_content(&tip)?)? != expected[0].oid
    {
        return Err(STALE_LOG.get().into());
    }
    let updated = fs::read_to_string(shadow.join("tables.list")).map_err(io_error)?;
    identity.verify_head(head)?;
    if updated.is_empty() || fs::read_to_string(&list).map_err(io_error)? != original {
        return Err(STALE_LOG.get().into());
    }
    let manifest = replacement(&list, updated.as_bytes(), permissions)?;
    for name in updated
        .lines()
        .filter(|n| !original.lines().any(|old| old == *n))
    {
        check_table_name(name)?;
        let src = shadow.join(name);
        let mode = regular_permissions(&src)?.ok_or(STALE_LOG.get())?;
        let dest = dir.join(name);
        if fs::hard_link(&src, &dest).is_err() {
            let mut table = Builder::new()
                .suffix(".lock")
                .tempfile_in(&dir)
                .map_err(io_error)?;
            io::copy(&mut fs::File::open(src).map_err(io_error)?, &mut table).map_err(io_error)?;
            table.as_file().set_permissions(mode).map_err(io_error)?;
            table.as_file().sync_all().map_err(io_error)?;
            table
                .persist_noclobber(dest)
                .map_err(|e| io_error(e.error))?;
        }
    }
    install(manifest, &list)
}

fn check_table_name(name: &str) -> Result<(), String> {
    if !name.ends_with(".ref")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return Err(STALE_LOG.get().into());
    }
    Ok(())
}

fn verify_tip(identity: &CheckoutIdentity, entry: &StashEntry) -> Result<(), String> {
    let output = checked(
        identity
            .command()
            .args(["show-ref", "--verify", "--hash", "--", STASH_REF]),
        tr!(STASH_REMOVAL_FAILED_READ_GIT_STASH_REFERENCE),
    )?;
    if object_id(line_content(&output)?)? != entry.oid {
        return Err(STALE_LOG.get().into());
    }
    Ok(())
}

fn checked_rows<'a>(data: &'a [u8], entries: &[StashEntry]) -> Result<Vec<&'a [u8]>, String> {
    let rows: Vec<_> = data.split_inclusive(|&byte| byte == b'\n').collect();
    if rows.len() != entries.len() {
        return Err(STALE_LOG.get().into());
    }
    for (row, entry) in rows.iter().rev().zip(entries) {
        let (old_oid, rest) = split_at_byte(row, b' ').ok_or(STALE_LOG.get())?;
        let (new_oid, _) = split_at_byte(rest, b' ').ok_or(STALE_LOG.get())?;
        if !row.ends_with(b"\n")
            || !is_oid(old_oid)
            || old_oid.len() != new_oid.len()
            || new_oid != entry.oid.as_bytes()
        {
            return Err(STALE_LOG.get().into());
        }
    }
    Ok(rows)
}

fn log_path(identity: &CheckoutIdentity) -> Result<PathBuf, String> {
    let path = identity.common_dir.join("logs").join(STASH_REF);
    verify_parent(&path)?;
    if regular_permissions(&path)?.is_none() {
        return Err(STALE_LOG.get().into());
    }
    Ok(path)
}

fn verify_parent(path: &Path) -> Result<(), String> {
    let parent = path.parent().ok_or(STALE_LOG.get())?;
    if parent.canonicalize().map_err(io_error)? != parent {
        return Err(tr!(STASH_REMOVAL_SYMLINK).into());
    }
    Ok(())
}

fn regular_permissions(path: &Path) -> Result<Option<Permissions>, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.permissions())),
        Ok(_) => Err(tr!(STASH_REMOVAL_SPECIAL_FILE).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}

fn replacement(
    path: &Path,
    data: &[u8],
    permissions: Permissions,
) -> Result<NamedTempFile, String> {
    let mut temp = Builder::new()
        .prefix("stash-")
        .suffix(".lock")
        .tempfile_in(path.parent().ok_or(STALE_LOG.get())?)
        .map_err(io_error)?;
    temp.write_all(data).map_err(io_error)?;
    temp.as_file()
        .set_permissions(permissions)
        .map_err(io_error)?;
    temp.as_file().sync_all().map_err(io_error)?;
    Ok(temp)
}

fn install(file: NamedTempFile, path: &Path) -> Result<(), String> {
    file.persist(path).map_err(|error| io_error(error.error))?;
    Ok(())
}

struct GitLock(PathBuf);

impl GitLock {
    fn acquire(path: &Path) -> Result<Self, String> {
        let lock = lock_path(path);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
            .map_err(|error| tr_format!(StashRemovalFailedLockStashEntryWasKept, error))?;
        Ok(Self(lock))
    }
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    name.into()
}

fn verify_unlocked(path: &Path) -> Result<(), String> {
    match lock_path(path).symlink_metadata() {
        Ok(_) => Err(tr!(STASH_REMOVAL_STASH_REFERENCE_OR_REFLOG_LOCKED_ENTRY_WAS_KEPT).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(error)),
    }
}

impl Drop for GitLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn io_error(error: io::Error) -> String {
    tr_format!(StashRemovalFailedFinishRemovingStash, error)
}
