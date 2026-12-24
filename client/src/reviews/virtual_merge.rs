//! Private refs for reviewing the merged tree without touching HEAD, index or files.
use super::{Details, Provider, Review};
use crate::{
    git::{self, checked, line_content, object_id},
    tr,
    worktree::WorktreeTarget,
};
use std::{ffi::OsStr, num::NonZeroU32, process::Command};

fn reference(review: &Review, id: NonZeroU32) -> String {
    format!(
        "refs/githalo/reviews/{:?}/{}/{id}",
        review.provider, review.project
    )
}

impl Review {
    /// Resolve the private ref instead of trusting a commit subject to identify the project.
    pub fn from_preview(target: &WorktreeTarget, oid: &str) -> Result<Self, String> {
        if !git::is_oid(oid.as_bytes()) {
            return Err(tr!(TOOLS_INVALID).into());
        }
        let refs = checked(
            command(target)?.args([
                "for-each-ref",
                "--points-at",
                oid,
                "--format=%(refname)",
                "refs/githalo/reviews/",
            ]),
            tr!(TOOLS_FAILED),
        )?;
        let invalid = || tr!(TOOLS_MISMATCH).to_owned();
        let name = std::str::from_utf8(line_content(&refs)?).map_err(|_| invalid())?;
        let (provider, path) = name
            .strip_prefix("refs/githalo/reviews/")
            .and_then(|s| s.split_once('/'))
            .ok_or_else(invalid)?;
        let provider = match provider {
            "GitHub" => Provider::GitHub,
            "GitLab" => Provider::GitLab,
            _ => return Err(invalid()),
        };
        let (project, id) = path.rsplit_once('/').ok_or_else(invalid)?;
        let id = id.parse().map_err(|_| invalid())?;
        let review = Self {
            provider,
            project: project.into(),
            request: super::Request::Diff(id),
        };
        review.client()?;
        if reference(&review, id) != name {
            return Err(invalid());
        }
        Ok(review)
    }
}

fn source(review: &Review, id: NonZeroU32) -> String {
    match review.provider {
        Provider::GitHub => format!("refs/pull/{id}/head"),
        Provider::GitLab => format!("refs/merge-requests/{id}/head"),
    }
}

fn command(target: &WorktreeTarget) -> Result<Command, String> {
    let git = git::worktree_identity(&target.root)?;
    Ok(git::worktree_command(&target.root, &git.git_dir))
}

fn resolve(target: &WorktreeTarget, name: &str) -> Result<String, String> {
    let bytes = checked(
        command(target)?.args(["rev-parse", "--verify", name]),
        tr!(TOOLS_FAILED),
    )?;
    object_id(line_content(&bytes)?)
}

pub(super) fn matching_preview(
    target: &WorktreeTarget,
    review: &Review,
    d: &Details,
) -> Option<String> {
    let oid = resolve(target, &reference(review, d.number)).ok()?;
    let parents = crate::history::commit_parents(&target.root, &oid).ok()?;
    let base = if review.provider == Provider::GitHub {
        &d.base
    } else {
        &d.start
    };
    (parents.len() == 2 && &parents[0] == base && parents[1] == d.head).then_some(oid)
}

pub(super) fn fetch(
    target: &WorktreeTarget,
    review: &Review,
    d: &Details,
) -> Result<String, String> {
    let git = git::worktree_identity(&target.root)?;
    let mut cmd =
        git::worktree_command_for_remote(&target.root, &git.git_dir, OsStr::new("origin"))?;
    let base = format!("refs/heads/{}", d.branch);
    checked(
        command(target)?.args(["check-ref-format", &base]),
        tr!(TOOLS_INVALID),
    )?;
    let name = reference(review, d.number);
    checked(
        command(target)?.args(["check-ref-format", &name]),
        tr!(TOOLS_INVALID),
    )?;
    // Fetch both refs in one advertisement, then check their identities against the API response.
    let scratch = tempfile::Builder::new()
        .prefix("review-")
        .tempdir_in(&git.git_dir)
        .map_err(|e| e.to_string())?;
    let token = scratch
        .path()
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or(tr!(TOOLS_INVALID))?;
    let refs = [
        format!("refs/githalo/tmp/{token}/target"),
        format!("refs/githalo/tmp/{token}/source"),
    ];
    let fetch = checked(
        cmd.args([
            "fetch",
            "--atomic",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--refmap=",
            "origin",
            &format!("{base}:{}", refs[0]),
            &format!("{}:{}", source(review, d.number), refs[1]),
        ]),
        tr!(TOOLS_FAILED),
    )
    .map_err(|e| git::redact_urls_in_text(&e));
    let actual = refs.each_ref().map(|name| resolve(target, name));
    for (name, oid) in refs.iter().zip(&actual) {
        if let Ok(oid) = oid {
            checked(
                command(target)?.args(["update-ref", "--no-deref", "-d", name, oid]),
                tr!(TOOLS_FAILED),
            )?;
        }
    }
    fetch?;
    let base = if review.provider == Provider::GitHub {
        &d.base
    } else {
        &d.start
    };
    if actual[0].as_ref() != Ok(base) || actual[1].as_ref() != Ok(&d.head) {
        return Err(tr!(TOOLS_MISMATCH).into());
    }
    let tree = checked(
        command(target)?.args(["merge-tree", "--write-tree", base, &d.head]),
        tr!(TOOLS_FAILED),
    )?;
    let tree = object_id(line_content(&tree)?)?;
    let bytes = checked(
        command(target)?.args([
            "-c",
            "user.name=GitHalo",
            "-c",
            "user.email=preview@invalid",
            "commit-tree",
            &tree,
            "-p",
            base,
            "-p",
            &d.head,
            "-m",
            &format!("GitHalo preview · {} #{}", review.project, d.number),
        ]),
        tr!(TOOLS_FAILED),
    )?;
    let commit = object_id(line_content(&bytes)?)?;
    if git != git::worktree_identity(&target.root)? {
        return Err(tr!(TOOLS_MISMATCH).into());
    }
    checked(
        command(target)?.args(["update-ref", "--no-deref", &name, &commit]),
        tr!(TOOLS_FAILED),
    )?;
    Ok(format!("{name} · {commit}"))
}

