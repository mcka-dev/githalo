use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileOperation {
    Stash { include_staged: bool },
    Executable(bool),
    Assume,
    Skip,
    Remove,
    Delete,
    DeleteIncludingFolders,
}

pub(crate) fn apply_files(
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
    operation: FileOperation,
    message: &str,
) -> Result<(), String> {
    let mut selected: BTreeSet<_> = paths.iter().map(PathBuf::as_path).collect();
    if selected.is_empty() || selected.iter().any(|path| !is_worktree_path(path)) {
        return Err(STALE_DIFF.get().into());
    }
    let mut repo = Repo::open(&snapshot.worktree)?;
    repo.verify_identity(&snapshot.identity)?;
    repo.track_paths(selected.iter().copied());
    if matches!(operation, FileOperation::Stash { .. }) {
        repo.track_paths(
            snapshot
                .staged
                .iter()
                .chain(&snapshot.unstaged)
                .filter(|f| selected.contains(f.path.as_path()))
                .flat_map(FileChange::operation_paths),
        );
    }
    let mut lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;
    let current = repo.changes(Some(&index))?;
    if current.head != snapshot.head || current.staged_records != snapshot.staged_records {
        return Err(STALE_INDEX.get().into());
    }
    if matches!(
        operation,
        FileOperation::Stash { .. } | FileOperation::Delete | FileOperation::DeleteIncludingFolders
    ) {
        let changes = |s: &ChangesSnapshot| {
            s.staged
                .iter()
                .chain(&s.unstaged)
                .filter(|f| selected.contains(f.path.as_path()))
                .cloned()
                .collect::<Vec<_>>()
        };
        let files = changes(snapshot);
        if files != changes(&current)
            || files.iter().map(|f| &f.path).collect::<BTreeSet<_>>().len() != selected.len()
        {
            return Err(STALE_DIFF.get().into());
        }
        let FileOperation::Stash { include_staged } = operation else {
            if files.iter().any(|f| {
                !current.can_delete_entry(&f.path, &f.kind)
                    || snapshot.is_untracked_directory(&f.path)
                        != current.is_untracked_directory(&f.path)
                    || (current.is_untracked_directory(&f.path)
                        && operation != FileOperation::DeleteIncludingFolders)
            }) {
                return Err(tr!(LOCAL_DELETE_FILES_ONLY).into());
            }
            repo.verify_current(&snapshot.head)?;
            return crate::project_files::delete_working_entries(
                &snapshot.worktree.root,
                &selected,
                &current.untracked_directories,
            );
        };
        if files
            .iter()
            .any(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
        {
            return Err(STALE_DIFF.get().into());
        }
        selected.extend(files.iter().flat_map(FileChange::operation_paths));
        let oid = snapshot
            .head
            .oid
            .as_deref()
            .ok_or(tr!(STASH_SAVE_CANNOT_STASH_CHANGES_BEFORE_FIRST_COMMIT))?;
        crate::stash::verify_stash_target(&snapshot.worktree)?;
        // Git records the entire index in the stash's second parent, even with a pathspec.
        // Use a private index for Git's cleanup and publish only the selected changes.
        let isolated = scratch.path().join("selected");
        checked(
            repo.command(Some(&isolated)).args(["read-tree", oid]),
            tr!(LOCAL_STASH_FAILED),
        )?;
        let original = repo.entries(Some(&index))?;
        let head = repo.entries(Some(&isolated))?;
        let mut input = Vec::new();
        for path in &selected {
            if [&original, &head].iter().any(|entries| {
                single_entry(entries, path).is_some_and(|e| e.mode == "160000" || e.intent_to_add)
            }) || snapshot
                .worktree
                .root
                .join(path)
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
            {
                return Err(tr!(LOCAL_FILES_ONLY).into());
            }
            write_relative_path(&mut input, path);
        }
        if include_staged {
            repo.copy_index(&isolated)?;
        } else {
            repo.set_paths_from(&isolated, &original, &selected, head.clone())?;
        }
        repo.set_paths_from(&index, &head, &selected, original)?;
        lock.prepare(&index)?;
        let mut command = repo.command(Some(&isolated));
        command.args([
            "stash",
            "push",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ]);
        if files.iter().any(|f| {
            matches!(
                f.kind,
                ChangeKind::Untracked | ChangeKind::Deleted | ChangeKind::Renamed
            )
        }) {
            command.arg("--include-untracked");
        }
        if !message.is_empty() {
            command.arg("--message").arg(message);
        }
        repo.verify_current(&snapshot.head)?;
        let output = checked_input(&mut command, &input, tr!(LOCAL_STASH_FAILED))?;
        if output.trim_ascii() == b"No local changes to save" {
            return Err(STALE_DIFF.get().into());
        }
        repo.verify_current(&snapshot.head)?;
        return lock.publish();
    }
    let entries = repo.entries(Some(&index))?;
    let task = tr!(STAGING_FAILED_UPDATE_SELECTED_INDEX_ENTRIES);
    let mut input = Vec::new();
    for path in &selected {
        let entry = single_entry(&entries, path)
            .filter(|e| !e.intent_to_add && matches!(e.mode.as_str(), "100644" | "100755"))
            .ok_or(tr!(LOCAL_FILES_ONLY))?;
        if let FileOperation::Executable(on) = operation {
            // Reuse the staged blob, even for partially staged files.
            write_entry(
                &mut input,
                if on { "100755" } else { "100644" },
                &entry.oid,
                0,
                path,
            );
        } else if operation == FileOperation::Remove {
            write_relative_path(&mut input, path);
        }
    }
    if operation == FileOperation::Remove {
        checked_input(
            repo.command(Some(&index)).args([
                "rm",
                "--cached",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ]),
            &input,
            task,
        )?;
    } else {
        let tags = checked(
            repo.command(Some(&index)).args(["ls-files", "-v", "-z"]),
            task,
        )?;
        let mut flags: [Vec<u8>; 4] = Default::default();
        for record in nul_records(&tags)? {
            let path = record.get(2..).ok_or(task)?;
            if !repo.index_paths.contains(path) {
                continue;
            }
            let mut append = |index: usize| {
                flags[index].extend_from_slice(path);
                flags[index].push(0);
            };
            let assume = record[0].is_ascii_lowercase();
            let skip = record[0].eq_ignore_ascii_case(&b'S');
            match operation {
                FileOperation::Assume => append(usize::from(assume)),
                FileOperation::Skip => append(2 + usize::from(skip)),
                _ => {
                    if assume {
                        append(0);
                    }
                    if skip {
                        append(2);
                    }
                }
            }
        }
        if matches!(operation, FileOperation::Executable(_)) {
            checked_input(
                repo.command(Some(&index))
                    .args(["update-index", "-z", "--index-info"]),
                &input,
                task,
            )?;
        }
        for (flag, data) in [
            "--assume-unchanged",
            "--no-assume-unchanged",
            "--skip-worktree",
            "--no-skip-worktree",
        ]
        .into_iter()
        .zip(flags)
        {
            if !data.is_empty() {
                checked_input(
                    repo.command(Some(&index))
                        .args(["update-index", flag, "-z", "--stdin"]),
                    &data,
                    task,
                )?;
            }
        }
    }
    repo.verify_current(&snapshot.head)?;
    lock.install(&index)
}
