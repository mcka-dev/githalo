use super::*;
use crate::project_files::{MAX_PREVIEW_BYTES, resolve_existing};
use sha2::{Digest, Sha256};
use std::{io::Read, ops::Range};

pub struct IndexDocument {
    pub revision: IndexRevision,
    pub head: String,
    pub staged: String,
    pub working: String,
}

pub struct CompareDocument {
    pub revision: IndexRevision,
    pub index: String,
    pub working: String,
}

#[derive(Debug, Eq, PartialEq)]
pub struct DraftBlock {
    pub bytes: [Range<usize>; 2],
    pub lines: [usize; 2],
    pub counts: [usize; 2],
}

#[derive(Clone)]
pub struct IndexRevision {
    target: WorktreeTarget,
    path: PathBuf,
    identity: RepoIdentity,
    head: ChangesHead,
    entry: Entry,
    working_digest: [u8; 32],
}

fn unsupported() -> String {
    tr!(WORKFLOW_UNSUPPORTED).to_owned()
}

fn text(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_PREVIEW_BYTES || bytes.contains(&0) {
        return Err(unsupported());
    }
    let value = String::from_utf8(bytes).map_err(|_| unsupported())?;
    if value.contains('\r') && value.lines().any(|line| line.contains('\r')) {
        return Err(unsupported());
    }
    if value.contains("\r\n") && value.matches('\n').count() != value.matches("\r\n").count() {
        return Err(unsupported());
    }
    Ok(value)
}

