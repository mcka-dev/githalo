use super::commands::{Command, Invoke};
use super::*;
actions!(
    workflow,
    [
        FocusDiffSearch,
        FindNext,
        FindPrevious,
        NextFile,
        PreviousFile,
        ExtendDown,
        ExtendUp,
        SelectWorkingFiles,
        FilterWorkingFiles,
        FilePopup,
        TakeOurs,
        TakeTheirs,
        OpenProjectFileLog
    ]
);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
struct MainMenu(usize);

pub(super) const APPLICATION_BAR_HEIGHT: Pixels = px(28.);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
}

pub(super) fn bindings() -> Vec<KeyBinding> {
    let original = Some("GitClient && !WorkflowKeys");
    let files = Some("WorkingFiles");
    let popup = Some(
        "WorkingFiles || BranchesTree || HistoryFiles || CommitLog || RepositoryRow || ProjectFileTree || ContextMenuTarget",
    );
    let profile = Some("WorkflowKeys");
    let mut keys = vec![
        KeyBinding::new(Command::Pull.shortcut(false).0, TriggerPull, original),
        KeyBinding::new(
            Command::Sync.shortcut(true).0,
            Invoke(Command::Sync),
            Some(
                "WorkflowKeys > (WorkingFiles || CommitLog || HistoryFiles || BranchesTree || RepositoryRow || ProjectFileTree)",
            ),
        ),
        KeyBinding::new(
            Command::Fetch.shortcut(false).0,
            app_menu::TriggerFetch,
            original,
        ),
        KeyBinding::new(primary_keystroke!("l"), FocusSearch, original),
        KeyBinding::new("ctrl-l", OpenProjectFileLog, Some("ProjectFileTree")),
        KeyBinding::new(
            "ctrl-l",
            OpenProjectFileLog,
            Some("ProjectSearch > TextField"),
        ),
        KeyBinding::new(
            primary_keystroke!("d"),
            ShowSelectedDiff,
            Some("(GitClient && !WorkflowKeys) > CommitLog"),
        ),
        KeyBinding::new(
            primary_keystroke!("d"),
            ShowSelectedDiff,
            Some("HistoryFiles"),
        ),
        KeyBinding::new("ctrl-s", SaveFile, Some("IndexWindow")),
        KeyBinding::new("ctrl-s", SaveFile, Some("Inspector")),
        KeyBinding::new("escape", Dismiss, Some("Inspector")),
        KeyBinding::new("ctrl-c", DiffCopy, Some("Inspector")),
        KeyBinding::new("ctrl-f", FocusDiffSearch, Some("Inspector")),
        KeyBinding::new("enter", FindNext, Some("DiffSearch")),
        KeyBinding::new("shift-enter", FindPrevious, Some("DiffSearch")),
        KeyBinding::new("f3", FindNext, Some("Inspector")),
        KeyBinding::new("shift-f3", FindPrevious, Some("Inspector")),
        KeyBinding::new("f3", FindNext, Some("IndexWindow")),
        KeyBinding::new("shift-f3", FindPrevious, Some("IndexWindow")),
        KeyBinding::new("ctrl-f", FocusDiffSearch, Some("IndexWindow")),
        KeyBinding::new("f3", FindNext, Some("DiffSearch")),
        KeyBinding::new("shift-f3", FindPrevious, Some("DiffSearch")),
        KeyBinding::new("shift-enter", FindPrevious, Some("FileFind")),
        KeyBinding::new("f3", FindNext, Some("FileFind")),
        KeyBinding::new("shift-f3", FindPrevious, Some("FileFind")),
        KeyBinding::new("up", PreviousFile, files),
        KeyBinding::new("down", NextFile, files),
        KeyBinding::new("shift-up", ExtendUp, files),
        KeyBinding::new("shift-down", ExtendDown, files),
        KeyBinding::new(primary_keystroke!("a"), SelectWorkingFiles, files),
        KeyBinding::new(primary_keystroke!("f"), FilterWorkingFiles, files),
        KeyBinding::new(
            primary_keystroke!("c"),
            Invoke(Command::CopyRelative),
            files,
        ),
        KeyBinding::new(
            Command::Show.shortcut(true).0,
            Invoke(Command::Show),
            Some("GitClient"),
        ),
        KeyBinding::new(
            Command::Refresh.shortcut(true).0,
            Invoke(Command::Refresh),
            Some("GitClient"),
        ),
        KeyBinding::new(
            Command::Index.shortcut(true).0,
            Invoke(Command::Index),
            files,
        ),
        KeyBinding::new(
            Command::UndoLastCommit.shortcut(true).0,
            Invoke(Command::UndoLastCommit),
            Some("GitClient"),
        ),
        KeyBinding::new(
            "ctrl-alt-r",
            gpui::NoAction {},
            Some("TextField || CodeEditor || CommitMessageInput"),
        ),
        KeyBinding::new(
            "ctrl-alt-t",
            gpui::NoAction {},
            Some("TextField || CodeEditor || CommitMessageInput"),
        ),
        KeyBinding::new(
            "enter",
            Invoke(Command::Show),
            Some("WorkflowKeys > HistoryFiles"),
        ),
        KeyBinding::new("shift-f10", FilePopup, popup),
        KeyBinding::new("ctrl-shift-v", TakeOurs, Some("WorkingFiles")),
        KeyBinding::new("ctrl-alt-v", TakeTheirs, Some("WorkingFiles")),
        KeyBinding::new("menu", FilePopup, popup),
        KeyBinding::new(
            Command::Edit.shortcut(true).0,
            EditSelectedSource,
            Some("WorkflowKeys > HistoryFiles"),
        ),
        KeyBinding::new("up", PreviousFile, Some("HistoryFiles")),
        KeyBinding::new("down", NextFile, Some("HistoryFiles")),
    ];
    for (context, bindings) in [
        (
            profile,
            &[
                Command::Log,
                Command::NewBranch,
                Command::Pull,
                Command::Push,
                Command::RepoSettings,
            ][..],
        ),
        (
            Some("WorkflowKeys > WorkingFiles"),
            &[
                Command::PushTo,
                Command::Edit,
                Command::Stage,
                Command::Unstage,
                Command::Blame,
                Command::Investigate,
                Command::Discard,
                Command::Remove,
                Command::Ignore,
                Command::Open,
                Command::Delete,
                Command::Rename,
                Command::CopyPath,
                Command::CopyRelative,
            ][..],
        ),
        (
            Some("WorkflowKeys > HistoryFiles"),
            &[
                Command::Blame,
                Command::Investigate,
                Command::CopyPath,
                Command::CopyRelative,
            ][..],
        ),
        (
            Some("WorkflowKeys > CommitLog"),
            &[Command::ResetCommit, Command::PushTo][..],
        ),
        (
            Some("WorkflowKeys > BranchesTree"),
            &[
                Command::BranchPushTo,
                Command::Checkout,
                Command::Merge,
                Command::Rebase,
                Command::Reset,
                Command::ResetAdvanced,
                Command::CopyBranch,
            ][..],
        ),
    ] {
        keys.extend(
            bindings
                .iter()
                .map(|&c| KeyBinding::new(c.shortcut(true).0, Invoke(c), context)),
        );
    }
    #[cfg(windows)]
    {
        keys.push(KeyBinding::new("f10", MainMenu(0), Some("GitClient")));
        for (i, key) in [
            "alt-r", "alt-e", "alt-v", "alt-m", "alt-l", "alt-b", "alt-q", "alt-t", "alt-i",
            "alt-w", "alt-h",
        ]
        .into_iter()
        .enumerate()
        {
            keys.push(KeyBinding::new(key, MainMenu(i), Some("GitClient")));
        }
    }
    keys
}

