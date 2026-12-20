use super::*;
use std::process::Command;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
    Threading::GetCurrentProcess,
};

fn fixture() -> (tempfile::TempDir, PathBuf, Vec<WorktreeId>) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("workspace.sqlite3");
    let roots: Vec<_> = (0..100)
        .map(|i| dir.path().join(format!("sample-{i:02}")))
        .collect();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir.path())
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {:?}", out.stderr);
    };
    git(&["init", "-q", "sample-00"]);
    git(&[
        "-C",
        "sample-00",
        "commit",
        "-qm",
        "tab fixture",
        "--allow-empty",
    ]);
    for i in 1..roots.len() {
        git(&[
            "-C",
            "sample-00",
            "worktree",
            "add",
            "-q",
            "--detach",
            &format!("../sample-{i:02}"),
        ]);
    }
    for i in 0..100 {
        std::fs::write(roots[0].join(format!("match-{i:02}.txt")), "tab A\n").unwrap();
    }
    std::fs::write(roots[1].join("other.txt"), "tab B\n").unwrap();
    let roots: Vec<_> = roots
        .into_iter()
        .map(|p| p.canonicalize().unwrap())
        .collect();
    let ids = githalo::registry::Registry::open(&db)
        .unwrap()
        .register_batch(&roots, None)
        .unwrap();
    (dir, db, ids)
}

fn report_memory() {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // The pseudo-handle is valid for this process and needs no close.
    assert_ne!(
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) },
        0
    );
    eprintln!(
        "peak working set {:.1} MiB",
        counters.PeakWorkingSetSize as f64 / 1048576.
    );
}

fn report_times(label: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    assert_eq!(samples.len(), 40);
    eprintln!(
        "{label} n=40 p50={:?} p95={:?} max={:?}",
        samples[19], samples[37], samples[39]
    );
}

