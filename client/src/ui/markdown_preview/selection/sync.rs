use super::*;
use gpui::{Bounds, ListOffset, size};

// Use the same row and column coordinates as the selectable text layouts.
fn visit_rich_text<'a>(
    block: &'a MarkdownBlock,
    mut visit: impl FnMut(usize, usize, &'a RichText),
) {
    match block {
        MarkdownBlock::Heading { text, .. } | MarkdownBlock::Paragraph { text } => {
            visit(0, 0, text)
        }
        MarkdownBlock::BlockQuote { paragraphs, .. } => {
            for (i, p) in paragraphs.iter().enumerate() {
                visit(i + 1, 0, p);
            }
        }
        MarkdownBlock::ListItem {
            text,
            extra_paragraphs,
            ..
        } => {
            visit(1, 0, text);
            for (i, p) in extra_paragraphs.iter().enumerate() {
                visit(i + 2, 0, p);
            }
        }
        MarkdownBlock::Table { headers, rows, .. } => {
            for (i, row) in std::iter::once(headers).chain(rows).enumerate() {
                for (j, cell) in row.iter().enumerate() {
                    visit(i, j, cell);
                }
            }
        }
        _ => {}
    }
}

impl Position {
    fn from_source(doc: &MarkdownDocument, byte: usize) -> Option<Self> {
        // A nested block can be emitted before the quote containing it.
        let index = doc
            .block_starts
            .iter()
            .enumerate()
            .filter(|&(_, &start)| start <= byte)
            .max_by_key(|&(_, &start)| start)
            .map_or(0, |(i, _)| i);
        let block = doc.blocks.get(index)?;
        let mut target = Position(Part(index, 0, 0), 0);
        if let MarkdownBlock::CodeBlock { lines, .. } = block {
            let row = lines
                .partition_point(|line| line.source_start <= byte)
                .saturating_sub(1);
            if let Some(line) = lines.get(row) {
                target = Position(
                    Part(index, row, 0),
                    line.text
                        .floor_char_boundary(byte.saturating_sub(line.source_start)),
                );
            }
        } else {
            let mut candidate = None;
            visit_rich_text(block, |row, col, text| {
                if let Some(start) = text.source_start()
                    && (candidate.is_none() || start <= byte)
                {
                    candidate = Some((Part(index, row, col), text));
                }
            });
            if let Some((part, text)) = candidate {
                target = Position(part, text.rendered_byte(byte));
            }
        }
        Some(target)
    }

    pub(super) fn source_byte(self, doc: &MarkdownDocument) -> Option<usize> {
        let Position(Part(index, row, col), byte) = self;
        let block = doc.blocks.get(index)?;
        if let MarkdownBlock::CodeBlock { lines, .. } = block {
            let line = lines.get(row)?;
            return Some(line.source_start + byte.min(line.text.len()));
        }
        if matches!(
            block,
            MarkdownBlock::Image {
                link_url: Some(_),
                ..
            }
        ) {
            return None;
        }
        let mut rich = None;
        visit_rich_text(block, |i, j, text| {
            if (i, j) == (row, col) {
                rich = Some(text);
            }
        });
        if let Some(text) = rich {
            if text
                .spans
                .iter()
                .any(|span| span.style.link_idx.is_some() && (span.start..span.end).contains(&byte))
            {
                return None;
            }
            if let Some(offset) = text.source_byte(byte) {
                return Some(offset);
            }
        }
        doc.block_starts.get(index).copied()
    }
}

impl MarkdownPreview {
    pub(in crate::ui) fn reveal_source(&mut self, byte: usize, cx: &mut Context<Self>) {
        self.pending_source = Some(byte);
        cx.notify();
    }

    pub(in crate::ui::markdown_preview) fn visible_text(&mut self) -> VisibleText {
        let visible = VisibleText::default();
        visible.0.borrow_mut().scroll_target = self.pending_fraction.take();
        if !self.parsing
            && let Some(byte) = self.pending_source.take()
            && let Some(target @ Position(Part(index, ..), _)) =
                Position::from_source(&self.doc, byte)
        {
            self.list_state.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
            visible.0.borrow_mut().reveal = Some(target);
            let toc_item = self
                .doc
                .toc
                .partition_point(|entry| entry.block_index <= index)
                .checked_sub(1);
            self.active_toc_block = toc_item.map(|i| self.doc.toc[i].block_index);
            if let Some(i) = toc_item {
                self.toc_scroll.scroll_to_item(i);
            }
        }
        visible
    }
}

