use super::*;
use crate::ui::history;
use gpui::{Entity, Keystroke, MouseUpEvent, PlatformInput, UniformListScrollHandle};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

struct TestView {
    editor: Entity<CodeEditor>,
    patch: Rc<history::ParsedPatch>,
    scroll: UniformListScrollHandle,
    split: bool,
}

impl Render for TestView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = history::DiffSelectionHost {
            focus: self.patch.focus_handle(cx).clone(),
            on_activate: Rc::new(|patch, w, cx| patch.focus_handle(cx).focus(w, cx)),
            on_context_menu: Rc::new(|_, _, _, _, _, _| {}),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().h(px(230.)).flex_none().child(self.editor.clone()))
            .child(history::render_patch_view_with_options(
                "page-test",
                self.patch.clone(),
                self.split,
                &self.scroll,
                "a",
                "b",
                None,
                None,
                Some(host),
            ))
    }
}

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_page_keys() {
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let options = crate::ui::detached::options("GitHalo · Page keys".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                let editor = cx.new(|cx| {
                    CodeEditor::new(
                        "example.txt".into(),
                        "начало value\n".repeat(500),
                        1,
                        None,
                        true,
                        cx,
                    )
                });
                editor.update(cx, |ed, cx| {
                    ed.set_soft_wrap(false, cx);
                    ed.focus.focus(w, cx);
                    ed.move_caret("начало".len(), false, true, w, cx);
                });
                let diff = format!("@@ -1,500 +1,500 @@\n{}", " context line\n".repeat(500));
                cx.new(|_| TestView {
                    editor,
                    patch: Rc::new(history::ParsedPatch::for_path(
                        &diff,
                        Some(Path::new("a.txt")),
                    )),
                    scroll: UniformListScrollHandle::new(),
                    split: true,
                })
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                for step in 0..15 {
                    background.timer(Duration::from_millis(120)).await;
                    handle
                        .update(cx, |view, w, cx| {
                            let ed = view.editor.read(cx);
                            let layout = ed.layout.as_ref().unwrap();
                            let page = (f32::from(layout.bounds.size.height) / line_height_px())
                                .floor() as usize
                                - 1;
                            let pages = [0, 1, 2, 1, 0, 1];
                            let rows = page * pages[step.min(5)];
                            assert_eq!(ed.anchor, "начало".len());
                            if step >= 12 {
                                let key = if step == 12 {
                                    "ctrl-shift-end"
                                } else if step == 13 {
                                    assert_eq!(ed.caret, ed.text.len());
                                    assert_eq!(ed.selected_text(), &ed.text[ed.anchor..]);
                                    "ctrl-shift-home"
                                } else {
                                    assert_eq!(ed.caret, 0);
                                    assert_eq!(ed.selected_text(), "начало");
                                    return;
                                };
                                w.defer(cx, move |w, cx| {
                                    assert!(
                                        w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)
                                    );
                                });
                                return;
                            }
                            assert_eq!(ed.selected_text().matches('\n').count(), rows);
                            assert_eq!(ed.caret, rows * "начало value\n".len() + ed.anchor);
                            assert!(
                                layout
                                    .visible_lines
                                    .iter()
                                    .any(|line| line.line_idx == rows)
                            );
                            let scroll = view.scroll.0.borrow();
                            let offset = scroll.base_handle.offset().y;
                            if step >= 6 {
                                assert!(view.patch.is_focused(w));
                                assert_eq!(offset < px(0.), matches!(step, 7 | 10));
                            }
                            let key = match step {
                                0 | 1 | 4 => "shift-pagedown",
                                2 | 3 => "shift-pageup",
                                5 => {
                                    let bounds = scroll.base_handle.bounds();
                                    let position = point(
                                        bounds.center().x + bounds.size.width * 0.25,
                                        bounds.center().y,
                                    );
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
                                    return;
                                }
                                6 | 9 => "pagedown",
                                7 | 10 => "pageup",
                                8 => {
                                    view.split = false;
                                    cx.notify();
                                    return;
                                }
                                11 => {
                                    ed.focus.clone().focus(w, cx);
                                    return;
                                }
                                _ => return,
                            };
                            w.defer(cx, move |w, cx| {
                                assert!(w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx));
                            });
                        })
                        .unwrap();
                }
                finished.store(true, Ordering::Relaxed);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.load(Ordering::Relaxed));
}