fn working_text(root: &Path, path: &Path) -> Result<String, String> {
    let full = resolve_existing(root, path)?;
    if !fs::symlink_metadata(root.join(path))
        .map_err(io_error)?
        .is_file()
    {
        return Err(unsupported());
    }
    let mut bytes = Vec::new();
    File::open(full)
        .map_err(io_error)?
        .take(MAX_PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    text(bytes)
}

fn blob(root: &Path, entry: &Entry) -> Result<String, String> {
    if entry.intent_to_add || !matches!(entry.mode.as_str(), "100644" | "100755") {
        return Err(unsupported());
    }
    text(crate::history::read_blob_bounded(
        root,
        &OsString::from(&entry.oid),
        MAX_PREVIEW_BYTES + 1,
    )?)
}

fn check_flags(repo: &Repo<'_>, path: &Path) -> Result<(), String> {
    let flags = checked(
        repo.command(None)
            .args(["ls-files", "-v", "-z", "--"])
            .arg(path),
        tr!(STAGING_FAILED_READ_INDEX_ENTRIES),
    )?;
    if !flags.starts_with(b"H ") {
        return Err(unsupported());
    }
    Ok(())
}

impl ChangeDiff {
    pub fn editable_compare(&self) -> Result<CompareDocument, String> {
        if self.side != DiffSide::Unstaged
            || self.file.kind != ChangeKind::Modified
            || !is_worktree_path(&self.file.path)
        {
            return Err(unsupported());
        }
        let mut repo = Repo::open(&self.worktree)?;
        repo.track_paths(self.file.operation_paths());
        let snapshot = repo.changes(None)?;
        let path = &self.file.path;
        check_flags(&repo, path)?;
        let entries = repo.entries(None)?;
        let entry = single_entry(&entries, path).ok_or_else(unsupported)?;
        let index = blob(&self.worktree.root, entry)?;
        let working = working_text(&self.worktree.root, path)?;
        repo.confirm_diff(&self.worktree, None, &snapshot, self)?;
        if single_entry(&repo.entries(None)?, path) != Some(entry) {
            return Err(STALE_INDEX.get().into());
        }
        Ok(CompareDocument {
            revision: IndexRevision {
                target: self.worktree.clone(),
                path: path.clone(),
                identity: snapshot.identity,
                head: snapshot.head,
                entry: entry.clone(),
                working_digest: Sha256::digest(working.as_bytes()).into(),
            },
            index,
            working,
        })
    }

    pub fn editable_working_text(&self) -> Result<String, String> {
        if self.side != DiffSide::Unstaged
            || self.file.kind != ChangeKind::Modified
            || !is_worktree_path(&self.file.path)
        {
            return Err(unsupported());
        }
        let repo = Repo::open(&self.worktree)?;
        let content = working_text(&self.worktree.root, &self.file.path)?;
        repo.confirm_diff(&self.worktree, None, &repo.changes(None)?, self)?;
        Ok(content)
    }
}

impl IndexDocument {
    pub fn load(snapshot: &ChangesSnapshot, path: &Path) -> Result<Self, String> {
        if !is_worktree_path(path)
            || !snapshot
                .staged
                .iter()
                .chain(&snapshot.unstaged)
                .any(|file| file.path == path && file.kind == ChangeKind::Modified)
        {
            return Err(unsupported());
        }
        let mut repo = Repo::open(&snapshot.worktree)?;
        repo.track_paths([path]);
        repo.verify_identity(&snapshot.identity)?;
        repo.check_head(&snapshot.head)?;
        check_flags(&repo, path)?;
        let entries = repo.entries(None)?;
        let entry = single_entry(&entries, path).ok_or_else(unsupported)?;
        let tree = repo.tree_entries(snapshot.head.oid.as_deref(), &BTreeSet::from([path]))?;
        let original = single_entry(&tree, path).ok_or_else(unsupported)?;
        let root = &snapshot.worktree.root;
        let head = blob(root, original)?;
        let staged = blob(root, entry)?;
        let working = working_text(root, path)?;
        repo.verify_current(&snapshot.head)?;
        Ok(Self {
            revision: IndexRevision {
                target: snapshot.worktree.clone(),
                identity: snapshot.identity.clone(),
                path: path.into(),
                head: snapshot.head.clone(),
                entry: entry.clone(),
                working_digest: Sha256::digest(working.as_bytes()).into(),
            },
            head,
            staged,
            working,
        })
    }
}

impl IndexRevision {
    pub fn target(&self) -> &WorktreeTarget {
        &self.target
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adopt the working bytes after the caller's checked working-file save succeeds.
    /// The next index save still checks these bytes, the index entry and HEAD.
    pub fn working_saved(&mut self, content: &str) {
        self.working_digest = Sha256::digest(content.as_bytes()).into();
    }

    pub fn save(&self, content: String) -> Result<Self, String> {
        let content = text(content.into_bytes())?;
        let mut repo = Repo::open(&self.target)?;
        repo.track_paths([self.path.as_path()]);
        repo.verify_identity(&self.identity)?;
        let lock = repo.lock_index()?;
        repo.check_head(&self.head)?;
        check_flags(&repo, &self.path)?;
        let scratch = repo.scratch()?;
        let index = scratch.path().join("index");
        repo.copy_index(&index)?;
        let before = repo.entries(Some(&index))?;
        if single_entry(&before, &self.path) != Some(&self.entry) {
            return Err(STALE_INDEX.get().into());
        }
        let oid = write_blob(
            &repo,
            &index,
            &self.path,
            &self.entry.mode,
            content.as_bytes(),
        )?;
        let after = repo.entries(Some(&index))?;
        check_changed_paths(&before, &after, [self.path.as_path()])?;
        let mut next = self.clone();
        next.entry.oid = oid;
        if single_entry(&after, &self.path) != Some(&next.entry) {
            return Err(STALE_INDEX.get().into());
        }
        let working = working_text(&self.target.root, &self.path)?;
        let digest: [u8; 32] = Sha256::digest(working.as_bytes()).into();
        if self.working_digest != digest {
            return Err(STALE_DIFF.get().into());
        }
        repo.verify_current(&self.head)?;
        lock.install(&index)?;
        Ok(next)
    }
}

pub fn compare_drafts(
    target: &WorktreeTarget,
    left: &str,
    right: &str,
) -> Result<Vec<DraftBlock>, String> {
    if [left, right]
        .into_iter()
        .any(|text| text.len() > MAX_PREVIEW_BYTES || text.contains('\0'))
    {
        return Err(unsupported());
    }
    if left == right {
        return Ok(Vec::new());
    }
    let repo = Repo::open(target)?;
    let scratch = if crate::wsl::is_wsl_path(&target.root) {
        repo.scratch()?
    } else {
        tempfile::tempdir().map_err(io_error)?
    };
    let paths = [scratch.path().join("left"), scratch.path().join("right")];
    for (path, text) in paths.iter().zip([left, right]) {
        fs::write(path, text).map_err(io_error)?;
    }
    let mut command = repo.command(None);
    patch::diff_args(&mut command);
    command
        .args(["--no-index", "--text", "--unified=0", "--"])
        .args(
            paths
                .iter()
                .map(|path| crate::platform::git_path_for(&target.root, path)),
        );
    let (_, hunks) = patch::read_preview_with_limit(&mut command, true, patch::FULL_PREVIEW_LIMIT)?
        .describe(true);
    if hunks.is_empty() {
        return Err(unsupported());
    }
    let offsets = |text: &str| {
        let mut offsets = vec![0];
        for line in text.split_inclusive('\n') {
            offsets.push(offsets.last().unwrap() + line.len());
        }
        offsets
    };
    let offset = [offsets(left), offsets(right)];
    hunks
        .into_iter()
        .map(|hunk| {
            let boundary = |pane: usize, start: usize, count: usize| {
                let first = if count == 0 {
                    start
                } else {
                    start.checked_sub(1)?
                };
                let end = first.checked_add(count)?;
                Some(*offset[pane].get(first)?..*offset[pane].get(end)?)
            };
            Ok(DraftBlock {
                bytes: [
                    boundary(0, hunk.old_start, hunk.old_count).ok_or_else(unsupported)?,
                    boundary(1, hunk.new_start, hunk.new_count).ok_or_else(unsupported)?,
                ],
                lines: [
                    hunk.old_start + usize::from(hunk.old_count == 0),
                    hunk.new_start + usize::from(hunk.new_count == 0),
                ],
                counts: [hunk.old_count, hunk.new_count],
            })
        })
        .collect()
}

pub(super) fn write_blob(
    repo: &Repo<'_>,
    index: &Path,
    path: &Path,
    mode: &str,
    bytes: &[u8],
) -> Result<String, String> {
    let output = checked_input(
        repo.command(Some(index))
            .args(["hash-object", "-w", "--stdin"]),
        bytes,
        tr!(STAGING_FAILED_WRITE_UPDATED_INDEX_OBJECT),
    )?;
    let oid = object_id(line(&output)?)?;
    let mut data = Vec::new();
    write_entry(&mut data, mode, &oid, 0, path);
    checked_input(
        repo.command(Some(index))
            .args(["update-index", "-z", "--index-info"]),
        &data,
        tr!(STAGING_FAILED_UPDATE_INDEX_ENTRY_SELECTED_HUNK),
    )?;
    Ok(oid)
}
