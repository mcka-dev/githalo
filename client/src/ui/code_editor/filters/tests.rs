use super::*;

fn make_rule(value: &str) -> Rule {
    Rule::new(
        SearchFilter {
            value: value.into(),
            flags: Flags::default(),
        },
        0,
    )
}

#[test]
fn colored_rows_follow_the_match_across_utf8_clipping_and_recoloring() {
    let line = format!("{}🚀🔋fault later", "漢".repeat(MAX_SHAPED_LINE_BYTES));
    let mut f = FileFilters {
        rules: vec![make_rule("fault"), make_rule("later")],
        ..Default::default()
    };
    let result = filters::scan(Source::Buffer(line.clone()), &f.rules, |_, _| true)
        .unwrap()
        .unwrap();
    f.result = Some(Arc::new(result));
    let (from, style) = f.line_style(&line);
    assert!(from > 0);
    assert!(clamp_shaped_line(&line[from..]).contains("fault"));
    assert_eq!(style, Some((0, f.rules[0].colors)));
    f.rules[0].colors.foreground = 0x456789;
    assert_eq!(f.line_style(&line).1.unwrap().1.foreground, 0x456789);
    assert_eq!(f.line_style("adjacent"), (0, None));
}

#[test]
fn wrapped_filter_jumps_follow_the_exact_visual_row_after_large_scrolls() {
    let h = px(19.);
    let viewport = h * 9.;
    let mut rules = vec![make_rule("Alpha"), make_rule("Beta")];
    rules[1].colors.background = 0x822d3d;
    let records = ["🚀 Alpha", "ordinary", "🚀 Beta"];
    let index = filters::scan(Source::Buffer(records.join("\n")), &rules, |_, _| true)
        .unwrap()
        .unwrap();
    let f = FileFilters {
        rules,
        result: Some(Arc::new(index)),
        ..Default::default()
    };
    let len = 70_002;
    let mut rows = wrap::WrapHeights::new(vec![h * 3.; len], h);
    for (target, offset) in [
        (69000, 0),
        (2, 46),
        (len - 1, 25),
        (30000, 47),
        (0, 0),
        (30002, 36),
    ] {
        let mut scroll = if target > len / 2 {
            px(0.)
        } else {
            rows.total() - viewport
        };
        let (visible, lines) = rows.measure_visible(
            &mut scroll,
            viewport,
            Some((target, h * offset as f32, h * offset as f32)),
            |i| {
                let (_, style) = f.line_style(records[i % 3]);
                (
                    if style.is_some() { h * 48. } else { h },
                    (i, style.map(|(_, c)| c.background)),
                )
            },
        );
        assert!(visible.contains(&target));
        let y = rows.top(target) + h * offset as f32 - scroll;
        assert!(y >= px(0.) && y + h <= viewport, "{target} at {y:?}");
        assert_eq!(visible.len(), lines.len());
        for (i, (actual, bg)) in visible.zip(lines) {
            assert_eq!(actual, i);
            assert_eq!(
                bg,
                [
                    Some(f.rules[0].colors.background),
                    None,
                    Some(f.rules[1].colors.background)
                ][i % 3]
            );
        }
    }
}

#[test]
fn match_stays_visible_when_wrap_width_and_viewport_height_change() {
    let h = px(20.);
    let target = 60_005;
    let mut scroll = px(0.);
    // Each width changes both the estimated heights above the result and
    // the visual rows occupied by the match within the same long record.
    for (estimate, viewport_rows, first, last) in [
        (4., 10., 19., 20.),
        (1., 8., 0., 0.),
        (7., 4., 32., 35.),
        (2., 2., 9., 10.),
        (6., 1., 12., 15.),
    ] {
        let viewport = h * viewport_rows;
        let mut rows = wrap::WrapHeights::new(vec![h * estimate; 70_002], h);
        let (visible, rendered) = rows.measure_visible(
            &mut scroll,
            viewport,
            Some((target, h * first, h * last)),
            |i| (if i == target { h * 48. } else { h * 2. }, i),
        );
        assert!(visible.contains(&target));
        assert!(visible.eq(rendered));
        let top = rows.top(target) - scroll;
        assert!(top + h * first >= px(0.));
        let end = if last - first < viewport_rows {
            last
        } else {
            first
        };
        assert!(top + h * (end + 1.) <= viewport);
    }
}

