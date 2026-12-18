use super::*;
use code_editor::CodeEditor;

#[derive(Clone, Copy, Default)]
pub(super) enum Status {
    #[default]
    Idle,
    Pending,
    Overflow,
    Matches(usize, usize),
}

impl Status {
    pub(super) fn at(current: Option<usize>, total: usize) -> Self {
        Self::Matches(current.filter(|&i| i < total).map_or(0, |i| i + 1), total)
    }

    pub(super) fn editor(editor: &CodeEditor) -> Self {
        if editor.find_pending() {
            Self::Pending
        } else if editor.find_overflow() {
            Self::Overflow
        } else {
            let (current, total) = editor.find_match_status();
            Self::Matches(current, total)
        }
    }
}

pub(super) fn next(current: Option<usize>, count: usize, forward: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match current.filter(|&i| i < count) {
        Some(i) if forward => (i + 1) % count,
        Some(i) => (i + count - 1) % count,
        None if forward => 0,
        None => count - 1,
    })
}

pub(super) fn controls<T: 'static>(
    id: &'static str,
    status: Status,
    step: impl Fn(&mut T, bool, &mut Window, &mut Context<T>) + Copy + 'static,
    cx: &Context<T>,
) -> impl IntoElement {
    let enabled = matches!(status, Status::Matches(_, total) if total > 0);
    let mut row = div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.));
    if !matches!(status, Status::Idle) {
        let label = match status {
            Status::Pending => tr!(COMMON_LOADING_ACTION).to_owned(),
            Status::Overflow => tr!(FIND_TOO_MANY_MATCHES).to_owned(),
            Status::Matches(_, 0) => tr!(FIND_ZERO_MATCHES).to_owned(),
            Status::Matches(current, total) => format!("{current}/{total}"),
            Status::Idle => unreachable!(),
        };
        row = row.child(
            div()
                .px(px(4.))
                .text_size(px(12.))
                .text_color(rgb(
                    if matches!(status, Status::Overflow | Status::Matches(_, 0)) {
                        theme().warning
                    } else {
                        theme().text
                    },
                ))
                .child(label),
        );
    }
    for (forward, icon, label) in [
        (false, Icon::ChevronUp, tr!(WORKFLOW_PREVIOUS)),
        (true, Icon::ChevronDown, tr!(WORKFLOW_NEXT)),
    ] {
        row = row.child(
            command_icon_button(("match", forward as usize), icon, label, enabled).when(
                enabled,
                |button| {
                    button.on_click(cx.listener(move |view, _, w, cx| step(view, forward, w, cx)))
                },
            ),
        );
    }
    row
}

pub(super) fn filter_row<T: 'static>(
    id: &'static str,
    field: &Entity<TextField>,
    status: Status,
    step: impl Fn(&mut T, bool, &mut Context<T>) + Copy + 'static,
    cx: &Context<T>,
) -> Div {
    let mut row = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(4.))
        .child(div().min_w_0().flex_1().child(field.clone()));
    if !matches!(status, Status::Idle) {
        let field = field.clone();
        let run = move |view: &mut T, forward, cx: &mut Context<T>| {
            if !field.read(cx).is_composing() {
                step(view, forward, cx);
            }
        };
        let next = run.clone();
        let prev = run;
        row = row
            .key_context("DiffSearch")
            .on_action(cx.listener(move |v, _: &workflow::FindNext, _, cx| next(v, true, cx)))
            .on_action(cx.listener(move |v, _: &workflow::FindPrevious, _, cx| prev(v, false, cx)))
            .child(controls(
                id,
                status,
                move |v, forward, _, cx| step(v, forward, cx),
                cx,
            ));
    }
    row
}

pub(super) fn case_button(active: bool) -> gpui::Stateful<Div> {
    text_button("find-case-toggle", "Aa", active)
        .aria_label(tr!(FIND_MATCH_CASE))
        .aria_selected(active)
        .tooltip(tooltip(tr!(FIND_MATCH_CASE).to_owned()))
        .h(px(24.))
        .px(px(6.))
        .text_size(px(12.))
}

pub(super) fn line_number(query: &str) -> Option<usize> {
    query.strip_prefix(':')?.parse().ok()
}

pub(super) fn editor_search(
    editor: &Entity<CodeEditor>,
    field: &Entity<TextField>,
    case: bool,
    step: Option<bool>,
    w: &Window,
    cx: &mut App,
) {
    let query = field.read(cx).text();
    if let Some(line) = line_number(query) {
        editor.update(cx, |ed, cx| {
            ed.set_find_query(String::new(), case, w, cx);
            ed.goto_line(line, w, cx);
        });
    } else if !editor.read(cx).matches_query(query, case) {
        let query = query.to_owned();
        editor.update(cx, |ed, cx| ed.set_find_query(query, case, w, cx));
    } else if let Some(forward) = step {
        editor.update(cx, |ed, cx| {
            ed.step_find_match(if forward { 1 } else { -1 }, w, cx)
        });
    }
}

// Switching panes must not move the insertion point under a mouse click.
pub(super) fn switch_editor(
    old: &Entity<CodeEditor>,
    new: &Entity<CodeEditor>,
    field: &Entity<TextField>,
    case: bool,
    cx: &mut App,
) {
    let query = field.read(cx).text();
    if query.is_empty() || line_number(query).is_some() {
        return;
    }
    let query = query.to_owned();
    old.update(cx, |ed, cx| ed.update_find(String::new(), false, None, cx));
    new.update(cx, |ed, cx| ed.update_find(query, case, None, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_wraps_from_either_end_and_handles_missing_selection() {
        assert_eq!(next(None, 0, true), None);
        assert_eq!(next(None, 3, true), Some(0));
        assert_eq!(next(None, 3, false), Some(2));
        assert_eq!(next(Some(0), 3, false), Some(2));
        assert_eq!(next(Some(2), 3, true), Some(0));
        assert_eq!(next(Some(0), 1, true), Some(0));
    }
}
