use super::*;
use githalo::i18n::DEFAULT_WORKING_NAME_PER_MILLE;
use std::cell::Cell;

#[derive(Clone, Copy)]
enum Column {
    Name,
    State,
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct ColumnDrag {
    column: Column,
    origin: Pixels,
    start: Pixels,
    total: Pixels,
}

// Keep space for the directory, the two grips and the stage button in narrow panels.
fn state_limit(name_per_mille: u16) -> f32 {
    0.80 - f32::from(name_per_mille) / 1000.
}

impl ColumnDrag {
    fn value(self, x: Pixels, scale: f32, name_per_mille: u16) -> u16 {
        let width = f32::from(self.start + x - self.origin);
        let total = f32::from(self.total).max(1.);
        match self.column {
            Column::Name => (width / total * 1000.).round().clamp(180., 680.) as u16,
            Column::State => (width.min(total * state_limit(name_per_mille)) / scale)
                .round()
                .max(48.) as u16,
        }
    }

    pub(in crate::ui) fn resize(self, view: &mut DesktopView, x: Pixels) {
        let value = self.value(x, view.ui_scale as f32 / 100., view.working_name_per_mille);
        match self.column {
            Column::Name => view.working_name_per_mille = value,
            Column::State => view.working_state_width = Some(value),
        }
    }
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
            let splitter = vertical_splitter(id, hint);
            #[cfg(all(test, windows))]
            let splitter = crate::ui::repo_tabs::native_test::track(splitter);
            splitter.tooltip(tooltip(hint.to_owned())).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        view.working_column_drag = None;
                        match column {
                            Column::Name => {
                                view.working_name_per_mille = DEFAULT_WORKING_NAME_PER_MILLE
                            }
                            Column::State => view.working_state_width = None,
                        }
                        view.save_preferences();
                        cx.notify();
                    } else if let Some((total, name, state)) = measured.get() {
                        view.working_column_drag = Some(ColumnDrag {
                            column,
                            origin: event.position.x,
                            start: match column {
                                Column::Name => name,
                                Column::State => state,
                            },
                            total,
                        });
                    }
                }),
            )
        };
        let directory = tr!(WORKFLOW_RELATIVE_DIRECTORY);
        let height = px(26.);
        div()
            .h(height)
            .px(px(4.))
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
        let state = ColumnDrag {
            column: Column::State,
            origin: px(600.),
            start: px(150.),
            total: px(1000.),
        };
        assert_eq!(state.value(px(675.), 1.5, 390), 150);
        assert_eq!(state.value(px(0.), 1., 390), 48);
        assert_eq!(state.value(px(2000.), 1., 390), 410);
        assert_eq!(state.value(px(2000.), 1., 680), 120);
        let name = ColumnDrag {
            column: Column::Name,
            start: px(390.),
            ..state
        };
        assert_eq!(name.value(px(650.), 1., 390), 440);
        assert_eq!(name.value(px(0.), 1., 390), 180);
        assert_eq!(name.value(px(2000.), 1., 390), 680);
    }
}
