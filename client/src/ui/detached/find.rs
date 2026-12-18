use super::*;
use code_editor::{LiteralSearch, MAX_FIND_RESULTS};
use history::{DiffSelectionSide as Side, DiffTextPos, ParsedPatch, SplitCellKind, SplitDiffRow};
use search_nav::Status;

struct Hit {
    visible: usize,
    row: usize,
    side: Side,
    bytes: std::ops::Range<usize>,
}

impl Hit {
    fn select(&self, patch: &ParsedPatch) {
        let pos = |byte| DiffTextPos {
            row: self.row,
            byte,
        };
        patch
            .selection
            .set_range(self.side, pos(self.bytes.start), pos(self.bytes.end));
        if self.side != Side::Unified
            && let Some(text) = patch.text_for_row(self.side, self.row)
        {
            let (offset, max, content) = patch.h_scroll.metrics();
            let width = content - max;
            let unit = githalo::code_style::mono_char_width_px();
            let start = text[..self.bytes.start].chars().count() as f32 * unit;
            let end = start + text[self.bytes.clone()].chars().count() as f32 * unit;
            if start < offset || end + 16. > offset + width {
                patch.h_scroll.scroll_by(start - offset - width * 0.25);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Results {
    hits: Vec<Hit>,
    current: usize,
    commits: Vec<usize>,
    // Stepping through history loads another patch. Keep the same result set.
    pub(super) in_history: bool,
}

impl Results {
    fn scan(&mut self, patch: &ParsedPatch, split: bool, search: &mut LiteralSearch<'_>) {
        let mut buffer = String::new();
        let hits = &mut self.hits;
        let mut visit = |visible, row, side, text: &str| {
            search.visit(text, |bytes| {
                hits.push(Hit {
                    visible,
                    row,
                    side,
                    bytes,
                });
                hits.len() <= MAX_FIND_RESULTS
            });
            hits.len() <= MAX_FIND_RESULTS
        };
        if split {
            for (visible, &row) in patch.visible_split_rows.iter().enumerate() {
                let SplitDiffRow::Pair { left, right } = &patch.split_rows[row] else {
                    continue;
                };
                for (side, cell) in [(Side::SplitLeft, left), (Side::SplitRight, right)] {
                    if cell.kind == SplitCellKind::Empty
                        || (side == Side::SplitLeft
                            && cell.kind == SplitCellKind::Context
                            && right.kind == SplitCellKind::Context)
                    {
                        continue;
                    }
                    buffer.clear();
                    buffer.push_str(&cell.prefix);
                    buffer.push_str(&cell.changed);
                    buffer.push_str(&cell.suffix);
                    if !visit(visible, row, side, &buffer) {
                        return;
                    }
                }
            }
        } else {
            for (row, line) in patch.lines.iter().enumerate() {
                if let Some(text) = line.selectable_text()
                    && !visit(row, row, Side::Unified, text)
                {
                    return;
                }
            }
        }
    }

    fn status(&self, log: Option<&Log>) -> Status {
        if self.hits.len() > MAX_FIND_RESULTS {
            Status::Overflow
        } else if !self.commits.is_empty() {
            Status::at(self.commit_position(log), self.commits.len())
        } else {
            Status::at(Some(self.current), self.hits.len())
        }
    }

    fn commit_position(&self, log: Option<&Log>) -> Option<usize> {
        self.commits.binary_search(&log?.selected?).ok()
    }
}

impl Log {
    pub(super) fn filtered_position(&self) -> Option<usize> {
        self.visible.as_ref()?.binary_search(&self.selected?).ok()
    }
}

impl Inspector {
    pub(super) fn step_commit_filter(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.query.read(cx).is_composing() {
            return;
        }
        let Some(log) = self.log.as_ref() else { return };
        let Some(visible) = &log.visible else { return };
        if let Some(i) = search_nav::next(log.filtered_position(), visible.len(), forward) {
            self.select_commit(visible[i], cx);
        }
    }

    pub(super) fn search_status(&self, cx: &App) -> Status {
        let query = self.find.read(cx).text();
        if query.is_empty() || search_nav::line_number(query).is_some() {
            return Status::Idle;
        }
        if let Some(editor) = self.edit.as_ref().and_then(|e| e.pane(e.active)) {
            return Status::editor(editor.read(cx));
        }
        self.results.status(self.log.as_ref())
    }

    pub(super) fn refresh_diff(&mut self, cx: &mut Context<Self>) {
        let query = self.find.read(cx).text();
        self.results.hits.clear();
        self.results.current = 0;
        self.results.commits.clear();
        self.results.in_history = false;
        if query.is_empty() {
            return;
        }
        if let Some(line) = search_nav::line_number(query) {
            if let Some(row) = self
                .patch
                .as_ref()
                .and_then(|p| p.row_for_new_line(line, self.split, true))
            {
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
            }
            return;
        }
        let mut search = LiteralSearch::new(query, self.find_case);
        if let Some(patch) = &self.patch {
            self.results.scan(patch, self.split, &mut search);
            if !self.results.hits.is_empty() {
                self.show_hit();
                return;
            }
        }
        if let Some(log) = &self.log {
            let count = log.visible.as_ref().map_or(log.commits.len(), Vec::len);
            for i in 0..count {
                let index = log.visible.as_ref().map_or(i, |v| v[i]);
                let c = &log.commits[index];
                let mut matched = false;
                for value in [&c.subject, &c.author, &c.oid] {
                    search.visit(value, |_| {
                        matched = true;
                        false
                    });
                    if matched {
                        self.results.commits.push(index);
                        break;
                    }
                }
            }
        }
    }

    pub(super) fn patch_loaded(&mut self, cx: &mut Context<Self>) {
        if !self.results.in_history {
            self.refresh_diff(cx);
        }
    }

    fn show_hit(&self) {
        if self.results.hits.len() <= MAX_FIND_RESULTS
            && let Some(hit) = self.results.hits.get(self.results.current)
            && let Some(patch) = &self.patch
        {
            hit.select(patch);
            self.scroll
                .scroll_to_item(hit.visible, ScrollStrategy::Center);
        }
    }

    pub(super) fn search(&mut self, step: Option<bool>, w: &Window, cx: &mut Context<Self>) {
        let field = self.find.read(cx);
        if field.is_composing() {
            return;
        }
        if let Some(editor) = self.edit.as_ref().and_then(|e| e.pane(e.active)) {
            search_nav::editor_search(editor, &self.find, self.find_case, step, w, cx);
        } else if let Some(forward) = step
            && search_nav::line_number(field.text()).is_none()
        {
            if !self.results.commits.is_empty() {
                let current = self.results.commit_position(self.log.as_ref());
                if let Some(i) = search_nav::next(current, self.results.commits.len(), forward) {
                    let index = self.results.commits[i];
                    self.select_commit(index, cx);
                    self.results.in_history = true;
                }
            } else if let Some(i) =
                search_nav::next(Some(self.results.current), self.results.hits.len(), forward)
            {
                self.results.current = i;
                self.show_hit();
            }
        } else {
            if let Some(patch) = &self.patch
                && !self.results.hits.is_empty()
            {
                patch.selection.clear();
            }
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    pub(super) fn history_hits(&self) -> bool {
        !self.results.commits.is_empty()
    }

    pub(super) fn set_search_side(&mut self, side: usize, cx: &mut Context<Self>) {
        if let Some(edit) = &mut self.edit
            && side != edit.active
        {
            if let (Some(old), Some(new)) = (edit.pane(edit.active), edit.pane(side)) {
                search_nav::switch_editor(old, new, &self.find, self.find_case, cx);
            }
            edit.active = side;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigate_large_diff_to_last_match() {
        let diff = format!(
            "--- a/a\n+++ b/a\n@@ -0,0 +1,10000 @@\n{}+END marker\n",
            "+marker\n".repeat(9999)
        );
        let patch = ParsedPatch::new(&diff);
        for split in [true, false] {
            let mut results = Results::default();
            results.scan(&patch, split, &mut LiteralSearch::new("MARKER", false));
            assert_eq!(results.hits.len(), 10_000);
            let last = results.hits.last().unwrap();
            last.select(&patch);
            assert_eq!(patch.selected_text().as_deref(), Some("marker"));
            // Unified lines include Git's leading '+' in the displayed text.
            assert_eq!(last.bytes.start, if split { 4 } else { 5 });
        }
    }

    #[test]
    fn search_counts_occurrences_and_preserves_unicode_offsets() {
        for split in [true, false] {
            let patch =
                ParsedPatch::new("--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n тест\n-old\n+İТест тест\n");
            let mut results = Results::default();
            results.scan(&patch, split, &mut LiteralSearch::new("тест", false));
            assert_eq!(results.hits.len(), 3);
            for (hit, expected) in results.hits.iter().zip(["тест", "Тест", "тест"]) {
                hit.select(&patch);
                assert_eq!(patch.selected_text().as_deref(), Some(expected));
            }
            let mut exact = Results::default();
            exact.scan(&patch, split, &mut LiteralSearch::new("тест", true));
            assert_eq!(exact.hits.len(), 2);
        }
    }
}
