use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

use githalo::branch_ops::{self, checkout_remote_branch, delete_remote_branch, read_branches};
use githalo::history;
use githalo::rebase_ops::{self, RebaseOutcome};
use githalo::worktree::{WorktreeId, WorktreeTarget};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn setup_repo_with_remote() -> (tempfile::TempDir, WorktreeTarget, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let bare = dir.path().join("remote.git");
    let local = dir.path().join("local");
    fs::create_dir_all(&bare).unwrap();
    fs::create_dir_all(&local).unwrap();

    git(&bare, &["init", "--bare", "--initial-branch=main"]);
    git(&local, &["init", "--initial-branch=main"]);
    git(&local, &["config", "user.name", "Test User"]);
    git(&local, &["config", "user.email", "test@example.com"]);

    fs::write(local.join("README.md"), "initial\n").unwrap();
    git(&local, &["add", "README.md"]);
    git(&local, &["commit", "-m", "initial commit"]);
    git(&local, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&local, &["push", "-u", "origin", "main"]);

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: fs::canonicalize(&local).unwrap(),
        path_revision: 1,
    };
    (dir, target, bare)
}

#[test]
fn push_to_uses_selected_tip_and_custom_destination_without_changing_tracking() {
    let (_dir, target, bare) = setup_repo_with_remote();
    let root = &target.root;
    git(root, &["branch", "test"]);
    let selected = git(root, &["rev-parse", "test"]);
    git(root, &["commit", "--allow-empty", "-m", "current only"]);
    git(root, &["config", "push.default", "nothing"]);
    git(
        root,
        &["remote", "add", "other/team", bare.to_str().unwrap()],
    );
    let snapshot = read_branches(&target).unwrap();
    let (remote, dest) = snapshot
        .push_destination("other/team/review/topic")
        .unwrap();
    assert_eq!((remote, dest), ("other/team", "review/topic"));
    assert!(snapshot.push_destination("unknown/topic").is_none());
    let source = OsStr::new("refs/heads/test");
    assert!(branch_ops::preview_push_to(&target, source, remote, "bad:ref").is_err());
    let preview = branch_ops::preview_push_to(&target, source, remote, dest).unwrap();
    assert!(preview.explicit_destination());
    assert!(!preview.is_current_branch());
    assert_eq!(preview.head_oid(), selected);
    branch_ops::run_remote(&preview).unwrap();
    assert_eq!(
        git(&bare, &["rev-parse", "refs/heads/review/topic"]),
        selected
    );
    assert_eq!(git(root, &["branch", "--show-current"]), "main");
    assert_eq!(
        git(
            root,
            &["for-each-ref", "--format=%(upstream)", "refs/heads/test"]
        ),
        ""
    );
    let stale = branch_ops::preview_push_to(&target, source, remote, "stale").unwrap();
    git(root, &["branch", "-f", "test", "main"]);
    assert!(branch_ops::run_remote(&stale).is_err());
    assert!(git(&bare, &["branch", "--list", "stale"]).is_empty());
}

