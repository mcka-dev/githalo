use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use async_channel::{Receiver, TryRecvError};
use githalo::{
    repo_admin::{self, WorktreeOpState, WorktreeSyncStrategy},
    staging::{CommitOptions, CommitScope},
    workspace::{
        Action, DailyAction, Panel, RepoOpAction, RepoOpPreview, ShelfAction, Update, Workspace,
        WorktreeId,
    },
};
use tempfile::TempDir;

struct Harness {
    workspace: Workspace,
    updates: Receiver<Update>,
    directory: TempDir,
}

impl Harness {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (workspace, updates) = Workspace::new(directory.path().join("workspace.sqlite3"));
        let mut harness = Self {
            workspace,
            updates,
            directory,
        };
        harness.wait("open workspace", |ws| ws.ready);
        harness
    }

    fn init_main_repo(&mut self, name: &str) -> (WorktreeId, PathBuf) {
        let dir = self.directory.path().join(name);
        let root = repo_admin::init_repository(&dir, Some("main")).unwrap();
        for (k, v) in [
            ("user.name", "Worktree Tester"),
            ("user.email", "worktree-test@example.invalid"),
            ("commit.gpgSign", "false"),
            ("core.autocrlf", "false"),
        ] {
            git(&root, &["config", "--local", k, v]);
        }
        fs::write(root.join("README.md"), "# main\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "initial commit"]);

        self.workspace.dispatch(Action::AddRepo {
            path: root.clone(),
            group: None,
        });
        self.wait("register main repo", |ws| {
            ws.repos.iter().any(|r| r.target.root == root && !r.loading)
        });
        let id = self
            .workspace
            .repos
            .iter()
            .find(|r| r.target.root == root)
            .unwrap()
            .target
            .id;
        (id, root)
    }

    fn wait(&mut self, label: &str, done: impl Fn(&Workspace) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done(&self.workspace) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting to {label}: selected={:?}, message={:?}, daily_err={:?}",
                self.workspace.selected,
                self.workspace.message,
                self.workspace.daily.error,
            );
            match self.updates.try_recv() {
                Ok(update) => self.workspace.apply(update),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
                Err(TryRecvError::Closed) => panic!("workspace channel closed"),
            }
        }
    }
}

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
        .env("GIT_AUTHOR_NAME", "Worktree Tester")
        .env("GIT_AUTHOR_EMAIL", "worktree-test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Worktree Tester")
        .env("GIT_COMMITTER_EMAIL", "worktree-test@example.invalid")
        .args(["-C"])
        .arg(githalo::platform::git_path(root))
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
fn worktree_move_keeps_registration_and_rebinds_the_active_path() {
    let mut harness = Harness::new();
    let (owner_id, _) = harness.init_main_repo("main");
    let owner = harness.workspace.repo(owner_id).unwrap().target.clone();
    let original = repo_admin::add_worktree(
        &owner,
        &harness.directory.path().join("linked"),
        Some("feature"),
        "HEAD",
    )
    .unwrap();
    harness.workspace.dispatch(Action::AddRepo {
        path: original.clone(),
        group: None,
    });
    harness.wait("register linked worktree", |ws| {
        ws.repos
            .iter()
            .any(|r| r.target.root == original && !r.loading)
    });
    let registered = harness
        .workspace
        .repos
        .iter()
        .find(|r| r.target.root == original)
        .unwrap()
        .target
        .clone();
    let saved = harness
        .workspace
        .save_repository_note(registered.clone(), "Keep this note".into());
    harness.wait("save linked worktree note", |ws| {
        ws.repository_note(registered.id).is_some()
    });
    assert_eq!(saved.try_recv().unwrap(), Ok(()));

    harness.workspace.dispatch(Action::Select(owner_id));
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Worktrees));
    harness
        .workspace
        .dispatch(Action::SelectLinkedWorktree(Some(original.clone())));
    harness.wait("select linked worktree", |ws| {
        ws.active_linked
            .as_ref()
            .is_some_and(|linked| !linked.loading)
            && !ws.history_loading
            && !ws.daily.changes_loading
            && !ws.repo_ops.worktree_metrics_loading
    });

    let root = harness.directory.path().canonicalize().unwrap();
    let renamed = root.join("renamed linked");
    harness
        .workspace
        .dispatch(Action::RepoOp(Box::new(RepoOpAction::MoveLinkedWorktree {
            target: owner,
            old_path: original.clone(),
            new_path: renamed.clone(),
        })));
    harness.wait("move and rebind active linked worktree", |ws| {
        !ws.writing(owner_id)
            && ws
                .active_linked
                .as_ref()
                .is_some_and(|linked| linked.target.root == renamed && !linked.loading)
            && ws
                .repo_ops
                .worktrees
                .as_ref()
                .is_some_and(|(_, entries)| entries.iter().any(|entry| entry.path == renamed))
    });
    assert!(!original.exists());
    let first = harness
        .workspace
        .repo(registered.id)
        .unwrap()
        .target
        .clone();
    assert_eq!(first.root, renamed);
    assert_eq!(first.path_revision, registered.path_revision + 1);

    // The pinned linked tree can also be the owner of the move.
    harness.workspace.dispatch(Action::Select(registered.id));
    harness.wait("select pinned worktree", |ws| {
        ws.active_target() == Some(&first)
            && !ws.history_loading
            && !ws.daily.changes_loading
            && !ws.repo_ops.worktree_metrics_loading
    });
    let final_path = root.join("final linked");
    harness
        .workspace
        .dispatch(Action::RepoOp(Box::new(RepoOpAction::MoveLinkedWorktree {
            target: first.clone(),
            old_path: first.root,
            new_path: final_path.clone(),
        })));
    harness.wait("rebind the moved owner", |ws| {
        !ws.writing(registered.id)
            && ws
                .active_target()
                .is_some_and(|target| target.id == registered.id && target.root == final_path)
            && ws.message.is_some()
    });
    assert!(!renamed.exists());
    assert_eq!(harness.workspace.repos.len(), 2);
    assert_eq!(
        harness.workspace.active_target().unwrap().path_revision,
        first.path_revision + 1
    );
    assert_eq!(
        harness
            .workspace
            .repository_note(registered.id)
            .map(|note| note.as_ref()),
        Some("Keep this note"),
    );
}

