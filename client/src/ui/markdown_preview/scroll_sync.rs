use super::MarkdownPreview;
use crate::ui::code_editor::{CodeEditor, SourceScroll};
use gpui::{AnyElement, Context, Entity, ListOffset, Pixels, Size, canvas, prelude::*, px};
use std::cell::Cell;

/// Coordinates are logical source lines and virtual list items, both fractional.
/// The list measures the actual pixel height only for blocks near the viewport.
#[derive(Default)]
pub(super) struct ScrollMap(Vec<(f32, f32)>);

impl ScrollMap {
    pub(super) fn new(text: &str, starts: &[usize]) -> Self {
        let mut anchors = Vec::with_capacity(starts.len() + 1);
        anchors.push((0., 0.));
        let bytes = text.as_bytes();
        let end = bytes.len().min(githalo::markdown::MAX_MARKDOWN_BYTES);
        let mut byte = 0;
        let mut line = 0;
        for (index, &start) in starts.iter().enumerate().skip(1) {
            // Nested quotes and inline images may share or reverse source offsets.
            if start <= byte || start > end {
                continue;
            }
            line += bytes[byte..start].iter().filter(|&&b| b == b'\n').count();
            byte = start;
            if line as f32 > anchors.last().unwrap().0 {
                anchors.push((line as f32, index as f32));
            }
        }
        if !starts.is_empty() {
            line += bytes[byte..end].iter().filter(|&&b| b == b'\n').count();
            anchors.push(((line + 1) as f32, starts.len() as f32));
        }
        Self(anchors)
    }

    fn interpolate(&self, x: f32, coordinates: impl Fn((f32, f32)) -> (f32, f32)) -> f32 {
        let i = self.0.partition_point(|&p| coordinates(p).0 <= x);
        if i == 0 {
            return 0.;
        }
        let (x0, y0) = coordinates(self.0[i - 1]);
        let Some(&next) = self.0.get(i) else {
            return y0;
        };
        let (x1, y1) = coordinates(next);
        y0 + (x - x0) / (x1 - x0) * (y1 - y0)
    }

    fn block(&self, line: f32) -> f32 {
        self.interpolate(line, |p| p)
    }

