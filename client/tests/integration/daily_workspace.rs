use async_channel::{Receiver, TryRecvError};
use githalo::{
    branch_ops::{CheckoutChoice, RemoteOperation},
    repository_settings::{Key, Settings},
    staging::{CommitOptions, CommitScope, DiffSide},
    workspace::{Action, DailyAction, Panel, ReviewKind, Update, Workspace, WorktreeId},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const BUNDLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/git/fixtures/sync.bundle");

fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(["-c", "init.templateDir=", "-C"])
        .arg(root)
        .args(args.iter().map(|arg| githalo::platform::git_location(arg)))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .trim_end_matches('\n')
        .to_owned()
}

struct Case {
    _temp: TempDir,
    root: PathBuf,
    remote: PathBuf,
    ws: Workspace,
    events: Receiver<Update>,
}

impl Case {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        git(&root, &["clone", "-q", "--bare", BUNDLE, "upstream.git"]);
        let remote = root.join("upstream.git");
        let (ws, events) = Workspace::new(root.join("workspace.sqlite3"));
        let mut c = Self {
            _temp: temp,
            root,
            remote,
            ws,
            events,
        };
        c.wait(|w| w.ready);
        c
    }
    fn add(&mut self, name: &str) -> (WorktreeId, PathBuf) {
        git(
            &self.root,
            &[
                "clone",
                "-q",
                "--no-local",
                "--branch",
                "base",
                self.remote.to_str().unwrap(),
                name,
            ],
        );
        let path = self.configure(name);
        self.register(path)
    }
    fn configure(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        for (key, value) in [
            ("user.name", "Workspace Test"),
            ("user.email", "qa@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", ".git/hooks"),
        ] {
            git(&path, &["config", "--local", key, value]);
        }
        path
    }
    fn register(&mut self, path: PathBuf) -> (WorktreeId, PathBuf) {
        self.ws.dispatch(Action::AddRepo {
            path: path.clone(),
            group: None,
        });
        self.wait(|w| w.repos.iter().any(|r| r.target.root == path && !r.loading));
        (
            self.ws
                .repos
                .iter()
                .find(|r| r.target.root == path)
                .unwrap()
                .target
                .id,
            path,
        )
    }
    fn wait(&mut self, mut done: impl FnMut(&Workspace) -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while !done(&self.ws) {
            assert!(
                Instant::now() < end,
                "wait timed out: selection={:?}, message={:?}, error={:?}, notice={:?}",
                self.ws.selected,
                self.ws.message,
                self.ws.daily.error,
                self.ws.daily.notice
            );
            match self.events.try_recv() {
                Ok(e) => self.ws.apply(e),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
                Err(TryRecvError::Closed) => panic!("workspace closed"),
            }
        }
    }
    fn action(&mut self, action: DailyAction) {
        self.ws.dispatch(Action::Daily(action));
    }
    fn checkout_case(&mut self, untracked: bool) -> (WorktreeId, PathBuf) {
        git(
            &self.root,
            &["clone", "-q", "--branch", "base", BUNDLE, "checkout"],
        );
        let path = self.configure("checkout");
        let file = path.join("новый файл.txt");
        if !untracked {
            fs::write(&file, "first\n2\n3\n4\n5\nlast\n").unwrap();
            git(&path, &["add", "."]);
            git(&path, &["commit", "-qm", "start"]);
        }
        git(&path, &["switch", "-qc", "other"]);
        fs::write(&file, "branch\n2\n3\n4\n5\nlast\n").unwrap();
        git(&path, &["add", "."]);
        git(&path, &["commit", "-qm", "other"]);
        git(&path, &["update-ref", "refs/remotes/origin/other", "other"]);
        git(&path, &["switch", "-q", "base"]);
        fs::write(file, "first\n2\n3\n4\n5\nlocal\n").unwrap();
        self.register(path)
    }

    fn checkout_other(&mut self, id: WorktreeId) {
        self.checkout_branch(id, "other");
    }

    fn checkout_branch(&mut self, id: WorktreeId, branch: &str) {
        self.try_checkout_branch(id, branch);
        assert!(self.ws.daily.error.is_none(), "{:?}", self.ws.daily.error);
    }

    fn try_checkout_branch(&mut self, id: WorktreeId, branch: &str) {
        self.action(DailyAction::LoadBranches);
        self.wait(|w| !w.daily.branches_loading && w.daily.branches.is_some());
        self.action(DailyAction::SwitchBranch {
            snapshot: self.ws.daily.branches.clone().unwrap(),
            reference: format!("refs/heads/{branch}").into(),
        });
        self.wait(|w| !w.writing(id));
    }

    fn resolve_checkout(&mut self, id: WorktreeId, choice: CheckoutChoice) {
        let request = self
            .ws
            .daily
            .checkout
            .clone()
            .expect("expected checkout dialog");
        self.action(DailyAction::ResolveCheckout { request, choice });
        self.wait(|w| !w.writing(id));
        assert!(self.ws.daily.checkout.is_none());
    }

    fn open_file(&mut self, side: DiffSide, path: &str) {
        let snapshot = self.ws.daily.changes.clone().unwrap();
        self.action(DailyAction::OpenChange {
            snapshot,
            side,
            path: path.into(),
        });
        self.wait(|w| {
            !w.daily.diff_loading
                && w.daily
                    .diff
                    .as_ref()
                    .is_some_and(|d| d.file.path == Path::new(path))
        });
    }
    fn view_graph_commit(&mut self) {
        self.wait(|w| !w.history_loading && !w.commits.is_empty());
        let oid = self.ws.commits.last().unwrap().oid.clone();
        self.ws.dispatch(Action::SelectCommit(oid.clone()));
        self.ws.dispatch(Action::ShowPanel(Panel::Repositories));
        self.wait(|w| w.selected_commit.as_ref() == Some(&oid) && !w.changes_loading);
        let path = self.ws.changes.first().unwrap().path.clone();
        self.ws.dispatch(Action::SelectFile(path));
        self.wait(|w| !w.diff_loading && w.diff.is_some());
    }
    fn remote_review(&mut self, id: WorktreeId, kind: RemoteOperation) -> u64 {
        let target = self.ws.repo(id).unwrap().target.clone();
        self.action(DailyAction::PrepareRemote {
            target,
            kind,
            branch_ref: None,
        });
        self.wait(|w| !w.daily.preparing);
        self.ws.daily.review.as_ref().expect("remote review").id
    }
}

#[test]
fn a_slow_rejected_hook_does_not_block_switching_or_report_success_in_another_worktree() {
    let mut c = Case::new();
    let (a, path) = c.add("A");
    let (b, _) = c.add("B");
    let head = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("lint.js"), "debugger;\n").unwrap();
    git(&path, &["add", "lint.js"]);
    let hooks = path.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\ntouch .git/checking\ni=0\nwhile [ ! -f .git/release-check ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done\necho lint-rejected >&2\nexit 1\n",
    ).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    c.action(DailyAction::QuickCommit {
        snapshot: c.ws.daily.changes.clone().unwrap(),
        scope: CommitScope::AllStaged,
        message: "pending lint".into(),
        options: CommitOptions::default(),
    });
    c.wait(|w| path.join(".git/checking").exists() || !w.writing(a));
    assert!(c.ws.writing(a));
    c.ws.dispatch(Action::Select(b));
    c.wait(|w| w.daily.changes.as_ref().is_some_and(|s| s.worktree.id == b));
    assert!(c.ws.writing(a));
    fs::write(path.join(".git/release-check"), "").unwrap();
    c.wait(|w| !w.writing(a));
    assert!(c.ws.last_commit.is_none());
    assert!(c.ws.daily.error.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&path, &["diff", "--cached", "--name-only"]), "lint.js");
    c.ws.dispatch(Action::Select(a));
    assert!(
        c.ws.daily
            .error
            .as_deref()
            .is_some_and(|s| s.contains("lint-rejected"))
    );
}

