use super::*;
use githalo::i18n::AppPreferences;
use gpui::{Bounds, MouseMoveEvent, PlatformInput};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

thread_local! {
    static BANNERS: RefCell<BTreeMap<usize, [Bounds<Pixels>; 3]>> = RefCell::default();
    static TOOLTIP: RefCell<Option<(gpui::SharedString, Bounds<Pixels>)>> = const { RefCell::new(None) };
}

pub(super) fn record_tooltip(text: gpui::SharedString, bounds: Bounds<Pixels>) {
    TOOLTIP.set(Some((text, bounds)));
}

pub(super) fn record_label(count: usize, bounds: Vec<Bounds<Pixels>>) {
    BANNERS.with_borrow_mut(|b| b.entry(count).or_default()[0] = bounds[1]);
}

pub(super) fn record_actions(count: usize, bounds: Vec<Bounds<Pixels>>) {
    BANNERS.with_borrow_mut(|b| b.entry(count).or_default()[1..].copy_from_slice(&bounds));
}

fn check_layout(w: &Window, width: f32, text: &str, [label, add, ignore]: [Bounds<Pixels>; 3]) {
    let mut run = w.text_style().to_run(text.len());
    run.font.weight = FontWeight::MEDIUM;
    // Allow a pixel for rounding from device coordinates at fractional DPI.
    let wrapped = w
        .text_system()
        .shape_text(
            text.to_owned().into(),
            px(11.),
            &[run],
            Some(label.size.width + px(1.)),
            None,
        )
        .unwrap();
    assert!(wrapped[0].size(px(14.)).height <= label.size.height + px(1.));
    let action = tr!(SIDEBAR_ADD_REPOS_ACTION);
    let mut run = w.text_style().to_run(action.len());
    run.font.weight = FontWeight::SEMIBOLD;
    let caption = w
        .text_system()
        .shape_line(action.into(), px(10.5), &[run], None);
    assert!(caption.width + px(14.) <= add.size.width);
    assert!(add.right() < ignore.left() && ignore.right() <= px(width));
    assert!(ignore.size.width >= px(17.));
    assert!(label.right() <= px(width));
    assert!(label.bottom() < add.top() || label.right() < add.left());
    if width <= 216. {
        assert!(label.bottom() < add.top());
    }
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_nested_banner_layout() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("workspace.sqlite3");
    let mut roots = Vec::new();
    for (name, count) in [("Alpha", 1), ("Beta", 3)] {
        let root = dir.path().join(name);
        for i in 0..=count {
            let path = if i == 0 {
                root.clone()
            } else {
                root.join(format!("project-{i}"))
            };
            assert!(
                std::process::Command::new("git")
                    .args(["init", "-q"])
                    .arg(path)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        roots.push(root.canonicalize().unwrap());
    }
    githalo::registry::Registry::open(&db)
        .unwrap()
        .register_batch(&roots, None)
        .unwrap();
    let previous = std::env::var_os("GITHALO_DB");
    // Run alone with a temporary workspace so the user's sidebar is untouched.
    unsafe { std::env::set_var("GITHALO_DB", &db) };
    let prefs = AppPreferences {
        repo_sidebar_width: Some(216),
        show_branches_panel: false,
        show_branches_drawer: false,
        ..Default::default()
    };
    let step = Arc::new(AtomicUsize::new(0));
    let finished = step.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            crate::ui::bind_keys(cx);
            let options =
                crate::ui::detached::options("GitHalo · Nested banner test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                cx.new(|cx| DesktopView::new(w, prefs, None, cx))
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                for _ in 0..150 {
                    background.timer(Duration::from_millis(100)).await;
                    if BANNERS.with_borrow(|b| b.contains_key(&1) && b.contains_key(&3)) {
                        break;
                    }
                }
                for (width, scale) in [(352., 100), (216., 100), (194.4, 90)] {
                    handle
                        .update(cx, |v, w, cx| {
                            // Exercise the minimum zoom without saving application preferences.
                            if scale != v.ui_scale {
                                v.ui_scale = scale;
                                w.set_rem_size(px(16. * (scale as f32 / 100.)));
                                v.sidebar_list_state.remeasure();
                            }
                            v.sidebar_width = Some(px(width));
                            cx.notify();
                        })
                        .unwrap();
                    background.timer(Duration::from_millis(350)).await;
                    for count in [1, 3] {
                        let bounds = BANNERS
                            .with_borrow(|b| b.get(&count).cloned())
                            .expect("missing banner");
                        let label = tr_format!(SidebarNestedReposDetected, count);
                        handle
                            .update(cx, |_, w, _| check_layout(w, width, &label, bounds))
                            .unwrap();
                        let tips = [
                            label,
                            tr_format!(SidebarAddReposTooltip, count),
                            tr_format!(UiNestedIgnoreDetected, count),
                        ];
                        for (index, expected) in tips.into_iter().enumerate() {
                            TOOLTIP.set(None);
                            let position = bounds[index].center();
                            handle
                                .update(cx, |_, w, cx| {
                                    w.defer(cx, move |w, cx| {
                                        w.dispatch_event(
                                            PlatformInput::MouseMove(MouseMoveEvent {
                                                position,
                                                ..Default::default()
                                            }),
                                            cx,
                                        );
                                    });
                                })
                                .unwrap();
                            for _ in 0..40 {
                                background.timer(Duration::from_millis(50)).await;
                                if TOOLTIP.with_borrow(|tip| {
                                    tip.as_ref()
                                        .is_some_and(|(text, _)| text.as_ref() == expected)
                                }) {
                                    break;
                                }
                            }
                            let (text, tip) = TOOLTIP.take().expect("tooltip was not rendered");
                            assert_eq!(text.as_ref(), expected);
                            assert!(
                                tip.left() >= px(width),
                                "tooltip overlaps the sidebar: {tip:?}"
                            );
                            handle
                                .update(cx, |_, w, _| {
                                    let size = w.viewport_size();
                                    assert!(
                                        tip.right() <= size.width && tip.bottom() <= size.height
                                    );
                                })
                                .unwrap();
                            step.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                for marked in [true, false] {
                    handle
                        .update(cx, |_, w, cx| {
                            super::super::repo_tabs::native_test::click(
                                ("monitor-group", 0usize),
                                MouseButton::Left,
                                false,
                                w,
                                cx,
                            );
                        })
                        .unwrap();
                    background.timer(Duration::from_millis(250)).await;
                    handle
                        .update(cx, |v, _, _| {
                            assert_eq!(
                                v.auto_fetch_scope,
                                githalo::i18n::AutoFetchScope::MonitoredGroups
                            );
                            assert_eq!(v.workspace.monitored_groups.contains(&0), marked);
                            assert!(
                                v.workspace
                                    .groups
                                    .iter()
                                    .find(|g| g.id.is_none())
                                    .unwrap()
                                    .expanded
                            );
                        })
                        .unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    unsafe {
        if let Some(value) = previous {
            std::env::set_var("GITHALO_DB", value);
        } else {
            std::env::remove_var("GITHALO_DB");
        }
    }
    assert_eq!(finished.load(Ordering::Relaxed), 18);
}
