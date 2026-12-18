use super::commands::{Command, Invoke};
use super::*;
actions!(
    workflow,
    [
        FocusDiffSearch,
        FindNext,
        NextFile,
        PreviousFile,
        ExtendDown,
        ExtendUp,
        SelectWorkingFiles,
        FilterWorkingFiles,
        FilePopup,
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

fn bindings() -> Vec<KeyBinding> {
    let original = Some("GitClient && !WorkflowKeys");
    let files = Some("WorkingFiles");
    let profile = Some("WorkflowKeys");
    let mut keys = vec![
        KeyBinding::new(primary_keystroke!("t"), TriggerPull, original),
        KeyBinding::new(
            primary_keystroke!("shift-t"),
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
        KeyBinding::new("f3", FindNext, Some("Inspector")),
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
        KeyBinding::new("f4", Invoke(Command::Show), Some("GitClient")),
        KeyBinding::new("f5", Invoke(Command::Refresh), Some("GitClient")),
        KeyBinding::new("ctrl-alt-t", Invoke(Command::Index), files),
        KeyBinding::new(
            "ctrl-alt-r",
            Invoke(Command::UndoLastCommit),
            Some("GitClient"),
        ),
        KeyBinding::new("shift-f10", FilePopup, files),
        KeyBinding::new("menu", FilePopup, files),
        KeyBinding::new("shift-f10", FilePopup, Some("BranchesTree")),
        KeyBinding::new("shift-f10", FilePopup, Some("HistoryFiles")),
        KeyBinding::new("menu", FilePopup, Some("HistoryFiles")),
        KeyBinding::new(
            "ctrl-e",
            EditSelectedSource,
            Some("WorkflowKeys > HistoryFiles"),
        ),
        KeyBinding::new("shift-f10", FilePopup, Some("CommitLog")),
        KeyBinding::new("shift-f10", FilePopup, Some("RepositoryRow")),
        KeyBinding::new("up", PreviousFile, Some("HistoryFiles")),
        KeyBinding::new("down", NextFile, Some("HistoryFiles")),
    ];
    for (context, bindings) in [
        (
            profile,
            &[
                ("ctrl-l", Command::Log),
                ("f7", Command::NewBranch),
                ("alt-pagedown", Command::Pull),
                ("alt-pageup", Command::Push),
                ("alt-enter", Command::RepoSettings),
            ][..],
        ),
        (
            Some("WorkflowKeys > WorkingFiles"),
            &[
                ("ctrl-e", Command::Edit),
                ("ctrl-t", Command::Stage),
                ("ctrl-shift-t", Command::Unstage),
                ("ctrl-shift-l", Command::Blame),
                ("ctrl-z", Command::Discard),
                ("ctrl-i", Command::Ignore),
                ("enter", Command::Open),
                ("delete", Command::Delete),
                ("f2", Command::Rename),
                ("alt-insert", Command::CopyPath),
                ("alt-shift-insert", Command::CopyRelative),
            ][..],
        ),
        (
            Some("WorkflowKeys > HistoryFiles"),
            &[
                ("ctrl-shift-l", Command::Blame),
                ("alt-insert", Command::CopyPath),
                ("alt-shift-insert", Command::CopyRelative),
                ("enter", Command::Show),
            ][..],
        ),
        (
            Some("WorkflowKeys > CommitLog"),
            &[("ctrl-r", Command::ResetCommit)][..],
        ),
        (
            Some("WorkflowKeys > BranchesTree"),
            &[
                ("alt-shift-pageup", Command::BranchPushTo),
                ("ctrl-g", Command::Checkout),
                ("ctrl-m", Command::Merge),
                ("ctrl-d", Command::Rebase),
                ("ctrl-r", Command::Reset),
                ("ctrl-shift-r", Command::ResetAdvanced),
                ("ctrl-c", Command::CopyBranch),
            ][..],
        ),
    ] {
        keys.extend(
            bindings
                .iter()
                .map(|&(key, c)| KeyBinding::new(key, Invoke(c), context)),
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
    pub(super) fn application_submenu(&self) -> Option<&overlay::ApplicationSubmenu> {
        match &self.overlay {
            Some(Overlay::Menu {
                kind: MenuKind::Application { submenu, .. },
                ..
            }) => submenu.as_ref(),
            _ => None,
        }
    }

    #[cfg(windows)]
    fn open_application_submenu(
        &mut self,
        section: usize,
        entry: usize,
        anchor: gpui::Bounds<Pixels>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_application_section() != Some(section) {
            return;
        }
        let already_open = self
            .application_submenu()
            .is_some_and(|submenu| submenu.entry == entry);
        if !already_open {
            self.close_application_submenu(window, cx);
        }
        let Some(Overlay::Menu {
            kind: MenuKind::Application { submenu, .. },
            ..
        }) = &mut self.overlay
        else {
            return;
        };
        let submenu = submenu.get_or_insert_with(|| overlay::ApplicationSubmenu {
            entry,
            anchor,
            focus: cx.focus_handle(),
            trigger_focus: None,
        });
        let moved = submenu.anchor != anchor;
        submenu.anchor = anchor;
        if focus && !submenu.focus.contains_focused(window, cx) {
            submenu.trigger_focus = window.focused(cx);
            submenu.focus.focus(window, cx);
        }
        if !already_open || moved {
            cx.notify();
        }
    }

    #[cfg(windows)]
    pub(super) fn close_application_submenu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Overlay::Menu {
            kind: MenuKind::Application { submenu, .. },
            ..
        }) = &mut self.overlay
        else {
            return false;
        };
        let Some(submenu) = submenu.take() else {
            return false;
        };
        if submenu.focus.contains_focused(window, cx) {
            submenu
                .trigger_focus
                .as_ref()
                .unwrap_or(&self.overlay_focus)
                .focus(window, cx);
        }
        cx.notify();
        true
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
        let button_bounds = self.menu_button_bounds.clone();
        let titles = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h_full()
            .on_children_prepainted(move |bounds, _, _| {
                *button_bounds.borrow_mut() = bounds;
            })
            .when(active.is_some(), |titles| {
                titles
                    .on_mouse_down_out(cx.listener(
                        |view, event: &gpui::MouseDownEvent, window, cx| {
                            if event.position.y < APPLICATION_BAR_HEIGHT
                                && matches!(event.button, MouseButton::Left | MouseButton::Right)
                                && view.active_application_section().is_some()
                            {
                                view.close_overlay(window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|view, _, window, cx| {
                            view.close_overlay(window, cx);
                            cx.stop_propagation();
                        }),
                    )
            })
            .children(names.iter().enumerate().map(|(i, name)| {
                div()
                    .id(("app-menu", i))
                    .role(Role::Button)
                    .aria_label(name.clone())
                    .tab_index(0)
                    .flex_shrink_0()
                    .px(px(6.))
                    .when(active == Some(i), |s| s.bg(rgb(theme().active)))
                    .rounded(px(4.))
                    .button_feedback()
                    .focus_visible(|s| s.bg(rgb(theme().active)))
                    .child(name.clone())
                    .on_mouse_move(cx.listener(move |view, _, window, cx| {
                        if view
                            .active_application_section()
                            .is_some_and(|section| section != i)
                        {
                            view.open_application_menu(i, window, cx);
                        }
                    }))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        if view.active_application_section() == Some(i) {
                            view.close_overlay(window, cx);
                        } else {
                            view.open_application_menu(i, window, cx);
                        }
                    }))
            }));
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .h(APPLICATION_BAR_HEIGHT)
                .px(px(6.))
                .border_b_1()
                .border_color(rgb(theme().border))
                .bg(rgb(theme().panel))
                .child(titles)
                .child(div().flex_1().min_w_0())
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
                    icon_button(
                        "workflow-repos",
                        Icon::Repositories,
                        tr!(ACTION_SWITCH_REPOSITORY),
                    )
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.toggle_toolbar_picker(PickerKind::Repositories, w, cx)
                    })),
                )
                .child(
                    icon_button("workflow-more", Icon::More, tr!(WORKFLOW_MORE)).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.toggle_toolbar_picker(PickerKind::Actions, w, cx)
                        }),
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
            }))
            .on_action(cx.listener(|v, _: &FilePopup, w, cx| {
                if v.overlay.is_some() {
                    return;
                }
                let anchor = gpui::point(px(300.), px(180.));
                if v.branches_ui.focus.contains_focused(w, cx) {
                    if let Some(kind) = v.selected_branch_menu() {
                        v.open_menu(kind, anchor, w, cx);
                    }
                } else if v.workspace.panel == Panel::Repositories {
                    if let Some(kind) =
                        v.selected_history_menu(v.history_file_focus.contains_focused(w, cx))
                    {
                        v.open_menu(kind, anchor, w, cx);
                    }
                } else if v.working_focus.contains_focused(w, cx)
                    && let Some((side, path)) = v.workspace.daily.selection.clone()
                    && let Some(snapshot) = v.workspace.daily.changes.clone()
                {
                    let target = if let Some(group) = v.working_group() {
                        daily::WorkingChangeMenuTarget::Selection(group.clone())
                    } else {
                        daily::WorkingChangeMenuTarget::File {
                            snapshot,
                            side,
                            path,
                            check_state: None,
                        }
                    };
                    v.open_menu(MenuKind::WorkingChange(target), anchor, w, cx);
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
            self.navigate_commit_file(forward, cx);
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
        let dock = (width * 0.33).clamp(px(304. * scale), px(520. * scale));
        let collapsed = self.working_journal_collapsed;
        let min_journal = px(100. * scale);
        let header = px(28. * scale);
        let default_journal = if collapsed {
            header
        } else {
            (height * 0.18).clamp(min_journal, px(220. * scale))
        };
        let min_diff_space = px(265. * scale);
        let top = if self.graph_worktree {
            top.max(height * 0.45).min(height * 0.62)
        } else {
            top.min(
                (height - default_journal - min_diff_space - HORIZONTAL_SPLITTER_HEIGHT)
                    .max(px(148. * scale)),
            )
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .h(top)
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(if self.graph_worktree {
                        self.log(width - dock, cx)
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.commit_panel(cx))
                    })
                    .when(self.graph_worktree, |row| {
                        row.child(
                            div()
                                .id("workflow-composer")
                                .w(dock)
                                .flex()
                                .flex_col()
                                .min_h_0()
                                .flex_shrink_0()
                                .border_l_1()
                                .border_color(rgb(theme().border))
                                .child(self.commit_composer(cx))
                                .child(self.commit_panel(cx)),
                        )
                    }),
            )
            .child(horizontal_splitter("working-files-size").on_mouse_down(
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
            ))
            .child(self.working_patch(width, cx))
            .when(!self.graph_worktree, |body| {
                let max_journal = (height - top - min_diff_space - HORIZONTAL_SPLITTER_HEIGHT)
                    .max(default_journal);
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
                        horizontal_splitter("working-journal-size")
                            .role(Role::Splitter)
                            .aria_label(hint)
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
                        .when(!collapsed, |panel| panel.child(self.log(width, cx))),
                )
            })
    }
}

