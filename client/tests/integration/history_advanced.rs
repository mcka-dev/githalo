use std::{fs, path::Path, process::Command};

use githalo::history;

fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        cmd.env_remove(var);
    }
    let out = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Alice")
        .env("GIT_AUTHOR_EMAIL", "alice@example.invalid")
        .env("GIT_COMMITTER_NAME", "Alice")
        .env("GIT_COMMITTER_EMAIL", "alice@example.invalid")
        .args(["-C"])
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn log_ref_union_deduplicates_ancestors_respects_limits_and_never_falls_back_to_all() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "--initial-branch=main"]);
    git(root, &["config", "commit.gpgSign", "false"]);
    git(root, &["commit", "--allow-empty", "-m", "base"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
    let topic = git(root, &["commit-tree", &tree, "-p", &base, "-m", "topic"]);
    git(root, &["update-ref", "refs/remotes/sample/topic", &topic]);
    git(root, &["update-ref", "refs/tags/topic", &topic]);
    let other = git(root, &["commit-tree", &tree, "-p", &base, "-m", "other"]);
    git(root, &["update-ref", "refs/heads/other", &other]);
    git(root, &["commit", "--allow-empty", "-m", "main"]);
    let unfiltered = history::recent_for_branch(root, 20, None).unwrap();
    assert!(unfiltered.iter().any(|c| c.oid == other));
    let refs = "refs/heads/main\nrefs/tags/topic\nrefs/remotes/sample/topic";
    let all = history::recent_for_branch(root, 20, Some(refs)).unwrap();
    assert_eq!(all.len(), 3);
    assert!(!all.iter().any(|c| c.oid == other));
    assert_eq!(all[2].oid, base);
    assert_eq!(all.iter().filter(|c| c.oid == topic).count(), 1);
    let limited = history::recent_for_branch(root, 2, Some(refs)).unwrap();
    assert_eq!(&limited[..], &all[..2]);
    assert!(
        history::recent_for_branch(root, 20, Some("refs/heads/gone\nrefs/tags/missing"))
            .unwrap()
            .is_empty()
    );
    assert!(history::recent_for_branch(root, 20, Some("HEAD\n--all")).is_err());
}

fn branched_log_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "--initial-branch=main"]);
    git(root, &["config", "commit.gpgSign", "false"]);
    git(root, &["commit", "--allow-empty", "-m", "root"]);
    git(root, &["commit", "--allow-empty", "-m", "shared"]);
    git(root, &["branch", "topic"]);
    git(root, &["commit", "--allow-empty", "-m", "main only"]);
    git(root, &["checkout", "topic"]);
    git(root, &["commit", "--allow-empty", "-m", "topic 1"]);
    git(root, &["commit", "--allow-empty", "-m", "topic 2"]);
    dir
}

#[test]
fn history_index_preserves_topology_and_ref_filters() {
    let dir = branched_log_repo();
    let root = dir.path();
    let merge = git(
        root,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "main",
            "-p",
            "topic",
            "-m",
            "merge",
        ],
    );
    git(root, &["update-ref", "refs/remotes/origin/merged", &merge]);
    for branch in [
        None,
        Some(history::LOCAL_HISTORY),
        Some("refs/heads/main\nrefs/heads/topic"),
        Some("refs/remotes/origin/merged"),
    ] {
        let expected = history::recent_for_branch(root, 20, branch).unwrap();
        let (window, first) = history::HistoryWindow::first(root, branch, 2).unwrap();
        assert!(window.more);
        assert_eq!(&first, &expected[..2]);
        let (end, commits) = window
            .load(root, branch, &first, history::HistoryMove::Last, || false)
            .unwrap();
        assert!(!end.more);
        assert_eq!(commits, expected);
    }
}

#[test]
fn log_ref_unchecking_one_branch_keeps_shared_history_once() {
    let dir = branched_log_repo();
    let root = dir.path();
    let main = "refs/heads/main";
    let topic = "refs/heads/topic";
    let first = history::toggle_log_ref(None, main);
    let both = history::toggle_log_ref(first.as_deref(), topic);
    let commits = history::recent_for_branch(root, 20, both.as_deref()).unwrap();
    let mut subjects: Vec<_> = commits.iter().map(|c| c.subject.as_str()).collect();
    subjects.sort_unstable();
    assert_eq!(
        subjects,
        ["main only", "root", "shared", "topic 1", "topic 2"]
    );

    // Removing even the checked-out branch must not implicitly include HEAD.
    let remaining = history::toggle_log_ref(both.as_deref(), topic);
    let commits = history::recent_for_branch(root, 20, remaining.as_deref()).unwrap();
    assert_eq!(
        commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["main only", "shared", "root"]
    );
}

