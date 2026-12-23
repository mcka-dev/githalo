//! Exercise actual GPUI layout and pointer dispatch, including responsive fallbacks.
use super::*;
use crate::ui::{
    daily::tests::{init_test_repo, run_test_git},
    detached::{Inspector, options},
    index_editor::IndexWindow,
    repo_tabs::native_test::{
        click, control_center, double_click, drag_down, drag_right, take_bounds,
    },
};
use githalo::{i18n::AppPreferences, workspace::ShelfAction};
use gpui::size;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
// Expected handles on wide windows and any replacements in compact layouts.
const SCENES: &[(&str, &[&str], &[&str])] = &[
    (
        "graph",
        &[
            "repository-sidebar-splitter",
            "branches-drawer-splitter",
            "log-details",
            "commit-details-right-splitter",
        ],
        &[
            "branches-column-splitter",
            "commit-details-bottom-resize",
            "log-compact-summary",
        ],
    ),
    (
        "bottom",
        &["commit-details-bottom-resize", "log-changed-files"],
        &[
            "branches-column-splitter",
            "commit-details-bottom-resize",
            "log-compact-summary",
        ],
    ),
    (
        "preview",
        &["commit-diff-height", "commit-details-bottom-resize"],
        &[],
    ),
    (
        "multiple",
        &["multi-commit-details-resize"],
        &["log-compact-summary"],
    ),
    (
        "composer",
        &["log-composer", "commit-draft-splitter"],
        &["commit-details-bottom-resize"],
    ),
    ("files", &["files-sidebar"], &[]),
    ("worktrees", &["worktrees-sidebar"], &[]),
    ("working", &["working-sidebar", "working-unstaged"], &[]),
    (
        "journal",
        &[
            "working-files-size",
            "working-journal-size",
            "working-name-size",
            "working-state-size",
        ],
        &["working-sidebar"],
    ),
    ("commit", &["commit-form-splitter"], &[]),
    ("messages", &["message-log-list"], &[]),
    ("settings", &["settings-rail"], &[]),
    ("compare", &["compare-files"], &[]),
    ("search", &["cross-details", "cross-files-height"], &[]),
    ("stash", &["stash-sidebar", "stash-files-height"], &[]),
    ("shelf", &["stash-sidebar", "shelf-files-height"], &[]),
    ("index", &["index-head", "index-working"], &[]),
    ("editor", &["compare-editor"], &[]),
    (
        "filelog",
        &[
            "inspector-files-width",
            "inspector-graph",
            "inspector-summary",
        ],
        &[],
    ),
    (
        "detached",
        &[
            "inspector-refs",
            "inspector-details",
            "inspector-graph",
            "inspector-summary",
        ],
        &[],
    ),
    ("conflict", &["conflict-side"], &[]),
    ("base", &["conflict-base", "conflict-incoming"], &[]),
    ("filters", &["results-divider", "filters-divider"], &[]),
    ("markdown", &["markdown-split-divider"], &[]),
];
fn show_scene(scene: &str, v: &mut DesktopView, w: &mut Window, cx: &mut Context<DesktopView>) {
    if !matches!(scene, "messages" | "base") && v.overlay.is_some() {
        v.close_overlay(w, cx);
    }
    match scene {
        "graph" => {}
        "bottom" => v.commit_details_position = CommitDetailsPosition::Bottom,
        "preview" => v.dispatch(Action::SelectFile("file.txt".into()), cx),
        "multiple" => {
            v.commit_details_position = CommitDetailsPosition::Right;
            v.multi_commit_details_expanded = true;
            v.dispatch(
                Action::SelectCommits {
                    oids: v
                        .workspace
                        .commits
                        .iter()
                        .take(2)
                        .map(|c| c.oid.clone())
                        .collect(),
                    primary: Some(v.workspace.commits[0].oid.clone()),
                    anchor: Some(v.workspace.commits[1].oid.clone()),
                },
                cx,
            );
        }
        "composer" => {
            v.commit_details_position = CommitDetailsPosition::Bottom;
            v.select_log_worktree(cx);
        }
        "files" => {
            v.show_repo_view(Panel::ProjectFiles, cx);
            v.dispatch(Action::SelectCommit(v.workspace.commits[0].oid.clone()), cx);
        }
        "worktrees" => v.show_repo_view(Panel::Worktrees, cx),
        "working" | "index" => {
            v.show_repo_view(Panel::Commit, cx);
            v.task_workspace_active = false;
        }
        "journal" => {
            v.working_journal_collapsed = false;
            v.task_workspace_active = true;
            v.preview_first_task_file();
        }
        "commit" => v.open_commit_dialog(w, cx),
        "messages" => v.open_commit_message_log(w, cx),
        "settings" => v.open_settings_dialog(w, cx),
        "compare" => v.open_compare_revisions_dialog(
            v.workspace.commits[1].oid.clone(),
            v.workspace.commits[0].oid.clone(),
            w,
            cx,
        ),
        "search" => v.open_cross(None, w, cx),
        "stash" => v.open_stash_panel(Some(StashSubTab::Stash), cx),
        "shelf" => v.open_stash_panel(Some(StashSubTab::Shelf), cx),
        "editor" => {
            let snapshot = v.workspace.daily.changes.clone().unwrap();
            let file = snapshot.unstaged[0].clone();
            v.compare_working_file(snapshot, githalo::staging::DiffSide::Unstaged, file, cx);
        }
        "filelog" => v.open_file_log("file.txt".into(), cx),
        "detached" => {
            v.show_repo_view(Panel::Repositories, cx);
            v.commit_details_position = CommitDetailsPosition::Right;
            v.save_preferences();
            v.open_log(cx);
        }
        "conflict" => v.open_resolve_conflict_dialog("file.txt".into(), w, cx),
        "base" => click("conflict-toggle-base", MouseButton::Left, false, w, cx),
        "filters" => {
            v.show_repo_view(Panel::ProjectFiles, cx);
            v.open_project_file_tab("file.txt".into(), false, w, cx);
        }
        "markdown" => {
            v.markdown_show_toc = false;
            v.markdown_scroll_sync = false;
            v.markdown_view_mode = MarkdownViewMode::Split;
            v.open_project_file_tab("example.md".into(), false, w, cx);
        }
        _ => unreachable!(),
    }
    cx.notify();
}

