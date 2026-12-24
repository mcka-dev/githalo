use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use githalo::{
    conflict_ops::{self, ConflictStrategy},
    rebase_ops::{self, RebaseAbortOutcome, RebaseOutcome, RebaseTodoAction, RebaseTodoItem},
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
        .env("GIT_AUTHOR_NAME", "Rebase Author")
        .env("GIT_AUTHOR_EMAIL", "rebase@example.invalid")
        .env("GIT_COMMITTER_NAME", "Rebase Committer")
        .env("GIT_COMMITTER_EMAIL", "rebase@example.invalid")
        .args(["-C"])
        .arg(root);
    cmd
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = git_cmd(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo(dir: &TempDir, name: &str) -> (WorktreeTarget, PathBuf) {
    let root = dir.path().join(name);
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "--initial-branch=main"]);
    for (k, v) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&root, &["config", "--local", k, v]);
    }
    let root = root.canonicalize().unwrap();
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    (target, root)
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

#[test]
fn standard_rebase_replays_two_commits_onto_another_branch() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    commit_file(&root, "base.txt", "base\n", "base");

    git(&root, &["switch", "-c", "feature"]);
    commit_file(&root, "f1.txt", "f1\n", "feat: one");
    commit_file(&root, "f2.txt", "f2\n", "feat: two");

    git(&root, &["switch", "main"]);
    let main_tip = commit_file(&root, "main.txt", "main\n", "main: advance");

    git(&root, &["switch", "feature"]);
    let preview = rebase_ops::preview_rebase(&target, OsStr::new("refs/heads/main")).unwrap();
    assert_eq!(preview.commits().len(), 2);
    assert_eq!(preview.commits()[0].subject, "feat: one");
    assert_eq!(preview.commits()[1].subject, "feat: two");

    let RebaseOutcome::Completed { new_head_oid } =
        rebase_ops::execute_rebase(&preview, false).unwrap()
    else {
        panic!("expected Completed rebase");
    };
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), new_head_oid);
    assert_eq!(git(&root, &["rev-parse", "HEAD~2"]), main_tip);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "feat: two");
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s", "HEAD^"]),
        "feat: one"
    );
    assert_eq!(rebase_ops::read_state(&target).unwrap(), None);
}

#[test]
fn interactive_rebase_reorders_rewords_squashes_and_drops_commits() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    let base = commit_file(&root, "base.txt", "base\n", "base");
    let c1 = commit_file(&root, "a.txt", "a\n", "first commit");
    let c2 = commit_file(&root, "b.txt", "b\n", "second commit");
    let c3 = commit_file(&root, "c.txt", "c\n", "drop me");
    let c4 = commit_file(&root, "d.txt", "d\n", "squash into first");

    let preview = rebase_ops::preview_interactive(&target, &c1).unwrap();
    assert_eq!(preview.base_oid(), Some(base.as_str()));
    assert_eq!(preview.commits().len(), 4);

    // Reorder: c2 (reworded) -> c1 (picked) + c4 (squashed with custom message), drop c3
    let plan = vec![
        RebaseTodoItem {
            oid: c2,
            action: RebaseTodoAction::Reword("feat: reworded second".into()),
        },
        RebaseTodoItem {
            oid: c1,
            action: RebaseTodoAction::Pick,
        },
        RebaseTodoItem {
            oid: c4,
            action: RebaseTodoAction::Squash(Some("feat: combined first and fourth".into())),
        },
        RebaseTodoItem {
            oid: c3,
            action: RebaseTodoAction::Drop,
        },
    ];

    let RebaseOutcome::Completed { .. } =
        rebase_ops::execute_interactive(&preview, &plan, false).unwrap()
    else {
        panic!("expected Completed interactive rebase");
    };

    let subjects = git(&root, &["log", "--format=%s", &format!("{base}..HEAD")]);
    let lines: Vec<_> = subjects.lines().collect();
    assert_eq!(
        lines,
        vec!["feat: combined first and fourth", "feat: reworded second"]
    );
    assert!(root.join("a.txt").exists());
    assert!(root.join("b.txt").exists());
    assert!(root.join("d.txt").exists());
    assert!(!root.join("c.txt").exists());
    assert_eq!(rebase_ops::read_state(&target).unwrap(), None);
}

