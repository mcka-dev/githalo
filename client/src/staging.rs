//! Working tree and index changes, bound to the checkout that produced the preview.

mod batch;
pub(crate) use batch::BATCH_PROGRESS_THRESHOLD;
mod blobs;
mod commit;
mod editor;
pub use editor::{CompareDocument, DraftBlock, IndexDocument, IndexRevision, compare_drafts};
mod conflicts;
mod local;
mod numstat;
mod patch;
pub use conflicts::ConflictSelection;
pub use local::FileOperation;
pub(crate) use local::apply_files;
pub use numstat::{LineCounts, LineStats};

pub use commit::{
    CommitOptions, CommitPreview, CommitScope, CommitSelection, amend_with_scope, commit,
    commit_with_options, prepare_commit, quick_commit_scope, quick_commit_staged,
};

use crate::git::performance::{Metric, Timer};
use crate::i18n::LocalizedText;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
};

use tempfile::TempDir;

use crate::{
    git::{
        self, WorktreeIdentity as RepoIdentity, checked, failure, line_content as line, object_id,
        os_string as os_bytes, run, split_at_byte as split_byte, worktree_identity,
    },
    history::DiffQueryOptions,
    worktree::WorktreeTarget,
};

const STALE_CHECKOUT: LocalizedText = msg::STAGING_WORKTREE_OR_HEAD_CHANGED_REFRESH_SELECT_AGAIN;
const STALE_DIFF: LocalizedText = msg::STAGING_FILE_DIFF_CHANGED_REFRESH_SELECT_AGAIN;
const STALE_INDEX: LocalizedText = msg::STAGING_INDEX_CHANGED_REFRESH_CONFIRM_AGAIN;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangesHead {
    /// Full symbolic branch reference. None identifies a detached HEAD.
    pub branch_ref: Option<OsString>,
    /// Full commit ID. None identifies an unborn branch.
    pub oid: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DiffSide {
    Staged,
    Unstaged,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileChange {
    pub path: PathBuf,
    pub previous_path: Option<PathBuf>,
    pub kind: ChangeKind,
}

impl FileChange {
    fn paths(&self) -> impl Iterator<Item = &Path> {
        self.previous_path
            .iter()
            .map(PathBuf::as_path)
            .chain([self.path.as_path()])
    }

    fn operation_paths(&self) -> impl Iterator<Item = &Path> {
        self.previous_path
            .iter()
            .filter(|_| matches!(self.kind, ChangeKind::Renamed))
            .map(PathBuf::as_path)
            .chain([self.path.as_path()])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangesSnapshot {
    pub worktree: WorktreeTarget,
    pub head: ChangesHead,
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    identity: RepoIdentity,
    staged_records: Vec<StagedRecord>,
    non_file_paths: BTreeSet<PathBuf>,
    untracked_directories: BTreeSet<PathBuf>,
}

impl ChangesSnapshot {
    /// Use the worktree mode from porcelain v2 even for a selection on the staged side.
    pub fn can_delete_entry(&self, path: &Path, kind: &ChangeKind) -> bool {
        *kind != ChangeKind::Deleted && !self.non_file_paths.contains(path)
    }

    pub fn is_untracked_directory(&self, path: &Path) -> bool {
        self.untracked_directories.contains(path)
    }

    pub(crate) fn same_preview_base(&self, prior: &Self, diff: &ChangeDiff) -> bool {
        if self.identity != prior.identity
            || self.identity != diff.identity
            || self.head != prior.head
            || self.head != diff.head
            || self.worktree != diff.worktree
        {
            return false;
        }
        // The loader shares the previous snapshot when status is unchanged.
        if std::ptr::eq(self, prior) {
            return true;
        }
        let current = self.staged_record(&diff.file.path);
        current == prior.staged_record(&diff.file.path)
            && match diff.side {
                DiffSide::Staged => current.is_some_and(|record| record.file == diff.file),
                DiffSide::Unstaged => self.unstaged.contains(&diff.file),
            }
    }

    fn staged_record(&self, path: &Path) -> Option<&StagedRecord> {
        self.staged_records.iter().find(|r| r.file.path == path)
    }

    // A background hint for the UI only. Mutations always check Git again.
    pub(crate) fn no_operation_markers(&self) -> bool {
        let dir = &self.identity.git_dir;
        !(cfg!(windows) && crate::wsl::is_wsl_path(&self.worktree.root))
            && dir == &self.worktree.root.join(".git")
            && dir.is_dir()
            && [
                "reftable",
                "commondir",
                "MERGE_HEAD",
                "SQUASH_MSG",
                "CHERRY_PICK_HEAD",
                "REVERT_HEAD",
                "sequencer",
                "rebase-merge",
                "rebase-apply",
            ]
            .iter()
            .all(|name| matches!(dir.join(name).try_exists(), Ok(false)))
    }

    fn files(&self, side: DiffSide) -> &[FileChange] {
        match side {
            DiffSide::Staged => &self.staged,
            DiffSide::Unstaged => &self.unstaged,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeDiff {
    pub conflict: Option<crate::conflict_ops::ConflictPreview>,
    pub worktree: WorktreeTarget,
    pub head: ChangesHead,
    pub side: DiffSide,
    pub file: FileChange,
    pub text: String,
    pub hunks: Vec<ChangeHunk>,
    pub full_context: bool,
    pub ignore_whitespace: bool,
    identity: RepoIdentity,
    patch: patch::Preview,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeHunk {
    pub id: usize,
    pub header: String,
    pub text: String,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
}

pub fn changes(worktree: &WorktreeTarget) -> Result<ChangesSnapshot, String> {
    Repo::open(worktree)?.changes(None)
}

pub fn diff(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
) -> Result<ChangeDiff, String> {
    diff_with_context(snapshot, side, file, false)
}

pub fn diff_with_context(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
    full_context: bool,
) -> Result<ChangeDiff, String> {
    diff_with_options(
        snapshot,
        side,
        file,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

pub fn diff_with_options(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
    options: DiffQueryOptions,
) -> Result<ChangeDiff, String> {
    preview_if_current(snapshot, side, file, options, || true)
}

/// Interactive reads can be superseded between Git processes. A canceled
/// result is discarded by the caller; the final HEAD check is never bypassed.
pub(crate) fn preview_if_current(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
    options: DiffQueryOptions,
    current: impl Fn() -> bool + Sync,
) -> Result<ChangeDiff, String> {
    let check = || {
        if current() {
            Ok(())
        } else {
            Err(STALE_DIFF.get().to_owned())
        }
    };
    if !snapshot.files(side).contains(file) {
        return Err(STALE_DIFF.get().into());
    }
    let repo = Repo::open(&snapshot.worktree)?;
    repo.verify_identity(&snapshot.identity)?;
    check()?;
    // For ordinary tracked edits the pathspec and base are already known.
    // Overlap the two independent reads, but publish neither until the exact
    // file, checkout and HEAD have all been validated. Writes still confirm
    // the full patch against the live index.
    let result = if file.kind == ChangeKind::Modified
        && file.previous_path.is_none()
        && is_worktree_path(&file.path)
    {
        std::thread::scope(|scope| {
            let patch = scope.spawn(|| {
                check()?;
                repo.diff_with_options(None, snapshot, side, file, options)
            });
            let state = repo.changes_for_file(None, file)?;
            check_head(&snapshot.head, &state.head)?;
            if !state.files(side).contains(file) {
                return Err(STALE_DIFF.get().into());
            }
            patch
                .join()
                .unwrap_or_else(|_| Err(STALE_DIFF.get().into()))
        })?
    } else {
        let state = repo.changes_for_file(None, file)?;
        check_head(&snapshot.head, &state.head)?;
        check()?;
        repo.diff_with_options(None, &state, side, file, options)?
    };
    check()?;
    if let Some((branch_ref, oid)) = git::preview_tip(&repo.worktree.root, &repo.identity.git_dir) {
        check_head(
            &snapshot.head,
            &ChangesHead {
                branch_ref,
                oid: Some(oid),
            },
        )?;
    } else {
        repo.check_head(&snapshot.head)?;
    }
    Ok(result)
}

/// Update the index only. An empty hunk list selects the whole file.
pub fn update_index(
    worktree: &WorktreeTarget,
    preview: &ChangeDiff,
    hunk_ids: &[usize],
) -> Result<(), String> {
    let _timer = Timer::start(match preview.side {
        DiffSide::Staged => Metric::Unstage,
        DiffSide::Unstaged => Metric::Stage,
    });
    if worktree != &preview.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    if preview.ignore_whitespace && !hunk_ids.is_empty() {
        return Err(tr!(STAGING_TURN_OFF_IGNORE_WHITESPACE_BEFORE_WORKING_INDIVIDUAL_HUNKS).into());
    }
    let mut repo = Repo::open(worktree)?;
    repo.track_paths(preview.file.operation_paths());
    repo.verify_identity(&preview.identity)?;
    let lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;
    let snapshot = repo.changes_for_file(Some(&index), &preview.file)?;
    let confirmed = repo.confirm_diff(worktree, Some(&index), &snapshot, preview)?;
    let before = repo.entries(Some(&index))?;
    let after = if hunk_ids.is_empty() {
        match confirmed.side {
            DiffSide::Unstaged => {
                repo.stage_files(&index, Some(Cow::Borrowed(&before)), &[&confirmed.file])?
            }
            DiffSide::Staged => {
                let paths = confirmed.file.operation_paths().collect();
                let head = repo.tree_entries(snapshot.head.oid.as_deref(), &paths)?;
                repo.set_paths_from(&index, &head, &paths, before.clone())?
            }
        }
    } else {
        repo.with_blobs(&index, |blobs| {
            repo.apply_hunks(
                &index,
                &before,
                &confirmed,
                hunk_ids,
                confirmed.side == DiffSide::Staged,
                blobs,
            )
        })?
    };
    if before == after {
        return Err(tr!(STAGING_SELECTED_CHANGES_DID_NOT_CHANGE_INDEX).into());
    }
    // Re-read the original index/worktree comparison after Git consumed its input.
    let current = repo.changes_for_file(None, &preview.file)?;
    repo.confirm_diff(worktree, None, &current, preview)?;
    repo.verify_current(&preview.head)?;
    lock.install(&index)
}

/// Apply a single diff block (`block_index`) into the Git index:
/// - For `DiffSide::Unstaged` (`Index` vs `Working Tree`): stages only that block from Working Tree into Index.
/// - For `DiffSide::Staged` (`HEAD` vs `Index`): unstages only that block by applying HEAD's block into Index.
pub fn apply_diff_block_to_index(
    worktree: &WorktreeTarget,
    preview: &ChangeDiff,
    block_index: usize,
    append: bool,
) -> Result<(), String> {
    if worktree != &preview.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    if preview.ignore_whitespace {
        return Err(tr!(STAGING_TURN_OFF_IGNORE_WHITESPACE_BEFORE_STAGING_OR).into());
    }
    if matches!(
        preview.file.kind,
        ChangeKind::Conflicted(_) | ChangeKind::TypeChanged | ChangeKind::Untracked
    ) {
        return Err(tr!(STAGING_FILE_TYPE_DOES_NOT_SUPPORT_STAGING_INDIVIDUAL_HUNKS).into());
    }
    let mut repo = Repo::open(worktree)?;
    repo.track_paths(preview.file.operation_paths());
    repo.verify_identity(&preview.identity)?;
    let lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;
    let snapshot = repo.changes_for_file(Some(&index), &preview.file)?;
    let confirmed = repo.confirm_diff(worktree, Some(&index), &snapshot, preview)?;
    let before = repo.entries(Some(&index))?;

    let path = &confirmed.file.path;
    let existing_entry = single_entry(&before, path).cloned();
    let (base_bytes, mode) = match existing_entry.as_ref() {
        Some(entry) => {
            let bytes = checked(
                repo.command(Some(&index))
                    .args(["cat-file", "blob", &entry.oid]),
                tr!(STAGING_FAILED_READ_STAGED_FILE_CONTENTS),
            )?;
            (bytes, entry.mode.clone())
        }
        None if confirmed.side == DiffSide::Staged
            && matches!(confirmed.file.kind, ChangeKind::Deleted) =>
        {
            let paths: BTreeSet<&Path> = [path.as_path()].into_iter().collect();
            let head_entries = repo.tree_entries(snapshot.head.oid.as_deref(), &paths)?;
            let head_mode = single_entry(&head_entries, path)
                .map(|e| e.mode.clone())
                .unwrap_or_else(|| "100644".to_owned());
            (Vec::new(), head_mode)
        }
        None => {
            return Err(tr!(STAGING_STAGED_FILE_SELECTED_HUNK_MISSING).into());
        }
    };

    if confirmed.text.contains('\u{fffd}') {
        return Err(tr!(REPO_CONFIG_ENCODING_ERROR).into());
    }
    let codec = crate::text_encoding::Codec::detect(&worktree.root, &base_bytes);
    let base_text = codec.decode(base_bytes)?;
    let base_bytes = base_text.as_bytes();
    let updated_bytes = match confirmed.side {
        DiffSide::Staged => crate::diff_apply::apply_diff_block_to_bytes(
            base_bytes,
            &confirmed.text,
            block_index,
            append,
        )?,
        DiffSide::Unstaged => crate::diff_apply::apply_diff_block_to_left_bytes(
            base_bytes,
            &confirmed.text,
            block_index,
        )?,
    };

    if updated_bytes == base_bytes {
        return Err(tr!(STAGING_SELECTED_HUNKS_DID_NOT_CHANGE_INDEX).into());
    }

    let blocks_count = crate::diff_apply::parse_diff_blocks(&confirmed.text).len();
    let remove_from_index = ((confirmed.side == DiffSide::Staged
        && matches!(confirmed.file.kind, ChangeKind::Added))
        || (confirmed.side == DiffSide::Unstaged
            && matches!(confirmed.file.kind, ChangeKind::Deleted)))
        && updated_bytes.is_empty()
        && blocks_count <= 1;

    let after = if remove_from_index {
        let paths: BTreeSet<&Path> = [path.as_path()].into_iter().collect();
        repo.set_paths_from(&index, &Entries::new(), &paths, before.clone())?
    } else {
        let updated =
            std::str::from_utf8(&updated_bytes).map_err(|_| tr!(REPO_CONFIG_ENCODING_ERROR))?;
        let codec = if base_bytes.is_ascii() {
            confirmed.patch.codec(&worktree.root)
        } else {
            codec
        };
        editor::write_blob(&repo, &index, path, &mode, &codec.encode(updated)?)?;
        let after = repo.entries(Some(&index))?;
        check_changed_paths(&before, &after, [path.as_path()])?;
        after
    };
    if before == after {
        return Err(tr!(STAGING_SELECTED_HUNKS_DID_NOT_CHANGE_INDEX).into());
    }
    let current = repo.changes_for_file(None, &preview.file)?;
    repo.confirm_diff(worktree, None, &current, preview)?;
    repo.verify_current(&preview.head)?;
    lock.install(&index)
}

/// Atomically stage the selection. Conflicts require a checked resolution preview.
pub fn batch_stage_paths(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
) -> Result<usize, String> {
    batch_stage_with_progress(worktree, snapshot, paths, &mut |_, _| {})
}

pub(crate) fn batch_stage_with_progress(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
    progress: &mut (dyn FnMut(usize, usize) + Send),
) -> Result<usize, String> {
    let _timer = Timer::start(Metric::Stage);
    if worktree != &snapshot.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    let targets: BTreeSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
    if targets.is_empty() {
        return Ok(0);
    }
    let to_stage: Vec<&FileChange> = snapshot
        .unstaged
        .iter()
        .filter(|file| {
            !matches!(file.kind, ChangeKind::Conflicted(_)) && targets.contains(file.path.as_path())
        })
        .collect();
    if to_stage.len() != targets.len() {
        return Err(STALE_DIFF.get().into());
    }

    let mut repo = Repo::open(worktree)?;
    repo.track_paths(to_stage.iter().flat_map(|file| file.operation_paths()));
    repo.verify_identity(&snapshot.identity)?;
    let lock = repo.lock_index()?;
    if targets.len() > 1 {
        repo.verify_batch(snapshot, &targets, DiffSide::Unstaged)?;
    }
    repo.install_staged(snapshot, &to_stage, lock, Some(progress))
}

impl Repo<'_> {
    fn verify_batch(
        &self,
        snapshot: &ChangesSnapshot,
        targets: &BTreeSet<&Path>,
        side: DiffSide,
    ) -> Result<(), String> {
        let current = self.read_changes(None, side == DiffSide::Unstaged, [])?;
        check_head(&snapshot.head, &current.head)?;
        let selected = |record: &&StagedRecord| targets.contains(record.file.path.as_path());
        if !snapshot
            .staged_records
            .iter()
            .filter(selected)
            .eq(current.staged_records.iter().filter(selected))
        {
            return Err(STALE_INDEX.get().into());
        }
        let selected = |file: &&FileChange| targets.contains(file.path.as_path());
        if !snapshot
            .files(side)
            .iter()
            .filter(selected)
            .eq(current.files(side).iter().filter(selected))
        {
            return Err(STALE_DIFF.get().into());
        }
        Ok(())
    }

    fn install_staged(
        &self,
        snapshot: &ChangesSnapshot,
        to_stage: &[&FileChange],
        lock: IndexLock<'_>,
        progress: Option<&mut (dyn FnMut(usize, usize) + Send)>,
    ) -> Result<usize, String> {
        let scratch = self.scratch()?;
        let index = scratch.path().join("index");
        self.copy_index(&index)?;
        if let Some(progress) = progress
            && to_stage.len() >= BATCH_PROGRESS_THRESHOLD
        {
            self.stage_batch(&index, to_stage, progress)?;
        } else {
            self.stage_files(&index, None, to_stage)?;
        }
        self.verify_current(&snapshot.head)?;
        lock.install(&index)?;
        Ok(to_stage.len())
    }
}

/// Atomically unstage all matching staged files in `paths` back to `HEAD`.
pub fn batch_unstage_paths(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
) -> Result<usize, String> {
    let _timer = Timer::start(Metric::Unstage);
    if worktree != &snapshot.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    let targets: BTreeSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
    if targets.is_empty() {
        return Ok(0);
    }
    let to_unstage: Vec<&FileChange> = snapshot
        .staged
        .iter()
        .filter(|file| {
            !matches!(file.kind, ChangeKind::Conflicted(_)) && targets.contains(file.path.as_path())
        })
        .collect();
    if to_unstage.len() != targets.len() {
        return Err(STALE_DIFF.get().into());
    }

    let mut repo = Repo::open(worktree)?;
    repo.track_paths(to_unstage.iter().flat_map(|file| file.operation_paths()));
    repo.verify_identity(&snapshot.identity)?;
    let lock = repo.lock_index()?;
    if targets.len() > 1 {
        repo.verify_batch(snapshot, &targets, DiffSide::Staged)?;
    }
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;
    let mut op_paths: BTreeSet<&Path> = BTreeSet::new();
    for file in &to_unstage {
        op_paths.extend(file.operation_paths());
    }
    let head = repo.tree_entries(snapshot.head.oid.as_deref(), &op_paths)?;
    repo.set_paths_from(&index, &head, &op_paths, repo.entries(Some(&index))?)?;
    repo.verify_current(&snapshot.head)?;
    lock.install(&index)?;
    Ok(to_unstage.len())
}

/// Append one or more worktree-relative paths to the repository root `.gitignore` (deduplicated).
pub fn add_to_gitignore(worktree: &WorktreeTarget, paths: &[PathBuf]) -> Result<usize, String> {
    let mut patterns: Vec<String> = Vec::new();
    for path in paths {
        if !is_worktree_path(path) {
            return Err(tr!(COMMON_PATH_MUST_BE_INSIDE_CURRENT_REPOSITORY_WORKTREE).into());
        }
        if path
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == ".git")
        {
            return Err(tr!(STAGING_CANNOT_ADD_GIT_DIRECTORY_GITIGNORE).into());
        }
        let normalized = path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_owned();
        if !normalized.is_empty() {
            let escaped = escape_gitignore_pattern(&normalized);
            if !patterns.contains(&escaped) {
                patterns.push(escaped);
            }
        }
    }
    if patterns.is_empty() {
        return Ok(0);
    }
    let ignore_path = worktree.root.join(".gitignore");
    if let Ok(meta) = fs::symlink_metadata(&ignore_path)
        && meta.file_type().is_symlink()
    {
        let root_real = fs::canonicalize(&worktree.root)
            .map_err(|e| tr_format!(StagingFailedResolveWorktreeRoot, e))?;
        let target_real = fs::canonicalize(&ignore_path).map_err(|_| {
            tr!(STAGING_CANNOT_WRITE_THROUGH_DANGLING_GITIGNORE_SYMLINK_OR).to_owned()
        })?;
        if !target_real.starts_with(&root_real) {
            return Err(tr!(STAGING_GITIGNORE_SYMLINK_OUTSIDE_REPO).into());
        }
    }
    let existing = match fs::read_to_string(&ignore_path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(tr_format!(StagingFailedReadGitignore, err));
        }
    };
    let existing_lines: BTreeSet<&str> = existing.lines().map(str::trim).collect();
    let new_entries: Vec<&str> = patterns
        .iter()
        .map(String::as_str)
        .filter(|p| !existing_lines.contains(p))
        .collect();
    if new_entries.is_empty() {
        return Ok(0);
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    for entry in &new_entries {
        updated.push_str(entry);
        updated.push('\n');
    }
    fs::write(&ignore_path, updated).map_err(|e| tr_format!(StagingFailedWriteGitignore, e))?;
    Ok(new_entries.len())
}

fn escape_gitignore_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for (idx, ch) in raw.chars().enumerate() {
        if (idx == 0 && matches!(ch, '#' | '!')) || matches!(ch, '*' | '?' | '[') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

struct Repo<'a> {
    worktree: &'a WorktreeTarget,
    identity: RepoIdentity,
    index: PathBuf,
    index_paths: HashSet<Vec<u8>>, // Index names lack porcelain's trailing slash on embedded worktrees.
}

type Index<'a> = Option<&'a Path>;

impl<'a> Repo<'a> {
    fn open(worktree: &'a WorktreeTarget) -> Result<Self, String> {
        let identity = worktree_identity(&worktree.root)?;
        let index = identity.git_dir.join("index");
        Ok(Self {
            worktree,
            identity,
            index,
            index_paths: HashSet::new(),
        })
    }

    fn track_paths<'p>(&mut self, paths: impl IntoIterator<Item = &'p Path>) {
        self.index_paths.extend(paths.into_iter().map(|path| {
            let path = crate::platform::git_path(path);
            let bytes = path.as_encoded_bytes();
            bytes.strip_suffix(b"/").unwrap_or(bytes).to_vec()
        }));
    }

    fn verify_identity(&self, identity: &RepoIdentity) -> Result<(), String> {
        if &self.identity != identity {
            return Err(STALE_CHECKOUT.get().into());
        }
        Ok(())
    }

    fn command(&self, index: Index<'_>) -> Command {
        let mut cmd = git::read_command(&self.worktree.root);
        if let Some(index) = index {
            cmd.args(["-c", "core.hooksPath=/dev/null"]).env(
                "GIT_INDEX_FILE",
                crate::platform::git_path_for(&self.worktree.root, index),
            );
        }
        cmd
    }

    fn symbolic_head(&self) -> Result<Option<OsString>, String> {
        let output = run(self.command(None).args(["symbolic-ref", "--quiet", "HEAD"]))?;
        match output.status.code() {
            Some(0) => Ok(Some(os_bytes(line(&output.stdout)?)?)),
            Some(1) => Ok(None),
            _ => Err(command_error(
                tr!(COMMON_FAILED_READ_CURRENT_BRANCH),
                &output,
            )),
        }
    }

    fn head(&self) -> Result<ChangesHead, String> {
        let branch_ref = self.symbolic_head()?;
        let output =
            run(self
                .command(None)
                .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]))?;
        let oid = match output.status.code() {
            Some(0) => Some(object_id(line(&output.stdout)?)?),
            Some(1) if branch_ref.is_some() => None,
            _ => {
                return Err(command_error(
                    tr!(COMMON_FAILED_READ_CURRENT_COMMIT),
                    &output,
                ));
            }
        };
        Ok(ChangesHead { branch_ref, oid })
    }

    fn check_head(&self, expected: &ChangesHead) -> Result<(), String> {
        check_head(expected, &self.head()?)
    }

    fn verify_current(&self, head: &ChangesHead) -> Result<(), String> {
        if let (Some(branch), Some(oid)) = (&head.branch_ref, &head.oid)
            && let Some(matches) =
                git::check_worktree_tip(&self.worktree.root, &self.identity, branch, oid)?
        {
            return if matches {
                Ok(())
            } else {
                Err(STALE_CHECKOUT.get().into())
            };
        }
        self.verify_identity(&worktree_identity(&self.worktree.root)?)?;
        self.check_head(head)
    }

    fn changes(&self, index: Index<'_>) -> Result<ChangesSnapshot, String> {
        self.read_changes(index, true, [])
    }

    fn changes_for_file(
        &self,
        index: Index<'_>,
        file: &FileChange,
    ) -> Result<ChangesSnapshot, String> {
        if file.paths().any(|path| !is_worktree_path(path)) {
            return Err(tr!(STAGING_GIT_RETURNED_PATH_OUTSIDE_WORKTREE).into());
        }
        if matches!(
            file.kind,
            ChangeKind::Added | ChangeKind::Deleted | ChangeKind::Renamed | ChangeKind::Copied
        ) {
            // Filtering paths before rename detection can split or change a
            // pair. Its exact patch still uses both paths, but the status check
            // must consider the other tracked candidates. Untracked files
            // cannot take part until they have an index entry.
            self.read_changes(index, false, [])
        } else {
            self.read_changes(
                index,
                matches!(file.kind, ChangeKind::Untracked),
                file.paths(),
            )
        }
    }

    fn read_changes<'p>(
        &self,
        index: Index<'_>,
        untracked: bool,
        paths: impl IntoIterator<Item = &'p Path>,
    ) -> Result<ChangesSnapshot, String> {
        let data = checked(
            self.command(index)
                .args([
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--branch",
                    "--no-ahead-behind",
                    "--renames",
                    "--ignore-submodules=none",
                ])
                .arg(if untracked {
                    "--untracked-files=all"
                } else {
                    "--untracked-files=no"
                })
                .arg("--")
                .args(paths),
            tr!(STAGING_FAILED_READ_INDEX_WORKING_TREE_STATUS),
        )?;
        parse_status(self, &data, index.is_none())
    }

    fn diff_with_options(
        &self,
        index: Index<'_>,
        snapshot: &ChangesSnapshot,
        side: DiffSide,
        file: &FileChange,
        options: DiffQueryOptions,
    ) -> Result<ChangeDiff, String> {
        if !snapshot.files(side).contains(file) {
            return Err(STALE_DIFF.get().into());
        }
        let effective_ignore_ws =
            options.ignore_whitespace && !matches!(file.kind, ChangeKind::Untracked);
        let effective_opts = DiffQueryOptions {
            full_context: options.full_context,
            ignore_whitespace: effective_ignore_ws,
        };
        let both_modified = side == DiffSide::Unstaged
            && matches!(&file.kind, ChangeKind::Conflicted(code) if code == "UU");
        let conflict = if both_modified {
            crate::conflict_ops::preview_both_modified(self.worktree, &file.path)?
        } else {
            None
        };
        let mut command = self.command(index);
        patch::diff_args_with_options(&mut command, effective_opts);
        let limit = if effective_opts.full_context {
            patch::FULL_PREVIEW_LIMIT
        } else {
            512 * 1024
        };
        let patch = if matches!(file.kind, ChangeKind::Untracked)
            && file.path.as_os_str().as_encoded_bytes().ends_with(b"/")
        {
            // Porcelain puts a trailing slash on an embedded working tree.
            // Its index entry is a gitlink, not a directory of added files.
            let nested = self
                .worktree
                .root
                .join(&file.path)
                .canonicalize()
                .map_err(io_error)?;
            worktree_identity(&nested)?;
            let oid = git::commit_oid(&nested, OsStr::new("HEAD"))?;
            patch::plain(format!("Subproject commit {oid}\n"))?
        } else if matches!(file.kind, ChangeKind::Untracked) {
            command
                .args(["--no-index", "--", "/dev/null"])
                .arg(&file.path);
            patch::read_preview_with_limit(&mut command, true, limit)?
        } else {
            match side {
                DiffSide::Staged => {
                    command.arg("--cached");
                    if let Some(oid) = &snapshot.head.oid {
                        command.arg(oid);
                    }
                }
                DiffSide::Unstaged if matches!(file.kind, ChangeKind::Conflicted(_)) => {
                    // The split renderer expects an ordinary two-way patch, not combined hunks.
                    command.arg(if both_modified { "--ours" } else { "--cc" });
                }
                DiffSide::Unstaged => {}
            }
            command
                .arg("--ita-invisible-in-index")
                .arg(if file.previous_path.is_some() {
                    "--find-renames"
                } else {
                    "--no-renames"
                })
                .arg("--")
                .args(file.paths());
            patch::read_preview_with_limit(&mut command, false, limit)?
        };
        let (text, hunks) = patch.describe(
            matches!(file.kind, ChangeKind::Modified),
            patch.codec(&self.worktree.root),
        );
        Ok(ChangeDiff {
            conflict,
            worktree: self.worktree.clone(),
            head: snapshot.head.clone(),
            side,
            file: file.clone(),
            text,
            hunks,
            full_context: effective_opts.full_context,
            ignore_whitespace: effective_ignore_ws,
            identity: self.identity.clone(),
            patch,
        })
    }

    fn confirm_diff(
        &self,
        worktree: &WorktreeTarget,
        index: Index<'_>,
        snapshot: &ChangesSnapshot,
        shown: &ChangeDiff,
    ) -> Result<ChangeDiff, String> {
        if worktree != &shown.worktree {
            return Err(STALE_CHECKOUT.get().into());
        }
        self.verify_identity(&shown.identity)?;
        check_head(&shown.head, &snapshot.head)?;
        let current = self.diff_with_options(
            index,
            snapshot,
            shown.side,
            &shown.file,
            DiffQueryOptions {
                full_context: shown.full_context,
                ignore_whitespace: shown.ignore_whitespace,
            },
        )?;
        if current != *shown {
            return Err(STALE_DIFF.get().into());
        }
        Ok(current)
    }

    fn scratch(&self) -> Result<TempDir, String> {
        tempfile::Builder::new()
            .prefix("githalo-")
            .tempdir_in(&self.identity.git_dir)
            .map_err(|error| tr_format!(StagingFailedCreateTemporaryIndexDirectory, error))
    }

    fn copy_index(&self, dest: &Path) -> Result<(), String> {
        match fs::symlink_metadata(&self.index) {
            Ok(meta) if !meta.is_file() => Err(tr!(STAGING_GIT_INDEX_NOT_REGULAR_FILE).into()),
            Ok(_) => copy_index_file(&self.index, dest),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }

    fn lock_index(&self) -> Result<IndexLock<'_>, String> {
        let path = self.index.with_extension("lock");
        // Git's index is named `index`; its lock is exactly `index.lock`.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| tr_format!(StagingFailedLockIndex, path = path.display(), error))?;
        Ok(IndexLock {
            path: Some(path),
            file,
            index: &self.index,
        })
    }

    fn entries(&self, index: Index<'_>) -> Result<Entries, String> {
        let _read = Timer::start(Metric::IndexRead);
        let data = checked(
            self.command(index).args(["ls-files", "--stage", "-z"]),
            tr!(STAGING_FAILED_READ_INDEX_ENTRIES),
        )?;
        let mut entries = parse_entries(data, EntrySource::Index(&self.index_paths))?;
        // Intent-to-add entries carry the empty-blob ID in ls-files, even
        // when the file is nonempty or gone. Git omits them from the commit tree.
        // Compare the candidate index against Git's built-in empty tree only
        // when a zero-byte blob could be a placeholder.
        if let Some(empty_tree) = entries.files.values().flatten().find_map(Entry::empty_tree) {
            let mut command = self.command(index);
            command.env("GIT_NO_REPLACE_OBJECTS", "1");
            command.args([
                "diff",
                "--cached",
                "--ita-invisible-in-index",
                "--ignore-submodules=none",
                "--no-ext-diff",
                "--no-renames",
                "--name-only",
                "-z",
                empty_tree,
                "--",
            ]);
            // Bound argv even on Windows. The unrestricted fallback still checks every candidate.
            let candidates = entries.files.iter().filter_map(|(path, values)| {
                matches!(values.as_slice(), [entry] if entry.empty_tree().is_some()).then_some(path)
            });
            if candidates
                .clone()
                .map(|path| path.as_os_str().len() + 3)
                .sum::<usize>()
                < 8192
            {
                command.args(candidates);
            }
            let visible = checked(
                &mut command,
                tr!(STAGING_FAILED_READ_INTENT_ADD_FILES_INDEX),
            )?;
            let visible: HashSet<_> = nul_records(&visible)?.collect();
            for (path, entries) in &mut entries.files {
                if let [entry] = entries.as_mut_slice()
                    && entry.empty_tree().is_some()
                {
                    entry.intent_to_add = !visible.contains(path.as_os_str().as_encoded_bytes());
                }
            }
        }
        Ok(entries)
    }

    fn tree_entries(&self, tree: Option<&str>, paths: &BTreeSet<&Path>) -> Result<Entries, String> {
        let Some(tree) = tree else {
            return Ok(Entries::new());
        };
        // ls-tree cannot take NUL-separated paths on stdin. For a large
        // selection, scan HEAD once instead of exceeding the command line limit.
        let mut command = self.command(None);
        command.args(["ls-tree", "-r", "-z", tree, "--"]);
        let large = paths
            .iter()
            .map(|path| path.as_os_str().len() + 3)
            .sum::<usize>()
            >= 8192;
        if !large {
            command.args(paths);
        }
        let data = checked(&mut command, tr!(STAGING_FAILED_READ_FILES_COMMIT))?;
        parse_entries(data, EntrySource::Tree(large.then_some(&self.index_paths)))
    }

    fn set_paths_from(
        &self,
        index: &Path,
        source: &Entries,
        paths: &BTreeSet<&Path>,
        mut expected: Entries,
    ) -> Result<Entries, String> {
        let mut data = Vec::new();
        // Remove all old paths before adding replacements, including case-only renames.
        for path in paths {
            if let Some(entries) = expected.get(*path)
                && Some(entries) != source.get(*path)
            {
                let zero = "0".repeat(entries[0].oid.len());
                write_entry(&mut data, "0", &zero, 0, path);
                expected.files.remove(*path);
            }
        }
        for path in paths {
            if expected.get(*path) == source.get(*path) {
                continue;
            }
            if let Some(entries) = source.get(*path) {
                for entry in entries {
                    write_entry(&mut data, &entry.mode, &entry.oid, entry.stage, path);
                }
                expected.files.insert(path.to_path_buf(), entries.clone());
            }
        }
        if data.is_empty() {
            return Ok(expected);
        }
        checked_input(
            self.command(Some(index))
                .args(["update-index", "-z", "--index-info"]),
            &data,
            tr!(STAGING_FAILED_UPDATE_SELECTED_INDEX_ENTRIES),
        )?;
        if self.entries(Some(index))? != expected {
            return Err(tr!(STAGING_SELECTED_PATHS_CONFLICT_OTHER_INDEX_ENTRIES_SELECT).into());
        }
        Ok(expected)
    }

    // With no baseline supplied, index is a private copy of the locked real index.
    fn stage_files(
        &self,
        index: &Path,
        before: Option<Cow<'_, Entries>>,
        files: &[&FileChange],
    ) -> Result<Entries, String> {
        let mut deletions = BTreeSet::new();
        let mut additions = Vec::new();
        for file in files {
            match file.kind {
                ChangeKind::Conflicted(_) => {
                    return Err(tr!(COMMON_RESOLVE_FILE_CONFLICTS_FIRST).into());
                }
                ChangeKind::Deleted => deletions.extend(file.operation_paths()),
                _ => additions.extend(file.operation_paths()),
            }
        }
        // A deleted file may now be a directory. Never pass it to recursive git add.
        let before = if !deletions.is_empty() {
            let entries = match before {
                Some(entries) => entries.into_owned(),
                None => self.entries(Some(index))?,
            };
            Some(Cow::Owned(self.set_paths_from(
                index,
                &Entries::new(),
                &deletions,
                entries,
            )?))
        } else {
            before
        };
        let before = if let Some(entries) = before {
            if additions.is_empty() {
                return Ok(entries.into_owned());
            }
            Self::add_paths(self.command(Some(index)), &additions)?;
            entries
        } else {
            // Read the locked original while Git modifies only the scratch copy.
            Cow::Owned(std::thread::scope(|scope| {
                let original = scope.spawn(|| self.entries(Some(&self.index)));
                Self::add_paths(self.command(Some(index)), &additions)?;
                original.join().expect("Git index reader")
            })?)
        };
        let after = self.entries(Some(index))?;
        check_changed_paths(&before, &after, additions)?;
        Ok(after)
    }

    fn add_paths(mut command: Command, paths: &[&Path]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        command.args(["add", "-A"]);
        let task = tr!(STAGING_FAILED_STAGE_SELECTED_FILES);
        if let [path] = paths {
            checked(command.arg("--").arg(path), task)?;
        } else {
            let mut data = Vec::new();
            for path in paths {
                write_relative_path(&mut data, path);
            }
            checked_input(
                command.args(["--pathspec-from-file=-", "--pathspec-file-nul"]),
                &data,
                task,
            )?;
        }
        Ok(())
    }

    fn apply_hunks(
        &self,
        index: &Path,
        source: &Entries,
        diff: &ChangeDiff,
        ids: &[usize],
        reverse: bool,
        blobs: &mut blobs::Blobs,
    ) -> Result<Entries, String> {
        let entry = single_entry(source, &diff.file.path)
            .ok_or(tr!(STAGING_INDEX_FILE_SELECTED_HUNK_MISSING))?;
        let (patch, expected) = blobs.read(
            &entry.oid,
            tr!(STAGING_FAILED_READ_BASE_FILE_HUNK),
            |contents| diff.patch.select(&diff.hunks, ids, contents, reverse),
        )?;
        let mut command = self.command(Some(index));
        command.args([
            "-c",
            "apply.ignoreWhitespace=no",
            "apply",
            "--cached",
            "--whitespace=nowarn",
        ]);
        if reverse {
            command.arg("--reverse");
        }
        checked_input(
            command.arg("--"),
            &patch,
            tr!(STAGING_FAILED_APPLY_SELECTED_HUNKS),
        )?;
        let result = self.entries(Some(index))?;
        let result_entry = single_entry(&result, &diff.file.path)
            .ok_or(tr!(STAGING_MISSING_INDEX_FILE_AFTER_APPLYING_HUNK))?;
        blobs.read(
            &result_entry.oid,
            tr!(STAGING_FAILED_READ_FILE_AFTER_APPLYING_HUNK),
            |actual| {
                let mismatch = tr!(STAGING_CANNOT_SAFELY_APPLY_HUNK_ORIGINAL_PREVIEW_LOCATION);
                if result_entry.mode != entry.mode || actual.limit() != expected.len() as u64 {
                    return Err(mismatch.into());
                }
                let mut buffer = [0u8; 16384];
                for chunk in expected.chunks(buffer.len()) {
                    let block = &mut buffer[..chunk.len()];
                    actual.read_exact(block).map_err(io_error)?;
                    if block != chunk {
                        return Err(mismatch.into());
                    }
                }
                Ok(())
            },
        )?;
        check_changed_paths(source, &result, [&*diff.file.path])?;
        Ok(result)
    }
}

fn check_head(expected: &ChangesHead, actual: &ChangesHead) -> Result<(), String> {
    if expected != actual {
        return Err(STALE_CHECKOUT.get().into());
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StagedRecord {
    file: FileChange,
    /// Staged mode and object ID, or all stages in an unresolved entry.
    state: Vec<u8>,
}

fn parse_status(repo: &Repo<'_>, data: &[u8], live_index: bool) -> Result<ChangesSnapshot, String> {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut staged_records = Vec::new();
    let mut non_file_paths = BTreeSet::new();
    let mut untracked_directories = BTreeSet::new();
    let mut branch = None;
    let mut oid = None;
    let mut records = nul_records(data)?.peekable();
    while let Some(record) = records.next() {
        if let Some(value) = record.strip_prefix(b"# branch.oid ") {
            oid = Some(match value {
                b"(initial)" => None,
                bytes => Some(object_id(bytes)?),
            });
        } else if let Some(value) = record.strip_prefix(b"# branch.head ") {
            branch = Some(value);
        } else if record.starts_with(b"# ") {
            continue;
        } else if let Some(path) = record.strip_prefix(b"? ") {
            let relative = path_bytes(path)?;
            // Even with --untracked-files=all Git reports nested repositories as "dir/".
            if path.ends_with(b"/") {
                untracked_directories.insert(relative.clone());
            }
            unstaged.push(FileChange {
                path: relative,
                previous_path: None,
                kind: ChangeKind::Untracked,
            });
        } else if record.starts_with(b"u ") {
            let parts: Vec<_> = record.splitn(11, |&byte| byte == b' ').collect();
            let [_, code, _, _, _, _, work_mode, _, _, _, path] = parts.as_slice() else {
                return Err(tr!(STAGING_GIT_RETURNED_INCOMPLETE_CONFLICT_STATUS).into());
            };
            let file = FileChange {
                path: path_bytes(path)?,
                previous_path: None,
                kind: ChangeKind::Conflicted(String::from_utf8_lossy(code).into_owned()),
            };
            if !matches!(*work_mode, b"100644" | b"100755" | b"120000") {
                non_file_paths.insert(file.path.clone());
            }
            staged_records.push(StagedRecord {
                file: file.clone(),
                state: record.to_vec(),
            });
            unstaged.push(file);
        } else if matches!(record.first(), Some(b'1' | b'2')) {
            let rename = record[0] == b'2';
            let parts: Vec<_> = record
                .splitn(if rename { 10 } else { 9 }, |&byte| byte == b' ')
                .collect();
            let [_, codes, _, _, mode, work_mode, _, blob, tail @ ..] = parts.as_slice() else {
                return Err(tr!(STAGING_GIT_RETURNED_INCOMPLETE_FILE_STATUS).into());
            };
            let [x, y] = *codes else {
                return Err(tr!(STAGING_GIT_RETURNED_INVALID_FILE_STATUS).into());
            };
            let file_path = path_bytes(
                tail.last()
                    .ok_or(tr!(STAGING_MISSING_FILE_PATH_GIT_OUTPUT))?,
            )?;
            if !matches!(*work_mode, b"100644" | b"100755" | b"120000") {
                non_file_paths.insert(file_path.clone());
            }
            let previous = if rename {
                Some(path_bytes(records.next().ok_or(tr!(
                    STAGING_MISSING_RENAME_SOURCE_PATH_GIT_OUTPUT
                ))?)?)
            } else {
                None
            };
            let file_for = |code| -> Result<Option<FileChange>, String> {
                let kind = match code {
                    b'.' => return Ok(None),
                    b'A' => ChangeKind::Added,
                    b'M' => ChangeKind::Modified,
                    b'D' => ChangeKind::Deleted,
                    b'R' => ChangeKind::Renamed,
                    b'C' => ChangeKind::Copied,
                    b'T' => ChangeKind::TypeChanged,
                    _ => {
                        return Err(tr!(STAGING_GIT_RETURNED_UNKNOWN_FILE_STATUS).into());
                    }
                };
                let previous_path = if matches!(kind, ChangeKind::Renamed | ChangeKind::Copied) {
                    Some(
                        previous
                            .clone()
                            .ok_or(tr!(STAGING_MISSING_RENAME_SOURCE_PATH_GIT_OUTPUT))?,
                    )
                } else {
                    None
                };
                // For an unstaged rename, the staged version is still at the source path.
                let path = if matches!(y, b'R' | b'C') && code == *x && x != y {
                    previous.clone().unwrap_or_else(|| file_path.clone())
                } else {
                    file_path.clone()
                };
                Ok(Some(FileChange {
                    path,
                    previous_path,
                    kind,
                }))
            };
            if let Some(file) = file_for(*x)? {
                staged_records.push(StagedRecord {
                    file: file.clone(),
                    state: [*mode, b" ", *blob].concat(),
                });
                staged.push(file);
            }
            if let Some(file) = file_for(*y)? {
                unstaged.push(file);
            }
        } else {
            return Err(tr!(STAGING_GIT_RETURNED_UNKNOWN_STATUS_RECORD).into());
        }
    }
    let branch = branch.ok_or(tr!(STAGING_MISSING_CURRENT_BRANCH_GIT_STATUS))?;
    let oid = oid.ok_or(tr!(STAGING_MISSING_CURRENT_COMMIT_GIT_STATUS))?;
    // Reuse a verified loose tip on refresh. Candidate indexes always query Git.
    let branch_ref = if live_index
        && let Some((reference, tip)) =
            git::preview_tip(&repo.worktree.root, &repo.identity.git_dir)
        && oid.as_ref() == Some(&tip)
    {
        reference
    } else {
        repo.symbolic_head()?
    };
    let short_ref = branch_ref
        .as_ref()
        .and_then(|name| name.as_encoded_bytes().strip_prefix(b"refs/heads/"));
    if short_ref.unwrap_or(b"(detached)") != branch {
        return Err(STALE_CHECKOUT.get().into());
    }
    Ok(ChangesSnapshot {
        worktree: repo.worktree.clone(),
        head: ChangesHead { branch_ref, oid },
        staged,
        unstaged,
        identity: repo.identity.clone(),
        staged_records,
        non_file_paths,
        untracked_directories,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    mode: String,
    oid: String,
    stage: u8,
    intent_to_add: bool,
}

impl Entry {
    fn empty_tree(&self) -> Option<&'static str> {
        if self.stage != 0 {
            return None;
        }
        Self::empty_blob_tree(self.oid.as_bytes())
    }

    fn empty_blob_tree(oid: &[u8]) -> Option<&'static str> {
        // Empty blob and empty tree object IDs for Git's two storage formats.
        match oid {
            b"e69de29bb2d1d6434b8b29ae775ad8c2e48c5391" => {
                Some("4b825dc642cb6eb9a060e54bf8d69288fbee4904")
            }
            b"473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813" => {
                Some("6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321")
            }
            _ => None,
        }
    }
}

// Keep unselected records verbatim in Git order. A clone shares those bytes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Entries {
    files: BTreeMap<PathBuf, Vec<Entry>>,
    other: Arc<Vec<u8>>,
}

impl Entries {
    fn new() -> Self {
        Self::default()
    }

    fn get(&self, path: &Path) -> Option<&Vec<Entry>> {
        self.files.get(path)
    }
}

fn single_entry<'a>(entries: &'a Entries, path: &Path) -> Option<&'a Entry> {
    match entries.get(path)?.as_slice() {
        [entry] if entry.stage == 0 => Some(entry),
        _ => None,
    }
}

enum EntrySource<'a> {
    Index(&'a HashSet<Vec<u8>>),
    Tree(Option<&'a HashSet<Vec<u8>>>),
}

fn parse_entries(mut bytes: Vec<u8>, source: EntrySource<'_>) -> Result<Entries, String> {
    let _timer = Timer::start(Metric::IndexParse);
    let mut files = BTreeMap::<PathBuf, Vec<Entry>>::new();
    let mut cursor = 0;
    let mut retained = 0;
    while cursor < bytes.len() {
        let length = bytes[cursor..]
            .iter()
            .position(|&b| b == 0)
            .ok_or(tr!(STAGING_GIT_RETURNED_INCOMPLETE_STATUS_RECORD))?;
        let start = cursor;
        cursor += length + 1;
        let record = &bytes[start..cursor - 1];
        let (info, path) =
            split_byte(record, b'\t').ok_or(tr!(STAGING_MISSING_PATH_GIT_INDEX_ENTRY))?;
        let mut fields = info.split(|&byte| byte == b' ');
        let (Some(mode), Some(second), Some(third), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(tr!(STAGING_INVALID_GIT_INDEX_ENTRY).into());
        };
        let (oid, stage) = if let EntrySource::Index(paths) = source {
            let stage = match third {
                [value @ b'0'..=b'3'] => value - b'0',
                _ => return Err(tr!(STAGING_INVALID_GIT_INDEX_STAGE).into()),
            };
            // Keep every stage of a conflict and all potential intent-to-add entries.
            if stage == 0 && Entry::empty_blob_tree(second).is_none() && !paths.contains(path) {
                if !git::is_oid(second) {
                    return Err(tr!(STAGING_INVALID_GIT_INDEX_ENTRY).into());
                }
                validate_index_path(path)?;
                if start != retained {
                    bytes.copy_within(start..cursor, retained);
                }
                retained += length + 1;
                continue;
            }
            (second, stage)
        } else {
            if let EntrySource::Tree(Some(paths)) = source
                && !paths.contains(path)
            {
                continue;
            }
            (third, 0)
        };
        files.entry(path_bytes(path)?).or_default().push(Entry {
            mode: String::from_utf8_lossy(mode).into_owned(),
            oid: object_id(oid)?,
            stage,
            intent_to_add: false,
        });
    }
    bytes.truncate(retained);
    if retained == 0 {
        bytes = Vec::new();
    }
    Ok(Entries {
        files,
        other: Arc::new(bytes),
    })
}

fn validate_index_path(bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(OsStr::from_bytes(bytes))
    };
    #[cfg(not(unix))]
    let path = Path::new(
        std::str::from_utf8(bytes)
            .map_err(|_| tr!(GIT_OUTPUT_CONTAINS_UNREADABLE_PATH_OR_REFERENCE_NAME))?,
    );
    if !is_worktree_path(path) {
        return Err(tr!(STAGING_GIT_RETURNED_PATH_OUTSIDE_WORKTREE).into());
    }
    Ok(())
}

fn write_entry(bytes: &mut Vec<u8>, mode: &str, oid: &str, stage: u8, path: &Path) {
    bytes.extend_from_slice(format!("{mode} {oid} {stage}\t").as_bytes());
    write_relative_path(bytes, path);
}

fn write_relative_path(bytes: &mut Vec<u8>, path: &Path) {
    let raw = path.as_os_str().as_encoded_bytes();
    if cfg!(windows) && raw.contains(&b'\\') {
        bytes.extend_from_slice(crate::platform::git_path(path).as_encoded_bytes());
    } else {
        bytes.extend_from_slice(raw);
    }
    bytes.push(0);
}

fn check_changed_paths<'a>(
    before: &Entries,
    after: &Entries,
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<(), String> {
    if before.other != after.other {
        // Recover the first differing path only on error. Git sorts index paths by byte.
        let mut old = nul_records(&before.other)?;
        let mut new = nul_records(&after.other)?;
        loop {
            let pair = [old.next(), new.next()];
            if pair[0].is_some() && pair[0] == pair[1] {
                continue;
            }
            let path = pair
                .into_iter()
                .flatten()
                .filter_map(|record| split_byte(record, b'\t').map(|(_, path)| path))
                .min()
                .ok_or(tr!(STAGING_MISSING_PATH_GIT_INDEX_ENTRY))?;
            return Err(tr_format!(
                StagingOperationWouldAlsoModifyUnselectedPathAdjustSelection,
                path = path_bytes(path)?.display()
            ));
        }
    }
    let paths: BTreeSet<_> = paths.into_iter().collect();
    // Both maps are ordered. Walk unselected entries once, without per-file tree lookups.
    let mut left = before
        .files
        .iter()
        .filter(|(path, _)| !paths.contains(path.as_path()));
    let mut right = after
        .files
        .iter()
        .filter(|(path, _)| !paths.contains(path.as_path()));
    loop {
        let path = match (left.next(), right.next()) {
            (None, None) => return Ok(()),
            (Some(a), Some(b)) if a == b => continue,
            (Some((a, _)), Some((b, _))) => a.min(b),
            (Some((path, _)), None) | (None, Some((path, _))) => path,
        };
        return Err(tr_format!(
            StagingOperationWouldAlsoModifyUnselectedPathAdjustSelection,
            path = path.display()
        ));
    }
}

fn copy_index_file(source: &Path, destination: &Path) -> Result<(), String> {
    let mut output = File::create(destination).map_err(io_error)?;
    write_index_copy(source, &mut output).map_err(io_error)
}

fn write_index_copy(path: &Path, output: &mut File) -> io::Result<()> {
    let mut source = File::open(path)?;
    let metadata = source.metadata()?;
    io::copy(&mut source, output)?;
    // Git rechecks same-size files whose timestamp is at least the index mtime.
    // Advancing that mtime on a byte-for-byte copy can hide a working tree edit.
    output.set_modified(metadata.modified()?)?;
    output.set_permissions(metadata.permissions())
}

struct IndexLock<'a> {
    path: Option<PathBuf>,
    file: File,
    index: &'a Path,
}

impl IndexLock<'_> {
    fn prepare(&mut self, source: &Path) -> Result<(), String> {
        self.file.rewind().map_err(io_error)?;
        self.file.set_len(0).map_err(io_error)?;
        write_index_copy(source, &mut self.file).map_err(io_error)?;
        self.file.sync_all().map_err(io_error)
    }

    // Git and post-commit hooks can update the candidate after it was prepared.
    fn refresh(&mut self, source: &Path) -> Result<(), String> {
        self.file.rewind().map_err(io_error)?;
        let mut before = BufReader::new(&mut self.file);
        let mut after = BufReader::new(File::open(source).map_err(io_error)?);
        loop {
            let old = before.fill_buf().map_err(io_error)?;
            let new = after.fill_buf().map_err(io_error)?;
            let common = old.len().min(new.len());
            if old[..common] != new[..common] || (common == 0 && old.len() != new.len()) {
                break;
            }
            if common == 0 {
                return Ok(());
            }
            before.consume(common);
            after.consume(common);
        }
        self.prepare(source)
    }

    fn publish(mut self) -> Result<(), String> {
        let path = self.path.as_ref().expect("held lock");
        if !self.owns(path) {
            return Err(tr!(STAGING_GIT_INDEX_LOCK_CHANGED).into());
        }
        fs::rename(path, self.index).map_err(io_error)?;
        self.path = None;
        Ok(())
    }

    fn owns(&self, path: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(opened), Ok(current)) = (self.file.metadata(), fs::symlink_metadata(path)) {
                return opened.dev() == current.dev() && opened.ino() == current.ino();
            }
            false
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            };
            let current = File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .and_then(|file| crate::platform::file_id(&file));
            matches!((crate::platform::file_id(&self.file), current), (Ok(a), Ok(b)) if a == b)
        }
        #[cfg(not(any(unix, windows)))]
        {
            path.is_file()
        }
    }

    fn install(mut self, source: &Path) -> Result<(), String> {
        self.prepare(source)?;
        self.publish()
    }
}

