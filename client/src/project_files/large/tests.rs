use super::*;
use crate::project_files::{ProjectFileContent, read_for_editor};
use std::io::{Seek, SeekFrom, Write};
use std::time::Instant;

fn open(root: &Path) -> (Page, String) {
    let file = read_for_editor(
        root,
        Path::new("test.log"),
        #[cfg(windows)]
        &[],
    )
    .unwrap();
    let ProjectFileContent::Text {
        content,
        truncated,
        total_bytes,
    } = file.content
    else {
        panic!("expected text")
    };
    let page = file.page.unwrap();
    assert!(truncated && file.version.is_none());
    assert_eq!(page.size(), total_bytes);
    (page, content)
}

#[test]
fn editor_reads_complete_rows_in_both_directions_and_rejects_stale_pages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");
    let row = "2026-12-11 09:49:07.192 info: журнал 🚀";
    let mut data = "x".repeat(HALF as usize - 1);
    data.push_str("\r\n");
    data.push_str(&format!("{row}\r\n").repeat(50000));
    data.push_str("last");
    std::fs::write(&path, &data).unwrap();
    let (page, first) = open(dir.path());
    assert_eq!(first, "x".repeat(HALF as usize - 1));
    assert_eq!(page.end, HALF + 1);
    assert_eq!(
        page.read_selection(0..HALF + 1).unwrap(),
        format!("{}\n", first)
    );
    assert!(page.crlf);
    let (second, text) = page.seek(page.end, Some(1)).unwrap();
    assert_eq!(second.offsets[second.target], page.end);
    assert_eq!(text.split('\n').nth(second.target), Some(row));
    let (third, _) = second
        .seek(
            second.end,
            Some(second.offsets.len() + second.base.unwrap()),
        )
        .unwrap();
    let (back, text) = third
        .seek(third.start - 1, Some(third.base.unwrap() - 1))
        .unwrap();
    assert_eq!(back.base.unwrap() + back.target + 1, third.base.unwrap());
    assert_eq!(back.offsets[back.target + 1], third.start);
    assert_eq!(text.split('\n').nth(back.target), Some(row));
    let (tail, text) = page.seek(page.size(), None).unwrap();
    assert_eq!(tail.base, None);
    assert_eq!(tail.end, page.size());
    assert_eq!(text.split('\n').nth(tail.target), Some("last"));
    std::fs::write(path, "changed").unwrap();
    assert!(page.seek(0, None).is_err());
}

#[test]
fn selection_crosses_overlapping_windows_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");
    let row = "warn: запись 🚀";
    let data = format!("{row}\r\n").repeat(100_000);
    std::fs::write(&path, &data).unwrap();
    let (page, _) = open(dir.path());
    let anchor = page.file_offset(4, "warn: з").unwrap();
    let (next, _, gap) = page.selection_neighbor(true).unwrap();
    assert!(gap);
    assert_eq!(next.offsets[next.target], page.end);
    let (third, _, _) = next.selection_neighbor(true).unwrap();
    let caret = third.file_offset(third.target + 7, row).unwrap();
    let (back, _, gap) = third.selection_neighbor(false).unwrap();
    assert!(gap);
    assert_eq!(back.offsets[back.target + 1], third.start);
    assert_eq!(
        back.read_selection(anchor..caret).unwrap(),
        data[anchor as usize..caret as usize].replace("\r\n", "\n")
    );
    let (tail, text) = back.seek(back.size(), None).unwrap();
    assert!(text.ends_with('\n'));
    assert_eq!(tail.offsets.last(), Some(&tail.size()));
    assert_eq!(
        tail.read_selection(tail.size() - 2..tail.size()).unwrap(),
        "\n"
    );
    std::fs::write(path, "changed").unwrap();
    assert!(third.read_selection(anchor..caret).is_err());
    assert!(third.selection_neighbor(false).is_err());
}

#[test]
fn oversized_record_has_bounded_utf8_fragments_but_never_partial_filter_matches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");
    let text = format!("start {} end", "🚀".repeat(4 * 1024 * 1024));
    std::fs::write(path, &text).unwrap();
    let (page, head) = open(dir.path());
    assert!(head.starts_with("start ") && head.len() < 8192);
    assert_eq!(page.base, None);
    let (next, fragment, gap) = page.selection_neighbor(true).unwrap();
    assert!(!gap);
    assert_eq!(next.start, page.end);
    assert_eq!(fragment, text[next.start as usize..next.end as usize]);
    let (prev, fragment, gap) = next.selection_neighbor(false).unwrap();
    assert!(!gap);
    assert_eq!(prev.end, next.start);
    assert_eq!(fragment, head);
    for byte in [page.size() / 2, page.size()] {
        let (part, fragment) = page.seek(byte, None).unwrap();
        assert_eq!(fragment, text[part.start as usize..part.end as usize]);
        assert!(fragment.len() <= 8192);
    }
    assert_eq!(
        page.source.reader().unwrap().next().unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );
}

