//! Only the current window and the small initial preview stay resident.
use super::*;
use githalo::project_files::large::Page;

#[cfg(all(test, windows))]
mod native_selection;

// While the anchor is outside the window, the editor paints up to the
// nearest edge. Keep only the original file offset and the signed number
// of decoded characters beyond that edge, never the intervening pages.
#[derive(Clone, Copy)]
struct HiddenAnchor {
    byte: u64,
    // Unknown after jumping directly to a distant file edge.
    extra: Option<isize>,
}

fn project_anchor(text: &str, chars: isize, byte: u64) -> (usize, Option<HiddenAnchor>) {
    if chars < 0 {
        return (
            0,
            Some(HiddenAnchor {
                byte,
                extra: Some(chars),
            }),
        );
    }
    let len = text.chars().count();
    if chars as usize > len {
        return (
            text.len(),
            Some(HiddenAnchor {
                byte,
                extra: Some(chars - len as isize),
            }),
        );
    }
    (
        text.char_indices()
            .nth(chars as usize)
            .map_or(text.len(), |(i, _)| i),
        None,
    )
}

#[derive(Default)]
pub(super) struct Pager {
    pub(super) first: Option<Page>,
    pub(super) current: Option<Page>,
    task: Option<Task<()>>,
    pending: Option<u64>,
    queued_rows: Option<isize>,
    selecting_edge: bool,
    hidden: Option<HiddenAnchor>,
    copy_task: Option<Task<()>>,
    error: Option<String>,
}

impl Pager {
    pub(super) fn cancel(&mut self) {
        self.selecting_edge = false;
        self.queued_rows = None;
        self.task = None;
        self.pending = None;
        self.error = None;
    }

    pub(super) fn hidden_chars(&self) -> usize {
        self.hidden
            .and_then(|anchor| anchor.extra)
            .map_or(0, isize::unsigned_abs)
    }

    pub(super) fn has_hidden_anchor(&self) -> bool {
        self.hidden.is_some()
    }

    pub(super) fn reset_selection(&mut self) {
        self.cancel_extension();
        self.hidden = None;
    }

    pub(super) fn cancel_extension(&mut self) {
        if self.queued_rows.is_some() || self.selecting_edge {
            self.cancel();
        }
    }

    pub(super) fn queue_extension(&mut self, delta: isize) -> bool {
        if let Some(rows) = &mut self.queued_rows {
            *rows = rows.saturating_add(delta);
            return true;
        }
        false
    }

    pub(super) fn relative(&self) -> bool {
        self.current.as_ref().is_some_and(|p| p.base.is_none())
    }

    pub(super) fn cancel_opposite_scroll(&mut self, forward: bool) {
        if let (Some(byte), Some(page)) = (self.pending, &self.current)
            && ((forward && byte < page.start) || (!forward && byte >= page.end))
        {
            self.cancel();
        }
    }

    pub(super) fn position(&self, local: Pixels, max: Pixels) -> Option<f32> {
        let page = self.current.as_ref()?;
        let fraction = if max > px(0.) { local / max } else { 0. };
        let byte = self.pending.unwrap_or_else(|| {
            page.start + ((page.end - page.start) as f64 * f64::from(fraction)) as u64
        });
        Some((byte as f64 / page.size() as f64) as f32)
    }
}

impl CodeEditor {
    #[cfg(all(test, windows))]
    pub(crate) fn page_ready(&self) -> bool {
        self.pager.pending.is_none()
    }

    #[cfg(all(test, windows))]
    pub(crate) fn current_line_colored(&self, expected: &str) -> bool {
        let line = self.line_index_at(self.caret);
        let text = &self.text[self.line_byte_range(line)];
        text == expected
            && self
                .highlights
                .line(line, text, githalo::theme::is_light())
                .windows(2)
                .any(|pair| pair[0].color != pair[1].color)
    }

    pub(crate) fn keep_file_page(&mut self, page: Option<&Page>, revision: u64) -> bool {
        if page.is_some() && self.pager.first.as_ref() == page {
            self.base_revision = revision;
            return true;
        }
        false
    }

    pub(crate) fn set_file_page(&mut self, page: Option<Page>) {
        self.pager.cancel();
        self.pager.reset_selection();
        self.pager.current = page.clone();
        self.pager.first = page;
    }

    pub(crate) fn page_error(&self) -> Option<&str> {
        self.pager.error.as_deref()
    }

    pub(crate) fn location_label(&self, ln: usize, col: usize) -> String {
        if let Some(page) = &self.pager.current
            && page.base.is_none()
        {
            return format!("@{} · Ln +{ln}, Col {col}", page.start);
        }
        format!("Ln {ln}, Col {col}")
    }

    pub(super) fn bookmark_key(&self, index: usize) -> usize {
        if let Some(p) = &self.pager.current {
            return p.offsets.get(index).copied().unwrap_or(p.end) as usize;
        }
        self.filters.base + index
    }