#[test]
fn worktree_repair_rebinds_registered_and_active_worktree() {
    let mut harness = Harness::new();
    let (owner_id, _) = harness.init_main_repo("main");
    let owner = harness.workspace.repo(owner_id).unwrap().target.clone();
    let original = repo_admin::add_worktree(
        &owner,
        &harness.directory.path().join("linked"),
        Some("feature"),
        "HEAD",
    )
    .unwrap();
    harness.workspace.dispatch(Action::AddRepo {
        path: original.clone(),
        group: None,
    });
    harness.wait("register linked worktree", |ws| {
        ws.repos
            .iter()
            .any(|r| r.target.root == original && !r.loading)
    });
    let registered = harness
        .workspace
        .repos
        .iter()
        .find(|r| r.target.root == original)
        .unwrap()
        .target
        .clone();
    let saved = harness
        .workspace
        .save_repository_note(registered.clone(), "Keep this note".into());
    harness.wait("save linked worktree note", |ws| {
        ws.repository_note(registered.id).is_some()
    });
    assert_eq!(saved.try_recv().unwrap(), Ok(()));
    harness.workspace.dispatch(Action::Select(owner_id));
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Worktrees));
    harness.wait("load worktree list", |ws| {
        ws.repo_ops
            .worktrees
            .as_ref()
            .is_some_and(|(_, entries)| entries.len() == 2)
    });
    harness
        .workspace
        .dispatch(Action::SelectLinkedWorktree(Some(original.clone())));
    harness.wait("select linked worktree", |ws| {
        ws.active_linked
            .as_ref()
            .is_some_and(|linked| !linked.loading)
            && !ws.history_loading
            && !ws.daily.changes_loading
            && !ws.repo_ops.worktree_metrics_loading
    });
    let old_active = harness.workspace.active_target().unwrap().clone();
    let moved = harness.directory.path().join("moved linked");
    // On Windows a background Git reader can briefly hold the directory open.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match fs::rename(&original, &moved) {
            Ok(()) => break,
            Err(error)
                if cfg!(windows)
                    && error.raw_os_error() == Some(32)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("could not move {}: {error}", original.display()),
        }
    }
    let repaired = moved.canonicalize().unwrap();

    harness.workspace.dispatch(Action::RepoOp(Box::new(
        RepoOpAction::RepairLinkedWorktree {
            target: owner,
            old_path: original,
            new_path: moved,
        },
    )));
    harness.wait("repair and reload linked worktree", |ws| {
        !ws.writing(owner_id)
            && ws
                .repo(registered.id)
                .is_some_and(|repo| repo.target.root == repaired)
            && ws
                .active_linked
                .as_ref()
                .is_some_and(|linked| linked.target.root == repaired && !linked.loading)
            && ws.repo_ops.worktrees.as_ref().is_some_and(|(_, entries)| {
                entries
                    .iter()
                    .any(|entry| entry.path == repaired && entry.prunable.is_none())
            })
    });
    assert_eq!(harness.workspace.repos.len(), 2);
    assert_eq!(harness.workspace.selected, Some(owner_id));
    assert_eq!(
        harness
            .workspace
            .repository_note(registered.id)
            .map(|note| note.as_ref()),
        Some("Keep this note"),
    );
    assert_eq!(
        harness
            .workspace
            .repo(registered.id)
            .unwrap()
            .target
            .path_revision,
        registered.path_revision + 1,
    );
    assert_ne!(
        harness.workspace.active_target().unwrap().path_revision,
        old_active.path_revision
    );
    assert_eq!(harness.workspace.active_branch(), Some("feature"));
}