impl Drop for IndexLock<'_> {
    fn drop(&mut self) {
        if let Some(path) = &self.path
            && self.owns(path)
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn nul_records(bytes: &[u8]) -> Result<impl Iterator<Item = &[u8]>, String> {
    let body = if bytes.is_empty() {
        bytes
    } else {
        bytes
            .strip_suffix(b"\0")
            .ok_or(tr!(STAGING_GIT_RETURNED_INCOMPLETE_STATUS_RECORD))?
    };
    Ok(body
        .split(|&byte| byte == 0)
        .filter(|record| !record.is_empty()))
}

fn path_bytes(bytes: &[u8]) -> Result<PathBuf, String> {
    let path = PathBuf::from(os_bytes(bytes)?);
    if !is_worktree_path(&path) {
        return Err(tr!(STAGING_GIT_RETURNED_PATH_OUTSIDE_WORKTREE).into());
    }
    Ok(path)
}

fn is_worktree_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn checked_input(command: &mut Command, input: &[u8], task: &str) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .map_err(|error| tr_format!(StagingFailedRunGit, error))?;
    let mut stdin = child.stdin.take().expect("piped Git stdin");
    let (write, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output();
        (writer.join().expect("Git stdin writer"), output)
    });
    let output = output.map_err(io_error)?;
    if !output.status.success() {
        return Err(command_error(task, &output));
    }
    crate::git::diagnostics::report(command, &output.stderr);
    write.map_err(io_error)?;
    Ok(output.stdout)
}