#[test]
fn rebase_conflict_recovery_supports_continue_skip_and_abort_across_fresh_reads() {
    fn setup_conflict(dir: &TempDir, name: &str) -> (WorktreeTarget, PathBuf, String) {
        let (target, root) = init_repo(dir, name);
        commit_file(&root, "shared.txt", "v0\n", "base");

        git(&root, &["switch", "-c", "feature"]);
        commit_file(&root, "shared.txt", "feat-1\n", "feat: conflicting step");
        let original_tip = commit_file(&root, "kept.txt", "kept\n", "feat: kept step");

        git(&root, &["switch", "main"]);
        commit_file(&root, "shared.txt", "main-1\n", "main: conflicting edit");

        git(&root, &["switch", "feature"]);
        let preview = rebase_ops::preview_rebase(&target, OsStr::new("refs/heads/main")).unwrap();
        let RebaseOutcome::Stopped { status, .. } =
            rebase_ops::execute_rebase(&preview, false).unwrap()
        else {
            panic!("expected conflict during rebase");
        };
        assert_eq!(status.conflicts(), &[PathBuf::from("shared.txt")]);
        assert_eq!(status.progress(), Some((1, 2)));
        (target, root, original_tip)
    }

    let dir = tempfile::tempdir().unwrap();

    // 1. Fresh read after restart -> resolve via three-way conflict helper -> Continue
    let (target1, root1, _) = setup_conflict(&dir, "continue-case");
    let status1 = rebase_ops::read_state(&target1).unwrap().unwrap();
    assert_eq!(status1.conflicts(), &[PathBuf::from("shared.txt")]);
    let conflict = conflict_ops::read_conflict(&target1, Path::new("shared.txt")).unwrap();
    assert_eq!(conflict.operation_label, "Rebase Conflict");
    conflict_ops::resolve_conflict(&conflict, &ConflictStrategy::KeepBothYoursFirst).unwrap();

    let ready1 = rebase_ops::read_state(&target1).unwrap().unwrap();
    assert!(ready1.conflicts().is_empty());
    let RebaseOutcome::Completed { .. } = rebase_ops::continue_rebase(&ready1).unwrap() else {
        panic!("expected Completed after continue");
    };
    assert_eq!(
        fs::read_to_string(root1.join("shared.txt")).unwrap(),
        "main-1\nfeat-1\n"
    );
    assert!(root1.join("kept.txt").exists());
    assert_eq!(git(&root1, &["symbolic-ref", "--short", "HEAD"]), "feature");
    assert_eq!(rebase_ops::read_state(&target1).unwrap(), None);

    // 2. Fresh read -> Skip conflicting commit, preserve subsequent commit
    let (target2, root2, _) = setup_conflict(&dir, "skip-case");
    let status2 = rebase_ops::read_state(&target2).unwrap().unwrap();
    let RebaseOutcome::Completed { .. } = rebase_ops::skip_rebase(&status2).unwrap() else {
        panic!("expected Completed after skip");
    };
    assert_eq!(
        fs::read_to_string(root2.join("shared.txt")).unwrap(),
        "main-1\n"
    );
    assert!(root2.join("kept.txt").exists());
    assert_eq!(
        git(&root2, &["log", "-1", "--format=%s"]),
        "feat: kept step"
    );
    assert_eq!(rebase_ops::read_state(&target2).unwrap(), None);

    // 3. Fresh read -> Abort restores original branch and tip
    let (target3, root3, orig_tip) = setup_conflict(&dir, "abort-case");
    let status3 = rebase_ops::read_state(&target3).unwrap().unwrap();
    let RebaseAbortOutcome::Aborted { head_oid } = rebase_ops::abort_rebase(&status3).unwrap();
    assert_eq!(head_oid, orig_tip);
    assert_eq!(git(&root3, &["rev-parse", "HEAD"]), orig_tip);
    assert_eq!(git(&root3, &["symbolic-ref", "--short", "HEAD"]), "feature");
    assert_eq!(rebase_ops::read_state(&target3).unwrap(), None);
}

#[test]
fn interactive_rebase_skip_after_conflict_does_not_overwrite_previous_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "irebase-skip");

    commit_file(&root, "base.txt", "v0\n", "c0: base");
    let c1 = commit_file(&root, "a.txt", "a1\n", "c1: add a");
    let c2 = commit_file(&root, "b.txt", "b1\n", "c2: add b");
    let c3 = commit_file(&root, "b.txt", "b2\n", "c3: modify b");

    let preview = rebase_ops::preview_interactive(&target, &c1).unwrap();
    // 顺序调整为：保留 c1，丢弃 c2，保留 c3（c3 修改由 c2 新增的 b.txt，必然触发冲突）
    let items = vec![
        RebaseTodoItem {
            oid: c1,
            action: RebaseTodoAction::Pick,
        },
        RebaseTodoItem {
            oid: c2,
            action: RebaseTodoAction::Drop,
        },
        RebaseTodoItem {
            oid: c3,
            action: RebaseTodoAction::Pick,
        },
    ];
    let outcome = rebase_ops::execute_interactive(&preview, &items, false).unwrap();
    let RebaseOutcome::Stopped { status, .. } = outcome else {
        panic!("expected interactive rebase conflict on c3 after dropping c2");
    };
    let head_at_conflict = git(&root, &["rev-parse", "HEAD"]);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "c1: add a");

    // 跳过冲突提交 c3，绝不能篡改前一条成功重放的 c1
    let RebaseOutcome::Completed { new_head_oid, .. } = rebase_ops::skip_rebase(&status).unwrap()
    else {
        panic!("expected Completed after skipping conflicting commit");
    };
    assert_eq!(new_head_oid, head_at_conflict);
    assert_eq!(git(&root, &["log", "-1", "--format=%s"]), "c1: add a");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\n");
    assert!(!root.join("b.txt").exists());
    assert_eq!(rebase_ops::read_state(&target).unwrap(), None);
}