    pub(crate) fn document_edge(&mut self, end: bool, w: &Window, cx: &mut Context<Self>) {
        if let Some(page) = &self.pager.current {
            let byte = if end { page.size() } else { 0 };
            self.seek_file(byte, None, false, None, w, cx);
        } else {
            self.move_caret(if end { self.text.len() } else { 0 }, false, true, w, cx);
        }
    }

    pub(super) fn adjacent_page(
        &mut self,
        forward: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = &self.pager.current else {
            return false;
        };
        if self.pager.pending.is_some() {
            return true;
        }
        let (byte, line) = if forward && p.end < p.size() {
            (p.end, p.base.map(|n| n + p.offsets.len()))
        } else if !forward && p.start > 0 {
            (p.start - 1, p.base.and_then(|n| n.checked_sub(1)))
        } else {
            return false;
        };
        self.seek_file(byte, line, !forward, None, w, cx);
        true
    }

    fn file_offset(&self, page: &Page, index: usize) -> std::io::Result<u64> {
        let line = self.line_index_at(index);
        page.file_offset(line, &self.text[self.line_starts[line]..index])
    }

    fn file_anchor(&self, page: &Page) -> std::io::Result<HiddenAnchor> {
        if let Some(anchor) = self.pager.hidden {
            return Ok(anchor);
        }
        Ok(HiddenAnchor {
            byte: self.file_offset(page, self.anchor)?,
            extra: Some(0),
        })
    }

    // Direct Home/End jumps must not read gigabytes just to count characters.
    pub(super) fn selection_bytes(&self) -> Option<u64> {
        let anchor = self.pager.hidden.filter(|a| a.extra.is_none())?;
        let end = self
            .file_offset(self.pager.current.as_ref()?, self.caret)
            .ok()?;
        Some(anchor.byte.abs_diff(end))
    }

    fn restore_file_anchor(&mut self, byte: u64) -> std::io::Result<()> {
        let page = self.pager.current.as_ref().unwrap();
        if byte < page.start || (byte >= page.end && page.end < page.size()) {
            self.anchor = if byte < page.start {
                0
            } else {
                self.text.len()
            };
            self.pager.hidden = Some(HiddenAnchor { byte, extra: None });
        } else {
            let line = page
                .offsets
                .partition_point(|&offset| offset <= byte)
                .saturating_sub(1);
            let range = self.line_byte_range(line);
            self.anchor = range.start + page.column(line, &self.text[range], byte)?;
            self.pager.hidden = None;
        }
        Ok(())
    }

    pub(super) fn select_document_edge(&mut self, end: bool, w: &Window, cx: &mut Context<Self>) {
        self.pager.cancel();
        if let Some(page) = &self.pager.current
            && if end {
                page.end < page.size()
            } else {
                page.start > 0
            }
        {
            let byte = if end { page.size() } else { 0 };
            match self.file_anchor(page) {
                Ok(anchor) => self.seek_file(byte, None, false, Some(anchor.byte), w, cx),
                Err(e) => self.page_failure(e, cx),
            }
        } else {
            self.move_caret(if end { self.text.len() } else { 0 }, true, true, w, cx);
        }
    }

    fn selection_range(&self, page: &Page) -> std::io::Result<Range<u64>> {
        let anchor = self.file_anchor(page)?.byte;
        let end = self.file_offset(page, self.caret)?;
        Ok(anchor.min(end)..anchor.max(end))
    }

