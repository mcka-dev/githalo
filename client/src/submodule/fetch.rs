//! Fetch registered submodule objects after the parent's porcelain fetch.

use super::{Module, check_path, read};
use crate::{git, tr};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FetchMode {
    No,
    Yes,
    OnDemand,
}

pub(crate) struct FetchPlan {
    mode: FetchMode,
    modules: Vec<Module>,
    before: Vec<u8>,
    tips: BTreeSet<String>,
}

impl FetchPlan {
    pub(crate) fn prepare(root: &Path, mode: FetchMode) -> Result<Option<Self>, String> {
        if mode == FetchMode::No {
            return Ok(None);
        }
        let modules = populated(root)?;
        if modules.is_empty() {
            return Ok(None);
        }
        let before = git::checked(
            git::read_command(root).args(["for-each-ref", "--format=%(objectname)"]),
            tr!(SUBMODULE_FAILED),
        )?;
        Ok(Some(Self {
            mode,
            modules,
            before,
            tips: BTreeSet::new(),
        }))
    }

    pub(crate) fn record_tip(&mut self, oid: String) {
        self.tips.insert(oid);
    }

    pub(crate) fn fetch(self, root: &Path, silent: bool) -> Vec<String> {
        match self.fetch_checked(root, silent) {
            Ok(warnings) => warnings,
            Err(error) => vec![git::redact_urls_in_text(&error)],
        }
    }

    fn fetch_checked(self, root: &Path, silent: bool) -> Result<Vec<String>, String> {
        if populated(root)? != self.modules {
            return Err(tr!(SUBMODULE_STALE).into());
        }
        let required = self.required_commits(root)?;
        let mut warnings = Vec::new();
        for module in self.modules {
            let commits = required.get(module.path.as_bytes());
            if self.mode == FetchMode::OnDemand && commits.is_none() {
                continue;
            }
            if let Err(error) = fetch_module(root, &module, self.mode, commits, silent) {
                warnings.push(format!(
                    "{}\n{}",
                    module.path,
                    git::redact_urls_in_text(&error)
                ));
            }
        }
        Ok(warnings)
    }

    fn required_commits(&self, root: &Path) -> Result<BTreeMap<Vec<u8>, BTreeSet<String>>, String> {
        let mut required = BTreeMap::new();
        if self.tips.is_empty() {
            return Ok(required);
        }
        let task = tr!(SUBMODULE_FAILED);
        let mut queries = Vec::new();
        for oid in &self.tips {
            queries.extend_from_slice(oid.as_bytes());
            queries.extend_from_slice(b"^{commit}\n");
        }
        let after = git::checked_with_input(
            git::read_command(root).args(["cat-file", "--batch-check=%(objectname)"]),
            &queries,
            task,
        )?;
        let commits: BTreeSet<_> = after
            .split(|&byte| byte == b'\n')
            .filter(|oid| git::is_oid(oid))
            .collect();
        if commits.is_empty() {
            return Ok(required);
        }

        // Inspect new history and also the current tips to retry a child fetch
        // after its parent's refs have already advanced.
        let mut revisions = Vec::new();
        let mut tree_queries = Vec::new();
        for oid in commits {
            revisions.extend_from_slice(oid);
            revisions.push(b'\n');
            tree_queries.extend_from_slice(oid);
            tree_queries.extend_from_slice(b"^{tree}\n");
        }
        for oid in self
            .before
            .split(|&byte| byte == b'\n')
            .filter(|oid| git::is_oid(oid))
        {
            revisions.push(b'^');
            revisions.extend_from_slice(oid);
            revisions.push(b'\n');
        }

        let empty = git::checked_with_input(
            git::read_command(root).args(["hash-object", "-t", "tree", "--stdin"]),
            b"",
            task,
        )?;
        let empty = git::line_content(&empty)?;
        let trees = git::checked_with_input(
            git::read_command(root).args(["cat-file", "--batch-check=%(objectname)"]),
            &tree_queries,
            task,
        )?;
        let mut pairs = Vec::new();
        for tree in trees
            .split(|&byte| byte == b'\n')
            .filter(|oid| git::is_oid(oid))
        {
            pairs.extend_from_slice(empty);
            pairs.push(b' ');
            pairs.extend_from_slice(tree);
            pairs.push(b'\n');
        }

        // Bounded path batches preserve literal pathspecs on Windows.
        for batch in self.modules.chunks(32) {
            let paths = batch.iter().map(|module| &module.path);
            let mut log = git::read_command(root);
            log.args([
                "log",
                "--stdin",
                "--format=",
                "--no-notes",
                "--no-show-signature",
                "--no-follow",
                "--full-history",
                "--diff-merges=separate",
                "--root",
                "--raw",
                "-r",
                "-z",
                "--no-abbrev",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--diff-filter=AMT",
                "--",
            ])
            .args(paths.clone());
            collect_gitlinks(
                &git::checked_with_input(&mut log, &revisions, task)?,
                &mut required,
            )?;
            if !pairs.is_empty() {
                let mut diff = git::read_command(root);
                diff.args([
                    "diff-tree",
                    "--stdin",
                    "--no-commit-id",
                    "--raw",
                    "-r",
                    "-z",
                    "--no-abbrev",
                    "--no-renames",
                    "--",
                ])
                .args(paths);
                collect_gitlinks(
                    &git::checked_with_input(&mut diff, &pairs, task)?,
                    &mut required,
                )?;
            }
        }
        Ok(required)
    }
}