#[test]
fn edit_and_split_stop_allow_staged_parts_and_continue_after_reload() {
    for split in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (target, root) = init_repo(&dir, "edit");
        commit_file(&root, "zero", "0", "base");
        fs::write(root.join("a"), "A").unwrap();
        git(&root, &["add", "a"]);
        let first = commit_file(&root, "b", "B", "pair");
        let last = commit_file(&root, "end", "E", "end");
        let original = git(&root, &["rev-parse", "HEAD^{tree}"]);
        let preview = rebase_ops::preview_interactive(&target, &first).unwrap();
        let plan = [
            RebaseTodoItem {
                oid: first,
                action: if split {
                    RebaseTodoAction::Split
                } else {
                    RebaseTodoAction::Modify
                },
            },
            RebaseTodoItem {
                oid: last,
                action: RebaseTodoAction::Pick,
            },
        ];
        let result = rebase_ops::execute_interactive(&preview, &plan, false).unwrap();
        assert!(
            matches!(result, RebaseOutcome::Stopped { .. }),
            "{result:?}"
        );
        if !split {
            fs::write(root.join("a"), "modified").unwrap();
        } else {
            let status = rebase_ops::read_state(&target).unwrap().unwrap();
            assert!(status.incomplete());
            assert!(rebase_ops::continue_rebase(&status).is_err());
            rebase_ops::restore_split_index(&status).unwrap();
            assert_eq!(
                git(&root, &["write-tree"]),
                git(&root, &["rev-parse", "main~1^{tree}"])
            );
            assert!(rebase_ops::restore_split_index(&status).is_err());
            git(&root, &["restore", "--staged", "--", "a", "b"]);
        }
        for file in if split { vec!["a", "b"] } else { vec!["a"] } {
            git(&root, &["add", file]);
            let state = rebase_ops::read_state(&target).unwrap().unwrap();
            let snapshot = githalo::staging::changes(&target).unwrap();
            assert!(state.editing());
            rebase_ops::commit_edit(&state, &snapshot, file, !split).unwrap();
            assert!(rebase_ops::commit_edit(&state, &snapshot, file, !split).is_err());
        }
        let status = rebase_ops::read_state(&target).unwrap().unwrap();
        assert!(matches!(
            rebase_ops::continue_rebase(&status).unwrap(),
            RebaseOutcome::Completed { .. }
        ));
        assert_eq!(
            git(&root, &["rev-list", "--count", "HEAD"]),
            if split { "4" } else { "3" }
        );
        assert_eq!(git(&root, &["rev-parse", "HEAD^{tree}"]) == original, split);
    }
}

#[test]
fn recovery_branch_and_bisect_keep_original_head() {
    use githalo::workflows::{Operation, Page, Preview};
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "history");
    let commits = (0..7)
        .map(|i| commit_file(&root, "a", &i.to_string(), &format!("c{i}")))
        .collect::<Vec<_>>();
    let load = |page| Preview::load(target.clone(), page).unwrap();
    let recovery = load(Page::Recovery);
    recovery
        .execute(Operation::Recover {
            oid: commits[1].clone(),
            branch: "rescue".into(),
        })
        .unwrap();
    assert_eq!(git(&root, &["rev-parse", "rescue"]), commits[1]);
    assert!(
        recovery
            .execute(Operation::Recover {
                oid: commits[2].clone(),
                branch: "rescue".into()
            })
            .is_err()
    );
    let start = load(Page::Bisect);
    start.execute(Operation::Start(commits[0].clone())).unwrap();
    assert!(start.execute(Operation::Good).is_err());
    for _ in 0..6 {
        let p = load(Page::Bisect);
        assert!(p.active);
        if let Some(found) = &p.found {
            assert!(found.starts_with(&commits[4]), "{found}");
            let other_page = Preview::page_at(target.clone(), Page::Bisect, 500).unwrap();
            assert!(other_page.rows.is_empty());
            assert!(
                other_page
                    .execute(Operation::Try(commits[5].clone()))
                    .is_err()
            );
            other_page
                .execute(Operation::Try(commits[4].clone()))
                .unwrap();
            let resumed = load(Page::Bisect);
            assert!(resumed.active);
            assert_eq!(resumed.head, commits[4]);
            resumed.execute(Operation::Reset).unwrap();
            assert_eq!(git(&root, &["branch", "--show-current"]), "main");
            assert_eq!(git(&root, &["rev-parse", "HEAD"]), commits[6]);
            return;
        }
        let index = commits.iter().position(|c| *c == p.head).unwrap();
        p.execute(if index >= 4 {
            Operation::Bad
        } else {
            Operation::Good
        })
        .unwrap();
    }
    panic!("bisect did not finish")
}

