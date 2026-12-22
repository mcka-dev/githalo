//! Explicit Git branch mutations and previews for single-ref Pull and Push.

use crate::i18n::LocalizedText;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::{Command, Output};

use crate::git::{
    WorktreeIdentity, checked, commit_oid, failure, is_oid, line_content, object_id, os_string,
    read_command, ref_exists, run, split_at_byte, worktree_identity,
};
use crate::worktree::WorktreeTarget;

mod checkout;
pub use checkout::{BlockedCheckout, CheckoutChoice};
pub(crate) use checkout::{Checkout, CheckoutResult};
pub mod flow;
pub mod lfs;
mod remote;

pub use remote::{
    PullStrategy, PushOptions, RemoteFailure, RemoteOperation, RemoteOutcome, RemotePreview,
    RemoteProgress, SyncOrder, preview_pull, preview_pull_branch, preview_push,
    preview_push_branch, preview_push_to, preview_sync, run_remote, run_remote_with_options,
    run_remote_with_progress,
};

const HEADS: &[u8] = b"refs/heads/";
const REMOTES: &[u8] = b"refs/remotes/";
const TAGS: &[u8] = b"refs/tags/";
const STALE: LocalizedText = msg::BRANCH_WORKTREE_BRANCH_OR_OPERATION_TARGET_CHANGED_REFRESH;

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorktreeState {
    target: WorktreeTarget,
    identity: WorktreeIdentity,
    branch_ref: Option<OsString>,
    head_oid: Option<String>,
}

impl WorktreeState {
    fn read(target: &WorktreeTarget) -> Result<Self, String> {
        let root = &target.root;
        let identity = worktree_identity(root)?;
        let head = run(read_command(root).args(["symbolic-ref", "--quiet", "HEAD"]))?;
        let branch_ref = match head.status.code() {
            Some(0) => {
                let name = line_content(&head.stdout)?;
                if !name.starts_with(HEADS) {
                    return Err(tr!(BRANCH_HEAD_DOES_NOT_POINT_LOCAL_BRANCH).into());
                }
                Some(os_string(name)?)
            }
            Some(1) => None,
            _ => return Err(failure(tr!(COMMON_FAILED_READ_HEAD), &head)),
        };
        let head_oid = match branch_ref.as_deref() {
            Some(reference) if !ref_exists(root, reference)? => None,
            Some(reference) => Some(commit_oid(root, reference)?),
            None => Some(commit_oid(root, OsStr::new("HEAD"))?),
        };
        Ok(Self {
            target: target.clone(),
            identity,
            branch_ref,
            head_oid,
        })
    }

    fn verify(&self) -> Result<(), String> {
        if self.reread()? != *self {
            return Err(STALE.get().into());
        }
        Ok(())
    }

    fn reread(&self) -> Result<Self, String> {
        let current = Self::read(&self.target)?;
        if current.identity != self.identity {
            return Err(STALE.get().into());
        }
        Ok(current)
    }

    fn command(&self) -> Command {
        crate::git::worktree_command(&self.target.root, &self.identity.git_dir)
    }

