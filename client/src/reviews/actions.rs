use super::{Provider, Request, Review, virtual_merge};
use crate::{git, tr, worktree::WorktreeTarget};
use serde_json::{Value, json};
use std::{io::Write, num::NonZeroU32, process::Stdio};

#[derive(Debug, Clone)]
pub struct Details {
    pub number: NonZeroU32,
    pub head: String,
    pub base: String,
    pub branch: String,
    pub start: String,
}

#[derive(Debug, Clone, Default)]
pub struct ResultView {
    pub text: String,
    pub details: Option<Details>,
    pub ci: Option<String>,
    pub branch: Option<(String, String)>,
    pub comparisons: std::sync::Arc<[super::BranchResult]>,
    pub discussion: Option<std::sync::Arc<super::Discussion>>,
}

pub(super) fn mismatch() -> String {
    tr!(TOOLS_MISMATCH).into()
}

impl Details {
    fn parse(number: NonZeroU32, provider: Provider, data: &Value) -> Result<Self, String> {
        let oid = |path: &str| {
            data.pointer(path)
                .and_then(Value::as_str)
                .filter(|s| git::is_oid(s.as_bytes()))
                .map(str::to_owned)
                .ok_or_else(mismatch)
        };
        let (head, base, start, branch) = match provider {
            Provider::GitHub => (
                oid("/head/sha")?,
                oid("/base/sha")?,
                String::new(),
                &data["base"]["ref"],
            ),
            Provider::GitLab => (
                oid("/diff_refs/head_sha")?,
                oid("/diff_refs/base_sha")?,
                oid("/diff_refs/start_sha")?,
                &data["target_branch"],
            ),
        };
        let branch = branch
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(mismatch)?
            .to_owned();
        Ok(Self {
            number,
            head,
            base,
            start,
            branch,
        })
    }
}

impl Review {
    pub(super) fn endpoint(&self, id: NonZeroU32) -> String {
        match self.provider {
            Provider::GitHub => format!("repos/{}/pulls/{id}", self.project),
            Provider::GitLab => format!(
                "projects/{}/merge_requests/{id}",
                self.project.replace('/', "%2F")
            ),
        }
    }

    pub(super) fn api(
        &self,
        method: &str,
        url: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let mut cmd = self.client()?;
        cmd.args(["api", "--method", method, url])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if body.is_some() {
            cmd.args(["--input", "-"]).stdin(Stdio::piped());
        }
        let mut child = cmd.spawn().map_err(|e| format!("{} {e}", tr!(TOOLS_CLI)))?;
        if let Some(value) = body {
            let result = child
                .stdin
                .take()
                .ok_or_else(mismatch)?
                .write_all(value.to_string().as_bytes());
            if let Err(e) = result {
                let _ = child.wait_with_output();
                return Err(e.to_string());
            }
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(git::redact_urls_in_text(&String::from_utf8_lossy(
                &output.stderr,
            )));
        }
        if method == "DELETE" && output.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
    }

    fn mutation(&self, d: &Details) -> Result<(&'static str, String, Value), String> {
        let url = self.endpoint(d.number);
        let github = self.provider == Provider::GitHub;
        let (id, expected) = match &self.request {
            Request::Approve(n, h) | Request::Merge(n, h) | Request::Close(n, h) => (n, h),
            Request::Inline { number, head, .. } => (number, head),
            _ => return Err(mismatch()),
        };
        if *id != d.number || expected != &d.head {
            return Err(mismatch());
        }
        Ok(match &self.request {
            Request::Approve(..) if github => (
                "POST",
                format!("{url}/reviews"),
                json!({"event":"APPROVE","commit_id":d.head}),
            ),
            Request::Approve(..) => ("POST", format!("{url}/approve"), json!({"sha":d.head})),
            Request::Merge(..) => ("PUT", format!("{url}/merge"), json!({"sha":d.head})),
            Request::Close(..) if github => ("PATCH", url, json!({"state":"closed"})),
            Request::Close(..) => ("PUT", url, json!({"state_event":"close"})),
            Request::Inline {
                path,
                line,
                message,
                ..
            } => {
                let position = super::Position {
                    old_path: path.as_str().into(),
                    new_path: path.as_str().into(),
                    line: *line,
                    removed: false,
                };
                let (method, url, body) = self
                    .discussion_command(d, &super::NoteAction::Post(position, message.clone()))?;
                (method, url, body.ok_or_else(mismatch)?)
            }
            _ => return Err(mismatch()),
        })
    }

