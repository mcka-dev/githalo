use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use githalo::{
    branch_ops::{
        self, PullStrategy, PushOptions, RemoteOutcome, SyncOrder, preview_pull,
        preview_pull_branch, preview_push, preview_push_branch, preview_sync,
        run_remote_with_options,
    },
    merge_ops, rebase_ops,
    worktree::{WorktreeId, WorktreeTarget},
};
use tempfile::TempDir;

fn git_cmd(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Remote Author")
        .env("GIT_AUTHOR_EMAIL", "remote@example.invalid")
        .env("GIT_COMMITTER_NAME", "Remote Committer")
        .env("GIT_COMMITTER_EMAIL", "remote@example.invalid")
        .args(["-C"])
        .arg(root);
    cmd
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = git_cmd(root)
        .args(args.iter().map(|arg| githalo::platform::git_location(arg)))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn setup_remote_and_clones(dir: &TempDir) -> (PathBuf, WorktreeTarget, PathBuf, PathBuf) {
    let bare = dir.path().join("origin.git");
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "--initial-branch=main"]);
    let bare = bare.canonicalize().unwrap();

    let seed = dir.path().join("seed");
    fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "--initial-branch=main"]);
    configure_repo(&seed);
    commit_file(&seed, "shared.txt", "base\n", "base commit");
    git(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&seed, &["push", "-u", "origin", "main"]);

    let local = dir.path().join("local");
    let peer = dir.path().join("peer");
    git(
        dir.path(),
        &["clone", bare.to_str().unwrap(), local.to_str().unwrap()],
    );
    git(
        dir.path(),
        &["clone", bare.to_str().unwrap(), peer.to_str().unwrap()],
    );
    let local = local.canonicalize().unwrap();
    let peer = peer.canonicalize().unwrap();
    configure_repo(&local);
    configure_repo(&peer);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: local.clone(),
        path_revision: 1,
    };
    (bare, target, local, peer)
}

fn configure_repo(root: &Path) {
    for (k, v) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(root, &["config", "--local", k, v]);
    }
}

fn commit_file(root: &Path, path: &str, content: &str, message: &str) -> String {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&full, content).unwrap();
    git(root, &["add", "--", path]);
    git(root, &["commit", "-m", message]);
    git(root, &["rev-parse", "HEAD"])
}

struct SubmoduleFetchFixture {
    _directory: TempDir,
    target: WorktreeTarget,
    local: PathBuf,
    peer: PathBuf,
    upstream: String,
    child_commits: [String; 2],
    original_head: String,
    child_heads: [String; 2],
    child_indexes: [String; 2],
}

const MODULES: [&str; 2] = ["modules/changed path", "modules/unchanged"];