#[cfg(windows)]
pub(super) fn application_items(
    view: &DesktopView,
    section: Option<usize>,
    menu: &gpui::Menu,
    active_submenu: Option<usize>,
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
                Submenu(child) if !child.disabled => Some(application_submenu_item(
                    section?,
                    i,
                    child.name.clone(),
                    active_submenu == Some(i),
                    cx,
                )),
                Action {
                    name,
                    action,
                    checked,
                    disabled: false,
                    ..
                } => {
                    let label = if *checked {
                        format!("✓ {name}").into()
                    } else {
                        name.clone()
                    };
                    if let Some(cmd) = action.as_any().downcast_ref::<Invoke>() {
                        return Some(view.application_command(label, cmd.0, cx));
                    }
                    let hint = app_menu::shortcut_hint(action.as_ref(), view.workflow_keys);
                    let action = action.boxed_clone();
                    Some(branches::menu_item_shortcut(
                        id,
                        label,
                        hint,
                        cx,
                        move |v, _, w, cx| {
                            v.close_overlay(w, cx);
                            w.dispatch_action(action.boxed_clone(), cx);
                        },
                    ))
                }
                Action { name, .. } => {
                    Some(super::commands::disabled_item(id, name.clone(), "", false))
                }
                _ => None,
            }
        })
        .collect()
}