    fn review_checks(
        &self,
        d: &Details,
        target: Option<&WorktreeTarget>,
    ) -> Result<(String, String), String> {
        if let Some(result) = self.workflow_checks(target, &d.head)? {
            return Ok(result);
        }
        let id = d.number;
        let url = match self.provider {
            Provider::GitHub => format!(
                "repos/{}/commits/{}/check-runs?per_page=100",
                self.project, d.head
            ),
            Provider::GitLab => format!("{}/pipelines", self.endpoint(id)),
        };
        let response = self.api("GET", &url, None)?;
        checks(self.provider, &d.head, &response)
    }
    pub fn load(&self) -> Result<ResultView, String> {
        self.load_in(None)
    }

    pub fn load_for(&self, target: &WorktreeTarget) -> Result<ResultView, String> {
        self.load_in(Some(target))
    }

    fn load_in(&self, target: Option<&WorktreeTarget>) -> Result<ResultView, String> {
        self.validate_project()?;
        match &self.request {
            Request::BranchChecks(branch) => return self.branch_checks(branch, target),
            Request::CommitComments(oid) => {
                return self
                    .commit_comments(oid, None, |method, url, body| self.api(method, url, body));
            }
            Request::CommentCommit { oid, message } => {
                return self.commit_comments(oid, Some(message), |method, url, body| {
                    self.api(method, url, body)
                });
            }
            _ => {}
        }
        let id = match self.request {
            Request::View(id)
            | Request::Diff(id)
            | Request::Checks(id)
            | Request::Approve(id, _)
            | Request::Merge(id, _)
            | Request::Close(id, _)
            | Request::Discuss { number: id, .. }
            | Request::Inline { number: id, .. } => id,
            _ => {
                return Ok(ResultView {
                    text: self.run()?,
                    ..Default::default()
                });
            }
        };
        let data = self.api("GET", &self.endpoint(id), None)?;
        let d = Details::parse(id, self.provider, &data)?;
        let mut discussion = None;
        let mut ci = None;
        let text = match self.request {
            Request::Checks(_) => {
                let (summary, text) = self.review_checks(&d, target)?;
                ci = Some(summary);
                text
            }
            Request::View(_) => self.run()?,
            Request::Diff(_) | Request::Discuss { .. } => {
                if let Request::Discuss { head, action, .. } = &self.request {
                    if head != &d.head {
                        return Err(mismatch());
                    }
                    let (method, url, body) = self.discussion_command(&d, action)?;
                    self.api(method, &url, body)?;
                    return Ok(ResultView {
                        text: tr!(TOOLS_REVIEW_RESULT).into(),
                        ..Default::default()
                    });
                }
                let mut loaded = self.discussion(&d)?;
                if let Some(target) = target {
                    loaded.marks.preview = virtual_merge::matching_preview(target, self, &d);
                }
                let updated = Details::parse(
                    id,
                    self.provider,
                    &self.api("GET", &self.endpoint(id), None)?,
                )?;
                if d.head != updated.head || d.base != updated.base || d.start != updated.start {
                    return Err(mismatch());
                }
                discussion = Some(std::sync::Arc::new(loaded));
                ci = self
                    .review_checks(&d, target)
                    .ok()
                    .map(|(summary, _)| summary);
                String::new()
            }
            _ => {
                let (method, url, body) = self.mutation(&d)?;
                let response = self.api(method, &url, Some(body))?;
                if matches!(self.request, Request::Merge(..))
                    && self.provider == Provider::GitHub
                    && response["merged"] != true
                {
                    return Err(response["message"]
                        .as_str()
                        .unwrap_or(tr!(TOOLS_FAILED))
                        .into());
                }
                tr!(TOOLS_REVIEW_RESULT).into()
            }
        };
        Ok(ResultView {
            text,
            details: Some(d),
            discussion,
            ci,
            ..Default::default()
        })
    }

    pub fn local(&self, target: &WorktreeTarget) -> Result<String, String> {
        self.client()?;
        match self.request {
            Request::Fetch(id) => {
                let d = Details::parse(
                    id,
                    self.provider,
                    &self.api("GET", &self.endpoint(id), None)?,
                )?;
                virtual_merge::fetch(target, self, &d)
            }
            Request::DropLocal(id) => virtual_merge::drop_local(target, self, id),
            _ => Err(mismatch()),
        }
    }
}

