use super::*;
use githalo::i18n::AppPreferences;
use gpui::{
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, point,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn record(index: usize) -> String {
    let tag = ["Alpha", "plain", "Beta"][index % 3];
    let repeat = if index == 6005 { 210 } else { 12 + index % 19 };
    format!(
        "2026-12-11 09:49:07.192 info: {index:05} 🚀 {} {tag} {}",
        "data ".repeat(if index == 6005 { 44 } else { index % 11 }),
        "запись payload ".repeat(repeat)
    )
}

fn check_rows(ed: &CodeEditor) -> Option<usize> {
    let mut first = None;
    for (number, text, bg, wrapped) in ed.visible_filter_rows() {
        let index = number - 1;
        assert_eq!(text, record(index));
        let expected = match index % 3 {
            0 => Some(ed.filters.rules[0].colors.background),
            2 => Some(ed.filters.rules[1].colors.background),
            _ => None,
        };
        assert_eq!(bg, expected, "wrong filter at {number}");
        if wrapped || !ed.soft_wrap() {
            first.get_or_insert(number);
        }
    }
    first
}

fn scroll_burst(
    events: usize,
    position: gpui::Point<gpui::Pixels>,
    dy: f32,
    w: &Window,
    cx: &mut Context<DesktopView>,
) {
    w.defer(cx, move |w, cx| {
        for _ in 0..events {
            w.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy / events as f32))),
                    ..Default::default()
                }),
                cx,
            );
        }
    });
}