#[test]
fn chosen_unstaged_hunk_commits_only_to_its_reviewed_worktree() {
    let mut c = Case::new();
    let (a, pa) = c.add("A");
    let (b, pb) = c.add("B");
    let b_head = git(&pb, &["rev-parse", "HEAD"]);
    let baseline = (0..90)
        .map(|n| format!("line-{n:02}\n"))
        .collect::<String>();
    fs::write(pa.join("review.txt"), &baseline).unwrap();
    git(&pa, &["add", "--", "review.txt"]);
    git(&pa, &["commit", "-qm", "temporary review fixture"]);
    let original = git(&pa, &["rev-parse", "HEAD"]);
    let staged = baseline.replace("line-04", "already-staged-04");
    let chosen = staged.replace("line-36", "chosen-36");
    let working = chosen.replace("line-74", "still-working-74");
    fs::write(pa.join("review.txt"), &staged).unwrap();
    fs::write(pa.join("another.txt"), "staged separately\n").unwrap();
    git(&pa, &["add", "--", "review.txt", "another.txt"]);
    fs::write(pa.join("review.txt"), &working).unwrap();

    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    c.open_file(DiffSide::Unstaged, "review.txt");
    let diff = c.ws.daily.diff.clone().unwrap();
    assert_eq!(diff.hunks.len(), 2);
    c.action(DailyAction::ReloadChanges);
    c.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
    assert!(Arc::ptr_eq(&diff, c.ws.daily.diff.as_ref().unwrap()));
    let part = diff
        .hunks
        .iter()
        .find(|h| h.text.contains("+chosen-36"))
        .unwrap()
        .id;
    c.action(DailyAction::PrepareCommit {
        snapshot: c.ws.daily.changes.clone().unwrap(),
        diff: Some(diff),
        hunks: vec![part],
        message: "selected hunk\n\nbody".into(),
    });
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    let ReviewKind::Commit { preview, .. } = &review.kind else {
        panic!("expected commit review");
    };
    assert_eq!(preview.files.len(), 1);
    assert!(preview.text.contains("+chosen-36"));
    assert!(
        !preview.text.contains("already-staged-04") && !preview.text.contains("still-working-74")
    );
    let id = review.id;
    c.action(DailyAction::Confirm(id));
    c.action(DailyAction::Confirm(id));
    assert!(c.ws.writing(a));
    c.ws.dispatch(Action::Select(b));
    c.wait(|w| !w.writing(a) && w.daily.changes.as_ref().is_some_and(|s| s.worktree.id == b));
    assert_eq!(c.ws.selected, Some(b));
    assert_eq!(c.ws.daily.notice, None);
    assert_eq!(c.ws.last_commit.as_ref().unwrap().worktree.id, a);
    assert_eq!(git(&pa, &["rev-parse", "HEAD^"]), original);
    assert_eq!(
        git(&pa, &["log", "-1", "--format=%B"]),
        "selected hunk\n\nbody"
    );
    assert_eq!(
        git(&pa, &["show", "HEAD:review.txt"]),
        baseline.replace("line-36", "chosen-36").trim_end()
    );
    assert_eq!(git(&pa, &["show", ":review.txt"]), chosen.trim_end());
    assert_eq!(fs::read_to_string(pa.join("review.txt")).unwrap(), working);
    assert_eq!(
        git(&pa, &["diff", "--cached", "--name-only"]),
        "another.txt\nreview.txt"
    );
    assert_eq!(git(&pb, &["rev-parse", "HEAD"]), b_head);
    assert_eq!(git(&pb, &["status", "--porcelain"]), "");
}

#[test]
fn large_batch_index_actions_refresh_both_lists_and_preserve_unselected_changes() {
    let mut c = Case::new();
    git(&c.root, &["init", "-q", "-b", "main", "batch"]);
    let root = c.configure("batch");
    let paths: Vec<_> = (0..2_048)
        .map(|i| PathBuf::from(format!("src/папка {:02}/file [{i:04}].txt", i / 128)))
        .collect();
    // Exceed the Windows command line budget with a mix of new, modified and deleted files.
    for (i, path) in paths.iter().enumerate() {
        let file = root.join(path);
        if i % 128 == 0 {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
        }
        if i % 3 != 0 {
            fs::write(file, "original\n").unwrap();
        }
    }
    git(&root, &["add", "src"]);
    git(&root, &["commit", "-qm", "batch baseline"]);
    // Keep the number of loose objects small in CI. The timing test uses unique contents.
    let contents = |i: usize| format!("working {}\r\n", i % 16);
    for (i, path) in paths.iter().enumerate() {
        if i % 3 == 2 {
            fs::remove_file(root.join(path)).unwrap();
        } else {
            fs::write(root.join(path), contents(i)).unwrap();
        }
    }
    fs::write(root.join("outside.txt"), "keep staged\n").unwrap();
    git(&root, &["add", "outside.txt"]);
    fs::write(root.join("outside.txt"), "keep unstaged\n").unwrap();
    let index = git(&root, &["write-tree"]);
    let (id, root) = c.register(root);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    let before = c.ws.daily.changes.clone().unwrap();
    assert_eq!(before.unstaged.len(), paths.len() + 1);
    assert_eq!(before.staged.len(), 1);

    c.action(DailyAction::BatchStage {
        snapshot: before.clone(),
        paths: paths.clone(),
    });
    let mut percentages = Vec::new();
    let mut saving = false;
    c.wait(|w| {
        if let Some(active) = w.active_write(id) {
            if let Some(percent) = active.percent {
                assert!(!saving);
                assert!(active.progress.as_deref().unwrap().contains("2048"));
                if percentages.last() != Some(&percent) {
                    percentages.push(percent);
                }
            } else if active.progress.is_some() && !percentages.is_empty() {
                saving = true;
            }
        }
        !w.writing(id) && !w.daily.changes_loading
    });
    assert_eq!(c.ws.daily.error, None);
    assert_eq!(percentages.first(), Some(&0));
    assert!(percentages.len() > 1);
    assert!(percentages.windows(2).all(|p| p[0] < p[1] && p[1] < 100));
    assert!(saving);
    assert!(c.ws.active_write(id).is_none());
    let staged = c.ws.daily.changes.clone().unwrap();
    assert_eq!(staged.unstaged.len(), 1);
    assert_eq!(staged.unstaged[0].path, Path::new("outside.txt"));
    assert_eq!(staged.staged.len(), paths.len() + 1);
    assert!(
        staged
            .staged
            .iter()
            .filter(|f| f.path.starts_with("src"))
            .map(|f| &f.path)
            .eq(&paths)
    );
    assert_eq!(git(&root, &["show", ":outside.txt"]), "keep staged");

    c.action(DailyAction::BatchUnstage {
        snapshot: staged,
        paths: paths.clone(),
    });
    c.wait(|w| w.active_write(id).is_some_and(|a| a.progress.is_some()));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert_eq!(c.ws.daily.error, None);
    let after = c.ws.daily.changes.as_ref().unwrap();
    assert_eq!(after.staged, before.staged);
    assert_eq!(after.unstaged, before.unstaged);
    assert_eq!(git(&root, &["write-tree"]), index);
    assert_eq!(
        fs::read(root.join("outside.txt")).unwrap(),
        b"keep unstaged\n"
    );
    for (i, path) in paths.iter().enumerate() {
        if i % 3 == 2 {
            assert!(!root.join(path).try_exists().unwrap());
        } else {
            assert_eq!(fs::read(root.join(path)).unwrap(), contents(i).as_bytes());
        }
    }
}