    fn remote_command(&self, remote: &OsStr) -> Result<Command, String> {
        crate::git::worktree_command_for_remote(&self.target.root, &self.identity.git_dir, remote)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalBranch {
    pub name: OsString,
    pub reference: OsString,
    pub oid: String,
    pub upstream: Option<OsString>,
    // The fetch refspec can rename the server branch or even the remote prefix.
    upstream_source: Option<(String, String)>,
    pub ahead: usize,
    pub behind: usize,
    pub upstream_gone: bool,
    pub worktree_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteBranch {
    /// Full short name including remote prefix, e.g. `origin/main`.
    pub name: String,
    /// Remote name, e.g. `origin`.
    pub remote: String,
    /// Branch name on the remote without remote prefix, e.g. `main` or `fix/foo`.
    pub short_name: String,
    /// Full reference name, e.g. `refs/remotes/origin/main`.
    pub reference: OsString,
    pub oid: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DeleteScope {
    #[default]
    Local,
    LocalAndTracking,
    LocalAndRemote,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrackedBranch<'a> {
    pub tracking: &'a RemoteBranch,
    pub remote: &'a str,
    pub branch: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagBranch {
    pub name: String,
    pub reference: OsString,
    pub oid: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchSnapshot {
    state: WorktreeState,
    branches: Vec<LocalBranch>,
    remotes: Vec<String>,
    remote_branches: Vec<RemoteBranch>,
    tags: Vec<TagBranch>,
    pub pull_strategy: Option<PullStrategy>,
    pub submodules: Result<Vec<crate::submodule::Module>, String>,
    pub tag_groups:
        std::sync::Arc<std::collections::BTreeMap<String, crate::repository_settings::TagDisplay>>,
}

impl BranchSnapshot {
    pub(crate) fn verify_checkout(&self) -> Result<(), String> {
        self.state.verify()
    }

    /// A dialog may outlive a refresh. New Branch depends only on the checkout.
    /// Other commands also need the selected ref to still identify the same target.
    pub(crate) fn matches_action_target(&self, shown: &Self, reference: Option<&OsStr>) -> bool {
        if std::ptr::eq(self, shown) {
            return true;
        }
        if self.state != shown.state {
            return false;
        }
        let Some(reference) = reference else {
            return true;
        };
        if let Some(old) = shown.branches.iter().find(|b| b.reference == reference) {
            return self.branches.iter().any(|b| {
                b.reference == reference
                    && b.oid == old.oid
                    && b.worktree_path == old.worktree_path
                    && b.upstream == old.upstream
                    && b.upstream_source == old.upstream_source
                    && b.upstream_gone == old.upstream_gone
            });
        }
        shown
            .remote_branches
            .iter()
            .find(|b| b.reference == reference)
            .is_some_and(|old| self.remote_branches.contains(old))
    }

    pub fn worktree(&self) -> &WorktreeTarget {
        &self.state.target
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.state.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.state.head_oid.as_deref()
    }

    pub fn branches(&self) -> &[LocalBranch] {
        &self.branches
    }

    pub fn remotes(&self) -> &[String] {
        &self.remotes
    }

    pub fn push_destination<'a>(&self, destination: &'a str) -> Option<(&'a str, &'a str)> {
        let (remote, branch) = split_remote_branch(destination, &self.remotes)?;
        (self.remotes.iter().any(|r| r == remote) && !branch.is_empty()).then_some((remote, branch))
    }

    pub fn fast_forward_target(&self, branch: &LocalBranch) -> Option<&str> {
        if self.branch_ref() == Some(&branch.reference)
            || branch.worktree_path.is_some()
            || branch.upstream_gone
            || branch.ahead != 0
            || branch.behind == 0
        {
            return None;
        }
        let upstream = branch.upstream.as_ref()?;
        self.remote_branches
            .iter()
            .find(|b| &b.reference == upstream)
            .map(|b| b.oid.as_str())
            .or_else(|| {
                self.branches
                    .iter()
                    .find(|b| &b.reference == upstream)
                    .map(|b| b.oid.as_str())
            })
    }

    pub fn tracked_branch(&self, reference: &OsStr) -> Option<TrackedBranch<'_>> {
        let local = self.branches.iter().find(|b| b.reference == reference)?;
        let upstream = local.upstream.as_ref()?;
        let (remote, branch) = local.upstream_source.as_ref()?;
        let tracking = self
            .remote_branches
            .iter()
            .find(|b| &b.reference == upstream)?;
        if local.upstream_gone
            || !self.remotes.contains(remote)
            || tracking.reference.to_str().is_none()
        {
            return None;
        }
        Some(TrackedBranch {
            tracking,
            remote,
            branch,
        })
    }

    pub fn remote_branches(&self) -> &[RemoteBranch] {
        &self.remote_branches
    }

    pub fn submodule_at(&self, path: &std::path::Path) -> Option<&crate::submodule::Module> {
        let modules = self.submodules.as_ref().ok()?;
        let i = modules
            .binary_search_by(|m| std::path::Path::new(&m.path).cmp(path))
            .ok()?;
        modules.get(i)
    }

    pub fn tags(&self) -> &[TagBranch] {
        &self.tags
    }
}

pub fn read_branches(target: &WorktreeTarget) -> Result<BranchSnapshot, String> {
    let state = WorktreeState::read(target)?;
    let remotes = configured_remotes(&state);
    let output = checked(
        state.command().env("LC_ALL", "C").args([
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(symref)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream:track,nobracket)%00%(worktreepath)%00",
            "--",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ]),
        tr!(BRANCH_FAILED_READ_BRANCHES_TAGS),
    )?;
    // Git appends a newline even with a NUL-delimited format. A worktree path
    // can itself contain newlines, so consume the separator after the fields.
    let mut remaining = output.as_slice();
    let mut branches = Vec::new();
    let mut remote_branches = Vec::new();
    let mut tags = Vec::new();
    while !remaining.is_empty() {
        let mut next = || {
            let (field, tail) = split_at_byte(remaining, 0)
                .ok_or(tr!(BRANCH_GIT_RETURNED_INCOMPLETE_BRANCH_RECORD))?;
            remaining = tail;
            Ok::<_, String>(field)
        };
        let reference = next()?;
        let oid_raw = next()?;
        let peeled_raw = next()?;
        let symref = next()?;
        let upstream = next()?;
        let upstream_remote = next()?;
        let upstream_ref = next()?;
        let upstream_track = next()?;
        let worktree_path = next()?;
        remaining = remaining
            .strip_prefix(b"\n")
            .or_else(|| remaining.strip_prefix(b"\r\n"))
            .ok_or(tr!(BRANCH_GIT_RETURNED_INCOMPLETE_BRANCH_RECORD))?;

        if !symref.is_empty() {
            continue;
        }

        if let Some(local_name) = reference.strip_prefix(HEADS) {
            let (ahead, behind, upstream_gone) = parse_upstream_track(upstream_track);
            branches.push(LocalBranch {
                name: os_string(local_name)?,
                reference: os_string(reference)?,
                oid: object_id(oid_raw)?,
                upstream: optional_os(upstream)?,
                upstream_source: match (
                    std::str::from_utf8(upstream_remote),
                    upstream_ref.strip_prefix(HEADS),
                ) {
                    (Ok(remote), Some(branch)) if !remote.is_empty() && remote != "." => {
                        std::str::from_utf8(branch)
                            .ok()
                            .map(|name| (remote.to_owned(), name.to_owned()))
                    }
                    _ => None,
                },
                ahead,
                behind,
                upstream_gone,
                worktree_path: optional_os(worktree_path)?
                    .map(PathBuf::from)
                    .map(|path| path.canonicalize().unwrap_or(path)),
            });
        } else if let Some(remote_tail) = reference.strip_prefix(REMOTES) {
            let full_short = String::from_utf8_lossy(remote_tail).into_owned();
            let Some((remote, short_name)) = split_remote_branch(&full_short, &remotes) else {
                continue;
            };
            // 仅排除 `<remote>/HEAD` 指针，不误伤名为 `feature/HEAD` 的真实分支。
            if short_name.is_empty() || short_name == "HEAD" {
                continue;
            }
            remote_branches.push(RemoteBranch {
                name: full_short.clone(),
                remote: remote.to_owned(),
                short_name: short_name.to_owned(),
                reference: os_string(reference)?,
                oid: object_id(oid_raw)?,
            });
        } else if let Some(tag_tail) = reference.strip_prefix(TAGS) {
            let target_oid = if is_oid(peeled_raw) {
                peeled_raw
            } else {
                oid_raw
            };
            if !is_oid(target_oid) {
                continue;
            }
            tags.push(TagBranch {
                name: String::from_utf8_lossy(tag_tail).into_owned(),
                reference: os_string(reference)?,
                oid: object_id(target_oid)?,
            });
        }
    }
    let preferences =
        crate::repository_settings::Values::for_branches(&target.root).unwrap_or_default();
    let mut tag_groups = std::collections::BTreeMap::new();
    if let Some(mut groups) = crate::repository_settings::TagGroups::new(&preferences) {
        for tag in &tags {
            if let Some(display) = groups.display(&tag.reference.to_string_lossy()) {
                tag_groups.insert(tag.name.clone(), display);
            }
        }
    }
    Ok(BranchSnapshot {
        pull_strategy: preferences.strategy(),
        submodules: crate::submodule::read(&target.root),
        tag_groups: std::sync::Arc::new(tag_groups),
        state,
        branches,
        remotes,
        remote_branches,
        tags,
    })
}

pub fn create_branch(
    snapshot: &BranchSnapshot,
    name: &str,
    start_oid: Option<&str>,
    checkout: bool,
) -> Result<(), String> {
    if name.is_empty() || name.starts_with('-') || name == "@" {
        return Err(tr!(COMMON_ENTER_VALID_NEW_BRANCH_NAME).into());
    }
    let state = &snapshot.state;
    state.verify()?;
    let checked_name = checked(
        state.command().args(["check-ref-format", "--branch", name]),
        tr!(COMMON_INVALID_BRANCH_NAME),
    )?;
    if line_content(&checked_name)? != name.as_bytes() || name == "@" {
        return Err(tr!(BRANCH_ENTER_NEW_BRANCH_NAME).into());
    }
    let start = start_oid
        .or(snapshot.head_oid())
        .ok_or(tr!(BRANCH_WORKTREE_HAS_NO_COMMITS))?;
    if !is_oid(start.as_bytes()) {
        return Err(tr!(BRANCH_STARTING_POINT_REQUIRES_FULL_COMMIT_ID).into());
    }
    let start = commit_oid(&state.target.root, OsStr::new(start))?;
    state.verify()?;
    let reference = OsString::from(format!("refs/heads/{name}"));
    let existed = ref_exists(&state.target.root, &reference)?;

    let mut command = state.command();
    if checkout {
        switch_command(&mut command).args(["--no-track", "--create", name, "--", &start]);
    } else {
        command.args(["branch", "--no-track", "--", name, &start]);
    }
    let output = run(&mut command)?;
    if output.status.success() {
        return Ok(());
    }
    if !existed
        && let Ok(current) = state.reread()
        && let Ok(oid) = exact_ref_oid(&current, &reference)
    {
        let action = if checkout && current.branch_ref.as_deref() == Some(reference.as_os_str()) {
            tr_format!(BranchCreatedSwitchedBranch, name, oid)
        } else {
            tr_format!(BranchAlreadyExists, name, oid)
        };
        return Err(tr_format!(
            BranchActionDiagnostic,
            action,
            value = operation_failure(tr!(BRANCH_GIT_SUBSEQUENTLY_REPORTED_ERROR), &output)
        ));
    }
    Err(operation_failure(tr!(BRANCH_FAILED_CREATE_BRANCH), &output))
}

pub fn switch_branch(snapshot: &BranchSnapshot, reference: &OsStr) -> Result<(), String> {
    let output = run(&mut local_switch(snapshot, reference)?)?;
    if output.status.success() {
        return Ok(());
    }
    Err(switch_failure(snapshot, reference, &output))
}

fn local_switch(snapshot: &BranchSnapshot, reference: &OsStr) -> Result<Command, String> {
    let branch = snapshot
        .branches
        .iter()
        .find(|branch| branch.reference == reference)
        .ok_or(tr!(BRANCH_SELECT_LOCAL_BRANCH_LIST))?;
    // These are valid file-based refs but have another meaning to `git switch`.
    if branch.name == "-" || branch.name == "@" {
        return Err(tr!(BRANCH_NAME_CONFLICTS_GIT_CHECKOUT_SHORTHAND).into());
    }
    let state = &snapshot.state;
    state.verify()?;
    if exact_ref_oid(state, reference)? != branch.oid {
        return Err(STALE.get().into());
    }
    let mut command = state.command();
    switch_command(&mut command).arg("--").arg(&branch.name);
    Ok(command)
}

fn switch_failure(snapshot: &BranchSnapshot, reference: &OsStr, output: &Output) -> String {
    if let Ok(current) = snapshot.state.reread()
        && current.branch_ref.as_deref() == Some(reference)
        && let Some(oid) = current.head_oid
    {
        return tr_format!(
            BranchSwitchDiagnostic,
            name = reference
                .to_string_lossy()
                .trim_start_matches("refs/heads/"),
            oid,
            value = operation_failure(
                tr!(BRANCH_GIT_REPORTED_ERROR_AFTER_SWITCHING_BRANCHES),
                output
            )
        );
    }
    operation_failure(tr!(BRANCH_FAILED_SWITCH_BRANCHES), output)
}

/// Create a local branch directly from an explicit commit OID on `target`.
pub fn create_branch_at_commit(
    target: &WorktreeTarget,
    name: &str,
    start_oid: &str,
    checkout: bool,
) -> Result<(), String> {
    let snapshot = read_branches(target)?;
    create_branch(&snapshot, name, Some(start_oid), checkout)
}

/// Rename a local branch after verifying the worktree and branch tip have not moved.
pub fn rename_branch(
    snapshot: &BranchSnapshot,
    reference: &OsStr,
    new_name: &str,
) -> Result<(), String> {
    let branch = snapshot
        .branches
        .iter()
        .find(|branch| branch.reference == reference)
        .ok_or(tr!(BRANCH_SELECT_LOCAL_BRANCH_LIST))?;
    let new_name = new_name.trim();
    if new_name.is_empty() || new_name == "@" || new_name == "-" {
        return Err(tr!(COMMON_ENTER_VALID_NEW_BRANCH_NAME).into());
    }
    let state = &snapshot.state;
    state.verify()?;
    if exact_ref_oid(state, reference)? != branch.oid {
        return Err(STALE.get().into());
    }
    let checked_name = checked(
        state
            .command()
            .args(["check-ref-format", "--branch", new_name]),
        tr!(COMMON_INVALID_BRANCH_NAME),
    )?;
    if line_content(&checked_name)? != new_name.as_bytes() {
        return Err(tr!(COMMON_ENTER_VALID_NEW_BRANCH_NAME).into());
    }
    let new_ref = OsString::from(format!("refs/heads/{new_name}"));
    if new_ref == branch.reference {
        return Err(tr!(BRANCH_NEW_BRANCH_NAME_MATCHES_CURRENT_NAME).into());
    }
    if ref_exists(&state.target.root, &new_ref)? {
        return Err(tr_format!(BranchAlreadyExistsNewName, new_name));
    }
    let output = run(state
        .command()
        .args(["branch", "-m", "--"])
        .arg(&branch.name)
        .arg(new_name))?;
    if !output.status.success() {
        return Err(operation_failure(tr!(BRANCH_FAILED_RENAME_BRANCH), &output));
    }
    Ok(())
}

/// Delete a local branch. Refuses checked-out branches (in this or any linked worktree).
pub fn delete_branch(
    snapshot: &BranchSnapshot,
    reference: &OsStr,
    force: bool,
) -> Result<(), String> {
    let branch = snapshot
        .branches
        .iter()
        .find(|branch| branch.reference == reference)
        .ok_or(tr!(BRANCH_SELECT_LOCAL_BRANCH_LIST))?;
    let state = &snapshot.state;
    state.verify()?;
    if state.branch_ref.as_deref() == Some(reference) {
        return Err(tr!(BRANCH_CANNOT_DELETE_CURRENTLY_CHECKED_OUT_BRANCH).into());
    }
    if let Some(path) = &branch.worktree_path {
        return Err(tr_format!(
            BranchCannotDeleteBranchWhileCheckedOutWorktree,
            path = crate::platform::path_text(path)
        ));
    }
    if exact_ref_oid(state, reference)? != branch.oid {
        return Err(STALE.get().into());
    }
    let flag = if force { "-D" } else { "-d" };
    let output = run(state
        .command()
        .args(["branch", flag, "--"])
        .arg(&branch.name))?;
    if !output.status.success() {
        return Err(operation_failure(
            if force {
                tr!(BRANCH_FAILED_FORCE_DELETE_BRANCH)
            } else {
                tr!(BRANCH_FAILED_DELETE_BRANCH_UNMERGED_REVIEW_CHANGES_BEFORE)
            },
            &output,
        ));
    }
    Ok(())
}

pub(crate) fn delete_branch_with_scope(
    snapshot: &BranchSnapshot,
    reference: &OsStr,
    force: bool,
    scope: DeleteScope,
) -> Result<(), String> {
    if scope == DeleteScope::Local {
        return delete_branch(snapshot, reference, force);
    }

    let selected = snapshot.tracked_branch(reference).ok_or(STALE.get())?;
    let tracking = selected.tracking;
    let state = &snapshot.state;
    let mut push = if scope == DeleteScope::LocalAndRemote {
        Some(remote::delete_command(
            state,
            OsStr::new(selected.remote),
            selected.branch,
            Some(tracking),
        )?)
    } else {
        None
    };

    // The local branch config is removed by git branch -d. Verify its mapping first.
    let origin = checked(
        state.command().args([
            "for-each-ref",
            "--format=%(refname)%00%(symref)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)",
            "--",
        ]).arg(reference),
        tr!(BRANCH_FAILED_READ_SELECTED_REFERENCE),
    )?;
    let mut fields = line_content(&origin)?.split(|&b| b == 0);
    if fields.next() != Some(reference.as_encoded_bytes())
        || fields.next() != Some(b"")
        || fields.next() != Some(tracking.reference.as_encoded_bytes())
        || fields.next() != Some(selected.remote.as_bytes())
        || fields.next().and_then(|r| r.strip_prefix(HEADS)) != Some(selected.branch.as_bytes())
        || fields.next().is_some()
    {
        return Err(STALE.get().into());
    }
    remote::direct_ref(state, &tracking.reference)?;
    if exact_ref_oid(state, &tracking.reference)? != tracking.oid {
        return Err(STALE.get().into());
    }
    let local = snapshot
        .branches
        .iter()
        .find(|b| b.reference == reference)
        .ok_or(STALE.get())?;

    // Keep the upstream available for Git's merge check. A rejected local delete
    // must not remove the tracking ref or send a push.
    delete_branch(snapshot, reference, force)?;
    if let Some(command) = &mut push {
        run_delete_remote(command).map_err(|reason| {
            tr_format!(
                BranchDeleteRemotePartial,
                name = local.name.to_string_lossy(),
                oid = local.oid,
                reason
            )
        })?;
    }

    // A successful named push normally prunes this ref. Never delete a newer fetch.
    let cleanup = || -> Result<(), String> {
        if push.is_some() && !ref_exists(&state.target.root, &tracking.reference)? {
            return Ok(());
        }
        checked(
            state
                .command()
                .args(["update-ref", "--no-deref", "-d"])
                .arg(&tracking.reference)
                .arg(&tracking.oid),
            tr!(BRANCH_FAILED_DELETE_TRACKING),
        )
        .map(drop)
    };
    cleanup().map_err(|reason| {
        tr_format!(
            BranchDeleteTrackingPartial,
            name = local.name.to_string_lossy(),
            oid = local.oid,
            tracking = tracking.name,
            reason
        )
    })
}

/// List remote-tracking branches (excluding symbolic `<remote>/HEAD`) as short names like `origin/main`.
pub fn list_remote_branches(target: &WorktreeTarget) -> Result<Vec<String>, String> {
    let state = WorktreeState::read(target)?;
    let remotes = configured_remotes(&state);
    let output = checked(
        state.command().args([
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(symref)%00",
            "--",
            "refs/remotes/",
        ]),
        tr!(BRANCH_FAILED_READ_REMOTE_BRANCHES),
    )?;
    let mut remaining = output.as_slice();
    let mut branches = Vec::new();
    while !remaining.is_empty() {
        let (name, tail) = split_at_byte(remaining, 0)
            .ok_or(tr!(BRANCH_GIT_RETURNED_INCOMPLETE_REMOTE_BRANCH_RECORD))?;
        let (symref, tail) = split_at_byte(tail, 0)
            .ok_or(tr!(BRANCH_GIT_RETURNED_INCOMPLETE_REMOTE_BRANCH_RECORD))?;
        remaining = tail
            .strip_prefix(b"\n")
            .or_else(|| tail.strip_prefix(b"\r\n"))
            .ok_or(tr!(BRANCH_GIT_RETURNED_INCOMPLETE_REMOTE_BRANCH_RECORD))?;
        if !symref.is_empty() || name.is_empty() {
            continue;
        }
        let Some(remote_tail) = name.strip_prefix(REMOTES) else {
            continue;
        };
        let short = String::from_utf8_lossy(remote_tail).into_owned();
        if let Some((_, branch_name)) = split_remote_branch(&short, &remotes)
            && !branch_name.is_empty()
            && branch_name != "HEAD"
        {
            branches.push(short);
        }
    }
    Ok(branches)
}

/// 读取已配置的远端名称列表，按字节长度降序排列以支持含 `/` 远端名的最长前缀匹配。
fn configured_remotes(state: &WorktreeState) -> Vec<String> {
    let Ok(raw) = checked(
        state.command().arg("remote"),
        tr!(COMMON_FAILED_LIST_REMOTES),
    ) else {
        return Vec::new();
    };
    let mut remotes: Vec<String> = String::from_utf8_lossy(&raw)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    remotes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    remotes.dedup();
    remotes
}

fn split_remote_branch<'a>(full_short: &'a str, remotes: &[String]) -> Option<(&'a str, &'a str)> {
    for remote in remotes {
        if let Some(rest) = full_short.strip_prefix(remote.as_str())
            && let Some(branch) = rest.strip_prefix('/')
        {
            return Some((&full_short[..remote.len()], branch));
        }
    }
    full_short.split_once('/')
}

pub fn fast_forward_tracked(
    snapshot: &BranchSnapshot,
    reference: &OsStr,
) -> Result<String, String> {
    let branch = snapshot
        .branches
        .iter()
        .find(|b| b.reference == reference)
        .ok_or(STALE.get())?;
    let oid = snapshot.fast_forward_target(branch).ok_or(STALE.get())?;
    let current = read_branches(snapshot.worktree())?;
    if current.state != snapshot.state
        || !current
            .branches
            .iter()
            .any(|b| b == branch && current.fast_forward_target(b) == Some(oid))
    {
        return Err(STALE.get().into());
    }
    remote::fast_forward_non_current(&current.state, reference, &branch.oid, oid)
}

/// Export only the selected tip. Never replace an existing file or publish partial output.
pub fn format_branch_patch(
    snapshot: &BranchSnapshot,
    reference: &OsStr,
    dest: &std::path::Path,
) -> Result<(), String> {
    let branch = snapshot
        .branches
        .iter()
        .find(|b| b.reference == reference)
        .ok_or(STALE.get())?;
    snapshot.state.verify()?;
    if exact_ref_oid(&snapshot.state, reference)? != branch.oid {
        return Err(STALE.get().into());
    }
    let io_error = |e: std::io::Error| tr_format!(CommonFailedWritePatchFile, e);
    let temp = tempfile::NamedTempFile::new_in(dest.parent().ok_or(tr!(WORKFLOW_PATCH_FAILED))?)
        .map_err(io_error)?;
    checked(
        snapshot
            .state
            .command()
            .args([
                "format-patch",
                "--stdout",
                "--no-cover-letter",
                "--binary",
                // A plain -1 can walk past a merge and export an unrelated ancestor.
                "--root",
                &format!("{}^!", branch.oid),
                "--",
            ])
            .stdout(temp.as_file().try_clone().map_err(io_error)?),
        tr!(WORKFLOW_PATCH_FAILED),
    )?;
    if temp.as_file().metadata().map_err(io_error)?.len() == 0 {
        return Err(tr!(WORKFLOW_PATCH_EMPTY).into());
    }
    temp.persist_noclobber(dest)
        .map_err(|e| io_error(e.error))?;
    Ok(())
}

/// Set or unset the upstream tracking branch for a local branch.
pub fn set_branch_upstream(
    snapshot: &BranchSnapshot,
    reference: &OsStr,
    upstream: Option<&str>,
) -> Result<(), String> {
    let branch = snapshot
        .branches
        .iter()
        .find(|branch| branch.reference == reference)
        .ok_or(tr!(BRANCH_SELECT_LOCAL_BRANCH_LIST))?;
    let state = &snapshot.state;
    state.verify()?;
    if exact_ref_oid(state, reference)? != branch.oid {
        return Err(STALE.get().into());
    }
    let current = checked(
        state
            .command()
            .args(["for-each-ref", "--format=%(upstream)", "--"])
            .arg(reference),
        tr!(BRANCH_FAILED_READ_BRANCHES_TAGS),
    )?;
    if optional_os(line_content(&current)?)? != branch.upstream {
        return Err(STALE.get().into());
    }
    let output = match upstream.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target_upstream) => run(state
            .command()
            .args([
                "branch",
                &format!("--set-upstream-to={target_upstream}"),
                "--",
            ])
            .arg(&branch.name))?,
        None => run(state
            .command()
            .args(["branch", "--unset-upstream", "--"])
            .arg(&branch.name))?,
    };
    if !output.status.success() {
        return Err(operation_failure(
            if upstream.is_some() {
                tr!(BRANCH_FAILED_SET_UPSTREAM_BRANCH)
            } else {
                tr!(BRANCH_FAILED_UNSET_UPSTREAM_BRANCH)
            },
            &output,
        ));
    }
    Ok(())
}