#[test]
fn staged_pick_honors_literal_names_and_preserves_unselected_files() {
    use githalo::cherry_pick;
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "subset");
    let base = commit_file(&root, "base", "base", "base");
    git(&root, &["switch", "-c", "source"]);
    fs::write(root.join("[a]"), [0, 255, 1]).unwrap();
    git(&root, &["--literal-pathspecs", "add", "[a]"]);
    let oid = commit_file(&root, "a", "other", "add");
    git(&root, &["switch", "main"]);
    let p = cherry_pick::preview(&target, &oid).unwrap();
    let excluded = p
        .files()
        .iter()
        .position(|f| f.path == Path::new("a"))
        .unwrap();
    assert!(cherry_pick::stage_selection(&p, None, &[0, 1].into()).is_err());
    cherry_pick::stage_selection(&p, None, &[excluded].into()).unwrap();
    assert_eq!(fs::read(root.join("[a]")).unwrap(), [0, 255, 1]);
    assert!(!root.join("a").exists());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), base);
    assert!(cherry_pick::stage_selection(&p, None, &Default::default()).is_err());
    git(
        &root,
        &["restore", "--source=HEAD", "--staged", "--worktree", "."],
    );
    cherry_pick::stage_selection(&p, None, &Default::default()).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        git(&root, &["write-tree"]),
        git(&root, &["rev-parse", "source^{tree}"])
    );
}

#[test]
fn limited_clone_fetch_more_then_unshallow() {
    use githalo::{
        repo_admin::{CloneLimits, clone_repository_with_options},
        workflows::{Depth, Operation, Page, Preview},
    };
    let dir = tempfile::tempdir().unwrap();
    let (_, source) = init_repo(&dir, "origin");
    git(&source, &["config", "uploadpack.allowFilter", "true"]);
    for i in 0..5 {
        commit_file(&source, "a", &i.to_string(), "change");
    }
    git(&source, &["branch", "extra"]);
    let dest = dir.path().join("copy");
    assert!(CloneLimits::parse("0", "", false).is_err());
    assert!(CloneLimits::parse("", "-2", false).is_err());
    let root = clone_repository_with_options(
        source.to_str().unwrap(),
        &dest,
        Some("main"),
        None,
        false,
        CloneLimits::parse("1", "1", true).unwrap(),
    )
    .unwrap();
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    assert_eq!(git(&root, &["rev-list", "--count", "HEAD"]), "1");
    assert!(git(&root, &["config", "remote.origin.partialclonefilter"]).starts_with("blob:limit="));
    let state = Preview::load(target, Page::Fetch).unwrap();
    assert!(state.discover_branches("--help").is_err());
    assert_eq!(
        state
            .discover_branches("origin")
            .unwrap()
            .available
            .unwrap()
            .1,
        ["extra"]
    );
    let fetch = |branches: Vec<String>, depth| {
        state.execute(Operation::Fetch {
            remote: "origin".into(),
            branches,
            depth,
        })
    };
    assert!(fetch(vec!["--all".into()], Depth::Configured).is_err());
    fetch(vec![], Depth::Deepen(1.try_into().unwrap())).unwrap();
    assert_eq!(git(&root, &["rev-list", "--count", "HEAD"]), "2");
    fetch(vec![], Depth::Set(3.try_into().unwrap())).unwrap();
    assert_eq!(git(&root, &["rev-list", "--count", "HEAD"]), "3");
    fetch(vec!["extra".into(), "extra".into()], Depth::Configured).unwrap();
    assert!(
        state
            .discover_branches("origin")
            .unwrap()
            .available
            .unwrap()
            .1
            .is_empty()
    );
    assert_eq!(
        git(&root, &["rev-parse", "origin/extra"]),
        git(&source, &["rev-parse", "extra"])
    );
    assert!(git(&root, &["config", "--get-all", "remote.origin.fetch"]).contains("extra"));
    fetch(vec![], Depth::Full).unwrap();
    assert_eq!(
        git(&root, &["rev-parse", "--is-shallow-repository"]),
        "false"
    );
    assert_eq!(git(&root, &["rev-list", "--count", "HEAD"]), "5");
}

