//! Real-window regression test. Every step sends a single gesture, then waits for
//! the expected state. Never retry an input when the UI is slow.
use super::{tests::git, *};
use crate::ui::{
    commands::Command,
    daily::tests::init_test_repo,
    repo_tabs::native_test::{click, double_click, measured},
};
use githalo::{conflict_ops::ConflictAction::*, workspace::Panel};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

const FILES: [&str; 4] = ["a-discard", "b-solver", "c-stage", "d-delete"];

fn output(root: &Path, args: &[&str]) -> String {
    let result = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?} {:?}", result.stderr);
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn verify(root: &Path, remaining: usize, stash: &str) {
    assert_eq!(output(root, &["branch", "--show-current"]), "other");
    assert_eq!(output(root, &["stash", "list", "--format=%H"]), stash);
    assert_eq!(
        output(root, &["diff", "--name-only", "--diff-filter=U"]),
        FILES[FILES.len() - remaining..].join("\n")
    );
    assert!(root.join("submodule2/.git").exists());
    for (i, name) in FILES.iter().enumerate() {
        assert_eq!(
            output(root, &["show", &format!("refs/stash:{name}")]),
            "local"
        );
        if i >= FILES.len() - remaining {
            continue;
        }
        if i == 3 {
            assert!(!root.join(name).exists());
            assert!(output(root, &["ls-files", "-s", "--", name]).is_empty());
        } else {
            let expected = if i == 0 { "branch" } else { "local" };
            assert_eq!(output(root, &["show", &format!(":{name}")]), expected);
            assert_eq!(
                fs::read_to_string(root.join(name)).unwrap(),
                format!("{expected}\n")
            );
        }
    }
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn checkout_stash_discard_resolve_stage_delete() {
    let (_repo, target) = init_test_repo();
    let root = target.root;
    let dir = tempfile::tempdir().unwrap();
    // The test process owns its configuration, workspace and temporary repository.
    unsafe {
        std::env::set_var("GITHALO_DB", dir.path().join("checkout.sqlite3"));
        std::env::set_var("GIT_CONFIG_GLOBAL", dir.path().join("global"));
    }
    git(&root, &["config", "core.autocrlf", "false"]);
    for version in ["base", "branch", "local"] {
        for name in FILES {
            fs::write(root.join(name), format!("{version}\n")).unwrap();
        }
        if version == "local" {
            break;
        }
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", version]);
        if version == "base" {
            git(&root, &["switch", "-c", "other"]);
        } else {
            git(&root, &["switch", "main"]);
        }
    }
    git(&root, &["init", "-q", "submodule2"]);
    let progress = Arc::new(AtomicUsize::new(0));
    let completed = progress.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(
                crate::ui::detached::options("GitHalo · Checkout test".into(), None, cx),
                |w, cx| cx.new(|cx| DesktopView::new(w, Default::default(), None, cx)),
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let mut stash = String::new();
                for _ in 0..400 {
                    bg.timer(Duration::from_millis(100)).await;
                    handle
                        .update(cx, |v, w, cx| {
                            let state = &v.workspace.daily;
                            let ready = v.daily_can_write()
                                && !state.changes_loading
                                && !state.diff_loading;
                            let selected = |index: usize| {
                                v.selected_conflict()
                                    .is_some_and(|d| d.file.path == Path::new(FILES[index]))
                            };
                            let confirm = matches!(
                                v.overlay,
                                Some(Overlay::Dialog(Dialog::ConfirmConflict(_)))
                            );
                            let left = MouseButton::Left;
                            let id = ("workflow-command", Command::Delete as usize);
                            match step {
                                0 if v.workspace.ready => {
                                    v.show_branches_panel = true;
                                    v.dispatch(
                                        Action::AddRepo {
                                            path: root.clone(),
                                            group: None,
                                        },
                                        cx,
                                    );
                                    v.show_repo_view(Panel::Repositories, cx);
                                }
                                1 if ready && measured("branch-other") => {
                                    double_click("branch-other", w, cx)
                                }
                                2 if matches!(
                                    v.overlay,
                                    Some(Overlay::Dialog(Dialog::BlockedCheckout { .. }))
                                ) && measured("checkout-save-stash") =>
                                {
                                    assert_eq!(
                                        state.checkout.as_ref().unwrap().paths().count(),
                                        FILES.len()
                                    );
                                    assert!(state.error.is_none());
                                    click("checkout-save-stash", left, false, w, cx);
                                }
                                3 if ready
                                    && v.workspace.panel == Panel::Commit
                                    && state.changes_summary.has_conflicts
                                    && measured("file-a-discard") =>
                                {
                                    stash = output(&root, &["rev-parse", "refs/stash"]);
                                    verify(&root, 4, &stash);
                                    click("file-a-discard", left, false, w, cx);
                                }
                                4 if ready
                                    && selected(0)
                                    && v.conflict_action_enabled(RestoreHead) =>
                                {
                                    click("discard-conflict", left, false, w, cx)
                                }
                                5 if confirm && measured("confirm-conflict") => {
                                    v.dispatch(Action::RefreshActive, cx);
                                    click("confirm-conflict", left, false, w, cx);
                                }
                                6 | 9 | 14 if ready && v.overlay.is_none() => {
                                    let (remaining, row) = match step {
                                        6 => (3, "file-b-solver"),
                                        9 => (2, "file-c-stage"),
                                        _ => (1, "file-d-delete"),
                                    };
                                    assert!(state.error.is_none(), "{:?}", state.error);
                                    verify(&root, remaining, &stash);
                                    assert!(state.changes_summary.has_conflicts);
                                    click(row, left, false, w, cx);
                                }
                                7 if ready && selected(1) => {
                                    click("working-resolve-conflict", left, false, w, cx)
                                }
                                8 if v.workspace.repo_ops.conflict.is_some()
                                    && measured("resolve-accept-theirs") =>
                                {
                                    click("resolve-accept-theirs", left, false, w, cx)
                                }
                                10 if ready && selected(2) => {
                                    assert!(!v.conflict_action_enabled(Stage));
                                    click("take-theirs", left, false, w, cx);
                                }
                                11 if confirm => click("confirm-conflict", left, false, w, cx),
                                12 if ready && selected(2) && v.conflict_action_enabled(Stage) => {
                                    assert_eq!(
                                        fs::read_to_string(root.join(FILES[2])).unwrap(),
                                        "local\n"
                                    );
                                    verify(&root, 2, &stash);
                                }
                                13 => click("stage-resolution", left, false, w, cx),
                                15 if ready && selected(3) => {
                                    click("file-d-delete", MouseButton::Right, false, w, cx)
                                }
                                16 if matches!(
                                    v.visible_menu(cx),
                                    Some(MenuKind::WorkingChange(_))
                                ) && measured(id) =>
                                {
                                    if v.popup_menu_visible {
                                        v.popup_menu
                                            .unwrap()
                                            .update(cx, |_, popup, cx| {
                                                click(id, left, false, popup, cx)
                                            })
                                            .unwrap();
                                    } else {
                                        click(id, left, false, w, cx);
                                    }
                                }
                                17 if matches!(
                                    v.overlay,
                                    Some(Overlay::Dialog(Dialog::Local(_)))
                                ) && measured("confirm-local") =>
                                {
                                    click("confirm-local", left, false, w, cx)
                                }
                                18 if ready && selected(3) && v.conflict_action_enabled(Stage) => {
                                    assert!(!root.join(FILES[3]).exists());
                                    verify(&root, 1, &stash);
                                    click("stage-resolution", left, false, w, cx);
                                }
                                19 if confirm => click("confirm-conflict", left, false, w, cx),
                                20 if ready && !state.changes_summary.has_conflicts => {
                                    verify(&root, 0, &stash);
                                    assert!(output(&root, &["ls-files", "-u"]).is_empty());
                                    assert_eq!(
                                        output(&root, &["diff", "--cached", "--name-status"]),
                                        "M\tb-solver\nM\tc-stage\nD\td-delete"
                                    );
                                    assert!(
                                        !v.workspace
                                            .repo(v.workspace.selected.unwrap())
                                            .unwrap()
                                            .local_changes
                                            .unwrap()
                                            .has_conflicts
                                    );
                                }
                                _ => return,
                            }
                            eprintln!("Checkout test phase {step} completed");
                            step += 1;
                            completed.store(step, Ordering::Relaxed);
                        })
                        .unwrap();
                    if step == 21 {
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert_eq!(progress.load(Ordering::Relaxed), 21);
}
