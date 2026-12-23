//! A vertical scrollbar for virtual lists. Read the current viewport in
//! paint so wheel, keyboard and pointer scrolling share one source of truth.
use super::components::theme;
use gpui::{
    App, Bounds, DispatchPhase, Div, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollHandle, Stateful, UniformListScrollHandle, Window, canvas, fill, point, prelude::*, px,
    rgba, size,
};
use std::{cell::RefCell, rc::Rc};

mod frame;
pub(super) use frame::{ScrollFrame, Scrollable, WIDTH};

const VSCROLL_PAD_Y: f32 = 2.0;
const VSCROLL_MIN_THUMB: f32 = 28.0;

/// Keep one row of context between pages, even after resizing or changing the font.
pub(super) fn page_rows(viewport: f32, row: f32, forward: bool) -> isize {
    let rows = ((viewport / row.max(1.)).floor() as isize - 1).max(1);
    if forward { rows } else { -rows }
}

pub(super) fn scroll_page(
    scroll: &UniformListScrollHandle,
    row: f32,
    forward: bool,
    window: &mut Window,
) -> isize {
    let height = f32::from(scroll.0.borrow().base_handle.bounds().size.height);
    let (y, _, viewport, _) = read_vscroll_metrics(scroll, height);
    let delta = page_rows(viewport, row, forward);
    if ListScrollbar::apply_scroll_y(scroll, y + delta as f32 * row) {
        window.refresh();
    }
    delta
}

/// 根据滚动状态与轨道尺寸计算纵向滑块的 `(offset_y, thumb_h, travel)`。
pub(super) fn compute_vscroll_thumb_geometry(
    scroll_y: f32,
    max_y: f32,
    viewport_h: f32,
    track_h: f32,
) -> Option<(f32, f32, f32)> {
    let usable_h = track_h - VSCROLL_PAD_Y * 2.0;
    if max_y <= 0.5 || usable_h <= 4.0 {
        return None;
    }
    let vp = viewport_h.max(1.0);
    let content_h = (vp + max_y).max(vp + 1.0);
    let min_thumb = VSCROLL_MIN_THUMB.min(usable_h * 0.75);
    let thumb_h = ((vp / content_h) * usable_h).clamp(min_thumb, usable_h);
    let travel = (usable_h - thumb_h).max(0.0);
    let progress = (scroll_y / max_y).clamp(0.0, 1.0);
    let thumb_offset_y = VSCROLL_PAD_Y + progress * travel;
    Some((thumb_offset_y, thumb_h, travel))
}

/// Use the same thumb and travel for painting and dragging, including narrow panes.
pub(super) fn horizontal_thumb(
    offset: f32,
    max: f32,
    content: f32,
    track: f32,
) -> Option<(f32, f32, f32)> {
    if max <= 0.5 || track <= 4. || content <= 0. {
        return None;
    }
    let ratio = ((content - max) / content).clamp(0.08, 1.);
    let width = (ratio * track).clamp(32_f32.min(track * 0.75), track);
    let travel = track - width;
    Some(((offset / max).clamp(0., 1.) * travel, width, travel))
}

pub(super) fn track_click_offset(local_y: f32, thumb_h: f32, travel: f32, max_y: f32) -> f32 {
    if travel <= 0.5 {
        return 0.;
    }
    let top = (local_y - VSCROLL_PAD_Y - thumb_h * 0.5).clamp(0., travel);
    (top / travel) * max_y
}

pub(super) fn thumb_rgba(hovered: bool, dragging: bool) -> u32 {
    let alpha = if dragging {
        0xe6
    } else if hovered {
        0xb8
    } else {
        0x88
    };
    (theme().scrollbar_thumb_rgba & 0xFFFF_FF00) | alpha
}

pub(super) fn read_vscroll_metrics(
    scroll: &UniformListScrollHandle,
    track_h: f32,
) -> (f32, f32, f32, f32) {
    let state = scroll.0.borrow();
    let max_y = f32::from(state.base_handle.max_offset().y).max(0.0);
    let viewport_h = state
        .last_item_size
        .map_or(track_h, |s| f32::from(s.item.height))
        .max(1.0);
    let content_h = state
        .last_item_size
        .map_or(viewport_h + max_y, |s| f32::from(s.contents.height))
        .max(viewport_h);
    let scroll_y = (-f32::from(state.base_handle.offset().y)).clamp(0.0, max_y);
    (scroll_y, max_y, viewport_h, content_h)
}

