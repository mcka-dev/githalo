use super::*;
use crate::ui::list_keys::RowKeys;

impl DesktopView {
    pub(super) fn filter_side(&self, f: &FileFilters, cx: &Context<Self>) -> Div {
        let t = theme();
        let enable = !f.rules.iter().any(|r| r.enabled);
        let draft = self
            .file_viewer_ui
            .filter_draft
            .as_ref()
            .filter(|d| d.key == f.key && d.index < f.rules.len());
        let header = div()
            .flex()
            .items_center()
            .gap(px(3.))
            .px(px(8.))
            .h(px(34.))
            .flex_shrink_0()
            .child(
                elide(format!("{} ({})", tr!(EDITOR_FILTER_TITLE), f.rules.len()))
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when(!f.rules.is_empty(), |bar| {
                bar.child(
                    icon_button(
                        "filters-all",
                        if enable { Icon::Eye } else { Icon::EyeOff },
                        if enable {
                            tr!(EDITOR_FILTER_ENABLE)
                        } else {
                            tr!(EDITOR_FILTER_DISABLE)
                        },
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.change_filters(Change::All(enable), cx);
                    })),
                )
                .child(
                    icon_button(
                        "filters-bottom",
                        Icon::PanelBottom,
                        tr!(EDITOR_FILTER_RESULTS),
                    )
                    .when(f.bottom, |b| b.bg(rgb(t.active)))
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(editor) = v.active_editor() {
                            editor.update(cx, |ed, _| ed.filters.bottom = !ed.filters.bottom);
                        }
                        cx.notify();
                    })),
                )
            })
            .child(
                icon_button("filters-hide", Icon::Close, tr!(COMMON_CLOSE)).on_click(cx.listener(
                    |v, _, _, cx| {
                        if let Some(editor) = v.active_editor() {
                            editor.update(cx, |ed, _| ed.filters.side = false);
                        }
                        cx.notify();
                    },
                )),
            );
        let mut list = div()
            .id("filters-list")
            .flex()
            .flex_col()
            .gap(px(4.))
            .flex_1()
            .min_h_0()
            .p(px(6.))
            .scrollable_y();
        if f.rules.is_empty() {
            list = list.child(
                div()
                    .p(px(6.))
                    .text_color(rgb(t.subtle))
                    .child(tr!(EDITOR_FILTER_EMPTY)),
            );
        }
        for (i, rule) in f.rules.iter().enumerate() {
            let active = draft.is_some_and(|d| d.index == i);
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(3.))
                .h(px(34.))
                .px(px(3.))
                .flex_shrink_0()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(if active { t.active_border } else { t.border }))
                .when(active, |r| r.bg(rgb(t.active)))
                .child(
                    div()
                        .id(("filter-toggle", i))
                        .cursor_pointer()
                        .p(px(3.))
                        .tooltip(tooltip(tr!(EDITOR_FILTER_TOGGLE).into()))
                        .child(crate::ui::admin::checkbox_mark(rule.enabled))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.change_filters(Change::Toggle(i), cx);
                        })),
                )
                .child(
                    div()
                        .id(("filter-query", i))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .tooltip(tooltip(rule.search.value.clone()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(10.))
                                .h(px(22.))
                                .rounded(px(2.))
                                .bg(rgb(rule.colors.background)),
                        )
                        .child(
                            elide(rule.search.value.clone())
                                .flex_1()
                                .when(!rule.enabled, |d| d.text_color(rgb(t.subtle))),
                        )
                        .when_some(
                            f.result.as_ref().and_then(|r| r.counts.get(i)),
                            |d, count| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(t.subtle))
                                        .child(count.to_string()),
                                )
                            },
                        )
                        .on_click(cx.listener(move |v, _, _, cx| v.select_filter(i, cx))),
                );
            for mode in [Mode::Case, Mode::Word, Mode::Regex] {
                let (label, hint) = mode.label();
                row = row.child(
                    text_button(
                        ("filter-option", i * 3 + mode as usize),
                        label,
                        mode.value(rule.search.flags),
                    )
                    .h(px(22.))
                    .px(px(4.))
                    .text_size(px(11.))
                    .aria_label(hint)
                    .tooltip(tooltip(hint.into()))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.change_filters(Change::Flag(i, mode), cx);
                    })),
                );
            }
            list = list.child(
                row.child(
                    icon_button(("filter-remove", i), Icon::Close, tr!(COMMON_REMOVE))
                        .size(px(20.))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.change_filters(Change::Remove(i), cx);
                        })),
                ),
            );
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(rgb(t.panel))
            .child(header)
            .child(list);
        if let Some(d) = draft {
            let i = d.index;
            let mut details = div()
                .id("filter-details")
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(relative(0.65))
                .scrollable_y()
                .p(px(8.))
                .gap(px(5.))
                .border_t_1()
                .border_color(rgb(t.border))
                .key_context("GroupNameDialog")
                .on_action(cx.listener(|v, _: &Confirm, _, cx| v.save_filter_draft(cx)))
                .child(d.query.clone());
            for (slot, label) in [tr!(EDITOR_FILTER_FOREGROUND), tr!(EDITOR_FILTER_BACKGROUND)]
                .into_iter()
                .enumerate()
            {
                let input = d.colors[slot].clone();
                let color = parse_color(input.read(cx).text()).ok();
                let mut palette = div().flex().items_center().gap(px(3.)).flex_shrink_0();
                for (j, c) in PALETTE.iter().copied().enumerate() {
                    let field = input.clone();
                    palette = palette.child(
                        div()
                            .id(("filter-color", slot * PALETTE.len() + j))
                            .h(px(16.))
                            .flex_1()
                            .rounded(px(3.))
                            .bg(rgb(c))
                            .border_1()
                            .border_color(rgb(if color == Some(c) { t.text } else { t.border }))
                            .cursor_pointer()
                            .tooltip(tooltip(format!("#{c:06X}")))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                field.update(cx, |f, cx| f.set_text(format!("#{c:06X}"), cx));
                                cx.notify();
                            })),
                    );
                }
                details = details
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .gap(px(6.))
                            .child(elide(label).flex_1())
                            .child(
                                div()
                                    .size(px(16.))
                                    .rounded(px(3.))
                                    .bg(rgb(color.unwrap_or(t.error))),
                            )
                            .child(div().w(px(104.)).child(input)),
                    )
                    .child(palette);
            }
            details = details
                .when_some(d.error.clone(), |d, e| {
                    d.child(div().text_color(rgb(t.error)).child(e))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .flex_shrink_0()
                        .child(
                            command_icon_button(
                                "filter-up",
                                Icon::ChevronUp,
                                tr!(EDITOR_FILTER_MOVE_UP),
                                i > 0,
                            )
                            .when(i > 0, |b| {
                                b.on_click(cx.listener(move |v, _, _, cx| {
                                    v.change_filters(Change::Move(i, i - 1), cx);
                                }))
                            }),
                        )
                        .child(
                            command_icon_button(
                                "filter-down",
                                Icon::ChevronDown,
                                tr!(EDITOR_FILTER_MOVE_DOWN),
                                i + 1 < f.rules.len(),
                            )
                            .when(i + 1 < f.rules.len(), |b| {
                                b.on_click(cx.listener(move |v, _, _, cx| {
                                    v.change_filters(Change::Move(i, i + 1), cx);
                                }))
                            }),
                        )
                        .child(div().flex_1())
                        .child(
                            text_button("filter-apply", tr!(COMMON_SAVE), true)
                                .on_click(cx.listener(|v, _, _, cx| v.save_filter_draft(cx))),
                        ),
                );
            panel = panel.child(details);
        }
        panel
    }

    pub(super) fn filter_results(&self, editor: &Entity<CodeEditor>, cx: &Context<Self>) -> Div {
        let f = &editor.read(cx).filters;
        let t = theme();
        let mut header = div()
            .h(px(32.))
            .flex_shrink_0()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .bg(rgb(t.panel))
            .child(elide(tr!(EDITOR_FILTER_RESULTS)).font_weight(FontWeight::SEMIBOLD));
        if let Some(r) = &f.result {
            header = header.child(
                elide(format!(
                    "{}/{} ({:.2}%)",
                    r.count,
                    r.lines,
                    100. * r.count as f64 / r.lines.max(1) as f64
                ))
                .text_color(rgb(t.subtle)),
            );
            if r.count > PAGE {
                let last = (r.count - 1) / PAGE * PAGE;
                header = header.child(elide(format!("{}–{}", f.start + 1, f.start + f.rows.len())));
                for (n, (label, start)) in [
                    ("«", 0),
                    ("‹", f.start.saturating_sub(PAGE)),
                    ("›", (f.start + PAGE).min(last)),
                    ("»", last),
                ]
                .into_iter()
                .enumerate()
                {
                    let enabled = start != f.start && !f.busy();
                    let hint = [
                        tr!(EDITOR_FILTER_FIRST),
                        tr!(EDITOR_FILTER_PREVIOUS),
                        tr!(EDITOR_FILTER_NEXT),
                        tr!(EDITOR_FILTER_LAST),
                    ][n];
                    header = header.child(
                        command_button(("filter-page", n), label, false, enabled)
                            .aria_label(hint)
                            .tooltip(tooltip(hint.into()))
                            .h(px(22.))
                            .px(px(6.))
                            .when(enabled, |b| {
                                b.on_click(cx.listener(move |v, _, _, cx| {
                                    if let Some(ed) = v.active_editor() {
                                        ed.update(cx, |ed, cx| ed.filters_page(start, cx));
                                    }
                                    cx.notify();
                                }))
                            }),
                    );
                }
            }
        }
        if f.busy() {
            let msg = if f.result.is_some() {
                tr!(COMMON_LOADING_ACTION).to_owned()
            } else {
                format!("{} {}%", tr!(COMMON_LOADING_ACTION), f.progress)
            };
            header = header.child(elide(msg).text_color(rgb(t.brand_text)));
        }
        header = header
            .child(div().flex_1())
            .child(
                icon_button("filter-refresh", Icon::Refresh, tr!(EDITOR_FILTER_REFRESH)).on_click(
                    cx.listener(|v, _, _, cx| {
                        if let Some(ed) = v.active_editor() {
                            ed.update(cx, |ed, cx| ed.refresh_filters(cx));
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_button("filter-results-close", Icon::Close, tr!(COMMON_CLOSE)).on_click(
                    cx.listener(|v, _, _, cx| {
                        if let Some(ed) = v.active_editor() {
                            ed.update(cx, |ed, _| ed.filters.bottom = false);
                        }
                        cx.notify();
                    }),
                ),
            );
        let mut panel = div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .child(header);
        if let Some(err) = &f.error {
            return panel.child(
                div()
                    .px(px(10.))
                    .text_color(rgb(t.error))
                    .child(format!("{} · {err}", tr!(EDITOR_FILTER_FAILED))),
            );
        }
        if f.rows.is_empty() {
            if !f.busy() {
                let message = if f.rules.is_empty() {
                    tr!(EDITOR_FILTER_EMPTY)
                } else if f.result.is_none() {
                    tr!(EDITOR_FILTER_INACTIVE)
                } else {
                    tr!(FIND_ZERO_MATCHES)
                };
                panel = panel.child(empty(message));
            }
            return panel;
        }
        let rows = f.rows.clone();
        let rules = f.rules.clone();
        let weak = cx.weak_entity();
        let selected = editor.read(cx).cursor_line_col().0 + f.base;
        let list = gpui::uniform_list("filter-lines", rows.len(), move |range, window, _cx| {
            let Some(view) = weak.upgrade() else {
                return Vec::new();
            };
            range
                .map(|i| {
                    let r = &rows[i];
                    let c = rules[r.rule].colors;
                    let mark = gpui::HighlightStyle {
                        background_color: Some(gpui::rgba((c.foreground << 8) | 0x38).into()),
                        ..Default::default()
                    };
                    let text = StyledText::new(r.text.clone())
                        .with_highlights(r.marks.iter().cloned().map(|m| (m, mark)));
                    let source = rows.clone();
                    div()
                        .id(("filter-hit", i))
                        .flex()
                        .items_center()
                        .h(px(23.))
                        .gap(px(9.))
                        .px(px(6.))
                        .cursor_pointer()
                        .font_family(crate::ui::history::code_font())
                        .text_size(px(13.))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .bg(rgb(c.background))
                        .text_color(rgb(c.foreground))
                        .border_l_4()
                        .border_color(rgb(if selected == r.line + 1 {
                            c.foreground
                        } else {
                            c.background
                        }))
                        .hover(move |d| d.border_color(rgb(c.foreground)))
                        .child(
                            div()
                                .w(px(82.))
                                .flex_shrink_0()
                                .text_right()
                                .child((r.line + 1).to_string()),
                        )
                        .child(text)
                        .on_click(window.listener_for(
                            &view,
                            move |v, event: &gpui::ClickEvent, window, cx| {
                                if let Some(ed) = v.active_editor()
                                    && Arc::ptr_eq(&ed.read(cx).filters.rows, &source)
                                {
                                    ed.update(cx, |ed, cx| {
                                        ed.filter_jump(source[i].clone(), window, cx)
                                    });
                                    if event.click_count() >= 2 {
                                        ed.focus_handle(cx).focus(window, cx);
                                    }
                                    cx.notify();
                                }
                            },
                        ))
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&f.scroll)
        .row_keys(
            &f.scroll,
            f.rows
                .binary_search_by_key(&selected, |row| row.line + 1)
                .ok(),
            f.rows.len(),
            cx,
            |v, i, w, cx| {
                if let Some(ed) = v.active_editor()
                    && let Some(row) = ed.read(cx).filters.rows.get(i).cloned()
                {
                    ed.update(cx, |ed, cx| ed.filter_jump(row, w, cx));
                }
            },
        )
        .flex_1()
        .min_w_0()
        .h_full();
        let track = div()
            .id("filter-scroll")
            .w(px(12.))
            .flex_shrink_0()
            .h_full();
        panel.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(list)
                .child(self.file_viewer_ui.filter_scrollbar.render(
                    track,
                    f.scroll.clone(),
                    |_, _| {},
                    |_| None,
                )),
        )
    }
}
