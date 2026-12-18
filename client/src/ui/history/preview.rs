use super::*;

const DEFAULT_FRACTION: f32 = 0.4;
const MIN_FRACTION: f32 = 0.24;
const MAX_FRACTION: f32 = 0.72;
const SPLIT_SCALE: f32 = 1_000.;

#[derive(Default)]
pub(in crate::ui) struct PreviewState {
    fraction: Option<f32>,
    drag: Option<(Pixels, Pixels, f32)>,
    resized: bool,
}

impl PreviewState {
    pub(super) fn new(split: Option<u16>) -> Self {
        Self {
            fraction: split
                .map(|value| (f32::from(value) / SPLIT_SCALE).clamp(MIN_FRACTION, MAX_FRACTION)),
            ..Self::default()
        }
    }

    pub(in crate::ui) fn saved_split(&self) -> Option<u16> {
        self.fraction
            .map(|fraction| (fraction * SPLIT_SCALE).round() as u16)
    }

    fn fraction(&self) -> f32 {
        self.fraction.unwrap_or(DEFAULT_FRACTION)
    }

    pub(in crate::ui) fn move_sash(&mut self, event: &MouseMoveEvent) -> bool {
        let Some((origin, available_height, initial)) = self.drag else {
            return false;
        };
        if event.pressed_button == Some(MouseButton::Left) {
            let delta = (origin - event.position.y) / available_height;
            let fraction = (initial + delta).clamp(MIN_FRACTION, MAX_FRACTION);
            if self.fraction() != fraction {
                self.fraction = Some(fraction);
                self.resized = true;
            }
        } else {
            self.end_drag();
        }
        true
    }

    pub(in crate::ui) fn end_drag(&mut self) {
        self.drag = None;
    }

    pub(in crate::ui) fn finish_drag(&mut self) -> bool {
        self.end_drag();
        std::mem::take(&mut self.resized)
    }
}

impl DesktopView {
    pub(super) fn with_commit_diff_preview(
        &self,
        upper: Div,
        path: &Path,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let available_height = Rc::new(Cell::new(None));
        let measured = available_height.clone();
        let fraction = self.history_details.preview.fraction();
        let hint = tr!(DIFF_PREVIEW_DRAG_RESIZE_PREVIEW_DOUBLE_CLICK_RESET);
        let splitter = horizontal_splitter("commit-diff-height")
            .role(Role::Splitter)
            .aria_label(hint)
            .tooltip(tooltip(hint.to_owned()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    let preview = &mut view.history_details.preview;
                    if event.click_count >= 2 {
                        preview.finish_drag();
                        if preview.fraction.take().is_some() {
                            view.save_preferences();
                            cx.notify();
                        }
                    } else if let Some(height) = available_height.get() {
                        preview.drag = Some((event.position.y, height, fraction));
                    }
                    cx.stop_propagation();
                }),
            );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .on_children_prepainted(move |bounds, _, _| {
                if let [upper, _, diff] = bounds.as_slice() {
                    let height = diff.bottom_right().y - upper.origin.y;
                    measured.set((height > px(0.)).then_some(height));
                }
            })
            .child(upper.overflow_hidden())
            .child(splitter)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .h(relative(fraction))
                    .min_h_0()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(self.docked_commit_patch(path, width, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_resize_stays_within_the_dock_limits() {
        let mut state = PreviewState {
            drag: Some((px(300.), px(600.), DEFAULT_FRACTION)),
            ..Default::default()
        };
        let mut event = MouseMoveEvent {
            position: gpui::point(px(0.), px(240.)),
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        };
        assert!(state.move_sash(&event));
        assert_eq!(state.fraction(), 0.5);

        event.position.y = px(0.);
        state.move_sash(&event);
        assert_eq!(state.fraction(), MAX_FRACTION);

        event.position.y = px(600.);
        state.move_sash(&event);
        assert_eq!(state.fraction(), MIN_FRACTION);

        event.pressed_button = None;
        assert!(state.move_sash(&event));
        assert!(!state.move_sash(&event));
    }

    #[test]
    fn preview_height_survives_file_changes_but_the_drag_ends() {
        let mut details = HistoryDetails::default();
        let selection = |commit: &str, file: Option<&str>| DetailSelection {
            commits: vec![commit.to_owned()],
            file: file.map(PathBuf::from),
            ..Default::default()
        };
        details.update_details(selection("a", Some("one")), &[], None);
        details.preview.fraction = Some(0.6);
        details.preview.drag = Some((px(300.), px(600.), 0.6));

        details.update_details(selection("a", Some("two")), &[], None);
        assert_eq!(details.preview.fraction(), 0.6);
        assert!(details.preview.drag.is_none());

        details.update_details(selection("a", None), &[], None);
        details.update_details(selection("b", Some("three")), &[], None);
        assert_eq!(details.preview.fraction(), 0.6);
    }

    #[test]
    fn compact_gutter_uses_deletion_source_and_resulting_context_numbers() {
        let gutter = UnifiedGutter::Compact;
        assert_eq!(gutter.first_number(Some(20), None), Some(20));
        assert_eq!(gutter.first_number(None, Some(22)), Some(22));
        assert_eq!(gutter.first_number(Some(20), Some(22)), Some(22));
        assert_eq!(gutter.first_number(None, None), None);
        assert_eq!(
            UnifiedGutter::Both.first_number(Some(20), Some(22)),
            Some(20)
        );
    }
}
