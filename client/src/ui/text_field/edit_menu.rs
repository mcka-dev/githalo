use super::*;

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
}

impl EditMenuHost for TextField {
    fn edit_menu(&self) -> Option<&EditMenu> {
        self.edit_menu.as_ref()
    }

    fn edit_menu_slot(&mut self) -> &mut Option<EditMenu> {
        &mut self.edit_menu
    }

    fn edit_menu_anchor(&self) -> Option<Point<Pixels>> {
        if self.is_composing() {
            return None;
        }
        let layout = self.layout.as_ref()?;
        Some(
            layout
                .position(self.caret)
                .map_or(layout.bounds.bottom_left(), |caret| {
                    let origin = layout.bounds.origin - layout.pan;
                    point(
                        (origin.x + caret.x).clamp(layout.bounds.left(), layout.bounds.right()),
                        (origin.y + caret.y + layout.line_height)
                            .clamp(layout.bounds.top(), layout.bounds.bottom()),
                    )
                }),
        )
    }

    fn edit_command_enabled(&self, command: EditCommand) -> bool {
        match command {
            EditCommand::Undo => !self.undo_stack.is_empty(),
            EditCommand::Redo => !self.redo_stack.is_empty(),
            EditCommand::Cut | EditCommand::Copy | EditCommand::Delete => self.anchor != self.caret,
            EditCommand::Paste => true,
            EditCommand::SelectAll => !self.text.is_empty(),
        }
    }

    fn run_edit_command(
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
}