pub(super) fn checks(
    provider: Provider,
    head: &str,
    data: &Value,
) -> Result<(String, String), String> {
    let gh = provider == Provider::GitHub;
    let rows = if gh { &data["check_runs"] } else { data }
        .as_array()
        .ok_or_else(mismatch)?;
    let incomplete = gh && data["total_count"].as_u64().unwrap_or(0) > rows.len() as u64;
    Ok(summarize(gh, head, rows, incomplete))
}

pub(super) fn summarize(
    gh: bool,
    head: &str,
    rows: &[Value],
    incomplete: bool,
) -> (String, String) {
    let mut list = Vec::new();
    let mut severity = 0;
    for row in rows {
        if row[if gh { "head_sha" } else { "sha" }].as_str() != Some(head) {
            continue;
        }
        let status = row["conclusion"]
            .as_str()
            .or_else(|| row["status"].as_str())
            .unwrap_or("unknown");
        severity = severity.max(match status {
            "success" | "skipped" | "neutral" => 1,
            "failure" | "failed" | "timed_out" | "cancelled" | "canceled" | "action_required" => 3,
            _ => 2,
        });
        let name = row["name"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| row["id"].to_string());
        list.push(format!("{name} · {status}"));
        if !gh {
            break;
        }
    }
    if incomplete {
        severity = severity.max(2)
    }
    let summary = ["CI —", "CI ✓", "CI …", "CI ×"][severity].to_string();
    (
        summary,
        if list.is_empty() {
            tr!(TOOLS_EMPTY).into()
        } else {
            list.join("\n")
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_mutations_are_bound_to_the_reviewed_revision() {
        let n = NonZeroU32::new(7).unwrap();
        let head = "a".repeat(40);
        let base = "b".repeat(40);
        for provider in [Provider::GitHub, Provider::GitLab] {
            let data = json!({"head":{"sha":head},"base":{"sha":base,"ref":"main"},"target_branch":"main","diff_refs":{"head_sha":head,"base_sha":base,"start_sha":base}});
            let d = Details::parse(n, provider, &data).unwrap();
            let project = if provider == Provider::GitHub {
                "team/project"
            } else {
                "team/group/project"
            };
            for request in [
                Request::Merge(n, head.clone()),
                Request::Close(n, head.clone()),
                Request::Approve(n, head.clone()),
                Request::Inline {
                    number: n,
                    head: head.clone(),
                    path: "folder/a b".into(),
                    line: n,
                    message: "review".into(),
                },
            ] {
                let review = Review {
                    project: project.into(),
                    provider,
                    request,
                };
                let (method, url, body) = review.mutation(&d).unwrap();
                assert!(url.starts_with(if provider == Provider::GitHub {
                    "repos/team/project/pulls/7"
                } else {
                    "projects/team%2Fgroup%2Fproject/merge_requests/7"
                }));
                match review.request {
                    Request::Merge(..) => {
                        assert_eq!(method, "PUT");
                        assert_eq!(body["sha"], head);
                    }
                    Request::Approve(..) => assert_eq!(
                        body[if provider == Provider::GitHub {
                            "commit_id"
                        } else {
                            "sha"
                        }],
                        head
                    ),
                    Request::Close(..) => {
                        assert!(body["state"] == "closed" || body["state_event"] == "close")
                    }
                    Request::Inline { .. } => {
                        assert_eq!(body["body"], "review");
                        if provider == Provider::GitHub {
                            assert_eq!(body["line"], 7);
                            assert_eq!(body["side"], "RIGHT");
                        } else {
                            assert_eq!(body["position"]["new_line"], 7);
                            assert_eq!(body["position"]["head_sha"], head);
                        }
                    }
                    _ => unreachable!(),
                }
                let mut stale = d.clone();
                stale.head = base.clone();
                assert!(review.mutation(&stale).is_err());
            }
        }
    }
    #[test]
    fn ci_never_reuses_another_heads_success() {
        let data = json!({"check_runs":[{"head_sha":"other","conclusion":"success"},{"head_sha":"selected","conclusion":"failure","name":"build"}]});
        assert_eq!(
            checks(Provider::GitHub, "selected", &data).unwrap(),
            ("CI ×".into(), "build · failure".into())
        );
        let data = json!([{"sha":"other","status":"failed"},{"sha":"selected","status":"running"},{"sha":"selected","status":"success"}]);
        assert_eq!(
            checks(Provider::GitLab, "selected", &data).unwrap().0,
            "CI …"
        );
        assert_eq!(
            checks(Provider::GitLab, "unknown", &data).unwrap().0,
            "CI —"
        );
    }
}
