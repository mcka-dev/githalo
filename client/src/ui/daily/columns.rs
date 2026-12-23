use super::*;
use githalo::i18n::DEFAULT_WORKING_NAME_PER_MILLE;
use std::cell::Cell;

#[derive(Clone, Copy)]
enum Column {
    Name,
    State,
}

// Keep space for the directory, the two grips and the stage button in narrow panels.
fn state_limit(name_per_mille: u16) -> f32 {
    0.80 - f32::from(name_per_mille) / 1000.
}

fn name_range(total: Pixels) -> panes::Range {
    panes::Range::fraction(total, total * 0.18, total * 0.68)
}
fn state_range(total: Pixels, scale: f32, name: u16) -> panes::Range {
    let max = total * state_limit(name);
    panes::Range::scaled(px(48. * scale).min(max), max, scale)
}

impl DesktopView {
    pub(super) fn working_name_cell(&self, cell: Div) -> Div {
        cell.w(gpui::relative(
            f32::from(self.working_name_per_mille) / 1000.,
        ))
        .flex_shrink_0()
    }

    pub(super) fn working_state_cell(&self, text: impl Into<gpui::SharedString>) -> Div {
        let limit = state_limit(self.working_name_per_mille);
        // Leave room to expand State even when the compact layout constrains its default width.
        let (width, fraction) = match self.working_state_width {
            Some(width) => (width, limit),
            None => (144, limit.min(0.30)),
        };
        elide(text)
            .w(px(f32::from(width) * self.ui_scale as f32 / 100.))
            .max_w(gpui::relative(fraction))
            .flex_shrink_0()
    }

    pub(super) fn working_files_header(&self, cx: &mut Context<Self>) -> Div {
        let measured = Rc::new(Cell::new(None::<(Pixels, Pixels, Pixels)>));
        let grip = |column| {
            let (id, hint) = match column {
                Column::Name => ("working-name-size", tr!(WORKFLOW_RESIZE_NAME)),
                Column::State => ("working-state-size", tr!(WORKFLOW_RESIZE_STATE)),
            };
            let measured = measured.clone();
            let name = self.working_name_per_mille;
            let scale = self.ui_scale as f32 / 100.;
            match column {
                Column::Name => panes::bound(
                    id,
                    hint,
                    panes::Edge::Right,
                    move || {
                        measured
                            .get()
                            .map(|(total, width, _)| (width, name_range(total)))
                    },
                    Some(name),
                    |v, value, _| {
                        v.working_name_per_mille = value.unwrap_or(DEFAULT_WORKING_NAME_PER_MILLE)
                    },
                    cx,
                ),
                Column::State => panes::bound(
                    id,
                    hint,
                    panes::Edge::Right,
                    move || {
                        measured
                            .get()
                            .map(|(total, _, width)| (width, state_range(total, scale, name)))
                    },
                    self.working_state_width,
                    |v, value, _| v.working_state_width = value,
                    cx,
                ),
            }
        };
        let directory = tr!(WORKFLOW_RELATIVE_DIRECTORY);
        let height = px(26.);
        div()
            .h(height)
            .pl(px(4.))
            .pr(crate::ui::scrollbar::WIDTH)
            .flex_shrink_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .text_color(rgb(theme().muted))
            .bg(rgb(theme().panel))
            .child(self.working_name_cell(elide(tr!(COMMIT_FORM_NAME)).pl(px(8.))))
            .child(grip(Column::Name))
            .child(self.working_state_cell(tr!(WORKFLOW_FILE_STATE)))
            .child(grip(Column::State))
            .child(
                elide(directory)
                    .id("working-relative-directory")
                    .flex_1()
                    .tooltip(tooltip(directory.to_owned())),
            )
            .on_children_prepainted(move |columns, _, _| {
                if let [name, _, state, _, dir] = columns.as_slice() {
                    let total = dir.bottom_right().x - name.origin.x;
                    measured.set(Some((total, name.size.width, state.size.width)));
                }
                #[cfg(all(test, windows))]
                assert!(
                    columns
                        .iter()
                        .all(|cell| cell.size.height <= height + px(1.)),
                    "Working Tree header wrapped: {columns:?}"
                );
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_columns_drag_from_rendered_width_and_leave_room_for_directory() {
        let state = state_range(px(1000.), 1.5, 390);
        assert_eq!(state.value(px(225.)), 150);
        assert_eq!(state.value(px(0.)), 48);
        assert_eq!(state_range(px(1000.), 1., 390).value(px(2000.)), 410);
        assert_eq!(state_range(px(1000.), 1., 680).value(px(2000.)), 120);
        let name = name_range(px(1000.));
        assert_eq!(name.value(px(440.)), 440);
        assert_eq!(name.value(px(0.)), 180);
        assert_eq!(name.value(px(2000.)), 680);
    }
}
