use super::super::commands::{Command as Cmd, Invoke};
use super::*;
use std::process::Command;
use std::sync::Mutex;

fn key(w: &Window, cx: &mut App, key: &'static str) {
    w.defer(cx, move |w, cx| {
        assert!(
            w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx),
            "unhandled {key}"
        );
    });
}

fn check_text_menus(view: &mut IndexWindow, window: &mut Window, cx: &mut Context<IndexWindow>) {
    use crate::ui::edit_menu::EditCommand::*;
    for pane in [0, 2, 1] {
        view.editors[pane].focus_handle(cx).focus(window, cx);
        view.open_editor_menu(pane, Default::default(), cx);
        let menu = view.menu.as_ref().unwrap();
        assert_eq!(
            menu.editor_item(SelectAll),
            Item::Editor(pane, SelectAll, true)
        );
        view.execute(menu.editor_item(SelectAll), window, cx);
        let editor = view.editors[pane].read(cx);
        assert!(!editor.text().is_empty());
        assert_eq!(editor.selected_text(), editor.text());
        view.open_editor_menu(pane, Default::default(), cx);
        let menu = view.menu.as_ref().unwrap();
        assert_eq!(menu.editor_item(Copy), Item::Editor(pane, Copy, true));
        for action in [Cut, Delete] {
            assert_eq!(
                menu.editor_item(action),
                Item::Editor(pane, action, pane == 1)
            );
        }
        if pane != 1 {
            for action in [Undo, Redo, Paste] {
                assert_eq!(menu.editor_item(action), Item::Editor(pane, action, false));
            }
        }
    }
    let before = view.editors[1].read(cx).text().to_owned();
    for command in [Delete, Undo] {
        view.open_editor_menu(1, Default::default(), cx);
        let item = view.menu.as_ref().unwrap().editor_item(command);
        assert_eq!(item, Item::Editor(1, command, true));
        view.execute(item, window, cx);
        if command == Delete {
            assert!(view.editors[1].read(cx).text().is_empty());
        }
    }
    assert_eq!(view.editors[1].read(cx).text(), before);
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_workflow_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "UI Tester"]);
    git(&["config", "log.useCommitMessage.prefix", "fixup! "]);
    git(&["config", "user.email", "test@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("file.txt"), "base\n").unwrap();
    git(&["add", "file.txt"]);
    git(&[
        "commit",
        "-qm",
        "test",
        "-m",
        "Original body\n\nSecond paragraph",
    ]);
    let original = git(&["rev-parse", "HEAD"]).trim().to_owned();
    git(&["branch", "test"]);
    git(&["commit", "--allow-empty", "-qm", "undo from local menu"]);
    let undo_oid = git(&["rev-parse", "HEAD"]).trim().to_owned();
    git(&["remote", "add", "sample", "../fixture.git"]);
    // Keep the commit used by the amend scenario unpublished.
    let topic = git(&["commit-tree", "HEAD^{tree}", "-m", "remote topic"]);
    git(&["update-ref", "refs/remotes/sample/topic", topic.trim()]);
    std::fs::write(repo.join("file.txt"), "working\n").unwrap();
    std::fs::create_dir(repo.join("nested")).unwrap();
    std::fs::write(repo.join("nested/second.txt"), "another\n").unwrap();
    // Build an unreferenced merge with a different change for each parent.
    git(&["add", "nested/second.txt"]);
    let both = git(&["write-tree"]);
    git(&["update-index", "--force-remove", "file.txt"]);
    let second = git(&["write-tree"]);
    let other = git(&["commit-tree", second.trim(), "-m", "other side"]);
    let merge = git(&[
        "commit-tree",
        both.trim(),
        "-p",
        &original,
        "-p",
        other.trim(),
        "-m",
        "merge fixture",
    ])
    .trim()
    .to_owned();
    git(&["read-tree", "HEAD"]);
    let root = repo.clone();
    let previous = std::env::var_os("GITHALO_DB");
    // Run in a separate test process. No other thread reads this environment.
    unsafe {
        std::env::set_var("GITHALO_DB", dir.path().join("test.sqlite3"));
    }
    let report = Arc::new(Mutex::new(Vec::new()));
    let recorded = report.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            super::super::bind_keys(cx);
            let options = super::super::detached::options("Workflow test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                cx.new(|cx| {
                    DesktopView::new(
                        w,
                        AppPreferences {
                            start_working_tree: true,
                            commit_staging_view: true,
                            workflow_keys: true,
                            ..Default::default()
                        },
                        None,
                        cx,
                    )
                })
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut phase = 0;
                let mut undo_step = 0;
                let mut caret_step = 0;
                let mut branch_step = 0;
                let mut graph_bounds = None;
                let mut menu_scales = [90, 100, 110, 130].into_iter();
                let mut check_menu_at: Option<(gpui::Point<gpui::Pixels>, u16, u16)> = None;
                let mut staged = false;
                let mut unstaged = false;
                let mut opened_menu = false;
                let mut opened_popup = false;
                let mut checked_selection_commit = false;
                let mut selected_all = false;
                let mut selected_staged = false;
                let mut checked_remote=false;
                let mut opened_settings=false;
                let mut discard_step=0;
                let completed = Rc::new(std::cell::Cell::new(0));
                let mut last = String::new();
                for _ in 0..450 {
                    background.timer(Duration::from_millis(100)).await;
                    let done = handle
                        .update(cx, |v, w, cx| {
                            last = format!(
                                "panel={:?}, notice={:?}, windows={}, commits={}, diff={}",
                                v.workspace.panel,
                                v.notice,
                                cx.windows().len(),
                                v.workspace.commits.len(),
                                v.workspace.daily.diff.is_some()
                            );
                            let step = match phase {
                                0 if v.workspace.ready
                                    && v.working_patch_open()
                                    && v.menu_titles.borrow().len() == 11 =>
                                {
                                    let expected = [
                                        "Repository",
                                        "Edit",
                                        "View",
                                        "Remote",
                                        "Local",
                                        "Branch",
                                        "Query",
                                        "Tools",
                                        "Review",
                                        "Window",
                                        "Help",
                                    ];
                                    assert!(
                                        v.menu_titles
                                            .borrow()
                                            .iter()
                                            .map(|s| s.as_ref())
                                            .eq(expected),
                                        "{:?}",
                                        v.menu_titles.borrow()
                                    );
                                    v.dispatch(
                                        Action::AddRepo {
                                            path: root.clone(),
                                            group: None,
                                        },
                                        cx,
                                    );
                                    "startup"
                                }
                                1 if v.workspace.selected.is_some()
                                    && !v.workspace.commits.is_empty() =>
                                {
                                    v.show_repo_view(Panel::Commit, cx);
                                    "repo"
                                }
                                2 if (v.workspace.daily.diff.is_some() || v.workspace.panel == Panel::Repositories)
                                    && !v.workspace.daily.diff_loading
                                    && !v.workspace.daily.changes_loading
                                    && v.daily_can_write()
                                    && !v.workspace.daily.awaiting_validation() =>
                                {
                                    let menus = cx.get_menus().unwrap();
                                    let local = &menus[4];
                                    if caret_step < 10 {
                                        let Some(patch) = v.daily_ui.working_patch_rc() else { return false };
                                        match caret_step % 5 {
                                            0 => {
                                                v.diff_side_by_side = caret_step == 0;
                                                v.activate_diff_patch(&patch, w, cx);
                                                cx.notify();
                                            }
                                            1 => {
                                                assert!(patch.is_focused(w));
                                                key(w, cx, "ctrl-end");
                                                key(w, cx, "shift-home");
                                            }
                                            2 => {
                                                assert_eq!(patch.selected_text().as_deref(), Some("working"));
                                                key(w, cx, "shift-f10");
                                            }
                                            3 => {
                                                assert!(matches!(v.visible_menu(cx), Some(MenuKind::DiffText { .. })));
                                                assert_eq!(patch.selected_text().as_deref(), Some("working"));
                                                super::super::repo_tabs::native_test::click(
                                                    ("text-command", 6usize), MouseButton::Left, false, w, cx,
                                                );
                                            }
                                            _ => {
                                                assert!(v.visible_menu(cx).is_none());
                                                let text = patch.selected_text().unwrap();
                                                assert!(text.contains("working"));
                                                assert_eq!(text.contains("base"), !v.diff_side_by_side);
                                                patch.selection.clear();
                                                v.working_focus.focus(w, cx);
                                                v.diff_side_by_side = true;
                                                cx.notify();
                                            }
                                        }
                                        caret_step += 1;
                                        return false;
                                    }
                                    if undo_step < 4 {
                                        if !v.can_start_repo_op() {
                                            return false;
                                        }
                                        match undo_step {
                                            0 => {
                                                use super::super::repo_tabs::native_test::take_bounds;
                                                let Some(total) = take_bounds("lines-2-1") else { return false };
                                                let file = take_bounds("lines-1-1").expect("file.txt counts");
                                                assert!(total.size.width > px(20.) && file.size.width > px(20.));
                                                assert!(file.top() >= total.bottom());
                                                key(w, cx, "ctrl-alt-r");
                                            }
                                            1 | 3 => {
                                                assert!(matches!(v.overlay, Some(Overlay::Dialog(Dialog::UndoCommit(_)))));
                                                let Some(githalo::workspace::RepoOpPreview::Undo(preview)) =
                                                    &v.workspace.repo_ops.preview else { return false };
                                                assert_eq!(preview.commit().oid, undo_oid);
                                                assert_eq!(preview.parent_oid(), original);
                                                if undo_step == 1 {
                                                    key(w, cx, "escape");
                                                } else {
                                                    v.confirm_undo_commit(v.workspace.repo_ops.preview_id, w, cx);
                                                }
                                            }
                                            2 => {
                                                assert!(v.overlay.is_none());
                                                assert!(v.workspace.repo_ops.preview.is_none());
                                                let action = local.items.iter().find_map(|item| match item {
                                                    gpui::MenuItem::Action { action, .. }
                                                        if action.as_any().downcast_ref::<Invoke>() ==
                                                            Some(&Invoke(Cmd::UndoLastCommit)) => Some(action.boxed_clone()),
                                                    _ => None,
                                                }).unwrap();
                                                w.dispatch_action(action, cx);
                                            }
                                            _ => unreachable!(),
                                        }
                                        undo_step += 1;
                                        return false;
                                    }
                                    if v.workspace.daily.changes.as_ref().and_then(|s| s.head.oid.as_ref()) != Some(&original) {
                                        return false;
                                    }
                                    if branch_step < 14 {
                                        if v.workspace.daily.branches_loading || !v.can_start_repo_op() {
                                            return false;
                                        }
                                        if let Some((cursor, scale, original_scale)) = check_menu_at.take() {
                                            let bounds = v.test_menu_scroll.bounds();
                                            if bounds.size.height == px(0.) {
                                                check_menu_at = Some((cursor, scale, original_scale));
                                                return false;
                                            }
                                            eprintln!("menu at {scale}%: cursor={cursor:?}, panel={bounds:?}");
                                            assert!((bounds.bottom() - (cursor.y - px(4.))).abs() <= px(1.));
                                            assert!((bounds.left() - (cursor.x + px(2.))).abs() <= px(1.));
                                            v.close_overlay(w, cx);
                                            v.ui_scale = original_scale;
                                            w.set_rem_size(px(16. * original_scale as f32 / 100.));
                                        }
                                        if let Some(scale) = menu_scales.next() {
                                            let cursor = gpui::point(px(60.), w.viewport_size().height - px(24.));
                                            check_menu_at = Some((cursor, scale, v.ui_scale));
                                            v.ui_scale = scale;
                                            w.set_rem_size(px(16. * scale as f32 / 100.));
                                            v.test_menu_scroll = gpui::ScrollHandle::new();
                                            // Keep the test independent of the monitor's available desktop space.
                                            v.overlay = Some(Overlay::Menu {
                                                kind: MenuKind::BranchTreeSettings,
                                                anchor: cursor,
                                                allow_native: false,
                                            });
                                            cx.notify();
                                            return false;
                                        }
                                        match branch_step {
                                            0 => {
                                                if v.active_branch_snapshot().is_none() {
                                                    return false;
                                                }
                                                let local = "ref:refs/heads/test";
                                                v.test_branch_click(local, 1, w, cx);
                                                assert_eq!(v.branches_ui.selected_key.as_deref(), Some(local));
                                                assert_eq!(v.workspace.panel, Panel::Repositories);
                                                assert_eq!(v.workspace.branch_filter.as_deref(), Some("refs/heads/test"));
                                                assert!(!v.log_has_worktree(cx));
                                                v.select_log_worktree(cx);
                                                assert!(!v.graph_worktree);
                                                assert!(!v.workspace.writing(v.active_worktree().unwrap().id));
                                                if v.selected_branch_menu().is_none() {
                                                    return false;
                                                }
                                                for cmd in [Cmd::Checkout, Cmd::Merge, Cmd::Rebase, Cmd::BranchPush,
                                                    Cmd::BranchPushTo, Cmd::BranchRename, Cmd::BranchLog, Cmd::Reset,
                                                    Cmd::ResetAdvanced, Cmd::BranchDelete, Cmd::SetTracked, Cmd::CopyBranch,
                                                    Cmd::FormatPatch] {
                                                    assert!(v.branch_command_available(cmd), "{cmd:?}");
                                                }
                                                assert!(!v.branch_command_available(Cmd::StopTracking));
                                                assert!(!v.branch_command_available(Cmd::FastForward));
                                                v.branches_ui.focus.focus(w, cx);
                                                key(w, cx, "menu");
                                            }
                                            1 => {
                                                assert!(matches!(v.visible_menu(cx), Some(MenuKind::BranchTreeItem(_))));
                                                v.close_overlay(w, cx);
                                                v.branches_ui.focus.focus(w, cx);
                                                key(w, cx, "alt-shift-pageup");
                                            }
                                            2 => {
                                                let Some(Overlay::Dialog(Dialog::SetUpstream(form))) = &v.overlay else { panic!("Push To") };
                                                assert_eq!(form.branch_name, "test");
                                                assert_eq!(form.input.read(cx).text(), "sample/test");
                                                key(w, cx, "enter");
                                            }
                                            3 => {
                                                let Some(githalo::workspace::ReviewKind::Remote(preview)) =
                                                    v.workspace.daily.review.as_ref().map(|r| &r.kind) else { return false };
                                                assert!(preview.explicit_destination());
                                                assert_eq!(preview.branch_ref(), "refs/heads/test");
                                                assert_eq!(preview.remote_ref(), "refs/heads/test");
                                                v.close_overlay(w, cx);
                                                v.branches_ui.focus.focus(w, cx);
                                                key(w, cx, "ctrl-shift-r");
                                            }
                                            4 | 5 => {
                                                let Some(Overlay::Dialog(Dialog::Reset(form))) = &v.overlay else { panic!("Reset") };
                                                assert_eq!(form.oid, original);
                                                assert_eq!(form.mode == githalo::history_ops::ResetMode::Hard, branch_step == 5);
                                                v.close_overlay(w, cx);
                                                if branch_step == 4 {
                                                    v.branches_ui.focus.focus(w, cx);
                                                    key(w, cx, "ctrl-r");
                                                }
                                            }
                                            6 => {
                                                if v.workspace.history_loading {
                                                    return false;
                                                }
                                                assert_eq!(v.workspace.commits.first().unwrap().oid, original);
                                                v.show_repo_view(Panel::Commit, cx);
                                                v.branches_click_mode = githalo::i18n::BranchClickMode::Navigate;
                                                v.test_branch_click("ref:refs/heads/test", 1, w, cx);
                                                assert_eq!(v.workspace.panel, Panel::Repositories);
                                                assert_eq!(v.workspace.selected_commit.as_ref(), Some(&original));
                                                v.dispatch(Action::SetBranchFilter(Some("HEAD".into())), cx);
                                                assert!(v.log_has_worktree(cx));
                                            }
                                            7 => {
                                                if v.workspace.history_loading {
                                                    return false;
                                                }
                                                let bounds = v.log_scroll.0.borrow().base_handle.bounds();
                                                assert!(bounds.size.height > px(0.));
                                                graph_bounds = Some(bounds);
                                                v.select_log_worktree(cx);
                                                assert!(v.graph_worktree && v.working_patch_open());
                                                assert_eq!(v.repo_view_panel(), Panel::Repositories);
                                                assert_eq!(v.task_width(w.viewport_size().width), px(0.));
                                            }
                                            8 | 9 => {
                                                let before = graph_bounds.unwrap();
                                                let after = v.log_scroll.0.borrow().base_handle.bounds();
                                                assert_eq!(before.origin, after.origin);
                                                assert!(after.size.height > px(0.));
                                                if branch_step == 8 {
                                                    assert_eq!(before.size.width, after.size.width);
                                                    v.set_commit_details_position(githalo::i18n::CommitDetailsPosition::Bottom, cx);
                                                    branch_step += 1;
                                                    return false;
                                                }
                                                assert!(after.size.width >= before.size.width);
                                                // Reselecting the same cached commit must also switch the panes.
                                                v.dispatch(Action::SelectCommit(original.clone()), cx);
                                                assert_eq!(v.workspace.panel, Panel::Repositories);
                                                assert!(!v.graph_worktree && !v.working_patch_open());
                                                assert_eq!(v.workspace.selected_commit.as_ref(), Some(&original));
                                            }
                                            10 => {
                                                if v.workspace.changes_loading {
                                                    return false;
                                                }
                                                assert_eq!(v.log_scroll.0.borrow().base_handle.bounds().origin, graph_bounds.unwrap().origin);
                                                v.dispatch(Action::SelectFile("file.txt".into()), cx);
                                            }
                                            11 => {
                                                // Opening the file tab must not add another row above the graph.
                                                assert!(v.history_details.docked_diff_visible.get());
                                                assert_eq!(v.log_scroll.0.borrow().base_handle.bounds().origin, graph_bounds.unwrap().origin);
                                                v.close_diff(cx);
                                                v.branches_click_mode = githalo::i18n::BranchClickMode::Filter;
                                                v.select_log_worktree(cx);
                                                assert!(v.log_worktree_selected());
                                                v.dispatch(Action::SetBranchFilter(Some("refs/heads/test".into())), cx);
                                                assert!(!v.log_has_worktree(cx));
                                                assert!(!v.working_patch_open());
                                                assert_eq!(v.workspace.panel, Panel::Repositories);
                                                let remote = "ref:refs/remotes/sample/topic";
                                                v.test_branch_click(remote, 1, w, cx);
                                                assert!(v.overlay.is_none());
                                                assert_eq!(v.branches_ui.selected_key.as_deref(), Some(remote));
                                                assert_eq!(v.workspace.panel, Panel::Repositories);
                                                assert_eq!(v.workspace.branch_filter.as_deref(), Some("refs/remotes/sample/topic"));
                                                assert!(!v.log_has_worktree(cx));
                                                v.test_branch_click(remote, 2, w, cx);
                                                let Some(Overlay::Dialog(Dialog::CheckoutRemote(form))) = &v.overlay else {
                                                    panic!("Expected remote checkout dialog");
                                                };
                                                assert_eq!(form.remote_display, "sample/topic");
                                                v.close_overlay(w, cx);
                                            }
                                            12 => {
                                                let local = "ref:refs/heads/test";
                                                v.test_branch_click(local, 2, w, cx);
                                                assert!(!v.workspace.writing(v.active_worktree().unwrap().id));
                                                assert_eq!(v.workspace.branch_filter.as_deref(), Some("refs/heads/test"));
                                                v.show_repo_view(Panel::Commit, cx);
                                                v.test_branch_click(local, 1, w, cx);
                                                assert_eq!(v.workspace.panel, Panel::Repositories);
                                                assert_eq!(v.workspace.branch_filter.as_deref(), Some("refs/heads/test"));
                                                v.test_branch_click(local, 2, w, cx);
                                                assert!(v.workspace.writing(v.active_worktree().unwrap().id));
                                            }
                                            13 => {
                                                if v.workspace.active_branch() != Some("test") {
                                                    return false;
                                                }
                                                assert!(!v.branch_command_available(Cmd::Checkout));
                                                assert!(v.log_has_worktree(cx));
                                                v.show_repo_view(Panel::Commit, cx);
                                                v.working_focus.focus(w, cx);
                                            }
                                            _ => unreachable!(),
                                        }
                                        branch_step += 1;
                                        return false;
                                    }
                                    if !checked_remote{
                                        if let Some(Overlay::Dialog(Dialog::Remotes(form)))=&v.overlay{
                                            if form.name_input.read(cx).text().is_empty(){return false;}
                                            assert_eq!(form.name_input.read(cx).text(),"sample");
                                            assert_eq!(form.url_input.read(cx).text(),"../fixture.git");
                                            v.close_overlay(w,cx);
                                            checked_remote=true;
                                        }else{
                                            v.request_remote_command(v.active_worktree().unwrap().clone(),"sample".into(),super::super::admin::RemoteCommand::Properties,w,cx);
                                        }
                                        return false;
                                    }
                                    if !opened_settings{
                                        key(w,cx,"alt-enter");
                                        opened_settings=true;
                                        return false;
                                    }
                                    if !opened_menu {
                                        assert!(matches!(v.overlay, Some(Overlay::Dialog(Dialog::RepositoryConfig(_)))));
                                        v.close_overlay(w,cx);
                                        key(w,cx,"alt-l");
                                        opened_menu = true;
                                        return false;
                                    }
                                    if !selected_all {
                                        assert!(matches!(v.visible_menu(cx), Some(MenuKind::Application { menu, .. }) if menu.name=="Local"));
                                        v.close_overlay(w, cx);
                                        v.test_collapsed_selection(w, cx);
                                        key(w, cx, "ctrl-a");
                                        selected_all = true;
                                        return false;
                                    }
                                    if !opened_popup {
                                        assert_eq!(v.working_group().unwrap().len(), 2);
                                        v.working_focus.focus(w, cx);
                                        key(w, cx, "shift-f10");
                                        opened_popup = true;
                                        return false;
                                    }
                                    if !checked_selection_commit {
                                        assert!(matches!(v.visible_menu(cx), Some(MenuKind::WorkingChange(
                                            super::super::daily::WorkingChangeMenuTarget::Selection(group)
                                        )) if group.len() == 2));
                                        v.close_overlay(w, cx);
                                        v.run_workflow(Cmd::Commit, w, cx);
                                        checked_selection_commit = true;
                                        return false;
                                    }
                                    if !staged {
                                        assert!(matches!(v.overlay, Some(Overlay::Dialog(Dialog::Commit(_)))));
                                        v.close_overlay(w, cx);
                                    }
                                    let snapshot = v.workspace.daily.changes.as_ref().unwrap();
                                    if !staged {
                                        let action = local
                                            .items
                                            .iter()
                                            .find_map(|item| match item {
                                                gpui::MenuItem::Action { action, .. }
                                                    if action.as_any().downcast_ref::<Invoke>()
                                                        == Some(&Invoke(Cmd::Stage)) =>
                                                {
                                                    Some(action.boxed_clone())
                                                }
                                                _ => None,
                                            })
                                            .unwrap();
                                        w.dispatch_action(action, cx);
                                        staged = true;
                                        return false;
                                    }
                                    if !unstaged {
                                        if snapshot.staged.len() != 2
                                            || !snapshot.unstaged.is_empty()
                                        {
                                            return false;
                                        }
                                        v.working_focus.focus(w,cx);
                                        if !selected_staged {
                                            v.test_collapsed_selection(w, cx);
                                            key(w, cx, "ctrl-a");
                                            selected_staged = true;
                                            return false;
                                        }
                                        assert_eq!(v.working_group().unwrap().len(), 2);
                                        key(w,cx,"ctrl-shift-t");
                                        unstaged = true;
                                        return false;
                                    }
                                    if !snapshot.staged.is_empty() || snapshot.unstaged.len() != 2 {
                                        return false;
                                    }
                                    if discard_step == 0 {
                                        v.working_focus.focus(w, cx);
                                        key(w, cx, "shift-up");
                                        discard_step = 1;
                                        return false;
                                    }
                                    if discard_step == 1 {
                                        assert_eq!(v.working_group().unwrap().len(), 2);
                                        v.working_focus.focus(w,cx);
                                        key(w,cx,"ctrl-z");
                                        discard_step = 2;
                                        return false;
                                    }
                                    if discard_step == 2 {
                                        assert!(matches!(&v.overlay, Some(Overlay::Dialog(Dialog::RollbackFile(dialog))) if dialog.files.len() == 2));
                                        key(w, cx, "escape");
                                        discard_step = 3;
                                        return false;
                                    }
                                    if discard_step == 3 {
                                        v.working_focus.focus(w, cx);
                                        key(w, cx, "down");
                                        discard_step = 4;
                                        return false;
                                    }
                                    assert!(v.working_group().is_none());
                                    assert!(v.overlay.is_none());
                                    assert_eq!(std::fs::read(root.join("file.txt")).unwrap(),b"working\n");
                                    assert_eq!(
                                        v.workflow_items(super::super::commands::FILE_MENU, cx)
                                            .len(),
                                        36
                                    );
                                    v.working_focus.focus(w,cx);
                                    key(w,cx,"f4");
                                    key(w,cx,"ctrl-alt-t");
                                    "diff"
                                }
                                3 if cx.windows().len() == 3 && !v.index_windows.is_empty() => {
                                    let compare = cx
                                        .windows()
                                        .into_iter()
                                        .find_map(|h| {
                                            h.downcast::<super::super::detached::Inspector>()
                                        })
                                        .unwrap();
                                    cx.defer(move |cx| {
                                        compare
                                            .update(cx, |v, w, cx| v.test_compare_step(0, w, cx))
                                            .unwrap();
                                    });
                                    v.show_repo_view(Panel::Repositories, cx);
                                    v.open_log(cx);
                                    "index"
                                }
                                4 if cx.windows().len() == 4
                                    && v.compare_windows[0]
                                        .upgrade()
                                        .is_some_and(|e| e.read(cx).working_editor_ready())
                                    && v.workspace.panel == Panel::Repositories =>
                                {
                                    v.show_repo_view(Panel::Commit, cx);
                                    let editor = cx
                                        .windows()
                                        .into_iter()
                                        .find_map(|h| h.downcast::<IndexWindow>())
                                        .unwrap();
                                    cx.defer(move |cx| {
                                        editor
                                            .update(cx, |v, window, cx| {
                                                check_text_menus(v, window, cx);
                                                v.execute(Item::Head,window,cx);
                                                assert_eq!(v.search_pane,0);
                                                v.find.update(cx, |f, cx| f.set_text("BASE".into(), cx));
                                                v.search(None,window,cx);
                                                assert_eq!(v.editors[0].read(cx).find_match_status(), (1,1));
                                                assert_eq!(v.editors[0].read(cx).selected_text(), "base");
                                                v.execute(Item::Working,window,cx);
                                                assert_eq!(v.search_pane,2);
                                                assert_eq!(v.editors[0].read(cx).find_match_status(), (0,0));
                                                assert_eq!(v.editors[2].read(cx).find_match_status(), (0,0));
                                                v.find.update(cx, TextField::reset);
                                                v.execute(Item::Index,window,cx);
                                                assert_eq!(v.search_pane,1);
                                                let lines=v.editors[1].read(cx).show_line_numbers();
                                                v.execute(Item::Lines,window,cx);
                                                assert!(v.editors.iter().all(|editor| editor.read(cx).show_line_numbers()!=lines));
                                                v.editors[1].update(cx, |e, cx| {
                                                    e.insert_selection("test", window, cx)
                                                });
                                                v.execute(Item::Reload,window,cx);
                                                assert!(!v.saving && v.editors[1].read(cx).is_dirty());
                                                assert_eq!(v.message.as_deref(),Some(tr!(WORKFLOW_RELOAD_INDEX)));
                                                if !v.can_close(cx) && v.confirm_close {
                                                    window.dispatch_action(Box::new(SaveFile), cx);
                                                }
                                            })
                                            .unwrap()
                                    });
                                    "log"
                                }
                                5 if v.working_patch_open()
                                    && v.index_windows[0].upgrade().is_some_and(|e| {
                                        let editor = e.read(cx);
                                        !editor.saving
                                            && !editor.editors[1].read(cx).is_dirty()
                                            && editor.message.as_deref()
                                                == Some(tr!(WORKFLOW_SAVED))
                                    }) =>
                                {
                                    if std::fs::read(root.join("file.txt")).unwrap() != b"working\n"
                                    {
                                        return false;
                                    }
                                    "saved"
                                }
                                6..=8 => {
                                    let compare = v.compare_windows[0].upgrade().unwrap();
                                    let Some(handle) = cx
                                        .windows()
                                        .into_iter()
                                        .filter_map(|h| {
                                            h.downcast::<super::super::detached::Inspector>()
                                        })
                                        .find(|h| h.entity(cx).ok().as_ref() == Some(&compare))
                                    else {
                                        return false;
                                    };
                                    if completed.get() != phase {
                                        let completed = completed.clone();
                                        let step = phase;
                                        cx.defer(move |cx| {
                                            if handle
                                                .update(cx, |v, w, cx| {
                                                    v.test_compare_step(step - 5, w, cx)
                                                })
                                                .unwrap()
                                            {
                                                completed.set(step);
                                            }
                                        });
                                        return false;
                                    }
                                    w.activate_window();
                                    "compare"
                                }
                                9 if v.overlay.is_none() => {
                                    key(w, cx, "ctrl-k");
                                    "open commit"
                                }
                                10 => {
                                    assert!(matches!(v.overlay, Some(Overlay::Dialog(Dialog::Commit(_)))));
                                    if !v.can_amend_head() {
                                        return false;
                                    }
                                    let draft = v.draft().unwrap().clone();
                                    w.defer(cx, |w, cx| {
                                        // Windows signals that AltGr generated text before WM_CHAR.
                                        let mut keystroke = gpui::Keystroke::parse("ctrl-alt-f").unwrap();
                                        keystroke.key_char = Some("ƒ".into());
                                        let result = w.dispatch_event(gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                                            keystroke,
                                            is_held: false,
                                            prefer_character_input: true,
                                        }), cx);
                                        assert!(result.propagate, "AltGr input was consumed as a shortcut");
                                    });
                                    draft.update(cx, |field, cx| {
                                        use gpui::EntityInputHandler;
                                        field.set_text("🔧 ".into(), cx);
                                        field.replace_and_mark_text_in_range(None, "ошибк", None, w, cx);
                                        assert!(field.is_composing());
                                        assert_eq!(field.marked_text_range(w, cx), Some(3..8));
                                        field.correct_word("🔧 ошибк", 5..15, "ошибка", w, cx);
                                        assert_eq!(field.text(), "🔧 ошибк");
                                        field.replace_and_mark_text_in_range(None, "ашипка", None, w, cx);
                                        field.unmark_text(w, cx);
                                        field.correct_word("🔧 ошибк", 5..15, "wrong", w, cx);
                                        assert_eq!(field.text(), "🔧 ашипка");
                                        field.correct_word("🔧 ашипка", 5..17, "ошибка", w, cx);
                                        assert_eq!(field.text(), "🔧 ошибка");
                                    });
                                    // An empty draft receives the full original message.
                                    draft.update(cx, |field, cx| field.set_text(String::new(), cx));
                                    v.toggle_commit_amend(cx);
                                    "start amend"
                                }
                                11 if v.draft().unwrap().read(cx).text().contains("Second paragraph") => {
                                    v.toggle_commit_amend(cx);
                                    assert!(v.draft().unwrap().read(cx).text().is_empty());
                                    v.open_commit_message_log(w, cx);
                                    "open message log"
                                }
                                12 => {
                                    let Some(index) = v.test_commit_log_status(&original).0 else {
                                        return false;
                                    };
                                    v.select_commit_message(index, cx);
                                    "select message"
                                }
                                13 if v.test_commit_log_status(&original).1 => {
                                    v.use_commit_message(w, cx);
                                    let draft = v.draft().unwrap().clone();
                                    assert_eq!(draft.read(cx).text(), "fixup! test\n\nOriginal body\n\nSecond paragraph");
                                    draft.update(cx, |field, cx| field.set_text("Draft before amend".into(), cx));
                                    v.toggle_commit_amend(cx);
                                    "use full message"
                                }
                                14 => {
                                    v.submit_commit_dialog(false, w, cx);
                                    if !matches!(v.overlay, Some(Overlay::Dialog(Dialog::AmendCommit(_)))) {
                                        return false;
                                    }
                                    v.close_overlay(w, cx);
                                    assert!(matches!(v.overlay, Some(Overlay::Dialog(Dialog::Commit(_)))));
                                    assert!(v.draft().unwrap().read(cx).text().contains("Second paragraph"));
                                    v.toggle_commit_amend(cx);
                                    assert_eq!(v.draft().unwrap().read(cx).text(), "Draft before amend");
                                    v.toggle_commit_amend(cx);
                                    "cancel amend confirmation"
                                }
                                15 if v.draft().unwrap().read(cx).text().contains("Second paragraph") => {
                                    let draft = v.draft().unwrap().clone();
                                    draft.update(cx, |field, cx| field.set_text("Amended in the commit window".into(), cx));
                                    v.submit_commit_dialog(false, w, cx);
                                    assert!(matches!(v.overlay, Some(Overlay::Dialog(Dialog::AmendCommit(_)))));
                                    v.confirm_amend(w, cx);
                                    "confirm amend"
                                }
                                16 if v.workspace.last_commit.is_some() => "amend receipt",
                                17 if v.overlay.is_none() && v.repo_operation_idle() => {
                                    std::fs::write(root.join("clean-me.txt"), "temporary").unwrap();
                                    w.dispatch_action(Box::new(Invoke(Cmd::Clean)), cx);
                                    "open clean"
                                }
                                18 if matches!(v.overlay, Some(Overlay::Dialog(Dialog::Clean(_)))) => {
                                    v.preview_clean(cx);
                                    "preview clean"
                                }
                                19 if v.test_clean_has_preview() => {
                                    assert!(root.join("clean-me.txt").exists());
                                    v.confirm_clean(w, cx);
                                    "confirm clean"
                                }
                                20 if !root.join("clean-me.txt").exists() => "cleaned",
                                44 => {
                                    v.open_branch_log(merge.clone(), cx);
                                    "merge log"
                                }
                                21..=26 | 28 | 30..=43 | 45..=58 => {
                                    if completed.get() != phase {
                                        let completed = completed.clone();
                                        let step = phase;
                                        let inspectors = cx.windows().into_iter()
                                            .filter_map(|h| h.downcast::<super::super::detached::Inspector>())
                                            .collect::<Vec<_>>();
                                        cx.defer(move |cx| {
                                            for inspector in inspectors {
                                                if inspector.update(cx, |v, w, cx| v.test_log_step(step, w, cx)).unwrap() {
                                                    completed.set(step);
                                                    break;
                                                }
                                            }
                                        });
                                        return false;
                                    }
                                    if phase >= 49 { "graph selection and refs" } else if phase >= 30 { "log menu" } else { "log file keyboard" }
                                }
                                27 if v.custom_tabs.active().is_some() => {
                                    use super::super::change_menu::CustomMainTabKind;
                                    let CustomMainTabKind::RepoVersion { path, oid, .. } = &v.custom_tabs.active().unwrap().kind else { panic!("expected repository version") };
                                    assert_eq!(oid, &original);
                                    assert_eq!(path, std::path::Path::new("file.txt"));
                                    "log opened repository version"
                                }
                                29 if v.custom_tabs.active().is_some() => {
                                    use super::super::change_menu::{CustomMainTabKind, DiffTabSource};
                                    let CustomMainTabKind::Diff { source, .. } = &v.custom_tabs.active().unwrap().kind else { panic!("expected diff") };
                                    let DiffTabSource::CommitFile { oids, file, .. } = source.as_ref() else { panic!("expected commit file") };
                                    assert_eq!(oids, std::slice::from_ref(&original));
                                    assert_eq!(file.path, std::path::Path::new("file.txt"));
                                    "log retained original revision"
                                }
                                _ => return false,
                            };
                            recorded.lock().unwrap().push(step.to_owned());
                            phase += 1;
                            phase == 59
                        })
                        .unwrap();
                    if done {
                        break;
                    }
                }
                recorded.lock().unwrap().push(last);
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
    let report = report.lock().unwrap();
    assert_eq!(report.len(), 60, "{report:?}");
    assert_eq!(git(&["branch", "--show-current"]).trim(), "test");
    assert_eq!(git(&["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(
        git(&["show", "-s", "--format=%B", "HEAD"]).trim(),
        "Amended in the commit window"
    );
    assert_eq!(
        git(&["remote", "get-url", "sample"]).trim(),
        "../fixture.git"
    );
    assert!(git(&["show", ":file.txt"]).contains("test"));
    assert_eq!(std::fs::read(repo.join("file.txt")).unwrap(), b"updated\n");
}