fn command_error(task: &str, output: &Output) -> String {
    let error = failure(task, output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        error
    } else {
        format!(
            "{error}\n{}",
            crate::git::redact_urls_in_text(stdout.trim())
        )
    }
}

fn io_error(error: io::Error) -> String {
    tr_format!(StagingCannotAccessGitIndex, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::WorktreeId;

    fn run_git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .git_output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn command_repo() -> (TempDir, WorktreeTarget) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        run_git(&root, &["init", "-b", "main"]);
        run_git(&root, &["config", "user.name", "GitHalo Tester"]);
        run_git(&root, &["config", "user.email", "tester@example.invalid"]);
        run_git(&root, &["config", "core.autocrlf", "false"]);
        run_git(&root, &["config", "commit.gpgsign", "false"]);
        for name in ["file [1]", "file 1"] {
            fs::write(root.join(name), "original\n").unwrap();
        }
        run_git(&root, &["add", "."]);
        run_git(&root, &["commit", "-m", "initial"]);
        (
            dir,
            WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root,
                path_revision: 1,
            },
        )
    }

    fn git_text(target: &WorktreeTarget, args: &[&str]) -> String {
        let bytes = checked(git::read_command(&target.root).args(args), "read test data").unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn line_stats_separate_index_worktree_renames_and_untracked_text() {
        let (_dir, target) = command_repo();
        let root = &target.root;
        let path = Path::new("file [1]");
        fs::write(root.join(path), "original\nsecond\nthird\n").unwrap();
        run_git(root, &["add", "-u"]);
        run_git(root, &["mv", "file 1", "renamed"]);
        fs::write(root.join(path), "original\nsecond\n").unwrap();
        fs::write(root.join("new"), "a\r\nb").unwrap();
        fs::write(root.join("binary"), b"a\0b").unwrap();
        let snapshot = changes(&target).unwrap();
        let stats = LineStats::read(&snapshot, || true);
        let counts = |added, deleted| Some(LineCounts { added, deleted });
        assert_eq!(stats.get(DiffSide::Staged, path), counts(2, 0));
        assert_eq!(stats.get(DiffSide::Unstaged, path), counts(0, 1));
        assert_eq!(
            stats.get(DiffSide::Staged, Path::new("renamed")),
            counts(0, 0)
        );
        assert_eq!(
            stats.get(DiffSide::Unstaged, Path::new("new")),
            counts(2, 0)
        );
        assert_eq!(stats.get(DiffSide::Unstaged, Path::new("binary")), None);
        let cancelled = LineStats::read(&snapshot, || false);
        assert!(cancelled.get(DiffSide::Staged, path).is_none());
        assert!(
            cancelled
                .get(DiffSide::Unstaged, Path::new("new"))
                .is_none()
        );
    }

    #[test]
    fn delete_working_files_keeps_conflict_stages_and_only_removes_selected_paths() {
        let (_dir, target) = command_repo();
        let root = &target.root;
        let selected = [PathBuf::from("file [1]"), PathBuf::from("file 1")];
        run_git(root, &["switch", "-c", "incoming"]);
        for path in &selected {
            fs::write(root.join(path), "incoming\n").unwrap();
        }
        run_git(root, &["commit", "-am", "incoming"]);
        run_git(root, &["switch", "main"]);
        for path in &selected {
            fs::write(root.join(path), "local\n").unwrap();
        }
        run_git(root, &["commit", "-am", "local"]);
        let merge = Command::new("git")
            .current_dir(root)
            .args(["merge", "incoming"])
            .git_output()
            .unwrap();
        assert_eq!(merge.status.code(), Some(1));
        fs::write(root.join("keep.txt"), "keep").unwrap();
        let before = git_text(&target, &["ls-files", "-u"]);
        assert_eq!(before.lines().count(), 6);
        let snap = changes(&target).unwrap();
        assert!(
            snap.unstaged
                .iter()
                .all(|f| snap.can_delete_entry(&f.path, &f.kind))
        );
        apply_files(&snap, &selected, FileOperation::Delete, "").unwrap();
        assert!(selected.iter().all(|path| !root.join(path).exists()));
        assert!(root.join("keep.txt").is_file());
        assert_eq!(git_text(&target, &["ls-files", "-u"]), before);
        assert!(apply_files(&snap, &selected, FileOperation::Delete, "").is_err());
    }

    #[test]
    fn delete_working_files_requires_explicit_folder_confirmation_and_fresh_selection() {
        let (_dir, target) = command_repo();
        let root = &target.root;
        let pair = [PathBuf::from("a new"), PathBuf::from("z new")];
        for path in &pair {
            fs::write(root.join(path), "untracked").unwrap();
        }
        let snap = changes(&target).unwrap();
        fs::remove_file(root.join("z new")).unwrap();
        run_git(root, &["init", "z new"]);
        fs::write(root.join("z new/keep"), "nested").unwrap();
        let nested = changes(&target).unwrap();
        let dir = nested.unstaged.iter().find(|f| f.path == pair[1]).unwrap();
        assert!(nested.can_delete_entry(&dir.path, &dir.kind));
        assert!(nested.is_untracked_directory(&dir.path));
        for preview in [&snap, &nested] {
            assert!(apply_files(preview, &pair, FileOperation::Delete, "").is_err());
            assert!(root.join("a new").is_file());
            assert!(root.join("z new/keep").is_file());
        }
        assert!(apply_files(&snap, &pair, FileOperation::DeleteIncludingFolders, "").is_err());
        assert!(root.join("a new").is_file());
        let paths = nested
            .unstaged
            .iter()
            .map(|f| f.path.clone())
            .collect::<Vec<_>>();
        apply_files(&nested, &paths, FileOperation::DeleteIncludingFolders, "").unwrap();
        assert!(!root.join("a new").exists());
        assert!(!root.join("z new").exists());
        assert!(root.join(".git").is_dir());
    }

    #[test]
    fn file_flags_keep_the_staged_blob_and_remove_keeps_the_file() {
        let (_dir, target) = command_repo();
        let path = target.root.join("file [1]");
        let apply = |op| apply_files(&changes(&target).unwrap(), &["file [1]".into()], op, "");
        fs::write(&path, "indexed\n").unwrap();
        run_git(&target.root, &["add", "."]);
        fs::write(&path, "edited\n").unwrap();
        for (op, tag) in [
            (FileOperation::Assume, 'h'),
            (FileOperation::Skip, 's'),
            (FileOperation::Executable(true), 's'),
            (FileOperation::Assume, 'S'),
            (FileOperation::Skip, 'H'),
            (FileOperation::Executable(false), 'H'),
        ] {
            apply(op).unwrap();
            assert!(git_text(&target, &["ls-files", "-v", "--", "file [1]"]).starts_with(tag));
            assert_eq!(git_text(&target, &["show", ":file [1]"]), "indexed\n");
            if let FileOperation::Executable(on) = op {
                assert!(
                    git_text(&target, &["ls-files", "-s", "--", "file [1]"]).starts_with(if on {
                        "100755"
                    } else {
                        "100644"
                    })
                );
            }
        }
        assert!(apply(FileOperation::Remove).is_err());
        run_git(&target.root, &["add", "."]);
        apply(FileOperation::Remove).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "edited\n");
        assert_eq!(git_text(&target, &["ls-files"]), "file 1\n");
    }

    #[test]
    fn stash_selection_controls_other_staged_entries_and_preserves_unselected_edits() {
        for include_staged in [false, true] {
            let (_dir, target) = command_repo();
            for name in ["file [1]", "file 1"] {
                fs::write(target.root.join(name), "staged\n").unwrap();
            }
            run_git(&target.root, &["add", "."]);
            for name in ["file [1]", "file 1", "new", "other"] {
                fs::write(target.root.join(name), "edited\n").unwrap();
            }
            apply_files(
                &changes(&target).unwrap(),
                &["file [1]".into(), "new".into()],
                FileOperation::Stash { include_staged },
                "selected",
            )
            .unwrap();
            assert_eq!(
                git_text(&target, &["show", "stash^2:file 1"]),
                if include_staged {
                    "staged\n"
                } else {
                    "original\n"
                }
            );
            assert_eq!(git_text(&target, &["show", "stash:file [1]"]), "edited\n");
            assert_eq!(git_text(&target, &["show", "stash^3:new"]), "edited\n");
            assert_eq!(git_text(&target, &["show", ":file 1"]), "staged\n");
            assert_eq!(git_text(&target, &["show", ":file [1]"]), "original\n");
            assert_eq!(
                fs::read_to_string(target.root.join("file 1")).unwrap(),
                "edited\n"
            );
            assert!(target.root.join("other").exists() && !target.root.join("new").exists());
        }
    }

    #[test]
    fn compact_index_keeps_unselected_records_and_detects_external_edits() {
        let selected = HashSet::from([b"chosen".to_vec()]);
        let index = |first: &str, second: &str| {
            let raw = format!("100644 {first} 0\tchosen\x00100644 {second} 0\tother\0");
            parse_entries(raw.into_bytes(), EntrySource::Index(&selected)).unwrap()
        };
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let before = index(&a, &a);
        assert_eq!(before.files.len(), 1);
        assert!(Arc::ptr_eq(&before.other, &before.clone().other));
        assert!(check_changed_paths(&before, &index(&b, &a), [Path::new("chosen")]).is_ok());
        assert!(check_changed_paths(&before, &index(&a, &b), [Path::new("chosen")]).is_err());
    }

    #[test]
    fn published_index_keeps_the_candidate_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = dir.path().join("candidate");
        fs::write(&candidate, b"index contents").unwrap();
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        OpenOptions::new()
            .write(true)
            .open(&candidate)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let index = dir.path().join("index");
        let path = dir.path().join("index.lock");
        let mut lock = IndexLock {
            file: File::create_new(&path).unwrap(),
            path: Some(path),
            index: &index,
        };
        lock.prepare(&candidate).unwrap();
        lock.publish().unwrap();
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), stamp);
    }

    #[test]
    fn batch_stage_unstage_gitignore_and_quick_commit_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        run_git(&root, &["init", "-b", "main"]);
        run_git(&root, &["config", "user.name", "GitHalo Tester"]);
        run_git(&root, &["config", "user.email", "tester@githalo.dev"]);
        fs::write(root.join("a.txt"), "hello\n").unwrap();
        run_git(&root, &["add", "a.txt"]);
        run_git(&root, &["commit", "-m", "initial"]);

        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.clone(),
            path_revision: 1,
        };

        // Modify a.txt + add two untracked files (one to commit, one to ignore)
        fs::write(root.join("a.txt"), "hello world\n").unwrap();
        fs::create_dir_all(root.join("docs/sub")).unwrap();
        fs::write(root.join("docs/sub/note.md"), "# Note\n").unwrap();
        fs::write(root.join("scratch.log"), "temp\n").unwrap();

        let snap = changes(&target).unwrap();
        assert!(snap.staged.is_empty());
        assert_eq!(snap.unstaged.len(), 3);

        // Batch stage two files
        let staged_count = batch_stage_paths(
            &target,
            &snap,
            &[PathBuf::from("a.txt"), PathBuf::from("docs/sub/note.md")],
        )
        .unwrap();
        assert_eq!(staged_count, 2);

        let snap2 = changes(&target).unwrap();
        assert_eq!(snap2.staged.len(), 2);

        // Batch unstage one file
        let unstaged_count =
            batch_unstage_paths(&target, &snap2, &[PathBuf::from("docs/sub/note.md")]).unwrap();
        assert_eq!(unstaged_count, 1);

        let snap3 = changes(&target).unwrap();
        assert_eq!(snap3.staged.len(), 1);
        assert_eq!(snap3.staged[0].path, PathBuf::from("a.txt"));

        // Add scratch.log to .gitignore (idempotent deduplication)
        assert_eq!(
            add_to_gitignore(&target, &[PathBuf::from("scratch.log")]).unwrap(),
            1
        );
        assert_eq!(
            add_to_gitignore(&target, &[PathBuf::from("scratch.log")]).unwrap(),
            0
        );
        assert!(
            fs::read_to_string(root.join(".gitignore"))
                .unwrap()
                .contains("scratch.log")
        );

        // Quick commit staged changes with sign-off
        let snap4 = changes(&target).unwrap();
        let oid = quick_commit_staged(
            &target,
            &snap4,
            "feat: update greeting",
            CommitOptions {
                sign_off: true,
                no_verify: true,
            },
        )
        .unwrap();
        assert!(oid.len() >= 40);
        let msg = String::from_utf8_lossy(
            &Command::new("git")
                .current_dir(&root)
                .args(["log", "-1", "--pretty=%B"])
                .git_output()
                .unwrap()
                .stdout,
        )
        .into_owned();
        assert!(msg.contains("feat: update greeting"));
        assert!(msg.contains("Signed-off-by: GitHalo Tester <tester@githalo.dev>"));
    }

    #[test]
    fn ignore_whitespace_hides_space_only_working_diff_and_guards_hunk_ops() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        run_git(&root, &["init", "-b", "main"]);
        run_git(&root, &["config", "user.name", "GitHalo Tester"]);
        run_git(&root, &["config", "user.email", "tester@githalo.dev"]);
        fs::write(root.join("a.txt"), "hello world\n").unwrap();
        run_git(&root, &["add", "a.txt"]);
        run_git(&root, &["commit", "-m", "initial"]);

        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.clone(),
            path_revision: 1,
        };

        // 仅添加缩进与行尾空格
        fs::write(root.join("a.txt"), "   hello   world  \n").unwrap();
        let snap = changes(&target).unwrap();
        let file = &snap.unstaged[0];

        let normal =
            diff_with_options(&snap, DiffSide::Unstaged, file, DiffQueryOptions::default())
                .unwrap();
        assert!(!normal.ignore_whitespace);
        assert!(!normal.text.trim().is_empty());

        let ignored = diff_with_options(
            &snap,
            DiffSide::Unstaged,
            file,
            DiffQueryOptions {
                full_context: false,
                ignore_whitespace: true,
            },
        )
        .unwrap();
        assert!(ignored.ignore_whitespace);
        assert!(ignored.text.trim().is_empty());

        // 开启忽略空白时拒绝块级局部暂存，但整文件暂存仍可正常工作。
        let block_err = apply_diff_block_to_index(&target, &ignored, 0, false).unwrap_err();
        assert!(block_err.contains("Ignore Whitespace"));
        update_index(&target, &ignored, &[]).unwrap();
        let after = changes(&target).unwrap();
        assert_eq!(after.staged.len(), 1);
    }
}
