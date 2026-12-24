use super::*;
use std::process::Command;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
    Threading::GetCurrentProcess,
};

thread_local! {
    static TAB_CONTROLS: std::cell::RefCell<HashMap<gpui::ElementId, Bounds<Pixels>>> = Default::default();
}

pub(in crate::ui) fn track(control: gpui::Stateful<Div>) -> gpui::Stateful<Div> {
    let id = gpui::Element::id(&control).unwrap();
    track_as(control, id)
}

pub(in crate::ui) fn track_as(
    control: gpui::Stateful<Div>,
    id: gpui::ElementId,
) -> gpui::Stateful<Div> {
    control.child(
        canvas(
            move |bounds, _, _| {
                TAB_CONTROLS.with_borrow_mut(|controls| controls.insert(id, bounds));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0(),
    )
}

pub(in crate::ui) fn take_bounds(id: &'static str) -> Option<Bounds<Pixels>> {
    TAB_CONTROLS.with_borrow_mut(|controls| controls.remove(&id.into()))
}

pub(in crate::ui) fn measured(id: impl Into<gpui::ElementId>) -> bool {
    TAB_CONTROLS.with_borrow(|controls| controls.contains_key(&id.into()))
}

pub(in crate::ui) fn double_click(id: &'static str, w: &Window, cx: &mut App) {
    let position = control_center(id);
    for count in 1..=2 {
        pointer_gesture(
            position,
            MouseButton::Left,
            Default::default(),
            count,
            Default::default(),
            w,
            cx,
        );
    }
}

pub(in crate::ui) fn click(
    id: impl Into<gpui::ElementId>,
    button: MouseButton,
    on_tab: bool,
    w: &Window,
    cx: &mut App,
) {
    let id = id.into();
    let mut position = TAB_CONTROLS.with_borrow(|controls| controls[&id].center());
    if on_tab {
        // Click the title immediately to the left of the measured close button.
        position.x -= px(25.);
    }
    click_at(position, button, w, cx);
}

pub(in crate::ui) fn control_center(id: &'static str) -> gpui::Point<Pixels> {
    TAB_CONTROLS.with_borrow(|controls| controls[&id.into()].center())
}

pub(in crate::ui) fn drag_right(
    position: gpui::Point<Pixels>,
    delta: Pixels,
    w: &Window,
    cx: &mut App,
) {
    pointer_gesture(
        position,
        MouseButton::Left,
        gpui::point(delta, px(0.)),
        1,
        Default::default(),
        w,
        cx,
    );
}

pub(in crate::ui) fn drag_down(
    position: gpui::Point<Pixels>,
    delta: Pixels,
    w: &Window,
    cx: &mut App,
) {
    pointer_gesture(
        position,
        MouseButton::Left,
        gpui::point(px(0.), delta),
        1,
        Default::default(),
        w,
        cx,
    );
}

pub(in crate::ui) fn click_at(
    position: gpui::Point<Pixels>,
    button: MouseButton,
    w: &Window,
    cx: &mut App,
) {
    pointer_gesture(
        position,
        button,
        Default::default(),
        1,
        Default::default(),
        w,
        cx,
    );
}

fn pointer_gesture(
    mut position: gpui::Point<Pixels>,
    button: MouseButton,
    delta: gpui::Point<Pixels>,
    click_count: usize,
    modifiers: gpui::Modifiers,
    w: &Window,
    cx: &mut App,
) {
    use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    w.defer(cx, move |w, cx| {
        w.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }),
            cx,
        );
        w.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button,
                click_count,
                first_mouse: false,
                modifiers,
            }),
            cx,
        );
        if delta != Default::default() {
            position += delta;
            w.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(button),
                    ..Default::default()
                }),
                cx,
            );
        }
        w.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button,
                click_count,
                modifiers,
            }),
            cx,
        );
    });
}

