use super::*;
use githalo::project_files::filters::{Rule, Source, scan};
use std::sync::atomic::{AtomicBool, Ordering};

fn keys(w: &Window, cx: &mut App, key: &'static str, count: usize) {
    w.defer(cx, move |w, cx| {
        for _ in 0..count {
            assert!(w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx));
        }
    });
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_large_file_selection() {
    let temp = tempfile::tempdir().unwrap();
    let path = PathBuf::from("large.log");
    let record = format!("начало 🚀 {}\r\n", "sample ".repeat(42));
    let data = record.repeat(9000);
    std::fs::write(temp.path().join(&path), &data).unwrap();
    let source = Source::File {
        root: temp.path().into(),
        path: path.clone(),
    };
    let rule = Rule::new(
        SearchFilter {
            value: "начало".into(),
            flags: Flags::default(),
        },
        0,
    );
    let results = scan(source, &[rule], |_, _| true).unwrap().unwrap();
    let (page, text) = results.window(&results.page(0, 1).unwrap()[0]).unwrap();
    let start = page.offsets.len() - 3;
    let anchor = start * record.len() + "начало".len();
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let options =
                crate::ui::detached::options("GitHalo · Large selection".into(), None, cx);
            let opened = cx.open_window(options, move |w, cx| {
                let editor = cx.new(|cx| CodeEditor::new(path, text, 1, None, true, cx));
                editor.update(cx, |ed, cx| {
                    ed.set_file_page(Some(page));
                    ed.set_soft_wrap(false, cx);
                    ed.focus.focus(w, cx);
                    ed.move_caret(ed.line_starts[start] + "начало".len(), false, true, w, cx);
                });
                editor
            });
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let mut presses = 0;
                let mut visual_rows = 0;
                let mut rows_per_record = 0;
                let mut reverse_anchor = 0;
                for _ in 0..200 {
                    bg.timer(Duration::from_millis(70)).await;
                    let advanced = handle
                        .update(cx, |ed, w, cx| {
                            assert_eq!(ed.page_error(), None);
                            let Some(layout) = ed.layout.as_ref().filter(|_| ed.page_ready())
                            else {
                                return false;
                            };
                            let page = ed.pager.current.as_ref().unwrap();
                            if step < 9 {
                                assert_eq!(
                                    ed.file_anchor(page).unwrap().byte,
                                    anchor as u64,
                                    "anchor at step {step}"
                                );
                            }
                            let range = ed.selection_range(page).unwrap();
                            let expected =
                                normalize_newlines(&data[range.start as usize..range.end as usize]);
                            assert_eq!(page.read_selection(range.clone()).unwrap(), expected);
                            if ed.selection_bytes().is_none() {
                                assert_eq!(
                                    ed.pager.hidden_chars() + ed.selected_text().chars().count(),
                                    expected.chars().count()
                                );
                            }
                            let current = ed.line_index_at(ed.caret);
                            let line = ed
                                .page_line(current)
                                .expect("caret visible after page change");
                            match step {
                                0 | 3 => {
                                    assert!(range.is_empty());
                                    let height = line_height_px();
                                    let rows = (f32::from(layout.bounds.size.height) / height)
                                        .floor()
                                        as usize
                                        - 1;
                                    rows_per_record =
                                        (f32::from(line.height) / height).round() as usize;
                                    assert_eq!(rows_per_record > 1, step == 3);
                                    presses = (2 * start * rows_per_record).div_ceil(rows);
                                    visual_rows = presses * rows;
                                    keys(w, cx, "shift-pagedown", presses);
                                }
                                1 | 4 => {
                                    assert!(ed.pager.has_hidden_anchor());
                                    assert_eq!(
                                        page.base.unwrap() + current,
                                        start + visual_rows / rows_per_record
                                    );
                                    let h = px(line_height_px());
                                    let pos = line
                                        .shaped
                                        .position_for_index(ed.caret - line.byte_start, h)
                                        .unwrap();
                                    assert_eq!(
                                        (pos.y / h).round() as usize,
                                        visual_rows % rows_per_record
                                    );
                                    keys(w, cx, "shift-pageup", presses);
                                }
                                2 => {
                                    assert!(range.is_empty());
                                    ed.set_soft_wrap(true, cx);
                                }
                                5 => {
                                    assert!(range.is_empty());
                                    keys(w, cx, "ctrl-shift-end", 1);
                                }
                                6 => {
                                    assert_eq!(range, anchor as u64..data.len() as u64);
                                    assert!(expected.ends_with('\n'));
                                    keys(w, cx, "ctrl-shift-home", 1);
                                }
                                7 => {
                                    assert_eq!(range, 0..anchor as u64);
                                    keys(w, cx, "ctrl-shift-end", 1);
                                }
                                8 => {
                                    assert_eq!(range, anchor as u64..data.len() as u64);
                                    keys(w, cx, "pageup", 1);
                                }
                                9 => {
                                    assert!(range.is_empty() && !ed.pager.has_hidden_anchor());
                                    // The last window was reached by byte offset, without a line index.
                                    assert_eq!(page.base, None);
                                    reverse_anchor = page.offsets[2] + "начало".len() as u64;
                                    ed.move_caret(
                                        ed.line_starts[2] + "начало".len(),
                                        false,
                                        true,
                                        w,
                                        cx,
                                    );
                                    keys(w, cx, "shift-pageup", presses);
                                }
                                10 => {
                                    assert_eq!(range.end, reverse_anchor);
                                    assert!(ed.pager.has_hidden_anchor());
                                    keys(w, cx, "shift-pagedown", presses);
                                }
                                _ => {
                                    assert_eq!(range, reverse_anchor..reverse_anchor);
                                    assert!(!ed.pager.has_hidden_anchor());
                                }
                            }
                            true
                        })
                        .unwrap();
                    if advanced {
                        step += 1;
                    }
                    if step == 12 {
                        break;
                    }
                }
                finished.store(step == 12, Ordering::Relaxed);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::Relaxed));
}
