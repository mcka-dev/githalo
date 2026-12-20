use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Flow {
    pub production: String,
    pub development: String,
    pub prefixes: [String; 3],
    pub tag_prefix: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Initialize,
    Start(usize),
    Finish,
}

impl Flow {
    pub fn read(snapshot: &BranchSnapshot) -> Result<Self, String> {
        let value = |key: &str, fallback: &str| {
            crate::git::config_values(&snapshot.worktree().root, OsStr::new(key))?
                .pop()
                .map_or_else(
                    || Ok(fallback.to_owned()),
                    |s| {
                        s.into_string()
                            .map_err(|_| tr!(LOCAL_FLOW_CONFIG).to_owned())
                    },
                )
        };
        let default = if snapshot.branches.iter().any(|b| b.name == "main") {
            "main"
        } else {
            "master"
        };
        let flow = Self {
            production: value("gitflow.branch.master", default)?,
            development: value("gitflow.branch.develop", "develop")?,
            prefixes: [
                value("gitflow.prefix.feature", "feature/")?,
                value("gitflow.prefix.release", "release/")?,
                value("gitflow.prefix.hotfix", "hotfix/")?,
            ],
            tag_prefix: value("gitflow.prefix.versiontag", "")?,
        };
        if flow.production == flow.development
            || flow.prefixes.iter().enumerate().any(|(i, p)| {
                p.is_empty()
                    || flow
                        .prefixes
                        .iter()
                        .enumerate()
                        .any(|(j, q)| i != j && p.starts_with(q))
            })
        {
            return Err(tr!(LOCAL_FLOW_CONFIG).into());
        }
        Ok(flow)
    }

    pub fn source<'a>(&self, snapshot: &'a BranchSnapshot) -> Option<(usize, &'a str)> {
        let name = snapshot
            .branch_ref()?
            .to_str()?
            .strip_prefix("refs/heads/")?;
        if name == self.production || name == self.development {
            return None;
        }
        self.prefixes.iter().enumerate().find_map(|(i, p)| {
            Some((i, name.strip_prefix(p)?.trim())).filter(|(_, s)| !s.is_empty())
        })
    }

    pub fn base(&self, kind: usize) -> &str {
        if kind == 2 {
            &self.production
        } else {
            &self.development
        }
    }

    pub(crate) fn run(
        &self,
        snapshot: &BranchSnapshot,
        step: Step,
        name: &str,
    ) -> Result<(), String> {
        let state = &snapshot.state;
        state.verify()?;
        if Self::read(snapshot)? != *self {
            return Err(STALE.get().into());
        }
        let branch = |name: &str| {
            let b = snapshot
                .branches
                .iter()
                .find(|b| b.name == OsStr::new(name))
                .ok_or(tr!(LOCAL_FLOW_CONFIG))?;
            if exact_ref_oid(state, &b.reference)? != b.oid {
                return Err(STALE.get().to_owned());
            }
            Ok(b)
        };
        let clean = checked(
            state
                .command()
                .args(["status", "--porcelain", "--untracked-files=normal"]),
            tr!(LOCAL_FLOW_CLEAN),
        )?;
        if !clean.is_empty()
            || [
                "MERGE_HEAD",
                "CHERRY_PICK_HEAD",
                "REVERT_HEAD",
                "rebase-merge",
                "rebase-apply",
                "sequencer",
                "BISECT_START",
            ]
            .iter()
            .any(|marker| {
                state
                    .identity
                    .git_dir
                    .join(marker)
                    .try_exists()
                    .unwrap_or(true)
            })
        {
            return Err(tr!(LOCAL_FLOW_CLEAN).into());
        }
        match step {
            Step::Initialize => create_branch(
                snapshot,
                &self.development,
                Some(&branch(&self.production)?.oid),
                true,
            ),
            Step::Start(i) => {
                let prefix = self
                    .prefixes
                    .get(i)
                    .filter(|_| !name.is_empty())
                    .ok_or(tr!(COMMON_INVALID_BRANCH_NAME))?;
                let new_name = format!("{prefix}{name}");
                if new_name == self.development || new_name == self.production {
                    return Err(tr!(LOCAL_FLOW_CONFIG).into());
                }
                create_branch(snapshot, &new_name, Some(&branch(self.base(i))?.oid), true)
            }
            Step::Finish => {
                let (i, version) = self.source(snapshot).ok_or(tr!(LOCAL_FLOW_CONFIG))?;
                let develop = branch(&self.development)?;
                let oid = snapshot
                    .head_oid()
                    .ok_or(tr!(BRANCH_WORKTREE_HAS_NO_COMMITS))?;
                if develop.worktree_path.is_some() {
                    return Err(tr!(LOCAL_FLOW_OCCUPIED).into());
                }
                if i == 0 {
                    return merge(snapshot, develop, oid).map(|_| ());
                }
                let production = branch(&self.production)?;
                if production.worktree_path.is_some() {
                    return Err(tr!(LOCAL_FLOW_OCCUPIED).into());
                }
                let tag = format!("{}{version}", self.tag_prefix);
                let reference = format!("refs/tags/{tag}");
                checked(
                    state.command().args(["check-ref-format", &reference]),
                    tr!(LOCAL_FLOW_TAG),
                )?;
                if tag.starts_with('-')
                    || ref_exists(&snapshot.worktree().root, OsStr::new(&reference))?
                {
                    return Err(tr!(LOCAL_FLOW_TAG).into());
                }
                let message = crate::git::tag_message(&snapshot.worktree().root, &tag, None)?;
                let merged = merge(snapshot, production, oid)?;
                let mut command = state.command();
                command.arg("tag");
                if let Some(message) = message {
                    command.args(["-m", message]);
                }
                checked(
                    command.args(["--", &tag, &merged]),
                    tr!(LOCAL_FLOW_TAG_FAILED),
                )?;
                let next = read_branches(snapshot.worktree())?;
                if next.state.identity != state.identity
                    || next.head_oid() != Some(&merged)
                    || next.branch_ref() != Some(&production.reference)
                {
                    return Err(STALE.get().into());
                }
                branch(&self.development)?;
                merge(&next, develop, &merged).map(|_| ())
            }
        }
    }
}

fn merge(snapshot: &BranchSnapshot, into: &LocalBranch, oid: &str) -> Result<String, String> {
    switch_branch(snapshot, &into.reference)?;
    let state = snapshot.state.reread()?;
    if state.branch_ref.as_ref() != Some(&into.reference)
        || state.head_oid.as_ref() != Some(&into.oid)
    {
        return Err(STALE.get().into());
    }
    checked(
        state
            .command()
            .args(["merge", "--no-ff", "--no-edit", "--no-autostash", oid]),
        tr!(LOCAL_FLOW_MERGE),
    )?;
    let result = state.reread()?;
    if result.branch_ref != state.branch_ref {
        return Err(STALE.get().into());
    }
    result.head_oid.ok_or_else(|| STALE.get().into())
}