    fn line(&self, block: f32) -> f32 {
        self.interpolate(block, |(line, index)| (index, line))
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
enum State {
    #[default]
    Initial,
    PreviewInput,
    FollowingPreview,
    Watching(SourceScroll, Size<Pixels>),
}

#[derive(Default)]
pub(super) struct ScrollSync(Cell<State>);

#[derive(Debug, PartialEq)]
enum Driver {
    Source,
    Preview,
}

impl ScrollSync {
    pub(super) fn preview_input(&self) {
        self.0.set(State::PreviewInput);
    }

    fn driver(&self, top: SourceScroll, size: Size<Pixels>) -> Option<Driver> {
        let next = State::Watching(top, size);
        match self.0.replace(next) {
            State::PreviewInput => {
                self.0.set(State::FollowingPreview);
                Some(Driver::Preview)
            }
            // Consume the editor's actual position after wrapping and clamping.
            State::FollowingPreview => None,
            previous if previous == next => None,
            _ => Some(Driver::Source),
        }
    }
}

impl MarkdownPreview {
    pub(in crate::ui) fn reset_scroll_sync(&self, from_preview: bool) {
        // On returning to Split, keep the pane the reader was looking at in place.
        self.scroll_sync.0.set(if from_preview {
            State::PreviewInput
        } else {
            State::Initial
        });
    }

    /// Observe once after both panes have laid out and painted, including keyboard
    /// navigation, scrollbar drags and soft wrap. Defer mutations until after paint.
    pub(in crate::ui) fn scroll_observer(
        editor: Entity<CodeEditor>,
        preview: Entity<Self>,
    ) -> AnyElement {
        canvas(
            |_, _, _| (),
            move |_, _, _, cx| {
                let view = preview.read(cx);
                if view.parsing || view.doc.blocks.is_empty() {
                    return;
                }
                let Some(top) = editor.read(cx).source_scroll() else {
                    return;
                };
                let size = view.list_state.viewport_bounds().size;
                match view.scroll_sync.driver(top, size) {
                    Some(Driver::Preview) => {
                        let target = view.preview_top();
                        cx.defer(move |cx| {
                            editor.update(cx, |ed, cx| ed.scroll_to_source(target, cx));
                        });
                    }
                    Some(Driver::Source) => {
                        let generation = view.generation;
                        cx.defer(move |cx| {
                            preview.update(cx, |view, cx| {
                                if view.generation == generation {
                                    view.follow_source(top, cx);
                                }
                            });
                        });
                    }
                    None => {}
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    fn preview_top(&self) -> SourceScroll {
        let list = &self.list_state;
        let max = list.max_offset_for_scrollbar().y;
        let offset = -list.scroll_px_offset_for_scrollbar().y;
        if offset > px(0.) && max > px(0.) && offset >= max - px(0.5) {
            return SourceScroll::End;
        }
        let top = list.logical_scroll_top();
        let fraction = list.bounds_for_item(top.item_ix).map_or(0., |b| {
            (top.offset_in_item / b.size.height.max(px(1.))).clamp(0., 1.)
        });
        SourceScroll::Line(self.scroll_map.line(top.item_ix as f32 + fraction))
    }

    fn follow_source(&mut self, top: SourceScroll, cx: &mut Context<Self>) {
        let count = self.doc.blocks.len();
        let target = match top {
            SourceScroll::Line(line) => self.scroll_map.block(line),
            SourceScroll::End => count as f32,
        };
        let index = target as usize;
        self.pending_fraction = None;
        if index >= count {
            self.list_state.scroll_to_end();
        } else {
            let mut offset = ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            };
            if target.fract() > 0. {
                if let Some(bounds) = self.list_state.bounds_for_item(index) {
                    offset.offset_in_item = bounds.size.height * target.fract();
                } else {
                    self.pending_fraction = Some((index, target.fract()));
                }
            }
            self.list_state.scroll_to(offset);
        }
        self.sync_active_toc_from_scroll(index.min(count - 1), cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::markdown::parse_markdown;
    use gpui::size;

    #[test]
    fn headings_code_and_tables_follow_logical_lines_in_both_directions() {
        let input = "# Тема\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\n## End";
        let doc = parse_markdown(input, false);
        let map = ScrollMap::new(input, &doc.block_starts);
        assert_eq!(map.block(2.), 1.);
        assert_eq!(map.block(4.5), 1.5);
        assert_eq!(map.line(2.5), 9.);
        assert_eq!(map.line(3.), 11.);
        for line in [0., 0.5, 2., 3.25, 6., 8.75, 11., 11.5] {
            assert!((map.line(map.block(line)) - line).abs() < 0.001);
        }
    }

    #[test]
    fn nested_and_duplicate_offsets_keep_monotonic_positions() {
        let map = ScrollMap::new("a\nb\nc\nd", &[0, 4, 2, 4, 6]);
        assert_eq!(map.block(2.), 1.);
        assert_eq!(map.block(2.5), 2.5);
        assert_eq!(map.line(4.), 3.);
        assert_eq!(map.block(100.), 5.);
        assert_eq!(ScrollMap::new("", &[]).line(1.), 0.);
        assert_eq!(ScrollMap::new("wrapped", &[0]).block(0.75), 0.75);
    }

    #[test]
    fn returning_from_preview_keeps_the_reading_position() {
        let sync = ScrollSync::default();
        let area = size(px(600.), px(400.));
        sync.preview_input();
        assert_eq!(
            sync.driver(SourceScroll::Line(0.), area),
            Some(Driver::Preview)
        );
        assert_eq!(sync.driver(SourceScroll::Line(72.5), area), None);
        assert_eq!(
            sync.driver(SourceScroll::Line(73.), area),
            Some(Driver::Source)
        );
    }

    #[test]
    fn preview_input_coalesces_and_never_echoes_a_clamped_scroll() {
        let sync = ScrollSync::default();
        let area = size(px(400.), px(300.));
        let top = SourceScroll::Line(0.);
        assert_eq!(sync.driver(top, area), Some(Driver::Source));
        assert_eq!(sync.driver(top, area), None);
        sync.preview_input();
        sync.preview_input();
        assert_eq!(sync.driver(top, area), Some(Driver::Preview));
        assert_eq!(sync.driver(SourceScroll::End, area), None);
        assert_eq!(sync.driver(SourceScroll::End, area), None);
        assert_eq!(sync.driver(top, area), Some(Driver::Source));
        assert_eq!(
            sync.driver(top, size(px(200.), px(300.))),
            Some(Driver::Source)
        );
    }
}