#[test]
fn fast_forward_uses_fetched_upstream_only_and_rejects_stale_or_diverged_refs() {
    let (_dir, target, _) = setup_repo_with_remote();
    let root = &target.root;
    git(root, &["branch", "--track", "test", "origin/main"]);
    let reference = OsStr::new("refs/heads/test");
    git(root, &["commit", "--allow-empty", "-m", "upstream"]);
    git(root, &["push", "origin", "main"]);
    let upstream = git(root, &["rev-parse", "origin/main"]);
    git(root, &["commit", "--allow-empty", "-m", "unpublished"]);
    let current = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("README.md"), "unsaved\n").unwrap();
    git(root, &["remote", "set-url", "origin", "../missing.git"]);
    let snap = read_branches(&target).unwrap();
    git(root, &["branch", "--set-upstream-to=main", "test"]);
    assert!(branch_ops::set_branch_upstream(&snap, reference, None).is_err());
    assert_eq!(
        git(root, &["rev-parse", "--abbrev-ref", "test@{upstream}"]),
        "main"
    );
    git(root, &["branch", "--set-upstream-to=origin/main", "test"]);
    assert!(branch_ops::fast_forward_tracked(&snap, OsStr::new("refs/heads/main")).is_err());
    git(root, &["update-ref", "refs/remotes/origin/main", "main"]);
    assert!(branch_ops::fast_forward_tracked(&snap, reference).is_err());
    git(root, &["update-ref", "refs/remotes/origin/main", &upstream]);
    assert_eq!(
        branch_ops::fast_forward_tracked(&snap, reference).unwrap(),
        upstream
    );
    assert_eq!(git(root, &["rev-parse", "test"]), upstream);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), current);
    assert_eq!(git(root, &["branch", "--show-current"]), "main");
    assert_eq!(
        fs::read_to_string(root.join("README.md")).unwrap(),
        "unsaved\n"
    );
    git(root, &["branch", "-f", "test", "main"]);
    let other = git(
        root,
        &["commit-tree", "HEAD^{tree}", "-p", &upstream, "-m", "other"],
    );
    git(root, &["update-ref", "refs/remotes/origin/main", &other]);
    assert!(branch_ops::fast_forward_tracked(&read_branches(&target).unwrap(), reference).is_err());
    assert_eq!(git(root, &["rev-parse", "test"]), current);
}

#[test]
fn format_patch_exports_only_selected_commit_and_never_clobbers_files() {
    let (dir, target, _) = setup_repo_with_remote();
    let root = &target.root;
    fs::write(root.join("README.md"), "branch change\n").unwrap();
    git(root, &["commit", "-am", "selected tip"]);
    git(root, &["branch", "test"]);
    let oid = git(root, &["rev-parse", "HEAD"]);
    git(root, &["commit", "--allow-empty", "-m", "current only"]);
    let snap = read_branches(&target).unwrap();
    let reference = OsStr::new("refs/heads/test");
    let dest = dir.path().join("tip.patch");
    branch_ops::format_branch_patch(&snap, reference, &dest).unwrap();
    let patch = fs::read_to_string(&dest).unwrap();
    assert!(patch.starts_with(&format!("From {oid} ")));
    assert!(patch.contains("selected tip") && patch.contains("+branch change"));
    assert!(!patch.contains("initial commit") && !patch.contains("current only"));
    fs::write(&dest, "keep").unwrap();
    assert!(branch_ops::format_branch_patch(&snap, reference, &dest).is_err());
    assert_eq!(fs::read_to_string(&dest).unwrap(), "keep");
    git(root, &["branch", "-f", "test", "main"]);
    assert!(
        branch_ops::format_branch_patch(&snap, reference, &dir.path().join("stale.patch")).is_err()
    );
}

#[test]
fn format_patch_does_not_substitute_a_parent_for_a_merge_tip() {
    let (dir, target, _) = setup_repo_with_remote();
    let root = &target.root;
    let reference = OsStr::new("refs/heads/test");
    git(root, &["branch", "test"]);
    let dest = dir.path().join("initial.patch");
    branch_ops::format_branch_patch(&read_branches(&target).unwrap(), reference, &dest).unwrap();
    assert!(fs::read_to_string(dest).unwrap().contains("initial commit"));
    let side = git(
        root,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "side"],
    );
    git(root, &["commit", "--allow-empty", "-m", "main"]);
    let merge = git(
        root,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-p",
            &side,
            "-m",
            "merge",
        ],
    );
    git(root, &["branch", "-f", "test", &merge]);
    let dest = dir.path().join("merge.patch");
    assert!(
        branch_ops::format_branch_patch(&read_branches(&target).unwrap(), reference, &dest)
            .is_err()
    );
    assert!(!dest.exists());
}