#[test]
fn index_actions_refresh_the_diff_and_reject_the_old_hunk_selection() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    let original = (0..70)
        .map(|i| format!("unchanged {i}\n"))
        .collect::<String>();
    fs::write(path.join("split.txt"), &original).unwrap();
    git(&path, &["add", "--", "split.txt"]);
    git(&path, &["commit", "-qm", "temporary index fixture"]);
    let head = git(&path, &["rev-parse", "HEAD"]);
    let content = original
        .replace("unchanged 12\n", "first edit\n")
        .replace("unchanged 54\n", "second edit\n");
    fs::write(path.join("split.txt"), &content).unwrap();
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    c.open_file(DiffSide::Unstaged, "split.txt");
    let diff = c.ws.daily.diff.clone().unwrap();
    let hunk = diff
        .hunks
        .iter()
        .find(|h| h.text.contains("+first edit"))
        .unwrap()
        .id;
    c.action(DailyAction::UpdateIndex {
        diff: diff.clone(),
        hunks: vec![hunk],
    });
    c.wait(|w| {
        !w.writing(id)
            && !w.daily.changes_loading
            && !w.daily.diff_loading
            && w.daily.diff.as_ref().is_some_and(|d| d.hunks.len() == 1)
    });
    let indexed = git(&path, &["show", ":split.txt"]);
    assert!(indexed.contains("first edit") && !indexed.contains("second edit"));
    c.action(DailyAction::UpdateIndex {
        diff,
        hunks: vec![hunk],
    });
    assert!(!c.ws.writing(id) && c.ws.daily.error.is_some());
    assert_eq!(git(&path, &["show", ":split.txt"]), indexed);
    c.open_file(DiffSide::Staged, "split.txt");
    let staged = c.ws.daily.diff.clone().unwrap();
    c.action(DailyAction::UpdateIndex {
        hunks: vec![staged.hunks[0].id],
        diff: staged,
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["diff", "--cached"]), "");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read_to_string(path.join("split.txt")).unwrap(), content);
}

#[test]
fn switching_worktrees_or_changing_the_index_invalidates_a_commit_review() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    let (b, pb) = c.add("B");
    let head = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("a.txt"), "first\n").unwrap();
    git(&path, &["add", "--", "a.txt"]);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);

    let prepare = |c: &mut Case| {
        c.action(DailyAction::PrepareCommit {
            snapshot: c.ws.daily.changes.clone().unwrap(),
            diff: None,
            hunks: vec![],
            message: "old review".into(),
        })
    };
    prepare(&mut c);
    c.wait(|w| !w.daily.preparing);
    let stale = c.ws.daily.review.as_ref().unwrap().id;
    c.ws.dispatch(Action::Select(b));
    c.action(DailyAction::Confirm(stale));
    assert!(!c.ws.writing(id) && !c.ws.writing(b));
    assert_eq!(git(&pb, &["rev-parse", "HEAD"]), head);
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| {
        !w.daily.changes_loading
            && w.daily
                .changes
                .as_ref()
                .is_some_and(|s| s.worktree.id == id)
    });
    prepare(&mut c);
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap().id;
    fs::write(path.join("b.txt"), "staged after preview\n").unwrap();
    git(&path, &["add", "--", "b.txt"]);
    c.action(DailyAction::Confirm(review));
    c.wait(|w| !w.writing(id));
    assert!(c.ws.daily.error.is_some());
    assert!(c.ws.last_commit.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "a.txt\nb.txt"
    );
}

#[test]
fn sync_workspace_reviews_before_writing_and_refreshes_after_a_rejected_push_and_fast_forward() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    let old = git(&path, &["rev-parse", "HEAD"]);
    let new = git(&c.remote, &["rev-parse", "refs/heads/upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &new, &old]);
    let token = c.remote_review(id, RemoteOperation::Sync(Default::default()));
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), old);
    c.action(DailyAction::Confirm(token));
    assert_eq!(
        c.ws.active_write(id).unwrap().kind,
        githalo::workspace::WriteKind::Sync
    );
    c.wait(|w| !w.writing(id) && w.repo(id).unwrap().last_fetch.is_some());
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), new);
    assert_eq!(git(&path, &["rev-parse", "origin/base"]), new);
}

#[test]
fn preview_and_execute_use_separate_pull_and_push_destinations() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    git(&c.root, &["clone", "-q", "--bare", BUNDLE, "fork.git"]);
    let fork = c.root.join("fork.git");
    git(&path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    git(&path, &["config", "branch.base.pushRemote", "fork"]);
    let old = git(&path, &["rev-parse", "HEAD"]);
    let new = git(&c.remote, &["rev-parse", "refs/heads/upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &new, &old]);

    let pull = c.remote_review(id, RemoteOperation::Pull);
    let ReviewKind::Remote(preview) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(preview.remote(), "origin");
    assert_eq!(preview.remote_ref(), "refs/heads/base");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), old);
    c.action(DailyAction::Confirm(pull));
    c.wait(|w| !w.writing(id) && w.repo(id).unwrap().last_fetch.is_some());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), new);
    assert_eq!(git(&fork, &["rev-parse", "refs/heads/base"]), old);

    let push = c.remote_review(id, RemoteOperation::Push);
    let ReviewKind::Remote(preview) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(preview.remote(), "fork");
    assert_eq!(preview.remote_ref(), "refs/heads/base");
    c.action(DailyAction::Confirm(push));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&fork, &["rev-parse", "refs/heads/base"]), new);
    assert_eq!(git(&path, &["status", "--porcelain"]), "");

    c.action(DailyAction::LoadBranches);
    c.wait(|w| !w.daily.branches_loading && w.daily.branches.is_some());
    let snapshot = c.ws.daily.branches.clone().unwrap();
    c.action(DailyAction::CreateBranch {
        snapshot,
        name: "daily/topic".into(),
        checkout: true,
    });
    c.wait(|w| {
        !w.writing(id)
            && w.daily
                .branches
                .as_ref()
                .is_some_and(|s| s.branch_ref() == Some("refs/heads/daily/topic".as_ref()))
    });
    let snapshot = c.ws.daily.branches.clone().unwrap();
    c.action(DailyAction::SwitchBranch {
        snapshot,
        reference: "refs/heads/base".into(),
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["symbolic-ref", "--short", "HEAD"]), "base");
}

#[test]
fn checkout_without_overlap_switches_immediately() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    git(&path, &["restore", "--", "новый файл.txt"]);
    fs::write(path.join("unrelated"), "keep").unwrap();
    c.checkout_other(id);
    assert!(c.ws.daily.checkout.is_none());
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");
    assert_eq!(fs::read_to_string(path.join("unrelated")).unwrap(), "keep");
}