    pub(super) fn copy_paged_selection(&mut self, cx: &mut Context<Self>) -> bool {
        self.pager.copy_task = None;
        if !self.pager.has_hidden_anchor() {
            return false;
        }
        let page = self.pager.current.clone().unwrap();
        let range = self.selection_range(&page);
        self.pager.copy_task = Some(cx.spawn(async move |entity, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { page.read_selection(range?) })
                .await;
            let _ = entity.update(cx, |ed, cx| match result {
                Ok(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Err(e) => ed.page_failure(e, cx),
            });
        }));
        true
    }

    fn page_failure(&mut self, error: std::io::Error, cx: &mut Context<Self>) {
        self.pager.error = Some(error.to_string());
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    pub(super) fn can_extend_page(&self, forward: bool) -> bool {
        self.pager.current.as_ref().is_some_and(|p| {
            if forward {
                p.end < p.size()
            } else {
                p.start > 0
            }
        })
    }

    pub(super) fn extend_page(
        &mut self,
        mut motion: PageMotion,
        remaining: isize,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let source = self.pager.current.clone().unwrap();
        let forward = remaining > 0;
        let anchor = match self.file_anchor(&source) {
            Ok(anchor) => anchor,
            Err(e) => return self.page_failure(e, cx),
        };
        let byte = if forward {
            source.end
        } else {
            source.start - 1
        };
        self.filters.cancel_jump();
        self.pager.cancel();
        self.pager.pending = Some(byte);
        self.pager.queued_rows = Some(0);
        let handle = w.window_handle();
        self.pager.task = Some(cx.spawn(async move |entity, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { source.selection_neighbor(forward) })
                .await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = entity.update(cx, |ed, cx| {
                    if ed.pager.pending != Some(byte) {
                        return;
                    }
                    let Some(queued) = ed.pager.queued_rows.take() else {
                        return;
                    };
                    ed.pager.pending = None;
                    let rest = remaining.saturating_add(queued);
                    if rest.signum() != remaining.signum() {
                        motion.delta = motion.delta.saturating_add(queued);
                        ed.move_page_rows(motion, true, w, cx);
                        return;
                    }
                    let (page, text, newline) = match result {
                        Ok(data) => data,
                        Err(e) => return ed.page_failure(e, cx),
                    };
                    // Measure from the shared boundary, skipping the overlap
                    // included by a centered seek on either side of it.
                    let distance = anchor.extra.map(|extra| {
                        extra
                            + if forward {
                                -(ed.text[ed.anchor..].chars().count() as isize)
                                    - isize::from(newline)
                            } else {
                                ed.text[..ed.anchor].chars().count() as isize + isize::from(newline)
                            }
                    });
                    let base = page.base.unwrap_or_default();
                    motion.index = page.target;
                    ed.pager.current = Some(page);
                    ed.set_preview(base, text, true, cx);
                    let edge = ed.line_byte_range(motion.index);
                    let at = if forward { edge.start } else { edge.end };
                    if let Some(distance) = distance {
                        let chars = ed.text[..at].chars().count() as isize + distance;
                        (ed.anchor, ed.pager.hidden) = project_anchor(&ed.text, chars, anchor.byte);
                    } else if let Err(e) = ed.restore_file_anchor(anchor.byte) {
                        return ed.page_failure(e, cx);
                    }
                    ed.caret = at;
                    motion.row = if !forward && ed.soft_wrap {
                        let h = px(line_height_px());
                        ed.shape_editor_line(motion.index, true, &motion.format, w)
                            .map_or(0, |(line, _, _)| {
                                ((line.size(h).height / h).round() as usize).saturating_sub(1)
                            })
                    } else {
                        0
                    };
                    motion.delta = rest - rest.signum();
                    ed.move_page_rows(motion, true, w, cx);
                });
            });
        }));
    }

    pub(crate) fn seek_fraction(&mut self, fraction: f32, w: &Window, cx: &mut Context<Self>) {
        if let Some(page) = &self.pager.current {
            let offset = (f64::from(fraction.clamp(0., 1.)) * page.size() as f64) as u64;
            self.seek_file(offset, None, false, None, w, cx);
        }
    }

    fn seek_file(
        &mut self,
        byte: u64,
        line: Option<usize>,
        backward: bool,
        anchor: Option<u64>,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.pager.current.clone() else {
            return;
        };
        if self.pager.pending == Some(byte)
            && !self.pager.selecting_edge
            && self.pager.queued_rows.is_none()
        {
            return;
        }
        self.filters.cancel_jump();
        self.pager.cancel();
        if byte == 0 && anchor.is_none() {
            self.pager.current = self.pager.first.clone();
            if self.filters.paged {
                self.set_preview(0, self.original_text.clone(), false, cx);
            }
            self.move_caret(0, false, true, w, cx);
            return;
        }
        self.pager.pending = Some(byte);
        self.pager.selecting_edge = anchor.is_some();
        let handle = w.window_handle();
        let dragging = self.scroll_drag.is_some();
        self.pager.task = Some(cx.spawn(async move |entity, cx| {
            if dragging {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
            }
            let result = cx
                .background_executor()
                .spawn(async move { source.seek(byte, line) })
                .await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = entity.update(cx, |ed, cx| {
                    if ed.pager.pending != Some(byte) {
                        return;
                    }
                    ed.pager.pending = None;
                    ed.pager.selecting_edge = false;
                    match result {
                        Ok((page, text)) => {
                            let target = page.target;
                            let end = byte == page.size();
                            let base = page.base.unwrap_or_default();
                            ed.pager.current = Some(page);
                            ed.set_preview(base, text, true, cx);
                            // Reveal from below so the new row starts near the top.
                            if !backward && !end {
                                ed.scroll_y = px(f32::MAX);
                            }
                            let at = if end {
                                ed.text.len()
                            } else {
                                ed.line_starts[target]
                            };
                            if let Some(byte) = anchor
                                && let Err(e) = ed.restore_file_anchor(byte)
                            {
                                return ed.page_failure(e, cx);
                            }
                            ed.move_caret(at, anchor.is_some(), true, w, cx);
                        }
                        Err(e) => ed.page_failure(e, cx),
                    }
                });
            });
        }));
        cx.notify();
    }
}
