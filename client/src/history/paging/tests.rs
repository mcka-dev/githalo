use super::*;
use HistoryMove::*;
use std::time::Instant;

fn repository(count: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let git = || {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir.path());
        cmd
    };
    assert!(
        git()
            .args(["init", "-q", "-b", "main"])
            .status()
            .unwrap()
            .success()
    );
    let mut child = git()
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = std::io::BufWriter::new(child.stdin.take().unwrap());
    for i in 0..count {
        writeln!(input, "commit refs/heads/main\ncommitter Test <test@example.invalid> {} +0000\ndata 8\n{i:08}\n", 1700000000 + i).unwrap();
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    dir
}

#[test]
fn scroll_in_both_directions_matches_git_at_every_boundary() {
    let dir = repository(4217);
    let root = dir.path();
    let expected = Command::new("git")
        .current_dir(root)
        .args(["rev-list", "--topo-order", "HEAD"])
        .output()
        .unwrap();
    assert!(expected.status.success());
    let expected = std::str::from_utf8(&expected.stdout)
        .unwrap()
        .lines()
        .collect::<Vec<_>>();
    let (mut window, mut commits) = HistoryWindow::first(root, Some("HEAD"), RECENT_LIMIT).unwrap();
    for direction in [Older, Newer] {
        while window.can_move(direction) {
            let from = window.start;
            let to = from + commits.len();
            (window, commits) = window
                .load(root, Some("HEAD"), &commits, direction, || false)
                .unwrap();
            let end = window.start + commits.len();
            assert!(commits.len() <= WINDOW);
            assert!(window.start < to && end > from);
            assert!(if direction == Older {
                end > to
            } else {
                window.start < from
            });
            assert!(
                commits
                    .iter()
                    .map(|c| c.oid.as_str())
                    .eq(expected[window.start..end].iter().copied())
            );
            assert_eq!(window.more, end < expected.len());
        }
    }
    assert_eq!(window.start, 0);
}

#[test]
fn exact_page_and_branch_filter_end_at_the_correct_commit() {
    let dir = repository(RECENT_LIMIT + 1);
    let root = dir.path();
    let (window, commits) = HistoryWindow::first(root, Some("HEAD~1"), RECENT_LIMIT).unwrap();
    assert!(!window.more);
    assert_eq!(commits.len(), RECENT_LIMIT);
    let (window, commits) = HistoryWindow::first(root, Some("HEAD"), RECENT_LIMIT).unwrap();
    assert!(window.more);
    let (window, commits) = window
        .load(root, Some("HEAD"), &commits, Last, || false)
        .unwrap();
    assert_eq!(commits.last().unwrap().subject, "00000000");
    assert!(!window.more);
    assert_eq!(window.start, 0);
}

#[test]
#[ignore = "Generates a long history to measure direct End, Home and repeated End"]
fn hundred_thousand_commits() {
    check_long_history(100_001);
}

#[test]
#[ignore = "Generates a million commits to exercise a large disk-backed index"]
fn million_commits() {
    check_long_history(1_000_001);
}

fn check_long_history(count: usize) {
    let dir = repository(count);
    let root = dir.path();
    let started = Instant::now();
    let (mut window, mut commits) = HistoryWindow::first(root, Some("HEAD"), RECENT_LIMIT).unwrap();
    eprintln!("Initial page in {:?}", started.elapsed());
    let tip = commits[0].oid.clone();
    let oldest = Command::new("git")
        .current_dir(root)
        .args(["rev-list", "--max-parents=0", "HEAD"])
        .output()
        .unwrap();
    let oldest = std::str::from_utf8(&oldest.stdout).unwrap().trim();
    for direction in [Last, Newer, First, Last] {
        let started = Instant::now();
        (window, commits) = window
            .load(root, Some("HEAD"), &commits, direction, || false)
            .unwrap();
        eprintln!(
            "{direction:?} in {:?}, start {}, rows {}",
            started.elapsed(),
            window.start,
            commits.len()
        );
        assert_eq!(commits.len(), WINDOW);
        assert_eq!(window.total(), Some(count));
        match direction {
            Last => assert_eq!(commits.last().unwrap().oid, oldest),
            First => assert_eq!(commits[0].oid, tip),
            Newer => assert_eq!(window.start, count - WINDOW - STEP),
            _ => unreachable!(),
        }
    }
}
