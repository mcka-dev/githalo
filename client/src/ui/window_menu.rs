use super::change_menu::{FileAction, FileState};
use super::*;
use Item::*;
use workflow::APPLICATION_BAR_HEIGHT;

pub(super) const MENU_WIDTH: f32 = 310.;
pub(super) type MenuBounds = Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>;

pub(super) fn menu_bar<T: 'static>(
    names: impl Iterator<Item = gpui::SharedString>,
    bounds: &MenuBounds,
    active: Option<usize>,
    change: impl Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>) + std::marker::Copy + 'static,
    cx: &mut Context<T>,
) -> Div {
    let bounds = bounds.clone();
    let titles = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h_full()
        .on_children_prepainted(move |buttons, _, _| *bounds.borrow_mut() = buttons)
        .when(active.is_some(), |titles| {
            titles
                .on_mouse_down_out(
                    cx.listener(move |view, event: &gpui::MouseDownEvent, w, cx| {
                        if event.position.y < APPLICATION_BAR_HEIGHT
                            && matches!(event.button, MouseButton::Left | MouseButton::Right)
                        {
                            change(view, None, w, cx);
                            cx.stop_propagation();
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, _, w, cx| {
                        change(view, None, w, cx);
                        cx.stop_propagation();
                    }),
                )
        })
        .children(names.enumerate().map(|(i, name)| {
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
                .child(name)
                .on_mouse_move(cx.listener(move |view, _, w, cx| {
                    if active.is_some_and(|section| section != i) {
                        change(view, Some(i), w, cx);
                    }
                }))
                .on_click(cx.listener(move |view, _, w, cx| {
                    change(view, (active != Some(i)).then_some(i), w, cx);
                }))
        }));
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
}

pub(super) fn shortcut_row(
    id: impl Into<gpui::ElementId>,
    label: gpui::SharedString,
    shortcut: &'static str,
    checked: bool,
) -> gpui::Stateful<Div> {
    overlay::menu_row(checked)
        .id(id)
        .role(Role::MenuItem)
        .when(checked, |row| row.aria_toggled(gpui::Toggled::True))
        .aria_label(label.clone())
        .tab_index(0)
        .py(px(4.))
        .min_h(px(27.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .button_feedback()
        .focus_visible(|s| s.bg(rgb(theme().active)))
        .child(elide(label).flex_1().text_color(rgb(theme().text)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
                .child(shortcut),
        )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Save,
    Reload,
    Close,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    FindNext,
    FindPrevious,
    FindCommit,
    CopyHash,
    CopyMessage,
    LogAt,
    LogWorking,
    LogPick,
    LogRevert,
    LogBranch,
    LogTag,
    LogReset,
    LogRebase,
    LogCompare,
    LogUndo,
    LogPush,
    Changed(FileAction),
    Previous,
    Next,
    Split,
    Lines,
    Head,
    Index,
    Working,
    TakeHead,
    TakeWorking,
    TakeLeft,
    TakeRight,
    Restore,
    Minimize,
    Maximize,
    Fullscreen,
}

impl Item {
    pub(super) fn enabled(self, availability: Availability) -> bool {
        match self {
            Changed(action) => availability.file.is_some_and(|s| action.enabled(s)),
            CopyHash | CopyMessage => availability.has_commit,
            LogAt => availability.graph.count == 1,
            LogWorking => availability.graph.active,
            LogCompare => availability.graph.active && availability.graph.count == 2,
            LogPick | LogRevert => {
                availability.graph.pick
                    && availability.graph.count > 0
                    && !availability.graph.batch_merge
            }
            LogReset | LogRebase => availability.graph.pick && availability.graph.count == 1,
            LogUndo => availability.graph.pick && availability.graph.undo,
            LogBranch | LogTag | LogPush => {
                availability.graph.write && availability.graph.count == 1
            }
            Copy if availability.log => availability.can_copy,
            SelectAll if availability.log => availability.can_select_all,
            Previous | Next | Split if availability.log => availability.has_diff,
            Save => availability.save,
            Reload => availability.reload,
            TakeLeft | TakeRight => availability.take_block,
            Undo | Redo | Cut | Paste => availability.edit_text,
            Split => !availability.edit_text,
            _ => true,
        }
    }

    pub(super) fn dispatch_editor(self, w: &mut Window, cx: &mut App) {
        let action: Box<dyn gpui::Action> = match self {
            Undo => Box::new(code_editor::Undo),
            Redo => Box::new(code_editor::Redo),
            Cut => Box::new(code_editor::Cut),
            Copy => Box::new(code_editor::Copy),
            Paste => Box::new(code_editor::Paste),
            SelectAll => Box::new(code_editor::SelectAll),
            _ => return,
        };
        w.dispatch_action(action, cx);
    }

    fn caption(self) -> (&'static str, &'static str) {
        match self {
            Save => (tr!(COMMON_SAVE), "Ctrl+S"),
            Reload => (tr!(WORKFLOW_RELOAD), "F5"),
            Close => (tr!(COMMON_CLOSE), "Ctrl+W"),
            Undo => (tr!(MENU_UNDO), "Ctrl+Z"),
            Redo => (tr!(MENU_REDO), "Ctrl+Y"),
            Cut => (tr!(MENU_CUT), "Ctrl+X"),
            Copy => (tr!(COMMON_COPY), "Ctrl+C"),
            Paste => (tr!(MENU_PASTE), "Ctrl+V"),
            SelectAll => (tr!(COMMON_SELECT_ALL), "Ctrl+A"),
            Find => (tr!(MENU_FIND_FILE_ACTION), "Ctrl+F"),
            FindNext => (tr!(WORKFLOW_NEXT), "F3"),
            FindPrevious => (tr!(WORKFLOW_PREVIOUS), "Shift+F3"),
            CopyHash => (tr!(EDITOR_COPY_COMMIT_HASH), ""),
            CopyMessage => (tr!(CHERRY_PICK_DIALOG_COPY_COMMIT_MESSAGE), ""),
            LogAt => (tr!(WORKFLOW_HISTORY), "Ctrl+L"),
            LogWorking => (tr!(COMMIT_WORKING_TREE), ""),
            LogPick => (tr!(CHERRY_PICK_DIALOG_CHERRY_PICK_COMMIT_ACTION), ""),
            LogRevert => (tr!(CHERRY_PICK_DIALOG_REVERT_COMMIT_ACTION), ""),
            LogBranch => (tr!(CHERRY_PICK_DIALOG_NEW_BRANCH_HERE_ACTION), ""),
            LogTag => (tr!(CHERRY_PICK_DIALOG_NEW_TAG_ACTION), ""),
            LogReset => (
                tr!(CHERRY_PICK_DIALOG_RESET_CURRENT_BRANCH_HERE_ACTION),
                "Ctrl+R",
            ),
            LogRebase => (tr!(CHERRY_PICK_DIALOG_INTERACTIVE_REBASE_HERE_ACTION), ""),
            LogCompare => (
                tr!(CHERRY_PICK_DIALOG_COMPARE_SELECTED_2_COMMITS_ACTION),
                "",
            ),
            LogUndo => (tr!(CHERRY_PICK_DIALOG_UNDO_COMMIT_ACTION), ""),
            LogPush => (tr!(CHERRY_PICK_DIALOG_PUSH_UP_HERE_ACTION), ""),
            FindCommit => (tr!(MENU_SEARCH_COMMIT_LOG_ACTION), ""),
            Changed(FileAction::NewTab) => (tr!(CHANGE_SHOW_DIFF_NEW_TAB), "Ctrl+D"),
            Changed(action) => action.caption(),
            Previous => (tr!(COMMON_PREVIOUS_DIFFERENCE), "Alt+Up"),
            Next => (tr!(COMMON_NEXT_DIFFERENCE), "Alt+Down"),
            Split => (tr!(ACTION_TOGGLE_SPLIT_UNIFIED_DIFF), ""),
            Lines => (tr!(WORKFLOW_LINES), ""),
            Head => (tr!(COMMIT_HEAD), "Alt+1"),
            Index => (tr!(COMMIT_INDEX), "Alt+2"),
            Working => (tr!(COMMIT_WORKING_TREE), "Alt+3"),
            TakeHead => (tr!(WORKFLOW_TAKE_HEAD), ""),
            TakeWorking => (tr!(WORKFLOW_TAKE_WORKING), ""),
            TakeLeft => (tr!(COMPARE_TAKE_LEFT), ""),
            TakeRight => (tr!(COMPARE_TAKE_RIGHT), ""),
            Restore => (tr!(WORKFLOW_RESTORE), ""),
            Minimize => (tr!(COMMON_MINIMIZE), ""),
            Maximize => (tr!(MENU_ZOOM_MENU), ""),
            Fullscreen => (tr!(MENU_TOGGLE_FULL_SCREEN), "F11"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
pub(super) struct Run(pub(super) Item);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
struct Open(usize);

#[derive(Clone)]
pub(super) struct Popup {
    scroll: gpui::ScrollHandle,
    pub(super) section: Option<usize>,
    position: Point<Pixels>,
    items: &'static [Item],
    selected: Option<usize>,
}

impl Popup {
    fn for_section(kind: WindowKind, section: usize) -> Self {
        Self {
            scroll: Default::default(),
            section: Some(section),
            position: Default::default(),
            items: sections(kind)[section].1,
            selected: None,
        }
    }

    pub(super) fn for_editor(pane: usize, position: Point<Pixels>) -> Self {
        let items: &'static [Item] = match pane {
            0 => &[TakeHead, Copy, SelectAll, Find, Lines],
            2 => &[TakeWorking, Copy, SelectAll, Find, Lines],
            _ => &[Undo, Redo, Cut, Copy, Paste, SelectAll, Find, Save],
        };
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items,
            selected: None,
        }
    }

    pub(super) fn for_compare_editor(position: Point<Pixels>) -> Self {
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items: &[
                TakeLeft, TakeRight, Undo, Redo, Cut, Copy, Paste, SelectAll, Find, Save,
            ],
            selected: None,
        }
    }

    pub(super) fn for_log_commit(position: Point<Pixels>, availability: Availability) -> Self {
        const RULE: Item = Changed(FileAction::Rule);
        let items: &'static [Item] = if availability.graph.count > 1 {
            &[
                LogCompare,
                RULE,
                LogPick,
                LogRevert,
                RULE,
                CopyHash,
                CopyMessage,
            ]
        } else {
            &[
                LogAt,
                RULE,
                LogPick,
                LogRevert,
                LogReset,
                LogRebase,
                LogUndo,
                RULE,
                LogPush,
                LogBranch,
                LogTag,
                RULE,
                CopyHash,
                CopyMessage,
            ]
        };
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items,
            selected: items.iter().position(|i| i.enabled(availability)),
        }
    }

    pub(super) fn for_log_file(position: Point<Pixels>, state: FileState) -> Self {
        const ITEMS: [Item; FileAction::MENU.len()] = {
            let mut list = [Changed(FileAction::Rule); FileAction::MENU.len()];
            let mut i = 0;
            while i < list.len() {
                list[i] = Changed(FileAction::MENU[i]);
                i += 1;
            }
            list
        };
        Self {
            scroll: Default::default(),
            section: None,
            position,
            items: &ITEMS,
            selected: FileAction::MENU.iter().position(|a| a.enabled(state)),
        }
    }

    fn step(&mut self, forward: bool, availability: Availability) {
        let count = self.items.len();
        let mut i = self.selected.unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            i = (i + if forward { 1 } else { count - 1 }) % count;
            if self.items[i].enabled(availability) {
                self.selected = Some(i);
                self.scroll.scroll_to_item(i);
                return;
            }
        }
    }
}

pub(super) fn bind_keys(cx: &mut App) {
    for context in ["Inspector", "IndexWindow"] {
        for (i, key) in ["alt-f", "alt-e", "alt-v", "alt-g", "alt-w"]
            .into_iter()
            .enumerate()
        {
            cx.bind_keys([KeyBinding::new(key, Open(i), Some(context))]);
        }
        cx.bind_keys([
            KeyBinding::new("f10", Open(0), Some(context)),
            KeyBinding::new("ctrl-w", Run(Close), Some(context)),
            KeyBinding::new("f11", Run(Fullscreen), Some(context)),
            KeyBinding::new("shift-f6", Run(Previous), Some(context)),
            KeyBinding::new("f6", Run(Next), Some(context)),
        ]);
    }
    cx.bind_keys([
        KeyBinding::new("ctrl-a", Run(SelectAll), Some("InspectorLog")),
        KeyBinding::new("alt-up", Run(Previous), Some("Inspector")),
        KeyBinding::new("alt-down", Run(Next), Some("Inspector")),
        KeyBinding::new("alt-up", Run(Previous), Some("IndexWindow")),
        KeyBinding::new("alt-down", Run(Next), Some("IndexWindow")),
        KeyBinding::new("f5", Run(Reload), Some("IndexWindow")),
        KeyBinding::new("f5", Run(Reload), Some("Inspector")),
        KeyBinding::new("f3", Run(FindNext), Some("Inspector > CodeEditor")),
        KeyBinding::new("f3", Run(FindNext), Some("IndexWindow > CodeEditor")),
        KeyBinding::new("alt-1", Run(Head), Some("IndexWindow")),
        KeyBinding::new("alt-2", Run(Index), Some("IndexWindow")),
        KeyBinding::new("alt-3", Run(Working), Some("IndexWindow")),
        KeyBinding::new("escape", Dismiss, Some("IndexWindow")),
    ]);
    cx.bind_keys(file_bindings());
}

fn file_bindings() -> Vec<KeyBinding> {
    let graph = Some("Inspector > (InspectorGraph && !MenuOpen)");
    let files = Some("Inspector > InspectorFiles");
    let list = Some("Inspector > (InspectorFiles && !MenuOpen)");
    let mut keys = vec![
        KeyBinding::new("shift-f10", workflow::FilePopup, graph),
        KeyBinding::new("menu", workflow::FilePopup, graph),
        KeyBinding::new("ctrl-c", Run(CopyHash), graph),
        KeyBinding::new("ctrl-l", Run(LogAt), graph),
        KeyBinding::new("ctrl-r", Run(LogReset), graph),
        KeyBinding::new("up", LogSelectPrev, graph),
        KeyBinding::new("ctrl-a", LogSelectAll, graph),
        KeyBinding::new("down", LogSelectNext, graph),
        KeyBinding::new("shift-down", LogExtendNext, graph),
        KeyBinding::new("shift-up", LogExtendPrev, graph),
        KeyBinding::new("shift-f10", workflow::FilePopup, files),
        KeyBinding::new("menu", workflow::FilePopup, files),
        KeyBinding::new("up", workflow::PreviousFile, list),
        KeyBinding::new("down", workflow::NextFile, list),
        KeyBinding::new("enter", Run(Changed(FileAction::Show)), list),
    ];
    for (key, action) in [
        ("f4", FileAction::Show),
        ("ctrl-l", FileAction::Log),
        ("ctrl-shift-l", FileAction::Blame),
        ("ctrl-e", FileAction::Edit),
        ("ctrl-d", FileAction::NewTab),
        ("alt-insert", FileAction::CopyPath),
        ("alt-shift-insert", FileAction::CopyRelative),
    ] {
        keys.push(KeyBinding::new(key, Run(Changed(action)), files));
    }
    keys
}

pub(super) trait MenuHost: Sized + 'static {
    fn active_menu(&mut self) -> &mut Option<Popup>;
    fn run_item(&mut self, item: Item, w: &mut Window, cx: &mut Context<Self>);
    fn execute(&mut self, item: Item, w: &mut Window, cx: &mut Context<Self>) {
        *self.active_menu() = None;
        cx.notify();
        match item {
            Minimize => w.minimize_window(),
            Maximize => w.zoom_window(),
            Fullscreen => w.toggle_fullscreen(),
            _ => self.run_item(item, w, cx),
        }
    }
}

fn sections(kind: WindowKind) -> [(&'static str, &'static [Item]); 5] {
    const WINDOW: &[Item] = &[Minimize, Maximize, Fullscreen];
    if kind == WindowKind::LogGraph {
        use FileAction as File;
        const RULE: Item = Changed(File::Rule);
        return [
            (
                tr!(MENU_FILE),
                &[
                    Changed(File::OpenVersion),
                    Changed(File::OpenLocal),
                    Changed(File::Reveal),
                    Changed(File::Edit),
                    RULE,
                    Changed(File::Patch),
                    RULE,
                    Reload,
                    Close,
                ],
            ),
            (
                tr!(COMMON_EDIT),
                &[
                    Copy,
                    SelectAll,
                    RULE,
                    CopyHash,
                    Changed(File::CopyName),
                    Changed(File::CopyPath),
                    Changed(File::CopyRelative),
                    RULE,
                    Find,
                    FindNext,
                    FindPrevious,
                ],
            ),
            (
                tr!(MENU_VIEW),
                &[
                    Split,
                    RULE,
                    Changed(File::Show),
                    Changed(File::NewTab),
                    Changed(File::CompareLocal),
                    Changed(File::CompareBefore),
                ],
            ),
            (
                tr!(WORKFLOW_GO_TO),
                &[
                    FindCommit,
                    LogWorking,
                    Changed(File::Log),
                    Changed(File::Blame),
                    Changed(File::History),
                    RULE,
                    Previous,
                    Next,
                ],
            ),
            (tr!(MENU_WINDOW), WINDOW),
        ];
    }
    let index = kind == WindowKind::Index;
    [
        (tr!(MENU_FILE), &[Save, Reload, Close]),
        (
            tr!(COMMON_EDIT),
            if index {
                &[
                    Undo,
                    Redo,
                    Cut,
                    Copy,
                    Paste,
                    SelectAll,
                    TakeHead,
                    TakeWorking,
                    Restore,
                    Find,
                    FindNext,
                    FindPrevious,
                ]
            } else {
                &[
                    TakeLeft,
                    TakeRight,
                    Undo,
                    Redo,
                    Cut,
                    Copy,
                    Paste,
                    SelectAll,
                    Find,
                    FindNext,
                    FindPrevious,
                ]
            },
        ),
        (tr!(MENU_VIEW), if index { &[Lines] } else { &[Split] }),
        (
            tr!(WORKFLOW_GO_TO),
            if index {
                &[Previous, Next, Head, Index, Working]
            } else {
                &[Previous, Next]
            },
        ),
        (tr!(MENU_WINDOW), WINDOW),
    ]
}

#[derive(Clone, Copy, Default)]
pub(super) struct GraphState {
    pub(super) count: usize,
    pub(super) active: bool,
    pub(super) pick: bool,
    pub(super) write: bool,
    pub(super) undo: bool,
    pub(super) batch_merge: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Availability {
    pub(super) graph: GraphState,
    pub(super) file: Option<FileState>,
    pub(super) log: bool,
    pub(super) has_commit: bool,
    pub(super) has_diff: bool,
    pub(super) can_copy: bool,
    pub(super) can_select_all: bool,
    pub(super) save: bool,
    pub(super) reload: bool,
    pub(super) take_block: bool,
    pub(super) edit_text: bool,
}

pub(super) fn with_menu<T: MenuHost>(
    root: Div,
    active: Option<Popup>,
    viewport: gpui::Size<Pixels>,
    kind: WindowKind,
    bounds: &MenuBounds,
    availability: Availability,
    cx: &mut Context<T>,
) -> Div {
    let sections = sections(kind);
    let active_section = active.as_ref().and_then(|m| m.section);
    let bar = menu_bar(
        sections.iter().map(|(name, _)| (*name).into()),
        bounds,
        active_section,
        move |view, section, _, cx| {
            *view.active_menu() = section.map(|i| Popup::for_section(kind, i));
            cx.notify();
        },
        cx,
    );
    let root = root
        .relative()
        .on_action(cx.listener(move |v, action: &Open, _, cx| {
            *v.active_menu() = Some(Popup::for_section(kind, action.0));
            cx.notify();
        }))
        .on_action(cx.listener(move |v, run: &Run, w, cx| {
            // File shortcuts revalidate the live selection in the inspector.
            if matches!(run.0, Changed(_)) || run.0.enabled(availability) {
                v.execute(run.0, w, cx);
            }
        }))
        .child(bar);
    let Some(popup) = active else {
        return root;
    };
    let root = root.capture_key_down(cx.listener(move |v, event: &gpui::KeyDownEvent, w, cx| {
        let Some(menu) = v.active_menu().as_mut() else {
            return;
        };
        match event.keystroke.key.as_str() {
            "up" | "down" => menu.step(event.keystroke.key == "down", availability),
            "right" | "left" => {
                if let Some(current) = menu.section {
                    let count = sections.len();
                    let delta = if event.keystroke.key == "right" {
                        1
                    } else {
                        count - 1
                    };
                    *menu = Popup::for_section(kind, (current + delta) % count);
                }
            }
            "escape" => *v.active_menu() = None,
            "enter" => {
                if let Some(i) = menu.selected {
                    let item = menu.items[i];
                    if item.enabled(availability) {
                        v.execute(item, w, cx);
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }));
    let (placement, width, top) = if let Some(section) = popup.section {
        let Some(button) = bounds.borrow().get(section).copied() else {
            return root;
        };
        (
            gpui::anchored()
                .position(button.bottom_left())
                .snap_to_window_with_margin(px(8.)),
            MENU_WIDTH,
            APPLICATION_BAR_HEIGHT,
        )
    } else {
        let files = matches!(popup.items.first(), Some(Changed(_)));
        (
            overlay::cursor_menu(popup.position),
            if files { 368. } else { 288. },
            px(0.),
        )
    };
    let mut menu = overlay::menu_panel(
        "window-popup",
        px(width + overlay::MENU_GUTTER).min((viewport.width - px(16.)).max(px(1.))),
        (viewport.height - top - px(16.)).max(px(1.)),
    )
    .track_scroll(&popup.scroll);
    for (offset, &item) in popup.items.iter().enumerate() {
        if item == Changed(FileAction::Rule) {
            menu = menu.child(overlay::menu_rule());
            continue;
        }
        let (name, hint) = item.caption();
        let count = availability.graph.count;
        let name: gpui::SharedString = match item {
            LogPick if count > 1 => {
                tr_format!(CherryPickDialogCherryPickSelectedCommitsAction, count).into()
            }
            LogRevert if count > 1 => {
                tr_format!(CherryPickDialogRevertSelectedCommitsAction, count).into()
            }
            _ => name.into(),
        };
        let id = ("window-command", offset);
        if !item.enabled(availability) {
            menu = menu.child(commands::disabled_item(id, name, hint, false));
            continue;
        }
        menu = menu.child(
            shortcut_row(id, name, hint, false)
                .when(popup.selected == Some(offset), |s| {
                    s.bg(rgb(theme().active))
                })
                .on_mouse_move(cx.listener(move |view, _, _, cx| {
                    if let Some(menu) = view.active_menu()
                        && menu.selected != Some(offset)
                    {
                        menu.selected = Some(offset);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.execute(item, w, cx);
                })),
        );
    }
    let mut backdrop = div().absolute().inset_0().top(top).occlude();
    for button in [MouseButton::Left, MouseButton::Right] {
        backdrop = backdrop.on_mouse_down(
            button,
            cx.listener(|v, _, _, cx| {
                *v.active_menu() = None;
                cx.stop_propagation();
                cx.notify();
            }),
        );
    }
    root.child(gpui::deferred(
        div()
            .absolute()
            .inset_0()
            .child(backdrop)
            .child(placement.child(menu)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changed_file_shortcuts_require_the_detached_file_list() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(file_bindings());
        for (key, action) in [
            ("f4", FileAction::Show),
            ("enter", FileAction::Show),
            ("ctrl-l", FileAction::Log),
            ("ctrl-shift-l", FileAction::Blame),
            ("ctrl-e", FileAction::Edit),
            ("ctrl-d", FileAction::NewTab),
            ("alt-insert", FileAction::CopyPath),
            ("alt-shift-insert", FileAction::CopyRelative),
        ] {
            for focus in ["InspectorFiles", "TextField", "CodeEditor", "DiffSearch"] {
                let hits = map
                    .bindings_for_input(
                        &[Keystroke::parse(key).unwrap()],
                        &[
                            KeyContext::parse("Inspector").unwrap(),
                            KeyContext::parse(focus).unwrap(),
                        ],
                    )
                    .0;
                if focus == "InspectorFiles" {
                    assert_eq!(hits.len(), 1);
                    assert_eq!(
                        hits[0].action().as_any().downcast_ref::<Run>(),
                        Some(&Run(Changed(action)))
                    );
                } else {
                    assert!(hits.is_empty(), "{key} in {focus}");
                }
            }
        }
    }

    #[test]
    fn graph_commands_require_the_right_selection_and_worktree() {
        let mut a = Availability {
            has_commit: true,
            graph: GraphState {
                count: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(CopyHash.enabled(a) && LogAt.enabled(a));
        for item in [
            LogWorking, LogCompare, LogPick, LogRevert, LogBranch, LogPush, LogReset, LogTag,
            LogRebase, LogUndo,
        ] {
            assert!(!item.enabled(a));
        }
        a.graph.active = true;
        a.graph.write = true;
        a.graph.pick = true;
        assert!(LogReset.enabled(a) && LogTag.enabled(a));
        assert!(!LogUndo.enabled(a));
        a.graph.count = 2;
        assert!(!LogReset.enabled(a) && !LogAt.enabled(a));
        assert!(LogCompare.enabled(a) && LogPick.enabled(a));
        a.graph.batch_merge = true;
        assert!(!LogPick.enabled(a) && !LogRevert.enabled(a));
        let menu = Popup::for_log_commit(Default::default(), a);
        assert_eq!(menu.items[menu.selected.unwrap()], LogCompare);
    }

    #[test]
    fn open_menu_owns_navigation_and_enter() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(file_bindings());
        let stack = [
            KeyContext::parse("Inspector").unwrap(),
            KeyContext::parse("InspectorFiles MenuOpen").unwrap(),
        ];
        for key in ["up", "down", "enter"] {
            assert!(
                map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &stack)
                    .0
                    .is_empty()
            );
        }
    }

    #[test]
    fn changed_file_menu_skips_unavailable_commands_and_separators() {
        use FileAction::*;
        let mut state = FileState {
            active: true,
            single: true,
            deleted: true,
            ..Default::default()
        };
        let mut menu = Popup::for_log_file(Default::default(), state);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(Show));
        let available = Availability {
            file: Some(state),
            ..Default::default()
        };
        menu.step(true, available);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(Log));
        menu.step(true, available);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(NewTab));
        assert!(!OpenVersion.enabled(state) && !Edit.enabled(state) && !Blame.enabled(state));
        state.local = true;
        state.working_change = true;
        state.writable = true;
        state.multiple_files = true;
        assert!(Edit.enabled(state) && WorkingTree.enabled(state) && CompareLocal.enabled(state));
        assert!(Extract.enabled(state) && Drop.enabled(state));
        state.merge = true;
        assert!(!Extract.enabled(state) && !Drop.enabled(state));
        state.active = false;
        let mut menu = Popup::for_log_file(Default::default(), state);
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(Log));
        menu.step(
            false,
            Availability {
                file: Some(state),
                ..Default::default()
            },
        );
        assert_eq!(menu.items[menu.selected.unwrap()], Changed(CopyRelative));
        for &action in FileAction::MENU {
            assert_eq!(
                action.enabled(state),
                matches!(action, Log | CopyName | CopyPath | CopyRelative)
            );
        }
    }

    #[test]
    fn keyboard_skips_disabled_save_and_outer_panes_never_offer_writes() {
        let mut file = Popup::for_section(WindowKind::Compare, 0);
        file.step(true, Availability::default());
        assert_eq!(file.selected, Some(2));
        file.step(
            false,
            Availability {
                reload: true,
                save: false,
                ..Default::default()
            },
        );
        assert_eq!(file.selected, Some(1));
        file.step(
            false,
            Availability {
                reload: true,
                save: true,
                ..Default::default()
            },
        );
        assert_eq!(file.selected, Some(0));
        for pane in [0, 2] {
            let menu = Popup::for_editor(pane, Default::default());
            assert!(
                !menu
                    .items
                    .iter()
                    .any(|i| matches!(i, Cut | Paste | Save | Undo | Redo))
            );
            assert!(menu.items.contains(&Copy));
        }
    }
    #[test]
    fn log_menu_uses_the_selected_commit_and_file_without_editor_commands() {
        let sections = sections(WindowKind::LogGraph);
        let all: Vec<_> = sections
            .iter()
            .flat_map(|(_, items)| items.iter().copied())
            .collect();
        assert!(all.contains(&Reload));
        for command in [Save, Undo, Redo, Cut, Paste, TakeLeft, TakeRight] {
            assert!(!all.contains(&command));
        }
        let empty = Availability {
            log: true,
            ..Default::default()
        };
        for command in [
            CopyHash,
            Copy,
            SelectAll,
            Split,
            Previous,
            Next,
            Changed(FileAction::Log),
        ] {
            assert!(all.contains(&command));
            assert!(!command.enabled(empty));
        }
        assert!(FindCommit.enabled(empty));
        let mut file = Popup::for_section(WindowKind::LogGraph, 0);
        file.step(true, empty);
        assert_eq!(file.items[file.selected.unwrap()], Close);
        let loaded = Availability {
            has_commit: true,
            has_diff: true,
            file: Some(FileState {
                active: true,
                single: true,
                ..Default::default()
            }),
            ..empty
        };
        file.step(true, loaded);
        assert_eq!(
            file.items[file.selected.unwrap()],
            Changed(FileAction::OpenVersion)
        );
        file.step(true, loaded);
        assert_eq!(
            file.items[file.selected.unwrap()],
            Changed(FileAction::Patch)
        );
        assert!(CopyHash.enabled(loaded) && Split.enabled(loaded));
        for action in [
            FileAction::Show,
            FileAction::NewTab,
            FileAction::Log,
            FileAction::Blame,
            FileAction::CompareLocal,
            FileAction::CopyName,
            FileAction::CopyPath,
            FileAction::CopyRelative,
        ] {
            assert!(all.contains(&Changed(action)) && Changed(action).enabled(loaded));
        }
    }

    #[test]
    fn editor_commands_are_scoped_to_their_window() {
        for kind in [WindowKind::Index, WindowKind::Compare] {
            let index = kind == WindowKind::Index;
            let menus = sections(kind);
            assert_eq!(
                menus.map(|s| s.0),
                ["File", "Edit", "View", "Go To", "Window"]
            );
            assert_eq!(menus[1].1.contains(&TakeHead), index);
            assert!(menus[3].1.contains(&Previous));
            assert_eq!(menus[3].1.contains(&Head), index);
            assert!(menus[0].1.contains(&Save) && menus[0].1.contains(&Close));
        }
    }
}