#[test]
#[ignore = "isolated Workspace performance run with 100 temporary worktrees"]
fn workspace_hundred_tabs_round_trip() {
    let (_dir, db, ids) = fixture();
    let (mut workspace, updates) = Workspace::new(db);
    workspace.panel = Panel::Commit;
    workspace.prefer_initial_tabs(ids.clone());
    let wait = |w: &mut Workspace, ready: fn(&Workspace) -> bool| {
        let start = Instant::now();
        while !ready(w) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "selected={:?} message={:?} error={:?} repos={}",
                w.selected,
                w.message,
                w.daily.error,
                w.repos.len()
            );
            if let Ok(update) = updates.try_recv() {
                w.apply(update);
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    wait(&mut workspace, |w| w.ready && w.daily.changes.is_some());
    assert_eq!(workspace.selected, Some(ids[0]));
    assert_eq!(workspace.repos.len(), ids.len());
    let mut rail = Rail::default();
    for &id in &ids {
        rail.open(id, true);
    }
    assert_eq!(rail.ids, ids);
    let path = PathBuf::from("match-99.txt");
    workspace.dispatch(Action::Daily(DailyAction::OpenChange {
        snapshot: workspace.daily.changes.clone().unwrap(),
        side: githalo::staging::DiffSide::Unstaged,
        path: path.clone(),
    }));
    wait(&mut workspace, |w| w.daily.diff.is_some());
    let mut activate = |w: &mut Workspace, i: usize, panel| {
        let target = w.repo(ids[i]).unwrap().target.clone();
        rail.open(ids[i], true);
        assert!(w.activate_tab(
            Some(&target),
            panel,
            Some("HEAD".to_owned()),
            None,
            githalo::history::RECENT_LIMIT
        ));
        assert_eq!(w.selected, Some(ids[i]));
    };
    activate(&mut workspace, 1, Panel::Commit);
    wait(&mut workspace, |w| w.daily.changes.is_some());
    assert!(workspace.daily.selection.is_none());
    activate(&mut workspace, 0, Panel::Commit);
    assert_eq!(workspace.daily.selection.as_ref().unwrap().1, path);
    wait(&mut workspace, |w| w.daily.diff.is_some());
    assert_eq!(workspace.daily.diff.as_ref().unwrap().file.path, path);
    for i in [6, 14, 20, 87, 64, 99] {
        activate(&mut workspace, i, Panel::Repositories);
    }
    let history_ready = |w: &Workspace| !w.history_loading && !w.commits.is_empty();
    wait(&mut workspace, history_ready);
    assert_eq!(workspace.selected, Some(ids[99]));
    let mut dispatch = Vec::new();
    let mut validation = Vec::new();
    for i in 2..42 {
        let start = Instant::now();
        activate(&mut workspace, i, Panel::Repositories);
        dispatch.push(start.elapsed());
        wait(&mut workspace, history_ready);
        validation.push(start.elapsed());
        assert_eq!(workspace.commits[0].subject, "tab fixture");
    }
    report_times("dispatch", &mut dispatch);
    report_times("history validated", &mut validation);
    report_memory();
}

#[test]
#[ignore = "requires an interactive Windows desktop, run alone with --test-threads=1"]
fn native_hundred_tabs_round_trip() {
    let (_dir, db, ids) = fixture();
    std::fs::write(
        _dir.path().join("sample-00/match-99.txt"),
        "demo line\n".repeat(10_000),
    )
    .unwrap();
    let prefs = AppPreferences {
        open_tabs: ids.iter().map(|id| id.get()).collect(),
        start_working_tree: true,
        commit_staging_view: true,
        workflow_keys: true,
        ..Default::default()
    };
    // The test process owns its temporary profile.
    let previous = std::env::var_os("GITHALO_DB");
    unsafe { std::env::set_var("GITHALO_DB", &db) };
    let finished = Arc::new(Mutex::new(false));
    let result = finished.clone();
    gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            bind_keys(cx);
            let options = detached::options("Tab navigation test".into(), None, cx);
            let opened = cx.open_window(options, |w, cx| {
                cx.new(|cx| DesktopView::new(w, prefs, None, cx))
            });
            let background = cx.background_executor().clone();
            cx.spawn(async move |cx| {
                let handle = opened.await.unwrap();
                let mut phase = 0;
                let mut saved_offset = px(0.);
                let mut start = Instant::now();
                let mut dispatch = Vec::new();
                let mut validation = Vec::new();
                let mut target = 0;
                let mut next_report = Instant::now();
                let deadline = Instant::now() + Duration::from_secs(55);
                while Instant::now() < deadline {
                    background.timer(Duration::from_millis(10)).await;
                    let done = handle
                        .update(cx, |v, w, cx| {
                            if Instant::now() >= next_report {
                                eprintln!("phase={phase} tabs={} selected={:?} panel={:?} ready={} changes={} error={:?} diff={} active={:?}", v.repo_tabs.ids().len(),v.workspace.selected,v.workspace.panel,v.workspace.ready,v.workspace.daily.changes.is_some(),v.workspace.daily.error,v.workspace.daily.diff.is_some(),v.workspace.daily.selection);
                                next_report = Instant::now() + Duration::from_secs(5);
                            }
                            if v.repo_tabs.ids().len() != ids.len() {
                                return false;
                            }
                            let ready = v.workspace.selected == Some(ids[target])
                                && !v.workspace.daily.changes_loading
                                && v.workspace.daily.changes.is_some();
                            match phase {
                                0 if ready => {
                                    v.show_repo_view(Panel::Commit, cx);
                                    v.working_filter
                                        .update(cx, |f, cx| f.set_text("match-".into(), cx));
                                    v.draft()
                                        .unwrap()
                                        .update(cx, |f, cx| f.set_text("draft A".into(), cx));
                                }
                                1 if ready => {
                                    v.working_filter.focus_handle(cx).focus(w, cx);
                                    start = Instant::now();
                                    w.defer(cx, |w, cx| {
                                        assert!(w.dispatch_keystroke(
                                            gpui::Keystroke::parse("shift-enter").unwrap(),
                                            cx
                                        ))
                                    });
                                }
                                2 if ready && v.workspace.daily.diff.is_some() => {
                                    assert_eq!(
                                        v.workspace.daily.diff.as_ref().unwrap().file.path,
                                        PathBuf::from("match-99.txt")
                                    );
                                    if !v.daily_ui.has_scrollable_diff_layout() {
                                        return false;
                                    }
                                    let rows = v.daily_ui.working_patch_ref().unwrap().split_rows.len();
                                    assert!(rows >= 10_000, "{rows} diff rows");
                                    saved_offset = v.daily_ui.split_files_scroll[0]
                                        .0
                                        .borrow()
                                        .base_handle
                                        .offset()
                                        .y;
                                    if saved_offset >= px(0.) {
                                        return false;
                                    }
                                    eprintln!("filter navigation to scrollable diff layout: {:?}, {rows} rows, scale {}", start.elapsed(), w.scale_factor());
                                    target = 1;
                                    v.open_repo_panel(ids[target], None, Panel::Commit, w, cx);
                                }
                                3 if ready => {
                                    assert!(v.working_filter.read(cx).text().is_empty());
                                    assert!(v.draft().unwrap().read(cx).text().is_empty());
                                    v.draft()
                                        .unwrap()
                                        .update(cx, |f, cx| f.set_text("draft B".into(), cx));
                                    target = 0;
                                    v.request_tab(ids[target], None, true, None, w, cx);
                                }
                                4 if ready && v.workspace.daily.diff.is_some() => {
                                    assert_eq!(v.working_filter.read(cx).text(), "match-");
                                    assert_eq!(v.draft().unwrap().read(cx).text(), "draft A");
                                    let restored = v.daily_ui.split_files_scroll[0]
                                            .0
                                            .borrow()
                                            .base_handle
                                            .offset()
                                            .y;
                                    // GPUI snaps the restored viewport to the device pixel grid.
                                    assert!(
                                        (f32::from(restored - saved_offset) * w.scale_factor()).abs() <= 1.001,
                                        "scroll changed from {saved_offset:?} to {restored:?} at {}x", w.scale_factor()
                                    );
                                    assert_eq!(
                                        v.workspace.daily.diff.as_ref().unwrap().file.path,
                                        PathBuf::from("match-99.txt")
                                    );
                                    eprintln!("A-B-A filter, selection, scroll and draft restored");
                                    for i in [6, 14, 20, 87, 64, 99] {
                                        v.request_tab(ids[i], None, true, None, w, cx);
                                    }
                                    target = 99;
                                }
                                5 if v.workspace.selected == Some(ids[target])
                                    && !v.workspace.history_loading
                                    && !v.workspace.commits.is_empty() =>
                                {
                                    assert_eq!(v.workspace.commits[0].subject, "tab fixture");
                                    if !dispatch.is_empty() {
                                        validation.push(start.elapsed());
                                    }
                                    if validation.len() == 40 {
                                        report_times("dispatch", &mut dispatch);
                                        report_times("history validated", &mut validation);
                                        target = 1;
                                        v.request_tab(ids[target], None, true, None, w, cx);
                                        phase += 1;
                                        return false;
                                    }
                                    target = 2 + dispatch.len();
                                    start = Instant::now();
                                    v.request_tab(ids[target], None, true, None, w, cx);
                                    dispatch.push(start.elapsed());
                                    assert_eq!(v.workspace.selected, Some(ids[target]));
                                    return false;
                                }
                                6 if ready => {
                                    assert_eq!(v.draft().unwrap().read(cx).text(), "draft B");
                                    report_memory();
                                    return true;
                                }
                                _ => return false,
                            }
                            phase += 1;
                            next_report = Instant::now();
                            false
                        })
                        .unwrap();
                    if done {
                        *result.lock().unwrap() = true;
                        break;
                    }
                }
                eprintln!("tab test ended at phase {phase}, tab {target}");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    unsafe {
        if let Some(previous) = previous {
            std::env::set_var("GITHALO_DB", previous);
        } else {
            std::env::remove_var("GITHALO_DB");
        }
    }
    assert!(*finished.lock().unwrap());
}