fn files_height(preferred: Pixels, height: Pixels, scale: f32) -> Pixels {
    preferred.min((height - px(352. * scale)).max(px(160.)))
}

impl DesktopView {
    #[cfg(windows)]
    fn active_application_section(&self) -> Option<usize> {
        match &self.overlay {
            Some(Overlay::Menu {
                kind: MenuKind::Application { section, .. },
                ..
            }) => Some(*section),
            _ => None,
        }
    }

    #[cfg(windows)]
    fn open_application_menu(
        &mut self,
        section: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let button = self.menu_button_bounds.borrow().get(section).copied();
        let Some(button) = button else {
            return;
        };
        if let Some(menu) = cx
            .get_menus()
            .and_then(|menus| menus.into_iter().nth(section))
        {
            if menu.name == tr!(COMMON_LOCAL) {
                self.probe_lfs(cx);
            }
            self.open_menu(
                MenuKind::Application {
                    section,
                    menu: Rc::new(menu),
                    submenu: None,
                },
                button.bottom_left(),
                window,
                cx,
            );
        }
    }

    #[cfg(windows)]
    pub(super) fn step_main_menu(&self, forward: bool, w: &mut Window, cx: &mut Context<Self>) {
        let count = self.menu_titles.borrow().len();
        if let Some(section) = self.active_application_section().filter(|&i| i < count) {
            let next = (section + if forward { 1 } else { count - 1 }) % count;
            w.dispatch_action(Box::new(MainMenu(next)), cx);
        }
    }
    #[cfg(not(windows))]
    pub(super) fn application_bar(&self, _: &mut Context<Self>) -> Option<Div> {
        None
    }