/// Checkout a remote-tracking branch as a new local tracking branch.
pub fn checkout_remote_branch(
    snapshot: &BranchSnapshot,
    remote_ref: &OsStr,
    local_name: &str,
) -> Result<(), String> {
    let output = run(&mut remote_switch(snapshot, remote_ref, local_name)?)?;
    if !output.status.success() {
        return Err(operation_failure(
            tr!(BRANCH_FAILED_CHECK_OUT_REMOTE_BRANCH),
            &output,
        ));
    }
    Ok(())
}

fn remote_switch(
    snapshot: &BranchSnapshot,
    remote_ref: &OsStr,
    local_name: &str,
) -> Result<Command, String> {
    let remote = snapshot
        .remote_branches
        .iter()
        .find(|branch| branch.reference == remote_ref)
        .ok_or(tr!(BRANCH_SELECT_REMOTE_BRANCH_LIST))?;
    let local_name = local_name.trim();
    if local_name.is_empty() || local_name == "@" || local_name == "-" {
        return Err(tr!(BRANCH_ENTER_VALID_LOCAL_BRANCH_NAME).into());
    }
    let state = &snapshot.state;
    state.verify()?;
    if exact_ref_oid(state, remote_ref)? != remote.oid {
        return Err(STALE.get().into());
    }
    let checked_name = checked(
        state
            .command()
            .args(["check-ref-format", "--branch", local_name]),
        tr!(COMMON_INVALID_BRANCH_NAME),
    )?;
    if line_content(&checked_name)? != local_name.as_bytes() {
        return Err(tr!(BRANCH_ENTER_VALID_LOCAL_BRANCH_NAME).into());
    }
    let local_ref = OsString::from(format!("refs/heads/{local_name}"));
    if ref_exists(&state.target.root, &local_ref)? {
        return Err(tr_format!(BranchLocalBranchAlreadyExists, local_name));
    }
    let mut command = state.command();
    switch_command(&mut command)
        .args(["--track", "--create", local_name, "--"])
        .arg(remote_ref);
    Ok(command)
}

