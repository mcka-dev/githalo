use super::*;
use crate::ui::{DiffCopy, DiffSelectAll, edit_menu::EditCommand, workflow::FilePopup};

#[derive(Default)]
pub(super) struct Selection {
    anchor: usize,
    head: usize,
    dragging: bool,
}

impl Selection {
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn styled(&self, text: String, offset: usize) -> StyledText {
        let range = self.range();
        let start = clamp_char_boundary(&text, range.start.saturating_sub(offset));
        let end = clamp_char_boundary(&text, range.end.saturating_sub(offset));
        let styled = StyledText::new(text);
        if start == end {
            return styled;
        }
        styled.with_highlights([(
            start..end,
            HighlightStyle {
                color: Some(rgb(theme().editor_selection_fg).into()),
                background_color: Some(rgb(theme().editor_selection_bg).into()),
                ..Default::default()
            },
        )])
    }
}

// Keep the two font sizes, but address both layouts as one Git message.
#[derive(Clone)]
pub(in crate::ui) struct Layout {
    subject: TextLayout,
    body: Option<TextLayout>,
}

impl Layout {
    fn index(&self, point: Point<Pixels>) -> usize {
        let (layout, offset) = match &self.body {
            Some(body) if point.y >= body.bounds().top() => (body, self.subject.len() + 2),
            _ => (&self.subject, 0),
        };
        offset + layout.index_for_position(point).unwrap_or_else(|i| i)
    }

    fn len(&self) -> usize {
        self.subject.len() + self.body.as_ref().map_or(0, |body| 2 + body.len())
    }

    fn word(&self, index: usize) -> (usize, usize) {
        let offset = self.subject.len() + 2;
        if let Some(body) = &self.body
            && index >= offset
        {
            let (start, end) = diff_word_bounds_at(&body.text(), index - offset);
            (offset + start, offset + end)
        } else {
            diff_word_bounds_at(&self.subject.text(), index)
        }
    }

    fn selected_text(&self, range: Range<usize>) -> String {
        let mut text = self.subject.text();
        if range.end > self.subject.len()
            && let Some(body) = &self.body
        {
            text.push_str("\n\n");
            text.push_str(&body.text());
        }
        text.truncate(clamp_char_boundary(&text, range.end));
        text.drain(..clamp_char_boundary(&text, range.start));
        text
    }
}

impl DesktopView {
    fn run_message_command(
        &mut self,
        layout: &Layout,
        command: EditCommand,
        cx: &mut Context<Self>,
    ) {
        let details = &mut self.history_details;
        match command {
            EditCommand::SelectAll => {
                details.body_expanded = true;
                details.message_selection = Selection {
                    anchor: 0,
                    head: usize::MAX,
                    dragging: false,
                };
                cx.notify();
            }
            EditCommand::Copy => {
                let range = details.message_selection.range();
                if !range.is_empty() {
                    let text = layout.selected_text(range);
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }
            }
            _ => {}
        }
    }

    pub(in crate::ui) fn message_menu_items(
        &self,
        layout: &Layout,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let layout = layout.clone();
        Self::read_only_text_items(
            !self.history_details.message_selection.range().is_empty(),
            layout.len() > 0,
            cx,
            move |view, command, cx| view.run_message_command(&layout, command, cx),
        )
    }

    pub(super) fn commit_message(
        &self,
        commit: &Commit,
        compact: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let details = &self.history_details;
        let selection = &details.message_selection;
        let subject = subject(commit);
        let title = selection.styled(subject.to_owned(), 0);
        let mut layout = Layout {
            subject: title.layout().clone(),
            body: None,
        };
        let mut message = div()
            .id("commit-message")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .gap(px(5.))
            .child(
                div()
                    .text_size(rems(0.97))
                    .line_height(rems(1.32))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().text))
                    .child(title),
            );
        if let Some(body) = details.frame.bodies.get(&commit.oid)
            && (!compact || details.body_expanded)
            && !body.is_empty()
        {
            let expanded = details.body_expanded;
            let long = body.len() > 32 || body.contains('\n');
            let preview = if long && !expanded {
                body.chars()
                    .take(160)
                    .map(|c| if c.is_whitespace() { ' ' } else { c })
                    .collect()
            } else {
                body.clone()
            };
            let body = selection.styled(preview, subject.len() + 2);
            layout.body = Some(body.layout().clone());
            message = message.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.75))
                            .line_height(rems(1.16))
                            .text_color(rgb(theme().muted))
                            .when(long && !expanded, |d| {
                                d.line_clamp(2).max_h(rems(2.32)).text_ellipsis()
                            })
                            .child(body),
                    )
                    .when(long, |row| {
                        row.child(
                            icon_button(
                                "commit-body-toggle",
                                if expanded {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                },
                                if expanded {
                                    tr!(LOG_COLLAPSE_MESSAGE)
                                } else {
                                    tr!(LOG_EXPAND_MESSAGE)
                                },
                            )
                            .aria_expanded(expanded)
                            .size(px(19.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .when(!details.holding, |button| {
                                button
                                    .cursor_pointer()
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        let details = &mut view.history_details;
                                        details.message_selection = Selection::default();
                                        details.body_expanded = !details.body_expanded;
                                        cx.notify();
                                    }))
                            }),
                        )
                    }),
            );
        }
        if details.holding {
            return message;
        }
        let down = layout.clone();
        let drag = layout.clone();
        let release = {
            let layout = layout.clone();
            move |view: &mut Self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
                let selection = &mut view.history_details.message_selection;
                if selection.dragging {
                    selection.head = layout.index(event.position);
                    selection.dragging = false;
                    cx.notify();
                }
            }
        };
        let pointer = layout.clone();
        let keyboard = layout.clone();
        let select = layout.clone();
        message
            .key_context("CommitMessage ContextMenuTarget")
            .track_focus(&self.commit_message_focus)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    view.commit_message_focus.focus(window, cx);
                    view.open_menu(
                        MenuKind::CommitMessage(pointer.clone()),
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .on_action(cx.listener(move |view, _: &FilePopup, window, cx| {
                view.open_menu(
                    MenuKind::CommitMessage(keyboard.clone()),
                    keyboard.subject.bounds().bottom_left(),
                    window,
                    cx,
                );
            }))
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    view.commit_message_focus.focus(window, cx);
                    let selection = &mut view.history_details.message_selection;
                    let index = down.index(event.position);
                    selection.dragging = event.click_count == 1;
                    if event.click_count >= 3 {
                        selection.anchor = 0;
                        selection.head = down.len();
                    } else if event.click_count == 2 {
                        (selection.anchor, selection.head) = down.word(index);
                    } else {
                        if !event.modifiers.shift {
                            selection.anchor = index;
                        }
                        selection.head = index;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                let selection = &mut view.history_details.message_selection;
                if selection.dragging && event.pressed_button == Some(MouseButton::Left) {
                    let head = drag.index(event.position);
                    if selection.head != head {
                        selection.head = head;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(release.clone()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                if matches!(view.visible_menu(cx), Some(MenuKind::CommitMessage(_))) {
                    return;
                }
                let selection = &mut view.history_details.message_selection;
                if !selection.range().is_empty() || selection.dragging {
                    *selection = Selection::default();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(move |view, _: &DiffSelectAll, _, cx| {
                view.run_message_command(&select, EditCommand::SelectAll, cx);
            }))
            .on_action(cx.listener(move |view, _: &DiffCopy, _, cx| {
                view.run_message_command(&layout, EditCommand::Copy, cx);
            }))
    }
}