#[test]
fn read_branches_includes_local_remote_and_tags() {
    let (_dir, target, _bare) = setup_repo_with_remote();
    let root = &target.root;

    git(root, &["checkout", "-b", "gitbutler/target"]);
    fs::write(root.join("target.txt"), "target\n").unwrap();
    git(root, &["add", "target.txt"]);
    git(root, &["commit", "-m", "target commit"]);
    git(root, &["push", "-u", "origin", "gitbutler/target"]);
    git(root, &["tag", "-a", "v1.0.0", "-m", "release v1"]);
    git(root, &["tag", "light-tag"]);
    git(root, &["checkout", "main"]);

    let snap = read_branches(&target).expect("read_branches");
    assert_eq!(snap.branches().len(), 2);
    assert!(
        snap.branches()
            .iter()
            .any(|b| b.name == OsStr::new("gitbutler/target"))
    );

    let remote_target = snap
        .remote_branches()
        .iter()
        .find(|b| b.name == "origin/gitbutler/target")
        .expect("remote branch present");
    assert_eq!(remote_target.remote, "origin");
    assert_eq!(remote_target.short_name, "gitbutler/target");

    let target_oid = git(root, &["rev-parse", "gitbutler/target"]);
    let annotated = snap
        .tags()
        .iter()
        .find(|t| t.name == "v1.0.0")
        .expect("annotated tag");
    assert_eq!(annotated.oid, target_oid);
    assert!(snap.tags().iter().any(|t| t.name == "light-tag"));
}

#[test]
fn checkout_and_delete_remote_branch() {
    let (_dir, target, bare) = setup_repo_with_remote();
    let root = &target.root;

    // Create a branch on remote only
    git(root, &["checkout", "-b", "fix/remote-only"]);
    fs::write(root.join("fix.txt"), "fix\n").unwrap();
    git(root, &["add", "fix.txt"]);
    git(root, &["commit", "-m", "remote fix"]);
    git(root, &["push", "origin", "fix/remote-only"]);
    git(root, &["checkout", "main"]);
    git(root, &["branch", "-D", "fix/remote-only"]);
    git(root, &["fetch", "origin"]);

    let snap = read_branches(&target).expect("read_branches");
    let remote = snap
        .remote_branches()
        .iter()
        .find(|b| b.name == "origin/fix/remote-only")
        .expect("origin/fix/remote-only");
    checkout_remote_branch(&snap, &remote.reference, "fix/remote-only").expect("checkout remote");

    assert_eq!(git(root, &["branch", "--show-current"]), "fix/remote-only");
    let after = read_branches(&target).expect("read_branches after checkout");
    let local = after
        .branches()
        .iter()
        .find(|b| b.name == OsStr::new("fix/remote-only"))
        .expect("local tracking branch");
    assert_eq!(
        local.upstream.as_deref(),
        Some(OsStr::new("refs/remotes/origin/fix/remote-only"))
    );

    // Delete branch on remote
    delete_remote_branch(&target, "origin", "fix/remote-only").expect("delete remote");
    let remote_heads = git(
        &bare,
        &["for-each-ref", "--format=%(refname)", "refs/heads/"],
    );
    assert!(!remote_heads.contains("refs/heads/fix/remote-only"));
}

#[test]
fn checkout_and_rebase_switches_and_replays_commits() {
    let (_dir, target, _bare) = setup_repo_with_remote();
    let root = &target.root;

    // Feature branch based on initial commit
    git(root, &["checkout", "-b", "feature/a"]);
    fs::write(root.join("feature.txt"), "feature work\n").unwrap();
    git(root, &["add", "feature.txt"]);
    git(root, &["commit", "-m", "feature commit"]);

    // Advance main independently
    git(root, &["checkout", "main"]);
    fs::write(root.join("main.txt"), "main work\n").unwrap();
    git(root, &["add", "main.txt"]);
    git(root, &["commit", "-m", "main advance"]);
    let main_oid = git(root, &["rev-parse", "HEAD"]);

    // Checkout feature/a and rebase onto main while currently on main
    let outcome = rebase_ops::checkout_and_rebase(
        &target,
        OsStr::new("refs/heads/feature/a"),
        OsStr::new("refs/heads/main"),
        false,
    )
    .expect("checkout_and_rebase");

    assert!(matches!(outcome, RebaseOutcome::Completed { .. }));
    assert_eq!(git(root, &["branch", "--show-current"]), "feature/a");
    assert_eq!(git(root, &["rev-parse", "HEAD~1"]), main_oid);
    assert!(root.join("main.txt").exists());
    assert!(root.join("feature.txt").exists());
}