fn tab_close_step(
    step: usize,
    ids: &[WorktreeId],
    v: &mut DesktopView,
    w: &mut Window,
    cx: &mut Context<DesktopView>,
) -> bool {
    use MouseButton::{Left, Middle, Right};
    use githalo::project_files::search::SearchMode;
    let repo = ("close-repo-tab", ids[1].get() as usize);
    let file = ("close-project-file-tab", 0usize);
    match step {
        // A middle click on an inactive pinned repository must respect its lock.
        0 if v.repo_tabs.ids().len() == 2 => {
            assert_eq!(v.workspace.selected, Some(ids[0]));
            click(repo, Middle, true, w, cx);
        }
        1 => {
            assert!(matches!(
                &v.overlay,
                Some(Overlay::Dialog(Dialog::CloseRepoTabs { tabs, .. }))
                    if tabs.len() == 1 && tabs[0].id == ids[1]
            ));
            v.close_overlay(w, cx);
            assert_eq!(v.workspace.selected, Some(ids[0]));
            v.show_repo_view(Panel::ProjectFiles, cx);
            v.open_project_file_tab("a.txt".into(), true, w, cx);
        }
        2 if v.active_code_editor().is_some() => {
            v.open_project_file_tab("b.txt".into(), true, w, cx)
        }
        3 if v.active_code_editor().is_some() => {
            let ed = v.active_code_editor().unwrap();
            ed.update(cx, |ed, cx| ed.insert_selection("edit", w, cx));
            assert!(ed.read(cx).is_dirty());
            click(file, Middle, true, w, cx);
        }
        4 => {
            assert_eq!(v.workspace.open_project_files.len(), 1);
            assert_eq!(
                v.workspace.active_project_file.as_deref(),
                Some(std::path::Path::new("b.txt"))
            );
            click(file, Middle, false, w, cx);
        }
        5 => {
            assert!(matches!(
                &v.overlay,
                Some(Overlay::Dialog(Dialog::UnsavedChanges(PendingDirtyAction::CloseFiles {
                    paths, ..
                }))) if paths.len() == 1
            ));
            v.close_overlay(w, cx);
            v.workspace.selected_file = Some("a.txt".into());
            cx.notify();
        }
        // Commit diff, repository version and standalone diff use separate viewers.
        6 => click("close-commit-diff-tab", Middle, true, w, cx),
        7 => {
            assert!(v.workspace.selected_file.is_none());
            let target = v.active_worktree().unwrap().clone();
            v.open_repo_version_tab(target, "HEAD".into(), "a.txt".into(), cx);
        }
        8 | 10 => {
            let id = v.custom_tabs.active_id.unwrap();
            click(("close-custom-tab", id as usize), Middle, true, w, cx);
        }
        9 => {
            assert!(v.custom_tabs.tabs.is_empty());
            let target = v.active_worktree().unwrap().clone();
            let file = githalo::history::ChangedFile {
                path: "b.txt".into(),
                status: "M".into(),
                previous_path: None,
            };
            v.open_commit_file_diff_tab(target, vec!["HEAD".into()], file, None, cx);
        }
        // Cancel once, then discard edits and close the entire document strip.
        11 => {
            assert!(v.custom_tabs.tabs.is_empty());
            let target = v.active_worktree().unwrap().clone();
            v.open_repo_version_tab(target, "HEAD".into(), "b.txt".into(), cx);
            v.open_project_file_tab("a.txt".into(), true, w, cx);
            v.workspace.selected_file = Some("a.txt".into());
        }
        12 if v.active_code_editor().is_some() => click(file, Right, true, w, cx),
        13 | 16 | 19 => {
            assert!(v.visible_menu(cx).is_some());
            click("close-all", Left, false, w, cx);
        }
        14 | 17 => {
            let Some(Overlay::Dialog(Dialog::UnsavedChanges(action))) = &v.overlay else {
                panic!("missing unsaved changes prompt at {step}")
            };
            assert!(
                matches!(action, PendingDirtyAction::CloseFiles { paths, .. } if paths.len() == 2)
            );
            if step == 14 {
                v.close_overlay(w, cx);
            } else {
                v.execute_pending_dirty_action(action.clone(), false, w, cx);
            }
        }
        15 => {
            assert_eq!(v.workspace.open_project_files.len(), 2);
            assert_eq!(v.custom_tabs.tabs.len(), 1);
            assert!(v.workspace.selected_file.is_some());
            click(file, Right, true, w, cx);
        }
        // Close both repositories, then reopen a preview and middle-click its X.
        18 => {
            assert!(v.workspace.open_project_files.is_empty() && v.custom_tabs.tabs.is_empty());
            assert!(v.workspace.selected_file.is_none());
            assert_eq!(v.repo_tabs.ids().len(), 2);
            click(repo, Right, true, w, cx);
        }
        20 => {
            let Some(Overlay::Dialog(Dialog::CloseRepoTabs { tabs, anchor })) = &v.overlay else {
                panic!("missing pinned tabs prompt")
            };
            assert_eq!(tabs.len(), 2);
            assert_eq!(*anchor, None);
            let tabs = tabs.clone();
            v.close_overlay(w, cx);
            v.confirm_close_tabs(tabs, None, w, cx);
        }
        21 => {
            assert!(v.repo_tabs.ids().is_empty() && v.workspace.selected.is_none());
            assert_eq!(v.workspace.repos.len(), 2);
            v.request_tab(ids[1], None, false, None, w, cx);
        }
        22 if v.workspace.selected == Some(ids[1]) => {
            assert_eq!(v.repo_tabs.rail.preview, Some(ids[1]));
            v.repo_tabs.focus.focus(w, cx);
            w.defer(cx, |w, cx| {
                assert!(w.dispatch_keystroke(gpui::Keystroke::parse("menu").unwrap(), cx));
            });
        }
        23 => {
            assert!(matches!(v.visible_menu(cx), Some(MenuKind::RepoTab(id)) if *id == ids[1]));
            v.close_overlay(w, cx);
            v.show_repo_view(Panel::ProjectFiles, cx);
        }
        // While History is also visible, Menu should target the file tree.
        24 => {
            let Some(index) = v
                .workspace
                .tree
                .iter()
                .position(|row| row.path == std::path::Path::new("a.txt"))
            else {
                return false;
            };
            let scroll = v.project_scroll.0.borrow();
            let Some(row) = scroll.base_handle.bounds_for_item(index) else {
                return false;
            };
            click_at(row.center() + scroll.base_handle.offset(), Left, w, cx);
        }
        25 => {
            w.defer(cx, |w, cx| {
                for key in ["down", "menu"] {
                    assert!(
                        w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx),
                        "{key}"
                    );
                }
            });
        }
        26 => {
            use super::super::file_viewer::ProjectEntryMenuTarget;
            assert!(
                matches!(v.visible_menu(cx), Some(MenuKind::ProjectEntry(ProjectEntryMenuTarget::File(path))) if path == std::path::Path::new("b.txt"))
            );
            v.close_overlay(w, cx);
        }
        27 => {
            let scroll = v.project_scroll.0.borrow();
            let b = v.project_tree_cursor().unwrap();
            click_at(
                scroll.base_handle.bounds_for_item(b).unwrap().center()
                    + scroll.base_handle.offset(),
                Left,
                w,
                cx,
            );
        }
        28 => {
            w.defer(cx, |w, cx| {
                for key in ["shift-up", "menu"] {
                    assert!(
                        w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx),
                        "{key}"
                    );
                }
            });
        }
        29 | 31 | 37 => {
            use super::super::file_viewer::ProjectEntryMenuTarget;
            let Some(MenuKind::ProjectEntry(ProjectEntryMenuTarget::Multiple(batch))) =
                v.visible_menu(cx).cloned()
            else {
                panic!("expected a multi-selection popup at {step}")
            };
            let mixed = step == 37;
            let expected = if mixed {
                vec!["folder", "a.txt", "b.txt"]
            } else {
                vec!["a.txt", "b.txt"]
            };
            assert_eq!(
                batch.paths.as_ref(),
                expected.into_iter().map(PathBuf::from).collect::<Vec<_>>()
            );
            // These are untracked files. Only open, delete and copy are common.
            assert!(!batch.can_index(v));
            let items = v.project_entry_menu_items(&ProjectEntryMenuTarget::Multiple(batch), cx);
            assert_eq!(items.len(), if mixed { 4 } else { 6 });
            v.close_overlay(w, cx);
        }
        30 | 32 => {
            let scroll = v.project_scroll.0.borrow();
            let i = if step == 30 { 2 } else { 0 };
            click_at(
                scroll.base_handle.bounds_for_item(i).unwrap().center()
                    + scroll.base_handle.offset(),
                Right,
                w,
                cx,
            );
        }
        33 => {
            use super::super::file_viewer::ProjectEntryMenuTarget;
            assert!(matches!(
                v.visible_menu(cx),
                Some(MenuKind::ProjectEntry(ProjectEntryMenuTarget::Dir(_)))
            ));
            v.close_overlay(w, cx);
        }
        34 => {
            let scroll = v.project_scroll.0.borrow();
            click_at(
                scroll.base_handle.bounds_for_item(1).unwrap().center()
                    + scroll.base_handle.offset(),
                Left,
                w,
                cx,
            );
        }
        35 | 36 => {
            if step == 36 {
                assert!((0..3).all(|i| v.project_row_selected(i)));
            }
            let key = if step == 35 { "ctrl-a" } else { "shift-f10" };
            w.defer(cx, move |w, cx| {
                assert!(
                    w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx),
                    "{key}"
                );
            });
        }
        38 => {
            let scroll = v.project_scroll.0.borrow();
            let position = scroll.base_handle.bounds_for_item(0).unwrap().center()
                + scroll.base_handle.offset();
            pointer_gesture(
                position,
                Left,
                Default::default(),
                1,
                gpui::Modifiers {
                    control: true,
                    ..Default::default()
                },
                w,
                cx,
            );
        }
        39 => {
            assert!(!v.project_row_selected(0) && !v.workspace.tree[0].expanded);
            assert!(v.project_row_selected(1) && v.project_row_selected(2));
            w.defer(cx, |w, cx| {
                assert!(w.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx));
            });
        }
        40 => {
            assert_eq!(v.workspace.open_project_files.len(), 2);
            v.file_options.group = githalo::project_files::search::FileGrouping::Extension;
            v.file_viewer_ui
                .tree_filter
                .update(cx, |field, cx| field.set_text("txt".into(), cx));
        }
        41 => {
            use super::super::list_keys::Gesture;
            let Some((rows, _)) = v.selected_search_hit(cx) else {
                return false;
            };
            assert_eq!(rows.row_count(), 3);
            assert!(v.project_single_selection());
            v.select_project_row(0, Gesture::Single, cx);
            v.move_search_selection(&super::super::list_keys::Move::Last, Gesture::Range, w, cx);
            assert!(v.project_row_selected(0) && v.project_row_selected(1));
            v.project_row_menu(0, gpui::point(px(300.), px(270.)), w, cx);
        }
        42 => {
            use super::super::file_viewer::ProjectEntryMenuTarget;
            let Some(MenuKind::ProjectEntry(ProjectEntryMenuTarget::Multiple(batch))) =
                v.visible_menu(cx).cloned()
            else {
                panic!("expected a grouped search popup")
            };
            assert_eq!(batch.paths.len(), 2);
            v.close_overlay(w, cx);
            v.file_viewer_ui
                .tree_filter
                .update(cx, |field, cx| field.set_text("a.txt".into(), cx));
            v.sync_file_search(cx);
            assert!(!batch.current(v));
        }
        43 => {
            assert_eq!(v.file_options.mode, SearchMode::Quick);
            v.file_viewer_ui
                .tree_filter
                .update(cx, |f, cx| f.set_text("txt".into(), cx));
            click("files-wildcard", Left, false, w, cx);
        }
        44..=46 if v.workspace.file_search.ready() && v.workspace.file_search.query() == "txt" => {
            let field = &v.file_viewer_ui.tree_filter;
            assert_eq!(field.read(cx).text(), "txt");
            assert!(field.focus_handle(cx).is_focused(w));
            let mode = [SearchMode::Wildcard, SearchMode::Regex, SearchMode::Quick][step - 44];
            assert_eq!(v.file_options.mode, mode);
            assert_eq!(v.workspace.file_search.options().mode, mode);
            let count = v.workspace.file_search.results().unwrap().len();
            assert_eq!(count, if step == 44 { 0 } else { 2 });
            if step == 46 {
                click(repo, Middle, false, w, cx);
            } else {
                click("files-regex", Left, false, w, cx);
            }
        }
        47 => {
            assert!(v.overlay.is_none());
            assert!(v.repo_tabs.ids().is_empty() && v.workspace.selected.is_none());
        }
        _ => return false,
    }
    true
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_tab_middle_click_and_close_all() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("workspace.sqlite3");
    let roots = ["Alpha", "Beta"].map(|name| {
        let path = dir.path().join(name);
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        std::fs::create_dir(path.join("folder")).unwrap();
        std::fs::write(path.join("a.txt"), "first").unwrap();
        std::fs::write(path.join("b.txt"), "second").unwrap();
        path.canonicalize().unwrap()
    });
    let ids = githalo::registry::Registry::open(&db)
        .unwrap()
        .register_batch(&roots, None)
        .unwrap();
    let prefs = AppPreferences {
        open_tabs: ids.iter().map(|id| id.get()).collect(),
        ..Default::default()
    };
    let previous = std::env::var_os("GITHALO_DB");
    // Run in a separate test process with an isolated profile.
    unsafe { std::env::set_var("GITHALO_DB", &db) };
    let done = Arc::new(Mutex::new(false));
    let result = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            bind_keys(cx);
            let options = detached::options("Tab close test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                cx.new(|cx| DesktopView::new(w, prefs, None, cx))
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                for _ in 0..180 {
                    background.timer(Duration::from_millis(130)).await;
                    let advance = handle
                        .update(cx, |v, w, cx| tab_close_step(step, &ids, v, w, cx))
                        .unwrap();
                    if advance {
                        step += 1;
                    }
                    if step == 48 {
                        break;
                    }
                }
                *done.lock().unwrap() = step == 48;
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
    assert!(*result.lock().unwrap());
}