#[cfg(windows)]
fn application_submenu_item(
    section: usize,
    entry: usize,
    title: gpui::SharedString,
    expanded: bool,
    cx: &mut Context<DesktopView>,
) -> AnyElement {
    let bounds = Rc::new(std::cell::Cell::new(None));
    let open = Rc::new({
        let bounds = bounds.clone();
        move |view: &mut DesktopView, focus, window: &mut Window, cx: &mut Context<DesktopView>| {
            if let Some(bounds) = bounds.get() {
                view.open_application_submenu(section, entry, bounds, focus, window, cx);
            }
        }
    });
    let hover = open.clone();
    let keyboard = open.clone();
    div()
        .on_children_prepainted(move |children, _, _| bounds.set(children.first().copied()))
        .child(
            div()
                .id(("app-command", entry))
                .role(Role::MenuItem)
                .aria_label(title.clone())
                .aria_expanded(expanded)
                .tab_index(0)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.))
                .min_h(px(27.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .when(expanded, |row| row.bg(rgb(theme().active)))
                .button_feedback()
                .focus_visible(|row| row.bg(rgb(theme().active)))
                .child(elide(title).flex_1())
                .child(icon(Icon::ChevronRight, theme().subtle))
                .on_hover(cx.listener(move |view, hovered: &bool, window, cx| {
                    if *hovered {
                        hover(view, false, window, cx);
                    }
                }))
                .on_click(cx.listener(move |view, _, window, cx| {
                    open(view, true, window, cx);
                    cx.stop_propagation();
                }))
                .on_key_down(
                    cx.listener(move |view, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "right" {
                            keyboard(view, true, window, cx);
                            cx.stop_propagation();
                        }
                    }),
                ),
        )
        .into_any_element()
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
        for context in ["GitClient", profile] {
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
        ] {
            let matched = resolve("shift-f10", focus);
            assert_eq!(matched.len(), 1, "{focus}");
            assert!(matched[0].action().as_any().is::<FilePopup>());
        }
        for focus in ["TextField", "CommitMessageInput", "CodeEditor"] {
            assert!(resolve("shift-f10", focus).is_empty());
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