    #[cfg(windows)]
    pub(super) fn application_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let names = self.menu_titles.borrow();
        let active = self.active_application_section();
        Some(
            window_menu::menu_bar(
                names.iter().cloned(),
                &self.menu_button_bounds,
                active,
                |view, section, window, cx| {
                    if let Some(i) = section {
                        view.open_application_menu(i, window, cx);
                    } else {
                        view.close_overlay(window, cx);
                    }
                },
                cx,
            )
            .when_some(self.workspace.active_branch(), |bar, branch| {
                bar.child(
                    div()
                        .id("current-branch")
                        .role(Role::Button)
                        .aria_label(branch.to_owned())
                        .tab_index(0)
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(6.))
                        .rounded(px(4.))
                        .button_feedback()
                        .child(icon(Icon::Branch, theme().brand))
                        .child(elide(branch.to_owned()))
                        .on_click(cx.listener(|v, e: &gpui::ClickEvent, w, cx| {
                            v.open_branches(e.position(), w, cx)
                        })),
                )
            })
            .child(
                icon_button("workflow-more", Icon::More, tr!(WORKFLOW_MORE)).on_click(
                    cx.listener(|v, _, w, cx| v.toggle_toolbar_picker(PickerKind::Actions, w, cx)),
                ),
            ),
        )
    }

    pub(super) fn attach_workflow_actions(
        &self,
        root: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let root = root
            .on_action(cx.listener(|v, a: &Invoke, w, cx| {
                let c = match a.0 {
                    Command::Log if v.branches_ui.focus.contains_focused(w, cx) => {
                        Command::BranchLog
                    }
                    Command::Push if v.branches_ui.focus.contains_focused(w, cx) => {
                        Command::BranchPush
                    }
                    Command::Log if v.history_file_focus.contains_focused(w, cx) => {
                        Command::HistoryLog
                    }
                    Command::Log if !v.working_focus.contains_focused(w, cx) => Command::RepoLog,
                    c => c,
                };
                v.run_workflow(c, w, cx)
            }))
            .on_action(cx.listener(|v, _: &NextFile, w, cx| v.move_selected_file(true, w, cx)))
            .on_action(cx.listener(|v, _: &PreviousFile, w, cx| v.move_selected_file(false, w, cx)))
            .on_action(
                cx.listener(|v, _: &ExtendDown, _, cx| v.move_working_selection(true, true, cx)),
            )
            .on_action(
                cx.listener(|v, _: &ExtendUp, _, cx| v.move_working_selection(false, true, cx)),
            )
            .on_action(cx.listener(|v, _: &SelectWorkingFiles, _, cx| v.select_all_working(cx)))
            .on_action(cx.listener(|v, _: &FilterWorkingFiles, w, cx| {
                if v.overlay.is_none() && v.working_patch_available() {
                    v.working_filter.focus_handle(cx).focus(w, cx);
                }
            }));
        #[cfg(windows)]
        let root = root.on_action(cx.listener(|v, a: &MainMenu, w, cx| {
            if v.overlay.is_some() && !matches!(v.overlay, Some(Overlay::Menu { .. })) {
                return;
            }
            v.open_application_menu(a.0, w, cx);
        }));
        root
    }

    fn move_selected_file(&mut self, forward: bool, w: &Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        if self.history_file_focus.contains_focused(w, cx) {
            use super::list_keys::Move;
            self.move_history_rows(if forward { Move::Down } else { Move::Up }, cx);
        } else if self.working_focus.contains_focused(w, cx) {
            self.move_working_selection(forward, false, cx);
        }
    }

    pub(super) fn navigate_change(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        if self.working_patch_open() {
            self.jump_working_diff_block(delta, cx);
        } else if self.workspace.panel == Panel::Repositories {
            self.jump_commit_diff_block(delta, cx);
        }
    }

    pub(super) fn working_layout(
        &self,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let top = files_height(self.working_files_height, height, scale);
        let collapsed = self.working_journal_collapsed;
        let min_journal = px(100. * scale);
        let header = px(28. * scale);
        let default_journal = if collapsed {
            header
        } else {
            (height * 0.18).clamp(min_journal, px(220. * scale))
        };
        let min_diff_space = px(265. * scale);
        let splitters = if collapsed {
            SPLITTER_THICKNESS
        } else {
            SPLITTER_THICKNESS * 2.
        };
        let top =
            top.min((height - default_journal - min_diff_space - splitters).max(px(148. * scale)));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h(top)
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(self.commit_panel(cx)),
            )
            .child(
                horizontal_splitter("working-files-size", tr!(COMMON_CHANGED_FILES)).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                        if event.click_count >= 2 {
                            view.working_files_height = px(300.);
                            view.save_preferences();
                            cx.notify();
                        } else {
                            view.working_files_drag = Some((event.position.y, top));
                        }
                        cx.stop_propagation();
                    }),
                ),
            )
            .child(self.working_patch(width, cx))
            .map(|body| {
                let max_journal = (height - top - min_diff_space - splitters).max(default_journal);
                let journal = if collapsed {
                    header
                } else {
                    self.working_journal_height
                        .unwrap_or(default_journal)
                        .clamp(min_journal, max_journal)
                };
                let hint = tr!(WORKFLOW_RESIZE_JOURNAL);
                body.when(!collapsed, |body| {
                    body.child(
                        horizontal_splitter("working-journal-size", hint)
                            .tooltip(tooltip(hint.to_owned()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                                    if event.click_count >= 2 {
                                        view.working_journal_drag = None;
                                        if view.working_journal_height.take().is_some() {
                                            view.save_preferences();
                                            cx.notify();
                                        }
                                    } else {
                                        view.working_journal_drag = Some((
                                            event.position.y,
                                            journal,
                                            min_journal..=max_journal,
                                        ));
                                    }
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                })
                .child(
                    div()
                        .id("working-journal")
                        .h(journal)
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .child(
                            div()
                                .id("working-journal-toggle")
                                .h(header)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .aria_expanded(!collapsed)
                                .hover(|style| style.bg(rgb(theme().hover)))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.working_journal_drag = None;
                                    view.working_journal_collapsed =
                                        !view.working_journal_collapsed;
                                    view.save_preferences();
                                    cx.notify();
                                }))
                                .px(px(12.))
                                .text_color(rgb(theme().muted))
                                .child(icon(
                                    if collapsed {
                                        Icon::ChevronRight
                                    } else {
                                        Icon::ChevronDown
                                    },
                                    theme().subtle,
                                ))
                                .child(tr!(WORKFLOW_JOURNAL)),
                        )
                        .when(!collapsed, |panel| {
                            panel
                                .child(
                                    div()
                                        .flex()
                                        .h(rems(1.9))
                                        .flex_shrink_0()
                                        .child(self.log_meta(cx)),
                                )
                                .child(self.log(width, cx))
                        }),
                )
            })
    }
}