fn click_result(
    handle: &gpui::UniformListScrollHandle,
    index: usize,
    w: &Window,
    cx: &mut Context<DesktopView>,
) -> bool {
    let scroll = handle.0.borrow();
    let Some(item) = scroll.base_handle.bounds_for_item(index) else {
        return false;
    };
    let bounds = scroll.base_handle.bounds();
    let position = point(
        bounds.center().x,
        item.center().y + scroll.base_handle.offset().y,
    );
    if !bounds.contains(&position) {
        return false;
    }
    w.defer(cx, move |w, cx| {
        w.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }),
            cx,
        );
        w.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                first_mouse: false,
                modifiers: Default::default(),
            }),
            cx,
        );
        w.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    });
    true
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_files_filters_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    assert!(
        std::process::Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let path = PathBuf::from("sample.log");
    let mut data = "normal message 0123456789ABCDEFGHIJKLMN\r\n".repeat(60000);
    data.push_str("🚀 Fault: last\r\n");
    std::fs::write(root.join(&path), data).unwrap();
    std::fs::write(root.join("guide.md"), "# Guide\n🚀 Fault\nFaulted\n").unwrap();
    let log = (0..7200).map(record).collect::<Vec<_>>().join("\r\n");
    assert!(log.len() > githalo::project_files::MAX_PREVIEW_BYTES);
    let mid = log.len() / 2;
    let middle = record(
        log.as_bytes()[..mid]
            .iter()
            .filter(|&&b| b == b'\n')
            .count(),
    );
    std::fs::write(root.join("wrap.log"), log).unwrap();
    let csharp = format!("/*\n{}*/\npublic int Count = 42;", "comment\n".repeat(8192));
    std::fs::write(root.join("Service.cs"), csharp).unwrap();
    let xml = format!(
        "<?xml version=\"1.0\"?>\r\n{}<end name=\"value\" />",
        "<value />\r\n".repeat(200000)
    );
    std::fs::write(root.join("data.txt"), xml).unwrap();
    let previous = std::env::var_os("GITHALO_DB");
    // Run in a separate process with its own preferences and workspace.
    unsafe {
        std::env::set_var("GITHALO_DB", dir.path().join("test.sqlite3"));
    }
    assert_eq!(
        AppPreferences::default_path(),
        dir.path().join("preferences.ini")
    );
    let step = Arc::new(AtomicUsize::new(0));
    let finished = step.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let options = crate::ui::detached::options("GitHalo · Filters test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                cx.new(|cx| DesktopView::new(w, AppPreferences::default(), None, cx))
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut previous_rows = None;
                let mut resizing_from = None;
                for _ in 0..250 {
                    background.timer(Duration::from_millis(80)).await;
                    let done = handle
                        .update(cx, |v, w, cx| {
                            let phase = step.load(Ordering::Relaxed);
                            match phase {
                                0 if v.workspace.ready => v.dispatch(
                                    Action::AddRepo {
                                        path: root.clone(),
                                        group: None,
                                    },
                                    cx,
                                ),
                                1 if v.workspace.selected.is_some() => {
                                    v.show_repo_view(Panel::ProjectFiles, cx)
                                }
                                2 if v.workspace.panel == Panel::ProjectFiles => {
                                    v.open_project_file_tab(path.clone(), true, w, cx)
                                }
                                3 if v.active_editor().is_some() => {
                                    v.open_editor_find_bar(false, Some("Fault".into()), w, cx);
                                }
                                4 => v.add_current_filter(w, cx),
                                5..=8 => {
                                    let Some(e) = v.active_editor() else {
                                        return false;
                                    };
                                    let ed = e.read(cx);
                                    let f = &ed.filters;
                                    if f.busy() || f.rows.len() != 1 || !f.side || !f.bottom {
                                        return false;
                                    }
                                    match phase {
                                        5 => {
                                            let row = f.rows[0].clone();
                                            e.update(cx, |ed, cx| {
                                                ed.set_soft_wrap(true, cx);
                                                ed.filter_jump(row, w, cx);
                                            });
                                        }
                                        6 if ed.selected_text() == "Fault"
                                            && ed.rendered_filter_row(60001)
                                                == Some(f.rules[0].colors.background) =>
                                        {
                                            let d = v.file_viewer_ui.filter_draft.as_ref().unwrap();
                                            d.colors[1].update(cx, |f, cx| {
                                                f.set_text("#78CD9A".into(), cx)
                                            });
                                            v.save_filter_draft(cx);
                                        }
                                        7 if ed.rendered_filter_row(60001) == Some(0x78cd9a) => {
                                            e.update(cx, |ed, cx| ed.filter_back(w, cx));
                                        }
                                        8 if !f.paged
                                            && ed.cursor_line_col() == (1, 1)
                                            && !ed.is_dirty()
                                            && ed.is_read_only() =>
                                        {
                                            if !v.change_filters(Change::Remove(0), cx) {
                                                return false;
                                            }
                                        }
                                        _ => return false,
                                    }
                                }
                                9 if v
                                    .active_editor()
                                    .is_some_and(|e| e.read(cx).filters.rows.is_empty())
                                    && v.file_viewer_ui.saved_filters.is_empty() =>
                                {
                                    v.file_viewer_ui.find_flags.word = true;
                                    v.open_editor_find_bar(false, Some("Fault".into()), w, cx);
                                    v.open_project_file_tab("guide.md".into(), true, w, cx);
                                }
                                10 if v.workspace.active_project_file.as_deref()
                                    == Some(Path::new("guide.md"))
                                    && v.active_editor().is_some_and(|e| {
                                        e.read(cx).matches_file_query(
                                            "Fault",
                                            v.file_viewer_ui.find_flags,
                                        )
                                    }) =>
                                {
                                    v.add_current_filter(w, cx);
                                }
                                11 => {
                                    let Some(e) = v.active_editor() else {
                                        return false;
                                    };
                                    let f = &e.read(cx).filters;
                                    if f.busy()
                                        || f.rows.len() != 1
                                        || f.rows[0].line != 1
                                        || !f.rules[0].search.flags.word
                                    {
                                        return false;
                                    }
                                    let row = f.rows[0].clone();
                                    e.update(cx, |ed, cx| ed.filter_jump(row, w, cx));
                                }
                                12 if v.active_editor().is_some_and(|e| {
                                    e.read(cx).selected_text() == "Fault"
                                        && e.read(cx).rendered_filter_row(2).is_some()
                                }) =>
                                {
                                    v.open_project_file_tab("wrap.log".into(), true, w, cx);
                                }
                                13 if v.workspace.active_project_file.as_deref()
                                    == Some(Path::new("wrap.log"))
                                    && v.active_editor().is_some() =>
                                {
                                    let ed = v.active_editor().unwrap();
                                    ed.update(cx, |ed, cx| ed.set_soft_wrap(true, cx));
                                    for term in ["Alpha", "Beta"] {
                                        v.open_editor_find_bar(false, Some(term.into()), w, cx);
                                        v.add_current_filter(w, cx);
                                    }
                                }
                                14..=23 => {
                                    let Some(editor) = v.active_editor() else {
                                        return false;
                                    };
                                    let ed = editor.read(cx);
                                    let f = &ed.filters;
                                    if f.busy() || f.rules.len() != 2 || f.rows.len() != PAGE {
                                        return false;
                                    }
                                    let Some((bounds, _)) = ed.filter_viewport() else {
                                        return false;
                                    };
                                    let position = bounds.center();
                                    let Some(first) = check_rows(ed) else {
                                        return false;
                                    };
                                    // A wrapped line can remain at the top when the next
                                    // page reveals a new line at the bottom.
                                    let rows = (first, ed.visible_filter_rows().last().unwrap().0);
                                    if !ed.page_ready() || previous_rows == Some(rows) {
                                        return false;
                                    }
                                    previous_rows = Some(rows);
                                    if phase < 23 {
                                        let dy = [
                                            -80000., -90000., 130000., -1e8, 1e8, -60000., -90000.,
                                            70000., -1e8,
                                        ][phase - 14];
                                        scroll_burst(4, position, dy, w, cx);
                                    } else {
                                        editor.update(cx, |ed, cx| ed.filters_page(4000, cx));
                                    }
                                }
                                24..=34 => {
                                    let Some(editor) = v.active_editor() else {
                                        return false;
                                    };
                                    let ed = editor.read(cx);
                                    let f = &ed.filters;
                                    if f.busy() || f.start != 4000 {
                                        return false;
                                    }
                                    let scroll = f.scroll.clone();
                                    if phase == 24 {
                                        if !click_result(&scroll, 3, w, cx) {
                                            return false;
                                        }
                                    } else if phase == 33 {
                                        if !click_result(&scroll, 1, w, cx)
                                            || !click_result(&scroll, 2, w, cx)
                                        {
                                            return false;
                                        }
                                    } else {
                                        if !f.paged {
                                            return false;
                                        }
                                        let Some((bounds, visible)) = ed.filter_viewport() else {
                                            return false;
                                        };
                                        if resizing_from == Some(bounds.size) {
                                            return false;
                                        }
                                        resizing_from = None;
                                        let (number, tag, rule) = if phase < 33 {
                                            (6006, "Beta", 1)
                                        } else {
                                            (6004, "Alpha", 0)
                                        };
                                        assert_eq!(
                                            ed.cursor_line_col().0 + f.base,
                                            number,
                                            "unexpected click target"
                                        );
                                        assert_eq!(ed.selected_text(), tag);
                                        // Wait for the wrap toggle to reach the painted line.
                                        if ed
                                            .visible_filter_rows()
                                            .find(|r| r.0 == number)
                                            .is_some_and(|r| r.3 != ed.soft_wrap())
                                        {
                                            return false;
                                        }
                                        assert!(
                                            visible,
                                            "match offscreen at phase {phase}, {bounds:?}"
                                        );
                                        check_rows(ed).unwrap();
                                        assert_eq!(
                                            ed.rendered_filter_row(number),
                                            Some(f.rules[rule].colors.background)
                                        );
                                        // Wait for a painted frame with the new geometry before
                                        // checking the next step. Windows resizes asynchronously.
                                        let mut size = w.viewport_size();
                                        match phase {
                                            25 | 30 => editor
                                                .update(cx, |ed, cx| ed.set_soft_wrap(false, cx)),
                                            26 | 32 => editor
                                                .update(cx, |ed, cx| ed.set_soft_wrap(true, cx)),
                                            27..=29 | 31 => {
                                                resizing_from = Some(bounds.size);
                                                match phase {
                                                    27 => size.width += px(340.),
                                                    28 => size.width -= px(260.),
                                                    29 => size.height -= bounds.size.height * 0.4,
                                                    _ => size.width -= px(80.),
                                                }
                                                w.resize(size);
                                            }
                                            // Stop at the page boundary. An additional wheel
                                            // event here would fetch the preceding page.
                                            34 => scroll_burst(1, bounds.center(), 1e8, w, cx),
                                            _ => unreachable!(),
                                        }
                                    }
                                }
                                35 | 36 => {
                                    // A manual scroll away must survive subsequent reflow.
                                    let Some(editor) = v.active_editor() else {
                                        return false;
                                    };
                                    let ed = editor.read(cx);
                                    let Some((bounds, visible)) = ed.filter_viewport() else {
                                        return false;
                                    };
                                    if phase == 35 {
                                        if check_rows(ed) != Some(ed.filters.base + 1) {
                                            return false;
                                        }
                                        resizing_from = Some(bounds.size);
                                        let mut size = w.viewport_size();
                                        size.width += px(140.);
                                        w.resize(size);
                                    } else if resizing_from == Some(bounds.size) {
                                        return false;
                                    } else {
                                        assert_eq!(ed.selected_text(), "Alpha");
                                        assert!(!visible);
                                        assert_eq!(check_rows(ed), Some(ed.filters.base + 1));
                                    }
                                }
                                37..=40 => {
                                    let editor = v.active_editor().unwrap();
                                    let ed = editor.read(cx);
                                    if !ed.page_ready() || ed.filter_viewport().is_none() {
                                        return false;
                                    }
                                    assert_eq!(ed.page_error(), None);
                                    if phase != 37 {
                                        let target = match phase {
                                            38 => &middle,
                                            39 => &record(7199),
                                            _ => &record(0),
                                        };
                                        assert!(ed.visible_filter_rows().any(|r| r.1 == target));
                                        assert!(ed.current_line_colored(target));
                                    }
                                    if phase == 40 {
                                        v.open_project_file_tab("Service.cs".into(), true, w, cx);
                                    } else {
                                        editor.update(cx, |ed, cx| match phase {
                                            37 => {
                                                ed.document_edge(true, w, cx);
                                                ed.seek_fraction(0.5, w, cx);
                                            }
                                            38 => ed.document_edge(true, w, cx),
                                            _ => ed.document_edge(false, w, cx),
                                        });
                                    }
                                }
                                41..=44 => {
                                    let expected =
                                        if phase < 43 { "Service.cs" } else { "data.txt" };
                                    if v.workspace.active_project_file.as_deref()
                                        != Some(Path::new(expected))
                                    {
                                        return false;
                                    }
                                    let Some(editor) = v.active_editor() else {
                                        return false;
                                    };
                                    if phase == 41 || phase == 43 {
                                        editor.update(cx, |ed, cx| ed.document_edge(true, w, cx));
                                    } else {
                                        let target = if phase == 42 {
                                            "public int Count = 42;"
                                        } else {
                                            "<end name=\"value\" />"
                                        };
                                        let ed = editor.read(cx);
                                        if !ed.page_ready()
                                            || !ed.current_line_colored(target)
                                            || !ed.visible_filter_rows().any(|r| r.1 == target)
                                        {
                                            return false;
                                        }
                                        if phase == 44 {
                                            assert_eq!(ed.language_label(), "XML");
                                            assert!(ed.uses_crlf());
                                            return true;
                                        }
                                        assert_eq!(ed.cursor_line_col().0, 8195);
                                        v.open_project_file_tab("data.txt".into(), true, w, cx);
                                    }
                                }
                                _ => return false,
                            }
                            step.fetch_add(1, Ordering::Relaxed);
                            false
                        })
                        .unwrap();
                    if done {
                        step.store(45, Ordering::Relaxed);
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    unsafe {
        if let Some(value) = previous {
            std::env::set_var("GITHALO_DB", value)
        } else {
            std::env::remove_var("GITHALO_DB")
        }
    }
    assert_eq!(
        finished.load(Ordering::Relaxed),
        45,
        "native filter workflow stopped"
    );
}