#[test]
fn seamless_linked_worktree_switch_commit_and_fallback_without_polluting_board() {
    let mut harness = Harness::new();
    let (owner_id, main_root) = harness.init_main_repo("main-app");
    let owner_target = harness.workspace.repo(owner_id).unwrap().target.clone();

    // 外部创建一个未注册进 SQLite 列表的 linked worktree（模拟 AI 编程工具派活）
    let wt_path = harness.directory.path().join("main-app-ai-feat");
    let wt_root =
        repo_admin::add_worktree(&owner_target, &wt_path, Some("ai/feat-1"), "HEAD").unwrap();

    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Worktrees));
    harness.wait("load worktrees list and metrics", |ws| {
        !ws.repo_ops.worktrees_loading
            && !ws.repo_ops.worktree_metrics_loading
            && ws
                .repo_ops
                .worktrees
                .as_ref()
                .is_some_and(|(t, list)| t.id == owner_id && list.len() == 2)
    });
    assert_eq!(
        harness
            .workspace
            .repo(owner_id)
            .unwrap()
            .linked_worktree_count,
        1
    );
    // 仓库列表仍只有主仓 1 条，未被污染
    assert_eq!(harness.workspace.repos.len(), 1);

    // 无感切入该关联工作树
    harness
        .workspace
        .dispatch(Action::SelectLinkedWorktree(Some(wt_root.clone())));
    harness.wait("load linked worktree status & history", |ws| {
        ws.active_linked
            .as_ref()
            .is_some_and(|w| !w.loading && w.target.root == wt_root)
            && !ws.history_loading
            && !ws.daily.changes_loading
    });
    assert_eq!(harness.workspace.repos.len(), 1);
    assert_eq!(
        harness.workspace.active_target().map(|t| t.root.as_path()),
        Some(wt_root.as_path())
    );
    assert_eq!(harness.workspace.active_branch(), Some("ai/feat-1"));

    // 在关联工作树内制造文件改动并在 Commit 面板中暂存与提交
    fs::write(wt_root.join("ai_change.txt"), "generated by ai\n").unwrap();
    harness.workspace.dispatch(Action::ShowPanel(Panel::Commit));
    harness
        .workspace
        .dispatch(Action::Daily(DailyAction::ReloadChanges));
    harness.wait("reload linked working changes", |ws| {
        !ws.daily.changes_loading
            && ws
                .daily
                .changes
                .as_ref()
                .is_some_and(|s| s.worktree.root == wt_root && s.unstaged.len() == 1)
    });
    let snap = harness.workspace.daily.changes.clone().unwrap();

    harness
        .workspace
        .dispatch(Action::Daily(DailyAction::BatchStage {
            snapshot: snap.clone(),
            paths: vec![PathBuf::from("ai_change.txt")],
        }));
    harness.wait("stage file in linked worktree", |ws| {
        !ws.writing(owner_id)
            && !ws.daily.changes_loading
            && ws
                .daily
                .changes
                .as_ref()
                .is_some_and(|s| s.worktree.root == wt_root && s.staged.len() == 1)
    });

    let staged_snap = harness.workspace.daily.changes.clone().unwrap();
    harness
        .workspace
        .dispatch(Action::Daily(DailyAction::QuickCommit {
            snapshot: staged_snap,
            scope: CommitScope::AllStaged,
            message: "feat: implement task in linked worktree".into(),
            options: CommitOptions::default(),
        }));
    harness.wait("commit in linked worktree", |ws| {
        !ws.writing(owner_id)
            && !ws.history_loading
            && ws
                .commits
                .first()
                .is_some_and(|c| c.subject == "feat: implement task in linked worktree")
    });
    // 主仓分支 HEAD 应保持未动
    assert_eq!(
        git(&main_root, &["log", "-1", "--pretty=%s"]),
        "initial commit"
    );
    assert_eq!(
        git(&wt_root, &["log", "-1", "--pretty=%s"]),
        "feat: implement task in linked worktree"
    );

    // 移除当前激活的关联工作树并同时强制删除分支，验证自动退回所属主仓库
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Worktrees));
    harness.workspace.dispatch(Action::RepoOp(Box::new(
        RepoOpAction::RemoveLinkedWorktree {
            target: owner_target,
            path: wt_root.clone(),
            force: false,
            delete_branch: Some(("ai/feat-1".into(), true)),
        },
    )));
    harness.wait("remove active linked worktree and fallback to main", |ws| {
        !ws.writing(owner_id)
            && !ws.repo_ops.worktrees_loading
            && ws.active_linked.is_none()
            && ws
                .repo_ops
                .worktrees
                .as_ref()
                .is_some_and(|(_, list)| list.len() == 1)
    });
    assert_eq!(
        harness.workspace.active_target().map(|t| t.root.as_path()),
        Some(main_root.as_path())
    );
    assert!(git(&main_root, &["branch", "--list", "ai/feat-1"]).is_empty());
}