pub(super) trait VerticalScroll: Clone + 'static {
    /// Positive scroll distance, limit, viewport height and content height.
    fn metrics(&self, track_height: f32) -> (f32, f32, f32, f32);
    fn apply_y(&self, y: f32, cx: &mut App) -> bool;
    fn set_dragging(&self, _dragging: bool) {}
}

impl VerticalScroll for UniformListScrollHandle {
    fn metrics(&self, track_height: f32) -> (f32, f32, f32, f32) {
        read_vscroll_metrics(self, track_height)
    }

    fn apply_y(&self, y: f32, _: &mut App) -> bool {
        ListScrollbar::apply_scroll_y(self, y)
    }
}

impl VerticalScroll for ScrollHandle {
    fn metrics(&self, _: f32) -> (f32, f32, f32, f32) {
        let max = f32::from(self.max_offset().y).max(0.);
        let y = (-f32::from(self.offset().y)).clamp(0., max);
        let height = f32::from(self.bounds().size.height);
        (y, max, height, height + max)
    }

    fn apply_y(&self, y: f32, _: &mut App) -> bool {
        let offset = self.offset();
        let target = -px(y.clamp(0., f32::from(self.max_offset().y).max(0.)));
        if (target - offset.y).abs() <= px(0.1) {
            return false;
        }
        self.set_offset(point(offset.x, target));
        true
    }
}

impl VerticalScroll for gpui::ListState {
    fn metrics(&self, _: f32) -> (f32, f32, f32, f32) {
        let max = f32::from(self.max_offset_for_scrollbar().y).max(0.);
        let y = (-f32::from(self.scroll_px_offset_for_scrollbar().y)).clamp(0., max);
        let height = f32::from(self.viewport_bounds().size.height);
        (y, max, height, height + max)
    }

    fn set_dragging(&self, dragging: bool) {
        if dragging {
            self.scrollbar_drag_started();
        } else {
            self.scrollbar_drag_ended();
        }
    }

    fn apply_y(&self, y: f32, _: &mut App) -> bool {
        let (current, max, ..) = self.metrics(0.);
        let target = y.clamp(0., max);
        if max <= 0.5 {
            return false;
        }
        // The live document may grow beyond the frozen drag range as blocks are measured.
        if target >= max && self.is_scrollbar_dragging() {
            self.scroll_to_end();
        } else if (target - current).abs() <= 0.1 {
            return false;
        } else {
            self.set_offset_from_scrollbar(point(px(0.), px(-target)));
        }
        true
    }
}

#[derive(Default)]
struct ListScrollbarState {
    track_bounds: Option<Bounds<Pixels>>,
    hovered: bool,
    /// `(origin_mouse_y, start_scroll_y, travel)` while dragging the vertical scrollbar thumb.
    drag: Option<(f32, f32, f32)>,
}

/// Drag and hover state belongs to one list and survives redraws.
#[derive(Clone, Default)]
pub(super) struct ListScrollbar(Rc<RefCell<ListScrollbarState>>);

impl ListScrollbar {
    fn set_track_bounds(&self, bounds: Bounds<Pixels>) {
        self.0.borrow_mut().track_bounds = Some(bounds);
    }

    fn hovered(&self) -> bool {
        self.0.borrow().hovered
    }

    fn set_hovered(&self, hovered: bool) -> bool {
        let mut s = self.0.borrow_mut();
        if s.hovered != hovered {
            s.hovered = hovered;
            true
        } else {
            false
        }
    }

    fn is_dragging(&self) -> bool {
        self.0.borrow().drag.is_some()
    }

    pub(super) fn apply_scroll_y(scroll: &UniformListScrollHandle, next_y: f32) -> bool {
        let mut state = scroll.0.borrow_mut();
        let max_y = f32::from(state.base_handle.max_offset().y).max(0.0);
        if max_y <= 0.5 {
            return false;
        }
        let cur = state.base_handle.offset();
        let cur_y = (-f32::from(cur.y)).clamp(0.0, max_y);
        let target_y = next_y.clamp(0.0, max_y);
        // 清除延时滚动请求，防止列表重排时覆盖当前拖拽偏移。
        state.deferred_scroll_to_item = None;
        if (target_y - cur_y).abs() <= 0.1 {
            return false;
        }
        state.base_handle.set_offset(point(cur.x, px(-target_y)));
        true
    }

