use super::*;
use crate::ui::overlay::{menu_panel, menu_rule};
use gpui::{AnyElement, Subscription, anchored, deferred};

#[derive(Clone, Copy, PartialEq, Eq)]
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
    const ALL: [Self; 7] = [
        Self::Undo,
        Self::Redo,
        Self::Cut,
        Self::Copy,
        Self::Paste,
        Self::Delete,
        Self::SelectAll,
    ];

    fn caption(self) -> (&'static str, &'static str) {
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

impl TextField {
    pub(super) fn open_edit_menu_at_pointer(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.is_composing() {
            return;
        }
        self.focus.focus(window, cx);
        self.dragging = false;
        if self.selection().is_empty() {
            self.move_caret(self.byte_at(event.position), false, window, cx);
        }
        self.open_edit_menu(event.position, window, cx);
    }

    pub(super) fn open_edit_menu_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let position = layout
            .position(self.caret)
            .map_or(layout.bounds.bottom_left(), |caret| {
                let origin = layout.bounds.origin - layout.pan;
                point(
                    (origin.x + caret.x).clamp(layout.bounds.left(), layout.bounds.right()),
                    (origin.y + caret.y + layout.line_height)
                        .clamp(layout.bounds.top(), layout.bounds.bottom()),
                )
            });
        self.open_edit_menu(position, window, cx);
        self.step_edit_menu(true, cx);
    }

    fn open_edit_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_paste = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| !text.is_empty());
        self.edit_menu = Some(EditMenu {
            position,
            can_paste,
            selected: None,
            _blur: cx.on_blur(&self.focus, window, |field, _, cx| {
                field.close_edit_menu(cx)
            }),
        });
        cx.notify();
    }

    pub(super) fn close_edit_menu(&mut self, cx: &mut Context<Self>) {
        if self.edit_menu.take().is_some() {
            cx.notify();
        }
    }

    fn can_run_menu_command(&self, command: EditCommand, menu: &EditMenu) -> bool {
        match command {
            EditCommand::Undo => !self.undo_stack.is_empty(),
            EditCommand::Redo => !self.redo_stack.is_empty(),
            EditCommand::Cut | EditCommand::Copy | EditCommand::Delete => self.anchor != self.caret,
            EditCommand::Paste => menu.can_paste,
            EditCommand::SelectAll => !self.text.is_empty(),
        }
    }

    pub(super) fn step_edit_menu(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.edit_menu.as_ref() else {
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
        if let Some(menu) = &mut self.edit_menu
            && menu.selected != Some(command)
        {
            menu.selected = Some(command);
            cx.notify();
        }
    }

    pub(super) fn invoke_selected_edit_command(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(command) = self.edit_menu.as_ref().and_then(|menu| menu.selected) {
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
            .edit_menu
            .as_ref()
            .is_some_and(|menu| self.can_run_menu_command(command, menu))
        {
            self.run_edit_command(command, window, cx);
        }
    }

    pub(super) fn run_edit_command(
        &mut self,
        command: EditCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_edit_menu(cx);
        match command {
            EditCommand::Undo => self.undo(window, cx),
            EditCommand::Redo => self.redo(window, cx),
            EditCommand::Cut => {
                if self.anchor != self.caret {
                    self.copy(cx);
                    self.replace_text_in_range(None, "", window, cx);
                }
            }
            EditCommand::Copy => self.copy(cx),
            EditCommand::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace_text_in_range(None, &text, window, cx);
                }
            }
            EditCommand::Delete => self.delete(true, window, cx),
            EditCommand::SelectAll => {
                self.anchor = 0;
                self.move_caret(self.text.len(), true, window, cx);
            }
        }
    }

    pub(super) fn render_edit_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.edit_menu.as_ref()?;
        let mut panel = menu_panel(
            "text-field-menu",
            px(224.),
            window.viewport_size().height - px(16.),
        )
        .cursor(CursorStyle::Arrow)
        .on_mouse_down_out(cx.listener(|field, _, _, cx| field.close_edit_menu(cx)));
        for (index, command) in EditCommand::ALL.into_iter().enumerate() {
            if matches!(command, EditCommand::Cut | EditCommand::SelectAll) {
                panel = panel.child(menu_rule());
            }
            let (label, shortcut) = command.caption();
            let enabled = self.can_run_menu_command(command, menu);
            panel = panel.child(
                div()
                    .id(("text-field-command", index))
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .aria_description(shortcut)
                    .aria_disabled(!enabled)
                    .rounded(px(4.))
                    .min_h(px(27.))
                    .px(px(8.))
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
                        row.hover(|row| row.bg(rgb(theme().active)))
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
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}