#[test]
fn checkout_tracking_branch_retries_original_target() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    c.action(DailyAction::LoadBranches);
    c.wait(|w| !w.daily.branches_loading && w.daily.branches.is_some());
    c.ws.dispatch(Action::RepoOp(Box::new(
        githalo::workspace::RepoOpAction::CheckoutRemoteBranch {
            snapshot: c.ws.daily.branches.clone().unwrap(),
            remote_ref: "refs/remotes/origin/other".into(),
            local_name: "tracking".into(),
        },
    )));
    c.wait(|w| !w.writing(id));
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert_eq!(c.ws.daily.checkout.as_ref().unwrap().branch(), "tracking");
    c.resolve_checkout(id, CheckoutChoice::Discard);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert_eq!(git(&path, &["branch", "--show-current"]), "tracking");
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/other"
    );
}

#[test]
fn checkout_cancel_preserves_worktree_and_invalidates_request() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    let before = git(&path, &["diff"]);
    c.checkout_other(id);
    let request = c.ws.daily.checkout.clone().unwrap();
    assert_eq!(
        request.paths().collect::<Vec<_>>(),
        [Path::new("новый файл.txt")]
    );
    c.action(DailyAction::CancelReview);
    c.action(DailyAction::ResolveCheckout {
        request,
        choice: CheckoutChoice::Discard,
    });
    assert!(!c.ws.writing(id));
    assert!(c.ws.daily.checkout.is_none());
    assert_eq!(git(&path, &["branch", "--show-current"]), "base");
    assert_eq!(git(&path, &["diff"]), before);
    assert_eq!(git(&path, &["stash", "list"]), "");
}

#[test]
fn checkout_stash_reapplies_edits_and_preserves_older_entry() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    git(&path, &["stash", "push", "-qm", "older"]);
    let old = git(&path, &["rev-parse", "refs/stash"]);
    git(&path, &["stash", "apply"]);
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");
    assert_eq!(
        fs::read_to_string(path.join("новый файл.txt")).unwrap(),
        "branch\n2\n3\n4\n5\nlocal\n"
    );
    assert_eq!(git(&path, &["stash", "list", "--format=%H"]), old);
    assert!(!Settings::load(&path).unwrap().local(Key::CheckoutAutoStash));
}

#[test]
fn checkout_auto_stash_is_local_reapplies_changes_and_can_be_disabled() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStashAndRemember);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert_eq!(
        git(
            &path,
            &["config", "--local", "--get", "githalo.checkoutautostash"]
        ),
        "true"
    );
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");

    // The local edit at the end of the file also blocks the return trip.
    c.checkout_branch(id, "base");
    assert!(c.ws.daily.checkout.is_none());
    assert_eq!(git(&path, &["branch", "--show-current"]), "base");
    assert_eq!(
        fs::read_to_string(path.join("новый файл.txt")).unwrap(),
        "first\n2\n3\n4\n5\nlocal\n"
    );
    assert_eq!(git(&path, &["stash", "list"]), "");

    let mut other = Case::new();
    let (other_id, other_path) = other.checkout_case(false);
    other.checkout_other(other_id);
    assert!(other.ws.daily.checkout.is_some());
    assert!(
        !Settings::load(&other_path)
            .unwrap()
            .local(Key::CheckoutAutoStash)
    );

    let linked = c.root.join("linked");
    git(
        &path,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let settings = Settings::load(&linked).unwrap();
    assert_eq!(settings.value(Key::CheckoutAutoStash), "true");
    settings
        .save([(Key::CheckoutAutoStash, "false".into())].into(), false)
        .unwrap();
    c.checkout_other(id);
    assert!(c.ws.daily.checkout.is_some());
    assert_eq!(git(&path, &["branch", "--show-current"]), "base");
}

#[test]
fn checkout_auto_stash_keeps_the_stash_on_restore_conflict() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    Settings::load(&path)
        .unwrap()
        .save([(Key::CheckoutAutoStash, "true".into())].into(), false)
        .unwrap();
    fs::write(path.join("новый файл.txt"), "conflicting\n").unwrap();
    c.try_checkout_branch(id, "other");
    assert!(c.ws.daily.checkout.is_none());
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");
    let saved = git(&path, &["rev-parse", "refs/stash"]);
    assert!(c.ws.daily.error.as_deref().unwrap().contains(&saved));
    assert_eq!(
        git(&path, &["show", "refs/stash:новый файл.txt"]),
        "conflicting"
    );
}

#[test]
fn checkout_auto_stash_never_runs_on_unrelated_changes() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    git(
        &path,
        &["config", "--local", "githalo.checkoutautostash", "true"],
    );
    git(&path, &["restore", "--", "новый файл.txt"]);
    fs::write(path.join("unrelated"), "local edit").unwrap();
    git(&path, &["add", "unrelated"]);
    // Prevent any attempt to create a stash, while leaving checkout available.
    fs::write(path.join(".git/refs/stash.lock"), "").unwrap();
    c.checkout_other(id);
    assert!(c.ws.daily.checkout.is_none());
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");
    assert_eq!(git(&path, &["show", ":unrelated"]), "local edit");
}

#[test]
fn checkout_stash_restore_conflict_keeps_recoverable_copy() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    fs::write(path.join("новый файл.txt"), "conflicting\n").unwrap();
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");
    let saved = git(&path, &["rev-parse", "refs/stash"]);
    assert_eq!(c.ws.repo_ops.conflict_attention_seq, 1);
    assert_eq!(
        c.ws.repo_ops.conflict_attention_target.as_ref(),
        Some(&c.ws.repo(id).unwrap().target)
    );
    assert!(c.ws.daily.error.as_deref().unwrap().contains(&saved));
    assert_eq!(
        git(&path, &["show", "refs/stash:новый файл.txt"]),
        "conflicting"
    );
}

#[test]
fn delete_working_conflict_and_untracked_file_refreshes_the_list_without_staging() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    let name = "новый файл.txt";
    fs::write(path.join(name), "conflicting\n").unwrap();
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    let stages = git(&path, &["ls-files", "-u"]);
    assert!(!stages.is_empty());
    fs::write(path.join("new.txt"), "untracked\n").unwrap();
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.action(DailyAction::ReloadChanges);
    c.wait(|w| {
        !w.daily.changes_loading
            && w.daily
                .changes
                .as_ref()
                .is_some_and(|s| s.unstaged.len() == 2)
    });
    c.action(DailyAction::LocalFiles {
        snapshot: c.ws.daily.changes.clone().unwrap(),
        paths: vec![name.into(), "new.txt".into()],
        operation: githalo::staging::FileOperation::Delete,
        message: String::new(),
    });
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert!(!path.join(name).exists() && !path.join("new.txt").exists());
    assert_eq!(git(&path, &["ls-files", "-u"]), stages);
    let snapshot = c.ws.daily.changes.as_ref().unwrap();
    assert_eq!(snapshot.unstaged.len(), 1);
    let missing = &snapshot.unstaged[0];
    assert!(!snapshot.can_delete_entry(&missing.path, &missing.kind));
}

