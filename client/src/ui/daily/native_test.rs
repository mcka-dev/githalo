use super::tests::{init_test_repo, run_test_git};
use super::*;
use githalo::i18n::AppPreferences;
use std::time::Duration;

// Called before and after staging the same tree in native_workflow_round_trip.
pub(super) fn check_working_commands(
    v: &mut DesktopView,
    w: &mut Window,
    cx: &mut Context<DesktopView>,
    dir: usize,
    root: usize,
) {
    use Command::*;
    assert!(matches!(Index.descriptor().1, Icon::IndexEditor));
    assert!(matches!(Commit.descriptor().1, Icon::Stack));
    assert!(matches!(Show.descriptor().1, Icon::Compare));
    let snap = v.workspace.daily.changes.clone().unwrap();
    let staged = !snap.staged.is_empty();
    let nested = PathBuf::from("nested/second.txt");
    let tracked = PathBuf::from("file.txt");
    for (first, extra, single, paths) in [
        (dir + 1, None, true, vec![nested.clone()]),
        (root, None, true, vec![tracked.clone()]),
        (
            dir,
            Some(root),
            false,
            vec![nested.clone(), tracked.clone()],
        ),
        (
            root,
            Some(dir + 1),
            false,
            vec![nested.clone(), tracked.clone()],
        ),
        (dir, None, false, vec![nested.clone()]),
    ] {
        v.select_working_row(&snap, first, Gesture::Single, cx);
        if let Some(i) = extra {
            v.select_working_row(&snap, i, Gesture::Toggle, cx);
        }
        let commands = Availability::new(v);
        let modified = single && first == root;
        for (command, enabled) in [
            (Index, modified),
            (Log, modified),
            (Blame, modified),
            (Investigate, modified),
            (Open, single),
            (Show, single),
            (Rename, single),
            (Edit, single),
            (Stage, !staged),
            (Unstage, staged),
            (Ignore, !staged && paths.len() == 1 && first != root),
            (Remove, staged || modified),
            (SetExec, staged || modified),
            (Delete, true),
            (Discard, true),
            (Shelve, true),
            (StashSelection, true),
            (Commit, true),
            (CopyRelative, true),
        ] {
            assert_eq!(
                commands.allows(command),
                enabled,
                "{command:?} row {first} + {extra:?}, staged={staged}"
            );
        }
        for (command, enabled) in [(Index, modified), (Show, single)] {
            let mut button = DesktopView::working_file_button(&commands, "test", command, cx);
            assert_eq!(button.style().opacity.is_none(), enabled, "{command:?}");
        }
        v.workspace.daily.changes_loading = true;
        let loading = Availability::new(v);
        for command in [Index, Show, Stage, Unstage, Discard, Shelve, Delete] {
            assert!(!loading.allows(command), "{command:?} during refresh");
        }
        v.workspace.daily.changes_loading = false;
        v.run_workflow(Discard, w, cx);
        let Some(Overlay::Dialog(Dialog::RollbackFile(form))) = &v.overlay else {
            panic!("expected discard dialog")
        };
        assert_eq!(form.files.len(), paths.len());
        for (side, file) in &form.files {
            assert!(paths.contains(&file.path));
            assert_eq!(*side == DiffSide::Staged, staged);
        }
        v.close_overlay(w, cx);
        v.run_workflow(Shelve, w, cx);
        assert!(
            matches!(&v.overlay, Some(Overlay::Dialog(Dialog::Shelve(form))) if form.paths == paths)
        );
        v.close_overlay(w, cx);
    }
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_working_scrollbar_bounds() {
    use crate::ui::repo_tabs::native_test::{control_center, drag_down, measured, take_bounds};
    let (_repo, target) = init_test_repo();
    let root = target.root;
    std::fs::write(root.join("file.txt"), "base\n").unwrap();
    run_test_git(&root, &["add", "file.txt"]);
    run_test_git(&root, &["commit", "-qm", "base"]);
    std::fs::write(
        root.join("file.txt"),
        format!("{}\n", "long line ".repeat(120)).repeat(40),
    )
    .unwrap();
    with_changed_files(root, async |handle, cx| {
        let bg = cx.background_executor().clone();
        handle
            .update(cx, |v, w, cx| {
                w.resize(gpui::size(px(1500.), px(900.)));
                v.show_repo_view(Panel::Commit, cx);
                v.task_workspace_active = true;
                v.diff_side_by_side = true;
                v.working_journal_collapsed = false;
                v.working_files_height = px(300.);
                v.preview_first_task_file();
                cx.notify();
            })
            .unwrap();
        for _ in 0..100 {
            bg.timer(Duration::from_millis(50)).await;
            if measured("split-hscroll-left") && measured("working-journal-size") {
                break;
            }
        }
        for (scale, height) in [(100, 900.), (90, 660.), (130, 940.)] {
            take_bounds("working-journal-size");
            handle
                .update(cx, |v, w, cx| {
                    // Keep the Journal layout even at 130% on smaller desktops.
                    v.sidebar_visible = scale != 130;
                    v.ui_scale = scale;
                    w.set_rem_size(px(16. * f32::from(scale) / 100.));
                    w.resize(gpui::size(px(1500.), px(height)));
                    cx.notify();
                })
                .unwrap();
            bg.timer(Duration::from_millis(220)).await;
            assert!(measured("working-journal-size"), "Journal at {scale}%");
            for (grip, delta) in [
                ("working-journal-size", -1000.),
                ("working-journal-size", 1000.),
                ("working-files-size", 1000.),
            ] {
                handle
                    .update(cx, |_, w, cx| {
                        drag_down(control_center(grip), px(delta), w, cx);
                        w.refresh();
                    })
                    .unwrap();
                bg.timer(Duration::from_millis(220)).await;
                let edge = control_center("working-journal-size").y - SPLITTER_THICKNESS * 0.5;
                let list = handle
                    .update(cx, |v, _, _| {
                        v.daily_ui.patch_scroll.0.borrow().base_handle.bounds()
                    })
                    .unwrap();
                for id in ["split-hscroll-left", "split-hscroll-right"] {
                    let track = take_bounds(id).unwrap();
                    assert!(
                        track.bottom() <= edge + px(0.01),
                        "{id} {track:?} crosses {edge:?}"
                    );
                    assert!(
                        list.bottom() <= track.top() && list.size.height >= px(16.),
                        "{list:?} {track:?}"
                    );
                }
            }
        }
    });
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_changed_files_folder_highlights() {
    let (_repo, target) = init_test_repo();
    let root = target.root;
    for text in ["base", "index", "working"] {
        for path in [
            "client/src/ui/daily/selection.rs",
            "client/src/ui/daily.rs",
            "client/src/ui/list_keys.rs",
            "docs/smartgit/a.png",
            "docs/smartgit/b.png",
            "docs/readme.md",
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        if text == "base" {
            run_test_git(&root, &["add", "client"]);
            run_test_git(&root, &["commit", "-qm", "base"]);
        } else if text == "index" {
            run_test_git(&root, &["add", "-A"]);
        }
    }
    with_changed_files(root, async |handle, cx| {
        let background = cx.background_executor().clone();
        for offset in [0, 11] {
            handle
                .update(cx, |v, _, cx| {
                    let snap = v.workspace.daily.changes.clone().unwrap();
                    v.select_working_row(&snap, offset + 1, Gesture::Single, cx);
                    v.select_working_row(&snap, offset + 6, Gesture::Toggle, cx);
                    assert_eq!(v.working_group().unwrap().len(), 6);
                    let commands = Availability::new(v);
                    for c in [
                        Command::Stage,
                        Command::Unstage,
                        Command::Discard,
                        Command::Shelve,
                    ] {
                        assert!(commands.allows(c), "{c:?}");
                    }
                    for c in [
                        Command::Index,
                        Command::Show,
                        Command::Rename,
                        Command::Ignore,
                    ] {
                        assert!(!commands.allows(c), "{c:?}");
                    }
                    v.select_working_row(&snap, offset + 3, Gesture::Single, cx);
                    assert!(Availability::new(v).allows(Command::Index));
                })
                .unwrap();
            // Indices in the complete section, including the header at zero.
            let mut hidden = 0..0;
            for (key, cursor, highlighted) in [
                ("up", 2, 2..4),
                ("up", 1, 1..6),
                ("left", 1, 1..2),
                ("right", 1, 1..6),
                ("down", 2, 2..4),
                ("down", 3, 3..4),
                ("down", 4, 4..5),
                ("down", 5, 5..6),
                ("down", 6, 6..11),
                ("down", 7, 7..10),
                ("left", 7, 7..8),
                ("up", 6, 6..11),
                ("down", 7, 7..8),
                ("right", 7, 7..10),
                ("down", 8, 8..9),
                ("shift-down", 9, 7..10),
                ("shift-up", 8, 8..9),
                ("up", 7, 7..10),
                ("up", 6, 6..11),
            ] {
                if key == "left" {
                    hidden = if cursor == 1 { 2..6 } else { 8..10 };
                } else if key == "right" {
                    hidden = 0..0;
                }
                handle
                    .update(cx, |_, w, cx| {
                        w.defer(cx, move |w, cx| {
                            assert!(w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx));
                        })
                    })
                    .unwrap();
                background.timer(Duration::from_millis(50)).await;
                handle
                    .update(cx, |v, w, cx| {
                        assert!(v.working_focus.contains_focused(w, cx));
                        let snap = v.workspace.daily.changes.as_ref().unwrap();
                        let (rows, _) = v.cached_commit_tree(snap, cx);
                        let visible = v.visible_working_rows(&rows);
                        assert_eq!(visible.len(), 22 - hidden.len(), "{key}");
                        for i in hidden.clone() {
                            assert!(!visible.contains(&(offset + i)));
                        }
                        let pos = v.working_cursor_position(&rows, &visible).unwrap();
                        assert_eq!(visible[pos], offset + cursor, "{key}");
                        for &i in visible.iter() {
                            let mut row = v.render_commit_tree_row(snap, i, &rows[i], cx);
                            let active = row.style().background == Some(rgb(theme().active).into());
                            assert_eq!(
                                active,
                                (offset + highlighted.start..offset + highlighted.end).contains(&i),
                                "{key}, cursor {}, row {i}",
                                offset + cursor
                            );
                        }
                    })
                    .unwrap();
            }
        }
    });
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_batch_stage_progress() {
    use crate::ui::repo_tabs::native_test::take_bounds;

    let (_repo, target) = init_test_repo();
    const COUNT: usize = 1_280;
    for i in 0..COUNT {
        std::fs::write(
            target.root.join(format!("file-{i}.txt")),
            format!("blob {}", i % 64),
        )
        .unwrap();
    }
    with_changed_files(target.root, async |handle, cx| {
        handle
            .update(cx, |v, _, cx| {
                assert!(v.operation_progress_banner().is_none());
                let snap = v.workspace.daily.changes.clone().unwrap();
                assert_eq!(snap.unstaged.len(), COUNT);
                let paths = snap.unstaged.iter().map(|f| f.path.clone()).collect();
                v.dispatch_stage_all(snap, paths, true, cx);
                assert!(v.visible_write().is_some());
            })
            .unwrap();
        let mut saw_progress = false;
        let mut saw_banner_above_status = false;
        for _ in 0..1500 {
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
            let ready = handle
                .update(cx, |v, window, _| {
                    if let Some(banner) = take_bounds("operation-progress-banner") {
                        let status = take_bounds("status-bar").expect("status bar bounds");
                        assert!((banner.bottom() - status.top()).abs() <= px(1.));
                        assert!((status.bottom() - window.viewport_size().height).abs() <= px(1.));
                        assert!((banner.size.width - status.size.width).abs() <= px(1.));
                        saw_banner_above_status = true;
                    }
                    if let Some(active) = v.visible_write() {
                        if active.percent.is_some() {
                            assert!(v.operation_progress_banner().is_some());
                            saw_progress = true;
                        }
                        return false;
                    }
                    assert!(v.operation_progress_banner().is_none());
                    assert_eq!(v.workspace.daily.error, None);
                    v.files_ready()
                        && v.workspace
                            .daily
                            .changes
                            .as_ref()
                            .is_some_and(|s| s.staged.len() == COUNT && s.unstaged.is_empty())
                })
                .unwrap();
            if ready {
                assert!(saw_progress);
                assert!(saw_banner_above_status);
                return;
            }
        }
        panic!("Stage did not refresh the changed files list");
    });
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_git_diagnostic_selection_and_close() {
    use crate::ui::edit_menu::{EditCommand, EditMenuHost};
    use crate::ui::repo_tabs::native_test::{click, click_at, drag_right, measured, take_bounds};
    use githalo::git::diagnostics::Diagnostic;

    let (_repo, target) = init_test_repo();
    with_changed_files(target.root, async |handle, cx| {
        let detail = "warning: проверьте рабочую копию";
        let warning = |text: &str| {
            Rc::new(Diagnostic {
                detail: text.into(),
                error: false,
                message_start: 0,
                warning_start: 0,
            })
        };
        let shown = warning(detail);
        let incoming = warning("warning: новое сообщение");
        let mut step = 0;
        for _ in 0..90 {
            cx.background_executor()
                .timer(Duration::from_millis(70))
                .await;
            let advanced = handle
                .update(cx, |view, window, cx| {
                    let key = |keystroke: &'static str, window: &Window, cx: &mut gpui::App| {
                        let key = gpui::Keystroke::parse(keystroke).unwrap();
                        window.defer(cx, move |window, cx| {
                            assert!(window.dispatch_keystroke(key, cx));
                        });
                    };
                    let editor = match &view.overlay {
                        Some(Overlay::Dialog(Dialog::ErrorDetail(dialog))) => Some(&dialog.editor),
                        _ => None,
                    };
                    match step {
                        0 => {
                            view.git_diagnostics.clear();
                            view.git_diagnostics.push_back(shown.clone());
                            cx.notify();
                        }
                        1 if measured("git-diagnostics") => {
                            click("git-diagnostics", MouseButton::Left, false, window, cx);
                        }
                        2 => {
                            let Some(body) = take_bounds("error-detail-body") else {
                                return false;
                            };
                            let origin = body.origin + gpui::point(px(12.), px(12.));
                            drag_right(origin, px(48.), window, cx);
                        }
                        3 => {
                            let editor = editor.unwrap().read(cx);
                            assert!(!editor.selected_text().is_empty());
                            assert!(editor.selected_text().len() < detail.len());
                            assert!(detail.starts_with(editor.selected_text()));
                            let Some(body) = take_bounds("error-detail-body") else {
                                return false;
                            };
                            click_at(
                                body.origin + gpui::point(px(24.), px(12.)),
                                MouseButton::Right,
                                window,
                                cx,
                            );
                        }
                        4 => {
                            let editor = editor.unwrap().read(cx);
                            assert!(editor.edit_menu().is_some());
                            assert!(editor.edit_command_enabled(EditCommand::Copy));
                            assert!(!editor.edit_command_enabled(EditCommand::Cut));
                            key("escape", window, cx);
                        }
                        5 => {
                            assert!(editor.unwrap().read(cx).edit_menu().is_none());
                            key("ctrl-a", window, cx);
                        }
                        6 => {
                            assert_eq!(editor.unwrap().read(cx).selected_text(), detail);
                            key("delete", window, cx);
                        }
                        7 => {
                            assert_eq!(editor.unwrap().read(cx).text(), detail);
                            view.git_diagnostics.push_front(incoming.clone());
                            view.notice = Some("Unrelated notification".into());
                            cx.notify();
                            click("error-detail-close", MouseButton::Left, false, window, cx);
                        }
                        8 => {
                            assert!(view.overlay.is_none());
                            assert_eq!(view.git_diagnostics.len(), 1);
                            assert!(Rc::ptr_eq(&view.git_diagnostics[0], &incoming));
                            assert_eq!(view.notice.as_deref(), Some("Unrelated notification"));
                            click("git-diagnostics", MouseButton::Left, false, window, cx);
                        }
                        9 => {
                            assert_eq!(editor.unwrap().read(cx).text(), incoming.detail);
                            assert!(editor.unwrap().focus_handle(cx).is_focused(window));
                            key("tab", window, cx);
                        }
                        10 => {
                            assert!(!editor.unwrap().focus_handle(cx).is_focused(window));
                            click("error-detail-close", MouseButton::Left, false, window, cx);
                        }
                        11 => {
                            assert!(view.overlay.is_none());
                            assert!(view.git_diagnostic_pill(cx).is_none());
                        }
                        _ => return false,
                    }
                    true
                })
                .unwrap();
            if advanced {
                step += 1;
            }
            if step == 12 {
                return;
            }
        }
        panic!("Git diagnostic dialog test stopped at step {step}");
    });
}

fn with_changed_files(
    root: PathBuf,
    check: impl AsyncFnOnce(gpui::WindowHandle<DesktopView>, &mut gpui::AsyncApp) + 'static,
) {
    let profile = tempfile::tempdir().unwrap();
    let previous = std::env::var_os("GITHALO_DB");
    // This test runs alone in a dedicated process.
    unsafe { std::env::set_var("GITHALO_DB", profile.path().join("test.sqlite3")) };
    let done = Rc::new(std::cell::Cell::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let options = crate::ui::detached::options("Changed files test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                let prefs = AppPreferences {
                    start_working_tree: true,
                    commit_staging_view: true,
                    ..Default::default()
                };
                cx.new(|cx| DesktopView::new(w, prefs, None, cx))
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut repo = Some(root);
                for _ in 0..150 {
                    background.timer(Duration::from_millis(100)).await;
                    let ready = handle
                        .update(cx, |v, w, cx| {
                            if !v.workspace.ready {
                                return false;
                            }
                            if let Some(path) = repo.take() {
                                v.dispatch(Action::AddRepo { path, group: None }, cx);
                                return false;
                            }
                            if !v.files_ready() || v.workspace.daily.diff_loading {
                                return false;
                            }
                            v.working_focus.focus(w, cx);
                            true
                        })
                        .unwrap();
                    if ready {
                        break;
                    }
                }
                check(handle, cx).await;
                finished.set(true);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    unsafe {
        if let Some(value) = previous {
            std::env::set_var("GITHALO_DB", value);
        } else {
            std::env::remove_var("GITHALO_DB");
        }
    }
    assert!(done.get());
}
