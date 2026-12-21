use super::*;

impl EditMenuHost for CodeEditor {
    fn edit_menu(&self) -> Option<&EditMenu> {
        self.edit_menu.as_ref()
    }

    fn edit_menu_slot(&mut self) -> &mut Option<EditMenu> {
        &mut self.edit_menu
    }

    fn edit_menu_anchor(&self) -> Option<Point<Pixels>> {
        if !self.file_edit_menu_enabled || self.marked.is_some() {
            return None;
        }
        let layout = self.layout.as_ref()?;
        let bounds = layout.code_bounds;
        Some(
            layout
                .position_for_byte(self.caret)
                .map_or(bounds.bottom_left(), |caret| {
                    point(
                        caret.x.clamp(bounds.left(), bounds.right()),
                        (caret.y + px(line_height_px())).clamp(bounds.top(), bounds.bottom()),
                    )
                }),
        )
    }

    fn edit_command_enabled(&self, command: EditCommand) -> bool {
        let editable = !self.read_only && self.marked.is_none();
        let selected = !self.selection().is_empty() || self.pager.has_hidden_anchor();
        match command {
            EditCommand::Undo => editable && !self.undo_stack.is_empty(),
            EditCommand::Redo => editable && !self.redo_stack.is_empty(),
            EditCommand::Cut | EditCommand::Delete => editable && selected,
            EditCommand::Copy => selected,
            EditCommand::Paste => editable,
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
            EditCommand::Cut => self.cut(window, cx),
            EditCommand::Copy => self.copy(cx),
            EditCommand::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace_text_in_range(None, &text, window, cx);
                }
            }
            EditCommand::Delete => self.delete(true, window, cx),
            EditCommand::SelectAll => {
                self.pager.reset_selection();
                self.anchor = 0;
                self.move_caret(self.text.len(), true, true, window, cx);
            }
        }
    }
}