#[test]
fn group_discard_and_stage_preserve_unselected_conflicts_and_refresh_badge() {
    use githalo::staging::ConflictSelection;
    use githalo::workspace::RepoOpAction;

    let mut c = Case::new();
    git(&c.root, &["init", "-q", "multi"]);
    let root = c.configure("multi");
    let names = ["one [1].txt", "два файла.txt", "one 1.txt", "last.txt"];
    for (text, message) in [
        ("base\n", "base"),
        ("incoming\n", "stash"),
        ("ours\n", "ours"),
    ] {
        for name in names {
            fs::write(root.join(name), text).unwrap();
        }
        git(&root, &["add", "-A"]);
        if message == "stash" {
            git(&root, &["stash", "push"]);
        } else {
            git(&root, &["commit", "-qm", message]);
        }
    }
    assert!(
        !Command::new("git")
            .current_dir(&root)
            .args(["stash", "apply"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let stash = git(&root, &["rev-parse", "refs/stash"]);
    fs::remove_file(root.join(names[1])).unwrap();
    fs::remove_file(root.join(names[3])).unwrap();
    fs::write(root.join("outside.txt"), "keep staged\n").unwrap();
    git(&root, &["add", "outside.txt"]);
    fs::write(root.join("outside.txt"), "keep unstaged\n").unwrap();
    let outside = git(&root, &["ls-files", "-u", "--", names[2]]);
    assert!(!outside.is_empty());
    let (id, root) = c.register(root);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.action(DailyAction::ReloadChanges);
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    let snapshot = c.ws.daily.changes.clone().unwrap();
    let preview = Arc::new(
        ConflictSelection::prepare(snapshot, vec![names[0].into(), names[1].into()]).unwrap(),
    );
    assert!(preview.can_discard() && !preview.can_stage() && preview.includes_deletion());
    assert!(preview.stage().is_err());
    c.ws.dispatch(Action::RefreshActive);
    c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::DiscardConflicts(
        preview,
    ))));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    for name in &names[..2] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap().trim(), "ours");
        assert_eq!(
            git(&root, &["rev-parse", &format!(":{name}")]),
            git(&root, &["rev-parse", &format!("HEAD:{name}")])
        );
    }
    assert_eq!(git(&root, &["ls-files", "-u", "--", names[2]]), outside);
    assert!(c.ws.repo(id).unwrap().local_changes.unwrap().has_conflicts);
    assert!(!root.join(names[3]).exists());

    fs::write(root.join(names[2]), "merged\n").unwrap();
    let snapshot = c.ws.daily.changes.clone().unwrap();
    let preview = Arc::new(
        ConflictSelection::prepare(snapshot, vec![names[2].into(), names[3].into()]).unwrap(),
    );
    assert!(preview.can_stage() && preview.includes_deletion());
    c.ws.dispatch(Action::RefreshActive);
    c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::StageConflicts(
        preview,
    ))));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert!(!c.ws.repo(id).unwrap().local_changes.unwrap().has_conflicts);
    assert!(git(&root, &["ls-files", "-u"]).is_empty());
    assert_eq!(git(&root, &["show", ":one 1.txt"]), "merged");
    assert_eq!(
        git(
            &root,
            &["diff", "--cached", "--diff-filter=D", "--name-only"]
        ),
        names[3]
    );
    assert_eq!(git(&root, &["show", ":outside.txt"]), "keep staged");
    assert_eq!(
        fs::read(root.join("outside.txt")).unwrap(),
        b"keep unstaged\n"
    );
    assert_eq!(git(&root, &["rev-parse", "refs/stash"]), stash);
}

#[test]
fn stash_solver_stages_each_strategy_once_and_only_clears_the_last_badge() {
    use githalo::conflict_ops::{BlockChoice, ConflictStrategy::*, choose_next_block};
    use githalo::workspace::RepoOpAction;

    let mut c = Case::new();
    git(&c.root, &["init", "-q", "solver"]);
    let root = c.configure("solver");
    let cases = [
        ("ours", AcceptYours, "ours"),
        ("theirs", AcceptTheirs, "stash"),
        ("ours first", KeepBothYoursFirst, "ours\nstash"),
        ("theirs first", KeepBothTheirsFirst, "stash\nours"),
        ("manual", CustomContent("edited\n".into()), "edited"),
        ("blocks", CustomContent(String::new()), "ours\nstash"),
    ];
    for version in ["base", "stash", "ours"] {
        for (name, ..) in &cases {
            fs::write(root.join(name), format!("before\n{version}\nafter\n")).unwrap();
        }
        if version == "stash" {
            git(&root, &["stash", "push"]);
        } else {
            git(&root, &["add", "-A"]);
            git(&root, &["commit", "-qm", version]);
        }
    }
    let stash = git(&root, &["rev-parse", "refs/stash"]);
    let (id, root) = c.register(root);
    c.ws.dispatch(Action::ShowPanel(Panel::Stash));
    c.wait(|w| !w.stashes.loading && w.stashes.selected.is_some());
    c.ws.dispatch(Action::Stash(Box::new(
        githalo::workspace::StashAction::Restore {
            snapshot: c.ws.stashes.snapshot.clone().unwrap(),
            entry: c.ws.stashes.selected.clone().unwrap(),
            mode: githalo::stash::StashRestoreMode::Pop {
                restore_index: true,
            },
        },
    )));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert!(
        c.ws.daily
            .error
            .as_deref()
            .is_some_and(|e| e.contains(&stash))
    );
    assert!(c.ws.repo(id).unwrap().local_changes.unwrap().has_conflicts);
    assert_eq!(c.ws.repo_ops.conflict_attention_seq, 1);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    let count = cases.len();
    for (i, (name, mut strategy, expected)) in cases.into_iter().enumerate() {
        c.open_file(DiffSide::Unstaged, name);
        c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::OpenConflict {
            target: c.ws.repo(id).unwrap().target.clone(),
            path: name.into(),
        })));
        c.wait(|w| !w.repo_ops.conflict_loading);
        let conflict = c.ws.repo_ops.conflict.clone().unwrap();
        let text = conflict.editable_working_copy().unwrap();
        assert!(text.contains("<<<<<<<"));
        if name == "blocks" {
            strategy = CustomContent(choose_next_block(text, BlockChoice::Both).unwrap());
        }
        c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::ResolveConflict {
            conflict,
            strategy,
        })));
        assert!(c.ws.writing(id));
        c.wait(|w| !w.writing(id) && !w.daily.changes_loading && !w.daily.diff_loading);
        assert!(c.ws.daily.error.is_none(), "{name}: {:?}", c.ws.daily.error);
        let result = if name == "manual" {
            expected.into()
        } else {
            format!("before\n{expected}\nafter")
        };
        assert_eq!(git(&root, &["show", &format!(":{name}")]), result);
        assert_eq!(
            fs::read_to_string(root.join(name)).unwrap(),
            format!("{result}\n")
        );
        assert!(git(&root, &["ls-files", "-u", "--", name]).is_empty());
        assert_eq!(git(&root, &["rev-parse", "refs/stash"]), stash);
        assert_eq!(c.ws.daily.changes_summary.has_conflicts, i + 1 < count);
        assert_eq!(
            c.ws.repo(id).unwrap().local_changes.unwrap().has_conflicts,
            i + 1 < count
        );
    }
    assert!(git(&root, &["ls-files", "-u"]).is_empty());
    assert_eq!(c.ws.daily.changes.as_ref().unwrap().staged.len(), count - 1);
}