/// Delete a branch on a remote repository (`git push <remote> --delete <branch>`).
pub fn delete_remote_branch(
    target: &WorktreeTarget,
    remote: &str,
    branch: &str,
) -> Result<(), String> {
    let remote = remote.trim();
    let branch = branch.trim();
    if remote.is_empty() || branch.is_empty() {
        return Err(tr!(BRANCH_REMOTE_BRANCH_NAMES_CANNOT_BE_EMPTY).into());
    }
    let state = WorktreeState::read(target)?;
    let mut command = remote::delete_command(&state, OsStr::new(remote), branch, None)?;
    run_delete_remote(&mut command)
}

fn run_delete_remote(command: &mut Command) -> Result<(), String> {
    let output = run(command)?;
    if !output.status.success() {
        return Err(crate::git::redact_urls_in_text(&operation_failure(
            tr!(BRANCH_FAILED_DELETE_REMOTE_BRANCH),
            &output,
        )));
    }
    Ok(())
}

fn switch_command(command: &mut Command) -> &mut Command {
    command.env("LC_ALL", "C").args([
        "-c",
        "core.quotePath=false",
        "switch",
        "--no-guess",
        "--no-overwrite-ignore",
        "--no-recurse-submodules",
    ])
}

/// Recheck a graph selection without loading the entire branch list. A newly
/// created symbolic alias must not redirect an action to a different branch.
pub fn branch_tip_matches(
    target: &WorktreeTarget,
    reference: &str,
    oid: &str,
    require_head: bool,
) -> bool {
    if !is_oid(oid.as_bytes())
        || !(reference.starts_with("refs/heads/") || reference.starts_with("refs/remotes/"))
    {
        return false;
    }
    let Ok(output) = run(read_command(&target.root).args([
        "for-each-ref",
        "--count=1",
        "--format=%(HEAD)%00%(refname)%00%(objectname)%00%(symref)",
        "--",
        reference,
    ])) else {
        return false;
    };
    // A ref pattern can also match descendants, so compare the full name.
    let Ok(line) = line_content(&output.stdout) else {
        return false;
    };
    let mut fields = line.split(|&b| b == 0);
    let head = fields.next();
    output.status.success()
        && (!require_head || head == Some(b"*"))
        && fields.next() == Some(reference.as_bytes())
        && fields.next() == Some(oid.as_bytes())
        && fields.next() == Some(b"")
        && fields.next().is_none()
}

