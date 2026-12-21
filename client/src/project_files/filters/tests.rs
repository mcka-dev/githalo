use super::*;
use std::fs;

fn rule(value: &str) -> Rule {
    Rule::new(
        SearchFilter {
            value: value.into(),
            flags: Flags::default(),
        },
        0,
    )
}

#[test]
fn literal_regex_whole_word_and_case_preserve_utf8_ranges() {
    let mut q = rule("тест.").search;
    let text = "🚗 ТЕСТ. тест!\nтест. Протест.";
    assert_eq!(
        q.ranges(text, 10)
            .unwrap()
            .iter()
            .map(|r| &text[r.clone()])
            .collect::<Vec<_>>(),
        ["ТЕСТ.", "тест.", "тест."]
    );
    q.flags.word = true;
    q.flags.case = true;
    let matches = q.ranges(text, 10).unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0],
        text.find("тест. ").unwrap()..text.find(" Протест").unwrap()
    );
    q.flags.regex = true;
    q.value = r"crit:|fault".into();
    assert_eq!(
        q.ranges("xcrit: critical crit: faulted fault", 10).unwrap(),
        [16..21, 30..35]
    );
    q.value = "[".into();
    assert!(q.compile().is_err());
    q.value = "^".into();
    q.flags.word = false;
    assert!(q.ranges("a\nb", 10).unwrap().is_empty());
}

#[test]
fn distant_match_clips_preview_without_losing_utf8_or_regex_context() {
    let text = format!("{}🚀 {}", "文".repeat(9000), "a".repeat(5000));
    let mut rule = rule("🚀|a+|^文$");
    rule.search.flags.regex = true;
    let index = scan(Source::Buffer(text), &[rule], |_, _| true)
        .unwrap()
        .unwrap();
    let row = index.page(0, 1).unwrap().pop().unwrap();
    assert_eq!(row.matched, 27000..27004);
    assert_eq!(&row.text[row.marks[0].clone()], "🚀");
    assert_eq!(row.marks[1].end, row.text.len());
    assert!(row.text.len() <= 704);
}

#[test]
fn buffer_uses_edited_text_and_one_row_per_line_in_priority_order() {
    let mut rules = [rule("fault"), rule("info")];
    let run = |rules: &[Rule]| {
        scan(
            Source::Buffer("info\nfault info FAULT\nx\ninfo".into()),
            rules,
            |_, _| true,
        )
        .unwrap()
        .unwrap()
    };
    let result = run(&rules);
    assert_eq!(result.counts, [1, 2]);
    let page = result.page(0, 100).unwrap();
    assert_eq!(
        page.iter().map(|r| (r.line, r.rule)).collect::<Vec<_>>(),
        [(0, 1), (1, 0), (3, 1)]
    );
    assert_eq!(page[1].marks, [0..5, 11..16]);
    rules.reverse();
    assert_eq!(run(&rules).counts, [3, 0]);
    rules[0].enabled = false;
    assert_eq!(run(&rules).page(0, 1).unwrap()[0].line, 1);
    rules[1].enabled = false;
    assert_eq!(run(&rules).count, 0);
}

#[test]
fn preferences_keep_file_scope_colors_flags_and_special_characters() {
    use crate::i18n::AppPreferences;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prefs.ini");
    let mut prefs = AppPreferences::default();
    let mut a = rule("  [тест]=#:\\n  ");
    a.search.flags = Flags {
        case: true,
        word: true,
        regex: true,
    };
    a.enabled = false;
    a.colors = Colors {
        foreground: 0x001122,
        background: 0x345678,
    };
    for name in ["a.log", "a.txt", "a.md", "NOTICE", "a.dll.config"] {
        prefs.file_filters.insert(
            file_key(dir.path(), Path::new(name)),
            vec![a.clone(), rule(name)],
        );
    }
    prefs.save(&path).unwrap();
    let loaded = AppPreferences::load(&path);
    assert_eq!(loaded.file_filters, prefs.file_filters);
    assert_eq!(loaded.file_filters.len(), 5);
    assert!(Rule::decode("0000fff000999999ff").is_none());
    assert!(Rule::decode("🚗").is_none());
}

#[test]
fn full_scan_spills_pages_jumps_and_rejects_stale_file() {
    use std::fmt::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.log");
    let mut data = String::new();
    for i in 0..70001 {
        writeln!(data, "{i} -- αβγ 12345678901234567890 warm\r").unwrap();
    }
    assert!(data.len() > crate::project_files::MAX_PREVIEW_BYTES);
    fs::write(&path, &data).unwrap();
    let source = || Source::File {
        root: dir.path().into(),
        path: "large.log".into(),
    };
    assert!(
        scan(source(), &[rule("warm")], |offset, _| offset == 0)
            .unwrap()
            .is_none()
    );
    let index = scan(source(), &[rule("warm")], |_, _| true)
        .unwrap()
        .unwrap();
    assert_eq!(index.count, 70001);
    let cross = index.page(65535, 3).unwrap();
    assert_eq!(cross[1].line, 65536);
    assert!(cross[2].text.starts_with("65537 "));
    for n in [70000, 0, 51777, 65535] {
        let row = index.page(n, 1).unwrap().pop().unwrap();
        let (base, text) = index.context(&row).unwrap();
        let line = text.lines().nth(n - base).unwrap();
        assert_eq!(line, row.text);
        assert!(line.starts_with(&format!("{n} ")));
        assert_eq!(&line[row.matched], "warm");
    }
    let row = index.page(0, 1).unwrap().pop().unwrap();
    fs::write(path, "replacement").unwrap();
    assert!(index.page(0, 1).is_err());
    assert!(index.context(&row).is_err());
}

#[test]
fn utf16_and_mixed_delimiters_preserve_source_lines() {
    let dir = tempfile::tempdir().unwrap();
    for little in [true, false] {
        let bytes: Vec<_> = "\u{feff}тест\r\n🚀\rСтарт\n"
            .encode_utf16()
            .flat_map(|u| {
                if little {
                    u.to_le_bytes()
                } else {
                    u.to_be_bytes()
                }
            })
            .collect();
        fs::write(dir.path().join("a"), bytes).unwrap();
        let index = scan(
            Source::File {
                root: dir.path().into(),
                path: "a".into(),
            },
            &[rule("старт")],
            |_, _| true,
        )
        .unwrap()
        .unwrap();
        let row = index.page(0, 1).unwrap().pop().unwrap();
        assert_eq!((row.line, row.text.as_str()), (2, "Старт"));
        assert_eq!(index.context(&row).unwrap().1.lines().nth(2), Some("Старт"));
    }
}