#[test]
fn confirmed_stash_discard_survives_activation_and_keeps_nested_repository() {
    use githalo::conflict_ops::ConflictAction::*;
    use githalo::workspace::RepoOpAction;
    let mut c = Case::new();
    let (id, root) = c.checkout_case(false);
    let name = "новый файл.txt";
    git(&root, &["init", "-q", "submodule2"]);
    fs::write(root.join("submodule2/local"), "preserve").unwrap();
    fs::write(root.join(name), "local\n").unwrap();
    c.checkout_other(id);
    assert_eq!(
        c.ws.daily
            .checkout
            .as_ref()
            .unwrap()
            .paths()
            .collect::<Vec<_>>(),
        [Path::new(name)]
    );
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    let stash = git(&root, &["rev-parse", "refs/stash"]);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    c.open_file(DiffSide::Unstaged, name);
    for action in [TakeTheirs, Recreate, RestoreHead] {
        let diff = c.ws.daily.diff.clone().unwrap();
        assert!(diff.conflict.as_ref().unwrap().allows(action));
        if action != Recreate {
            assert!(
                fs::read_to_string(root.join(name))
                    .unwrap()
                    .contains("<<<<<<<")
            );
        }
        // Returning from a prompt can start or even finish a refresh before submission.
        c.ws.dispatch(Action::RefreshActive);
        assert!(c.ws.daily.changes_loading);
        if action == TakeTheirs {
            c.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
            assert_eq!(diff.conflict, c.ws.daily.diff.as_ref().unwrap().conflict);
        }
        c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::ConflictAction {
            diff,
            action,
        })));
        assert!(c.ws.writing(id), "{action:?}: {:?}", c.ws.daily.error);
        c.wait(|w| !w.writing(id) && !w.daily.changes_loading && !w.daily.diff_loading);
        assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
        if action == TakeTheirs {
            assert_eq!(fs::read(root.join(name)).unwrap(), b"local\n");
        }
        assert_eq!(
            c.ws.repo(id).unwrap().local_changes.unwrap().has_conflicts,
            action != RestoreHead
        );
        assert_eq!(git(&root, &["rev-parse", "refs/stash"]), stash);
    }
    assert!(git(&root, &["ls-files", "-u"]).is_empty());
    assert_eq!(git(&root, &["status", "--porcelain"]), "?? submodule2/");
    assert_eq!(
        fs::read(root.join(name)).unwrap(),
        b"branch\n2\n3\n4\n5\nlast\n"
    );
    assert_eq!(
        fs::read(root.join("submodule2/local")).unwrap(),
        b"preserve"
    );
    assert!(c.ws.daily.diff.is_none());
    assert!(!c.ws.daily.changes_summary.has_conflicts);
}

#[test]
fn discard_missing_stash_conflict_restores_head_and_clears_repo_badge() {
    use githalo::conflict_ops::ConflictAction;
    use githalo::workspace::RepoOpAction;

    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    let name = "новый файл.txt";
    let file = path.join(name);
    fs::write(&file, "conflicting\n").unwrap();
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    let stash = git(&path, &["rev-parse", "refs/stash"]);
    assert!(!git(&path, &["ls-files", "-u"]).is_empty());
    fs::remove_file(&file).unwrap();
    fs::write(path.join("keep.txt"), "untracked\n").unwrap();
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.action(DailyAction::ReloadChanges);
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    c.open_file(DiffSide::Unstaged, name);
    let diff = c.ws.daily.diff.clone().unwrap();
    assert!(diff.conflict.as_ref().unwrap().working_file_missing());
    assert!(c.ws.repo(id).unwrap().local_changes.unwrap().has_conflicts);
    c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::ConflictAction {
        diff,
        action: ConflictAction::RestoreHead,
    })));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
    assert_eq!(
        git(&path, &["hash-object", "--", name]),
        git(&path, &["rev-parse", &format!("HEAD:{name}")])
    );
    assert!(git(&path, &["ls-files", "-u"]).is_empty());
    assert!(git(&path, &["diff", "--cached", "--name-only"]).is_empty());
    assert_eq!(git(&path, &["rev-parse", "refs/stash"]), stash);
    assert_eq!(fs::read(path.join("keep.txt")).unwrap(), b"untracked\n");
    let counts = c.ws.repo(id).unwrap().local_changes.unwrap();
    assert_eq!(counts.files, 1);
    assert!(!counts.has_conflicts);
}

#[test]
fn stash_conflict_preview_take_recreate_and_stage_are_separate() {
    use githalo::conflict_ops::{ConflictAction::*, apply_conflict_action};
    use githalo::workspace::RepoOpAction;
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    let name = "новый файл.txt";
    let file = path.join(name);
    fs::write(&file, "conflicting\n").unwrap();
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    let stash = git(&path, &["rev-parse", "refs/stash"]);
    let stages = git(&path, &["ls-files", "-u"]);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    c.open_file(DiffSide::Unstaged, name);
    let original = c.ws.daily.diff.clone().unwrap();
    assert!(
        original.text.contains("@@ -") && original.text.contains("+<<<<<<<"),
        "{}",
        original.text
    );
    assert!(apply_conflict_action(&original, Stage).is_err());
    for action in [TakeTheirs, TakeOurs, Recreate, TakeTheirs, Stage] {
        let diff = c.ws.daily.diff.clone().unwrap();
        assert!(diff.conflict.as_ref().unwrap().allows(action));
        c.ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::ConflictAction {
            diff,
            action,
        })));
        c.wait(|w| !w.writing(id) && !w.daily.changes_loading && !w.daily.diff_loading);
        assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
        if action != Stage {
            assert_eq!(git(&path, &["ls-files", "-u"]), stages);
            let current = c.ws.daily.diff.as_ref().unwrap().conflict.as_ref().unwrap();
            if action == Recreate {
                assert!(fs::read_to_string(&file).unwrap().contains("<<<<<<<"));
                assert!(!current.allows(Stage));
            } else {
                assert!(current.matches_side(action));
                assert!(!current.allows(action));
                assert!(current.allows(Stage));
                assert!(apply_conflict_action(&original, Recreate).is_err());
            }
        }
    }
    assert!(git(&path, &["ls-files", "-u"]).is_empty());
    assert_eq!(git(&path, &["show", ":новый файл.txt"]), "conflicting");
    assert_eq!(git(&path, &["rev-parse", "refs/stash"]), stash);
}

#[test]
fn checkout_discard_only_listed_files_even_with_staged_and_untracked_changes() {
    for untracked in [false, true] {
        let mut c = Case::new();
        let (id, path) = c.checkout_case(untracked);
        if !untracked {
            git(&path, &["add", "."]);
            fs::write(path.join("новый файл.txt"), "additional edit").unwrap();
        }
        fs::write(path.join("unrelated"), "keep").unwrap();
        git(&path, &["add", "unrelated"]);
        fs::write(path.join("unrelated"), "keep too").unwrap();
        c.checkout_other(id);
        assert_eq!(
            c.ws.daily.checkout.as_ref().unwrap().includes_untracked(),
            untracked
        );
        c.resolve_checkout(id, CheckoutChoice::Discard);
        assert!(c.ws.daily.error.is_none(), "{:?}", c.ws.daily.error);
        assert_eq!(git(&path, &["branch", "--show-current"]), "other");
        assert_eq!(git(&path, &["show", ":unrelated"]), "keep");
        assert_eq!(
            fs::read_to_string(path.join("unrelated")).unwrap(),
            "keep too"
        );
        assert_eq!(git(&path, &["status", "--porcelain"]), "AM unrelated");
    }
}

