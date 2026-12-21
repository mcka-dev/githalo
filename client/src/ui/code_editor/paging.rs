//! Only the current window and the small initial preview stay resident.
use super::*;
use githalo::project_files::large::Page;

#[derive(Default)]
pub(super) struct Pager {
    pub(super) first: Option<Page>,
    pub(super) current: Option<Page>,
    task: Option<Task<()>>,
    pending: Option<u64>,
    error: Option<String>,
}

impl Pager {
    pub(super) fn cancel(&mut self) {
        self.task = None;
        self.pending = None;
        self.error = None;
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
            self.seek_file(byte, None, false, w, cx);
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
        self.seek_file(byte, line, !forward, w, cx);
        true
    }

    pub(crate) fn seek_fraction(&mut self, fraction: f32, w: &Window, cx: &mut Context<Self>) {
        if let Some(page) = &self.pager.current {
            let offset = (f64::from(fraction.clamp(0., 1.)) * page.size() as f64) as u64;
            self.seek_file(offset, None, false, w, cx);
        }
    }

    fn seek_file(
        &mut self,
        byte: u64,
        line: Option<usize>,
        backward: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.pager.current.clone() else {
            return;
        };
        if self.pager.pending == Some(byte) {
            return;
        }
        self.filters.cancel_jump();
        self.pager.cancel();
        if byte == 0 {
            self.pager.current = self.pager.first.clone();
            if self.filters.paged {
                self.set_preview(0, self.original_text.clone(), false, cx);
            }
            self.move_caret(0, false, true, w, cx);
            return;
        }
        self.pager.pending = Some(byte);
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
                            ed.move_caret(at, false, true, w, cx);
                        }
                        Err(e) => {
                            ed.pager.error = Some(e.to_string());
                            cx.emit(EditorEvent::CursorMoved);
                            cx.notify();
                        }
                    }
                });
            });
        }));
        cx.notify();
    }
}