fn populated(root: &Path) -> Result<Vec<Module>, String> {
    Ok(read(root)?
        .into_iter()
        .filter(|module| module.populated && !module.inactive)
        .collect())
}

fn collect_gitlinks(
    raw: &[u8],
    required: &mut BTreeMap<Vec<u8>, BTreeSet<String>>,
) -> Result<(), String> {
    let mut fields = raw.split(|&byte| byte == 0);
    while let Some(header) = fields.next() {
        // diff-tree --stdin prefixes each tree pair with its object IDs.
        let Some(modes) = header
            .rsplit(|&byte| byte == b'\n')
            .next()
            .and_then(|line| line.strip_prefix(b":"))
        else {
            continue;
        };
        let path = fields.next().ok_or_else(|| tr!(SUBMODULE_INVALID))?;
        let mut parts = modes.split(|&byte| byte == b' ');
        if parts.nth(1) != Some(b"160000") {
            continue;
        }
        let oid = git::object_id(parts.nth(1).ok_or_else(|| tr!(SUBMODULE_INVALID))?)?;
        required.entry(path.to_vec()).or_default().insert(oid);
    }
    Ok(())
}

fn fetch_module(
    root: &Path,
    module: &Module,
    mode: FetchMode,
    required: Option<&BTreeSet<String>>,
    silent: bool,
) -> Result<(), String> {
    if !check_path(root, &module.path)? {
        return Err(tr!(SUBMODULE_STALE).into());
    }
    let path = root.join(&module.path);
    let identity = git::worktree_identity(&path)?;
    let check = || -> Result<Vec<&str>, String> {
        let Some(required) = required else {
            return Ok(Vec::new());
        };
        let mut query = String::new();
        for oid in required {
            query.push_str(oid);
            query.push_str("^{commit}\n");
        }
        let result = git::checked_with_input(
            git::worktree_command(&path, &identity.git_dir)
                .args(["cat-file", "--batch-check=%(objecttype)"]),
            query.as_bytes(),
            tr!(SUBMODULE_FAILED),
        )?;
        let mut lines = result.split(|&byte| byte == b'\n');
        let mut missing = Vec::new();
        for oid in required {
            let line = lines.next().ok_or_else(|| tr!(SUBMODULE_INVALID))?;
            if line != b"commit" {
                missing.push(oid.as_str());
            }
        }
        Ok(missing)
    };
    if mode == FetchMode::OnDemand && check()?.is_empty() {
        return Ok(());
    }
    let fetch = |remote: Option<&OsStr>, commits: &[&str]| -> Result<(), String> {
        if !check_path(root, &module.path)? || git::worktree_identity(&path)? != identity {
            return Err(tr!(SUBMODULE_STALE).into());
        }
        let mut cmd = git::worktree_command(&path, &identity.git_dir);
        if silent {
            git::silent_fetch(&mut cmd);
        }
        cmd.env("GIT_PROTOCOL_FROM_USER", "0").args([
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=30",
            "fetch",
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            if mode == FetchMode::Yes && commits.is_empty() {
                "--recurse-submodules=yes"
            } else {
                "--recurse-submodules=on-demand"
            },
        ]);
        if let Some(remote) = remote {
            cmd.args(["--refmap=", "--"]).arg(remote).args(commits);
        }
        git::checked(&mut cmd, tr!(SUBMODULE_FAILED)).map(drop)
    };
    fetch(None, &[])?;
    let missing = check()?;
    if !missing.is_empty() {
        // Match Git's fallback for gitlinks outside configured fetch refspecs.
        for batch in missing.chunks(32) {
            fetch(Some(OsStr::new("origin")), batch)?;
        }
        if !check()?.is_empty() {
            return Err(tr!(SUBMODULE_FAILED).into());
        }
    }
    Ok(())
}