impl SubmoduleFetchFixture {
    fn new(mode: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (_, target, local, peer) = setup_remote_and_clones(&directory);
        let children = MODULES.map(|path| peer.join(path));
        for (index, (path, child)) in MODULES.iter().zip(&children).enumerate() {
            let source = directory.path().join(format!("module-{index}"));
            fs::create_dir(&source).unwrap();
            git(&source, &["init", "--initial-branch=main"]);
            configure_repo(&source);
            commit_file(
                &source,
                ".gitattributes",
                "shared.txt -text\n",
                "Keep fixture bytes",
            );
            commit_file(&source, "shared.txt", "module base\n", "module base");
            git(
                &peer,
                &[
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "add",
                    "--",
                    source.to_str().unwrap(),
                    path,
                ],
            );
            configure_repo(child);
        }
        git(&peer, &["commit", "-m", "Register both modules"]);
        git(&peer, &["push", "origin", "main"]);
        git(&local, &["pull", "--ff-only"]);
        git(
            &local,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "update",
                "--init",
            ],
        );
        git(&local, &["config", "fetch.recurseSubmodules", mode]);
        git(&local, &["config", "githalo.submoduleUpdate", "no"]);
        let original_head = git(&local, &["rev-parse", "HEAD"]);
        let child_heads = MODULES.map(|path| {
            let module = local.join(path);
            git(&module, &["config", "protocol.file.allow", "always"]);
            fs::write(module.join("working-only.txt"), b"keep this edit").unwrap();
            git(&module, &["rev-parse", "HEAD"])
        });
        let child_indexes = MODULES.map(|path| git(&local.join(path), &["ls-files", "--stage"]));
        let child_commits = std::array::from_fn(|index| {
            let source = directory.path().join(format!("module-{index}"));
            commit_file(&source, "shared.txt", "published update\n", "module update")
        });
        git(&children[0], &["fetch", "--"]);
        git(&children[0], &["checkout", "--detach", &child_commits[0]]);
        git(&peer, &["add", "--", MODULES[0]]);
        git(&peer, &["commit", "-m", "Advance the first module"]);
        let upstream = commit_file(&peer, "parent.txt", "parent update\n", "parent tip");
        git(&peer, &["push", "origin", "main"]);
        Self {
            _directory: directory,
            target,
            local,
            peer,
            upstream,
            child_commits,
            original_head,
            child_heads,
            child_indexes,
        }
    }

    fn fetch(&self) -> githalo::git::FetchAllOutcome {
        githalo::git::fetch_all_remotes(&githalo::git::read_sync(&self.target)).unwrap()
    }

    fn assert_children(&self, fetched: [bool; 2]) {
        for (index, (path, fetched)) in MODULES.iter().zip(fetched).enumerate() {
            let module = self.local.join(path);
            let exists = git_cmd(&module)
                .args(["cat-file", "-e", &self.child_commits[index]])
                .output()
                .unwrap()
                .status
                .success();
            assert_eq!(exists, fetched, "{path}");
            assert_eq!(
                git(&module, &["rev-parse", "HEAD"]),
                self.child_heads[index]
            );
            assert_eq!(
                git(&module, &["ls-files", "--stage"]),
                self.child_indexes[index]
            );
            assert_eq!(
                fs::read(module.join("working-only.txt")).unwrap(),
                b"keep this edit"
            );
        }
    }
}

fn assert_submodule_fetch_and_pull(mode: &str, expected: [bool; 2]) {
    let fixture = SubmoduleFetchFixture::new(mode);
    let result = fixture.fetch();
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert_eq!(result.updated_branches, 1);
    assert_eq!(
        git(&fixture.local, &["rev-parse", "HEAD"]),
        fixture.original_head
    );
    fixture.assert_children(expected);

    let fixture = SubmoduleFetchFixture::new(mode);
    let result = branch_ops::run_remote(&preview_pull(&fixture.target).unwrap()).unwrap();
    assert!(
        matches!(result, RemoteOutcome::Pulled { head_oid, .. } if head_oid == fixture.upstream)
    );
    assert_eq!(
        git(&fixture.local, &["rev-parse", "HEAD"]),
        fixture.upstream
    );
    assert_eq!(
        git(&fixture.local, &["for-each-ref", "refs/githalo/pull/"]),
        ""
    );
    fixture.assert_children(expected);
}

#[test]
fn submodule_no_preserves_parent_porcelain_without_fetching_children() {
    assert_submodule_fetch_and_pull("no", [false, false]);
}

#[test]
fn submodule_yes_fetches_both_populated_children_without_checkout() {
    assert_submodule_fetch_and_pull("yes", [true, true]);
}

#[test]
fn submodule_on_demand_fetches_only_the_required_child() {
    assert_submodule_fetch_and_pull("on-demand", [true, false]);
}

#[test]
fn submodule_on_demand_finds_gitlinks_in_intermediate_commits() {
    let fixture = SubmoduleFetchFixture::new("on-demand");
    git(
        &fixture.peer.join(MODULES[0]),
        &["checkout", "--detach", &fixture.child_heads[0]],
    );
    git(&fixture.peer, &["add", "--", MODULES[0]]);
    git(
        &fixture.peer,
        &["commit", "-m", "Restore the original gitlink"],
    );
    git(&fixture.peer, &["push", "origin", "main"]);

    let outcome = fixture.fetch();
    assert_eq!(outcome.updated_branches, 1);
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    fixture.assert_children([true, false]);
}

