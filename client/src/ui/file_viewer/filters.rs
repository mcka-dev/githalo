use super::super::code_editor::filters::{FileFilters, PAGE};
use super::*;
use githalo::project_files::filters::{Colors, PALETTE, SearchFilter};
use gpui::{StyledText, relative};
use std::sync::Arc;
#[cfg(all(test, windows))]
mod native_test;
mod panels;
#[cfg(test)]
mod tests;

pub(super) struct Draft {
    key: String,
    index: usize,
    query: Entity<TextField>,
    colors: [Entity<TextField>; 2],
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum Mode {
    Case,
    Word,
    Regex,
}
impl Mode {
    fn value(self, flags: Flags) -> bool {
        match self {
            Self::Case => flags.case,
            Self::Word => flags.word,
            Self::Regex => flags.regex,
        }
    }
    fn toggle(self, flags: &mut Flags) {
        let v = match self {
            Self::Case => &mut flags.case,
            Self::Word => &mut flags.word,
            Self::Regex => &mut flags.regex,
        };
        *v = !*v;
    }
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Case => ("Aa", tr!(FIND_MATCH_CASE)),
            Self::Word => ("T", tr!(EDITOR_FILTER_WORD)),
            Self::Regex => (".*", tr!(EDITOR_FILTER_REGEX)),
        }
    }
}

enum Change {
    Add(SearchFilter),
    Edit(usize, String, Colors),
    Toggle(usize),
    All(bool),
    Move(usize, usize),
    Remove(usize),
    Flag(usize, Mode),
}

fn changed(current: &[Rule], action: Change) -> Result<(Vec<Rule>, Option<usize>), String> {
    let mut rules = current.to_vec();
    let selected = match action {
        Change::Add(search) => {
            rules.push(Rule::new(search, rules.len()));
            Some(rules.len() - 1)
        }
        Change::Edit(i, value, colors) => {
            rules[i].search.value = value;
            rules[i].colors = colors;
            Some(i)
        }
        Change::Flag(i, mode) => {
            mode.toggle(&mut rules[i].search.flags);
            Some(i)
        }
        Change::Toggle(i) => {
            rules[i].enabled = !rules[i].enabled;
            None
        }
        Change::All(enabled) => {
            for r in &mut rules {
                r.enabled = enabled;
            }
            None
        }
        Change::Move(i, j) => {
            rules.swap(i, j);
            Some(j)
        }
        Change::Remove(i) => {
            rules.remove(i);
            None
        }
    };
    if let Some(i) = selected {
        let search = &rules[i].search;
        if search.value.is_empty() {
            return Err(tr!(EDITOR_FILTER_QUERY).into());
        }
        if rules
            .iter()
            .enumerate()
            .any(|(j, r)| j != i && r.search == *search)
        {
            return Err(tr!(EDITOR_FILTER_DUPLICATE).into());
        }
        search.compile()?;
    }
    Ok((rules, selected))
}

fn parse_color(s: &str) -> Result<u32, String> {
    let s = s.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(u32::from_str_radix(s, 16).unwrap());
    }
    Err(tr!(EDITOR_FILTER_COLOR).into())
}

impl DesktopView {
    fn select_filter(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor() else {
            return;
        };
        let f = &editor.read(cx).filters;
        let Some(rule) = f.rules.get(i).cloned() else {
            return;
        };
        let key = f.key.clone();
        let query =
            cx.new(|cx| TextField::new(msg::EDITOR_FILTER_QUERY, rule.search.value, false, cx));
        let colors = [rule.colors.foreground, rule.colors.background].map(|c| {
            cx.new(|cx| TextField::new(msg::EDITOR_FILTER_HEX, format!("#{c:06X}"), false, cx))
        });
        self.file_viewer_ui.filter_draft = Some(Draft {
            key,
            index: i,
            query,
            colors,
            error: None,
        });
        cx.notify();
    }

    fn change_filters(&mut self, action: Change, cx: &mut Context<Self>) -> bool {
        let Some(editor) = self.active_editor() else {
            return false;
        };
        let f = &editor.read(cx).filters;
        let key = f.key.clone();
        let adding = matches!(action, Change::Add(_));
        let keep = matches!(
            action,
            Change::Toggle(_) | Change::All(_) | Change::Flag(..)
        );
        let (rules, selected) = match changed(&f.rules, action) {
            Ok(result) => result,
            Err(error) => {
                if !adding
                    && let Some(d) = self
                        .file_viewer_ui
                        .filter_draft
                        .as_mut()
                        .filter(|d| d.key == key)
                {
                    d.error = Some(error);
                } else {
                    self.notice = Some(error);
                }
                cx.notify();
                return false;
            }
        };
        let rescan = rules.len() != f.rules.len()
            || rules
                .iter()
                .zip(&f.rules)
                .any(|(a, b)| a.search != b.search || a.enabled != b.enabled);
        if rules.is_empty() {
            self.file_viewer_ui.saved_filters.remove(&key);
        } else {
            self.file_viewer_ui.saved_filters.insert(key, rules.clone());
        }
        editor.update(cx, |ed, cx| {
            ed.filters.rules = rules;
            ed.filters.side = true;
            ed.filters.bottom = !ed.filters.rules.is_empty() || ed.filters.paged;
            if rescan {
                ed.refresh_filters(cx);
            }
            cx.notify();
        });
        if !keep {
            self.file_viewer_ui.filter_draft = None;
            if let Some(i) = selected {
                self.select_filter(i, cx);
            }
        }
        self.save_preferences();
        cx.notify();
        true
    }

