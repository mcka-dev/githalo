//! Keyboard navigation for the read-only Working Tree diff.
use super::DiffSelectionSide::{self as Side, SplitLeft, Unified};
use super::*;
use crate::ui::list_keys::Move;
use gpui::{KeyBinding, UniformListScrollHandle};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    Character(bool),
    Word(bool),
    LineEdge(bool),
    Paragraph(bool),
    Row(Move),
}

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
struct Navigate {
    motion: Motion,
    extend: bool,
}

pub(in crate::ui) fn bindings() -> impl IntoIterator<Item = KeyBinding> {
    use Motion::*;
    let context = Some("WorkingDiff");
    let mut keys = vec![KeyBinding::new("ctrl-insert", crate::ui::DiffCopy, context)];
    let mut bind = |key, shifted, motion| {
        for (key, extend) in [(key, false), (shifted, true)] {
            keys.push(KeyBinding::new(key, Navigate { motion, extend }, context));
        }
    };
    bind("left", "shift-left", Character(false));
    bind("right", "shift-right", Character(true));
    bind("up", "shift-up", Row(Move::Up));
    bind("down", "shift-down", Row(Move::Down));
    bind("home", "shift-home", LineEdge(false));
    bind("end", "shift-end", LineEdge(true));
    bind("pageup", "shift-pageup", Row(Move::PageUp));
    bind("pagedown", "shift-pagedown", Row(Move::PageDown));
    bind("ctrl-home", "shift-ctrl-home", Row(Move::First));
    bind("ctrl-end", "shift-ctrl-end", Row(Move::Last));
    bind("ctrl-up", "shift-ctrl-up", Paragraph(false));
    bind("ctrl-down", "shift-ctrl-down", Paragraph(true));
    if cfg!(target_os = "macos") {
        bind("alt-left", "shift-alt-left", Word(false));
        bind("alt-right", "shift-alt-right", Word(true));
        bind("cmd-left", "shift-cmd-left", LineEdge(false));
        bind("cmd-right", "shift-cmd-right", LineEdge(true));
        bind("cmd-up", "shift-cmd-up", Row(Move::First));
        bind("cmd-down", "shift-cmd-down", Row(Move::Last));
    } else {
        bind("ctrl-left", "shift-ctrl-left", Word(false));
        bind("ctrl-right", "shift-ctrl-right", Word(true));
    }
    keys
}

pub(super) fn pane(
    patch: &Rc<ParsedPatch>,
    focus: &gpui::FocusHandle,
    scroll: &UniformListScrollHandle,
    mode: DiffRulerMode,
) -> Div {
    let patch = patch.clone();
    let selection = patch.selection.clone();
    let scroll = scroll.clone();
    div()
        .track_focus(focus)
        .key_context("WorkingDiff ContextMenuTarget")
        .on_action(move |_: &crate::ui::Dismiss, window, cx| {
            if selection.has_selection() {
                let mut state = selection.0.borrow_mut();
                state.anchor = state.head;
                state.dragging = false;
                state.reveal_caret = true;
                window.refresh();
            } else {
                cx.propagate();
            }
        })
        .on_action(move |key: &Navigate, window, _| {
            let height = scroll.0.borrow().base_handle.bounds().size.height;
            let page =
                crate::ui::scrollbar::page_rows(height.into(), code_style::row_height_px(), true)
                    as usize;
            if let Some(row) = patch.navigate(mode, key, page) {
                if let Motion::Row(direction @ (Move::PageUp | Move::PageDown)) = key.motion {
                    scroll_diff_page(&scroll, direction == Move::PageDown, window);
                }
                scroll.scroll_to_item(row, ScrollStrategy::Nearest);
                window.refresh();
            }
        })
}

impl Side {
    pub(super) fn code_start(self, text: &str) -> usize {
        usize::from(self == Unified && text.starts_with(['+', '-', ' ']))
    }
}

