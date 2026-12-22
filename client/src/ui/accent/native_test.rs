use super::*;
use crate::ui::{
    bind_keys, detached,
    repo_tabs::native_test::{click, measured},
};
use gpui::MouseButton;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

#[test]
#[ignore = "Requires a Windows desktop and a separate GPUI process"]
fn native_accent_switches_and_preserves_last_valid_custom_color() {
    let dir = tempfile::tempdir().unwrap();
    // Isolate both preferences.ini and the workspace database in this test process.
    unsafe {
        std::env::set_var("GITHALO_DB", dir.path().join("test.sqlite3"));
    }
    let progress = Arc::new(AtomicUsize::new(0));
    let finished = progress.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            bind_keys(cx);
            let opened = cx.open_window(
                detached::options("GitHalo · Accent".into(), None, cx),
                |w, cx| cx.new(|cx| DesktopView::new(w, Default::default(), None, cx)),
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut step = 0;
                let mut system_brand = 0;
                let mut custom_brand = 0;
                for _ in 0..100 {
                    bg.timer(Duration::from_millis(100)).await;
                    handle
                        .update(cx, |v, w, cx| {
                            let button = |i: usize| ("settings-accent", i);
                            match step {
                                0 if v.workspace.ready
                                    && v.accent.system.is_some()
                                    && v.accent.watcher.is_some() =>
                                {
                                    system_brand = theme().brand;
                                    v.open_settings_dialog(w, cx);
                                }
                                1 if measured(button(2)) => {
                                    click(button(2), MouseButton::Left, false, w, cx)
                                }
                                2 if v.accent.mode == AccentPreference::Custom
                                    && v.accent.watcher.is_none() =>
                                {
                                    v.accent.input.update(cx, |field, cx| {
                                        field.set_text("#FA1285".into(), cx)
                                    });
                                }
                                3 if v.accent.custom == 0xfa1285 => {
                                    custom_brand = theme().brand;
                                    v.accent
                                        .input
                                        .update(cx, |field, cx| field.set_text("#123".into(), cx));
                                }
                                4 if theme().brand == custom_brand
                                    && v.accent.custom == 0xfa1285 =>
                                {
                                    click(button(1), MouseButton::Left, false, w, cx)
                                }
                                5 if v.accent.mode == AccentPreference::GitHalo
                                    && theme().brand != custom_brand =>
                                {
                                    click(button(0), MouseButton::Left, false, w, cx)
                                }
                                6 if v.accent.mode == AccentPreference::System
                                    && v.accent.watcher.is_some()
                                    && theme().brand == system_brand => {}
                                _ => return,
                            }
                            step += 1;
                            finished.store(step, Ordering::Relaxed);
                        })
                        .unwrap();
                    if step == 7 {
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert_eq!(progress.load(Ordering::Relaxed), 7);
}