#[test]
fn shelf_operations_work_inside_combined_stash_panel() {
    let mut harness = Harness::new();
    let (owner_id, main_root) = harness.init_main_repo("shelf-combined");
    let target = harness.workspace.repo(owner_id).unwrap().target.clone();

    fs::write(main_root.join("README.md"), "# updated for shelf\n").unwrap();
    harness.workspace.dispatch(Action::ShowPanel(Panel::Stash));
    harness.wait("load combined stash and shelf lists", |ws| {
        !ws.stashes.loading && !ws.shelves.loading
    });

    harness
        .workspace
        .dispatch(Action::Shelf(Box::new(ShelfAction::Shelve {
            target: target.clone(),
            name: "AI WIP Patch".into(),
            paths: vec![PathBuf::from("README.md")],
            keep_local: false,
        })));
    harness.wait("shelve file inside Panel::Stash", |ws| {
        !ws.writing(owner_id)
            && !ws.shelves.loading
            && ws
                .shelves
                .snapshot
                .as_ref()
                .is_some_and(|s| s.entries().len() == 1)
    });
    assert_eq!(
        fs::read_to_string(main_root.join("README.md")).unwrap(),
        "# main\n"
    );

    let snap = harness.workspace.shelves.snapshot.clone().unwrap();
    let entry = snap.entries()[0].clone();
    let file = entry.files[0].clone();
    harness
        .workspace
        .dispatch(Action::Shelf(Box::new(ShelfAction::SelectEntry {
            snapshot: snap.clone(),
            entry: entry.clone(),
        })));
    harness
        .workspace
        .dispatch(Action::Shelf(Box::new(ShelfAction::SelectFile {
            entry: entry.clone(),
            file,
        })));
    harness.wait("load shelf diff inside Panel::Stash", |ws| {
        !ws.shelves.diff_loading && ws.shelves.diff.is_some()
    });
    assert!(
        harness
            .workspace
            .shelves
            .diff
            .as_deref()
            .unwrap()
            .contains("# updated for shelf")
    );

    harness
        .workspace
        .dispatch(Action::Shelf(Box::new(ShelfAction::Unshelve {
            snapshot: snap,
            entry,
            keep_entry: false,
        })));
    harness.wait("unshelve inside Panel::Stash", |ws| {
        !ws.writing(owner_id)
            && !ws.shelves.loading
            && ws
                .shelves
                .snapshot
                .as_ref()
                .is_some_and(|s| s.entries().is_empty())
    });
    assert_eq!(
        fs::read_to_string(main_root.join("README.md")).unwrap(),
        "# updated for shelf\n"
    );
}