fn step(text: &str, byte: usize, forward: bool, word: bool) -> usize {
    if !word {
        return if forward {
            text[byte..]
                .graphemes(true)
                .next()
                .map_or(byte, |g| byte + g.len())
        } else {
            text[..byte]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i)
        };
    }
    if forward {
        text[byte..]
            .split_word_bound_indices()
            .skip(1)
            .find(|(_, word)| !word.trim().is_empty())
            .map_or(text.len(), |(offset, _)| byte + offset)
    } else {
        text[..byte]
            .trim_end()
            .split_word_bound_indices()
            .next_back()
            .map_or(0, |(offset, _)| offset)
    }
}

impl ParsedPatch {
    pub(in crate::ui) fn move_to_change(&self, mode: DiffRulerMode, row: usize) {
        let row = if mode == DiffRulerMode::SplitVisible {
            let Some(&raw) = self.visible_split_rows.get(row) else {
                return;
            };
            raw
        } else {
            row
        };
        let side = if mode == DiffRulerMode::Unified {
            Unified
        } else {
            match self.split_rows.get(row) {
                Some(SplitDiffRow::Pair { left, right })
                    if right.kind == SplitCellKind::Empty
                        || (left.kind != SplitCellKind::Empty
                            && self.selection.active_side() == Some(SplitLeft)) =>
                {
                    SplitLeft
                }
                _ => Side::SplitRight,
            }
        };
        if let Some(text) = self.text_for_row(side, row) {
            let pos = DiffTextPos {
                row,
                byte: side.code_start(&text),
            };
            self.selection.set_range(side, pos, pos);
            self.selection.0.borrow_mut().reveal_caret = true;
        }
    }

    fn caret_origin(&self, mode: DiffRulerMode) -> Option<(Side, DiffTextPos)> {
        let state = self.selection.0.borrow();
        let same_mode = |side| (side == Unified) == (mode == DiffRulerMode::Unified);
        if let (Some(side), Some(head)) = (state.side, state.head)
            && same_mode(side)
        {
            return Some((side, head));
        }
        let bounds = state.list_bounds?;
        let row = state
            .visible_rows
            .iter()
            .filter(|r| same_mode(r.side) && r.pane_bounds.intersects(&bounds))
            .min_by_key(|r| (r.side == SplitLeft, r.row))?;
        let text = self.text_for_row(row.side, row.row)?;
        Some((
            row.side,
            DiffTextPos {
                row: row.row,
                byte: row.side.code_start(&text),
            },
        ))
    }

    fn navigate(&self, mode: DiffRulerMode, key: &Navigate, page: usize) -> Option<usize> {
        use Motion::*;
        let (side, mut head) = self.caret_origin(mode)?;
        let (anchor, goal) = {
            let state = self.selection.0.borrow();
            if state.side == Some(side) {
                (state.anchor.unwrap_or(head), state.goal_column)
            } else {
                (head, None)
            }
        };
        let row_count = if side == Unified {
            self.lines.len()
        } else {
            self.split_rows.len()
        };
        let target = |direction: Move| {
            direction.selectable(Some(head.row), row_count, page, |i| {
                self.text_for_row(side, i).is_some()
            })
        };
        let text = self.text_for_row(side, head.row)?;
        let start = side.code_start(&text);
        head.byte = clamp_char_boundary(&text, head.byte).max(start);
        let mut next_goal = None;
        match key.motion {
            Character(right) if !key.extend && anchor != head => {
                head = if right {
                    head.max(anchor)
                } else {
                    head.min(anchor)
                };
            }
            Character(right) | Word(right) => {
                if (right && head.byte == text.len()) || (!right && head.byte == start) {
                    let row = target(if right { Move::Down } else { Move::Up })?;
                    if row != head.row {
                        let next = self.text_for_row(side, row)?;
                        head = DiffTextPos {
                            row,
                            byte: if right {
                                side.code_start(&next)
                            } else {
                                next.len()
                            },
                        };
                    }
                } else {
                    head.byte = start
                        + step(
                            &text[start..],
                            head.byte - start,
                            right,
                            matches!(key.motion, Word(_)),
                        );
                }
            }
            LineEdge(end) => head.byte = if end { text.len() } else { start },
            Paragraph(forward) => {
                let row = if forward {
                    target(Move::Down)?
                } else if head.byte == start {
                    target(Move::Up)?
                } else {
                    head.row
                };
                let line = self.text_for_row(side, row)?;
                head.byte = if forward && row == head.row {
                    line.len()
                } else {
                    side.code_start(&line)
                };
                head.row = row;
            }
            Row(direction) => {
                let row = target(direction)?;
                let next = self.text_for_row(side, row)?;
                let first = side.code_start(&next);
                let byte = match direction {
                    Move::First => first,
                    Move::Last => next.len(),
                    _ => {
                        let col =
                            goal.unwrap_or_else(|| text[start..head.byte].graphemes(true).count());
                        next_goal = Some(col);
                        next[first..]
                            .grapheme_indices(true)
                            .nth(col)
                            .map_or(next.len(), |(i, _)| first + i)
                    }
                };
                head = DiffTextPos { row, byte };
            }
        }
        self.selection
            .set_range(side, if key.extend { anchor } else { head }, head);
        let mut state = self.selection.0.borrow_mut();
        state.goal_column = next_goal;
        state.reveal_caret = true;
        Some(if mode == DiffRulerMode::SplitVisible {
            self.visible_split_rows.binary_search(&head.row).ok()?
        } else {
            head.row
        })
    }