pub(super) fn drop_local(
    target: &WorktreeTarget,
    review: &Review,
    id: NonZeroU32,
) -> Result<String, String> {
    let name = reference(review, id);
    let old = resolve(target, &name)?;
    checked(
        command(target)?.args(["update-ref", "--no-deref", "-d", &name, &old]),
        tr!(TOOLS_FAILED),
    )?;
    Ok(tr!(TOOLS_DONE).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{history, reviews::Request, worktree::WorktreeId};
    use std::{fs, path::Path};
    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=t@example.test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().into()
    }
    #[test]
    fn both_provider_refs_merge_without_changing_checkout_or_index() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("remote");
        fs::create_dir(&server).unwrap();
        git(&server, &["init", "-b", "main"]);
        git(&server, &["commit", "--allow-empty", "-m", "base"]);
        git(&server, &["switch", "-c", "topic"]);
        fs::write(server.join("incoming"), "a").unwrap();
        git(&server, &["add", "."]);
        git(&server, &["commit", "-m", "topic"]);
        let head = git(&server, &["rev-parse", "HEAD"]);
        git(&server, &["switch", "main"]);
        fs::write(server.join("target"), "b").unwrap();
        git(&server, &["add", "."]);
        git(&server, &["commit", "-m", "main"]);
        let base = git(&server, &["rev-parse", "HEAD"]);
        let root = dir.path().join("client");
        git(
            dir.path(),
            &[
                "clone",
                "--single-branch",
                server.to_str().unwrap(),
                "client",
            ],
        );
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.canonicalize().unwrap(),
            path_revision: 1,
        };
        fs::write(root.join("local"), "staged").unwrap();
        git(&root, &["add", "local"]);
        fs::write(root.join("local"), "work").unwrap();
        let index = git(&root, &["write-tree"]);
        for provider in [Provider::GitHub, Provider::GitLab] {
            let number = NonZeroU32::new(12).unwrap();
            let review = Review {
                project: "team/repo".into(),
                provider,
                request: Request::Fetch(number),
            };
            let details = Details {
                number,
                head: head.clone(),
                base: base.clone(),
                start: base.clone(),
                branch: "main".into(),
            };
            git(&server, &["update-ref", &source(&review, number), &head]);
            fetch(&target, &review, &details).unwrap();
            let name = reference(&review, number);
            let oid = resolve(&target, &name).unwrap();
            assert!(history::recent(&root).unwrap().iter().any(|c| c.oid == oid));
            assert_eq!(
                matching_preview(&target, &review, &details).as_ref(),
                Some(&oid)
            );
            let stale = Details {
                head: "c".repeat(40),
                ..details.clone()
            };
            assert_eq!(matching_preview(&target, &review, &stale), None);
            let resolved = Review::from_preview(&target, &oid).unwrap();
            assert_eq!(resolved.provider, provider);
            assert_eq!(resolved.project, review.project);
            assert_eq!(resolved.request, Request::Diff(number));
            assert_eq!(
                git(&root, &["show", "-s", "--format=%P", &oid]),
                format!("{base} {head}")
            );
            assert_eq!(
                git(&root, &["ls-tree", "--name-only", &oid]),
                "incoming\ntarget"
            );
            git(&server, &["update-ref", &source(&review, number), &base]);
            assert!(fetch(&target, &review, &details).is_err());
            assert_eq!(resolve(&target, &name).unwrap(), oid);
            drop_local(&target, &review, number).unwrap();
            assert!(resolve(&target, &name).is_err());
            assert_eq!(matching_preview(&target, &review, &details), None);
            assert!(Review::from_preview(&target, &oid).is_err());
            assert_eq!(git(&root, &["write-tree"]), index);
            assert_eq!(git(&root, &["rev-parse", "HEAD"]), base);
            assert_eq!(fs::read(root.join("local")).unwrap(), b"work");
            assert!(git(&root, &["for-each-ref", "refs/githalo"]).is_empty());
        }
    }
}