#[test]
fn checkout_staged_collision_keeps_both_layers_and_allows_apply_without_index() {
    use githalo::stash::StashRestoreMode;
    use githalo::workspace::StashAction;

    let mut c = Case::new();
    let (id, root) = c.checkout_case(false);
    let name = "новый файл.txt";
    fs::write(root.join(name), "staged edit\n").unwrap();
    git(&root, &["add", "--", name]);
    fs::write(root.join(name), "working edit\n").unwrap();
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    assert_eq!(git(&root, &["branch", "--show-current"]), "other");
    let saved = git(&root, &["rev-parse", "refs/stash"]);
    assert_eq!(
        git(&root, &["show", &format!("refs/stash^2:{name}")]),
        "staged edit"
    );
    assert_eq!(
        git(&root, &["show", &format!("refs/stash:{name}")]),
        "working edit"
    );
    assert!(
        c.ws.daily
            .error
            .as_deref()
            .is_some_and(|e| e.contains(&saved))
    );
    // Applying the index patch failed before the three-way merge. No conflict exists yet.
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    assert_eq!(c.ws.repo_ops.conflict_attention_seq, 0);
    c.ws.dispatch(Action::ShowPanel(Panel::Stash));
    c.wait(|w| !w.stashes.loading && w.stashes.selected.is_some());
    c.ws.dispatch(Action::Stash(Box::new(StashAction::Restore {
        snapshot: c.ws.stashes.snapshot.clone().unwrap(),
        entry: c.ws.stashes.selected.clone().unwrap(),
        mode: StashRestoreMode::Apply {
            restore_index: false,
        },
    })));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);
    assert_eq!(c.ws.repo_ops.conflict_attention_seq, 1);
    assert_eq!(git(&root, &["show", &format!(":3:{name}")]), "working edit");
    assert_eq!(git(&root, &["rev-parse", "refs/stash"]), saved);
    assert!(c.ws.daily.changes_summary.has_conflicts);
}

#[test]
fn shared_auto_stash_checkout_respects_untracked_opt_in() {
    for include in [false, true] {
        let mut c = Case::new();
        let (id, path) = c.checkout_case(true);
        git(&path, &["config", "githalo.autostash", "true"]);
        git(
            &path,
            &[
                "config",
                "githalo.autostashuntracked",
                if include { "true" } else { "false" },
            ],
        );
        c.try_checkout_branch(id, "other");
        if include {
            assert_eq!(git(&path, &["branch", "--show-current"]), "other");
            assert!(c.ws.daily.error.is_some());
            assert!(git(&path, &["show", "refs/stash^3:новый файл.txt"]).ends_with("local"));
        } else {
            assert!(c.ws.daily.checkout.is_some());
            assert_eq!(git(&path, &["branch", "--show-current"]), "base");
            assert!(git(&path, &["stash", "list"]).is_empty());
        }
    }
}

#[test]
fn checkout_untracked_collision_preserves_both_versions() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(true);
    c.checkout_other(id);
    c.resolve_checkout(id, CheckoutChoice::SaveStash);
    assert_eq!(c.ws.repo_ops.conflict_attention_seq, 0);
    assert_eq!(git(&path, &["branch", "--show-current"]), "other");
    let saved = git(&path, &["rev-parse", "refs/stash"]);
    assert!(c.ws.daily.error.as_deref().unwrap().contains(&saved));
    assert_eq!(
        git(&path, &["show", "refs/stash^3:новый файл.txt"]),
        "first\n2\n3\n4\n5\nlocal"
    );
    assert_eq!(
        fs::read_to_string(path.join("новый файл.txt")).unwrap(),
        "branch\n2\n3\n4\n5\nlast\n"
    );
}

#[test]
fn checkout_ref_change_invalidates_discard_before_touching_files() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    c.checkout_other(id);
    git(&path, &["branch", "-f", "other", "base"]);
    c.resolve_checkout(id, CheckoutChoice::Discard);
    assert!(c.ws.daily.error.is_some());
    assert_eq!(git(&path, &["branch", "--show-current"]), "base");
    assert!(
        fs::read_to_string(path.join("новый файл.txt"))
            .unwrap()
            .ends_with("local\n")
    );
}

#[test]
fn checkout_discard_rejects_later_edits_to_already_modified_file() {
    let mut c = Case::new();
    let (id, path) = c.checkout_case(false);
    c.checkout_other(id);
    fs::write(path.join("новый файл.txt"), "later").unwrap();
    c.resolve_checkout(id, CheckoutChoice::Discard);
    assert!(c.ws.daily.error.is_some());
    assert_eq!(git(&path, &["branch", "--show-current"]), "base");
    assert_eq!(
        fs::read_to_string(path.join("новый файл.txt")).unwrap(),
        "later"
    );
}

#[test]
fn rejected_fast_forward_keeps_head_but_records_the_actual_remote_fetch() {
    let mut c = Case::new();
    let (id, path) = c.add("diverged");
    fs::write(path.join("only-local.txt"), "temporary local change\n").unwrap();
    git(&path, &["add", "--", "only-local.txt"]);
    git(
        &path,
        &["commit", "-qm", "temporary divergent local commit"],
    );
    let local = git(&path, &["rev-parse", "HEAD"]);
    let upstream = git(&c.remote, &["rev-parse", "refs/heads/upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &upstream]);
    assert!(c.ws.repo(id).unwrap().last_fetch.is_none());
    let token = c.remote_review(id, RemoteOperation::Pull);
    c.action(DailyAction::Confirm(token));
    c.wait(|w| {
        let row = w.repo(id).unwrap();
        !w.writing(id)
            && w.daily.error.is_some()
            && row.last_fetch.is_some()
            && row
                .counts
                .is_some_and(|counts| counts.ahead == 1 && counts.behind == 1)
    });
    assert!(c.ws.daily.notice.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), local);
    assert_eq!(
        git(&path, &["rev-parse", "refs/remotes/origin/base"]),
        upstream
    );
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
}

#[test]
fn checked_commit_prepare_and_quick_commit_respect_merged_inclusion_and_preserve_excluded_index() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    fs::write(path.join("excluded.txt"), "staged-kept\n").unwrap();
    git(&path, &["add", "--", "excluded.txt"]);
    fs::write(path.join("picked.md"), "# note 1\n").unwrap();
    fs::write(path.join("quick.md"), "# note 2\n").unwrap();

    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);

    // 1. PrepareCheckedCommit + Confirm 提交 picked.md，不触碰 excluded.txt 的暂存区
    let snap = c.ws.daily.changes.clone().unwrap();
    c.action(DailyAction::PrepareCheckedCommit {
        snapshot: snap,
        include_full: vec![PathBuf::from("picked.md")],
        include_staged_only: Vec::new(),
        message: "review checked commit".into(),
    });
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    let ReviewKind::Commit { preview, .. } = &review.kind else {
        panic!("expected commit review");
    };
    assert_eq!(preview.files.len(), 1);
    assert_eq!(preview.files[0].path, Path::new("picked.md"));
    let review_id = review.id;
    c.action(DailyAction::Confirm(review_id));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);

    assert_eq!(git(&path, &["show", "HEAD:picked.md"]), "# note 1");
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "excluded.txt"
    );

    // 2. QuickCommit (CheckedPaths) 直接提交 quick.md，仍然完好保留 excluded.txt
    let snap2 = c.ws.daily.changes.clone().unwrap();
    c.action(DailyAction::QuickCommit {
        snapshot: snap2,
        scope: CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("quick.md")],
            include_staged_only: Vec::new(),
        },
        message: "quick checked commit".into(),
        options: CommitOptions::default(),
    });
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);

    assert_eq!(git(&path, &["show", "HEAD:quick.md"]), "# note 2");
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "excluded.txt"
    );
}