#[test]
fn workflow_split_abort_after_reopen_and_modify_step() {
    const REOPEN: &str = "GITHALO_TEST_REOPEN_SPLIT";
    if let Some(root) = std::env::var_os(REOPEN) {
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.into(),
            path_revision: 2,
        };
        let status = rebase_ops::read_state(&target).unwrap().unwrap();
        assert!(status.incomplete());
        assert_eq!(git(&target.root, &["diff", "--name-only"]), "new");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "pause");
    commit_file(&root, "zero", "0", "base");
    let first = commit_file(&root, "new", "contents", "first");
    let second = commit_file(&root, "b", "B", "second");
    let end = commit_file(&root, "c", "C", "third");
    git(&root, &["config", "githalo.autofixup", "true"]);
    for split in [true, false] {
        let preview = rebase_ops::preview_interactive(&target, &first).unwrap();
        assert!(preview.auto_fixup);
        let mut plan = preview
            .commits()
            .iter()
            .map(|c| RebaseTodoItem {
                oid: c.oid.clone(),
                action: RebaseTodoAction::Pick,
            })
            .collect::<Vec<_>>();
        plan[0].action = if split {
            RebaseTodoAction::Split
        } else {
            RebaseTodoAction::Modify
        };
        assert!(matches!(
            rebase_ops::execute_interactive(&preview, &plan, false).unwrap(),
            RebaseOutcome::Stopped { .. }
        ));
        drop(preview);
        let reopened = WorktreeTarget {
            path_revision: 2,
            ..target.clone()
        };
        let state = rebase_ops::read_state(&reopened).unwrap().unwrap();
        if split {
            let result = Command::new(std::env::current_exe().unwrap())
                .arg("workflow_split_abort_after_reopen_and_modify_step")
                .env(REOPEN, &root)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            assert!(state.incomplete());
            assert!(rebase_ops::step(&state).is_err());
            assert_eq!(git(&root, &["diff", "--name-only"]), "new");
            assert!(git(&root, &["diff", "--cached", "--name-only"]).is_empty());
            rebase_ops::abort_rebase(&state).unwrap();
        } else {
            let RebaseOutcome::Stopped { status, .. } = rebase_ops::step(&state).unwrap() else {
                panic!("expected edit")
            };
            assert_eq!(status.stopped_oid(), Some(second.as_str()));
            assert!(status.editing());
            rebase_ops::abort_rebase(&status).unwrap();
        }
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), end);
        assert!(git(&root, &["status", "--porcelain"]).is_empty());
        assert_eq!(fs::read(root.join("new")).unwrap(), b"contents");
    }
}

#[test]
fn workflow_merge_selection_tracks_each_parent() {
    use githalo::cherry_pick;
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "pick");
    commit_file(&root, "file", "base", "base");
    git(&root, &["branch", "side"]);
    for branch in ["main", "side"] {
        git(&root, &["switch", branch]);
        for suffix in ["1", "2"] {
            commit_file(&root, &format!("{branch}{suffix}"), branch, "change");
        }
    }
    git(&root, &["switch", "main"]);
    git(&root, &["merge", "--no-edit", "side"]);
    let oid = git(&root, &["rev-parse", "HEAD"]);
    for (n, from) in [(1, "side"), (2, "main")] {
        git(&root, &["switch", "--detach", &format!("{oid}^{n}")]);
        let before = git(&root, &["rev-parse", "HEAD"]);
        let p = cherry_pick::preview(&target, &oid).unwrap();
        assert_eq!(p.files_for_parent(n).len(), 2);
        cherry_pick::stage_selection(&p, Some(n), &[1].into()).unwrap();
        assert_eq!(
            git(&root, &["diff", "--cached", "--name-only"]),
            format!("{from}1")
        );
        assert!(!root.join(format!("{from}2")).exists());
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
        git(
            &root,
            &["restore", "--source=HEAD", "--staged", "--worktree", "."],
        );
    }
}

#[test]
fn workflow_clone_omits_historical_blob_until_requested_and_detects_unsupported_filter() {
    use githalo::repo_admin::{CloneLimits, clone_repository_with_options};
    let dir = tempfile::tempdir().unwrap();
    let (_, source) = init_repo(&dir, "server");
    let data = "a".repeat(2 * 1024 * 1024);
    commit_file(&source, "file", &data, "big");
    let blob = git(&source, &["rev-parse", "HEAD:file"]);
    git(&source, &["switch", "--detach"]);
    let tagged = commit_file(&source, "tag-only", "value", "tag-only");
    git(&source, &["tag", "old"]);
    git(&source, &["switch", "main"]);
    commit_file(&source, "file", "tiny", "small");
    let mut limits = CloneLimits::parse("", "1", false).unwrap();
    limits.all_tags = true;
    for enabled in [true, false] {
        git(
            &source,
            &[
                "config",
                "uploadpack.allowFilter",
                if enabled { "true" } else { "false" },
            ],
        );
        let dest = dir.path().join(if enabled { "partial" } else { "full" });
        let result = clone_repository_with_options(
            source.to_str().unwrap(),
            &dest,
            None,
            None,
            false,
            limits,
        );
        if enabled {
            let root = result.unwrap();
            assert_eq!(git(&root, &["rev-parse", "refs/tags/old"]), tagged);
            assert!(
                git(
                    &root,
                    &["rev-list", "--objects", "--all", "--missing=print"]
                )
                .contains(&format!("?{blob}"))
            );
            assert_eq!(
                git(&root, &["cat-file", "-s", &blob]),
                data.len().to_string()
            );
            assert!(
                !git(
                    &root,
                    &["rev-list", "--objects", "--all", "--missing=print"]
                )
                .contains(&format!("?{blob}"))
            );
        } else {
            assert!(result.unwrap_err().contains("ignored"));
            assert_eq!(
                git(&dest, &["cat-file", "-s", &blob]),
                data.len().to_string()
            );
        }
    }
}

