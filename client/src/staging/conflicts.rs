use super::*;
use crate::conflict_ops::{FileState, contains_markers, fingerprint};

/// The working files and unmerged index entries reviewed for a group operation.
#[derive(Debug)]
pub struct ConflictSelection {
    snapshot: Arc<ChangesSnapshot>,
    paths: BTreeSet<PathBuf>,
    conflicts: BTreeMap<PathBuf, FileState>,
    stageable: bool,
}

impl ConflictSelection {
    pub fn prepare(snapshot: Arc<ChangesSnapshot>, paths: Vec<PathBuf>) -> Result<Self, String> {
        let paths: BTreeSet<_> = paths.into_iter().collect();
        let mut conflicts = BTreeMap::new();
        let mut stageable = snapshot
            .unstaged
            .iter()
            .filter(|f| paths.contains(&f.path))
            .count()
            == paths.len();
        for record in &snapshot.staged_records {
            let ChangeKind::Conflicted(code) = &record.file.kind else {
                continue;
            };
            let path = &record.file.path;
            if !paths.contains(path) {
                continue;
            }
            // Porcelain v2 "u" records carry three index modes followed by the worktree mode.
            let mut modes = record.state.split(|b| *b == b' ').skip(3);
            let regular = |mode: &[u8]| matches!(mode, b"000000" | b"100644" | b"100755");
            let index_regular = modes.by_ref().take(3).all(regular);
            let work_mode = modes.next().ok_or(STALE_DIFF.get())?;
            if !index_regular || !regular(work_mode) {
                return Err(tr!(CONFLICT_RESTORE_REGULAR_ONLY).into());
            }
            let state = fingerprint(&snapshot.worktree, path).ok_or(STALE_DIFF.get())?;
            if (state == FileState::Missing) != (work_mode == b"000000") {
                return Err(STALE_DIFF.get().into());
            }
            stageable = stageable
                && code == "UU"
                && (state == FileState::Missing
                    || !File::open(snapshot.worktree.root.join(path))
                        .and_then(contains_markers)
                        .map_err(io_error)?);
            conflicts.insert(path.clone(), state);
        }
        if conflicts.is_empty() {
            return Err(STALE_INDEX.get().into());
        }
        Ok(Self {
            snapshot,
            paths,
            conflicts,
            stageable,
        })
    }

    pub fn worktree(&self) -> &WorktreeTarget {
        &self.snapshot.worktree
    }

    pub fn can_discard(&self) -> bool {
        self.snapshot.head.oid.is_some() && self.conflicts.len() == self.paths.len()
    }

    pub fn can_stage(&self) -> bool {
        self.stageable
    }

    pub fn includes_deletion(&self) -> bool {
        self.conflicts
            .values()
            .any(|state| *state == FileState::Missing)
    }

    fn verify(&self, repo: &Repo<'_>) -> Result<(), String> {
        repo.verify_identity(&self.snapshot.identity)?;
        let targets = self.paths.iter().map(PathBuf::as_path).collect();
        repo.verify_batch(&self.snapshot, &targets, DiffSide::Unstaged)?;
        for (path, expected) in &self.conflicts {
            if fingerprint(self.worktree(), path).as_ref() != Some(expected) {
                return Err(STALE_DIFF.get().into());
            }
        }
        Ok(())
    }

    pub fn discard(&self) -> Result<usize, String> {
        if !self.can_discard() {
            return Err(STALE_DIFF.get().into());
        }
        let repo = Repo::open(self.worktree())?;
        self.verify(&repo)?;
        let mut paths = Vec::new();
        for path in &self.paths {
            write_relative_path(&mut paths, path);
        }
        repo.verify_current(&self.snapshot.head)?;
        let oid = self
            .snapshot
            .head
            .oid
            .as_ref()
            .ok_or(STALE_CHECKOUT.get())?;
        // One literal, NUL-delimited path list avoids per-file writes and command-line limits.
        git::checked_with_input(
            git::worktree_command(&self.worktree().root, &repo.identity.git_dir)
                .env("GIT_NO_REPLACE_OBJECTS", "1")
                .args([
                    "-c",
                    "submodule.recurse=false",
                    "restore",
                    "--staged",
                    "--worktree",
                    "--source",
                ])
                .arg(oid)
                .args(["--pathspec-from-file=-", "--pathspec-file-nul"]),
            &paths,
            tr!(CONFLICT_UPDATE_FAILED),
        )?;
        Ok(self.paths.len())
    }

    pub fn stage(&self) -> Result<usize, String> {
        if !self.can_stage() {
            return Err(tr!(COMMON_RESOLVE_FILE_CONFLICTS_FIRST).into());
        }
        let mut repo = Repo::open(self.worktree())?;
        let mut files = Vec::with_capacity(self.paths.len());
        for file in &self.snapshot.unstaged {
            if self.paths.contains(&file.path) {
                let mut file = file.clone();
                if let Some(state) = self.conflicts.get(&file.path) {
                    file.kind = match state {
                        FileState::Missing => ChangeKind::Deleted,
                        FileState::Present(_) => ChangeKind::Modified,
                    };
                }
                files.push(file);
            }
        }
        repo.track_paths(files.iter().flat_map(FileChange::operation_paths));
        let lock = repo.lock_index()?;
        self.verify(&repo)?;
        repo.install_staged(
            &self.snapshot,
            &files.iter().collect::<Vec<_>>(),
            lock,
            None,
        )
    }
}