#[test]
fn log_ref_unchecking_last_branch_restores_all_local_and_remote_commits_and_labels() {
    let dir = branched_log_repo();
    let root = dir.path();
    let remote = git(
        root,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "main",
            "-m",
            "remote only",
        ],
    );
    git(
        root,
        &["update-ref", "refs/remotes/origin/release", &remote],
    );
    git(root, &["update-ref", "refs/tags/v1", &remote]);

    let all = history::recent_for_branch(root, 20, None).unwrap();
    assert_eq!(all.len(), 6);
    let main = "refs/heads/main";
    let selected = history::toggle_log_ref(None, main);
    let filtered = history::recent_for_branch(root, 20, selected.as_deref()).unwrap();
    assert_eq!(filtered.len(), 3);
    assert!(!filtered.iter().any(|c| c.oid == remote));

    let cleared = history::toggle_log_ref(selected.as_deref(), main);
    assert_eq!(cleared, None);
    let restored = history::recent_for_branch(root, 20, cleared.as_deref()).unwrap();
    assert_eq!(restored, all);
    let tip = restored.iter().find(|c| c.oid == remote).unwrap();
    assert!(tip.refs.iter().any(|r| r.name == "origin/release"));
    assert!(tip.refs.iter().any(|r| r.name == "v1"));
}

#[test]
fn selected_log_message_preserves_paragraphs_and_detects_remote_tracking_history() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "--initial-branch=main"]);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Заголовок",
            "-m",
            "Первый абзац\n\nSecond paragraph",
        ],
    );
    let selected = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "New HEAD",
        ],
    );
    let head = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(
        history::commit_message(root, &selected).unwrap(),
        "Заголовок\n\nПервый абзац\n\nSecond paragraph"
    );
    let original = history::commit_message(root, &selected).unwrap();
    let key = "log.useCommitMessage.prefix";
    assert_eq!(
        history::message_for_commit(root, &selected).unwrap(),
        original
    );
    for prefix in ["fixup! ", "[проверка]  ", "", "squash! "] {
        git(root, &["config", key, prefix]);
        assert_eq!(
            history::message_for_commit(root, &selected).unwrap(),
            format!("{prefix}{original}")
        );
        assert_eq!(history::commit_message(root, &selected).unwrap(), original);
        assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    }
    assert!(history::message_for_commit(root, "--all").is_err());
    assert!(history::commit_message(root, "--all").is_err());
    assert!(!history::on_remote_tracking_branch(root, &head).unwrap());
    git(root, &["update-ref", "refs/remotes/origin/main", &head]);
    assert!(history::on_remote_tracking_branch(root, &selected).unwrap());
    assert!(history::on_remote_tracking_branch(root, &head).unwrap());
}

#[test]
fn file_history_blame_and_revision_comparison_work_accurately() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "--initial-branch=main"]);
    for (k, v) in [
        ("user.name", "Alice"),
        ("user.email", "alice@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        git(&root, &["config", "--local", k, v]);
    }
    let root = root.canonicalize().unwrap();

    fs::write(root.join("lib.rs"), "line 1\nline 2\n").unwrap();
    git(&root, &["add", "lib.rs"]);
    git(&root, &["commit", "-m", "c1: create lib"]);
    let c1 = git(&root, &["rev-parse", "HEAD"]);

    fs::write(root.join("other.rs"), "other\n").unwrap();
    git(&root, &["add", "other.rs"]);
    git(&root, &["commit", "-m", "c2: create other"]);

    fs::write(root.join("lib.rs"), "line 1\nline 2 edited\nline 3\n").unwrap();
    git(&root, &["add", "lib.rs"]);
    git(&root, &["commit", "-m", "c3: update lib"]);
    let c3 = git(&root, &["rev-parse", "HEAD"]);

    // 1. File history only includes c3 and c1 (not c2)
    let hist = history::file_history(&root, Path::new("lib.rs")).unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].oid, c3);
    assert_eq!(hist[1].oid, c1);

    // 2. Blame attributes line 1 to c1 and lines 2..3 to c3
    let blame = history::file_blame(&root, &c3, Path::new("lib.rs")).unwrap();
    assert_eq!(blame.len(), 3);
    assert_eq!(blame[0].oid, c1);
    assert_eq!(blame[0].content, "line 1");
    assert_eq!(blame[1].oid, c3);
    assert_eq!(blame[1].content, "line 2 edited");
    assert_eq!(blame[2].oid, c3);
    assert_eq!(blame[2].content, "line 3");

    // 3. Compare arbitrary revisions c1 -> c3
    let files = history::compare_revisions(&root, &c1, &c3).unwrap();
    assert_eq!(files.len(), 2);
    let lib_file = files
        .iter()
        .find(|f| f.path == Path::new("lib.rs"))
        .unwrap();
    let diff = history::compare_file_diff(&root, &c1, &c3, lib_file).unwrap();
    assert!(diff.contains("+line 2 edited"));
    assert!(diff.contains("+line 3"));

    // 4. Custom history limit works
    let limited = history::recent_with_limit(&root, 2).unwrap();
    assert_eq!(limited.len(), 2);
}