#[test]
fn workspace_sync_linked_worktree_triggers_conflict_attention_and_abort_recovers() {
    let mut harness = Harness::new();
    let (owner_id, main_root) = harness.init_main_repo("sync-conflict");
    let owner_target = harness.workspace.repo(owner_id).unwrap().target.clone();

    fs::write(main_root.join("shared.txt"), "base line\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "add shared"]);

    let wt_root = repo_admin::add_worktree(
        &owner_target,
        &harness.directory.path().join("sync-conflict-wt"),
        Some("ai/sync-conf"),
        "HEAD",
    )
    .unwrap();

    fs::write(main_root.join("shared.txt"), "main update\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "main shared update"]);

    fs::write(wt_root.join("shared.txt"), "ai update\n").unwrap();
    git(&wt_root, &["add", "."]);
    git(&wt_root, &["commit", "-m", "ai shared update"]);

    // 切入关联工作树并在 Worktree 面板中触发同步预览与执行
    harness
        .workspace
        .dispatch(Action::SelectLinkedWorktree(Some(wt_root.clone())));
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Worktrees));
    harness.wait("switch to linked worktree & load worktrees", |ws| {
        ws.active_target().is_some_and(|t| t.root == wt_root)
            && !ws.repo_ops.worktrees_loading
            && !ws.repo_ops.worktree_metrics_loading
            && ws
                .repo_ops
                .worktree_metrics
                .get(&wt_root)
                .and_then(|m| m.ahead_behind_main)
                == Some((1, 1))
    });

    let wt_target = harness.workspace.active_target().unwrap().clone();
    harness.workspace.dispatch(Action::RepoOp(Box::new(
        RepoOpAction::PrepareWorktreeSync {
            target: wt_target.clone(),
            base_ref: Some(OsString::from("refs/heads/main")),
            base_oid: None,
            main_base_ref: Some(OsString::from("refs/heads/main")),
            main_base_oid: None,
        },
    )));
    harness.wait("prepare worktree sync preview", |ws| {
        !ws.repo_ops.preparing
            && matches!(ws.repo_ops.preview, Some(RepoOpPreview::WorktreeSync(_)))
    });
    let preview_id = harness.workspace.repo_ops.preview_id;

    let initial_seq = harness.workspace.repo_ops.conflict_attention_seq;
    harness.workspace.dispatch(Action::RepoOp(Box::new(
        RepoOpAction::ExecuteWorktreeSync {
            preview_id,
            strategy: WorktreeSyncStrategy::Rebase,
            autostash: false,
        },
    )));
    harness.wait(
        "execute sync until conflict attention & rebase state ready",
        |ws| {
            !ws.writing(owner_id)
                && ws.repo_ops.conflict_attention_seq > initial_seq
                && ws.repo_ops.rebase_status.is_some()
                && !ws.repo_ops.worktree_metrics_loading
                && ws
                    .repo_ops
                    .worktree_metrics
                    .get(&wt_root)
                    .and_then(|m| m.in_progress)
                    == Some(WorktreeOpState::Rebase)
        },
    );

    assert_eq!(
        harness
            .workspace
            .repo_ops
            .conflict_attention_target
            .as_ref()
            .map(|t| t.root.as_path()),
        Some(wt_root.as_path())
    );
    assert!(
        harness.workspace.repo_ops.worktree_metrics[&wt_root]
            .local_changes
            .is_some_and(|c| c.has_conflicts)
    );
    assert_eq!(
        fs::read_to_string(main_root.join("shared.txt")).unwrap(),
        "main update\n"
    );

    // 从工作区中止冲突同步后应完整恢复且工作树回到空闲状态
    let status = harness.workspace.repo_ops.rebase_status.clone().unwrap();
    harness
        .workspace
        .dispatch(Action::RepoOp(Box::new(RepoOpAction::AbortRebase {
            status,
        })));
    harness.wait("abort rebase and refresh worktree metrics", |ws| {
        !ws.writing(owner_id)
            && ws.repo_ops.rebase_status.is_none()
            && !ws.repo_ops.worktree_metrics_loading
            && ws
                .repo_ops
                .worktree_metrics
                .get(&wt_root)
                .is_some_and(|m| m.in_progress.is_none())
    });
    assert!(
        !harness.workspace.repo_ops.worktree_metrics[&wt_root]
            .local_changes
            .is_some_and(|c| c.has_conflicts)
    );
    assert_eq!(
        fs::read_to_string(wt_root.join("shared.txt")).unwrap(),
        "ai update\n"
    );
}
