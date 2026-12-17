use super::*;
use history::{DiffSelectionSide as Side, DiffTextPos, ParsedPatch, SplitDiffRow};

impl Inspector {
    pub(super) fn find_next(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(edit) = &self.edit
            && let Some(editor) = edit.pane(edit.active)
        {
            let query = self.find.read(cx).text().to_owned();
            if !query.is_empty() {
                editor.update(cx, |editor, cx| {
                    if let Some(line) = query.strip_prefix(':').and_then(|line| line.parse().ok()) {
                        editor.goto_line(line, window, cx);
                    } else if editor.matches_query(&query) {
                        editor.step_find_match(1, window, cx);
                    } else {
                        editor.set_find_query(query, false, window, cx);
                    }
                });
            }
            return;
        }
        let Some(patch) = &self.patch else { return };
        let query = self.find.read(cx).text();
        if query.is_empty() {
            return;
        }
        let row = if let Some(line) = query.strip_prefix(':').and_then(|n| n.parse().ok()) {
            patch.selection.clear();
            patch.row_for_new_line(line, self.split, true)
        } else {
            find(patch, self.split, query)
        };
        self.no_match = row.is_none();
        if let Some(row) = row {
            self.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }
}

fn find(patch: &ParsedPatch, split: bool, query: &str) -> Option<usize> {
    if query.is_empty() {
        return None;
    }
    let sides: &[Side] = if split {
        &[Side::SplitLeft, Side::SplitRight]
    } else {
        &[Side::Unified]
    };
    let count = if split {
        patch.visible_split_rows.len()
    } else {
        patch.lines.len()
    } * sides.len();
    let (start, offset) = patch
        .selection
        .normalized()
        .and_then(|(side, _, end)| {
            let col = sides.iter().position(|&s| s == side)?;
            let row = if split {
                patch.visible_split_rows.binary_search(&end.row).ok()?
            } else {
                end.row
            };
            Some((row * sides.len() + col, end.byte))
        })
        .unwrap_or_default();
    let mut buffer = String::new();
    for step in 0..count + usize::from(offset > 0 && count > 0) {
        let current = (start + step) % count;
        let visible = current / sides.len();
        let side = sides[current % sides.len()];
        let row = if split {
            patch.visible_split_rows[visible]
        } else {
            visible
        };
        let text = if split {
            let SplitDiffRow::Pair { left, right } = &patch.split_rows[row] else {
                continue;
            };
            let cell = if side == Side::SplitLeft { left } else { right };
            buffer.clear();
            buffer.push_str(&cell.prefix);
            buffer.push_str(&cell.changed);
            buffer.push_str(&cell.suffix);
            buffer.as_str()
        } else {
            patch.lines[row].text.as_ref()
        };
        let from = if step == 0 { offset } else { 0 };
        if let Some(relative) = text.get(from..).and_then(|s| s.find(query)) {
            if !split && patch.text_for_row(side, row).is_none() {
                continue;
            }
            let byte = from + relative;
            patch.selection.set_range(
                side,
                DiffTextPos { row, byte },
                DiffTextPos {
                    row,
                    byte: byte + query.len(),
                },
            );
            return Some(visible);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_wraps_and_selects_unicode_in_both_layouts() {
        for split in [true, false] {
            let patch = ParsedPatch::new("--- a/a\n+++ b/a\n@@ -1 +1 @@\n-old\n+тест тест\n");
            let first = find(&patch, split, "тест").unwrap();
            let start = patch.selection.normalized().unwrap().1;
            assert_eq!(patch.selected_text().as_deref(), Some("тест"));
            assert_eq!(find(&patch, split, "тест"), Some(first));
            assert!(patch.selection.normalized().unwrap().1 > start);
            assert_eq!(find(&patch, split, "тест"), Some(first));
            assert_eq!(patch.selection.normalized().unwrap().1, start);
            assert_eq!(find(&patch, split, "absent"), None);
        }
    }
}