#[test]
fn submodule_fetch_failure_keeps_parent_counts_and_retries_current_tip() {
    let fixture = SubmoduleFetchFixture::new("on-demand");
    let child = fixture.local.join(MODULES[0]);
    let origin = git(&child, &["remote", "get-url", "origin"]);
    let missing = fixture.local.join("missing-origin");
    git(
        &child,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );
    let first = fixture.fetch();
    assert_eq!(first.updated_branches, 1);
    assert_eq!(first.warnings.len(), 1);
    assert!(first.warnings[0].contains(MODULES[0]));
    fixture.assert_children([false, false]);

    git(&child, &["remote", "set-url", "origin", &origin]);
    let retry = fixture.fetch();
    assert_eq!(retry.updated_branches, 0);
    assert!(retry.warnings.is_empty(), "{:?}", retry.warnings);
    fixture.assert_children([true, false]);
}

#[test]
fn submodule_fetch_failure_stops_pull_before_integrating() {
    let fixture = SubmoduleFetchFixture::new("on-demand");
    let child = fixture.local.join(MODULES[0]);
    let origin = git(&child, &["remote", "get-url", "origin"]);
    let missing = fixture.local.join("missing-origin");
    git(
        &child,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );

    let error = branch_ops::run_remote(&preview_pull(&fixture.target).unwrap()).unwrap_err();
    assert!(error.message.contains(MODULES[0]));
    assert!(error.fetched.is_none());
    assert_eq!(
        git(&fixture.local, &["rev-parse", "HEAD"]),
        fixture.original_head
    );
    assert_eq!(
        git(&fixture.local, &["rev-parse", "origin/main"]),
        fixture.original_head
    );
    assert_eq!(
        git(&fixture.local, &["for-each-ref", "refs/githalo/pull/"]),
        ""
    );

    git(&child, &["remote", "set-url", "origin", &origin]);
    let outcome = branch_ops::run_remote(&preview_pull(&fixture.target).unwrap()).unwrap();
    assert!(
        matches!(outcome, RemoteOutcome::Pulled { head_oid, .. } if head_oid == fixture.upstream)
    );
    fixture.assert_children([true, false]);
}

#[test]
fn sync_push_first_integrates_after_rejection_without_retrying_or_forcing() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, peer) = setup_remote_and_clones(&dir);
    let local_tip = commit_file(&local, "local.txt", "local\n", "ours");
    let remote_tip = commit_file(&peer, "remote.txt", "peer\n", "theirs");
    git(&peer, &["push", "origin", "main"]);
    let preview = preview_sync(&target, SyncOrder::PushThenPull).unwrap();
    let options = PushOptions {
        force_with_lease: true,
        up_to_oid: None,
    };
    let error = run_remote_with_options(&preview, PullStrategy::Merge, &options).unwrap_err();
    assert!(error.fetched.is_some(), "{error}");
    assert_eq!(git(&bare, &["rev-parse", "main"]), remote_tip);
    assert_eq!(git(&local, &["rev-parse", "HEAD^1"]), local_tip);
    assert_eq!(git(&local, &["rev-parse", "HEAD^2"]), remote_tip);
    let merged = git(&local, &["rev-parse", "HEAD"]);
    let retry = preview_sync(&target, SyncOrder::PushThenPull).unwrap();
    branch_ops::run_remote(&retry).unwrap();
    assert_eq!(git(&bare, &["rev-parse", "main"]), merged);
}

