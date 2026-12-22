use super::*;

#[test]
fn compact_summary_leaves_room_for_header_and_file_at_maximum_drag() {
    for rem in [16., 20., 24.] {
        for height in [112., 144., 184., 520.] {
            let total = px(height);
            let range = Range::rows(total, px(rem));
            let top = range.clamp(total * 0.84);
            if height >= 6.5 * rem + f32::from(SPLITTER_THICKNESS) {
                assert!(top >= px(2.5 * rem));
                assert!(total - top - SPLITTER_THICKNESS >= px(4. * rem));
            }
            assert!(range.clamp(total) <= total - SPLITTER_THICKNESS);
        }
    }
}

#[test]
fn dock_drag_starts_at_visible_height_when_preference_is_clamped() {
    let details = BottomDock {
        min_top: px(64.),
        min: px(112.),
        max: px(640.),
        cap: 1.,
    };
    let results = BottomDock {
        min: px(90.),
        max: px(750.),
        cap: 0.65,
        ..details
    };
    for dock in [details, results] {
        for height in [0., 86., 180., 299., 520., 1200.] {
            let total = px(height);
            let range = dock.limits(total);
            let start = range.clamp(dock.max);
            assert!(start <= (total - px(64.) - SPLITTER_THICKNESS).max(px(0.)));
            assert!(start <= total * dock.cap);
            let drag = drag(
                Column {
                    id: "dock",
                    width: start,
                    range,
                },
                Edge::Top,
                Some(pixels(dock.max)),
            );
            assert_eq!(drag.value(-px(20.)), drag.original);
            if start >= dock.min + px(8.) {
                assert_eq!(drag.value(px(8.)), Some(pixels(start - px(8.))));
            }
        }
    }
}

// Use fresh processes so the test cannot pass by reading an in-memory layout.
#[test]
fn splitter_preferences_survive_restart_and_reset() {
    use githalo::i18n::AppPreferences;
    const PHASE: &str = "GITHALO_TEST_SPLITTER_PHASE";
    let Ok(phase) = std::env::var(PHASE) else {
        let profile = tempfile::tempdir().unwrap();
        for phase in ["save", "restore", "reset"] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "ui::panes::tests::splitter_preferences_survive_restart_and_reset",
                ])
                .env(PHASE, phase)
                .env("GITHALO_TEST_SPLITTER_PROFILE", profile.path())
                .env("GITHALO_DB", profile.path().join("test.sqlite3"))
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{phase}: {result:?}"
            );
        }
        return;
    };
    let path = AppPreferences::default_path();
    let profile = PathBuf::from(std::env::var_os("GITHALO_TEST_SPLITTER_PROFILE").unwrap());
    assert_eq!(path, profile.join("preferences.ini"));
    let mut expected = AppPreferences {
        working_files_height: 345,
        working_name_per_mille: 415,
        working_state_width: Some(167),
        working_journal_height: Some(128),
        commit_draft_height: 153,
        commit_details_bottom_height: 412,
        commit_details_right_split: Some(580),
        multi_commit_details_height: 280,
        commit_diff_preview_split: Some(460),
        markdown_editor_width: Some(540),
        filter_width: 355,
        filter_height: 188,
        repo_sidebar_width: Some(320),
        files_sidebar_width: Some(285),
        branch_pane_width: 288,
        branch_pane_height: 342,
        ..Default::default()
    };
    let keys = [
        "files-sidebar",
        "worktrees-sidebar",
        "stash-sidebar",
        "working-sidebar",
        "log-details",
        "log-composer",
        "log-compact-summary",
        "log-changed-files",
        "inspector-files-width",
        "inspector-refs",
        "inspector-details",
        "inspector-summary",
        "inspector-graph",
        "compare-editor",
        "index-head",
        "index-working",
        "working-unstaged",
        "message-log-list",
        "cross-details",
        "cross-files-height",
        "compare-files",
        "settings-rail",
        "conflict-base",
        "conflict-incoming",
        "conflict-side",
        "shelf-files-height",
        "stash-files-height",
    ];
    for (i, key) in keys.into_iter().enumerate() {
        expected
            .pane_splits
            .insert(key.to_owned(), 210 + i as u16 * 7);
    }
    match phase.as_str() {
        "save" => expected.save(&path).unwrap(),
        "restore" => {
            let mut prefs = AppPreferences::load(&path);
            assert_eq!(prefs, expected);
            let mut layout = Layout::<DesktopView>::new(prefs.pane_splits);
            assert!(layout.set("inspector-graph", None));
            prefs.pane_splits = layout.sizes;
            prefs.save(&path).unwrap();
        }
        "reset" => {
            expected.pane_splits.remove("inspector-graph");
            assert_eq!(AppPreferences::load(&path), expected);
        }
        _ => panic!("unexpected test phase"),
    }
}