#[cfg(windows)]
pub(super) fn application_items(
    view: &DesktopView,
    parent_menu: bool,
    menu: &gpui::Menu,
    active_submenu: Option<overlay::SubmenuEntry>,
    cx: &mut Context<DesktopView>,
) -> Vec<AnyElement> {
    use gpui::MenuItem::*;
    menu.items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let id = ("app-command", i);
            match item {
                Separator => Some(overlay::menu_rule()),
                Submenu(child) if parent_menu && !child.disabled => Some(view.submenu_item(
                    id,
                    child.name.clone(),
                    overlay::SubmenuEntry::Application(i),
                    active_submenu,
                    "",
                    cx,
                )),
                Action {
                    name,
                    action,
                    checked,
                    disabled: false,
                    ..
                } => {
                    let label = name.clone();
                    if let Some(cmd) = action.as_any().downcast_ref::<Invoke>() {
                        if parent_menu
                            && cmd.0 == Command::RepoSettings
                            && let Some(id) = view.workspace.selected
                        {
                            return Some(view.submenu_item(
                                ("app-command", i),
                                label,
                                overlay::SubmenuEntry::RepositorySettings(id),
                                active_submenu,
                                cmd.0.hint(view.workflow_keys),
                                cx,
                            ));
                        }
                        return Some(view.application_command(label, cmd.0, cx));
                    }
                    let hint = app_menu::shortcut_hint(action.as_ref(), view.workflow_keys);
                    if !view.git_menu_action_enabled(action.as_ref()) {
                        return Some(super::commands::disabled_item(id, label, hint, false));
                    }
                    let action = action.boxed_clone();
                    Some(branches::marked_menu_item_shortcut(
                        id,
                        label,
                        hint,
                        *checked,
                        cx,
                        move |v, _, w, cx| {
                            v.close_overlay(w, cx);
                            w.dispatch_action(action.boxed_clone(), cx);
                        },
                    ))
                }
                Action { name, action, .. } => {
                    let hint = if let Some(cmd) = action.as_any().downcast_ref::<Invoke>() {
                        cmd.0.hint(view.workflow_keys)
                    } else {
                        app_menu::shortcut_hint(action.as_ref(), view.workflow_keys)
                    };
                    Some(super::commands::disabled_item(
                        id,
                        name.clone(),
                        hint,
                        false,
                    ))
                }
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn file_and_branch_bindings_have_one_target_in_combined_menu_map() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let mut keys = app_menu::bindings();
        keys.extend(bindings());
        let map = Keymap::new(keys);
        for (focus, key, command) in [
            ("BranchesTree", "ctrl-g", Command::Checkout),
            ("BranchesTree", "ctrl-m", Command::Merge),
            ("BranchesTree", "ctrl-d", Command::Rebase),
            ("BranchesTree", "ctrl-r", Command::Reset),
            ("BranchesTree", "ctrl-shift-r", Command::ResetAdvanced),
            ("BranchesTree", "alt-shift-pageup", Command::BranchPushTo),
            ("CommitLog", "ctrl-r", Command::ResetCommit),
            ("CommitLog", "alt-shift-pageup", Command::PushTo),
            ("WorkingFiles", "alt-shift-pageup", Command::PushTo),
            ("BranchesTree", "ctrl-c", Command::CopyBranch),
            ("WorkingFiles", "ctrl-e", Command::Edit),
            ("WorkingFiles", "ctrl-i", Command::Ignore),
            ("WorkingFiles", "ctrl-z", Command::Discard),
            ("WorkingFiles", "ctrl-shift-l", Command::Blame),
            ("WorkingFiles", "delete", Command::Delete),
            ("WorkingFiles", "f2", Command::Rename),
            ("WorkingFiles", "alt-insert", Command::CopyPath),
            ("WorkingFiles", "alt-shift-insert", Command::CopyRelative),
        ] {
            for target in [focus, "TextField", "CodeEditor", "CommitMessageInput"] {
                let matched = map
                    .bindings_for_input(
                        &[Keystroke::parse(key).unwrap()],
                        &[
                            KeyContext::parse("GitClient WorkflowKeys").unwrap(),
                            KeyContext::parse(target).unwrap(),
                        ],
                    )
                    .0;
                if target == focus {
                    assert_eq!(matched.len(), 1, "{key}");
                    assert_eq!(
                        matched[0].action().as_any().downcast_ref::<Invoke>(),
                        Some(&Invoke(command)),
                        "{key}"
                    );
                } else {
                    assert!(
                        matched.iter().all(|m| !m.action().as_any().is::<Invoke>()),
                        "{key} in {target}"
                    );
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn all_main_menu_accelerators_select_the_expected_menu() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings());
        for (i, key) in [
            "alt-r", "alt-e", "alt-v", "alt-m", "alt-l", "alt-b", "alt-q", "alt-t", "alt-i",
            "alt-w", "alt-h",
        ]
        .into_iter()
        .enumerate()
        {
            let matched = map
                .bindings_for_input(
                    &[Keystroke::parse(key).unwrap()],
                    &[KeyContext::parse("GitClient").unwrap()],
                )
                .0;
            assert_eq!(
                matched[0].action().as_any().downcast_ref::<MainMenu>(),
                Some(&MainMenu(i))
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn file_shortcuts_never_dispatch_remote_operations_in_workflow_mode() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings());
        let resolve = |key: &'static str, profile: &str, focus: &str| {
            let stack = [
                KeyContext::parse(profile).unwrap(),
                KeyContext::parse(focus).unwrap(),
            ];
            map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &stack)
                .0
        };
        let profile = "GitClient WorkflowKeys";
        for focus in [
            "WorkingFiles",
            "CommitLog",
            "HistoryFiles",
            "BranchesTree",
            "RepositoryRow",
            "ProjectFileTree",
        ] {
            assert_eq!(
                resolve("ctrl-y", profile, focus)[0]
                    .action()
                    .as_any()
                    .downcast_ref::<Invoke>(),
                Some(&Invoke(Command::Sync))
            );
            assert!(resolve("ctrl-y", "GitClient", focus).is_empty());
        }
        for context in ["GitClient", profile] {
            for focus in ["TextField", "CommitMessageInput", "CodeEditor"] {
                assert!(resolve("ctrl-y", context, focus).is_empty());
                assert!(resolve("ctrl-alt-r", context, focus).is_empty());
                assert!(resolve("ctrl-alt-t", context, focus).is_empty());
            }
            for focus in ["WorkingFiles", "CommitLog", "BranchesTree"] {
                let matched = resolve("ctrl-alt-r", context, focus);
                assert_eq!(matched.len(), 1);
                assert_eq!(
                    matched[0].action().as_any().downcast_ref::<Invoke>(),
                    Some(&Invoke(Command::UndoLastCommit))
                );
            }
        }
        for key in ["ctrl-t", "ctrl-shift-t"] {
            let matched = resolve(key, profile, "WorkingFiles");
            assert_eq!(matched.len(), 1);
            assert_eq!(
                matched[0].action().as_any().downcast_ref::<Invoke>(),
                Some(&Invoke(if key == "ctrl-t" {
                    Command::Stage
                } else {
                    Command::Unstage
                }))
            );
            assert!(resolve(key, profile, "CommitMessageInput").is_empty());
        }
        assert!(
            resolve("ctrl-t", "GitClient", "WorkingFiles")[0]
                .action()
                .as_any()
                .is::<TriggerPull>()
        );
        assert_eq!(
            resolve("ctrl-l", profile, "WorkingFiles")[0]
                .action()
                .as_any()
                .downcast_ref::<Invoke>(),
            Some(&Invoke(Command::Log))
        );
        assert!(
            resolve("ctrl-l", "GitClient", "WorkingFiles")[0]
                .action()
                .as_any()
                .is::<FocusSearch>()
        );
    }
    #[test]
    fn conflict_shortcuts_are_scoped_to_working_files() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings());
        for root in ["GitClient", "GitClient WorkflowKeys"] {
            for focus in [
                "WorkingFiles RowEdges",
                "CodeEditor",
                "TextField",
                "CommitMessageInput",
            ] {
                let context = [
                    KeyContext::parse(root).unwrap(),
                    KeyContext::parse(focus).unwrap(),
                ];
                for key in ["ctrl-shift-v", "ctrl-alt-v"] {
                    let matches = map
                        .bindings_for_input(&[Keystroke::parse(key).unwrap()], &context)
                        .0;
                    let ours = matches.iter().any(|b| b.action().as_any().is::<TakeOurs>());
                    let theirs = matches
                        .iter()
                        .any(|b| b.action().as_any().is::<TakeTheirs>());
                    assert_eq!(
                        ours,
                        focus.starts_with("WorkingFiles") && key == "ctrl-shift-v"
                    );
                    assert_eq!(
                        theirs,
                        focus.starts_with("WorkingFiles") && key == "ctrl-alt-v"
                    );
                }
            }
        }
    }

    #[test]
    fn popup_and_history_navigation_follow_the_focused_pane() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings());
        let resolve = |key: &'static str, focus: &str| {
            map.bindings_for_input(
                &[Keystroke::parse(key).unwrap()],
                &[
                    KeyContext::parse("GitClient WorkflowKeys").unwrap(),
                    KeyContext::parse(focus).unwrap(),
                ],
            )
            .0
        };
        for focus in [
            "WorkingFiles",
            "BranchesTree",
            "HistoryFiles",
            "CommitLog",
            "RepositoryRow",
            "ProjectFileTree RowList RowTree",
            "ContextMenuTarget",
            "RowList RowOpen ContextMenuTarget",
            "DiffList RowLines ContextMenuTarget",
        ] {
            for key in ["menu", "shift-f10"] {
                let matched = resolve(key, focus);
                assert_eq!(matched.len(), 1, "{focus} {key}");
                assert!(matched[0].action().as_any().is::<FilePopup>());
            }
        }
        for focus in [
            "TextField",
            "CommitMessageInput",
            "CodeEditor",
            "RowList",
            "EditMenuTarget",
        ] {
            for key in ["menu", "shift-f10"] {
                assert!(resolve(key, focus).is_empty(), "{focus} {key}");
            }
        }
        assert!(
            resolve("up", "HistoryFiles")[0]
                .action()
                .as_any()
                .is::<PreviousFile>()
        );
        assert!(
            resolve("down", "HistoryFiles")[0]
                .action()
                .as_any()
                .is::<NextFile>()
        );
        let diff = if cfg!(target_os = "macos") {
            "cmd-d"
        } else {
            "ctrl-d"
        };
        for focus in ["CommitLog", "HistoryFiles"] {
            let matched = map
                .bindings_for_input(
                    &[Keystroke::parse(diff).unwrap()],
                    &[
                        KeyContext::parse("GitClient").unwrap(),
                        KeyContext::parse(focus).unwrap(),
                    ],
                )
                .0;
            assert_eq!(matched.len(), 1);
            assert!(matched[0].action().as_any().is::<ShowSelectedDiff>());
        }
        assert!(
            resolve(diff, "HistoryFiles")[0]
                .action()
                .as_any()
                .is::<ShowSelectedDiff>()
        );
        assert!(resolve(diff, "CommitLog").is_empty());
    }

    #[test]
    fn branch_actions_are_scoped_to_the_workflow_tree() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings());
        for key in ["ctrl-g", "ctrl-m", "ctrl-d"] {
            let key = [Keystroke::parse(key).unwrap()];
            let count = |root: &str, focus: &str| {
                map.bindings_for_input(
                    &key,
                    &[
                        KeyContext::parse(root).unwrap(),
                        KeyContext::parse(focus).unwrap(),
                    ],
                )
                .0
                .len()
            };
            assert_eq!(count("GitClient WorkflowKeys", "BranchesTree"), 1);
            assert_eq!(count("GitClient", "BranchesTree"), 0);
            assert_eq!(count("GitClient WorkflowKeys", "TextField"), 0);
        }
    }

    #[test]
    fn short_windows_reserve_space_for_diff_without_losing_preference() {
        assert_eq!(files_height(px(800.), px(640.), 1.), px(288.));
        assert_eq!(files_height(px(800.), px(1300.), 1.), px(800.));
        assert_eq!(files_height(px(900.), px(1280.), 2.), px(576.));
    }
}
