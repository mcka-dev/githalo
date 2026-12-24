use super::{
    Provider, Review,
    actions::{checks, mismatch},
};
use crate::{git, repo_admin, tr, worktree::WorktreeTarget};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    path::Path,
};

#[derive(Debug, Clone)]
pub struct BranchResult {
    pub remote: String,
    pub project: String,
    pub oid: String,
    pub summary: String,
    pub text: String,
}

fn workflow_names(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut names = BTreeSet::new();
    for value in git::config_values(root, OsStr::new("smartgit.github-actions.workflows"))? {
        let text = value.to_str().ok_or_else(mismatch)?;
        names.extend(
            text.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(names)
}

// Check runs are jobs. Only workflow runs carry the configured workflow name.
fn filtered_checks(
    project: &str,
    head: &str,
    names: &BTreeSet<String>,
    get: impl Fn(&str) -> Result<Value, String>,
) -> Result<(String, String), String> {
    let mut latest = BTreeMap::<u64, Value>::new();
    for page in 1..=10 {
        let mut response = get(&format!(
            "repos/{project}/actions/runs?head_sha={head}&per_page=100&page={page}"
        ))?;
        let total = response["total_count"].as_u64();
        let rows = response["workflow_runs"]
            .as_array_mut()
            .ok_or_else(mismatch)?;
        for row in rows.iter_mut() {
            if row["head_sha"].as_str() != Some(head)
                || !row["name"].as_str().is_some_and(|s| names.contains(s))
            {
                continue;
            }
            let workflow = row["workflow_id"].as_u64().ok_or_else(mismatch)?;
            let id = row["id"].as_u64().ok_or_else(mismatch)?;
            if latest
                .get(&workflow)
                .is_none_or(|old| old["id"].as_u64().unwrap_or_default() < id)
            {
                latest.insert(workflow, row.take());
            }
        }
        if total.is_some_and(|n| n <= page * 100) || (total.is_none() && rows.len() < 100) {
            break;
        }
        if page == 10 || rows.is_empty() {
            return Err(tr!(TOOLS_CI_INCOMPLETE).into());
        }
    }
    let missing = names
        .iter()
        .filter(|name| {
            !latest
                .values()
                .any(|r| r["name"].as_str() == Some(name.as_str()))
        })
        .collect::<Vec<_>>();
    let runs = latest.into_values().collect::<Vec<_>>();
    let mut result =
        super::actions::summarize(true, head, &runs, !missing.is_empty() && !runs.is_empty());
    for name in missing {
        result
            .1
            .push_str(&format!("\n{name} · {}", tr!(TOOLS_EMPTY)));
    }
    Ok(result)
}

pub(super) fn pipeline(
    branch: &str,
    oid: &str,
    mut data: Value,
) -> Result<(String, String), String> {
    data.as_array_mut()
        .ok_or_else(mismatch)?
        .retain(|row| row["ref"].as_str().is_none_or(|name| name == branch));
    checks(Provider::GitLab, oid, &data)
}

fn gitlab_project(url: &str) -> Option<&str> {
    let path = url
        .strip_prefix("https://gitlab.com/")
        .or_else(|| url.strip_prefix("git@gitlab.com:"))
        .or_else(|| url.strip_prefix("ssh://git@gitlab.com/"))?;
    Some(path.strip_suffix(".git").unwrap_or(path))
}

impl Review {
    pub(super) fn workflow_checks(
        &self,
        target: Option<&WorktreeTarget>,
        head: &str,
    ) -> Result<Option<(String, String)>, String> {
        let Some(target) = target.filter(|_| self.provider == Provider::GitHub) else {
            return Ok(None);
        };
        let names = workflow_names(&target.root)?;
        if names.is_empty() {
            return Ok(None);
        }
        filtered_checks(&self.project, head, &names, |url| {
            self.api("GET", url, None)
        })
        .map(Some)
    }

    pub(super) fn compare_remotes(
        &self,
        target: &WorktreeTarget,
        branch: &str,
        head: &str,
        get: impl Fn(&str) -> Result<Value, String>,
    ) -> Result<Vec<BranchResult>, String> {
        let encoded = self.branch_url(branch)?;
        let name = encoded.rsplit('/').next().ok_or_else(mismatch)?;
        let mut results = Vec::new();
        for remote in repo_admin::list_remotes(target)? {
            let Some(project) = gitlab_project(&remote.fetch_url) else {
                continue;
            };
            let other = Review {
                provider: Provider::GitLab,
                project: project.into(),
                request: super::Request::BranchChecks(branch.into()),
            };
            if other.validate_project().is_err() {
                continue;
            }
            let reference = format!("refs/remotes/{}/{branch}", remote.name);
            let reference = OsStr::new(&reference);
            if !git::ref_exists(&target.root, reference)? {
                continue;
            }
            let Ok(oid) = git::commit_oid(&target.root, reference) else {
                continue;
            };
            if oid == head {
                continue;
            }
            let url = format!(
                "projects/{}/pipelines?sha={oid}&ref={name}&order_by=id&sort=desc",
                project.replace('/', "%2F")
            );
            let (summary, text) =
                match get(&url).and_then(|response| pipeline(branch, &oid, response)) {
                    Ok(pair) => pair,
                    Err(error) => ("CI ?".into(), git::redact_urls_in_text(&error)),
                };
            if git::commit_oid(&target.root, reference).as_deref() != Ok(oid.as_str()) {
                continue;
            }
            results.push(BranchResult {
                remote: remote.name,
                project: project.to_owned(),
                oid,
                summary,
                text,
            });
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{reviews::Request, worktree::WorktreeId};
    use std::process::Command;

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=CI",
                "-c",
                "user.email=ci@example.test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn filter_uses_workflow_names_newest_run_and_matching_sha_across_pages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        assert!(workflow_names(root).unwrap().is_empty());
        git(
            root,
            &[
                "config",
                "smartgit.github-actions.workflows",
                " CI, Build app , CI, ",
            ],
        );
        let names = workflow_names(root).unwrap();
        assert_eq!(names.len(), 2);
        let head = "a".repeat(40);
        let (summary, text) = filtered_checks("owner/repo", &head, &names, |url| {
            assert!(url.starts_with(&format!("repos/owner/repo/actions/runs?head_sha={head}&")));
            Ok(if url.ends_with("page=1") {
                json!({"total_count":101,"workflow_runs":[
                    {"id":5,"name":"CI","workflow_id":1,"head_sha":head,"conclusion":"success"},
                    {"id":3,"name":"CI","workflow_id":1,"head_sha":head,"conclusion":"failure"},
                    {"id":6,"name":"Deploy","workflow_id":2,"head_sha":head,"conclusion":"failure"},
                    {"id":7,"name":"CI","workflow_id":1,"head_sha":"other","conclusion":"failure"}
                ]})
            } else {
                json!({"total_count":101,"workflow_runs":[{"id":4,"name":"Build app","workflow_id":3,"head_sha":head,"status":"in_progress"}]})
            })
        }).unwrap();
        assert_eq!(summary, "CI …");
        assert_eq!(text, "CI · success\nBuild app · in_progress");
        let empty = filtered_checks("owner/repo", &head, &names, |_| {
            Ok(json!({"workflow_runs":[]}))
        })
        .unwrap();
        assert_eq!(empty.0, "CI —");
        let partial = filtered_checks("owner/repo", &head, &names, |_| {
            Ok(json!({"workflow_runs":[{"id":5,"name":"CI","workflow_id":1,"head_sha":head,"conclusion":"success"}]}))
        }).unwrap();
        assert_eq!(partial.0, "CI …");
        assert!(partial.1.contains("Build app"));
        assert!(
            filtered_checks("owner/repo", &head, &names, |_| Ok(
                json!({"total_count":1001,"workflow_runs":[{}]})
            ))
            .is_err()
        );
    }

    #[test]
    fn gitlab_compares_local_remote_tips_by_project_branch_and_sha_without_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        git(root, &["commit", "--allow-empty", "-m", "original"]);
        let a = git(root, &["rev-parse", "HEAD"]);
        git(root, &["commit", "--allow-empty", "-m", "other"]);
        let b = git(root, &["rev-parse", "HEAD"]);
        let head = "f".repeat(40);
        let branch = "feature/one";
        for (remote, url, oid) in [
            ("origin", "https://gitlab.com/team/repo.git", &head),
            ("fork", "git@gitlab.com:team/sub/repo.git", &a),
            ("archive", "ssh://git@gitlab.com/other/repo.git", &b),
            ("foreign", "https://gitlab.com.example/team/repo", &a),
        ] {
            git(root, &["remote", "add", remote, url]);
            if oid != &head {
                git(
                    root,
                    &[
                        "update-ref",
                        &format!("refs/remotes/{remote}/{branch}"),
                        oid,
                    ],
                );
            }
        }
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.canonicalize().unwrap(),
            path_revision: 0,
        };
        let review = Review {
            project: "team/repo".into(),
            provider: Provider::GitLab,
            request: Request::BranchChecks(branch.into()),
        };
        let results = review
            .compare_remotes(&target, branch, &head, |url| {
                assert!(url.contains("&ref=feature%2Fone&"));
                if url.starts_with("projects/team%2Fsub%2Frepo/") {
                    assert!(url.contains(&a));
                    Ok(json!([{"sha":b,"status":"success"},{"sha":a,"ref":"other","status":"success"},{"sha":a,"ref":branch,"status":"failed"}]))
                } else {
                    assert!(url.starts_with("projects/other%2Frepo/") && url.contains(&b));
                    Ok(json!([{"sha":b,"status":"success"}]))
                }
            })
            .unwrap();
        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .any(|r| r.remote == "fork" && r.oid == a && r.summary == "CI ×")
        );
        assert!(
            results
                .iter()
                .any(|r| r.remote == "archive" && r.oid == b && r.summary == "CI ✓")
        );
        let partial = review
            .compare_remotes(&target, branch, &a, |_| Err("offline".into()))
            .unwrap();
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].summary, "CI ?");
        let stale = review
            .compare_remotes(&target, branch, &a, |_| {
                git(
                    root,
                    &["update-ref", "refs/remotes/archive/feature/one", &a],
                );
                Ok(json!([{"sha":b,"status":"success"}]))
            })
            .unwrap();
        assert!(stale.is_empty());
        assert_eq!(git(root, &["rev-parse", "HEAD"]), b);
    }
}
