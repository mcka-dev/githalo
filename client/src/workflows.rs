//! Operations launched from the recovery, history and reviews dialog.
use crate::{
    git::{self, checked, is_oid},
    merge_ops, stash, tr,
    worktree::WorktreeTarget,
};
use std::{ffi::OsStr, num::NonZeroU32, process::Command};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Recovery,
    Bisect,
    Fetch,
    Reviews,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    Configured,
    Set(NonZeroU32),
    Deepen(NonZeroU32),
    Full,
}

#[derive(Clone, Debug)]
pub enum Operation {
    Restore(String),
    Recover {
        oid: String,
        branch: String,
    },
    Start(String),
    Try(String),
    Good,
    Bad,
    Skip,
    Reset,
    Fetch {
        remote: String,
        branches: Vec<String>,
        depth: Depth,
    },
}

#[derive(Clone, Debug)]
pub struct Preview {
    pub offset: usize,
    pub more: bool,
    pub target: WorktreeTarget,
    pub page: Page,
    pub head: String,
    pub saves: Vec<stash::PendingSave>,
    pub rows: Vec<(String, String)>,
    pub active: bool,
    pub found: Option<String>,
    pub available: Option<(String, Vec<String>)>,
    identity: git::WorktreeIdentity,
    bisect_log: Vec<u8>,
}

fn read(cmd: &mut Command, args: &[&str]) -> Result<String, String> {
    Ok(
        String::from_utf8_lossy(&checked(cmd.args(args), tr!(TOOLS_FAILED))?)
            .trim_end()
            .to_owned(),
    )
}
fn invalid() -> String {
    tr!(TOOLS_INVALID).into()
}

