use super::*;
use crate::staging::ChangeDiff;
use std::io::{BufRead, BufReader};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictAction {
    TakeOurs,
    TakeTheirs,
    Recreate,
    Stage,
    RestoreHead,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConflictPreview {
    identity: WorktreeIdentity,
    path: PathBuf,
    stages: Vec<(u8, String, String)>,
    working_oid: Option<String>,
    modified: Option<std::time::SystemTime>,
    markers: bool,
}

impl ConflictPreview {
    pub fn working_file_missing(&self) -> bool {
        self.working_oid.is_none()
    }

    pub fn matches_side(&self, action: ConflictAction) -> bool {
        let stage = match action {
            ConflictAction::TakeOurs => 2,
            ConflictAction::TakeTheirs => 3,
            _ => return false,
        };
        self.stages
            .iter()
            .any(|(s, _, oid)| *s == stage && Some(oid) == self.working_oid.as_ref())
    }

    pub fn allows(&self, action: ConflictAction) -> bool {
        if action == ConflictAction::Stage {
            !self.markers
        } else {
            !self.matches_side(action)
        }
    }
}

// Scan to EOF without allocating a line-sized buffer for minified or binary files.
pub(crate) fn contains_markers(file: fs::File) -> std::io::Result<bool> {
    let mut reader = BufReader::new(file);
    if reader.fill_buf()?.contains(&0) {
        return Ok(false);
    }
    let mut prefix = Vec::with_capacity(16);
    loop {
        prefix.clear();
        if reader.by_ref().take(16).read_until(b'\n', &mut prefix)? == 0 {
            return Ok(false);
        }
        if prefix.starts_with(b"<<<<<<<") || prefix.starts_with(b">>>>>>>") {
            return Ok(true);
        }
        if !prefix.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
        }
    }
}

pub(crate) fn preview_both_modified(
    target: &WorktreeTarget,
    path: &Path,
) -> Result<Option<ConflictPreview>, String> {
    verify_relative_path(&target.root, path)?;
    let checkout = Checkout::read(target)?;
    let stages = checkout.conflict_stages(path)?;
    if stages.len() != 3
        || stages.iter().enumerate().any(|(i, (stage, mode, _))| {
            usize::from(*stage) != i + 1 || !matches!(mode.as_str(), "100644" | "100755")
        })
    {
        return Ok(None);
    }
    let full = target.root.join(path);
    // Deleting the working copy leaves the three unmerged entries in the index.
    let (working_oid, modified, markers) = match fs::symlink_metadata(&full) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None, false),
        Ok(meta) if meta.is_file() => {
            let markers = fs::File::open(&full)
                .and_then(contains_markers)
                .map_err(|e| tr_format!(ConflictFailedReadFile, path = path.display(), e))?;
            // Use Git's clean filters (including CRLF conversion) for side equality.
            let output = checked(
                checkout.command().args(["hash-object", "--"]).arg(path),
                tr!(CONFLICT_FAILED_READ_CONFLICT_STAGES),
            )?;
            (
                Some(object_id(line_content(&output)?)?),
                meta.modified().ok(),
                markers,
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(ConflictPreview {
        identity: checkout.identity,
        stages,
        working_oid,
        modified,
        markers,
        path: path.to_owned(),
    }))
}

pub fn apply_conflict_action(diff: &ChangeDiff, action: ConflictAction) -> Result<(), String> {
    let stale = tr!(CONFLICT_WAS_RESOLVED_OR_FILE_CHANGED_REFRESH_CONTINUE);
    let preview = diff.conflict.as_ref().ok_or(stale)?;
    let checkout = Checkout::read(&diff.worktree)?;
    checkout.verify_head(&diff.head)?;
    if checkout.identity != preview.identity
        || preview_both_modified(&diff.worktree, &diff.file.path)?.as_ref() != Some(preview)
    {
        return Err(stale.into());
    }
    if !preview.allows(action) {
        return Err(if action == ConflictAction::Stage {
            tr!(CONFLICT_EDITED_CONTENT_STILL_CONTAINS_CONFLICT_MARKERS_REMOVE)
        } else {
            stale
        }
        .into());
    }
    // Only Stage and RestoreHead resolve the index. The other actions are previews.
    let mut cmd = checkout.write_command();
    match action {
        ConflictAction::TakeOurs => cmd.args(["checkout", "--ours"]),
        ConflictAction::TakeTheirs => cmd.args(["checkout", "--theirs"]),
        ConflictAction::Recreate => cmd.args(["checkout", "-m"]),
        ConflictAction::Stage => cmd.arg("add"),
        ConflictAction::RestoreHead => cmd
            .args(["restore", "--staged", "--worktree", "--source"])
            .arg(diff.head.oid.as_ref().ok_or(stale)?),
    };
    checked(
        cmd.arg("--").arg(&preview.path),
        tr!(CONFLICT_UPDATE_FAILED),
    )?;
    Ok(())
}
