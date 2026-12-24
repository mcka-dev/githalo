//! Explicit project selection. Authentication and credential storage stay in gh/glab.
use crate::{git, tr};
mod actions;
mod ci;
mod commit;
pub use ci::BranchResult;
mod discussion;
pub use actions::{Details, ResultView};
pub use discussion::{Discussion, Indicators, Note, NoteAction, Position, ReviewRow};
mod virtual_merge;
use std::{
    num::NonZeroU32,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    GitHub,
    GitLab,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    BranchChecks(String),
    CommitComments(String),
    CommentCommit {
        oid: String,
        message: String,
    },
    Discuss {
        number: NonZeroU32,
        head: String,
        action: NoteAction,
    },
    Incoming,
    Outgoing,
    Diff(NonZeroU32),
    Fetch(NonZeroU32),
    DropLocal(NonZeroU32),
    Approve(NonZeroU32, String),
    Merge(NonZeroU32, String),
    Close(NonZeroU32, String),
    Inline {
        number: NonZeroU32,
        head: String,
        path: String,
        line: NonZeroU32,
        message: String,
    },
    List,
    View(NonZeroU32),
    Checks(NonZeroU32),
    Create {
        source: String,
        target: String,
        title: String,
        message: String,
    },
    Comment(NonZeroU32, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub provider: Provider,
    pub project: String,
    pub request: Request,
}

impl Review {
    fn validate_project(&self) -> Result<(), String> {
        let github = self.provider == Provider::GitHub;
        let parts = self.project.split('/').count();
        if parts < 2
            || (github && parts != 2)
            || self.project.split('/').any(|p| {
                p.is_empty()
                    || p.starts_with(['-', '.'])
                    || !p
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
        {
            return Err(tr!(TOOLS_INVALID).into());
        }
        Ok(())
    }

    pub fn web_url(&self, number: NonZeroU32) -> Result<String, String> {
        self.validate_project()?;
        Ok(match self.provider {
            Provider::GitHub => format!("https://github.com/{}/pull/{number}", self.project),
            Provider::GitLab => format!(
                "https://gitlab.com/{}/-/merge_requests/{number}",
                self.project
            ),
        })
    }

    fn client(&self) -> Result<Command, String> {
        self.validate_project()?;
        let mut cmd = Command::new(if self.provider == Provider::GitHub {
            "gh"
        } else {
            "glab"
        });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        cmd.stdin(Stdio::null())
            .env("NO_COLOR", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GLAB_PROMPT_DISABLED", "1")
            .env("GH_PAGER", "")
            .env("PAGER", "cat");
        Ok(cmd)
    }
    fn command(&self) -> Result<Command, String> {
        let github = self.provider == Provider::GitHub;
        let mut cmd = self.client()?;
        if let Request::Checks(id) = &self.request
            && !github
        {
            cmd.args([
                "api",
                &format!(
                    "projects/{}/merge_requests/{id}/pipelines",
                    self.project.replace('/', "%2F")
                ),
            ]);
            return Ok(cmd);
        }
        cmd.arg(if github { "pr" } else { "mr" });
        match &self.request {
            Request::Incoming | Request::Outgoing => {
                cmd.arg("list");
                if github {
                    cmd.args([
                        if self.request == Request::Incoming {
                            "--assignee"
                        } else {
                            "--author"
                        },
                        "@me",
                    ]);
                } else {
                    cmd.arg(if self.request == Request::Incoming {
                        "--assignee=@me"
                    } else {
                        "--author=@me"
                    });
                }
            }
            Request::Diff(id) => {
                cmd.arg("diff").arg(id.to_string());
            }
            Request::List => {
                cmd.arg("list");
            }
            Request::View(id) => {
                cmd.arg("view").arg(id.to_string()).arg("--comments");
            }
            Request::Checks(id) => {
                cmd.arg("checks").arg(id.to_string());
            }
            Request::Comment(id, message) => {
                if message.trim().is_empty() {
                    return Err(tr!(TOOLS_INVALID).into());
                }
                cmd.arg(if github { "comment" } else { "note" })
                    .arg(id.to_string())
                    .arg(if github { "--body" } else { "--message" })
                    .arg(message);
            }
            Request::Create {
                source,
                target,
                title,
                message,
            } => {
                if [source, target, title].iter().any(|s| s.trim().is_empty()) || source == target {
                    return Err(tr!(TOOLS_INVALID).into());
                }
                cmd.args(["create", "--title", title]);
                if github {
                    cmd.args(["--head", source, "--base", target, "--body", message]);
                } else {
                    cmd.args([
                        "--source-branch",
                        source,
                        "--target-branch",
                        target,
                        "--description",
                        message,
                        "--yes",
                        "--push=false",
                    ]);
                }
            }
            _ => return Err(tr!(TOOLS_INVALID).into()),
        }
        cmd.args(["--repo", &self.project]);
        Ok(cmd)
    }

    pub fn run(&self) -> Result<String, String> {
        let output = self
            .command()?
            .output()
            .map_err(|e| format!("{} {e}", tr!(TOOLS_CLI)))?;
        let text = String::from_utf8_lossy(&output.stdout);
        if output.status.success()
            || (matches!(self.request, Request::Checks(_)) && !text.is_empty())
        {
            Ok(text.into_owned())
        } else {
            Err(git::redact_urls_in_text(&String::from_utf8_lossy(
                &output.stderr,
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_commands_are_scoped_noninteractive_and_do_not_push() {
        for provider in [Provider::GitHub, Provider::GitLab] {
            let id = NonZeroU32::new(27).unwrap();
            let text = "review $HOME & more";
            for request in [
                Request::List,
                Request::Incoming,
                Request::Outgoing,
                Request::Diff(id),
                Request::View(id),
                Request::Checks(id),
                Request::Comment(id, text.into()),
                Request::Create {
                    source: "fix".into(),
                    target: "main".into(),
                    title: "test".into(),
                    message: text.into(),
                },
            ] {
                let review = Review {
                    provider,
                    project: "owner/repo".into(),
                    request,
                };
                let cmd = review.command().unwrap();
                let args = cmd
                    .get_args()
                    .map(|s| s.to_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(
                    cmd.get_program(),
                    if provider == Provider::GitHub {
                        "gh"
                    } else {
                        "glab"
                    }
                );
                if provider == Provider::GitLab && matches!(review.request, Request::Checks(_)) {
                    assert_eq!(
                        args,
                        ["api", "projects/owner%2Frepo/merge_requests/27/pipelines"]
                    );
                } else {
                    assert!(args.ends_with(&["--repo", "owner/repo"]));
                }
                if matches!(
                    review.request,
                    Request::Comment(..) | Request::Create { .. }
                ) {
                    assert!(args.contains(&text));
                }
                match review.request {
                    Request::Incoming | Request::Outgoing => {
                        let flag = if review.request == Request::Incoming {
                            "--assignee"
                        } else {
                            "--author"
                        };
                        if provider == Provider::GitHub {
                            assert_eq!(&args[1..4], ["list", flag, "@me"]);
                        } else {
                            assert_eq!(args[1], "list");
                            assert_eq!(args[2], format!("{flag}=@me"));
                        }
                    }
                    Request::Diff(_) => assert_eq!(&args[1..3], ["diff", "27"]),
                    _ => {}
                }
                assert!(!args.contains(&"--push"));
            }
        }
    }
    #[test]
    fn invalid_or_ambiguous_destinations_are_rejected() {
        for project in ["", "--help", "../repo", "a/b/c", "https://example.com/a"] {
            assert!(
                Review {
                    provider: Provider::GitHub,
                    project: project.into(),
                    request: Request::List
                }
                .command()
                .is_err()
            );
        }
    }
}
