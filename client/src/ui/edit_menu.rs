use super::components::{ButtonFeedback, theme};
use super::overlay::{MENU_GUTTER, cursor_menu, menu_panel, menu_row, menu_rule};
use githalo::tr;
use gpui::{
    AnyElement, App, Context, CursorStyle, Focusable, KeyBinding, Pixels, Point, Role, Stateful,
    Subscription, Window, actions, deferred, div, prelude::*, px, rgb,
};

actions!(
    edit_menu,
    [
        OpenEditMenu,
        CloseEditMenu,
        PreviousEditCommand,
        NextEditCommand,
        InvokeEditCommand
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys(insert_bindings());
    let target = Some("EditMenuTarget");
    let menu = Some("EditMenuTarget && EditMenuOpen");
    cx.bind_keys([
        KeyBinding::new("shift-f10", OpenEditMenu, target),
        KeyBinding::new("menu", OpenEditMenu, target),
        KeyBinding::new("escape", CloseEditMenu, menu),
        KeyBinding::new("up", PreviousEditCommand, menu),
        KeyBinding::new("down", NextEditCommand, menu),
        KeyBinding::new("enter", InvokeEditCommand, menu),
    ]);
}

#[cfg(not(target_os = "macos"))]
fn insert_bindings() -> [KeyBinding; 5] {
    use super::{code_editor, text_field};
    [
        KeyBinding::new("ctrl-insert", text_field::Copy, Some("TextField")),
        KeyBinding::new("shift-insert", text_field::Paste, Some("TextField")),
        KeyBinding::new("ctrl-insert", code_editor::Copy, Some("CodeEditor")),
        KeyBinding::new("shift-insert", code_editor::Paste, Some("CodeEditor")),
        KeyBinding::new("ctrl-insert", super::DiffCopy, Some("MarkdownPreview")),
    ]
}

#[cfg(all(test, not(target_os = "macos")))]
#[test]
fn insert_shortcuts_follow_the_focused_editor() {
    use super::{code_editor, text_field};
    use gpui::{KeyContext, Keymap, Keystroke};
    let map = Keymap::new(insert_bindings().into());
    for focus in [
        "TextField",
        "TextField multiline",
        "CodeEditor",
        "MarkdownPreview EditMenuTarget",
        "MarkdownPreview EditMenuTarget EditMenuOpen",
        "WorkingFiles",
    ] {
        for key in ["ctrl-insert", "shift-insert", "insert", "alt-shift-insert"] {
            let matched = map
                .bindings_for_input(
                    &[Keystroke::parse(key).unwrap()],
                    &[
                        KeyContext::parse("GitClient").unwrap(),
                        KeyContext::parse(focus).unwrap(),
                    ],
                )
                .0;
            if focus.starts_with("MarkdownPreview") {
                if key == "ctrl-insert" {
                    assert_eq!(matched.len(), 1);
                    assert!(matched[0].action().as_any().is::<super::DiffCopy>());
                } else {
                    assert!(matched.is_empty());
                }
                continue;
            }
            if focus == "WorkingFiles" || matches!(key, "insert" | "alt-shift-insert") {
                assert!(matched.is_empty());
                continue;
            }
            assert_eq!(matched.len(), 1);
            let action = matched[0].action().as_any();
            assert!(match (focus == "CodeEditor", key == "ctrl-insert") {
                (true, true) => action.is::<code_editor::Copy>(),
                (true, false) => action.is::<code_editor::Paste>(),
                (false, true) => action.is::<text_field::Copy>(),
                (false, false) => action.is::<text_field::Paste>(),
            });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

impl EditCommand {
    pub(super) const ALL: [Self; 7] = [
        Self::Undo,
        Self::Redo,
        Self::Cut,
        Self::Copy,
        Self::Paste,
        Self::Delete,
        Self::SelectAll,
    ];

    pub(super) fn starts_group(self) -> bool {
        matches!(self, Self::Cut | Self::SelectAll)
    }

    pub(super) fn read_only_enabled(self, selected: bool, has_text: bool) -> bool {
        match self {
            Self::Copy => selected,
            Self::SelectAll => has_text,
            _ => false,
        }
    }

    pub(super) fn caption(self) -> (&'static str, &'static str) {
        let mac = cfg!(target_os = "macos");
        match self {
            Self::Undo => (tr!(MENU_UNDO), if mac { "Cmd+Z" } else { "Ctrl+Z" }),
            Self::Redo => (tr!(MENU_REDO), if mac { "Cmd+Shift+Z" } else { "Ctrl+Y" }),
            Self::Cut => (tr!(MENU_CUT), if mac { "Cmd+X" } else { "Ctrl+X" }),
            Self::Copy => (tr!(COMMON_COPY), if mac { "Cmd+C" } else { "Ctrl+C" }),
            Self::Paste => (tr!(MENU_PASTE), if mac { "Cmd+V" } else { "Ctrl+V" }),
            Self::Delete => (tr!(BRANCH_MENU_DELETE), "Del"),
            Self::SelectAll => (tr!(COMMON_SELECT_ALL), if mac { "Cmd+A" } else { "Ctrl+A" }),
        }
    }
}

pub(super) struct EditMenu {
    position: Point<Pixels>,
    can_paste: bool,
    selected: Option<EditCommand>,
    _blur: Subscription,
}

pub(super) trait EditMenuHost: Focusable + Sized + 'static {
    fn edit_menu(&self) -> Option<&EditMenu>;
    fn edit_menu_slot(&mut self) -> &mut Option<EditMenu>;
    fn edit_menu_anchor(&self) -> Option<gpui::Point<Pixels>>;
    fn edit_command_enabled(&self, command: EditCommand) -> bool;
    fn run_edit_command(
        &mut self,
        command: EditCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    fn can_paste(&self, cx: &App) -> bool {
        self.edit_command_enabled(EditCommand::Paste)
            && cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| !text.is_empty())
    }

    fn open_edit_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_paste = self.can_paste(cx);
        let focus = self.focus_handle(cx);
        *self.edit_menu_slot() = Some(EditMenu {
            position,
            can_paste,
            selected: None,
            _blur: cx.on_blur(&focus, window, |field, _, cx| field.close_edit_menu(cx)),
        });
        cx.notify();
    }

    fn close_edit_menu(&mut self, cx: &mut Context<Self>) {
        if self.edit_menu_slot().take().is_some() {
            cx.notify();
        }
    }

    fn can_run_menu_command(&self, command: EditCommand, menu: &EditMenu) -> bool {
        self.edit_command_enabled(command) && (command != EditCommand::Paste || menu.can_paste)
    }

    fn step_edit_menu(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.edit_menu() else {
            return;
        };
        let commands = EditCommand::ALL;
        let count = commands.len();
        let start = commands
            .iter()
            .position(|&command| Some(command) == menu.selected)
            .unwrap_or(if forward { count - 1 } else { 0 });
        let command = (1..=count)
            .map(|offset| {
                commands[if forward {
                    (start + offset) % count
                } else {
                    (start + count - offset) % count
                }]
            })
            .find(|&command| self.can_run_menu_command(command, menu));
        if let Some(command) = command {
            self.highlight_edit_command(command, cx);
        }
    }

    fn highlight_edit_command(&mut self, command: EditCommand, cx: &mut Context<Self>) {
        if let Some(menu) = self.edit_menu_slot().as_mut()
            && menu.selected != Some(command)
        {
            menu.selected = Some(command);
            cx.notify();
        }
    }

    fn invoke_selected_edit_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(command) = self.edit_menu().and_then(|menu| menu.selected) {
            self.invoke_edit_menu_command(command, window, cx);
        }
    }

    fn invoke_edit_menu_command(
        &mut self,
        command: EditCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .edit_menu()
            .is_some_and(|menu| self.can_run_menu_command(command, menu))
        {
            self.run_edit_command(command, window, cx);
        }
    }

    fn attach_edit_menu(
        &self,
        root: Stateful<gpui::Div>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        root.on_action(cx.listener(|host, _: &OpenEditMenu, window, cx| {
            if let Some(position) = host.edit_menu_anchor() {
                host.open_edit_menu(position, window, cx);
                host.step_edit_menu(true, cx);
            }
        }))
        .on_action(cx.listener(|host, _: &CloseEditMenu, _, cx| host.close_edit_menu(cx)))
        .on_action(
            cx.listener(|host, _: &PreviousEditCommand, _, cx| host.step_edit_menu(false, cx)),
        )
        .on_action(cx.listener(|host, _: &NextEditCommand, _, cx| host.step_edit_menu(true, cx)))
        .on_action(cx.listener(|host, _: &InvokeEditCommand, window, cx| {
            host.invoke_selected_edit_command(window, cx);
        }))
        .children(self.render_edit_menu(window, cx))
    }

    fn render_edit_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.edit_menu()?;
        let mut panel = menu_panel(
            "edit-menu",
            px(224. + MENU_GUTTER),
            window.viewport_size().height - px(16.),
        )
        .cursor(CursorStyle::Arrow)
        .on_mouse_down_out(cx.listener(|field, _, _, cx| field.close_edit_menu(cx)));
        for (index, command) in EditCommand::ALL.into_iter().enumerate() {
            if command.starts_group() {
                panel = panel.child(menu_rule());
            }
            let (label, shortcut) = command.caption();
            let enabled = self.can_run_menu_command(command, menu);
            panel = panel.child(
                menu_row(false)
                    .id(("edit-menu-command", index))
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .aria_description(shortcut)
                    .aria_disabled(!enabled)
                    .rounded(px(4.))
                    .min_h(px(27.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .text_color(rgb(if enabled {
                        theme().text
                    } else {
                        theme().subtle
                    }))
                    .when(enabled && menu.selected == Some(command), |row| {
                        row.bg(rgb(theme().active))
                    })
                    .when(enabled, |row| {
                        row.selectable_button_feedback(menu.selected == Some(command))
                            .on_hover(cx.listener(move |field, hovered: &bool, _, cx| {
                                if *hovered {
                                    field.highlight_edit_command(command, cx);
                                }
                            }))
                            .on_click(cx.listener(move |field, _, window, cx| {
                                cx.stop_propagation();
                                field.invoke_edit_menu_command(command, window, cx);
                            }))
                    })
                    .child(label)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme().subtle))
                            .child(shortcut),
                    ),
            );
        }
        Some(
            deferred(cursor_menu(menu.position).child(panel))
                .with_priority(3)
                .into_any_element(),
        )
    }
}