#[test]
fn graph_round_trip_preserves_the_selected_file_side_and_diff() {
    let mut case = Case::new();
    let (_, root) = case.add("graph");
    let file = "src/main.rs";
    fs::write(root.join("README.md"), "another staged file\n").unwrap();
    fs::write(root.join(file), "index version\n").unwrap();
    git(&root, &["add", "README.md", file]);
    fs::write(root.join("README.md"), "another working file\n").unwrap();
    fs::write(root.join(file), "working version\n").unwrap();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());

    for (side, expected) in [
        (DiffSide::Staged, "+index version"),
        (DiffSide::Unstaged, "+working version"),
    ] {
        case.open_file(side, file);
        let before = case.ws.daily.diff.clone().unwrap();
        assert!(before.text.contains(expected));
        case.view_graph_commit();
        case.ws.dispatch(Action::ShowPanel(Panel::Commit));
        assert_eq!(case.ws.daily.selection, Some((side, file.into())));
        assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &before));
        assert!(case.ws.daily.diff.is_none());
        case.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
        assert_eq!(case.ws.daily.selection, Some((side, file.into())));
        assert!(Arc::ptr_eq(case.ws.daily.diff.as_ref().unwrap(), &before));
    }
}

#[test]
fn graph_round_trip_keeps_pending_preview_and_revalidates_external_edits() {
    let mut case = Case::new();
    let (_, root) = case.add("pending");
    let file = "src/main.rs";
    let side = DiffSide::Unstaged;
    fs::write(root.join(file), "first edit\n").unwrap();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    case.open_file(side, file);
    case.wait(|w| !w.history_loading && !w.commits.is_empty());
    let before = case.ws.daily.diff.clone().unwrap();
    case.action(DailyAction::ReloadChanges);
    case.wait(|w| w.daily.diff_loading);
    case.view_graph_commit();
    fs::write(root.join(file), "new edit\n").unwrap();
    case.action(DailyAction::ReloadChanges);
    case.wait(|w| !w.daily.changes_loading);
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &before));
    assert!(case.ws.daily.diff.is_none());
    case.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
    assert_eq!(case.ws.daily.selection, Some((side, file.into())));
    assert!(
        case.ws
            .daily
            .diff
            .as_ref()
            .unwrap()
            .text
            .contains("+new edit")
    );

    case.view_graph_commit();
    git(&root, &["restore", "--", file]);
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
    assert!(case.ws.daily.selection.is_none());
    assert!(case.ws.daily.display_diff().is_none());
}

#[test]
fn graph_round_trip_restarts_an_unfinished_first_diff_for_the_selected_file() {
    let mut case = Case::new();
    let (_, root) = case.add("first-read");
    let file = "src/main.rs";
    fs::write(root.join("README.md"), "other file\n").unwrap();
    fs::write(root.join(file), "selected file\n").unwrap();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| !w.daily.changes_loading && !w.history_loading && !w.commits.is_empty());
    case.action(DailyAction::OpenChange {
        snapshot: case.ws.daily.changes.clone().unwrap(),
        side: DiffSide::Unstaged,
        path: file.into(),
    });
    assert!(case.ws.daily.diff_loading);
    case.view_graph_commit();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
    assert_eq!(
        case.ws.daily.selection,
        Some((DiffSide::Unstaged, file.into()))
    );
    assert!(
        case.ws
            .daily
            .diff
            .as_ref()
            .unwrap()
            .text
            .contains("+selected file")
    );
}

#[test]
fn cached_working_diff_is_display_only_until_revalidated() {
    let mut case = Case::new();
    let (id, path) = case.add("preview");
    let a = "src/main.rs";
    let b = "README.md";
    fs::write(path.join(a), "old working data\n").unwrap();
    fs::write(path.join(b), "other file\n").unwrap();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    case.open_file(DiffSide::Unstaged, a);
    let old = case.ws.daily.diff.clone().unwrap();
    case.open_file(DiffSide::Unstaged, b);
    fs::write(path.join(a), "externally changed\n").unwrap();
    let snapshot = case.ws.daily.changes.clone().unwrap();
    case.action(DailyAction::OpenChange {
        snapshot: snapshot.clone(),
        side: DiffSide::Unstaged,
        path: a.into(),
    });
    assert!(case.ws.daily.diff_loading && case.ws.daily.diff.is_none());
    assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &old));
    case.action(DailyAction::UpdateIndex {
        diff: old,
        hunks: vec![],
    });
    assert!(!case.ws.writing(id));
    case.wait(|w| !w.daily.diff_loading);
    assert!(
        case.ws
            .daily
            .diff
            .as_ref()
            .unwrap()
            .text
            .contains("+externally changed")
    );
    assert!(git(&path, &["diff", "--cached", "--name-only"]).is_empty());
    for i in 0..13 {
        case.action(DailyAction::OpenChange {
            snapshot: snapshot.clone(),
            side: DiffSide::Unstaged,
            path: if i % 2 == 0 { b.into() } else { a.into() },
        });
    }
    case.wait(|w| !w.daily.diff_loading);
    assert_eq!(case.ws.daily.diff.as_ref().unwrap().file.path, Path::new(b));
    assert!(
        case.ws
            .daily
            .diff
            .as_ref()
            .unwrap()
            .text
            .contains("+other file")
    );
}

#[test]
fn warm_branch_menu_refreshes_after_an_external_ref_change() {
    let mut case = Case::new();
    let (_, path) = case.add("branches");
    case.wait(|w| w.daily.branches.is_some() && !w.daily.branches_loading);
    let snapshot = case.ws.daily.branches.clone().unwrap();
    case.action(DailyAction::LoadBranches);
    assert!(Arc::ptr_eq(
        case.ws.daily.branches.as_ref().unwrap(),
        &snapshot
    ));
    case.wait(|w| !w.daily.branches_loading);
    git(&path, &["branch", "external/new"]);
    case.action(DailyAction::LoadBranches);
    case.wait(|w| !w.daily.branches_loading);
    assert!(
        case.ws
            .daily
            .branches
            .as_ref()
            .unwrap()
            .branches()
            .iter()
            .any(|b| b.name == "external/new")
    );
    fs::write(path.join("tracked-by-focus.txt"), "new").unwrap();
    case.ws.dispatch(Action::RefreshActive);
    case.wait(|w| !w.daily.changes_loading);
    assert!(
        case.ws
            .daily
            .changes
            .as_ref()
            .unwrap()
            .unstaged
            .iter()
            .any(|f| f.path == Path::new("tracked-by-focus.txt"))
    );
}
