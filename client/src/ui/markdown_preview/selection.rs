use super::{BlockRenderContext, MarkdownPreview, MarkdownPreviewEvent, callout_palette, theme};
use crate::ui::{
    DiffCopy, DiffSelectAll,
    app_menu::{MenuCopy, MenuSelectAll},
    edit_menu::{EditCommand, EditMenu, EditMenuHost},
    history::diff_word_bounds_at,
};
use githalo::markdown::{MarkdownBlock, MarkdownDocument, RichText};
use gpui::{
    App, ClipboardItem, Context, CursorStyle, Div, FocusHandle, Focusable, HighlightStyle,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Stateful, StyledText,
    TextLayout, Window, point, prelude::*, px, rgb,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

// Document order, independent of wrapping and of which blocks the list has mounted.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Part(usize, usize, usize); // block, line/paragraph, table column

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Position(Part, usize);

mod sync;

#[derive(Clone, Copy, Default)]
pub(super) struct Selection {
    anchor: Position,
    head: Position,
    dragging: bool,
}

impl Selection {
    pub(super) fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    fn all(blocks: usize) -> Self {
        Self {
            head: Position(Part(blocks, 0, 0), 0),
            ..Self::default()
        }
    }

    fn range(self, part: Part, text: &str) -> Option<Range<usize>> {
        let Position(first, start) = self.anchor.min(self.head);
        let Position(last, end) = self.anchor.max(self.head);
        if part < first || part > last {
            return None;
        }
        let start = if part == first {
            text.floor_char_boundary(start)
        } else {
            0
        };
        let end = if part == last {
            text.floor_char_boundary(end)
        } else {
            text.len()
        };
        Some(start..end)
    }

    fn text(self, doc: &MarkdownDocument) -> String {
        let mut out = String::new();
        if self.is_empty() {
            return out;
        }
        let Position(Part(first, ..), _) = self.anchor.min(self.head);
        let Position(Part(last, ..), _) = self.anchor.max(self.head);
        let mut previous = None;
        for (index, block) in doc.blocks.iter().enumerate().take(last + 1).skip(first) {
            let mut append = |row, col, text: &str, rich: Option<&RichText>| {
                let part = Part(index, row, col);
                let Some(range) = self.range(part, text) else {
                    return;
                };
                if range.is_empty() && !text.is_empty() {
                    return;
                }
                if let Some(Part(prev_block, prev_row, _)) = previous {
                    if prev_block != index {
                        if !matches!(
                            (&doc.blocks[prev_block], block),
                            (
                                MarkdownBlock::ListItem { .. },
                                MarkdownBlock::ListItem { .. }
                            )
                        ) {
                            out.push('\n');
                        }
                        out.push('\n');
                    } else if prev_row == row {
                        out.push('\t');
                    } else if prev_row == 0 && matches!(block, MarkdownBlock::ListItem { .. }) {
                        out.push(' ');
                    } else {
                        out.push('\n');
                    }
                }
                previous = Some(part);
                // Only strip the decorative padding inserted by push_inline_code.
                let mut start = range.start;
                if let Some(rich) = rich {
                    for span in rich.spans.iter().filter(|s| s.style.code) {
                        for pad in [span.start, span.end.saturating_sub('\u{a0}'.len_utf8())] {
                            if pad >= start
                                && pad < range.end
                                && text
                                    .get(pad..)
                                    .is_some_and(|tail| tail.starts_with('\u{a0}'))
                            {
                                out.push_str(&text[start..pad]);
                                start = pad + '\u{a0}'.len_utf8();
                            }
                        }
                    }
                }
                out.push_str(&text[start..range.end]);
            };
            match block {
                MarkdownBlock::Heading { text, .. } | MarkdownBlock::Paragraph { text } => {
                    append(0, 0, &text.text, Some(text))
                }
                MarkdownBlock::BlockQuote {
                    callout,
                    paragraphs,
                } => {
                    if let Some(kind) = callout {
                        append(0, 0, callout_palette(*kind).0, None);
                    }
                    for (i, p) in paragraphs.iter().enumerate() {
                        append(i + 1, 0, &p.text, Some(p));
                    }
                }
                MarkdownBlock::ListItem {
                    depth,
                    ordered_number,
                    task,
                    text,
                    extra_paragraphs,
                } => {
                    if let Some(checked) = task {
                        append(0, 0, if *checked { "☑" } else { "☐" }, None);
                    } else if let Some(number) = ordered_number {
                        append(0, 0, &format!("{number}."), None);
                    } else {
                        append(0, 0, bullet(*depth), None);
                    }
                    if !text.is_empty() {
                        append(1, 0, &text.text, Some(text));
                    }
                    for (i, p) in extra_paragraphs.iter().enumerate() {
                        append(i + 2, 0, &p.text, Some(p));
                    }
                }
                MarkdownBlock::CodeBlock { lines, .. } => {
                    for (i, line) in lines.iter().enumerate() {
                        append(i, 0, &line.text, None);
                    }
                }
                MarkdownBlock::Table { headers, rows, .. } => {
                    for (i, row) in std::iter::once(headers).chain(rows).enumerate() {
                        for (j, cell) in row.iter().enumerate() {
                            append(i, j, &cell.text, Some(cell));
                        }
                    }
                }
                MarkdownBlock::Image { alt, title, .. } => {
                    let caption = if alt.is_empty() { title } else { alt };
                    if !caption.is_empty() {
                        append(0, 0, caption, None);
                    }
                }
                MarkdownBlock::ThematicBreak | MarkdownBlock::TruncatedNotice { .. } => {}
            }
        }
        out
    }
}

pub(super) fn bullet(depth: usize) -> &'static str {
    ["•", "◦", "▪"][depth % 3]
}