#[test]
fn recent_for_branch_filters_commit_history() {
    let (_dir, target, _bare) = setup_repo_with_remote();
    let root = &target.root;

    git(root, &["checkout", "-b", "branch-a"]);
    fs::write(root.join("a.txt"), "a\n").unwrap();
    git(root, &["add", "a.txt"]);
    git(root, &["commit", "-m", "commit only on branch-a"]);

    git(root, &["checkout", "main"]);
    git(root, &["checkout", "-b", "branch-b"]);
    fs::write(root.join("b.txt"), "b\n").unwrap();
    git(root, &["add", "b.txt"]);
    git(root, &["commit", "-m", "commit only on branch-b"]);

    let all = history::recent_for_branch(root, 50, None).expect("all commits");
    assert_eq!(all.len(), 3);

    let only_a = history::recent_for_branch(root, 50, Some("refs/heads/branch-a"))
        .expect("branch-a commits");
    let subjects_a: Vec<&str> = only_a.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(
        subjects_a,
        vec!["commit only on branch-a", "initial commit"]
    );

    let only_b = history::recent_for_branch(root, 50, Some("refs/heads/branch-b"))
        .expect("branch-b commits");
    let subjects_b: Vec<&str> = only_b.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(
        subjects_b,
        vec!["commit only on branch-b", "initial commit"]
    );

    let a = "refs/heads/branch-a";
    let b = "refs/heads/branch-b";
    let both = history::toggle_log_ref(Some(b), a).unwrap();
    assert_eq!(history::toggle_log_ref(Some(a), b).as_ref(), Some(&both));
    assert_eq!(history::toggle_log_ref(Some(&both), a).as_deref(), Some(b));
    assert_eq!(history::toggle_log_ref(Some(b), b), None);
    let union = history::recent_for_branch(root, 50, Some(&both)).unwrap();
    assert_eq!(union.len(), 3);
    assert_eq!(union[2].subject, "initial commit");
    assert_ne!(union[0].oid, union[1].oid);
    let limited = history::recent_for_branch(root, 2, Some(&both)).unwrap();
    assert_eq!(limited, union[..2]);
    let stale = history::toggle_log_ref(Some(a), "refs/heads/removed").unwrap();
    assert_eq!(
        history::recent_for_branch(root, 50, Some(&stale)).unwrap(),
        only_a
    );
    assert!(
        history::recent_for_branch(root, 50, Some("refs/heads/gone\nrefs/tags/gone"))
            .unwrap()
            .is_empty()
    );
    assert!(history::recent_for_branch(root, 50, Some("HEAD\n--all")).is_err());
}

#[test]
fn compare_with_working_tree_detects_branch_and_disk_changes() {
    let (_dir, target, _bare) = setup_repo_with_remote();
    let root = &target.root;

    let base_oid = git(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("README.md"), "initial\nworking tree line\n").unwrap();

    let files = history::compare_with_working_tree(root, &base_oid).expect("compare working tree");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, Path::new("README.md"));
    assert_eq!(files[0].status, "M");

    let patch =
        history::compare_working_tree_file_diff(root, &base_oid, &files[0]).expect("wt diff");
    assert!(patch.contains("+working tree line"));

    // Sanity check branch snapshot still reads cleanly with dirty worktree
    let snap = branch_ops::read_branches(&target).expect("read_branches dirty");
    assert_eq!(snap.head_oid(), Some(base_oid.as_str()));
}
