use super::change_menu::{FileAction, FileState};
use super::*;
use Item::*;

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
    fn enabled(self, availability: Availability) -> bool {
        match self {
            Changed(action) => availability.file.is_some_and(|s| action.enabled(s)),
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
    section: Option<usize>,
    position: Point<Pixels>,
    items: &'static [Item],
    selected: Option<usize>,
}

impl Popup {
    fn for_section(index: bool, section: usize) -> Self {
        Self {
            scroll: Default::default(),
            section: Some(section),
            position: gpui::point(px(4. + 76. * section as f32), px(28.)),
            items: sections(index)[section].1,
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
        KeyBinding::new("alt-up", Run(Previous), Some("Inspector")),
        KeyBinding::new("alt-down", Run(Next), Some("Inspector")),
        KeyBinding::new("alt-up", Run(Previous), Some("IndexWindow")),
        KeyBinding::new("alt-down", Run(Next), Some("IndexWindow")),
        KeyBinding::new("f5", Run(Reload), Some("IndexWindow")),
        KeyBinding::new("f5", Run(Reload), Some("Inspector")),
        KeyBinding::new("f3", Run(FindNext), Some("Inspector > CodeEditor")),
        KeyBinding::new("alt-1", Run(Head), Some("IndexWindow")),
        KeyBinding::new("alt-2", Run(Index), Some("IndexWindow")),
        KeyBinding::new("alt-3", Run(Working), Some("IndexWindow")),
        KeyBinding::new("escape", Dismiss, Some("IndexWindow")),
    ]);
    cx.bind_keys(file_bindings());
}

fn file_bindings() -> Vec<KeyBinding> {
    let files = Some("Inspector > InspectorFiles");
    let list = Some("Inspector > (InspectorFiles && !MenuOpen)");
    let mut keys = vec![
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

fn sections(index: bool) -> [(&'static str, &'static [Item]); 5] {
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
                ]
            } else {
                &[
                    TakeLeft, TakeRight, Undo, Redo, Cut, Copy, Paste, SelectAll, Find, FindNext,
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
        (tr!(MENU_WINDOW), &[Minimize, Maximize, Fullscreen]),
    ]
}

#[derive(Clone, Copy, Default)]
pub(super) struct Availability {
    pub(super) file: Option<FileState>,
    pub(super) save: bool,
    pub(super) reload: bool,
    pub(super) take_block: bool,
    pub(super) edit_text: bool,
}

pub(super) fn with_menu<T: MenuHost>(
    root: Div,
    active: Option<Popup>,
    height: Pixels,
    index: bool,
    availability: Availability,
    cx: &mut Context<T>,
) -> Div {
    let sections = sections(index);
    let active_section = active.as_ref().and_then(|m| m.section);
    let mut bar = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(28.))
        .px(px(4.))
        .border_b_1()
        .border_color(rgb(theme().border));
    for (i, (title, _)) in sections.iter().enumerate() {
        bar = bar.child(
            div()
                .id(("window-menu", i))
                .role(Role::Button)
                .aria_label(*title)
                .tab_index(0)
                .w(px(76.))
                .px(px(8.))
                .rounded(px(4.))
                .button_feedback()
                .when(active_section == Some(i), |s| s.bg(rgb(theme().active)))
                .child(*title)
                .on_click(cx.listener(move |v, _, _, cx| {
                    *v.active_menu() =
                        (active_section != Some(i)).then(|| Popup::for_section(index, i));
                    cx.notify();
                })),
        );
    }
    let root = root
        .relative()
        .on_action(cx.listener(move |v, action: &Open, _, cx| {
            *v.active_menu() = Some(Popup::for_section(index, action.0));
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
                    *menu = Popup::for_section(
                        index,
                        (current + if event.keystroke.key == "right" { 1 } else { 4 }) % 5,
                    );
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
    let placement = if popup.section.is_some() {
        gpui::anchored()
            .position(popup.position)
            .snap_to_window_with_margin(px(4.))
    } else {
        super::overlay::cursor_menu(popup.position)
    };
    let files = matches!(popup.items.first(), Some(Changed(_)));
    let mut menu = div()
        .id("window-popup")
        .role(Role::Menu)
        .occlude()
        .bg(rgb(theme().popup))
        .border_1()
        .border_color(rgb(theme().border))
        .rounded(px(4.))
        .p(px(4.))
        .w(px(if files { 368. } else { 288. }))
        .track_scroll(&popup.scroll)
        .max_h((height - px(12.)).min(px(if files { 660. } else { 320. })))
        .overflow_y_scroll();
    for (offset, &item) in popup.items.iter().enumerate() {
        if item == Changed(FileAction::Rule) {
            menu = menu.child(div().my(px(4.)).h(px(1.)).bg(rgb(theme().border)));
            continue;
        }
        let (name, hint) = item.caption();
        let enabled = item.enabled(availability);
        menu = menu.child(
            div()
                .id(("window-command", offset))
                .role(Role::MenuItem)
                .aria_label(name)
                .aria_disabled(!enabled)
                .when(popup.selected == Some(offset), |s| {
                    s.bg(rgb(theme().active))
                })
                .flex()
                .items_center()
                .justify_between()
                .px(px(8.))
                .h(px(28.))
                .rounded(px(4.))
                .child(name)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(hint),
                )
                .when(!enabled, |s| s.opacity(0.5))
                .when(enabled, |s| {
                    s.tab_index(0)
                        .button_feedback()
                        .focus_visible(|s| s.bg(rgb(theme().active)))
                        .on_click(cx.listener(move |v, _, w, cx| v.execute(item, w, cx)))
                }),
        );
    }
    root.child(gpui::deferred(
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(28.))
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _, _, cx| {
                            *v.active_menu() = None;
                            cx.notify();
                        }),
                    ),
            )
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
        let mut file = Popup::for_section(false, 0);
        file.step(true, Availability::default());
        assert_eq!(file.selected, Some(2));
        file.step(
            false,
            Availability {
                file: None,
                reload: true,
                save: false,
                take_block: false,
                edit_text: false,
            },
        );
        assert_eq!(file.selected, Some(1));
        file.step(
            false,
            Availability {
                file: None,
                reload: true,
                save: true,
                take_block: false,
                edit_text: false,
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
    fn editor_commands_are_scoped_to_their_window() {
        for index in [true, false] {
            let menus = sections(index);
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
