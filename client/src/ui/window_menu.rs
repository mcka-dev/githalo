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
    LogFile,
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
            LogFile => (tr!(WORKFLOW_HISTORY), super::commands::FILE_LOG_SHORTCUT),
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

#[derive(Clone, Copy)]
pub(super) struct Popup {
    section: Option<usize>,
    position: Point<Pixels>,
    items: &'static [Item],
    selected: Option<usize>,
}

impl Popup {
    fn for_section(index: bool, section: usize) -> Self {
        Self {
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
            section: None,
            position,
            items,
            selected: None,
        }
    }

    pub(super) fn for_compare_editor(position: Point<Pixels>) -> Self {
        Self {
            section: None,
            position,
            items: &[
                TakeLeft, TakeRight, Undo, Redo, Cut, Copy, Paste, SelectAll, Find, Save,
            ],
            selected: None,
        }
    }

    pub(super) fn for_log_file(position: Point<Pixels>) -> Self {
        Self {
            section: None,
            position,
            items: &[LogFile],
            selected: Some(0),
        }
    }

    fn step(&mut self, forward: bool, availability: Availability) {
        let count = self.items.len();
        let mut i = self.selected.unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            i = (i + if forward { 1 } else { count - 1 }) % count;
            if self.items[i].enabled(availability) {
                self.selected = Some(i);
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
        KeyBinding::new("ctrl-l", Run(LogFile), Some("Inspector > InspectorFiles")),
        KeyBinding::new("alt-1", Run(Head), Some("IndexWindow")),
        KeyBinding::new("alt-2", Run(Index), Some("IndexWindow")),
        KeyBinding::new("alt-3", Run(Working), Some("IndexWindow")),
        KeyBinding::new("escape", Dismiss, Some("IndexWindow")),
    ]);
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
    pub(super) save: bool,
    pub(super) reload: bool,
    pub(super) take_block: bool,
    pub(super) edit_text: bool,
}

pub(super) fn with_menu<T: MenuHost>(
    root: Div,
    active: Option<Popup>,
    index: bool,
    availability: Availability,
    cx: &mut Context<T>,
) -> Div {
    let sections = sections(index);
    let active_section = active.and_then(|m| m.section);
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
            if run.0.enabled(availability) {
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
    let mut menu = div()
        .id("window-popup")
        .role(Role::Menu)
        .occlude()
        .bg(rgb(theme().popup))
        .border_1()
        .border_color(rgb(theme().border))
        .rounded(px(4.))
        .p(px(4.))
        .w(px(288.))
        .max_h(px(320.))
        .overflow_y_scroll();
    for (offset, &item) in popup.items.iter().enumerate() {
        let (name, hint) = item.caption();
        let enabled = item.enabled(availability);
        menu = menu.child(
            div()
                .id(("window-command", item as usize))
                .role(Role::MenuItem)
                .aria_label(name)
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
            .child(
                gpui::anchored()
                    .position(popup.position)
                    .snap_to_window_with_margin(px(4.))
                    .child(menu),
            ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keyboard_skips_disabled_save_and_outer_panes_never_offer_writes() {
        let mut file = Popup::for_section(false, 0);
        file.step(true, Availability::default());
        assert_eq!(file.selected, Some(2));
        file.step(
            false,
            Availability {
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