fn graph(layout: &Layout, total: f32) -> (Column, Column) {
    layout.columns(
        px(total),
        ("refs", 0.2, px(150.)),
        ("details", 0.34, px(180.)),
        px(250.),
    )
}

fn drag(column: Column, edge: Edge, original: Option<u16>) -> Drag {
    Drag {
        id: column.id,
        start: column.width,
        range: column.range,
        edge,
        origin: px(0.),
        original,
        pending: original,
    }
}

#[test]
fn dragging_either_side_preserves_the_other_column_and_graph() {
    for edge in [Edge::Left, Edge::Right] {
        let mut layout = Layout::default();
        let (left, right) = graph(&layout, 1000.);
        let mut gesture = drag(
            if matches!(edge, Edge::Right) {
                left
            } else {
                right
            },
            edge,
            None,
        );
        gesture.pending = gesture.value(if matches!(edge, Edge::Right) {
            px(900.)
        } else {
            -px(900.)
        });
        layout.drag = Some(gesture);
        let (a, b) = graph(&layout, 1000.);
        assert!(layout.sizes.is_empty());
        assert!(px(1000.) - a.width - b.width - SPLITTER_THICKNESS * 2. >= px(250.));
        match edge {
            Edge::Left => {
                assert_eq!(a.width, left.width);
                assert!(b.width > right.width);
            }
            _ => {
                assert_eq!(b.width, right.width);
                assert!(a.width > left.width);
            }
        }
        assert_eq!(gesture.value(px(0.)), None);
    }
}

#[test]
fn small_windows_clamp_without_losing_saved_proportions() {
    let mut layout = Layout::default();
    layout.set("refs", Some(310));
    layout.set("details", Some(380));
    for width in [0., 8., 50., 302., 592., 700., 900., 1000.] {
        let (a, b) = graph(&layout, width);
        let usable = (px(width) - SPLITTER_THICKNESS * 2.).max(px(0.));
        assert!(a.width >= px(0.) && b.width >= px(0.));
        assert!(a.width + b.width <= usable);
        if usable >= px(580.) {
            assert!(usable - a.width - b.width >= px(250.));
        }
    }
    let (a, b) = graph(&layout, 2000.);
    assert_eq!((a.width, b.width), (px(620.), px(760.)));
    layout.set("refs", None);
    let (reset, untouched) = graph(&layout, 2000.);
    assert_eq!(reset.width, (px(2000.) - SPLITTER_THICKNESS * 2.) * 0.2);
    assert_eq!(untouched.width, b.width);
}

#[test]
fn drag_is_relative_to_rendered_size_and_clamped_at_both_ends() {
    let mut layout = Layout::<DesktopView>::default();
    layout.set("files", Some(800));
    let column = layout.column("files", px(1000.), px(300.), px(180.), px(320.));
    let gesture = drag(column, Edge::Right, Some(800));
    assert_eq!(gesture.value(px(0.)), Some(800));
    assert_eq!(gesture.value(px(100.)), Some(800));
    assert_eq!(gesture.value(-px(10.)), Some(664));
    assert_eq!(gesture.value(-px(1200.)), Some(180));
}