#[derive(Default)]
struct FrameText {
    layouts: Vec<(Part, TextLayout)>,
    reveal: Option<Position>,
    scroll_target: Option<(usize, f32)>,
}

#[derive(Default, Clone)]
pub(super) struct VisibleText(Rc<RefCell<FrameText>>);

pub(super) struct BlockText<'a> {
    pub(super) context: &'a BlockRenderContext,
    index: usize,
    layouts: Vec<(Part, TextLayout)>,
    scroll: Option<gpui::ScrollHandle>,
}

impl<'a> BlockText<'a> {
    pub(super) fn new(index: usize, context: &'a BlockRenderContext) -> Self {
        Self {
            context,
            index,
            layouts: Vec::new(),
            scroll: None,
        }
    }

    pub(super) fn horizontal_scroll(&mut self) -> gpui::ScrollHandle {
        let scroll = self
            .context
            .block_scrolls
            .borrow_mut()
            .entry(self.index)
            .or_insert_with(gpui::ScrollHandle::new)
            .clone();
        self.scroll = Some(scroll.clone());
        scroll
    }

    pub(super) fn styled(
        &mut self,
        row: usize,
        col: usize,
        text: &str,
        highlights: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    ) -> StyledText {
        let part = Part(self.index, row, col);
        let range = self.context.selection.range(part, text).unwrap_or_default();
        let styled = StyledText::new(text.to_owned());
        if text.is_empty() {
            return styled;
        }
        self.layouts.push((part, styled.layout().clone()));
        if range.is_empty() {
            return styled.with_highlights(highlights);
        }
        let t = theme();
        // Split existing runs at the selection boundaries, preserving font and link styles.
        let runs =
            gpui::combine_highlights(highlights, [(range.clone(), HighlightStyle::default())]);
        styled.with_highlights(runs.map(|(span, mut style)| {
            if range.contains(&span.start) {
                style.color = Some(rgb(t.editor_selection_fg).into());
                style.background_color = Some(rgb(t.editor_selection_bg).into());
            }
            (span, style)
        }))
    }

