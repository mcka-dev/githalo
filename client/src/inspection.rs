use crate::{
    branch_ops::BranchSnapshot,
    git::{self, checked, commit_oid, is_oid, read_command},
    tr,
    worktree::WorktreeTarget,
};
use std::{ffi::OsStr, path::Path};

#[derive(Debug)]
pub struct Revision {
    pub oid: String,
    pub summary: String,
}

pub fn investigate(
    target: &WorktreeTarget,
    oid: &str,
    path: &Path,
    range: &str,
) -> Result<Vec<Revision>, String> {
    let (a, b) = range.split_once('-').unwrap_or((range, range));
    let parse = |s: &str| {
        s.trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or(tr!(LOCAL_RANGE_INVALID))
    };
    let (first, last) = (parse(a)?, parse(b)?);
    if first > last
        || !is_oid(oid.as_bytes())
        || !path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(tr!(LOCAL_RANGE_INVALID).into());
    }
    let mut spec = std::ffi::OsString::from(format!("-L{first},{last}:"));
    spec.push(crate::platform::git_path(path));
    let output = checked(
        read_command(&target.root)
            .args([
                "log",
                "--no-patch",
                "--no-color",
                "--no-notes",
                "--format=%H%x09%as  %an  %s",
            ])
            .arg(spec)
            .arg(oid)
            .arg("--"),
        tr!(LOCAL_TRACE_FAILED),
    )?;
    Ok(String::from_utf8_lossy(&output)
        .lines()
        .filter_map(|line| {
            let (oid, summary) = line.split_once('\t')?;
            is_oid(oid.as_bytes()).then(|| Revision {
                oid: oid.to_owned(),
                summary: summary.to_owned(),
            })
        })
        .collect())
}

const NOTES: &str = "refs/notes/githalo-reviews";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    RequestReview,
    Comment,
    RequestChanges,
    Approve,
}

impl Verdict {
    fn token(self) -> &'static str {
        match self {
            Self::RequestReview => "review-requested",
            Self::Comment => "comment",
            Self::RequestChanges => "changes-requested",
            Self::Approve => "approved",
        }
    }
}

fn verify_review(snapshot: &BranchSnapshot, oid: &str) -> Result<(), String> {
    snapshot.verify_checkout()?;
    let root = &snapshot.worktree().root;
    if !is_oid(oid.as_bytes()) || commit_oid(root, OsStr::new(oid))? != oid {
        return Err(tr!(LOCAL_REVIEW_FAILED).into());
    }
    let sym = git::run(read_command(root).args(["symbolic-ref", "-q", "--no-recurse", NOTES]))?;
    if sym.status.code() != Some(1) {
        return Err(tr!(LOCAL_REVIEW_FAILED).into());
    }
    Ok(())
}

pub fn review(snapshot: &BranchSnapshot, oid: &str) -> Result<String, String> {
    verify_review(snapshot, oid)?;
    let data = checked(
        read_command(&snapshot.worktree().root).args([
            "log",
            "-1",
            "--format=%s%n%n%N",
            "--no-notes",
            &format!("--notes={NOTES}"),
            "--stat=64,44,12",
            "--no-color",
            oid,
            "--",
        ]),
        tr!(LOCAL_REVIEW_FAILED),
    )?;
    Ok(String::from_utf8_lossy(&data).trim().to_owned())
}

pub(crate) fn add_review(
    snapshot: &BranchSnapshot,
    oid: &str,
    verdict: Verdict,
    message: &str,
) -> Result<(), String> {
    verify_review(snapshot, oid)?;
    if message.trim().is_empty() {
        return Err(tr!(LOCAL_REVIEW_FAILED).into());
    }
    let root = &snapshot.worktree().root;
    let author = checked(
        read_command(root).args(["var", "GIT_AUTHOR_IDENT"]),
        tr!(LOCAL_REVIEW_FAILED),
    )?;
    let identity = String::from_utf8_lossy(&author);
    let name = identity
        .split_once(" <")
        .map(|(name, _)| name)
        .ok_or(tr!(LOCAL_REVIEW_FAILED))?;
    let entry = format!(
        "[{}] {} · {}\n{}",
        verdict.token(),
        name,
        chrono::Utc::now().to_rfc3339(),
        message
    );
    checked(
        read_command(root).args([
            "notes",
            &format!("--ref={NOTES}"),
            "append",
            "-m",
            &entry,
            oid,
        ]),
        tr!(LOCAL_REVIEW_FAILED),
    )?;
    Ok(())
}