#[test]
fn workflow_reflog_graph_and_paging_reach_old_revisions() {
    use githalo::{
        history,
        workflows::{Page, Preview},
    };
    use std::{io::Write, process::Stdio};
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "pages");
    let mut child = git_cmd(&root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for i in 0..505 {
        writeln!(
            input,
            "commit refs/heads/main\ncommitter Tester <a@b.c> {} +0000\ndata 3\n{i:03}\n",
            1700000000 + i
        )
        .unwrap();
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    let tip = git(&root, &["rev-parse", "HEAD"]);
    let prev = git(&root, &["rev-parse", "HEAD^"]);
    let mut child = git_cmd(&root)
        .args(["update-ref", "--stdin"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for i in 0..502 {
        writeln!(input, "update refs/heads/recover{i} {tip}").unwrap();
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    for page in [Page::Recovery, Page::Bisect] {
        let first = Preview::load(target.clone(), page).unwrap();
        assert_eq!(first.rows.len(), 500);
        assert!(first.more);
        let next = Preview::page_at(target.clone(), page, 500).unwrap();
        assert!(!next.rows.is_empty());
    }
    let lost = commit_file(&root, "deleted", "file", "lost");
    git(&root, &["reset", "--keep", &prev]);
    let commits = history::recent_for_branch(&root, 10, Some(history::REFLOG_HISTORY)).unwrap();
    assert!(commits.iter().any(|c| c.oid == lost));
}

#[test]
fn root_split_replaces_empty_base_and_allows_abort() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "root");
    fs::write(root.join("a"), "A").unwrap();
    git(&root, &["add", "a"]);
    let first = commit_file(&root, "b", "B", "pair");
    let last = commit_file(&root, "c", "C", "last");
    let tree = git(&root, &["rev-parse", "HEAD^{tree}"]);
    for abort in [true, false] {
        let preview = rebase_ops::preview_interactive(&target, &first).unwrap();
        assert!(!preview.flattens_merges);
        let plan = [
            RebaseTodoItem {
                oid: first.clone(),
                action: RebaseTodoAction::Split,
            },
            RebaseTodoItem {
                oid: last.clone(),
                action: RebaseTodoAction::Pick,
            },
        ];
        let RebaseOutcome::Stopped { status, .. } =
            rebase_ops::execute_interactive(&preview, &plan, false).unwrap()
        else {
            panic!()
        };
        assert!(status.incomplete());
        assert!(rebase_ops::continue_edit(&status, true).is_err());
        if abort {
            rebase_ops::abort_rebase(&status).unwrap();
            assert_eq!(git(&root, &["rev-parse", "HEAD"]), last);
            assert!(git(&root, &["status", "--porcelain"]).is_empty());
            continue;
        }
        for file in ["a", "b"] {
            git(&root, &["add", file]);
            let state = rebase_ops::read_state(&target).unwrap().unwrap();
            rebase_ops::commit_edit(
                &state,
                &githalo::staging::changes(&target).unwrap(),
                file,
                false,
            )
            .unwrap();
        }
        let status = rebase_ops::read_state(&target).unwrap().unwrap();
        rebase_ops::continue_rebase(&status).unwrap();
        assert_eq!(
            git(&root, &["log", "--reverse", "--format=%s"]),
            "a\nb\nlast"
        );
        assert_eq!(git(&root, &["rev-parse", "HEAD^{tree}"]), tree);
    }
}
#[test]
fn flatten_warning_and_autosquash_key_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "flatten");
    let first = commit_file(&root, "a", "a", "base");
    git(&root, &["switch", "-c", "side"]);
    commit_file(&root, "b", "b", "side");
    git(&root, &["switch", "main"]);
    commit_file(&root, "c", "c", "main");
    git(&root, &["merge", "--no-edit", "side"]);
    let merge = git(&root, &["rev-parse", "HEAD"]);
    let preview = || rebase_ops::preview_interactive(&target, &first).unwrap();
    assert!(preview().flattens_merges);
    assert!(
        rebase_ops::preview_interactive(&target, &merge)
            .unwrap()
            .flattens_merges
    );
    for (key, value) in [
        ("rebase.autoSquash", "true"),
        ("git.rebaseInteractive.autoSquash", "false"),
        ("git.rebaseInteractive.autoSquash", "true"),
        ("githalo.autofixup", "false"),
    ] {
        git(&root, &["config", key, value]);
        assert_eq!(preview().auto_fixup, value == "true");
    }
}
#[test]
fn interrupted_partial_clone_retries_only_the_requested_file() {
    use githalo::{
        history,
        repo_admin::{CloneLimits, clone_repository_with_options},
    };
    let dir = tempfile::tempdir().unwrap();
    let (_, server) = init_repo(&dir, "upload");
    let data = (0..180_000)
        .map(|i| format!("{i:06}\n"))
        .collect::<String>();
    let first = commit_file(&server, "large file", &data, "large");
    commit_file(&server, "large file", "small", "small");
    git(&server, &["config", "uploadpack.allowFilter", "true"]);
    let root = clone_repository_with_options(
        server.to_str().unwrap(),
        &dir.path().join("partial"),
        None,
        None,
        false,
        CloneLimits::parse("", "1", false).unwrap(),
    )
    .unwrap();
    let original_url = git(&root, &["remote", "get-url", "origin"]);
    let read = || history::file_content_at_revision(&root, &first, Path::new("large file"));
    git(
        &root,
        &[
            "remote",
            "set-url",
            "origin",
            dir.path().join("offline").to_str().unwrap(),
        ],
    );
    assert!(read().unwrap_err().contains("reopen"));
    git(&root, &["remote", "set-url", "origin", &original_url]);
    interrupt_pack(&dir, &root);
    let history_data = read().unwrap();
    assert_pack_retried(&dir);
    let githalo::project_files::ProjectFileContent::Text {
        content,
        total_bytes,
        ..
    } = history_data
    else {
        panic!()
    };
    assert_eq!(total_bytes, data.len() as u64);
    assert!(data.starts_with(&content) && !content.is_empty());
    assert_eq!(fs::read(root.join("large file")).unwrap(), b"small");
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
}