#[test]
fn sync_pull_first_publishes_rebased_tip_only_to_tracked_branch() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, peer) = setup_remote_and_clones(&dir);
    git(&local, &["branch", "-m", "topic"]);
    git(&local, &["config", "push.default", "current"]);
    commit_file(&local, "local.txt", "local\n", "ours");
    let remote_tip = commit_file(&peer, "remote.txt", "peer\n", "theirs");
    git(&peer, &["push", "origin", "main"]);
    let preview = preview_sync(&target, SyncOrder::PullThenPush).unwrap();
    let mut progress = Vec::new();
    branch_ops::run_remote_with_progress(
        &preview,
        PullStrategy::Rebase,
        &PushOptions::default(),
        &mut |p| progress.push(p.detail),
    )
    .unwrap();
    let tip = git(&local, &["rev-parse", "HEAD"]);
    assert_eq!(git(&bare, &["rev-parse", "main"]), tip);
    assert_eq!(git(&local, &["rev-parse", "origin/main"]), tip);
    assert_eq!(git(&bare, &["rev-parse", "main^"]), remote_tip);
    assert_eq!(git(&bare, &["branch", "--list", "topic"]), "");
    assert!(progress.first().unwrap().starts_with("1/2"));
    assert!(progress.last().unwrap().starts_with("2/2"));
}

#[test]
fn sync_pull_first_stops_on_failed_pull_or_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, peer) = setup_remote_and_clones(&dir);
    commit_file(&local, "shared.txt", "ours\n", "ours");
    let remote_tip = commit_file(&peer, "shared.txt", "theirs\n", "theirs");
    git(&peer, &["push", "origin", "main"]);
    for strategy in [PullStrategy::FastForwardOnly, PullStrategy::Merge] {
        let preview = preview_sync(&target, SyncOrder::PullThenPush).unwrap();
        let result = branch_ops::run_remote_with_progress(
            &preview,
            strategy,
            &PushOptions::default(),
            &mut |p| assert!(!p.detail.starts_with("2/2")),
        );
        if strategy == PullStrategy::Merge {
            assert!(matches!(
                result,
                Ok(RemoteOutcome::PulledWithConflict { .. })
            ));
            assert!(preview_sync(&target, SyncOrder::PushThenPull).is_err());
        } else {
            assert!(result.unwrap_err().fetched.is_some());
        }
        assert_eq!(git(&bare, &["rev-parse", "main"]), remote_tip);
    }
}

#[test]
fn sync_does_not_push_a_branch_selected_by_a_post_merge_hook() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, peer) = setup_remote_and_clones(&dir);
    commit_file(&local, "local.txt", "local\n", "ours");
    git(&local, &["branch", "--track", "another", "origin/main"]);
    let remote_tip = commit_file(&peer, "remote.txt", "peer\n", "theirs");
    git(&peer, &["push", "origin", "main"]);
    let hooks = local.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    git(&local, &["config", "core.hooksPath", ".git/hooks"]);
    let hook = hooks.join("post-merge");
    fs::write(
        &hook,
        "#!/bin/sh\ngit symbolic-ref HEAD refs/heads/another\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let preview = preview_sync(&target, SyncOrder::PullThenPush).unwrap();
    let failure = run_remote_with_options(&preview, PullStrategy::Merge, &PushOptions::default())
        .unwrap_err();
    assert!(failure.fetched.is_some());
    assert!(failure.message.contains("changed"), "{failure}");
    assert_eq!(git(&local, &["branch", "--show-current"]), "another");
    assert_eq!(git(&bare, &["rev-parse", "main"]), remote_tip);
}

#[test]
fn sync_refuses_stale_push_endpoint_and_missing_or_local_upstream() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, _) = setup_remote_and_clones(&dir);
    let initial = git(&bare, &["rev-parse", "main"]);
    commit_file(&local, "local.txt", "local\n", "ours");
    let preview = preview_sync(&target, SyncOrder::PushThenPull).unwrap();
    git(&local, &["config", "remote.origin.pushurl", "../other.git"]);
    assert!(
        branch_ops::run_remote(&preview)
            .unwrap_err()
            .message
            .contains("changed")
    );
    assert_eq!(git(&bare, &["rev-parse", "main"]), initial);
    git(&local, &["branch", "--unset-upstream"]);
    assert!(preview_sync(&target, SyncOrder::PushThenPull).is_err());
    git(&local, &["branch", "other"]);
    git(&local, &["branch", "--set-upstream-to=other"]);
    assert!(preview_sync(&target, SyncOrder::PullThenPush).is_err());
}