    fn begin_drag(
        &self,
        scroll: &impl VerticalScroll,
        mouse_y: f32,
        snap: &impl Fn(f32) -> Option<f32>,
        cx: &mut App,
    ) -> bool {
        let Some(bounds) = self.0.borrow().track_bounds else {
            return false;
        };
        let track_top = f32::from(bounds.top());
        let track_h = f32::from(bounds.size.height).max(1.0);
        let (scroll_y, max_y, viewport_h, content_h) = scroll.metrics(track_h);
        let Some((thumb_offset_y, thumb_h, travel)) =
            compute_vscroll_thumb_geometry(scroll_y, max_y, viewport_h, track_h)
        else {
            return false;
        };

        scroll.set_dragging(true);
        let thumb_top = track_top + thumb_offset_y;
        let thumb_bottom = thumb_top + thumb_h;
        if mouse_y >= thumb_top - 1.0 && mouse_y <= thumb_bottom + 1.0 {
            self.0.borrow_mut().drag = Some((mouse_y, scroll_y, travel.max(1.0)));
            return true;
        }

        // A track click centers the thumb, unless a decorated track
        // supplies a nearby target (e.g. the start of a diff hunk).
        let rel = ((mouse_y - track_top) / track_h).clamp(0.0, 1.0);
        let desired_y = if let Some(position) = snap(rel) {
            (position * content_h - viewport_h * 0.5).clamp(0.0, max_y)
        } else {
            track_click_offset(mouse_y - track_top, thumb_h, travel, max_y)
        };

        scroll.apply_y(desired_y, cx);
        self.0.borrow_mut().drag = Some((mouse_y, desired_y, travel.max(1.0)));
        true
    }

    fn update_drag(&self, scroll: &impl VerticalScroll, mouse_y: f32, cx: &mut App) -> bool {
        let Some((origin_y, start_y, travel)) = self.0.borrow().drag else {
            return false;
        };
        let Some(bounds) = self.0.borrow().track_bounds else {
            return false;
        };
        let (_, max_y, _, _) = scroll.metrics(f32::from(bounds.size.height));
        if max_y <= 0.5 || travel <= 0.5 {
            return false;
        }
        let next_y = start_y + ((mouse_y - origin_y) / travel) * max_y;
        scroll.apply_y(next_y, cx)
    }

    fn end_drag(&self, scroll: &impl VerticalScroll) -> bool {
        if self.0.borrow_mut().drag.take().is_some() {
            scroll.set_dragging(false);
            return true;
        }
        false
    }

    pub(super) fn render(
        &self,
        track: Stateful<Div>,
        scroll: impl VerticalScroll,
        decorate: impl FnOnce(Bounds<Pixels>, &mut Window) + 'static,
        snap: impl Fn(f32) -> Option<f32> + 'static,
    ) -> Stateful<Div> {
        let prepaint_vscroll = self.clone();
        let paint_vscroll = self.clone();
        let paint_scroll = scroll.clone();
        let down_vscroll = self.clone();
        let down_scroll = scroll.clone();
        track
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, _, _| {
                        prepaint_vscroll.set_track_bounds(bounds);
                    },
                    move |bounds, _, window, _| {
                        decorate(bounds, window);
                        let track_h = f32::from(bounds.size.height);
                        let (scroll_y, max_y, viewport_h, _) = paint_scroll.metrics(track_h);
                        if let Some((thumb_offset_y, thumb_h, _)) =
                            compute_vscroll_thumb_geometry(scroll_y, max_y, viewport_h, track_h)
                        {
                            let dragging = paint_vscroll.is_dragging();
                            let hovered = paint_vscroll.hovered();
                            let width = f32::from(bounds.size.width);
                            let thumb_w = (width - 6.).clamp(6., 8.).min(width);
                            let thumb_x = f32::from(bounds.left())
                                + (f32::from(bounds.size.width) - thumb_w) * 0.5;
                            window.paint_quad(
                                fill(
                                    Bounds::new(
                                        point(px(thumb_x), bounds.top() + px(thumb_offset_y)),
                                        size(px(thumb_w), px(thumb_h)),
                                    ),
                                    rgba(thumb_rgba(hovered, dragging)),
                                )
                                .corner_radii(gpui::Corners::all(px(thumb_w * 0.5))),
                            );
                        } else {
                            paint_vscroll.end_drag(&paint_scroll);
                            paint_vscroll.set_hovered(false);
                            return;
                        }

                        // Continue dragging and catch releases outside the narrow track.
                        let move_vscroll = paint_vscroll.clone();
                        let move_scroll = paint_scroll.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble {
                                return;
                            }
                            if move_vscroll.is_dragging() {
                                if event.pressed_button != Some(MouseButton::Left) {
                                    if move_vscroll.end_drag(&move_scroll) {
                                        window.refresh();
                                    }
                                    return;
                                }
                                if move_vscroll.update_drag(
                                    &move_scroll,
                                    f32::from(event.position.y),
                                    cx,
                                ) {
                                    window.refresh();
                                }
                                cx.stop_propagation();
                            } else {
                                let inside = bounds.contains(&event.position);
                                if move_vscroll.set_hovered(inside) {
                                    window.refresh();
                                }
                            }
                        });