    pub(super) fn register(self, block: Div) -> Div {
        let visible = self.context.visible.clone();
        let scroll = visible.0.borrow().scroll_target;
        let layouts = self.layouts;
        let block = if layouts.is_empty() {
            block
        } else {
            let frame_text = visible.clone();
            // List measurement also constructs off-screen elements without placing their text.
            block.on_children_prepainted(move |_, window, _| {
                let viewport = window.content_mask().bounds;
                let mut frame = frame_text.0.borrow_mut();
                if frame.reveal_target(&layouts, self.scroll.as_ref(), window) {
                    return;
                }
                frame.layouts.extend(
                    layouts
                        .iter()
                        .filter(|(_, layout)| viewport.intersects(&layout.bounds()))
                        .cloned(),
                );
            })
        };
        if let Some((index, fraction)) = scroll
            && index == self.index
        {
            // A jump to a virtualized block needs its actual height before positioning.
            let frame = visible.clone();
            gpui::div()
                .w_full()
                .child(block)
                .on_children_prepainted(move |children, window, _| {
                    let mut frame = frame.0.borrow_mut();
                    if frame.scroll_target.take().is_some()
                        && let Some(bounds) = children.first()
                    {
                        frame.align_top(bounds.top() + bounds.size.height * fraction, window);
                    }
                })
        } else {
            block
        }
    }
}

impl VisibleText {
    fn hit(&self, pos: Point<Pixels>, nearest: bool) -> Option<(Position, TextLayout)> {
        let visible = self.0.borrow();
        let (part, layout) = visible.layouts.iter().min_by_key(|(_, layout)| {
            let b = layout.bounds();
            let dy = (pos.y - pos.y.clamp(b.top(), b.bottom())).abs();
            let dx = (pos.x - pos.x.clamp(b.left(), b.right())).abs();
            (dy, dx)
        })?;
        if !nearest && !layout.bounds().contains(&pos) {
            return None;
        }
        let offset = layout.index_for_position(pos).unwrap_or_else(|i| i);
        Some((Position(*part, offset), layout.clone()))
    }
}

impl Focusable for MarkdownPreview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EditMenuHost for MarkdownPreview {
    fn edit_menu(&self) -> Option<&EditMenu> {
        self.edit_menu.as_ref()
    }

    fn edit_menu_slot(&mut self) -> &mut Option<EditMenu> {
        &mut self.edit_menu
    }

    fn edit_menu_anchor(&self) -> Option<Point<Pixels>> {
        let viewport = self.list_state.viewport_bounds();
        let Position(Part(block, ..), _) = self.selection.head;
        let origin = self
            .list_state
            .bounds_for_item(block)
            .filter(|bounds| bounds.intersects(&viewport))
            .map_or(viewport.origin, |bounds| bounds.origin);
        Some(point(
            origin.x + px(28.),
            origin.y.max(viewport.top()) + px(8.),
        ))
    }

    fn edit_command_enabled(&self, command: EditCommand) -> bool {
        match command {
            EditCommand::Copy => !self.selection.is_empty(),
            EditCommand::SelectAll => !self.doc.blocks.is_empty(),
            _ => false,
        }
    }

    fn run_edit_command(&mut self, command: EditCommand, _: &mut Window, cx: &mut Context<Self>) {
        self.close_edit_menu(cx);
        match command {
            EditCommand::Copy => self.copy_selection(cx),
            EditCommand::SelectAll => self.select_all(cx),
            _ => {}
        }
    }
}

