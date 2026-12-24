use super::*;

#[test]
#[ignore = "Runs an isolated GPUI window on the Windows desktop"]
fn native_graph_rewrite() {
    use crate::ui::daily::tests::{init_test_repo, run_test_git};
    use std::{
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    const REPO: &str = "GITHALO_GRAPH_TEST_REPO";
    let Some(path) = std::env::var_os(REPO) else {
        let (_repo, target) = init_test_repo();
        let profile = tempfile::tempdir().unwrap();
        let root = &target.root;
        for name in ["base", "one", "two", "three"] {
            std::fs::write(root.join(name), name).unwrap();
            run_test_git(root, &["add", name]);
            run_test_git(root, &["commit", "-m", name]);
        }
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let tree = git(&["rev-parse", "HEAD^{tree}"]);
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "native_graph_rewrite",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(REPO, root)
            .env("GITHALO_DB", profile.path().join("graph.sqlite3"))
            .env("GIT_CONFIG_GLOBAL", profile.path().join("global"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(git(&["rev-parse", "HEAD^{tree}"]), tree);
        assert_eq!(git(&["log", "--format=%s"]), "one\ncombined\nbase");
        assert_eq!(
            git(&["show", "-s", "--format=%B", "HEAD~1"]),
            "combined\n\nthree + two"
        );
        assert_eq!(git(&["show", "-s", "--format=%an", "HEAD~1"]), "UI Test");
        assert_eq!(
            git(&["show", "-s", "--format=%an <%ae>", "HEAD"]),
            "Edited <edit@example.test>"
        );
        assert_eq!(
            git(&["ls-tree", "--name-only", "HEAD~1"]),
            "base\nthree\ntwo"
        );
        assert!(git(&["status", "--porcelain"]).is_empty());
        return;
    };
    let root = std::path::PathBuf::from(path);
    let done = Arc::new(AtomicUsize::new(0));
    let phase = done.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let opened = cx.open_window(
                crate::ui::detached::options("GitHalo · Graph".into(), None, cx),
                |w, cx| cx.new(|cx| DesktopView::new(w, Default::default(), None, cx)),
            );
            let bg = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                for _ in 0..400 {
                    bg.timer(Duration::from_millis(100)).await;
                    handle
                        .update(cx, |v, w, cx| {
                            if !advance(v, w, cx, &root, phase.load(Ordering::Relaxed)) {
                                return;
                            }
                            phase.fetch_add(1, Ordering::Relaxed);
                        })
                        .unwrap();
                    if phase.load(Ordering::Relaxed) == 13 {
                        break;
                    }
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert_eq!(done.load(Ordering::Relaxed), 13);
}

fn advance(
    v: &mut DesktopView,
    w: &mut Window,
    cx: &mut Context<DesktopView>,
    root: &std::path::Path,
    step: usize,
) -> bool {
    let active = v.active_worktree().is_some_and(|t| t.root == root);

    match step {
        0 if v.workspace.ready => v.dispatch(
            Action::AddRepo {
                path: root.to_path_buf(),
                group: None,
            },
            cx,
        ),
        1 | 3 | 6 | 9
            if active
                && v.daily_can_write()
                && v.active_branch_snapshot().is_some()
                && v.workspace.commits.len() == 4
                && v.can_start_repo_op() =>
        {
            let page = &v.workspace.commits;
            if step > 1
                && !page
                    .iter()
                    .any(|c| c.subject == "one" && c.author == "Edited")
            {
                return false;
            }
            let (src, dst) = if step == 9 {
                if page[0].subject != "two" {
                    return false;
                }
                assert_eq!(
                    page.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(),
                    ["two", "one", "three", "base"]
                );
                ("two", "three")
            } else {
                ("three", "one")
            };
            let first = page.iter().position(|c| c.subject == dst).unwrap();
            let last = page.iter().position(|c| c.subject == src).unwrap();
            if step == 1 {
                v.open_author(page[first].oid.clone(), w, cx);
            } else {
                let offset = usize::from(v.log_has_worktree(cx));
                let scroll = v.log_scroll.0.borrow();
                let Some(size) = scroll.last_item_size else {
                    return false;
                };
                let bounds = scroll.base_handle.bounds();
                let h = size.contents.height / (page.len() + offset) as f32;
                let position = gpui::point(
                    bounds.center().x,
                    bounds.top()
                        + scroll.base_handle.offset().y
                        + h * ((offset + last) as f32 + 0.5),
                );
                crate::ui::repo_tabs::native_test::drag_down(
                    position,
                    h * (first as f32 - last as f32),
                    w,
                    cx,
                );
            }
        }
        2 | 4 | 7 | 10 => {
            let Some(Overlay::Dialog(Dialog::InteractiveRebase(f))) = &v.overlay else {
                return false;
            };
            if f.rows.is_empty() {
                return false;
            }
            if step == 2 {
                assert!(f.rows[0].kind == InteractiveRowKind::EditAuthor);
                let input = f.rows[0].message_input.clone().unwrap();
                assert_eq!(input.read(cx).text(), "UI Test <ui@example.test>");
                input.update(cx, |t, cx| t.restore_text("invalid".into(), cx));
                v.submit_interactive_rebase(w, cx);
                assert!(
                    matches!(&v.overlay,Some(Overlay::Dialog(Dialog::InteractiveRebase(f))) if f.error.is_some())
                );
                input.update(cx, |t, cx| {
                    t.restore_text("Edited <edit@example.test>".into(), cx)
                });
                v.submit_interactive_rebase(w, cx);
            } else {
                assert!(matches!(f.intent, Rewrite::Drag { .. }));
                v.submit_interactive_rebase(w, cx);
                v.choose_graph_action(step == 10, cx);
            }
        }
        5 | 8 | 11 => {
            let Some(Overlay::Dialog(Dialog::InteractiveRebase(f))) = &v.overlay else {
                panic!("missing plan")
            };
            let subjects = f
                .rows
                .iter()
                .map(|r| r.original_subject.as_str())
                .collect::<Vec<_>>();
            if step != 11 {
                assert_eq!(subjects, ["three", "one", "two"]);
                if step == 5 {
                    v.close_overlay(w, cx);
                } else {
                    v.submit_interactive_rebase(w, cx);
                }
            } else {
                assert_eq!(subjects, ["three", "two", "one"]);
                assert!(f.rows[1].kind == InteractiveRowKind::Squash);
                let input = f.rows[1].message_input.clone().unwrap();
                assert_eq!(input.read(cx).text(), "three\n\ntwo");
                input.update(cx, |t, cx| {
                    t.restore_text("combined\n\nthree + two".into(), cx)
                });
                v.submit_interactive_rebase(w, cx);
            }
        }
        12 if active
            && v.daily_can_write()
            && v.workspace.commits.iter().any(|c| c.subject == "combined") =>
        {
            w.remove_window()
        }
        _ => return false,
    }

    true
}