#[test]
fn unwrapped_match_keeps_both_edges_visible_when_width_shrinks() {
    let mut scroll = px(0.);
    for width in [430., 100., 40., 250.] {
        scroll = wrap::reveal_selection(scroll, px(width), px(1200.), px(1240.), px(0.), px(28.));
        assert!(scroll <= px(1200.) && scroll + px(width) >= px(1240.));
    }
    // A selection wider than the viewport must keep the active edge visible.
    for (caret, anchor) in [(1200., 1400.), (1400., 1200.)] {
        scroll = wrap::reveal_selection(scroll, px(100.), px(caret), px(anchor), px(0.), px(28.));
        assert!(scroll <= px(caret) && scroll + px(100.) >= px(caret));
    }
}

#[test]
fn revealing_near_start_still_fills_viewport_after_estimates_shrink() {
    let h = px(20.);
    let viewport = h * 12.;
    let mut layout = wrap::WrapHeights::new(vec![h * 20.; 100], h);
    let mut scroll = px(0.);
    let (visible, lines) =
        layout.measure_visible(&mut scroll, viewport, Some((1, px(0.), px(0.))), |i| (h, i));
    assert_eq!(scroll, px(0.));
    assert!(layout.top(visible.end) >= viewport);
    assert!(visible.eq(lines));
}

#[test]
fn replacing_a_request_revokes_the_previous_worker() {
    let mut f = FileFilters {
        token: Some(Arc::new(1.into())),
        activity: Activity::Scan,
        progress: 87,
        error: Some(String::new()),
        ..Default::default()
    };
    let token = Arc::downgrade(f.token.as_ref().unwrap());
    let generation = f.generation;
    assert_ne!(generation, f.reset_task());
    assert!(token.upgrade().is_none());
    assert!(!f.busy() && f.error.is_none());
    assert_eq!(f.progress, 0);
}

#[cfg(windows)]
#[test]
fn headless_editor_reindexes_edits_paginates_and_maps_the_clicked_utf8_range() {
    use std::sync::atomic::AtomicBool;
    let passed = Arc::new(AtomicBool::new(false));
    let done = passed.clone();
    gpui_platform::headless()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            let editor = cx.new(|cx| {
                let mut ed = CodeEditor::new("log.txt".into(), "old".into(), 0, None, false, cx);
                ed.init_filters(PathBuf::new(), "k".into(), vec![make_rule("old")], cx);
                ed.filters.rules = vec![make_rule("fault")];
                ed.text = "🚀 Fault\n".repeat(PAGE + 1);
                ed.rebuild_text_caches(true, cx);
                ed.update_file_find(
                    "F[a-z]+".into(),
                    Flags {
                        regex: true,
                        case: true,
                        word: true,
                    },
                    None,
                    cx,
                );
                ed
            });
            cx.spawn(async move |cx| {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut requested = false;
                while Instant::now() < deadline {
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                    let finished = cx.update(|cx| {
                        editor.update(cx, |ed, cx| {
                            if ed.filters.busy() || ed.find_pending() {
                                return false;
                            }
                            if !requested {
                                requested = true;
                                ed.filters_page(PAGE, cx);
                                return false;
                            }
                            if let Some(row) = ed.filters.rows.first()
                                && let Some((line, target)) = ed.result_target(row)
                            {
                                done.store(
                                    ed.is_dirty()
                                        && line == PAGE
                                        && &ed.text[target] == "Fault"
                                        && ed.find_matches.len() == PAGE + 1
                                        && ed.filters.rows.len() == 1
                                        && ed.filters.start == PAGE
                                        && ed.filters.error.is_none(),
                                    Ordering::Relaxed,
                                );
                            }
                            true
                        })
                    });
                    if finished {
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(passed.load(Ordering::Relaxed));
}
