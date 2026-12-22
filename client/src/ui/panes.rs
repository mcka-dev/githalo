//! Window-local pane sizes. Store only completed gestures, and only the changed key.
use super::*;
use gpui::{KeyDownEvent, MouseDownEvent, MouseMoveEvent, Stateful, WeakEntity, relative};
use std::cell::Cell;

#[cfg(all(test, windows))]
mod native;
#[cfg(test)]
mod tests;

pub(super) struct Layout<V: 'static = DesktopView> {
    pub(super) sizes: BTreeMap<String, u16>,
    drag: Option<Drag>,
    write: Option<Setter<V>>,
}

// Existing settings may use pixels or per-mille. Keep their persisted representation.
type Setter<V> = fn(&mut V, Option<u16>, &mut Context<V>);

impl<V> Default for Layout<V> {
    fn default() -> Self {
        Self {
            sizes: BTreeMap::new(),
            drag: None,
            write: None,
        }
    }
}
pub(super) trait Host: Sized + 'static {
    fn layout(&mut self) -> &mut Layout<Self>;
    fn save_split(&mut self, id: &'static str, cx: &mut Context<Self>);
}

impl Host for DesktopView {
    fn layout(&mut self) -> &mut Layout {
        &mut self.panes
    }
    fn save_split(&mut self, id: &'static str, _: &mut Context<Self>) {
        if id == "files-sidebar" {
            self.files_sidebar_width = None;
        }
        self.save_preferences();
    }
}