fn fixture() -> (tempfile::TempDir, PathBuf, Vec<WorktreeId>) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("workspace.sqlite3");
    let roots: Vec<_> = (0..100)
        .map(|i| dir.path().join(format!("sample-{i:02}")))
        .collect();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir.path())
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {:?}", out.stderr);
    };
    git(&["init", "-q", "sample-00"]);
    git(&[
        "-C",
        "sample-00",
        "commit",
        "-qm",
        "tab fixture",
        "--allow-empty",
    ]);
    for i in 1..roots.len() {
        git(&[
            "-C",
            "sample-00",
            "worktree",
            "add",
            "-q",
            "--detach",
            &format!("../sample-{i:02}"),
        ]);
    }
    for i in 0..100 {
        std::fs::write(roots[0].join(format!("match-{i:02}.txt")), "tab A\n").unwrap();
    }
    std::fs::write(roots[1].join("other.txt"), "tab B\n").unwrap();
    let roots: Vec<_> = roots
        .into_iter()
        .map(|p| p.canonicalize().unwrap())
        .collect();
    let ids = githalo::registry::Registry::open(&db)
        .unwrap()
        .register_batch(&roots, None)
        .unwrap();
    (dir, db, ids)
}

fn report_memory() {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // The pseudo-handle is valid for this process and needs no close.
    assert_ne!(
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) },
        0
    );
    eprintln!(
        "peak working set {:.1} MiB",
        counters.PeakWorkingSetSize as f64 / 1048576.
    );
}

