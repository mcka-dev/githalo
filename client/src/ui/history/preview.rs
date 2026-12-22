use super::*;

const DEFAULT_FRACTION: f32 = 0.4;
const MIN_FRACTION: f32 = 0.24;
const MAX_FRACTION: f32 = 0.72;
const SPLIT_SCALE: f32 = 1_000.;

#[derive(Default)]
pub(in crate::ui) struct PreviewState {
    fraction: Option<f32>,
}

impl PreviewState {
    pub(super) fn new(split: Option<u16>) -> Self {
        Self {
            fraction: split
                .map(|value| (f32::from(value) / SPLIT_SCALE).clamp(MIN_FRACTION, MAX_FRACTION)),
        }
    }

    pub(in crate::ui) fn saved_split(&self) -> Option<u16> {
        self.fraction
            .map(|fraction| (fraction * SPLIT_SCALE).round() as u16)
    }

    fn fraction(&self) -> f32 {
        self.fraction.unwrap_or(DEFAULT_FRACTION)
    }
    fn limits(total: Pixels, reserve: Pixels) -> panes::Range {
        let max = (total - reserve - SPLITTER_THICKNESS)
            .max(px(0.))
            .min(total * MAX_FRACTION);
        panes::Range::fraction(total, (total * MIN_FRACTION).min(max), max)
    }
}

impl DesktopView {
    pub(super) fn with_diff_preview(&self, upper: Div, patch: Div, cx: &mut Context<Self>) -> Div {
        let available_height = Rc::new(Cell::new(None));
        let measured = available_height.clone();
        let fraction = self.history_details.preview.fraction();
        let hint = tr!(DIFF_PREVIEW_DRAG_RESIZE_PREVIEW_DOUBLE_CLICK_RESET);
        let splitter = panes::bound(
            "commit-diff-height",
            hint,
            panes::Edge::Top,
            move || available_height.get(),
            self.history_details.preview.saved_split(),
            |v, value, _| v.history_details.preview = PreviewState::new(value),
            cx,
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .on_children_prepainted(move |bounds, window, _| {
                if let [upper, _, diff] = bounds.as_slice() {
                    let height = diff.bottom_right().y - upper.origin.y;
                    measured.set(Some((
                        diff.size.height,
                        PreviewState::limits(height, window.rem_size() * 11.5),
                    )));
                }
            })
            .child(upper.min_h(rems(11.5)).overflow_hidden())
            .child(splitter)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .h(relative(fraction))
                    .min_h_0()
                    .flex_shrink_1()
                    .overflow_hidden()
                    .child(patch),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_resize_stays_within_the_dock_limits() {
        let range = PreviewState::limits(px(800.), px(184.));
        assert_eq!(range.value(px(400.)), 500);
        assert_eq!(range.value(px(800.)), 720);
        assert_eq!(range.value(px(0.)), 240);
        let compact = PreviewState::limits(px(308.), px(184.));
        assert_eq!(compact.clamp(px(240.)), px(118.));
    }

    #[test]
    fn preview_height_survives_file_changes() {
        let mut details = HistoryDetails::default();
        let selection = |commit: &str, file: Option<&str>| DetailSelection {
            commits: vec![commit.to_owned()],
            file: file.map(PathBuf::from),
            ..Default::default()
        };
        details.update_details(selection("a", Some("one")), &[], None);
        details.preview.fraction = Some(0.6);

        details.update_details(selection("a", Some("two")), &[], None);
        assert_eq!(details.preview.fraction(), 0.6);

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