    fn save_filter_draft(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.active_editor() else {
            return;
        };
        let f = &ed.read(cx).filters;
        let Some(d) = self
            .file_viewer_ui
            .filter_draft
            .as_mut()
            .filter(|d| d.key == f.key && d.index < f.rules.len())
        else {
            return;
        };
        let [Ok(foreground), Ok(background)] = d
            .colors
            .each_ref()
            .map(|field| parse_color(field.read(cx).text()))
        else {
            d.error = Some(tr!(EDITOR_FILTER_COLOR).into());
            cx.notify();
            return;
        };
        let action = Change::Edit(
            d.index,
            d.query.read(cx).text().into(),
            Colors {
                foreground,
                background,
            },
        );
        self.change_filters(action, cx);
    }

    pub(super) fn filter_find_controls(&self, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().gap(px(4.)).items_center().flex_shrink_0();
        for mode in [Mode::Word, Mode::Regex] {
            let (label, hint) = mode.label();
            row = row.child(
                text_button(
                    ("file-find-mode", mode as usize),
                    label,
                    mode.value(self.file_viewer_ui.find_flags),
                )
                .h(px(24.))
                .px(px(6.))
                .text_size(px(12.))
                .aria_label(hint)
                .tooltip(tooltip(hint.into()))
                .on_click(cx.listener(move |v, _, window, cx| {
                    mode.toggle(&mut v.file_viewer_ui.find_flags);
                    v.sync_active_editor_find(window, cx);
                    cx.notify();
                })),
            );
        }
        let enabled = !self.file_viewer_ui.find_input.read(cx).text().is_empty()
            && self
                .active_editor()
                .is_some_and(|e| e.read(cx).find_error.is_none());
        row.child(
            command_icon_button(
                "save-filter",
                Icon::SaveFilter,
                tr!(EDITOR_FILTER_SAVE),
                enabled,
            )
            .size(px(24.))
            .when(enabled, |b| {
                b.on_click(cx.listener(|v, _, w, cx| v.add_current_filter(w, cx)))
            }),
        )
    }

    fn add_current_filter(&mut self, window: &Window, cx: &mut Context<Self>) {
        let search = SearchFilter {
            value: self.file_viewer_ui.find_input.read(cx).text().into(),
            flags: self.file_viewer_ui.find_flags,
        };
        if self.change_filters(Change::Add(search), cx) {
            self.file_viewer_ui
                .find_input
                .update(cx, |f, cx| f.clear(window, cx));
            self.sync_active_editor_find(window, cx);
        }
    }

    pub(super) fn filters_button(&self, ed: &Entity<CodeEditor>, cx: &mut Context<Self>) -> Div {
        let f = &ed.read(cx).filters;
        div()
            .flex()
            .items_center()
            .gap(px(3.))
            .when(f.paged, |bar| {
                bar.child(
                    icon_button("filters-back", Icon::Rollback, tr!(EDITOR_FILTER_BACK)).on_click(
                        cx.listener(|v, _, w, cx| {
                            if let Some(e) = v.active_editor() {
                                e.update(cx, |ed, cx| ed.filter_back(w, cx));
                            }
                            cx.notify();
                        }),
                    ),
                )
            })
            .child(
                icon_button("filters-toggle", Icon::Filters, tr!(EDITOR_FILTER_TITLE))
                    .size(px(24.))
                    .when(f.side || f.bottom || !f.rules.is_empty(), |b| {
                        b.bg(rgb(theme().active))
                    })
                    .on_click(cx.listener(|v, _, w, cx| {
                        if let Some(e) = v.active_editor() {
                            let open = !e.read(cx).filters.side;
                            if open
                                && v.markdown_view_mode == MarkdownViewMode::Preview
                                && v.workspace
                                    .active_project_file
                                    .as_ref()
                                    .is_some_and(|p| markdown::is_markdown_path(p))
                            {
                                v.markdown_view_mode = MarkdownViewMode::Source;
                            }
                            e.update(cx, |ed, cx| {
                                ed.filters.side = open;
                                ed.filters.bottom = open && !ed.filters.rules.is_empty();
                                cx.notify();
                            });
                            if open && e.read(cx).filters.rules.is_empty() {
                                v.open_editor_find_bar(false, None, w, cx);
                            }
                            cx.notify();
                        }
                    })),
            )
    }

    pub(super) fn with_filter_panels(
        &self,
        body: AnyElement,
        editor: &Entity<CodeEditor>,
        width: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let f = &editor.read(cx).filters;
        if !f.side && !f.bottom {
            return body;
        }
        let h = self.file_viewer_ui.filter_height;
        let mut center = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(body);
        if f.bottom {
            center = center
                .child(
                    horizontal_splitter("results-divider", tr!(EDITOR_FILTER_RESULTS))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                                v.file_viewer_ui.filter_drag = Some((false, e.position.y, h));
                                cx.stop_propagation();
                            }),
                        ),
                )
                .child(
                    self.filter_results(editor, cx)
                        .h(h)
                        .max_h(relative(0.65))
                        .flex_shrink_0(),
                );
        }
        let mut frame = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(center);
        if f.side {
            frame = frame
                .child(
                    vertical_splitter("filters-divider", tr!(EDITOR_FILTER_TITLE)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                            v.file_viewer_ui.filter_drag = Some((true, e.position.x, width));
                            cx.stop_propagation();
                        }),
                    ),
                )
                .child(self.filter_side(f, cx).w(width).flex_shrink_0());
        }
        frame.into_any_element()
    }
}