#[test]
fn utf16_random_access_handles_odd_offsets_surrogates_and_all_line_endings() {
    for be in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let data = format!(
            "\u{feff}{}конец 🚀",
            "warn: запись 🚀\rinfo\ntrace\r\n".repeat(45000)
        );
        let bytes = data
            .encode_utf16()
            .flat_map(|unit| {
                if be {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                }
            })
            .collect::<Vec<_>>();
        std::fs::write(dir.path().join("test.log"), bytes).unwrap();
        let (page, first) = open(dir.path());
        assert!(first.starts_with("\u{feff}warn: запись 🚀\ninfo\ntrace\n"));
        let start = page.file_offset(0, "\u{feff}warn: ").unwrap();
        let end = page.file_offset(1, "in").unwrap();
        assert_eq!(
            page.column(0, first.lines().next().unwrap(), start)
                .unwrap(),
            "\u{feff}warn: ".len()
        );
        assert_eq!(page.read_selection(start..end).unwrap(), "запись 🚀\nin");
        for offset in [page.end + 1, (page.size() / 2) | 1, page.size() - 1] {
            let (part, text) = page.seek(offset, None).unwrap();
            assert!(part.offsets[part.target] <= offset && offset < part.end);
            assert!(part.offsets.iter().all(|n| n % 2 == 0));
            assert!(!text.contains(['\r', '\u{fffd}']));
            if part.end == page.size() {
                assert!(text.ends_with("конец 🚀"));
            }
        }
    }
}

#[test]
#[ignore = "requires sparse file support; run alone for timings"]
fn sparse_24_gib_editor_open_seek_and_log_colors() {
    const SIZE: u64 = 24 << 30;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.log");
    File::create(&path).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("fsutil")
            .args(["sparse", "setflag"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let mut file = File::options().write(true).open(&path).unwrap();
    file.set_len(SIZE).unwrap();
    for (offset, tag) in [
        (0, "start"),
        (SIZE / 2 - 4 * HALF, "middle"),
        (SIZE - 8 * HALF, "tail"),
    ] {
        file.seek(SeekFrom::Start(offset)).unwrap();
        let line = format!("2026-12-11 09:49:07.192 warn: {tag}");
        let block = format!("{line:<126}\r\n").repeat(4096);
        assert_eq!(block.len(), (HALF * 8) as usize);
        file.write_all(block.as_bytes()).unwrap();
    }
    drop(file);
    let start = Instant::now();
    let (page, text) = open(dir.path());
    eprintln!("open {:?}, first page {} bytes", start.elapsed(), page.end);
    assert!(text.contains("start"));
    assert_eq!(page.size(), SIZE);
    let mut times = Vec::new();
    let mut colors = Vec::new();
    for i in 0..=60 {
        let (byte, tag) = [(SIZE / 2, "middle"), (SIZE, "tail"), (0, "start")][i % 3];
        let now = Instant::now();
        let (part, text) = page.seek(byte, None).unwrap();
        times.push(now.elapsed());
        assert!(part.end - part.start <= HALF * 2);
        assert!(
            text.lines()
                .nth(part.target)
                .unwrap()
                .trim_end()
                .ends_with(tag)
        );
        let visible = text
            .lines()
            .skip(part.target.saturating_sub(59))
            .take(60)
            .collect::<Vec<_>>()
            .join("\n");
        let now = Instant::now();
        let rows =
            crate::syntax::highlight_document_for_theme(Path::new("test.log"), &visible, false);
        colors.push(now.elapsed());
        assert_eq!(rows.len(), 60);
        assert!(rows.iter().all(|spans| spans.len() >= 2));
    }
    eprintln!(
        "first seek {:?}, first 60 rows {:?}",
        times.remove(0),
        colors.remove(0)
    );
    times.sort();
    colors.sort();
    eprintln!(
        "warm seek p50 {:?} p95 {:?}; highlight 60 rows p50 {:?} p95 {:?}",
        times[29], times[56], colors[29], colors[56]
    );
}
