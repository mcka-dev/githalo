//! Navigation is scoped to the focused list. Text fields keep their editing keys.
use gpui::{
    App, Context, InteractiveElement, KeyBinding, ScrollStrategy, UniformListScrollHandle, Window,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Gesture {
    Single,
    Toggle,
    Range,
    AddRange,
    All,
}

impl Gesture {
    pub(super) fn click(shift: bool, toggle: bool) -> Self {
        match (shift, toggle) {
            (false, false) => Self::Single,
            (false, true) => Self::Toggle,
            (true, false) => Self::Range,
            (true, true) => Self::AddRange,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(no_json)]
pub(super) enum Move {
    Up,
    Down,
    First,
    Last,
    PageUp,
    PageDown,
    Left,
    Right,
    Open,
    Toggle,
}

pub(super) fn bindings() -> impl IntoIterator<Item = KeyBinding> {
    let rows = Some("(RowList || RowLines || RowArrows) && !TextField && !CodeEditor");
    let edges = Some("(RowList || RowEdges || RowLines) && !TextField && !CodeEditor");
    // Search fields opt into page navigation without giving up Home and End.
    let pages = Some("((RowList || RowEdges) && !TextField && !CodeEditor) || RowPages");
    let tree = Some("RowTree || WorkingFiles");
    [
        KeyBinding::new("up", Move::Up, rows),
        KeyBinding::new("down", Move::Down, rows),
        KeyBinding::new("home", Move::First, edges),
        KeyBinding::new("end", Move::Last, edges),
        KeyBinding::new("pageup", Move::PageUp, pages),
        KeyBinding::new("pagedown", Move::PageDown, pages),
        KeyBinding::new("left", Move::Left, tree),
        KeyBinding::new("space", Move::Toggle, Some("RowCheck")),
        KeyBinding::new("right", Move::Right, tree),
        KeyBinding::new("enter", Move::Open, Some("RowTree || RowOpen")),
    ]
}

pub(super) fn page(scroll: &UniformListScrollHandle) -> usize {
    let state = scroll.0.borrow();
    scroll_page(&state.base_handle)
}

pub(super) fn scroll_page(handle: &gpui::ScrollHandle) -> usize {
    let Some(row) = handle.bounds_for_item(0) else {
        return 1;
    };
    super::scrollbar::page_rows(
        handle.bounds().size.height.into(),
        row.size.height.into(),
        true,
    ) as usize
}

impl Move {
    pub(super) fn target(self, current: Option<usize>, count: usize, page: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let current = current.filter(|&i| i < count);
        Some(match self {
            Self::First => 0,
            Self::Last => last,
            Self::Up | Self::PageUp => current.map_or(last, |i| {
                i.saturating_sub(if self == Self::Up { 1 } else { page.max(1) })
            }),
            Self::Down | Self::PageDown => current.map_or(0, |i| {
                i.saturating_add(if self == Self::Down { 1 } else { page.max(1) })
                    .min(last)
            }),
            _ => current?,
        })
    }

    /// Page in visible rows, skipping headers. At an edge choose the last reachable item.
    pub(super) fn selectable(
        self,
        current: Option<usize>,
        count: usize,
        page: usize,
        valid: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let target = self.target(current, count, page)?;
        if matches!(self, Self::Open | Self::Toggle | Self::Left | Self::Right) {
            return valid(target).then_some(target);
        }
        let forward = matches!(self, Self::First | Self::Down | Self::PageDown);
        if forward {
            (target..count)
                .find(|&i| valid(i))
                .or_else(|| (0..target).rev().find(|&i| valid(i)))
        } else {
            (0..=target)
                .rev()
                .find(|&i| valid(i))
                .or_else(|| (target + 1..count).find(|&i| valid(i)))
        }
    }

    pub(super) fn scroll(self, scroll: &UniformListScrollHandle, window: &mut Window) {
        let handle = scroll.0.borrow().base_handle.clone();
        if let Some(target) = self.target(
            Some(handle.top_item()),
            handle.children_count(),
            scroll_page(&handle),
        ) {
            scroll.scroll_to_item_strict(target, ScrollStrategy::Top);
            window.refresh();
        }
    }

    pub(super) fn reveal(
        self,
        scroll: &UniformListScrollHandle,
        current: Option<usize>,
        count: usize,
    ) -> Option<usize> {
        let next = self.target(current, count, page(scroll))?;
        scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        Some(next)
    }
}

pub(super) trait RowKeys: InteractiveElement {
    fn row_keys<V: 'static>(
        self,
        scroll: &UniformListScrollHandle,
        current: Option<usize>,
        count: usize,
        cx: &Context<V>,
        select: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let scroll = scroll.clone();
        let cursor = std::cell::Cell::new(current);
        self.tab_index(0)
            .key_context("RowList")
            .on_action(cx.listener(move |view, key: &Move, window, cx| {
                if let Some(next) = key.reveal(&scroll, cursor.get(), count) {
                    if cursor.replace(Some(next)) != Some(next) {
                        select(view, next, window, cx);
                    }
                    cx.notify();
                }
            }))
    }

    fn check_keys<V: 'static>(
        self,
        scroll: &UniformListScrollHandle,
        current: Option<usize>,
        count: usize,
        cx: &Context<V>,
        select: impl Fn(&mut V, usize, bool, &mut Context<V>) + 'static,
    ) -> Self {
        let scroll = scroll.clone();
        let cursor = std::cell::Cell::new(current);
        self.tab_index(0)
            .key_context("RowList RowCheck")
            .on_action(cx.listener(move |view, key: &Move, _, cx| {
                if let Some(i) = key.reveal(&scroll, cursor.get(), count) {
                    cursor.set(Some(i));
                    select(view, i, *key == Move::Toggle, cx);
                    cx.notify();
                }
            }))
    }

    fn scroll_keys(self, scroll: &UniformListScrollHandle) -> Self {
        let scroll = scroll.clone();
        self.tab_index(0).key_context("RowList").on_action(
            move |key: &Move, window, _: &mut App| {
                key.scroll(&scroll, window);
            },
        )
    }
}
impl<T: InteractiveElement> RowKeys for T {}

/// Variable-height lists and read-only previews use GPUI's pixel offsets.
pub(super) trait ScrollKeys {
    fn keyboard_scroll(self) -> ScrollArea;
}

impl ScrollKeys for gpui::Stateful<gpui::Div> {
    fn keyboard_scroll(self) -> ScrollArea {
        ScrollArea(self)
    }
}

#[derive(gpui::IntoElement)]
pub(super) struct ScrollArea(gpui::Stateful<gpui::Div>);

impl gpui::RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl gpui::IntoElement {
        use super::scrollbar::Scrollable;
        use gpui::{Element, px};
        let id = Element::id(&self.0).expect("a scroll area has an element id");
        let state = window.with_element_namespace("keyboard-scroll", |w| {
            w.use_keyed_state(id, cx, |_, _| gpui::ScrollHandle::new())
        });
        let handle = state.read(cx).clone();
        self.0
            .tab_index(0)
            .track_scrollbar(&handle)
            .key_context("RowList")
            .on_action(move |key: &Move, window, _| {
                let mut offset = handle.offset();
                let max = handle.max_offset().y.max(px(0.));
                let line = window.rem_size() * 1.5;
                let page = (handle.bounds().size.height - line).max(line);
                offset.y = match key {
                    Move::First => px(0.),
                    Move::Last => -max,
                    Move::Up => offset.y + line,
                    Move::Down => offset.y - line,
                    Move::PageUp => offset.y + page,
                    Move::PageDown => offset.y - page,
                    _ => return,
                }
                .clamp(-max, px(0.));
                handle.set_offset(offset);
                window.refresh();
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_is_local_to_the_focused_list() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings().into_iter().collect());
        let resolve = |focus: &str, key: &'static str| {
            let context = KeyContext::parse(focus).unwrap();
            map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &[context])
                .0
                .iter()
                .find_map(|k| k.action().as_any().downcast_ref::<Move>().copied())
        };
        for (key, action) in [
            ("up", Move::Up),
            ("down", Move::Down),
            ("home", Move::First),
            ("end", Move::Last),
            ("pageup", Move::PageUp),
            ("pagedown", Move::PageDown),
        ] {
            assert_eq!(
                resolve("ProjectFileTree RowList RowTree", key),
                Some(action)
            );
            assert_eq!(resolve("TextField EditMenuTarget", key), None);
            assert_eq!(resolve("CodeEditor", key), None);
        }
        assert_eq!(resolve("RowList", "alt-pageup"), None);
        for (key, action) in [("left", Move::Left), ("right", Move::Right)] {
            assert_eq!(resolve("WorkingFiles RowEdges", key), Some(action));
            for focus in [
                "TextField",
                "CodeEditor",
                "WorkingDiff",
                "HistoryFiles RowEdges",
            ] {
                assert_eq!(resolve(focus, key), None);
            }
        }
        assert_eq!(resolve("WorkingFiles RowEdges", "enter"), None);
        assert_eq!(resolve("WorkingFiles RowEdges", "shift-left"), None);
        assert_eq!(resolve("RowList", "shift-down"), None);
        assert_eq!(resolve("HistoryFiles RowEdges", "down"), None);
        assert_eq!(resolve("RowPages", "home"), None);
        assert_eq!(resolve("RowList", "enter"), None);
        assert_eq!(resolve("RowList RowTree", "enter"), Some(Move::Open));
        assert_eq!(resolve("RowList RowCheck", "space"), Some(Move::Toggle));
    }

    #[test]
    fn nested_fields_keep_editing_keys_and_search_can_opt_into_paging() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(bindings().into_iter().collect());
        let bound = |parent: &str, field: &str, key: &'static str| {
            let contexts = [
                KeyContext::parse(parent).unwrap(),
                KeyContext::parse(field).unwrap(),
            ];
            !map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &contexts)
                .0
                .is_empty()
        };
        for key in ["up", "down", "home", "end", "pageup", "pagedown"] {
            assert!(!bound("RowList", "TextField multiline", key));
            assert!(!bound("RowList", "CodeEditor", key));
        }
        assert!(bound("ProjectSearch RowPages", "TextField", "pageup"));
        assert!(!bound("ProjectSearch RowPages", "TextField", "home"));
    }

    #[test]
    fn nested_results_take_precedence_over_the_search_dialog() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(
            crate::ui::main_bindings()
                .into_iter()
                .chain(bindings())
                .collect(),
        );
        let search = KeyContext::parse("CrossHistory RowPages").unwrap();
        let results = KeyContext::parse("RowList").unwrap();
        let down = [Keystroke::parse("down").unwrap()];
        let in_search = map
            .bindings_for_input(&down, std::slice::from_ref(&search))
            .0;
        assert!(
            in_search[0]
                .action()
                .as_any()
                .is::<crate::ui::PaletteDown>()
        );
        let in_results = map.bindings_for_input(&down, &[search, results]).0;
        assert_eq!(
            in_results[0].action().as_any().downcast_ref::<Move>(),
            Some(&Move::Down)
        );
    }

    #[test]
    fn edges_pages_and_stale_selection_are_bounded() {
        for key in [
            Move::Up,
            Move::Down,
            Move::First,
            Move::Last,
            Move::PageUp,
            Move::PageDown,
        ] {
            assert_eq!(key.target(None, 0, 5), None);
            assert_eq!(key.target(Some(0), 1, 5), Some(0));
        }
        assert_eq!(Move::Up.target(None, 10, 4), Some(9));
        assert_eq!(Move::Down.target(Some(99), 10, 4), Some(0));
        assert_eq!(Move::PageUp.target(Some(6), 10, 4), Some(2));
        assert_eq!(Move::PageDown.target(Some(6), 10, 4), Some(9));
        assert_eq!(Move::PageDown.target(Some(2), 10, 0), Some(3));
        assert_eq!(Move::Last.target(Some(3), 10, 0), Some(9));
    }

    #[test]
    fn activation_never_falls_back_to_another_row() {
        for key in [Move::Open, Move::Toggle] {
            assert_eq!(key.selectable(None, 3, 5, |_| true), None);
            assert_eq!(key.selectable(Some(4), 3, 5, |_| true), None);
            assert_eq!(key.selectable(Some(1), 3, 5, |i| i != 1), None);
            assert_eq!(key.selectable(Some(1), 3, 5, |i| i == 1), Some(1));
        }
    }

    #[test]
    fn skips_groups_and_clamps_to_selectable_items() {
        let row = |i| matches!(i, 1 | 3 | 6);
        assert_eq!(Move::First.selectable(None, 8, 3, row), Some(1));
        assert_eq!(Move::Last.selectable(None, 8, 3, row), Some(6));
        assert_eq!(Move::PageDown.selectable(Some(1), 8, 3, row), Some(6));
        assert_eq!(Move::Up.selectable(Some(3), 8, 3, row), Some(1));
        assert_eq!(Move::Down.selectable(Some(6), 8, 3, row), Some(6));
        assert_eq!(Move::Down.selectable(None, 8, 3, |_| false), None);
    }
}
