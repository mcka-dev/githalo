use super::*;
use githalo::i18n::AppPreferences;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn key(w: &Window, cx: &mut App, key: &'static str) {
    w.defer(cx, move |w, cx| {
        assert!(w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx));
    });
}

fn page_size(scroll: &UniformListScrollHandle, w: &Window) -> usize {
    let height = scroll.0.borrow().last_item_size.unwrap().item.height;
    let rows = f32::from(height) / (f32::from(w.rem_size()) * history::LOG_ROW_REMS);
    assert!(rows >= 3.);
    rows.floor() as usize - 1
}

fn test_repo(count: usize) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    assert!(
        Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(&root)
            .status()
            .unwrap()
            .success()
    );
    let mut git = Command::new("git")
        .current_dir(&root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = git.stdin.take().unwrap();
    for i in 0..count {
        writeln!(input, "commit refs/heads/main\ncommitter Test <test@example.invalid> {} +0000\ndata 8\n{i:08}\n", 1700000000 + i).unwrap();
    }
    drop(input);
    assert!(git.wait().unwrap().success());
    std::fs::write(root.join("example.txt"), "working tree\n").unwrap();
    // This test runs alone, with an isolated workspace and preferences.
    unsafe {
        std::env::set_var("GITHALO_DB", temp.path().join("test.sqlite3"));
    }
    (temp, root)
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_graph_branch_labels() {
    use crate::ui::daily::tests::run_test_git;
    use crate::ui::repo_tabs::native_test::{click, measured, take_bounds};

    let (_temp, root) = test_repo(1);
    let name = "feature/TwoDetector-LargeBuffer-agent";
    run_test_git(&root, &["branch", "-m", name]);
    run_test_git(
        &root,
        &["update-ref", &format!("refs/remotes/origin/{name}"), "HEAD"],
    );
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(
                options("GitHalo · Branch labels".into(), None, cx),
                |w, cx| {
                    w.resize(size(px(1800.), px(900.)));
                    cx.new(|cx| {
                        DesktopView::new(
                            w,
                            AppPreferences {
                                show_commit_details: false,
                                start_working_tree: false,
                                ..Default::default()
                            },
                            None,
                            cx,
                        )
                    })
                },
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut root = Some(root);
                let mut left = None;
                let mut right = None;
                for _ in 0..150 {
                    bg.timer(Duration::from_millis(100)).await;
                    let complete = handle
                        .update(cx, |v, w, cx| {
                            if !v.workspace.ready {
                                return false;
                            }
                            if let Some(path) = root.take() {
                                v.dispatch(Action::AddRepo { path, group: None }, cx);
                                return false;
                            }
                            if ![
                                "log-tip-0",
                                "log-tip-1",
                                "log-working-branch",
                                "log-ref-position",
                            ]
                            .into_iter()
                            .all(measured)
                            {
                                return false;
                            }
                            let head = take_bounds("log-tip-0").unwrap();
                            let remote = take_bounds("log-tip-1").unwrap();
                            let working = take_bounds("log-working-branch").unwrap();
                            eprintln!(
                                "right={} head={head:?} remote={remote:?} working={working:?}",
                                v.graph_refs_right
                            );
                            assert!(head.right() < remote.left());
                            if let Some(wide) = right {
                                if w.viewport_size().width > px(1200.) || head.size.width >= wide {
                                    return false;
                                }
                                assert!(head.size.width > px(30.) && remote.size.width > px(30.));
                                return true;
                            }
                            assert!(head.size.width > px(190.) && remote.size.width > px(220.));
                            assert_eq!(head.size.width, working.size.width);
                            if let Some(x) = left {
                                if !v.graph_refs_right || head.left() == x {
                                    return false;
                                }
                                assert!(head.left() > x + px(100.));
                                assert!(working.left() > x + px(100.));
                                right = Some(head.size.width);
                                w.resize(size(px(1080.), px(900.)));
                            } else {
                                assert!(!v.graph_refs_right);
                                assert_eq!(head.left(), working.left());
                                left = Some(head.left());
                                click("log-ref-position", MouseButton::Left, false, w, cx);
                            }
                            false
                        })
                        .unwrap();
                    if complete {
                        finished.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::SeqCst));
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_graph_splitters() {
    use crate::ui::daily::tests::run_test_git;
    use crate::ui::repo_tabs::native_test::{
        control_center, double_click, drag_down, drag_right, measured, take_bounds,
    };
    use gpui::point;
    let (_temp, root) = test_repo(125);
    std::fs::create_dir_all(root.join("src/remote")).unwrap();
    for i in 0..60 {
        let dir = if i < 13 { "src/remote/" } else { "" };
        std::fs::write(root.join(format!("{dir}file-{i:02}.rs")), "base").unwrap();
    }
    run_test_git(&root, &["add", "src", "*.rs"]);
    run_test_git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Files",
        ],
    );
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened =
                cx.open_window(options("GitHalo · Splitters".into(), None, cx), |w, cx| {
                    w.resize(size(px(1500.), px(900.)));
                    cx.new(|cx| {
                        DesktopView::new(
                            w,
                            AppPreferences {
                                show_commit_details: true,
                                start_working_tree: false,
                                ..Default::default()
                            },
                            None,
                            cx,
                        )
                    })
                });
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let mut start = Point::default();
                let mut scroll_step = 0;
                let mut selected = None;
                let cases = [
                    ("log-details", false),
                    ("log-changed-files", false),
                    ("worktrees-sidebar", false),
                    ("inspector-refs", false),
                    ("inspector-details", false),
                    ("inspector-graph", true),
                    ("inspector-summary", true),
                ];
                for _ in 0..180 {
                    bg.timer(Duration::from_millis(100)).await;
                    if step < 2 {
                        handle
                            .update(cx, |v, _, cx| {
                                if step == 0 && v.workspace.ready {
                                    v.dispatch(
                                        Action::AddRepo {
                                            path: root.clone(),
                                            group: None,
                                        },
                                        cx,
                                    );
                                    step += 1;
                                } else if step == 1
                                    && !v.workspace.history_loading
                                    && !v.workspace.commits.is_empty()
                                {
                                    v.show_repo_view(Panel::ProjectFiles, cx);
                                    v.dispatch(
                                        Action::SelectCommit(v.workspace.commits[0].oid.clone()),
                                        cx,
                                    );
                                    step += 1;
                                }
                            })
                            .unwrap();
                        continue;
                    }
                    // Drag each thumb to the end and click back to the top without moving a splitter.
                    if scroll_step < 9 {
                        handle
                            .update(cx, |v, w, cx| {
                                let lists = [&v.project_scroll, &v.log_scroll, &v.change_scroll];
                                let active = scroll_step / 3;
                                let list = lists[active].0.borrow().base_handle.clone();
                                let bounds = list.bounds();
                                if list.max_offset().y <= px(0.) || !measured("log-details") {
                                    return;
                                }
                                let x = bounds.right() - crate::ui::scrollbar::WIDTH * 0.5;
                                match scroll_step % 3 {
                                    0 => {
                                        selected = v.workspace.selected_file.clone();
                                        start = control_center("log-details");
                                        drag_down(
                                            point(x, bounds.top() + px(8.)),
                                            bounds.size.height,
                                            w,
                                            cx,
                                        );
                                    }
                                    1 => {
                                        assert!(
                                            (list.offset().y + list.max_offset().y).abs() <= px(1.),
                                            "list {active}"
                                        );
                                        for (i, other) in lists.iter().enumerate() {
                                            if i != active {
                                                assert_eq!(
                                                    other.0.borrow().base_handle.offset().y,
                                                    px(0.)
                                                );
                                            }
                                        }
                                        assert_eq!(v.workspace.selected_file, selected);
                                        assert_eq!(control_center("log-details"), start);
                                        drag_down(point(x, bounds.top() + px(1.)), px(0.), w, cx);
                                    }
                                    _ => {
                                        assert_eq!(list.offset().y, px(0.));
                                        assert_eq!(v.workspace.selected_file, selected);
                                        assert_eq!(control_center("log-details"), start);
                                        eprintln!(
                                            "{} scrollbar passed",
                                            ["Files", "Graph", "Changed Files"][active]
                                        );
                                        if active == 2 {
                                            v.show_repo_view(Panel::Repositories, cx);
                                        }
                                    }
                                }
                                scroll_step += 1;
                            })
                            .unwrap();
                        continue;
                    }
                    const PHASES: usize = 5;
                    let case = (step - 2) / PHASES;
                    let (id, vertical) = cases[case];
                    let mut gesture = |w: &Window, cx: &mut App| {
                        if !measured(id) {
                            return;
                        }
                        if id == "inspector-details" {
                            let Some((header, state)) = take_bounds("inspect-state-header")
                                .zip(take_bounds("inspect-first-file-state"))
                            else {
                                return;
                            };
                            assert!(
                                (header.left() - state.left()).abs() <= px(1.),
                                "{header:?} {state:?}"
                            );
                            assert!(
                                (header.right() - state.right()).abs() <= px(1.),
                                "{header:?} {state:?}"
                            );
                            assert!(state.size.width > px(0.) && state.size.height <= px(27.));
                        }
                        let point = control_center(id);
                        let distance = if vertical {
                            point.y - start.y
                        } else {
                            point.x - start.x
                        };
                        match (step - 2) % PHASES {
                            0 => {
                                start = point;
                                if vertical {
                                    drag_down(point, px(36.), w, cx)
                                } else {
                                    drag_right(point, px(36.), w, cx)
                                }
                            }
                            1 if (distance - px(36.)).abs() <= px(2.) => double_click(id, w, cx),
                            2 if distance.abs() <= px(2.) => {
                                key(w, cx, if vertical { "down" } else { "right" })
                            }
                            3 if (distance - px(8.)).abs() <= px(2.) => key(w, cx, "home"),
                            4 if distance.abs() <= px(2.) => {
                                eprintln!("{id} moved and reset with mouse and keyboard")
                            }
                            _ => return,
                        }
                        step += 1;
                    };
                    if case < 3 {
                        handle.update(cx, |_, w, cx| gesture(w, cx)).unwrap();
                        if step == 2 + (case + 1) * PHASES {
                            handle
                                .update(cx, |v, _, cx| {
                                    if id == "log-details" {
                                        v.commit_details_position = CommitDetailsPosition::Bottom;
                                        cx.notify();
                                    } else if id == "log-changed-files" {
                                        v.show_repo_view(Panel::Worktrees, cx);
                                    } else if id == "worktrees-sidebar" {
                                        v.open_log(cx);
                                    }
                                })
                                .unwrap();
                        }
                    } else {
                        cx.update(|cx| {
                            if let Some(window) = cx
                                .windows()
                                .into_iter()
                                .find_map(|h| h.downcast::<Inspector>())
                            {
                                window.update(cx, |_, w, cx| gesture(w, cx)).unwrap();
                            }
                        });
                    }
                    if step == 2 + cases.len() * PHASES {
                        finished.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                eprintln!("Scrollbar phase {scroll_step}, splitter phase {step}");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::Relaxed));
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_graph_page_keys() {
    // Keep 120 visible rows, with the index snapshot at the selection anchor (row 2).
    let (_temp, root) = test_repo(116);
    for args in [
        &["stash", "push", "-u", "-m", "graph navigation"][..],
        &["commit", "--allow-empty", "-m", "tip"],
    ] {
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=UI Test",
                    "-c",
                    "user.email=ui@example.test"
                ])
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(root.join("example.txt"), "working tree\n").unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(
                options("GitHalo · Graph paging".into(), None, cx),
                |w, cx| {
                    // Journal only exists in the wide Working Tree layout.
                    w.resize(size(px(1640.), px(1080.)));
                    cx.new(|cx| DesktopView::new(w, AppPreferences::default(), None, cx))
                },
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let mut edge_step = 0;
                let mut page = 0;
                for _ in 0..150 {
                    bg.timer(Duration::from_millis(100)).await;
                    let advanced = if step < 11 {
                        handle
                            .update(cx, |v, w, cx| {
                                if matches!(step, 4 | 7 | 10) {
                                    let pos = v
                                        .workspace
                                        .selected_commit
                                        .as_deref()
                                        .and_then(|oid| v.workspace.commit_position(oid));
                                    let count = v.workspace.selected_commits.len();
                                    match edge_step {
                                        0 => {
                                            assert_eq!(pos, Some(2));
                                            key(w, cx, "ctrl-shift-end");
                                        }
                                        1 => {
                                            assert_eq!((pos, count), (Some(119), 118));
                                            key(w, cx, "ctrl-shift-home");
                                        }
                                        2 => {
                                            assert_eq!((pos, count), (Some(0), 3));
                                            key(w, cx, "home");
                                        }
                                        3 => {
                                            if v.log_has_worktree(cx) {
                                                assert!(v.log_worktree_selected());
                                            } else {
                                                assert_eq!((pos, count), (Some(0), 1));
                                            }
                                            key(w, cx, "end");
                                        }
                                        _ => {
                                            assert_eq!((pos, count), (Some(119), 1));
                                            v.dispatch(
                                                Action::SelectCommit(
                                                    v.workspace.commits[2].oid.clone(),
                                                ),
                                                cx,
                                            );
                                        }
                                    }
                                    edge_step = (edge_step + 1) % 5;
                                    if edge_step != 0 {
                                        return false;
                                    }
                                }
                                match step {
                                    0 if v.workspace.ready => v.dispatch(
                                        Action::AddRepo {
                                            path: root.clone(),
                                            group: None,
                                        },
                                        cx,
                                    ),
                                    1 | 4 | 7 if v.workspace.commits.len() == 120 => {
                                        assert_eq!(
                                            v.workspace.commits[2].stash,
                                            Some(githalo::stash::StashPart::Staged)
                                        );
                                        if step > 1 {
                                            assert_eq!(
                                                v.workspace.selected_commit.as_ref(),
                                                Some(&v.workspace.commits[2].oid)
                                            );
                                        }
                                        v.working_journal_collapsed = false;
                                        v.working_journal_height = Some(px(300.));
                                        v.show_repo_view(
                                            [
                                                Panel::Repositories,
                                                Panel::ProjectFiles,
                                                Panel::Commit,
                                            ][step / 3],
                                            cx,
                                        );
                                    }
                                    2 | 5 | 8
                                        if v.workspace.commits.len() == 120
                                            && !v.workspace.history_loading =>
                                    {
                                        if !v.log_focus.is_focused(w)
                                            || v.workspace.selected_commit.as_ref()
                                                != Some(&v.workspace.commits[2].oid)
                                        {
                                            v.dispatch(
                                                Action::SelectCommit(
                                                    v.workspace.commits[2].oid.clone(),
                                                ),
                                                cx,
                                            );
                                            v.log_focus.focus(w, cx);
                                            return false;
                                        }
                                        page = page_size(&v.log_scroll, w);
                                        key(w, cx, "pagedown");
                                    }
                                    3 | 6 | 9 => {
                                        assert_eq!(
                                            v.workspace.selected_commit.as_ref(),
                                            Some(&v.workspace.commits[2 + page].oid),
                                            "step {step}"
                                        );
                                        assert!(
                                            v.log_scroll.0.borrow().base_handle.offset().y < px(0.)
                                        );
                                        key(w, cx, "pageup");
                                    }
                                    10 => {
                                        assert_eq!(
                                            v.workspace.selected_commit.as_ref(),
                                            Some(&v.workspace.commits[2].oid)
                                        );
                                        v.open_log(cx);
                                    }
                                    _ => return false,
                                }
                                true
                            })
                            .unwrap()
                    } else {
                        cx.update(|cx| {
                            let Some(inspector) = cx
                                .windows()
                                .into_iter()
                                .find_map(|h| h.downcast::<Inspector>())
                            else {
                                return false;
                            };
                            inspector
                                .update(cx, |v, w, cx| {
                                    let Some(log) = &v.log else {
                                        return false;
                                    };
                                    if log.commits.len() != 120
                                        || v.log_scroll.0.borrow().last_item_size.is_none()
                                    {
                                        return false;
                                    }
                                    match step {
                                        11 => {
                                            use crate::ui::list_keys::Move;
                                            assert!(matches!(
                                                log.refs.last(),
                                                Some(branches::BranchTreeRow::Stash { .. })
                                            ));
                                            let page = log.branch_page.clone();
                                            v.move_log_ref(&Move::Last, w, cx);
                                            v.move_log_ref(&Move::Toggle, w, cx);
                                            assert!(Arc::ptr_eq(
                                                &page,
                                                &v.log.as_ref().unwrap().commits
                                            ));
                                            v.move_log_ref(&Move::Open, w, cx);
                                            let log = v.log.as_ref().unwrap();
                                            assert_eq!(log.commits.len(), 120);
                                            assert_eq!(log.selected, Some(1));
                                            v.select_nodes(2, false, false, cx);
                                            v.log_graph_focus.focus(w, cx);
                                        }
                                        12 => {
                                            page = page_size(&v.log_scroll, w);
                                            key(w, cx, "pagedown");
                                        }
                                        13 => {
                                            assert_eq!(log.selected, Some(2 + page));
                                            key(w, cx, "pageup");
                                        }
                                        14 => {
                                            assert_eq!(log.selected, Some(2));
                                            key(w, cx, "ctrl-shift-end");
                                        }
                                        15 => {
                                            assert_eq!(
                                                (log.selected, log.selection.len()),
                                                (Some(119), 118)
                                            );
                                            key(w, cx, "ctrl-shift-home");
                                        }
                                        16 => {
                                            assert_eq!(
                                                (log.selected, log.selection.len()),
                                                (Some(0), 3)
                                            );
                                            key(w, cx, "end");
                                        }
                                        17 => {
                                            assert_eq!(
                                                (log.selected, log.selection.len()),
                                                (Some(119), 1)
                                            );
                                            key(w, cx, "home");
                                        }
                                        18 => {
                                            assert_eq!(
                                                (log.selected, log.selection.len()),
                                                (Some(0), 1)
                                            );
                                            v.split = true;
                                            v.patch =
                                                Some(Rc::new(history::ParsedPatch::for_path(
                                                    "@@ -1 +1 @@\n-old value\n+new value\n",
                                                    None,
                                                )));
                                            cx.notify();
                                        }
                                        _ => return check_diff_menu(step, v, w, cx),
                                    }
                                    true
                                })
                                .unwrap()
                        })
                    };
                    if advanced {
                        eprintln!("Passed phase {step}");
                        step += 1;
                    }
                    if step == 29 {
                        break;
                    }
                }
                eprintln!("Graph navigation and diff menus completed {step}/29");
                finished.store(step == 29, Ordering::Relaxed);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::Relaxed));
}