    pub(super) fn paint_caret(
        &self,
        mode: DiffRulerMode,
        scroll: &UniformListScrollHandle,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let Some((side, head)) = self.caret_origin(mode) else {
            return;
        };
        let mut state = self.selection.0.borrow_mut();
        if state.side != Some(side) || state.head.is_none() {
            state.side = Some(side);
            state.anchor = Some(head);
            state.head = Some(head);
            state.goal_column = None;
        }
        let Some(row) = state
            .visible_rows
            .iter()
            .find(|r| r.side == side && r.row == head.row)
        else {
            return;
        };
        let pane = row.pane_bounds;
        let x = row
            .layout
            .as_ref()
            .and_then(|l| l.position_for_index(head.byte))
            .map_or_else(|| pane.left() + px(10. - self.h_scroll.offset()), |p| p.x);
        let clip = if side == Unified { bounds } else { pane };
        if std::mem::take(&mut state.reveal_caret) {
            let delta = x - x.clamp(
                clip.left() + px(4.),
                (clip.right() - px(6.)).max(clip.left() + px(4.)),
            );
            if delta != px(0.) {
                if side == Unified {
                    let handle = &scroll.0.borrow().base_handle;
                    let mut pos = handle.offset();
                    pos.x = (pos.x - delta).clamp(-handle.max_offset().x, px(0.));
                    handle.set_offset(pos);
                } else {
                    self.h_scroll.scroll_by(delta.into());
                }
                window.request_animation_frame();
            }
        }
        if window.is_window_active() && x >= clip.left() && x < clip.right() {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_quad(fill(
                    Bounds::new(point(x, pane.top()), size(px(1.5), pane.size.height)),
                    rgb(theme().link),
                ));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Motion::*;
    use Side::SplitRight;

    fn press(
        patch: &ParsedPatch,
        mode: DiffRulerMode,
        motion: Motion,
        extend: bool,
    ) -> (usize, DiffTextPos) {
        let visible = patch
            .navigate(mode, &Navigate { motion, extend }, 3)
            .unwrap();
        (visible, patch.selection.0.borrow().head.unwrap())
    }

    #[test]
    fn split_caret_skips_spacers_and_restores_column_across_short_lines() {
        let patch = ParsedPatch::new("@@ -1,3 +1,5 @@\n начало\n+only right\n+ещe\n x\n строка\n");
        let mode = DiffRulerMode::SplitVisible;
        let start = DiffTextPos {
            row: patch.visible_split_rows[0],
            byte: "нач".len(),
        };
        patch
            .selection
            .apply_mouse_down(&patch, SplitLeft, start, 1, false);
        let (row, short) = press(&patch, mode, Row(Move::Down), true);
        assert_eq!((row, short.byte), (3, 1));
        let (row, long) = press(&patch, mode, Row(Move::Down), true);
        assert_eq!((row, long.byte), (4, "стр".len()));
        assert_eq!(patch.selected_text().as_deref(), Some("ало\nx\nстр"));
        assert_eq!(press(&patch, mode, Character(false), false).1, start);
        assert!(!patch.selection.has_selection());
        assert_eq!(press(&patch, mode, Row(Move::PageDown), false).0, 3);
        assert_eq!(press(&patch, mode, Row(Move::PageUp), false).1, start);
        assert_eq!(patch.selection.active_side(), Some(SplitLeft));
    }

    #[test]
    fn unified_caret_skips_diff_markers_and_selects_newlines_and_graphemes() {
        let patch = ParsedPatch::new("@@ -1 +1,3 @@\n-old\n+слово два\n+\n+e\u{301}🙂\n");
        let mode = DiffRulerMode::Unified;
        assert!(patch.select_all_for_side(Unified));
        press(&patch, mode, Row(Move::First), false);
        press(&patch, mode, Row(Move::Down), false);
        press(&patch, mode, Word(true), true);
        assert_eq!(patch.selected_text().as_deref(), Some("слово "));
        press(&patch, mode, LineEdge(true), false);
        press(&patch, mode, Word(false), true);
        assert_eq!(patch.selected_text().as_deref(), Some("два"));
        press(&patch, mode, Character(true), false);
        press(&patch, mode, Character(true), true);
        assert_eq!(patch.selected_text().as_deref(), Some("\n"));
        press(&patch, mode, Character(true), true);
        press(&patch, mode, Character(true), true);
        assert_eq!(patch.selected_text().as_deref(), Some("\n\ne\u{301}"));
        press(&patch, mode, Row(Move::Last), false);
        press(&patch, mode, Character(false), true);
        assert_eq!(patch.selected_text().as_deref(), Some("🙂"));
        press(&patch, mode, Row(Move::First), true);
        assert_eq!(
            patch.selected_text().as_deref(),
            Some("old\nслово два\n\ne\u{301}🙂")
        );
        assert_eq!(press(&patch, mode, Character(false), false).1.byte, 1);
    }

    #[test]
    fn change_navigation_uses_the_side_with_text_and_skips_hidden_banners() {
        let patch = ParsedPatch::new("@@ -1,2 +1,2 @@\n-removed\n context\n+added\n");
        let mode = DiffRulerMode::SplitVisible;
        for (index, side) in [(0, SplitLeft), (1, SplitRight)] {
            let row = patch.visible_diff_blocks[index].start_row;
            patch.move_to_change(mode, row);
            assert_eq!(
                patch.selection.caret_row(),
                Some((side, patch.visible_split_rows[row]))
            );
        }
        press(&patch, mode, Paragraph(true), true);
        assert_eq!(patch.selected_text().as_deref(), Some("added"));
    }

    #[test]
    fn split_caret_crosses_hunk_headers_without_copying_them() {
        let patch = ParsedPatch::new("@@ -1 +1 @@\n-a\n+b\n@@ -30 +30 @@\n-c\n+d\n");
        assert!(patch.select_all_for_side(SplitRight));
        let mode = DiffRulerMode::SplitAll;
        press(&patch, mode, Row(Move::First), false);
        let (row, head) = press(&patch, mode, Row(Move::Down), true);
        assert_eq!(row, head.row);
        assert_eq!(patch.selected_text().as_deref(), Some("b\n"));
        press(&patch, mode, LineEdge(true), true);
        assert_eq!(patch.selected_text().as_deref(), Some("b\nd"));
    }

    #[test]
    fn working_diff_keys_override_global_commands_only_in_the_text_pane() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(
            crate::ui::main_bindings()
                .into_iter()
                .chain(crate::ui::list_keys::bindings())
                .chain(bindings())
                .collect(),
        );
        let root = KeyContext::parse("GitClient").unwrap();
        for key in [
            "down",
            "shift-left",
            "ctrl-down",
            "ctrl-shift-home",
            "shift-pagedown",
            "end",
        ] {
            let input = [Keystroke::parse(key).unwrap()];
            let focus = KeyContext::parse("WorkingDiff ContextMenuTarget").unwrap();
            let matches = map.bindings_for_input(&input, &[root.clone(), focus]).0;
            assert!(matches[0].action().as_any().is::<Navigate>(), "{key}");
            let other = map
                .bindings_for_input(&input, std::slice::from_ref(&root))
                .0;
            assert!(other.iter().all(|b| !b.action().as_any().is::<Navigate>()));
        }
    }
}
