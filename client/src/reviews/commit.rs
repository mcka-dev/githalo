use super::{Provider, ResultView, Review, actions::mismatch};
use crate::{git, tr};
use serde_json::{Value, json};

impl Review {
    fn commit_endpoint(&self, oid: &str) -> Result<String, String> {
        self.validate_project()?;
        if !git::is_oid(oid.as_bytes()) {
            return Err(mismatch());
        }
        Ok(match self.provider {
            Provider::GitHub => format!("repos/{}/commits/{oid}", self.project),
            Provider::GitLab => format!(
                "projects/{}/repository/commits/{oid}",
                self.project.replace('/', "%2F")
            ),
        })
    }

    pub(super) fn commit_comments(
        &self,
        oid: &str,
        message: Option<&str>,
        api: impl Fn(&str, &str, Option<Value>) -> Result<Value, String>,
    ) -> Result<ResultView, String> {
        let endpoint = self.commit_endpoint(oid)?;
        let gh = self.provider == Provider::GitHub;
        let url = format!("{endpoint}/comments");
        let text = if let Some(message) = message {
            if message.trim().is_empty() {
                return Err(tr!(TOOLS_INVALID).into());
            }
            // A commit comment is independent of the current pull request and its diff.
            let commit = api("GET", &endpoint, None)?;
            if commit[if gh { "sha" } else { "id" }].as_str() != Some(oid) {
                return Err(mismatch());
            }
            let body = if gh {
                json!({"body":message})
            } else {
                json!({"note":message})
            };
            api("POST", &url, Some(body))?;
            tr!(TOOLS_REVIEW_RESULT).to_owned()
        } else {
            let mut comments = Vec::new();
            for page in 1..=100 {
                let data = api("GET", &format!("{url}?per_page=100&page={page}"), None)?;
                let rows = data.as_array().ok_or_else(mismatch)?;
                for row in rows {
                    let author = if gh {
                        &row["user"]["login"]
                    } else {
                        &row["author"]["username"]
                    };
                    let body = row[if gh { "body" } else { "note" }]
                        .as_str()
                        .ok_or_else(mismatch)?;
                    comments.push(format!("{} · {body}", author.as_str().unwrap_or_default()));
                }
                if rows.len() < 100 {
                    break;
                }
                if page == 100 {
                    return Err(tr!(TOOLS_PATCH_MISSING).into());
                }
            }
            if comments.is_empty() {
                tr!(TOOLS_EMPTY).to_owned()
            } else {
                comments.join("\n")
            }
        };
        Ok(ResultView {
            text: format!("{oid}\n{text}"),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reviews::Request;
    use std::{cell::RefCell, num::NonZeroU32};
    #[test]
    fn commit_scope_and_browser_do_not_depend_on_the_working_branch() {
        let oid = "c".repeat(40);
        let id = NonZeroU32::new(17).unwrap();
        for provider in [Provider::GitHub, Provider::GitLab] {
            let gh = provider == Provider::GitHub;
            let project = if gh { "team/repo" } else { "team/sub/repo" };
            let review = Review {
                provider,
                project: project.into(),
                request: Request::CommitComments(oid.clone()),
            };
            assert_eq!(
                review.web_url(id).unwrap(),
                if gh {
                    "https://github.com/team/repo/pull/17"
                } else {
                    "https://gitlab.com/team/sub/repo/-/merge_requests/17"
                }
            );
            let url = if gh {
                format!("repos/team/repo/commits/{oid}")
            } else {
                format!("projects/team%2Fsub%2Frepo/repository/commits/{oid}")
            };
            let text = "line 1\nтекст";
            let posted = RefCell::new(Vec::new());
            review
                .commit_comments(&oid, Some(text), |method, path, body| {
                    if method == "GET" {
                        assert_eq!(path, url);
                        return Ok(json!({"sha":oid,"id":oid}));
                    }
                    posted
                        .borrow_mut()
                        .push((method.to_owned(), path.to_owned(), body.unwrap()));
                    Ok(Value::Null)
                })
                .unwrap();
            assert_eq!(
                posted.into_inner(),
                vec![(
                    "POST".into(),
                    format!("{url}/comments"),
                    if gh {
                        json!({"body":text})
                    } else {
                        json!({"note":text})
                    }
                )]
            );
            assert!(
                review
                    .commit_comments(&oid, Some(text), |method, _, _| {
                        assert_eq!(method, "GET");
                        Ok(json!({"id":"other","sha":"other"}))
                    })
                    .is_err()
            );
            assert!(
                review
                    .commit_comments("HEAD", None, |_, _, _| panic!())
                    .is_err()
            );
            assert!(
                review
                    .commit_comments(&oid, Some(" "), |_, _, _| panic!())
                    .is_err()
            );
            let loaded = review
                .commit_comments(&oid, None, |method, path, body| {
                    assert_eq!(method, "GET");
                    assert!(body.is_none());
                    assert_eq!(path, format!("{url}/comments?per_page=100&page=1"));
                    Ok(json!([{
                        "user":{"login":"tester"}, "author":{"username":"tester"},
                        "note":text, "body":text
                    }]))
                })
                .unwrap();
            assert_eq!(loaded.text, format!("{oid}\ntester · {text}"));
            for bad in [
                "../repo",
                "team/repo?x",
                "team/repo#frag",
                "evil.com/../repo",
                "https://host/project",
            ] {
                let invalid = Review {
                    project: bad.into(),
                    ..review.clone()
                };
                assert!(invalid.web_url(id).is_err());
            }
        }
    }
}
