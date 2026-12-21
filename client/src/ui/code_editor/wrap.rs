use super::TOP_PADDING;
use gpui::{Pixels, px};
use std::collections::VecDeque;
use std::ops::Range;

/// Keep the caret edge visible when the selection exceeds the viewport.
pub(super) fn reveal_selection(
    scroll: Pixels,
    viewport: Pixels,
    caret: Pixels,
    anchor: Pixels,
    extent: Pixels,
    margin: Pixels,
) -> Pixels {
    let (start, end) = if (caret - anchor).abs() + extent <= viewport {
        (caret.min(anchor), caret.max(anchor) + extent)
    } else {
        (caret, caret + extent)
    };
    let margin = margin.min(((viewport - (end - start)) * 0.5).max(px(0.)));
    scroll
        .max(end + margin - viewport)
        .min(start - margin)
        .max(px(0.))
}

/// Offscreen rows may be estimates. A Fenwick tree lets us correct each measured
/// height without moving every later line in a large document.
pub(super) struct WrapHeights {
    heights: Vec<Pixels>,
    sums: Vec<Pixels>,
    line_h: Pixels,
}

impl WrapHeights {
    pub(super) fn new(heights: Vec<Pixels>, line_h: Pixels) -> Self {
        let mut sums = heights.clone();
        for i in 1..=sums.len() {
            let parent = i + i.isolate_lowest_one();
            if parent <= sums.len() {
                let value = sums[i - 1];
                sums[parent - 1] += value;
            }
        }
        Self {
            heights,
            sums,
            line_h,
        }
    }

    pub(super) fn top(&self, mut index: usize) -> Pixels {
        let mut top = px(TOP_PADDING);
        while index > 0 {
            top += self.sums[index - 1];
            index &= index - 1;
        }
        top
    }

    pub(super) fn total(&self) -> Pixels {
        self.top(self.heights.len()) + self.line_h * 2.
    }

    fn set_height(&mut self, index: usize, height: Pixels) -> Pixels {
        let delta = height - self.heights[index];
        if delta == px(0.) {
            return delta;
        }
        self.heights[index] = height;
        let mut i = index + 1;
        while i <= self.sums.len() {
            self.sums[i - 1] += delta;
            i += i.isolate_lowest_one();
        }
        delta
    }

    /// Keep the first visible logical line stationary when measuring lines above it.
    /// At the bottom, anchor to the end instead, even if the last line grows.
    pub(super) fn measure_visible<T>(
        &mut self,
        scroll: &mut Pixels,
        viewport: Pixels,
        // Logical line and visual offsets of the caret and anchor after shaping.
        reveal: Option<(usize, Pixels, Pixels)>,
        mut shape: impl FnMut(usize) -> (Pixels, T),
    ) -> (Range<usize>, VecDeque<T>) {
        let count = self.heights.len();
        let bottom = self.total() - viewport;
        let pinned = reveal.is_none() && bottom > px(0.) && *scroll >= bottom;
        let anchor = if let Some((index, caret, selection_end)) = reveal {
            // A wrapped record can be taller than the viewport. Anchor on the
            // actual glyph row before correcting estimated heights above it.
            let top = self.top(index);
            *scroll = reveal_selection(
                *scroll,
                viewport,
                top + caret,
                top + selection_end,
                self.line_h,
                self.line_h,
            );
            index
        } else if pinned {
            count - 1
        } else {
            let mut low = 0;
            let mut high = count;
            while low + 1 < high {
                let mid = low + (high - low) / 2;
                if self.top(mid) <= *scroll {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            low
        };
        let padding = self.line_h * 2.;
        let mut lines = VecDeque::new();
        let mut end = anchor;
        while end < count && (end == anchor || self.top(end) < *scroll + viewport + padding) {
            let (height, line) = shape(end);
            self.set_height(end, height);
            lines.push_back(line);
            if end == anchor && !pinned && *scroll >= self.top(anchor) + height {
                // A jump may have landed inside an overestimated line.
                *scroll = self.top(anchor) + height - self.line_h;
            }
            end += 1;
        }
        let max_scroll = self.total() - viewport;
        *scroll = if pinned {
            max_scroll
        } else {
            (*scroll).min(max_scroll)
        };
        let mut start = anchor;
        while start > 0 && self.top(start) > *scroll - padding {
            start -= 1;
            let (height, line) = shape(start);
            *scroll += self.set_height(start, height);
            lines.push_front(line);
        }
        if *scroll < px(0.) {
            // Correcting a tall estimate above the anchor can move us past
            // the start. Clamping exposes more rows at the bottom.
            *scroll = px(0.);
            while end < count && self.top(end) < viewport + padding {
                let (height, line) = shape(end);
                self.set_height(end, height);
                lines.push_back(line);
                end += 1;
            }
        }
        (start..end, lines)
    }
}