impl Preview {
    fn command(&self) -> Command {
        git::worktree_command(&self.target.root, &self.identity.git_dir)
    }
    fn bisect_log(&self) -> Result<Vec<u8>, String> {
        match std::fs::read(self.identity.git_dir.join("BISECT_LOG")) {
            Ok(log) => Ok(log),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn load(target: WorktreeTarget, page: Page) -> Result<Self, String> {
        Self::page_at(target, page, 0)
    }
    pub fn page_at(target: WorktreeTarget, page: Page, offset: usize) -> Result<Self, String> {
        let skip = format!("--skip={offset}");
        let identity = git::worktree_identity(&target.root)?;
        let mut state = Self {
            offset,
            more: false,
            identity,
            target,
            page,
            head: String::new(),
            saves: vec![],
            rows: vec![],
            active: false,
            found: None,
            available: None,
            bisect_log: vec![],
        };
        if page == Page::Fetch {
            for remote in crate::repo_admin::list_remotes(&state.target)? {
                state.rows.push((remote.name, String::new()));
            }
            return Ok(state);
        }
        state.head = read(&mut state.command(), &["rev-parse", "--verify", "HEAD"])?;
        let lines = match page {
            Page::Recovery => {
                state.saves = stash::pending_saves(&state.target)?;
                read(
                    &mut state.command(),
                    &[
                        "reflog",
                        "show",
                        "--all",
                        "--max-count=501",
                        &skip,
                        "--format=%H %gd · %gs",
                    ],
                )?
            }
            Page::Bisect => {
                state.bisect_log = state.bisect_log()?;
                state.active = !state.bisect_log.is_empty();
                if state.active {
                    let refs = read(
                        &mut state.command(),
                        &["for-each-ref", "--format=%(refname)", "refs/bisect/"],
                    )?;
                    if refs.lines().any(|r| r == "refs/bisect/bad")
                        && refs.lines().any(|r| r.starts_with("refs/bisect/good-"))
                    {
                        let count = read(
                            &mut state.command(),
                            &[
                                "rev-list",
                                "--count",
                                "refs/bisect/bad",
                                "--not",
                                "--glob=refs/bisect/good-*",
                            ],
                        )?;
                        if count == "1" {
                            state.found = Some(read(
                                &mut state.command(),
                                &["show", "-s", "--format=%H %an · %s", "refs/bisect/bad"],
                            )?);
                        }
                    }
                }
                read(
                    &mut state.command(),
                    &[
                        "log",
                        "-501",
                        &skip,
                        "--format=%H %an · %s",
                        if state.active {
                            "refs/bisect/bad"
                        } else {
                            "HEAD"
                        },
                    ],
                )?
            }
            _ => return Err(invalid()),
        };
        state.rows = lines
            .lines()
            .filter_map(|line| {
                let (oid, text) = line.split_once(' ')?;
                is_oid(oid.as_bytes()).then(|| (oid.into(), text.into()))
            })
            .collect();
        state.more = state.rows.len() > 500;
        state.rows.truncate(500);
        Ok(state)
    }

    pub fn execute(&self, op: Operation) -> Result<String, String> {
        if self.identity != git::worktree_identity(&self.target.root)? {
            return Err(invalid());
        }
        if let Operation::Fetch {
            remote,
            branches,
            depth,
        } = op
        {
            return self.fetch(&remote, &branches, depth);
        }
        if self.head != read(&mut self.command(), &["rev-parse", "--verify", "HEAD"])? {
            return Err(invalid());
        }
        let selected = |oid: &str| self.rows.iter().any(|(id, _)| id == oid);
        match op {
            Operation::Restore(oid) if self.saves.iter().any(|e| e.oid == oid) => {
                stash::restore_pending(&self.target, &oid)?
            }
            Operation::Recover { oid, branch } if self.page == Page::Recovery && selected(&oid) => {
                self.check_branch(&branch)?;
                read(
                    &mut self.command(),
                    &["branch", "--no-track", "--", &branch, &oid],
                )?;
            }
            op if self.page == Page::Bisect => {
                merge_ops::ensure_idle(&self.target)?;
                if self.bisect_log()? != self.bisect_log {
                    return Err(invalid());
                }
                if !read(
                    &mut self.command(),
                    &["status", "--porcelain", "--untracked-files=normal"],
                )?
                .is_empty()
                {
                    return Err(tr!(TOOLS_CLEAN).into());
                }
                let mut cmd = self.command();
                cmd.env("LC_ALL", "C")
                    .args(["-c", "submodule.recurse=false"]);
                let result = match op {
                    Operation::Start(oid) if !self.active && selected(&oid) && oid != self.head => {
                        read(&mut cmd, &["bisect", "start", &self.head, &oid, "--"])?
                    }
                    Operation::Try(oid)
                        if self.active
                            && (selected(&oid)
                                || self
                                    .found
                                    .as_ref()
                                    .and_then(|s| s.split_whitespace().next())
                                    == Some(&oid.as_str())) =>
                    {
                        read(&mut cmd, &["checkout", "--detach", &oid])?
                    }
                    Operation::Good if self.active => read(&mut cmd, &["bisect", "good"])?,
                    Operation::Bad if self.active => read(&mut cmd, &["bisect", "bad"])?,
                    Operation::Skip if self.active => read(&mut cmd, &["bisect", "skip"])?,
                    Operation::Reset if self.active => read(&mut cmd, &["bisect", "reset"])?,
                    _ => return Err(invalid()),
                };
                if !result.is_empty() {
                    return Ok(result);
                }
            }
            _ => return Err(invalid()),
        }
        Ok(tr!(TOOLS_DONE).into())
    }

    fn check_branch(&self, name: &str) -> Result<(), String> {
        if name.starts_with('-') || name == "HEAD" {
            return Err(invalid());
        }
        read(
            &mut self.command(),
            &["check-ref-format", &format!("refs/heads/{name}")],
        )?;
        Ok(())
    }

    pub fn discover_branches(&self, remote: &str) -> Result<Self, String> {
        let mut cmd = self.remote_command(remote)?;
        let advertised = read(&mut cmd, &["ls-remote", "--heads", "--", remote])
            .map_err(|e| git::redact_urls_in_text(&e))?;
        let local = read(
            &mut self.command(),
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("refs/remotes/{remote}/"),
            ],
        )?;
        let prefix = format!("refs/remotes/{remote}/");
        let known = local
            .lines()
            .filter_map(|line| line.strip_prefix(&prefix))
            .collect::<std::collections::BTreeSet<_>>();
        let mut state = self.clone();
        let branches = advertised
            .lines()
            .filter_map(|line| line.split_once('\t')?.1.strip_prefix("refs/heads/"))
            .filter(|branch| !known.contains(branch))
            .map(str::to_owned)
            .collect();
        state.available = Some((remote.to_owned(), branches));
        Ok(state)
    }

    fn remote_command(&self, remote: &str) -> Result<Command, String> {
        if self.page != Page::Fetch
            || self.identity != git::worktree_identity(&self.target.root)?
            || !self.rows.iter().any(|(name, _)| name == remote)
            || remote.starts_with('-')
            || remote.is_empty()
        {
            return Err(invalid());
        }
        git::worktree_command_for_remote(
            &self.target.root,
            &self.identity.git_dir,
            OsStr::new(remote),
        )
    }

    fn fetch(&self, remote: &str, branches: &[String], depth: Depth) -> Result<String, String> {
        let mut cmd = self.remote_command(remote)?;
        let branches = branches.iter().collect::<std::collections::BTreeSet<_>>();
        cmd.args(["fetch", "--atomic"]);
        match depth {
            Depth::Configured => {}
            Depth::Set(n) => {
                cmd.arg(format!("--depth={n}"));
            }
            Depth::Deepen(n) => {
                cmd.arg(format!("--deepen={n}"));
            }
            Depth::Full => {
                if read(
                    &mut self.command(),
                    &["rev-parse", "--is-shallow-repository"],
                )? == "true"
                {
                    cmd.arg("--unshallow");
                }
            }
        }
        cmd.arg("--").arg(remote);
        for &branch in &branches {
            self.check_branch(branch)?;
            cmd.arg(format!(
                "refs/heads/{branch}:refs/remotes/{remote}/{branch}"
            ));
        }
        checked(&mut cmd, tr!(TOOLS_FAILED)).map_err(|e| git::redact_urls_in_text(&e))?;
        let specs = read(
            &mut self.command(),
            &["config", "--get-all", &format!("remote.{remote}.fetch")],
        )
        .unwrap_or_default();
        for branch in branches {
            if !["*", branch].iter().any(|b| {
                specs.lines().any(|line| {
                    line.trim_start_matches('+')
                        == format!("refs/heads/{b}:refs/remotes/{remote}/{b}")
                })
            }) {
                read(
                    &mut self.command(),
                    &["remote", "set-branches", "--add", remote, branch],
                )?;
            }
        }
        Ok(tr!(TOOLS_DONE).into())
    }
}