fn select_content(scene: &str, v: &mut DesktopView, cx: &mut Context<DesktopView>) {
    match scene {
        "stash" => {
            let snapshot = v.stash_snapshot().cloned().unwrap();
            let entry = snapshot.entries()[0].clone();
            v.dispatch(
                Action::Stash(Box::new(StashAction::SelectEntry { snapshot, entry })),
                cx,
            );
            v.show_stash_patch(true, cx);
        }
        "shelf" => {
            let snapshot = v.shelf_snapshot().cloned().unwrap();
            let entry = snapshot.entries()[0].clone();
            v.dispatch_shelf(ShelfAction::SelectEntry { snapshot, entry }, cx);
            v.show_shelf_patch(true, cx);
        }
        "filters" => {
            v.active_code_editor().unwrap().update(cx, |ed, cx| {
                ed.filters.side = true;
                ed.filters.bottom = true;
                cx.notify();
            });
            cx.notify();
        }
        "index" => v.open_index(
            v.workspace.daily.changes.clone().unwrap(),
            "file.txt".into(),
            cx,
        ),
        _ => {}
    }
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_splitter_matrix() {
    let (_repo, target) = init_test_repo();
    let root = target.root.clone();
    let file = root.join("file.txt");
    for content in ["base", "second"] {
        std::fs::write(&file, content).unwrap();
        run_test_git(&root, &["add", "file.txt"]);
        run_test_git(&root, &["commit", "-qm", content]);
    }
    std::fs::write(&file, "stash").unwrap();
    run_test_git(&root, &["stash", "push", "-q"]);
    std::fs::write(&file, "shelf").unwrap();
    githalo::shelf::shelve_files(&target, "test", &["file.txt".into()], true).unwrap();
    run_test_git(&root, &["add", "file.txt"]);
    std::fs::write(&file, "worktree").unwrap();
    std::fs::write(root.join("example.md"), "Splitter **Test**\n").unwrap();
    let profile = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("GITHALO_DB", profile.path().join("test.sqlite3"));
    }
    assert_eq!(
        AppPreferences::default_path().parent(),
        Some(profile.path())
    );
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(options("GitHalo Layout".into(), None, cx), |w, cx| {
                w.resize(size(px(1500.), px(900.)));
                cx.new(|cx| {
                    DesktopView::new(
                        w,
                        AppPreferences {
                            start_working_tree: false,
                            show_commit_details: true,
                            commit_staging_view: true,
                            show_branches_panel: false,
                            show_branches_drawer: true,
                            ..Default::default()
                        },
                        None,
                        cx,
                    )
                })
            });
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let main = opened.await.unwrap();
                let mut added = false;
                for _ in 0..120 {
                    bg.timer(Duration::from_millis(100)).await;
                    if main
                        .update(cx, |v, _, cx| {
                            if !added && v.workspace.ready {
                                v.dispatch(
                                    Action::AddRepo {
                                        path: root.clone(),
                                        group: None,
                                    },
                                    cx,
                                );
                                added = true;
                            } else if !v.workspace.history_loading && v.workspace.commits.len() >= 2
                            {
                                v.show_repo_view(Panel::Repositories, cx);
                                v.dispatch(
                                    Action::SelectCommit(v.workspace.commits[0].oid.clone()),
                                    cx,
                                );
                                return true;
                            }
                            false
                        })
                        .unwrap()
                    {
                        break;
                    }
                }

                for &(scene, wide, compact) in SCENES {
                    if scene == "conflict" {
                        run_test_git(&root, &["read-tree", "HEAD"]);
                        run_test_git(
                            &root,
                            &["read-tree", "-i", "-m", "HEAD^", "HEAD", "stash@{0}"],
                        );
                    }
                    main.update(cx, |v, w, cx| show_scene(scene, v, w, cx))
                        .unwrap();
                    bg.timer(Duration::from_millis(450)).await;
                    if scene == "index" {
                        for _ in 0..100 {
                            if main
                                .update(cx, |v, _, _| {
                                    v.daily_can_write()
                                        && !v.workspace.daily.changes_loading
                                        && v.workspace.daily.changes.is_some()
                                })
                                .unwrap()
                            {
                                break;
                            }
                            bg.timer(Duration::from_millis(50)).await;
                        }
                    }
                    main.update(cx, |v, _, cx| select_content(scene, v, cx))
                        .unwrap();
                    if scene == "index" {
                        for _ in 0..100 {
                            if main
                                .update(cx, |v, _, _| !v.index_windows.is_empty())
                                .unwrap()
                            {
                                break;
                            }
                            bg.timer(Duration::from_millis(50)).await;
                        }
                        main.update(cx, |v, _, _| {
                            assert!(
                                !v.index_windows.is_empty(),
                                "Index Editor failed to open: {:?}",
                                v.notice
                            );
                        })
                        .unwrap();
                    }
                    if scene == "editor" {
                        cx.update(|cx| {
                            let h = cx
                                .windows()
                                .into_iter()
                                .find_map(|h| h.downcast::<Inspector>())
                                .unwrap();
                            h.update(cx, |v, w, cx| v.test_compare_step(0, w, cx))
                                .unwrap();
                        });
                    }
                    bg.timer(Duration::from_millis(450)).await;
                    for (width, height) in [(1500., 900.), (1120., 720.), (800., 520.)] {
                        let narrow = width == 800. || scene == "journal" && width == 1120.;
                        let ids = if narrow && !compact.is_empty() {
                            compact
                        } else {
                            wide
                        };
                        cx.update(|cx| {
                            let resize = |w: &mut Window| {
                                w.resize(size(px(width), px(height)));
                                w.refresh();
                            };
                            match scene {
                                "index" => cx
                                    .windows()
                                    .into_iter()
                                    .find_map(|h| h.downcast::<IndexWindow>())
                                    .unwrap()
                                    .update(cx, |_, w, _| resize(w))
                                    .unwrap(),
                                "editor" | "filelog" | "detached" => cx
                                    .windows()
                                    .into_iter()
                                    .find_map(|h| h.downcast::<Inspector>())
                                    .unwrap()
                                    .update(cx, |_, w, _| resize(w))
                                    .unwrap(),
                                _ => main.update(cx, |_, w, _| resize(w)).unwrap(),
                            }
                        });
                        bg.timer(Duration::from_millis(160)).await;
                        for &id in ids {
                            take_bounds(id);
                        }
                        cx.update(|cx| cx.refresh_windows());
                        bg.timer(Duration::from_millis(180)).await;
                        for &id in ids {
                            let b =
                                take_bounds(id).unwrap_or_else(|| panic!("{scene} {id} {width}"));
                            eprintln!("{scene} {width}x{height} {id} {b:?}");
                            assert!(
                                b.left() >= px(0.)
                                    && b.top() >= px(0.)
                                    && b.right() <= px(width + 1.)
                                    && b.bottom() <= px(height + 1.)
                            );
                            assert!(b.size.width.min(b.size.height) >= px(5.));
                            if matches!(scene, "compare" | "conflict" | "base") {
                                assert!(b.size.height >= px(100.), "{scene} {id} {b:?}");
                            }
                            if scene == "bottom" && width == 800. && id == "log-compact-summary" {
                                main.update(cx, |_, w, cx| drag_down(b.center(), px(120.), w, cx))
                                    .unwrap();
                                bg.timer(Duration::from_millis(220)).await;
                                let end = take_bounds(id).unwrap();
                                eprintln!("compact {end:?}");
                                assert!(end.bottom() <= px(height - 26. - 63.));
                            }
                            if scene == "filters" && width == 1500. {
                                main.update(cx, |_, w, cx| {
                                    if id == "results-divider" {
                                        drag_down(b.center(), px(16.), w, cx)
                                    } else {
                                        drag_right(b.center(), px(16.), w, cx)
                                    }
                                })
                                .unwrap();
                                bg.timer(Duration::from_millis(220)).await;
                                let prefs = AppPreferences::load(&AppPreferences::default_path());
                                assert_eq!(
                                    if id == "results-divider" {
                                        prefs.filter_height
                                    } else {
                                        prefs.filter_width
                                    },
                                    if id == "results-divider" { 189 } else { 284 }
                                );
                            }
                        }
                        if scene == "graph" && width == 800. {
                            for id in ["commit-details-bottom-resize", "branches-column-splitter"] {
                                cx.update(|cx| cx.refresh_windows());
                                bg.timer(Duration::from_millis(180)).await;
                                let start = control_center(id);
                                let column = id == "branches-column-splitter";
                                main.update(cx, |_, w, cx| {
                                    if column {
                                        drag_right(start, px(220.), w, cx)
                                    } else {
                                        drag_down(start, px(24.), w, cx)
                                    }
                                })
                                .unwrap();
                                bg.timer(Duration::from_millis(220)).await;
                                let moved = control_center(id);
                                let prefs = AppPreferences::load(&AppPreferences::default_path());
                                if column {
                                    assert_eq!(moved.x, px(400.) + SPLITTER_THICKNESS * 0.5);
                                    assert_eq!(prefs.branch_pane_width, 400);
                                } else {
                                    // Fractional DPI can introduce rounding in the delta.
                                    assert!((moved.y - start.y - px(24.)).abs() < px(0.001));
                                    // The bottom dock ends at the 26 px status bar.
                                    let bottom = moved.y + SPLITTER_THICKNESS * 0.5;
                                    assert_eq!(
                                        prefs.commit_details_bottom_height,
                                        pixels(px(height - 26.) - bottom)
                                    );
                                }
                                main.update(cx, |_, w, cx| double_click(id, w, cx)).unwrap();
                                bg.timer(Duration::from_millis(200)).await;
                                assert_eq!(control_center(id), start);
                            }
                        }
                    }
                    if matches!(scene, "editor" | "filelog" | "detached") {
                        cx.update(|cx| {
                            for h in cx
                                .windows()
                                .into_iter()
                                .filter_map(|h| h.downcast::<Inspector>())
                            {
                                h.update(cx, |_, w, _| w.remove_window()).unwrap();
                            }
                        });
                    }
                    main.update(cx, |_, w, _| w.resize(size(px(1500.), px(900.))))
                        .unwrap();
                    bg.timer(Duration::from_millis(170)).await;
                }
                finished.store(true, Ordering::Relaxed);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::Relaxed));
}