                        let up_vscroll = paint_vscroll.clone();
                        let up_scroll = paint_scroll.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && up_vscroll.end_drag(&up_scroll)
                            {
                                window.refresh();
                            }
                        });
                    },
                )
                .size_full(),
            )
            .on_scroll(move |event, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height()).y;
                let (offset, ..) = scroll.metrics(0.);
                if scroll.apply_y(offset - f32::from(delta), cx) {
                    window.refresh();
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                if down_vscroll.begin_drag(&down_scroll, f32::from(event.position.y), &snap, cx) {
                    window.prevent_default();
                    window.refresh();
                }
                cx.stop_propagation();
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbs_stay_inside_short_tracks_even_at_the_end() {
        for len in [0., 1., 4., 5., 8., 8.5, 12., 24., 31., 32., 42., 1000.] {
            for max in [0., 1., 10_000.] {
                for offset in [-1., 0., max / 2., max, max + 1.] {
                    let horizontal = horizontal_thumb(offset, max, len + max, len);
                    let vertical = compute_vscroll_thumb_geometry(offset, max, len, len);
                    assert_eq!(horizontal.is_some(), max > 0. && len > 4.);
                    assert_eq!(vertical.is_some(), max > 0. && len > 8.);
                    for (start, size, travel) in [horizontal, vertical].into_iter().flatten() {
                        assert!(start >= 0. && size > 0. && travel >= 0.);
                        assert!(start + size <= len + 0.001);
                    }
                }
            }
        }
    }

    #[test]
    fn page_step_tracks_panel_height_and_row_scaling() {
        for (height, row, expected) in [
            (0., 18., 1),
            (12., 18., 1),
            (119., 20., 4),
            (200., 20., 9),
            (200., 40., 4),
            (400., 40., 9),
        ] {
            assert_eq!(page_rows(height, row, true), expected);
            assert_eq!(page_rows(height, row, false), -expected);
        }
    }

    #[test]
    fn track_click_centers_the_thumb_and_reaches_both_ends() {
        for max_y in [1200., 4_199_446.] {
            let (_, thumb, travel) = compute_vscroll_thumb_geometry(0., max_y, 400., 404.).unwrap();
            assert_eq!(track_click_offset(0., thumb, travel, max_y), 0.);
            assert_eq!(track_click_offset(202., thumb, travel, max_y), max_y / 2.);
            assert_eq!(track_click_offset(404., thumb, travel, max_y), max_y);
        }
    }

    #[test]
    fn thumb_tracks_the_viewport_and_stays_grabbable_for_large_lists() {
        // 不可滚动时不绘制滑块。
        assert_eq!(compute_vscroll_thumb_geometry(0.0, 0.0, 400.0, 400.0), None);

        // 标准比例、顶底边界与行程映射。
        let (top_y, thumb_h, travel) =
            compute_vscroll_thumb_geometry(0.0, 1200.0, 400.0, 404.0).unwrap();
        assert!((top_y - VSCROLL_PAD_Y).abs() < 1e-3);
        assert!((thumb_h - 100.0).abs() < 1e-3);
        assert!((travel - 300.0).abs() < 1e-3);

        let (bot_y, bot_h, _) =
            compute_vscroll_thumb_geometry(1200.0, 1200.0, 400.0, 404.0).unwrap();
        assert!((bot_h - 100.0).abs() < 1e-3);
        assert!((bot_y - (404.0 - VSCROLL_PAD_Y - 100.0)).abs() < 1e-3);

        // 超大文件强制保留最小可抓握高度。
        let (_, min_h, _) = compute_vscroll_thumb_geometry(0.0, 500_000.0, 800.0, 800.0).unwrap();
        assert!((min_h - VSCROLL_MIN_THUMB).abs() < 1e-3);
    }
}
