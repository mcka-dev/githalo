use super::*;
use githalo::project_files::filters::{self, Colors, Results, Row, Rule, Source};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) const PAGE: usize = 1000;

#[derive(Default, PartialEq, Eq)]
enum Activity {
    #[default]
    Idle,
    Scan,
    Page,
    Jump,
}

#[derive(Default)]
pub(crate) struct FileFilters {
    root: PathBuf,
    pub key: String,
    pub rules: Vec<Rule>,
    pub side: bool,
    pub bottom: bool,
    pub result: Option<Arc<Results>>,
    pub rows: Arc<Vec<Row>>,
    pub start: usize,
    pub base: usize,
    pub paged: bool,
    pub error: Option<String>,
    activity: Activity,
    pub progress: usize,
    pub scroll: gpui::UniformListScrollHandle,
    generation: u64,
    task: Option<Task<()>>,
    timer: Option<Task<()>>,
    token: Option<Arc<AtomicUsize>>,
}

impl FileFilters {
    pub(super) fn cancel_jump(&mut self) {
        if self.activity == Activity::Jump {
            self.reset_task();
        }
    }
    pub(crate) fn busy(&self) -> bool {
        self.activity != Activity::Idle
    }

    // Keep the text window anchored to the match even when the editor
    // would otherwise clip the line before the first matching byte.
    pub(super) fn line_style(&self, line: &str) -> (usize, Option<(usize, Colors)>) {
        let Some((rule, range)) = self
            .result
            .as_ref()
            .and_then(|index| index.matcher.first(line))
        else {
            return (0, None);
        };
        let start = if range.end > MAX_SHAPED_LINE_BYTES {
            line.floor_char_boundary(range.start.saturating_sub(100))
        } else {
            0
        };
        (start, Some((rule, self.rules[rule].colors)))
    }
    fn reset_task(&mut self) -> u64 {
        self.token = None;
        self.task = None;
        self.timer = None;
        self.error = None;
        self.activity = Activity::Idle;
        self.progress = 0;
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }
    fn finish(&mut self, cx: &mut Context<CodeEditor>) {
        self.timer = None;
        self.token = None;
        self.activity = Activity::Idle;
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }
}

impl CodeEditor {
    #[cfg(all(test, windows))]
    pub(crate) fn rendered_filter_row(&self, number: usize) -> Option<u32> {
        self.visible_filter_rows().find(|r| r.0 == number)?.2
    }

    #[cfg(all(test, windows))]
    pub(crate) fn visible_filter_rows(
        &self,
    ) -> impl Iterator<Item = (usize, &str, Option<u32>, bool)> {
        self.layout.iter().flat_map(|layout| {
            layout
                .visible_lines
                .iter()
                .filter(move |r| {
                    r.top + r.height > layout.scroll_y
                        && r.top < layout.scroll_y + layout.bounds.size.height
                })
                .map(|r| {
                    (
                        r.display_number,
                        r.text.as_ref(),
                        r.filter_bg,
                        r.height > px(line_height_px()),
                    )
                })
        })
    }

    #[cfg(all(test, windows))]
    pub(crate) fn filter_viewport(&self) -> Option<(Bounds<Pixels>, bool)> {
        let layout = self.layout.as_ref()?;
        let visible = [self.caret, self.anchor].into_iter().all(|index| {
            layout.position_for_byte(index).is_some_and(|p| {
                layout.code_bounds.contains(&p)
                    && p.y + px(line_height_px()) <= layout.code_bounds.bottom()
            })
        });
        Some((layout.code_bounds, visible))
    }
    pub(crate) fn init_filters(
        &mut self,
        root: PathBuf,
        key: String,
        rules: Vec<Rule>,
        cx: &mut Context<Self>,
    ) {
        self.filters.root = root;
        self.filters.key = key;
        self.filters.rules = rules;
        self.refresh_filters(cx);
    }