#[test]
fn pull_merge_and_rebase_strategies_handle_diverged_history_and_conflicts() {
    // 1. Pull Merge on non-conflicting diverged branches produces a merge commit.
    let dir1 = tempfile::tempdir().unwrap();
    let (_bare, target1, local1, peer1) = setup_remote_and_clones(&dir1);
    commit_file(&local1, "local.txt", "local\n", "local change");
    let peer_tip = commit_file(&peer1, "remote.txt", "remote\n", "remote change");
    git(&peer1, &["push", "origin", "main"]);

    let preview = preview_pull(&target1).unwrap();
    let outcome =
        run_remote_with_options(&preview, PullStrategy::Merge, &PushOptions::default()).unwrap();
    match outcome {
        RemoteOutcome::Pulled { head_oid, fetched } => {
            assert!(fetched.is_some());
            let parents = git(&local1, &["rev-list", "--parents", "-n", "1", &head_oid]);
            assert_eq!(parents.split_whitespace().count(), 3);
            assert!(parents.contains(&peer_tip));
        }
        other => panic!("expected Pulled, got {other:?}"),
    }

    // 2. Pull Rebase replays local commit linearly and preserves dirty worktree via --autostash.
    let dir2 = tempfile::tempdir().unwrap();
    let (_bare, target2, local2, peer2) = setup_remote_and_clones(&dir2);
    commit_file(&local2, "local.txt", "local\n", "local feature");
    fs::write(local2.join("shared.txt"), "base\ndirty-local-edit\n").unwrap();
    let peer_tip2 = commit_file(&peer2, "remote.txt", "remote\n", "remote advance");
    git(&peer2, &["push", "origin", "main"]);

    let preview2 = preview_pull(&target2).unwrap();
    let outcome2 =
        run_remote_with_options(&preview2, PullStrategy::Rebase, &PushOptions::default()).unwrap();
    match outcome2 {
        RemoteOutcome::Pulled { head_oid, .. } => {
            assert_eq!(
                git(&local2, &["rev-parse", &format!("{head_oid}^")]),
                peer_tip2
            );
            assert_eq!(
                fs::read_to_string(local2.join("shared.txt")).unwrap(),
                "base\ndirty-local-edit\n"
            );
        }
        other => panic!("expected Pulled, got {other:?}"),
    }

    // 3. Diverged conflict stops cleanly in Merge / Rebase state so existing banners can recover.
    let dir3 = tempfile::tempdir().unwrap();
    let (_bare, target3, local3, peer3) = setup_remote_and_clones(&dir3);
    commit_file(&local3, "shared.txt", "local-conflict\n", "local edit");
    commit_file(&peer3, "shared.txt", "remote-conflict\n", "remote edit");
    git(&peer3, &["push", "origin", "main"]);

    git(&local3, &["config", "githalo.autostash", "true"]);
    fs::write(local3.join("draft"), "index").unwrap();
    git(&local3, &["add", "draft"]);
    fs::write(local3.join("draft"), "work").unwrap();
    let recover = || {
        let pending = githalo::stash::pending_saves(&target3).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].operation, "Pull");
        githalo::stash::restore_pending(&target3, &pending[0].oid).unwrap();
        assert_eq!(git(&local3, &["show", ":draft"]).trim(), "index");
        assert_eq!(fs::read(local3.join("draft")).unwrap(), b"work");
    };
    let preview3 = preview_pull(&target3).unwrap();
    let merge_conflict =
        run_remote_with_options(&preview3, PullStrategy::Merge, &PushOptions::default()).unwrap();
    assert!(matches!(
        merge_conflict,
        RemoteOutcome::PulledWithConflict {
            strategy: PullStrategy::Merge,
            ..
        }
    ));
    let merge_state = merge_ops::read_state(&target3).unwrap().unwrap();
    assert!(!merge_state.conflicts().is_empty());
    merge_ops::abort_merge(&merge_state).unwrap();
    recover();
    assert!(merge_ops::read_state(&target3).unwrap().is_none());

    let preview4 = preview_pull(&target3).unwrap();
    let rebase_conflict =
        run_remote_with_options(&preview4, PullStrategy::Rebase, &PushOptions::default()).unwrap();
    assert!(matches!(
        rebase_conflict,
        RemoteOutcome::PulledWithConflict {
            strategy: PullStrategy::Rebase,
            ..
        }
    ));
    let rebase_state = rebase_ops::read_state(&target3).unwrap().unwrap();
    assert!(!rebase_state.conflicts().is_empty());
    rebase_ops::abort_rebase(&rebase_state).unwrap();
    recover();
    assert!(rebase_ops::read_state(&target3).unwrap().is_none());
}