fn interrupt_pack(dir: &TempDir, root: &Path) {
    // Interrupt the first pack stream after negotiation. The second attempt must start cleanly.
    let script = dir.path().join("interrupted-upload-pack");
    fs::write(
        &script,
        br#"#!/bin/sh
gate=${0%/*}
if test -f "$gate/partial.pack"; then
    echo retry > "$gate/retry"
    exec git-upload-pack "$@"
fi
git-upload-pack "$@" | dd bs=1 count=2048 2>/dev/null | tee "$gate/partial.pack"
exit 1
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(
        git_cmd(root)
            .args(["config", "remote.origin.uploadpack"])
            .arg(githalo::platform::git_path(&script))
            .status()
            .unwrap()
            .success()
    );
}

fn assert_pack_retried(dir: &TempDir) {
    assert!(
        fs::read(dir.path().join("partial.pack"))
            .unwrap()
            .windows(4)
            .any(|s| s == b"PACK")
    );
    assert!(dir.path().join("retry").exists());
}

fn filtered_repo(dir: &TempDir, server: &Path) -> PathBuf {
    use githalo::repo_admin::{CloneLimits, clone_repository_with_options};
    git(server, &["config", "uploadpack.allowFilter", "true"]);
    clone_repository_with_options(
        server.to_str().unwrap(),
        &dir.path().join("filtered"),
        None,
        None,
        false,
        CloneLimits::parse("", "1", false).unwrap(),
    )
    .unwrap()
}

#[test]
fn interrupted_revision_compare_refetches_both_sides_without_touching_index() {
    use githalo::history;
    for mode in ["versions", "working", "local", "single", "parent"] {
        let working = matches!(mode, "working" | "local");
        let dir = tempfile::tempdir().unwrap();
        let (_, server) = init_repo(&dir, "upload");
        let file = "версии файл.txt";
        let middle = (0..165000).map(|i| format!("{i:06}\n")).collect::<String>();
        let a = commit_file(&server, file, &format!("old\n{middle}"), "first");
        let b = commit_file(&server, file, &format!("new\n{middle}"), "second");
        commit_file(&server, file, "work\n", "small");
        let root = filtered_repo(&dir, &server);
        interrupt_pack(&dir, &root);
        if working {
            fs::write(root.join(file), format!("work\n{middle}")).unwrap();
        }
        let original = fs::read(root.join(file)).unwrap();
        let before = git(&root, &["write-tree"]);
        let files = history::compare_revisions(&root, &a, &b).unwrap();
        assert_eq!(files.len(), 1);
        let patch = match mode {
            "working" => history::compare_working_tree_file_diff(&root, &a, &files[0]),
            "local" => history::diff_commit_file_with_local(
                &root,
                std::slice::from_ref(&b),
                &files[0],
                true,
                None,
            )
            .map(|p| p.diff),
            "single" => history::file_diff(&root, &b, &files[0]),
            "parent" => history::file_diff_to_parent(&root, &a, &b, &files[0]),
            _ => history::compare_file_diff(&root, &a, &b, &files[0]),
        }
        .unwrap();
        assert!(patch.contains("-old") && patch.contains(if working { "+work" } else { "+new" }));
        assert_pack_retried(&dir);
        assert_eq!(git(&root, &["write-tree"]), before);
        assert_eq!(fs::read(root.join(file)).unwrap(), original);
    }
}

#[cfg(feature = "desktop")]
#[test]
fn interrupted_image_compare_preserves_exact_bytes_and_pixels() {
    use githalo::image_diff::{Side, Version};
    let dir = tempfile::tempdir().unwrap();
    let (_, server) = init_repo(&dir, "upload");
    let file = "картинка.bmp";
    let mut bmp = std::io::Cursor::new(Vec::new());
    let original = image::RgbImage::from_fn(704, 512, |x, y| {
        image::Rgb([x as u8, y as u8, (x ^ y) as u8])
    });
    original
        .write_to(&mut bmp, image::ImageFormat::Bmp)
        .unwrap();
    let image = bmp.into_inner();
    assert!(image.len() > 1024 * 1024);
    fs::write(server.join(file), &image).unwrap();
    git(&server, &["add", "--", file]);
    git(&server, &["commit", "-m", "image"]);
    let a = git(&server, &["rev-parse", "HEAD"]);
    let b = commit_file(&server, file, "small", "other");
    let root = filtered_repo(&dir, &server);
    let original_url = git(&root, &["remote", "get-url", "origin"]);
    git(
        &root,
        &[
            "remote",
            "set-url",
            "origin",
            dir.path().join("offline").to_str().unwrap(),
        ],
    );
    let mut side = Side {
        version: Version::Commit(a.clone()),
        path: "missing.bmp".into(),
    };
    assert_eq!(
        side.read_bytes(&root).unwrap_err(),
        githalo::image_diff::Problem::Missing
    );
    side.path = file.into();
    assert_eq!(
        side.read_bytes(&root).unwrap_err(),
        githalo::image_diff::Problem::Download
    );
    git(&root, &["remote", "set-url", "origin", &original_url]);
    interrupt_pack(&dir, &root);
    for version in [Version::Parent(b, 1), Version::Commit(a)] {
        let side = Side {
            version,
            path: file.into(),
        };
        assert_eq!(side.read_bytes(&root).unwrap().as_slice(), image.as_slice());
        let pic = side.load(&root).unwrap();
        assert_eq!((pic.width, pic.height), original.dimensions());
        for (src, dst) in original.pixels().zip(pic.pixels.pixels()) {
            assert_eq!(dst.0, [src[2], src[1], src[0], 255]);
        }
    }
    assert_pack_retried(&dir);
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
}

#[test]
fn edit_author_preserves_message_tree_date_and_rejects_stale_plan() {
    for root_commit in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (target, root) = init_repo(&dir, "author");
        if !root_commit {
            commit_file(&root, "zero", "zero", "base");
        }
        let first = commit_file(&root, "a", "A", "Заголовок\n\nBody");
        let last = commit_file(&root, "b", "B", "last");
        let snapshot = git(&root, &["show", "-s", "--format=%T %ai %B", &first]);
        let tree = git(&root, &["rev-parse", "HEAD^{tree}"]);
        let preview = rebase_ops::preview_interactive(&target, &first).unwrap();
        let plan = |author: &str| {
            [
                RebaseTodoItem {
                    oid: first.clone(),
                    action: RebaseTodoAction::EditAuthor(author.into()),
                },
                RebaseTodoItem {
                    oid: last.clone(),
                    action: RebaseTodoAction::Pick,
                },
            ]
        };
        for bad in ["", "a <a>", "<a@b>", "a\nexec true <a@b>", "a <b> <c@d>"] {
            assert!(rebase_ops::execute_interactive(&preview, &plan(bad), false).is_err());
            assert_eq!(git(&root, &["rev-parse", "HEAD"]), last);
        }
        let author = "Иван O'Neil & team <ivan@example.test>";
        assert!(matches!(
            rebase_ops::execute_interactive(&preview, &plan(author), false).unwrap(),
            RebaseOutcome::Completed { .. }
        ));
        assert_eq!(
            git(&root, &["show", "-s", "--format=%an <%ae>", "HEAD^"]),
            author
        );
        assert_eq!(
            git(&root, &["show", "-s", "--format=%T %ai %B", "HEAD^"]),
            snapshot
        );
        assert_eq!(git(&root, &["rev-parse", "HEAD^{tree}"]), tree);
        assert!(rebase_ops::execute_interactive(&preview, &plan(author), false).is_err());
        assert!(git(&root, &["status", "--porcelain"]).is_empty());
    }
}

#[test]
fn edit_author_refusal_preserves_partial_index_worktree_and_external_lock() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "locked");
    git(&root, &["config", "githalo.autostash", "false"]);
    git(&root, &["config", "rebase.autoStash", "false"]);
    let file = "файл.txt";
    let oid = commit_file(&root, file, "base\r\n", "base");
    let preview = rebase_ops::preview_interactive(&target, &oid).unwrap();
    let plan = [RebaseTodoItem {
        oid: oid.clone(),
        action: RebaseTodoAction::EditAuthor("Other <other@example.test>".into()),
    }];
    fs::write(root.join(file), b"staged\r\n").unwrap();
    git(&root, &["add", "--", file]);
    fs::write(root.join(file), b"working\r\n").unwrap();
    let lock = root.join(".git/index.lock");
    for locked in [false, true] {
        if locked {
            fs::write(&lock, b"other process").unwrap();
        }
        assert!(rebase_ops::execute_interactive(&preview, &plan, false).is_err());
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), oid);
        assert_eq!(git(&root, &["show", &format!(":{file}")]), "staged");
        assert_eq!(fs::read(root.join(file)).unwrap(), b"working\r\n");
        assert!(rebase_ops::read_state(&target).unwrap().is_none());
        if locked {
            assert_eq!(fs::read(&lock).unwrap(), b"other process");
        }
    }
}