fn exact_ref_oid(state: &WorktreeState, reference: &OsStr) -> Result<String, String> {
    let output = checked(
        state
            .command()
            .args(["show-ref", "--verify", "--hash", "--"])
            .arg(reference),
        tr!(BRANCH_FAILED_READ_SELECTED_REFERENCE),
    )?;
    object_id(line_content(&output)?)
}

fn optional_os(bytes: &[u8]) -> Result<Option<OsString>, String> {
    (!bytes.is_empty()).then(|| os_string(bytes)).transpose()
}

/// 解析 `git for-each-ref` 中 `%(upstream:track,nobracket)`（`LC_ALL=C`）的输出，返回 `(ahead, behind, upstream_gone)`。
fn parse_upstream_track(raw: &[u8]) -> (usize, usize, bool) {
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (0, 0, false);
    }
    if trimmed == "gone" {
        return (0, 0, true);
    }
    let mut ahead = 0usize;
    let mut behind = 0usize;
    let mut gone = false;
    for part in trimmed.split(',').map(str::trim) {
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.trim().parse::<usize>().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.trim().parse::<usize>().unwrap_or(0);
        } else if part == "gone" {
            gone = true;
        }
    }
    (ahead, behind, gone)
}

fn operation_failure(task: &str, output: &Output) -> String {
    let error = failure(task, output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.trim();
    if stdout.is_empty() {
        error
    } else {
        format!("{error}\n{stdout}")
    }
}

#[cfg(test)]
mod tests {
    use super::parse_upstream_track;

    #[test]
    fn parses_upstream_track_variants() {
        assert_eq!(parse_upstream_track(b""), (0, 0, false));
        assert_eq!(parse_upstream_track(b"   "), (0, 0, false));
        assert_eq!(parse_upstream_track(b"ahead 3"), (3, 0, false));
        assert_eq!(parse_upstream_track(b"behind 6"), (0, 6, false));
        assert_eq!(parse_upstream_track(b"ahead 2, behind 5"), (2, 5, false));
        assert_eq!(parse_upstream_track(b"gone"), (0, 0, true));
        assert_eq!(parse_upstream_track(b"ahead abc, unknown"), (0, 0, false));
    }
}