impl FrameText {
    pub(super) fn reveal_target(
        &mut self,
        layouts: &[(Part, TextLayout)],
        scroll: Option<&gpui::ScrollHandle>,
        window: &mut Window,
    ) -> bool {
        let Some(Position(part, byte)) = self.reveal else {
            return false;
        };
        let Some((_, layout)) = layouts.iter().find(|(key, _)| *key == part) else {
            return false;
        };
        self.reveal = None;
        let viewport = window.content_mask().bounds;
        let pos = layout
            .position_for_index(byte)
            .unwrap_or(layout.bounds().origin);
        if let Some(scroll) = scroll {
            let bounds = scroll.bounds();
            if pos.x < bounds.left() || pos.x > bounds.right() - px(16.) {
                let delta = pos.x - bounds.center().x;
                let x = (scroll.offset().x - delta).clamp(-scroll.max_offset().x, px(0.));
                scroll.set_offset(point(x, px(0.)));
                window.request_animation_frame();
            }
        }
        self.align_top(pos.y - viewport.size.height * 0.35, window)
    }

    pub(super) fn align_top(&mut self, y: Pixels, window: &mut Window) -> bool {
        let viewport = window.content_mask().bounds;
        if (y - viewport.top()).abs() < px(1.) {
            return false;
        }
        // GPUI repeats prepaint with the corrected offset, including inside tall blocks.
        self.layouts.clear();
        window.request_autoscroll(Bounds::new(
            point(viewport.left(), y),
            size(px(1.), viewport.size.height),
        ));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::markdown::parse_markdown;

    #[test]
    fn repeated_words_and_inline_styles_map_to_the_clicked_occurrence() {
        let input = "# Тема\n\nеще **текст**\nпродолжение `git log`\n\nеще текст";
        let doc = parse_markdown(input, false);
        assert_eq!(doc.blocks.len(), doc.block_starts.len());
        let first = input.find("текст").unwrap();
        let second = input.rfind("текст").unwrap();
        assert_eq!(
            Position::from_source(&doc, first),
            Some(Position(Part(1, 0, 0), "еще ".len()))
        );
        assert_eq!(
            Position::from_source(&doc, second),
            Some(Position(Part(2, 0, 0), "еще ".len()))
        );
        for byte in [
            first,
            second,
            input.find("должение").unwrap(),
            input.find("log").unwrap(),
        ] {
            let target = Position::from_source(&doc, byte).unwrap();
            assert_eq!(target.source_byte(&doc), Some(byte));
        }
    }

    #[test]
    fn nested_items_quotes_and_table_cells_keep_their_own_offsets() {
        let input = "- parent\n  - nested\n\n> first\n>\n> second\n\n| key | value |\n| --- | --- |\n| a | result |";
        let doc = parse_markdown(input, false);
        for (text, expected) in [
            ("parent", Part(0, 1, 0)),
            ("nested", Part(1, 1, 0)),
            ("second", Part(2, 2, 0)),
            ("value", Part(3, 0, 1)),
            ("result", Part(3, 1, 1)),
        ] {
            let byte = input.find(text).unwrap();
            let target = Position::from_source(&doc, byte).unwrap();
            assert_eq!(target, Position(expected, 0));
            assert_eq!(target.source_byte(&doc), Some(byte));
        }
    }

    #[test]
    fn code_click_maps_to_the_row_inside_the_fence() {
        let input = "intro\n\n```\nfirst\n\n    конец\n```";
        let doc = parse_markdown(input, false);
        let byte = input.find("конец").unwrap();
        let pos = Position(Part(1, 2, 0), 4);
        assert_eq!(Position::from_source(&doc, byte), Some(pos));
        assert_eq!(pos.source_byte(&doc), Some(byte));
    }

    #[test]
    fn links_keep_their_navigation_and_empty_documents_have_no_target() {
        let doc = parse_markdown("[open](#here) now", false);
        assert_eq!(Position(Part(0, 0, 0), 1).source_byte(&doc), None);
        assert_eq!(Position::from_source(&MarkdownDocument::default(), 0), None);
    }
}