    pub(crate) fn refresh_filters(&mut self, cx: &mut Context<Self>) {
        let f = &mut self.filters;
        if f.key.is_empty() {
            return;
        }
        let generation = f.reset_task();
        f.result = None;
        f.rows = Default::default();
        f.start = 0;
        f.scroll = Default::default();
        self.wrap_cache = None;
        cx.notify();
        if !f.rules.iter().any(|r| r.enabled) {
            return;
        }
        f.activity = Activity::Scan;
        // The worker never owns the token. Closing the tab or superseding the
        // request also stops disk IO for an already running background task.
        f.token = Some(Arc::new(AtomicUsize::new(0)));
        let token = Arc::downgrade(f.token.as_ref().unwrap());
        f.timer = Some(cx.spawn(async move |entity, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if entity
                    .update(cx, |ed, cx| {
                        let f = &mut ed.filters;
                        if f.generation != generation || f.activity != Activity::Scan {
                            return false;
                        }
                        if let Some(t) = &f.token {
                            let n = t.load(Ordering::Relaxed);
                            if n != f.progress {
                                f.progress = n;
                                cx.emit(EditorEvent::CursorMoved);
                            }
                        }
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        }));
        f.task = Some(cx.spawn(async move |entity, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let Ok(Some((source, rules))) = entity.read_with(cx, |ed, _| {
                (ed.filters.generation == generation).then(|| {
                    let source = if ed.read_only {
                        Source::File {
                            root: ed.filters.root.clone(),
                            path: ed.path.clone(),
                        }
                    } else {
                        Source::Buffer(ed.text.clone())
                    };
                    (source, ed.filters.rules.clone())
                })
            }) else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(index) = filters::scan(source, &rules, |n, total| {
                        let Some(t) = token.upgrade() else {
                            return false;
                        };
                        t.store((100 * n / total.max(1)) as usize, Ordering::Relaxed);
                        true
                    })?
                    else {
                        return Ok::<_, String>(None);
                    };
                    let rows = index.page(0, PAGE).map_err(|e| e.to_string())?;
                    Ok(Some((index, rows)))
                })
                .await;
            let _ = entity.update(cx, |ed, cx| {
                let f = &mut ed.filters;
                if f.generation != generation {
                    return;
                }
                match result {
                    Ok(Some((index, rows))) => {
                        f.result = Some(Arc::new(index));
                        f.rows = Arc::new(rows);
                    }
                    Err(e) => f.error = Some(e),
                    Ok(None) => return,
                }
                ed.wrap_cache = None;
                f.finish(cx);
            });
        }));
    }

    pub(crate) fn filters_page(&mut self, start: usize, cx: &mut Context<Self>) {
        let f = &mut self.filters;
        let Some(index) = f.result.clone() else {
            return;
        };
        if start >= index.count || f.busy() {
            return;
        }
        let generation = f.reset_task();
        f.activity = Activity::Page;
        cx.notify();
        f.task = Some(cx.spawn(async move |entity, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { index.page(start, PAGE) })
                .await;
            let _ = entity.update(cx, |ed, cx| {
                let f = &mut ed.filters;
                if generation != f.generation {
                    return;
                }
                match rows {
                    Ok(rows) => {
                        f.rows = Arc::new(rows);
                        f.start = start;
                        f.scroll = Default::default();
                    }
                    Err(e) => f.error = Some(e.to_string()),
                }
                f.finish(cx);
            });
        }));
    }

    pub(crate) fn filter_jump(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.pager.cancel();
        let f = &mut self.filters;
        // A second click on the same results page supersedes an in-flight
        // context read. A new scan or page invalidates the displayed rows.
        if matches!(f.activity, Activity::Scan | Activity::Page) {
            return;
        }
        if !self.read_only {
            self.select_result(&row, window, cx);
            return;
        }
        let Some(index) = f.result.clone() else {
            return;
        };
        let generation = f.reset_task();
        f.activity = Activity::Jump;
        let handle = window.window_handle();
        cx.notify();
        f.task = Some(cx.spawn(async move |entity, cx| {
            let (page, row) = cx
                .background_executor()
                .spawn(async move { (index.window(&row), row) })
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = entity.update(cx, |ed, cx| {
                    if ed.filters.generation != generation {
                        return;
                    }
                    match page {
                        Ok((page, text)) => {
                            let base = page.base.unwrap_or_default();
                            ed.pager.current = Some(page);
                            ed.set_preview(base, text, true, cx);
                            ed.select_result(&row, window, cx);
                        }
                        Err(e) => ed.filters.error = Some(e.to_string()),
                    }
                    ed.filters.finish(cx);
                });
            });
        }));
    }

    pub(crate) fn filter_back(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.filters.paged && !self.filters.busy() {
            self.pager.cancel();
            self.pager.current = self.pager.first.clone();
            self.set_preview(0, self.original_text.clone(), false, cx);
            self.goto_line(1, window, cx);
        }
    }

    pub(super) fn set_preview(
        &mut self,
        base: usize,
        text: String,
        paged: bool,
        cx: &mut Context<Self>,
    ) {
        debug_assert!(self.read_only);
        self.filters.base = base;
        self.filters.paged = paged;
        self.pager.reset_selection();
        self.anchor = 0;
        self.caret = 0;
        self.marked = None;
        self.layout = None;
        self.scroll_x = px(0.);
        self.scroll_y = px(0.);
        self.highlights.rows.clear();
        self.text = text;
        self.rebuild_text_caches(false, cx);
    }

    fn result_target(&self, row: &Row) -> Option<(usize, Range<usize>)> {
        let line = row.line.checked_sub(self.filters.base)?;
        self.line_starts.get(line)?;
        let range = self.line_byte_range(line);
        self.text[range.clone()].get(row.matched.clone())?;
        Some((
            line,
            range.start + row.matched.start..range.start + row.matched.end,
        ))
    }

    fn select_result(&mut self, row: &Row, window: &Window, cx: &mut Context<Self>) {
        let Some((line, range)) = self.result_target(row) else {
            return;
        };
        self.goto_line(line + 1, window, cx);
        self.anchor = range.end;
        self.caret = range.start;
        self.follow_caret = true;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