impl MarkdownPreview {
    fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection = Selection::all(self.doc.blocks.len());
        cx.notify();
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        let text = self.selection.text(&self.doc);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub(super) fn selectable(
        &self,
        body: Div,
        visible: VisibleText,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let down = visible.clone();
        let drag = visible.clone();
        let release =
            move |this: &mut Self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
                if this.selection.dragging {
                    this.selection.dragging = false;
                    if let Some((head, _)) = visible.hit(event.position, true) {
                        this.selection.head = head;
                        if this.selection.is_empty()
                            && !this.parsing
                            && let Some(byte) = head.source_byte(&this.doc)
                        {
                            cx.emit(MarkdownPreviewEvent::SourceClicked { byte });
                        }
                    }
                    cx.notify();
                }
            };
        let body = body
            .id("markdown-preview-text")
            .key_context(if self.edit_menu.is_some() {
                "MarkdownPreview EditMenuTarget EditMenuOpen"
            } else {
                "MarkdownPreview EditMenuTarget RowList"
            })
            .on_action(cx.listener(Self::move_preview))
            .track_focus(&self.focus)
            .tab_index(0)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.selection.dragging = false;
                    this.open_edit_menu(event.position, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    let selection = &mut this.selection;
                    if let Some((pos, layout)) = down.hit(event.position, false) {
                        selection.dragging = event.click_count == 1;
                        if event.click_count >= 2 {
                            let (start, end) = if event.click_count == 2 {
                                diff_word_bounds_at(&layout.text(), pos.1)
                            } else {
                                (0, layout.len())
                            };
                            selection.anchor = Position(pos.0, start);
                            selection.head = Position(pos.0, end);
                        } else {
                            if !event.modifiers.shift {
                                selection.anchor = pos;
                            }
                            selection.head = pos;
                        }
                    } else {
                        *selection = Selection::default();
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if this.selection.dragging
                    && event.pressed_button == Some(MouseButton::Left)
                    && let Some((head, _)) = drag.hit(event.position, true)
                    && head != this.selection.head
                {
                    this.selection.head = head;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(release.clone()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            .on_action(cx.listener(|this, _: &DiffCopy, window, cx| {
                this.run_edit_command(EditCommand::Copy, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MenuCopy, window, cx| {
                this.run_edit_command(EditCommand::Copy, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DiffSelectAll, window, cx| {
                this.run_edit_command(EditCommand::SelectAll, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MenuSelectAll, window, cx| {
                this.run_edit_command(EditCommand::SelectAll, window, cx)
            }));
        self.attach_edit_menu(body, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::markdown::parse_markdown;

    #[test]
    fn copy_rendered_text_keeps_unicode_and_only_removes_code_padding() {
        let doc = parse_markdown(
            "# Пример\n\n**Текст** [ссылки](https://example.org) и `git log`\u{a0}📌",
            false,
        );
        assert_eq!(
            Selection::all(doc.blocks.len()).text(&doc),
            "Пример\n\nТекст ссылки и git log\u{a0}📌"
        );
    }

    #[test]
    fn reverse_drag_includes_intermediate_blocks_and_partial_endpoints() {
        let doc = parse_markdown("Начало строки\n\nСередина\n\nКонец строки", false);
        let mut selection = Selection {
            anchor: Position(Part(2, 0, 0), "Конец".len()),
            head: Position(Part(0, 0, 0), "Начало ".len()),
            dragging: false,
        };
        assert_eq!(selection.text(&doc), "строки\n\nСередина\n\nКонец");
        std::mem::swap(&mut selection.anchor, &mut selection.head);
        assert_eq!(selection.text(&doc), "строки\n\nСередина\n\nКонец");
        selection.anchor = selection.head;
        assert!(selection.text(&doc).is_empty());
    }

    #[test]
    fn code_lines_and_table_cells_keep_their_separators() {
        let doc = parse_markdown(
            "```\nfirst\n\n  second\n```\n\n| A | B |\n|---|---|\n| я | `git` |",
            false,
        );
        assert_eq!(
            Selection::all(doc.blocks.len()).text(&doc),
            "first\n\n  second\n\nA\tB\nя\tgit"
        );
        let selection = Selection {
            anchor: Position(Part(1, 0, 1), 0),
            head: Position(Part(1, 1, 0), "я".len()),
            dragging: false,
        };
        assert_eq!(selection.text(&doc), "B\nя");
    }

    #[test]
    fn partial_list_selection_skips_the_first_marker() {
        let doc = parse_markdown("- one\n- **two**\n- three", false);
        let selection = Selection {
            anchor: Position(Part(0, 1, 0), 1),
            head: Position(Part(2, 1, 0), 2),
            dragging: false,
        };
        assert_eq!(selection.text(&doc), "ne\n• two\n• th");
    }
}