#[test]
fn push_force_with_lease_and_push_up_to_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Push first commit, then amend it locally so history diverges from origin/main.
    commit_file(&local, "app.txt", "v1\n", "initial feature");
    let first_push = preview_push(&target).unwrap();
    run_remote_with_options(
        &first_push,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap();
    git(&local, &["fetch", "origin"]);

    fs::write(local.join("app.txt"), "v1-amended\n").unwrap();
    git(&local, &["add", "app.txt"]);
    git(&local, &["commit", "--amend", "-m", "amended feature"]);
    let amended_oid = git(&local, &["rev-parse", "HEAD"]);

    // Normal push must fail on rewritten history.
    let push_preview = preview_push(&target).unwrap();
    assert!(
        run_remote_with_options(
            &push_preview,
            PullStrategy::FastForwardOnly,
            &PushOptions::default()
        )
        .is_err()
    );

    // Force-with-lease succeeds because origin/main matches our tracking ref.
    let lease_opts = PushOptions {
        force_with_lease: true,
        up_to_oid: None,
    };
    let outcome =
        run_remote_with_options(&push_preview, PullStrategy::FastForwardOnly, &lease_opts).unwrap();
    assert_eq!(outcome, RemoteOutcome::Pushed);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), amended_oid);
    git(&local, &["fetch", "origin"]);

    // Peer advances origin/main without local fetching: force-with-lease must refuse!
    git(&peer, &["fetch", "origin"]);
    git(&peer, &["reset", "--hard", "origin/main"]);
    let peer_oid = commit_file(&peer, "peer.txt", "from peer\n", "peer commit");
    git(&peer, &["push", "origin", "main"]);

    fs::write(local.join("app.txt"), "v2-rewrite\n").unwrap();
    git(&local, &["add", "app.txt"]);
    git(&local, &["commit", "--amend", "-m", "another amend"]);
    let stale_lease_preview = preview_push(&target).unwrap();
    assert!(
        run_remote_with_options(
            &stale_lease_preview,
            PullStrategy::FastForwardOnly,
            &lease_opts
        )
        .is_err()
    );
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), peer_oid);

    // Push up to a specific ancestor commit (A) while keeping commit (B) local only.
    git(&local, &["fetch", "origin"]);
    git(&local, &["reset", "--hard", "origin/main"]);
    let commit_a = commit_file(&local, "a.txt", "a\n", "commit A");
    let commit_b = commit_file(&local, "b.txt", "b\n", "commit B");
    assert_ne!(commit_a, commit_b);

    let up_to_preview = preview_push(&target).unwrap();
    let up_to_opts = PushOptions {
        force_with_lease: false,
        up_to_oid: Some(commit_a.clone()),
    };
    let res = run_remote_with_options(&up_to_preview, PullStrategy::FastForwardOnly, &up_to_opts)
        .unwrap();
    assert_eq!(res, RemoteOutcome::Pushed);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), commit_a);
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), commit_b);
}