fn check_diff_menu(step: usize, view: &Inspector, w: &Window, cx: &mut App) -> bool {
    use crate::ui::repo_tabs::native_test::{click, click_at};
    use history::{DiffSelectionSide::*, DiffTextPos};
    let patch = view.patch.as_ref().unwrap();
    match step {
        19 => {
            let Some(point) = patch.selection.text_row_center(SplitRight) else {
                return false;
            };
            let row = patch.visible_split_rows[0];
            patch.selection.set_range(
                SplitRight,
                DiffTextPos { row, byte: 0 },
                DiffTextPos { row, byte: 3 },
            );
            click_at(point, MouseButton::Right, w, cx);
        }
        20 => {
            assert_eq!(patch.selected_text().as_deref(), Some("new"));
            assert!(view.menu.is_some());
            key(w, cx, "down");
        }
        21 => key(w, cx, "enter"),
        22 => {
            assert!(view.menu.is_none());
            assert_eq!(patch.selected_text().as_deref(), Some("new value"));
            key(w, cx, "shift-f10");
        }
        23 => {
            assert!(view.menu.is_some());
            key(w, cx, "escape");
        }
        24 => {
            assert!(view.menu.is_none());
            let point = patch.selection.text_row_center(SplitLeft).unwrap();
            click_at(point, MouseButton::Right, w, cx);
        }
        25 => click(("window-command", 8usize), MouseButton::Left, false, w, cx),
        26 => {
            assert!(view.menu.is_none());
            assert_eq!(patch.selected_text().as_deref(), Some("old value"));
            let point = patch.selection.text_row_center(SplitRight).unwrap();
            click_at(point, MouseButton::Right, w, cx);
        }
        27 => key(w, cx, "ctrl-a"),
        _ => {
            assert!(view.menu.is_none());
            assert_eq!(patch.selected_text().as_deref(), Some("new value"));
        }
    }
    true
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_auto_history() {
    let (_temp, root) = test_repo(4321);
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(
                options("GitHalo · Long history".into(), None, cx),
                |w, cx| cx.new(|cx| DesktopView::new(w, AppPreferences::default(), None, cx)),
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let top = |scroll: &UniformListScrollHandle| {
                    scroll.0.borrow().base_handle.logical_scroll_top().0
                };
                for _ in 0..250 {
                    bg.timer(Duration::from_millis(100)).await;
                    let advanced = if step < 10 {
                        handle
                            .update(cx, |v, w, cx| {
                                let ws = &v.workspace;
                                if ws.history_loading {
                                    return false;
                                }
                                let start = ws.history_window.start;
                                let len = ws.commits.len();
                                let row = top(&v.log_scroll);
                                let selected = ws
                                    .selected_commit
                                    .as_deref()
                                    .and_then(|oid| ws.commit_position(oid));
                                match step {
                                    0 if ws.ready => v.dispatch(
                                        Action::AddRepo {
                                            path: root.clone(),
                                            group: None,
                                        },
                                        cx,
                                    ),
                                    1 if len == 200 => v.show_repo_view(Panel::Repositories, cx),
                                    2 if len == 200
                                        && v.log_scroll.0.borrow().last_item_size.is_some() =>
                                    {
                                        v.log_focus.focus(w, cx);
                                        key(w, cx, "end");
                                    }
                                    3 if start == 2321 && row > 1900 => {
                                        assert_eq!(selected, Some(1999));
                                        assert_eq!(ws.commits.last().unwrap().subject, "00000000");
                                        assert!(!ws.history_window.more);
                                        key(w, cx, "home");
                                    }
                                    4 if start == 0 && row == 0 => {
                                        assert!(v.log_worktree_selected());
                                        v.dispatch(
                                            Action::SelectCommit(
                                                v.workspace.commits[1985].oid.clone(),
                                            ),
                                            cx,
                                        );
                                        v.log_scroll
                                            .scroll_to_item(1970, gpui::ScrollStrategy::Top);
                                        cx.notify();
                                    }
                                    5 if start == 1000 => {
                                        assert_eq!(selected, Some(985));
                                        // The first window includes one extra Working Tree row.
                                        assert_eq!(row, 1970 - 1 - 1000);
                                        v.log_scroll
                                            .scroll_to_item(1970, gpui::ScrollStrategy::Top);
                                        cx.notify();
                                    }
                                    6 if start == 2000 => {
                                        assert!(row.abs_diff(970) <= 1, "row {row}");
                                        v.log_scroll.scroll_to_bottom();
                                        cx.notify();
                                    }
                                    7 if start == 2321 => {
                                        assert!(!ws.history_window.more);
                                        assert_eq!(ws.commits.last().unwrap().subject, "00000000");
                                        v.log_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                                        cx.notify();
                                    }
                                    8 if start == 1321 => {
                                        assert!(row.abs_diff(1000) <= 1, "row {row}");
                                        key(w, cx, "home");
                                    }
                                    9 if start == 0 && row == 0 => v.open_log(cx),
                                    _ => return false,
                                }
                                true
                            })
                            .unwrap()
                    } else {
                        cx.update(|cx| {
                            let Some(inspector) = cx
                                .windows()
                                .into_iter()
                                .find_map(|h| h.downcast::<Inspector>())
                            else {
                                return false;
                            };
                            inspector
                                .update(cx, |v, w, cx| {
                                    let Some(log) = &v.log else {
                                        return false;
                                    };
                                    if log.paging.is_some()
                                        || log.commits.is_empty()
                                        || v.log_scroll.0.borrow().last_item_size.is_none()
                                    {
                                        return false;
                                    }
                                    let row = top(&v.log_scroll);
                                    match step {
                                        10 => {
                                            v.log_graph_focus.focus(w, cx);
                                            key(w, cx, "end");
                                        }
                                        11 if log.window.start == 2321 && row > 1900 => {
                                            assert_eq!(log.selected, Some(1999));
                                            assert_eq!(log.commits[1999].subject, "00000000");
                                            key(w, cx, "home");
                                        }
                                        12 if log.window.start == 0 && row == 0 => {
                                            assert_eq!(log.selected, Some(0));
                                            v.log_scroll.scroll_to_bottom();
                                            cx.notify();
                                        }
                                        13 if log.window.start == 1000 => {
                                            assert!((900..1000).contains(&row), "row {row}")
                                        }
                                        _ => return false,
                                    }
                                    true
                                })
                                .unwrap()
                        })
                    };
                    if advanced {
                        eprintln!("Passed phase {step}");
                        step += 1;
                    }
                    if step == 14 {
                        break;
                    }
                }
                eprintln!("Long graph navigation completed {step}/14");
                finished.store(step == 14, Ordering::Relaxed);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::Relaxed));
}
