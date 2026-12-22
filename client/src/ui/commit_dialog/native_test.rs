use super::*;
use crate::ui::repo_tabs::native_test::{click, double_click, measured};
use githalo::i18n::AppPreferences;
use gpui::{App, Keystroke, MouseButton};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

fn key(w: &Window, cx: &mut App, key: &'static str) {
    w.defer(cx, move |w, cx| {
        assert!(
            w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx),
            "unhandled {key}"
        );
    });
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_commit_file_actions() {
    use crate::ui::daily::tests::{init_test_repo, run_test_git};
    let (_repo, target) = init_test_repo();
    let root = target.root;
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/sample.txt"), "base\n").unwrap();
    run_test_git(&root, &["add", "src/sample.txt"]);
    run_test_git(&root, &["commit", "-qm", "base"]);
    std::fs::write(root.join("src/sample.txt"), "edit\n").unwrap();
    run_test_git(&root, &["add", "src/sample.txt"]);
    let db = tempfile::tempdir().unwrap();
    let previous = std::env::var_os("GITHALO_DB");
    // This ignored test runs in a dedicated process.
    unsafe { std::env::set_var("GITHALO_DB", db.path().join("test.sqlite3")) };
    let progress = Arc::new(AtomicUsize::new(0));
    let step = progress.clone();
    gpui_platform::application().with_quit_mode(gpui::QuitMode::Explicit).run(move |cx| {
        crate::ui::bind_keys(cx);
        let options = crate::ui::detached::options("Commit file actions".into(), None, cx);
        let opened = cx.open_window(options, |w, cx| cx.new(|cx| DesktopView::new(w,
            AppPreferences { start_working_tree: true, commit_staging_view: true, ..Default::default() }, None, cx)));
        let background = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = opened.await.unwrap();
            let mut initial_windows = 0;
            for _ in 0..180 {
                background.timer(Duration::from_millis(100)).await;
                let done = handle.update(cx, |v, w, cx| {
                    let phase = step.load(Ordering::Relaxed);
                    let message = || v.draft().unwrap().read(cx).text().to_owned();
                    match phase {
                        0 if v.workspace.ready => v.dispatch(Action::AddRepo { path: root.clone(), group: None }, cx),
                        1 if v.files_ready() && v.workspace.daily.changes.as_ref().is_some_and(|s| s.staged.len() == 1) => {
                            v.open_commit_dialog(w, cx);
                            v.draft().unwrap().clone().update(cx, |field, cx| field.set_text("fix: s".into(), cx));
                        }
                        2 if measured("commit-first-file") => key(w,cx,"ctrl-space"),
                        3 => key(w,cx,"down"),
                        4 => key(w,cx,"enter"),
                        5 if message() == "fix: src/sample.txt" => key(w,cx,"ctrl-z"),
                        6 if message() == "fix: s" => key(w,cx,"ctrl-space"),
                        7 => key(w,cx,"escape"),
                        8 if matches!(v.overlay, Some(Overlay::Dialog(Dialog::Commit(_)))) => key(w,cx,"ctrl-space"),
                        9 => key(w,cx,"tab"),
                        10 if message() == "fix: sample.txt" => {
                            initial_windows = cx.windows().len();
                            click("commit-first-file", MouseButton::Left, false, w, cx);
                        }
                        11 if matches!(&v.overlay, Some(Overlay::Dialog(Dialog::Commit(f))) if f.file_cursor == Some(0)) => {
                            click("commit-show-changes", MouseButton::Left, false, w, cx);
                        }
                        12 if cx.windows().len() == initial_windows + 1 => {
                            click("commit-first-file", MouseButton::Right, false, w, cx);
                        }
                        13 if measured("commit-file-show") => click("commit-file-show", MouseButton::Left, false, w, cx),
                        14 if cx.windows().len() == initial_windows + 2 => double_click("commit-first-file", w, cx),
                        15 if cx.windows().len() == initial_windows + 3 => {
                            assert_eq!(message(), "fix: sample.txt");
                            let form = v.commit_form_mut().unwrap();
                            assert!(form.excluded_staged.is_empty() && form.file_menu.is_none());
                        }
                        _ => return false,
                    }
                    step.fetch_add(1, Ordering::Relaxed);
                    phase == 15
                }).unwrap();
                if done { break; }
            }
            cx.update(|cx| cx.quit());
        }).detach();
    });
    unsafe {
        if let Some(value) = previous {
            std::env::set_var("GITHALO_DB", value)
        } else {
            std::env::remove_var("GITHALO_DB")
        }
    }
    assert_eq!(progress.load(Ordering::Relaxed), 16);
}