#[test]
fn set_and_unset_branch_upstream_and_list_remote_branches() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Create a second remote branch origin/release.
    git(&peer, &["switch", "-c", "release"]);
    commit_file(&peer, "rel.txt", "rel\n", "release commit");
    git(&peer, &["push", "origin", "release"]);
    git(&local, &["fetch", "origin"]);

    let remote_branches = branch_ops::list_remote_branches(&target).unwrap();
    assert!(remote_branches.iter().any(|b| b == "origin/main"));
    assert!(remote_branches.iter().any(|b| b == "origin/release"));
    assert!(!remote_branches.iter().any(|b| b.ends_with("/HEAD")));

    // Create local branch without upstream, then set and unset upstream.
    git(&local, &["switch", "-c", "work"]);
    let snap = branch_ops::read_branches(&target).unwrap();
    let work_ref = OsStr::new("refs/heads/work");
    assert!(
        snap.branches()
            .iter()
            .find(|b| b.reference == work_ref)
            .unwrap()
            .upstream
            .is_none()
    );

    branch_ops::set_branch_upstream(&snap, work_ref, Some("origin/release")).unwrap();
    let snap2 = branch_ops::read_branches(&target).unwrap();
    assert_eq!(
        snap2
            .branches()
            .iter()
            .find(|b| b.reference == work_ref)
            .unwrap()
            .upstream
            .as_deref(),
        Some(OsStr::new("refs/remotes/origin/release"))
    );

    branch_ops::set_branch_upstream(&snap2, work_ref, None).unwrap();
    let snap3 = branch_ops::read_branches(&target).unwrap();
    assert!(
        snap3
            .branches()
            .iter()
            .find(|b| b.reference == work_ref)
            .unwrap()
            .upstream
            .is_none()
    );
}

#[test]
fn read_branches_reports_ahead_behind_and_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // 1. Set up remote dev and track it locally, then advance remote dev by 2 commits.
    git(&peer, &["switch", "-c", "dev"]);
    commit_file(&peer, "dev1.txt", "1\n", "dev 1");
    git(&peer, &["push", "-u", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);
    git(&local, &["branch", "--track", "dev", "origin/dev"]);
    commit_file(&peer, "dev2.txt", "2\n", "dev 2");
    commit_file(&peer, "dev3.txt", "3\n", "dev 3");
    git(&peer, &["push", "origin", "dev"]);

    // 2. Advance local main by 1 commit so main is ahead 1.
    commit_file(&local, "local-main.txt", "m\n", "local main ahead");

    // 3. Create tracked branch `gone_branch`, push it, delete on remote, then fetch --prune.
    git(&local, &["switch", "-c", "gone_branch"]);
    git(&local, &["push", "-u", "origin", "gone_branch"]);
    git(&peer, &["push", "origin", ":gone_branch"]);
    git(&local, &["fetch", "--prune", "origin"]);

    let snap = branch_ops::read_branches(&target).unwrap();
    let dev = snap
        .branches()
        .iter()
        .find(|b| b.reference == OsStr::new("refs/heads/dev"))
        .unwrap();
    assert_eq!(dev.ahead, 0);
    assert_eq!(dev.behind, 2);
    assert!(!dev.upstream_gone);

    let main_branch = snap
        .branches()
        .iter()
        .find(|b| b.reference == OsStr::new("refs/heads/main"))
        .unwrap();
    assert_eq!(main_branch.ahead, 1);
    assert_eq!(main_branch.behind, 0);
    assert!(!main_branch.upstream_gone);

    let gone = snap
        .branches()
        .iter()
        .find(|b| b.reference == OsStr::new("refs/heads/gone_branch"))
        .unwrap();
    assert_eq!(gone.ahead, 0);
    assert_eq!(gone.behind, 0);
    assert!(gone.upstream_gone);
}