impl<V: 'static> Layout<V> {
    pub(super) fn cancel_if(&mut self, id: &str) {
        if self.drag.is_some_and(|drag| drag.id == id) {
            self.drag = None;
            self.write = None;
        }
    }
    #[cfg(all(test, windows))]
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub(super) fn new(sizes: BTreeMap<String, u16>) -> Self {
        Self {
            sizes,
            ..Default::default()
        }
    }

    pub(super) fn detached(owner: &WeakEntity<DesktopView>, cx: &App) -> Self {
        owner
            .upgrade()
            .map(|v| Self::new(v.read(cx).panes.sizes.clone()))
            .unwrap_or_default()
    }

    pub(super) fn save_to(&self, owner: &WeakEntity<DesktopView>, id: &'static str, cx: &mut App) {
        let _ = owner.update(cx, |v, _| {
            if v.panes.set(id, self.sizes.get(id).copied()) {
                v.save_preferences();
            }
        });
    }

    fn set(&mut self, id: &'static str, value: Option<u16>) -> bool {
        if self.sizes.get(id).copied() == value {
            return false;
        }
        if let Some(value) = value {
            self.sizes.insert(id.to_owned(), value);
        } else {
            self.sizes.remove(id);
        }
        true
    }

    fn fraction(&self, id: &str) -> Option<f32> {
        let value = match self.drag {
            Some(drag) if drag.id == id => drag.pending,
            _ => self.sizes.get(id).copied(),
        };
        value.map(|v| f32::from(v) / 1000.)
    }

    pub(super) fn column(
        &self,
        id: &'static str,
        total: Pixels,
        default: Pixels,
        min: Pixels,
        reserve: Pixels,
    ) -> Column {
        let range = Range::new(total, min, reserve);
        let width = self.fraction(id).map_or(default, |f| total * f);
        Column {
            id,
            width: range.clamp(width),
            range,
        }
    }

    // Constrain the two outer columns together, leaving the center flexible.
    pub(super) fn columns(
        &self,
        total: Pixels,
        left: (&'static str, f32, Pixels),
        right: (&'static str, f32, Pixels),
        center_min: Pixels,
    ) -> (Column, Column) {
        let available = (total - SPLITTER_THICKNESS * 2.).max(px(0.));
        let scale = (available / (left.2 + right.2 + center_min)).min(1.);
        let middle = center_min * scale;
        let mut a = self.column(
            left.0,
            total,
            available * left.1,
            left.2 * scale,
            SPLITTER_THICKNESS + middle + right.2 * scale,
        );
        let b = self.column(
            right.0,
            total,
            available * right.1,
            right.2 * scale,
            SPLITTER_THICKNESS + middle + a.width,
        );
        a.range.max = (available - middle - b.width).max(a.range.min);
        (a, b)
    }

    /// The actual row height excludes toolbars and any outer splitters.
    pub(super) fn rows(
        &self,
        id: &'static str,
        label: &'static str,
        default: impl Into<gpui::DefiniteLength>,
        first: impl IntoElement,
        second: impl IntoElement,
        cx: &mut Context<V>,
    ) -> Div
    where
        V: Host,
    {
        let measured = Rc::new(Cell::new(None));
        let geometry = measured.clone();
        let size = self
            .fraction(id)
            .map(relative)
            .unwrap_or_else(|| default.into());
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .on_children_prepainted(move |bounds, window, _| {
                if let [top, _, bottom] = bounds.as_slice() {
                    let total = bottom.bottom() - top.top();
                    let range = Range::rows(total, window.rem_size());
                    measured.set(Some((top.size.height, range)));
                }
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h(size)
                    .min_h(rems(ROW_MIN_REMS))
                    .flex_shrink_1()
                    .overflow_hidden()
                    .child(first),
            )
            .child(handle(
                id,
                label,
                Edge::Bottom,
                move || geometry.get(),
                None,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(rems(ROW_RESERVE_REMS))
                    .overflow_hidden()
                    .child(second),
            )
    }
}

const ROW_MIN_REMS: f32 = 2.5;
const ROW_RESERVE_REMS: f32 = 4.;

#[derive(Clone, Copy)]
pub(super) struct Range {
    units_per_pixel: f32,
    min: Pixels,
    max: Pixels,
}

impl Range {
    fn new(total: Pixels, min: Pixels, reserve: Pixels) -> Self {
        let usable = (total - SPLITTER_THICKNESS).max(px(0.));
        let min = min.min(usable * 0.5);
        Self::fraction(total, min, (usable - reserve).max(min))
    }

    fn rows(total: Pixels, rem: Pixels) -> Self {
        Self::new(total, rem * ROW_MIN_REMS, rem * ROW_RESERVE_REMS)
    }

    pub(super) fn fraction(total: Pixels, min: Pixels, max: Pixels) -> Self {
        Self {
            units_per_pixel: 1000. / f32::from(total).max(1.),
            min,
            max: max.max(min),
        }
    }

    pub(super) fn pixels(min: Pixels, max: Pixels) -> Self {
        Self {
            units_per_pixel: 1.,
            min,
            max: max.max(min),
        }
    }

    pub(super) fn scaled(min: Pixels, max: Pixels, scale: f32) -> Self {
        Self {
            units_per_pixel: 1. / scale,
            ..Self::pixels(min, max)
        }
    }
    pub(super) fn clamp(self, size: Pixels) -> Pixels {
        size.clamp(self.min, self.max)
    }
    pub(super) fn value(self, size: Pixels) -> u16 {
        ((f32::from(self.clamp(size)) * self.units_per_pixel).round() as u16).max(1)
    }
}

/// Measure the dock after toolbars and outer splits have consumed their space.
#[derive(Clone, Copy)]
pub(super) struct BottomDock {
    pub min_top: Pixels,
    pub min: Pixels,
    pub max: Pixels,
    pub cap: f32,
}

impl BottomDock {
    fn limits(self, total: Pixels) -> Range {
        let max = (total - self.min_top - SPLITTER_THICKNESS)
            .min(total * self.cap)
            .min(self.max)
            .max(px(0.));
        Range::pixels(self.min.min(max), max)
    }

    pub(super) fn render(
        self,
        id: &'static str,
        label: &'static str,
        height: Pixels,
        content: (impl IntoElement, impl IntoElement),
        write: Setter<DesktopView>,
        cx: &Context<DesktopView>,
    ) -> Div {
        let geometry = Rc::new(Cell::new(None));
        let measured = geometry.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_children_prepainted(move |bounds, _, _| {
                if let [top, _, bottom] = bounds.as_slice() {
                    let limits = self.limits(bottom.bottom() - top.top());
                    measured.set(Some((bottom.size.height, limits)));
                }
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(self.min_top)
                    .overflow_hidden()
                    .child(content.0),
            )
            .child(bound(
                id,
                label,
                Edge::Top,
                move || geometry.get(),
                Some(pixels(height)),
                write,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h(height.clamp(self.min, self.max))
                    .max_h(relative(self.cap))
                    .min_h_0()
                    .flex_shrink_1()
                    .overflow_hidden()
                    .child(content.1),
            )
    }
}

#[derive(Clone, Copy)]
pub(super) struct Column {
    id: &'static str,
    pub(super) width: Pixels,
    range: Range,
}

impl Column {
    pub(super) fn after<V: Host>(self, label: &'static str, cx: &mut Context<V>) -> Stateful<Div> {
        handle(
            self.id,
            label,
            Edge::Right,
            move || Some((self.width, self.range)),
            None,
            cx,
        )
    }
    pub(super) fn before<V: Host>(self, label: &'static str, cx: &mut Context<V>) -> Stateful<Div> {
        handle(
            self.id,
            label,
            Edge::Left,
            move || Some((self.width, self.range)),
            None,
            cx,
        )
    }
}

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Left,
    Right,
    Bottom,
    Top,
}

impl Edge {
    fn coordinate(self, point: Point<Pixels>) -> Pixels {
        match self {
            Self::Bottom | Self::Top => point.y,
            _ => point.x,
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    id: &'static str,
    edge: Edge,
    origin: Pixels,
    start: Pixels,
    range: Range,
    original: Option<u16>,
    pending: Option<u16>,
}

impl Drag {
    fn value(self, delta: Pixels) -> Option<u16> {
        let size = self.range.clamp(match self.edge {
            Edge::Left | Edge::Top => self.start - delta,
            _ => self.start + delta,
        });
        if delta == px(0.)
            || (size - self.start).abs() < px(0.5)
            || self.range.min >= self.range.max
        {
            return self.original;
        }
        Some(self.range.value(size))
    }
}

pub(super) fn bound(
    id: &'static str,
    label: &'static str,
    edge: Edge,
    geometry: impl Fn() -> Option<(Pixels, Range)> + Clone + 'static,
    original: Option<u16>,
    write: Setter<DesktopView>,
    cx: &Context<DesktopView>,
) -> Stateful<Div> {
    handle(id, label, edge, geometry, Some((original, write)), cx)
}

pub(super) fn pixels(value: Pixels) -> u16 {
    f32::from(value).round() as u16
}

fn handle<V: Host>(
    id: &'static str,
    label: &'static str,
    edge: Edge,
    geometry: impl Fn() -> Option<(Pixels, Range)> + Clone + 'static,
    binding: Option<(Option<u16>, Setter<V>)>,
    cx: &Context<V>,
) -> Stateful<Div> {
    let bar = match edge {
        Edge::Bottom | Edge::Top => horizontal_splitter(id, label),
        _ => vertical_splitter(id, label),
    };
    #[cfg(all(test, windows))]
    let bar = crate::ui::repo_tabs::native_test::track(bar);
    let begin = move |view: &mut V, origin| {
        let (start, range) = geometry()?;
        let original = binding.map_or_else(|| view.layout().sizes.get(id).copied(), |(v, _)| v);
        Some(Drag {
            id,
            edge,
            start,
            range,
            origin,
            original,
            pending: original,
        })
    };
    let mouse = begin.clone();
    let write = binding.map(|(_, setter)| setter);
    bar.tooltip(tooltip(tr!(LOG_DRAG_RESIZE_DOUBLE_CLICK_RESET).to_owned()))
        .tab_index(0)
        .focus_visible(|s| s.bg(rgb(theme().brand)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                // Leave bubbling enabled so GPUI transfers keyboard focus to the grip.
                if event.click_count >= 2 {
                    view.layout().drag = None;
                    view.layout().write = None;
                    commit(view, id, None, write, cx);
                } else if let Some(drag) = mouse(view, edge.coordinate(event.position)) {
                    view.layout().drag = Some(drag);
                    view.layout().write = write;
                }
            }),
        )
        .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
            if event.keystroke.modifiers != Default::default() || view.layout().drag.is_some() {
                return;
            }
            let delta = match (edge, event.keystroke.key.as_str()) {
                (Edge::Bottom | Edge::Top, "up") | (Edge::Left | Edge::Right, "left") => -8.,
                (Edge::Bottom | Edge::Top, "down") | (Edge::Left | Edge::Right, "right") => 8.,
                (_, "home") => 0.,
                _ => return,
            };
            cx.stop_propagation();
            if delta == 0. {
                commit(view, id, None, write, cx);
            } else if let Some(drag) = begin(view, px(0.)) {
                let value = drag.value(px(delta));
                if value != drag.original {
                    commit(view, id, value, write, cx);
                }
            }
        }))
}

fn commit<V: Host>(
    view: &mut V,
    id: &'static str,
    value: Option<u16>,
    write: Option<Setter<V>>,
    cx: &mut Context<V>,
) {
    if let Some(write) = write {
        write(view, value, cx);
    } else {
        view.layout().set(id, value);
    }
    view.save_split(id, cx);
    cx.notify();
}

fn move_to<V: Host>(view: &mut V, position: Point<Pixels>, cx: &mut Context<V>) {
    let layout = view.layout();
    let Some(drag) = &mut layout.drag else { return };
    let value = drag.value(drag.edge.coordinate(position) - drag.origin);
    if value != drag.pending {
        drag.pending = value;
        if let Some(write) = layout.write {
            write(view, value, cx);
        }
        cx.notify();
    }
}

fn finish<V: Host>(view: &mut V, cx: &mut Context<V>) {
    let layout = view.layout();
    let write = layout.write.take();
    if let Some(drag) = layout.drag.take()
        && drag.pending != drag.original
    {
        if write.is_none() {
            layout.set(drag.id, drag.pending);
        }
        view.save_split(drag.id, cx);
        cx.notify();
    }
}

pub(super) fn track<V: Host, E: InteractiveElement>(root: E, cx: &mut Context<V>) -> E {
    let release =
        |view: &mut V, event: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<V>| {
            move_to(view, event.position, cx);
            finish(view, cx);
        };
    root.on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
        if event.pressed_button == Some(MouseButton::Left) {
            move_to(view, event.position, cx);
        } else {
            finish(view, cx);
        }
    }))
    .on_mouse_up(MouseButton::Left, cx.listener(release))
    .on_mouse_up_out(MouseButton::Left, cx.listener(release))
}