fn report_times(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    assert_eq!(samples.len(), 40);
    eprintln!(
        "{label} n=40 p50={:?} p95={:?} max={:?}",
        samples[19], samples[37], samples[39]
    );
}

#[test]
#[ignore = "isolated Workspace performance run with 100 temporary worktrees"]
fn workspace_hundred_tabs_round_trip() {
    let (_dir, db, ids) = fixture();
    let (mut workspace, updates) = Workspace::new(db);
    workspace.panel = Panel::Commit;
    workspace.prefer_initial_tabs(ids.clone());
    let wait = |w: &mut Workspace, ready: fn(&Workspace) -> bool| {
        let start = Instant::now();
        while !ready(w) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "selected={:?} message={:?} error={:?} repos={}",
                w.selected,
                w.message,
                w.daily.error,
                w.repos.len()
            );
            if let Ok(update) = updates.try_recv() {
                w.apply(update);
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    wait(&mut workspace, |w| w.ready && w.daily.changes.is_some());
    assert_eq!(workspace.selected, Some(ids[0]));
    assert_eq!(workspace.repos.len(), ids.len());
    let mut rail = Rail::default();
    for &id in &ids {
        rail.open(id, true);
    }
    assert_eq!(rail.ids, ids);
    let path = PathBuf::from("match-99.txt");
    workspace.dispatch(Action::Daily(DailyAction::OpenChange {
        snapshot: workspace.daily.changes.clone().unwrap(),
        side: githalo::staging::DiffSide::Unstaged,
        path: path.clone(),
    }));
    wait(&mut workspace, |w| w.daily.diff.is_some());
    let mut activate = |w: &mut Workspace, i: usize, panel| {
        let target = w.repo(ids[i]).unwrap().target.clone();
        rail.open(ids[i], true);
        assert!(w.activate_tab(
            Some(&target),
            panel,
            Some("HEAD".to_owned()),
            None,
            githalo::history::RECENT_LIMIT
        ));
        assert_eq!(w.selected, Some(ids[i]));
    };
    activate(&mut workspace, 1, Panel::Commit);
    wait(&mut workspace, |w| w.daily.changes.is_some());
    assert!(workspace.daily.selection.is_none());
    activate(&mut workspace, 0, Panel::Commit);
    assert_eq!(workspace.daily.selection.as_ref().unwrap().1, path);
    wait(&mut workspace, |w| w.daily.diff.is_some());
    assert_eq!(workspace.daily.diff.as_ref().unwrap().file.path, path);
    for i in [6, 14, 20, 87, 64, 99] {
        activate(&mut workspace, i, Panel::Repositories);
    }
    let history_ready = |w: &Workspace| !w.history_loading && !w.commits.is_empty();
    wait(&mut workspace, history_ready);
    assert_eq!(workspace.selected, Some(ids[99]));
    let mut dispatch = Vec::new();
    let mut validation = Vec::new();
    for i in 2..42 {
        let start = Instant::now();
        activate(&mut workspace, i, Panel::Repositories);
        dispatch.push(start.elapsed());
        wait(&mut workspace, history_ready);
        validation.push(start.elapsed());
        assert_eq!(workspace.commits[0].subject, "tab fixture");
    }
    report_times("dispatch", &mut dispatch);
    report_times("history validated", &mut validation);
    report_memory();
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_hundred_tabs_round_trip() {
    let (_dir, db, ids) = fixture();
    std::fs::write(
        _dir.path().join("sample-00/match-99.txt"),
        "demo line\n".repeat(10_000),
    )
    .unwrap();
    let prefs = AppPreferences {
        open_tabs: ids.iter().map(|id| id.get()).collect(),
        start_working_tree: true,
        commit_staging_view: true,
        workflow_keys: true,
        ..Default::default()
    };
    // The test process owns its temporary profile.
    let previous = std::env::var_os("GITHALO_DB");
    unsafe { std::env::set_var("GITHALO_DB", &db) };
    let finished = Arc::new(Mutex::new(false));
    let result = finished.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            bind_keys(cx);
            let options = detached::options("Tab navigation test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                cx.new(|cx| DesktopView::new(w, prefs, None, cx))
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut phase = 0;
                let mut saved_offset = px(0.);
                let mut start = Instant::now();
                let mut dispatch = Vec::new();
                let mut validation = Vec::new();
                let mut target = 0;
                let mut next_report = Instant::now();
                let deadline = Instant::now() + Duration::from_secs(55);
                while Instant::now() < deadline {
                    background.timer(Duration::from_millis(10)).await;
                    let done = handle
                        .update(cx, |v, w, cx| {
                            if Instant::now() >= next_report {
                                eprintln!("phase={phase} tabs={} selected={:?} panel={:?} ready={} changes={} error={:?} diff={} active={:?}", v.repo_tabs.ids().len(),v.workspace.selected,v.workspace.panel,v.workspace.ready,v.workspace.daily.changes.is_some(),v.workspace.daily.error,v.workspace.daily.diff.is_some(),v.workspace.daily.selection);
                                next_report = Instant::now() + Duration::from_secs(5);
                            }
                            if v.repo_tabs.ids().len() != ids.len() {
                                return false;
                            }
                            let ready = v.workspace.selected == Some(ids[target])
                                && !v.workspace.daily.changes_loading
                                && v.workspace.daily.changes.is_some();
                            match phase {
                                0 if ready => {
                                    v.show_repo_view(Panel::Commit, cx);
                                    v.working_filter
                                        .update(cx, |f, cx| f.set_text("match-".into(), cx));
                                    v.draft()
                                        .unwrap()
                                        .update(cx, |f, cx| f.set_text("draft A".into(), cx));
                                }
                                1 if ready => {
                                    v.working_filter.focus_handle(cx).focus(w, cx);
                                    start = Instant::now();
                                    w.defer(cx, |w, cx| {
                                        assert!(w.dispatch_keystroke(
                                            gpui::Keystroke::parse("shift-enter").unwrap(),
                                            cx
                                        ))
                                    });
                                }
                                2 if ready && v.workspace.daily.diff.is_some() => {
                                    assert_eq!(
                                        v.workspace.daily.diff.as_ref().unwrap().file.path,
                                        PathBuf::from("match-99.txt")
                                    );
                                    if !v.daily_ui.has_scrollable_diff_layout() {
                                        return false;
                                    }
                                    let rows = v.daily_ui.working_patch_ref().unwrap().split_rows.len();
                                    assert!(rows >= 10_000, "{rows} diff rows");
                                    saved_offset = v.daily_ui.split_files_scroll[0]
                                        .0
                                        .borrow()
                                        .base_handle
                                        .offset()
                                        .y;
                                    if saved_offset >= px(0.) {
                                        return false;
                                    }
                                    eprintln!("filter navigation to scrollable diff layout: {:?}, {rows} rows, scale {}", start.elapsed(), w.scale_factor());
                                    target = 1;
                                    v.open_repo_panel(ids[target], None, Panel::Commit, w, cx);
                                }
                                3 if ready => {
                                    assert!(v.working_filter.read(cx).text().is_empty());
                                    assert!(v.draft().unwrap().read(cx).text().is_empty());
                                    v.draft()
                                        .unwrap()
                                        .update(cx, |f, cx| f.set_text("draft B".into(), cx));
                                    target = 0;
                                    v.request_tab(ids[target], None, true, None, w, cx);
                                }
                                4 if ready && v.workspace.daily.diff.is_some() => {
                                    assert_eq!(v.working_filter.read(cx).text(), "match-");
                                    assert_eq!(v.draft().unwrap().read(cx).text(), "draft A");
                                    let restored = v.daily_ui.split_files_scroll[0]
                                            .0
                                            .borrow()
                                            .base_handle
                                            .offset()
                                            .y;
                                    // GPUI snaps the restored viewport to the device pixel grid.
                                    assert!(
                                        (f32::from(restored - saved_offset) * w.scale_factor()).abs() <= 1.001,
                                        "scroll changed from {saved_offset:?} to {restored:?} at {}x", w.scale_factor()
                                    );
                                    assert_eq!(
                                        v.workspace.daily.diff.as_ref().unwrap().file.path,
                                        PathBuf::from("match-99.txt")
                                    );
                                    eprintln!("A-B-A filter, selection, scroll and draft restored");
                                    for i in [6, 14, 20, 87, 64, 99] {
                                        v.request_tab(ids[i], None, true, None, w, cx);
                                    }
                                    target = 99;
                                }
                                5 if v.workspace.selected == Some(ids[target])
                                    && !v.workspace.history_loading
                                    && !v.workspace.commits.is_empty() =>
                                {
                                    assert_eq!(v.workspace.commits[0].subject, "tab fixture");
                                    if !dispatch.is_empty() {
                                        validation.push(start.elapsed());
                                    }
                                    if validation.len() == 40 {
                                        report_times("dispatch", &mut dispatch);
                                        report_times("history validated", &mut validation);
                                        target = 1;
                                        v.request_tab(ids[target], None, true, None, w, cx);
                                        phase += 1;
                                        return false;
                                    }
                                    target = 2 + dispatch.len();
                                    start = Instant::now();
                                    v.request_tab(ids[target], None, true, None, w, cx);
                                    dispatch.push(start.elapsed());
                                    assert_eq!(v.workspace.selected, Some(ids[target]));
                                    return false;
                                }
                                6 if ready => {
                                    assert_eq!(v.draft().unwrap().read(cx).text(), "draft B");
                                    report_memory();
                                    return true;
                                }
                                _ => return false,
                            }
                            phase += 1;
                            next_report = Instant::now();
                            false
                        })
                        .unwrap();
                    if done {
                        *result.lock().unwrap() = true;
                        break;
                    }
                }
                eprintln!("tab test ended at phase {phase}, tab {target}");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    unsafe {
        if let Some(previous) = previous {
            std::env::set_var("GITHALO_DB", previous);
        } else {
            std::env::remove_var("GITHALO_DB");
        }
    }
    assert!(*finished.lock().unwrap());
}