#[test]
fn pull_non_current_branch_fast_forwards_without_touching_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Create `dev` on remote and track it locally.
    git(&peer, &["switch", "-c", "dev"]);
    commit_file(&peer, "dev.txt", "v1\n", "dev v1");
    git(&peer, &["push", "-u", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);
    git(&local, &["branch", "--track", "dev", "origin/dev"]);

    // Stay on `feature` with uncommitted local edits in the working tree.
    git(&local, &["switch", "-c", "feature"]);
    fs::write(local.join("shared.txt"), "base\ndirty-in-feature\n").unwrap();

    // Advance `origin/dev` from peer.
    let remote_dev_tip = commit_file(&peer, "dev.txt", "v2\n", "dev v2");
    git(&peer, &["push", "origin", "dev"]);

    let preview = preview_pull_branch(&target, OsStr::new("refs/heads/dev")).unwrap();
    assert!(!preview.is_current_branch());
    assert!(!preview.is_known_diverged());
    assert_eq!(preview.branch_ref(), OsStr::new("refs/heads/dev"));

    let outcome = run_remote_with_options(
        &preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap();
    match outcome {
        RemoteOutcome::Pulled { head_oid, fetched } => {
            assert_eq!(head_oid, remote_dev_tip);
            assert!(fetched.is_some());
        }
        other => panic!("expected Pulled, got {other:?}"),
    }

    assert_eq!(
        git(&local, &["rev-parse", "refs/heads/dev"]),
        remote_dev_tip
    );
    assert_eq!(
        git(&local, &["rev-parse", "refs/remotes/origin/dev"]),
        remote_dev_tip
    );
    assert_eq!(git(&local, &["symbolic-ref", "HEAD"]), "refs/heads/feature");
    assert_eq!(
        fs::read_to_string(local.join("shared.txt")).unwrap(),
        "base\ndirty-in-feature\n"
    );
}

#[test]
fn pull_non_current_branch_rejects_diverged_non_ff_and_occupied_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Prepare diverged `dev` while HEAD is on `feature`.
    git(&peer, &["switch", "-c", "dev"]);
    commit_file(&peer, "dev.txt", "base\n", "dev base");
    git(&peer, &["push", "-u", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);
    git(&local, &["switch", "-c", "dev", "origin/dev"]);
    commit_file(&local, "local-dev.txt", "local\n", "local dev commit");
    git(&local, &["switch", "-c", "feature", "origin/main"]);

    commit_file(&peer, "remote-dev.txt", "remote\n", "remote dev commit");
    git(&peer, &["push", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);

    let preview = preview_pull_branch(&target, OsStr::new("refs/heads/dev")).unwrap();
    assert!(!preview.is_current_branch());
    assert!(preview.is_known_diverged());

    let merge_err = run_remote_with_options(&preview, PullStrategy::Merge, &PushOptions::default())
        .unwrap_err();
    assert!(merge_err.message.contains("Only fast-forward updates"));

    let ff_err = run_remote_with_options(
        &preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap_err();
    assert!(ff_err.message.contains("has diverged"));

    // Branch checked out in another linked worktree cannot be pulled from the main worktree.
    let wt_dir = dir.path().join("wt-branch");
    let wt_out = git_cmd(&local)
        .args(["worktree", "add", "--quiet", "-b", "wt-branch"])
        .arg(githalo::platform::git_path(&wt_dir))
        .arg("origin/main")
        .output()
        .unwrap();
    assert!(
        wt_out.status.success(),
        "git worktree add failed: {}",
        String::from_utf8_lossy(&wt_out.stderr)
    );
    let wt_err = preview_pull_branch(&target, OsStr::new("refs/heads/wt-branch")).unwrap_err();
    assert!(wt_err.contains("worktree"));
    assert!(wt_err.contains("checked out"));
}

#[test]
fn push_non_current_branch_succeeds_without_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, _peer) = setup_remote_and_clones(&dir);

    git(&local, &["switch", "-c", "dev"]);
    git(&local, &["push", "-u", "origin", "dev"]);
    let dev_new_tip = commit_file(&local, "dev-local.txt", "hello\n", "dev outgoing");
    git(&local, &["switch", "-c", "feature", "origin/main"]);

    let preview = preview_push_branch(&target, OsStr::new("refs/heads/dev")).unwrap();
    assert!(!preview.is_current_branch());
    assert_eq!(preview.branch_ref(), OsStr::new("refs/heads/dev"));
    let outgoing = preview.outgoing().unwrap();
    assert_eq!(outgoing.len(), 1);
    assert_eq!(outgoing[0].0, dev_new_tip);

    let outcome = run_remote_with_options(
        &preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap();
    assert_eq!(outcome, RemoteOutcome::Pushed);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/dev"]), dev_new_tip);
    assert_eq!(git(&local, &["symbolic-ref", "HEAD"]), "refs/heads/feature");
}
