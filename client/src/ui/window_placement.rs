use std::cell::Cell;
use std::rc::Rc;

use githalo::window_placement::{WindowKind, WindowMode, WindowPlacement};
use gpui::{App, Bounds, Context, DisplayId, Pixels, Size, WeakEntity, Window, WindowBounds};
use gpui::{point, px, size};

use super::DesktopView;

pub(crate) fn restore(
    placement: Option<&WindowPlacement>,
    default_size: Size<Pixels>,
    cx: &App,
) -> (WindowBounds, Option<DisplayId>) {
    let Some(placement) = placement else {
        return (WindowBounds::centered(None, default_size, cx), None);
    };
    let requested = Bounds::new(
        point(px(placement.x as f32), px(placement.y as f32)),
        size(px(placement.width as f32), px(placement.height as f32)),
    );
    let displays = cx.displays();
    let target = placement
        .display
        .and_then(|saved| {
            displays
                .iter()
                .find(|display| display.uuid().is_ok_and(|uuid| uuid.as_u128() == saved))
        })
        .or_else(|| {
            displays
                .iter()
                .find(|display| display.bounds().contains(&requested.center()))
        })
        .cloned()
        .or_else(|| cx.primary_display());
    let Some(target) = target else {
        return (WindowBounds::centered(None, default_size, cx), None);
    };

    let visible = target.visible_bounds();
    let intersection = visible.intersect(&requested);
    let bounds = if intersection.size.width >= requested.size.width.min(px(96.))
        && intersection.size.height >= requested.size.height.min(px(64.))
        && requested.top() >= visible.top() - px(16.)
        && requested.size.width <= visible.size.width * 4.
        && requested.size.height <= visible.size.height * 4.
    {
        requested
    } else {
        Bounds::centered_at(visible.center(), requested.size.min(&visible.size))
    };
    let bounds = match placement.mode {
        WindowMode::Windowed => WindowBounds::Windowed(bounds),
        WindowMode::Maximized => WindowBounds::Maximized(bounds),
        WindowMode::Fullscreen => WindowBounds::Fullscreen(bounds),
    };
    (bounds, Some(target.id()))
}

pub(super) fn observe<T: 'static>(
    kind: WindowKind,
    owner: WeakEntity<DesktopView>,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let current_display = Rc::new(Cell::new(display_uuid(window, cx)));
    record(kind, current_display.get(), &owner, window, cx);
    cx.observe_window_display(window, {
        let current_display = current_display.clone();
        let owner = owner.clone();
        move |_, window, cx| {
            current_display.set(display_uuid(window, cx));
            record(kind, current_display.get(), &owner, window, cx);
        }
    })
    .detach();
    cx.observe_window_bounds(window, move |_, window, cx| {
        record(kind, current_display.get(), &owner, window, cx);
    })
    .detach();
}

fn display_uuid(window: &Window, cx: &App) -> Option<u128> {
    Some(window.display(cx)?.uuid().ok()?.as_u128())
}

fn record(
    kind: WindowKind,
    display: Option<u128>,
    owner: &WeakEntity<DesktopView>,
    window: &Window,
    cx: &mut App,
) {
    let bounds = window.window_bounds();
    let mode = match bounds {
        WindowBounds::Windowed(_) => WindowMode::Windowed,
        WindowBounds::Maximized(_) => WindowMode::Maximized,
        WindowBounds::Fullscreen(_) => WindowMode::Fullscreen,
    };
    let bounds = bounds.get_bounds();
    if bounds.size.width < px(1.) || bounds.size.height < px(1.) {
        return;
    }
    let placement = WindowPlacement {
        mode,
        display,
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round() as u32,
        height: f32::from(bounds.size.height).round() as u32,
    };
    let owner = owner.clone();
    cx.defer(move |cx| {
        let _ = owner.update(cx, |view, cx| {
            view.record_window_placement(kind, placement, cx)
        });
    });
}
