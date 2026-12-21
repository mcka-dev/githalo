//! Log records are independent, so a viewer can start highlighting at any line.

use super::{MAX_SHAPED_LINE_BYTES, SyntaxSpan, truncate_to_char_boundary};
use regex_automata::meta::Regex;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub fn is_log_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let base = match name.rsplit_once('.') {
        Some((base, suffix))
            if !suffix.is_empty()
                && suffix
                    .split('-')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())) =>
        {
            base
        }
        _ => name,
    };
    base.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("log"))
}

#[derive(Clone, Copy)]
enum Token {
    Trace,
    Debug,
    Info,
    Warning,
    Error,
    Timestamp,
    Source,
    Value,
    Literal,
    Exception,
    Frame,
    Word,
}

use Token::*;

// Earlier patterns win at the same offset. Consume strings and paths as a
// whole so "ERROR" in a quoted value or a directory is not a severity.
const RULES: &[(Token, &str)] = &[
    (Frame, r"^[ \t]*at[ \t]+\S+.*"),
    (
        Timestamp,
        r"\b(?:[0-9]{4}[-/][0-9]{2}[-/][0-9]{2}|[0-9]{2}[./-][0-9]{2}[./-][0-9]{4})(?:[T ]\d{1,2}:\d\d:\d\d(?:[.,]\d+)?(?:Z|[+-]\d\d:?\d\d)?)?\b",
    ),
    (
        Timestamp,
        r"\b[0-9]{1,2}:\d\d:\d\d(?:[.,]\d+)?(?:Z|[+-]\d\d:?\d\d)?\b",
    ),
    (Literal, r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'"#),
    (Literal, r#"(?i:https?://|[a-z]:\\|/)[^\s"']+"#),
    (
        Exception,
        r"\b(?:[\w$]+\.)*(?:[\w$]*Exception|[\w$]+Error)\b",
    ),
    (Source, r"\b[A-Za-z_][\w-]*(?:\.[\w-]+)+\b"),
    (Source, r"\b[A-Za-z_][\w-]*="),
    (Trace, r"(?i)\b(?:trace|trce|trc|verbose|vrb)\b:?|\[v\]"),
    (Debug, r"(?i)\b(?:debug|dbug|dbg)\b:?|\[d\]"),
    (
        Info,
        r"(?i)\b(?:info|information|inf|notice|hint)\b:?|\[i\]",
    ),
    (Warning, r"(?i)\b(?:warning|warn|wrn)\b:?|\[w\]"),
    (
        Error,
        r"(?i)\b(?:error|err|fail|failure|fatal|ftl|crit|critical|alert|emergency|panic)\b:?|\[[ef]\]",
    ),
    (Value, r"\[[\w .:#-]+\]"),
    (
        Value,
        r"(?i)\b(?:[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}|[a-f0-9]{32,64}|0x[a-f0-9]+|[0-9]+(?:\.[0-9]+)*|true|false|null)\b",
    ),
    (Word, r"\b[A-Za-z_][\w-]*\b"),
];

static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    let patterns: Vec<_> = RULES.iter().map(|&(_, pattern)| pattern).collect();
    Regex::new_many(&patterns).expect("valid log syntax rules")
});

impl Token {
    fn span(self, start: usize, end: usize, light: bool) -> SyntaxSpan {
        let (dark, bright) = match self {
            Trace | Timestamp => (0x98a7bc, 0x566579),
            Debug => (0x8fb4ff, 0x1d63d8),
            Info => (0x7ccf8e, 0x15803d),
            Warning => (0xe8b968, 0x985607),
            Error | Exception => (0xff9096, 0xc92a38),
            Source | Word => (0x82dacc, 0x0a7262),
            Value => (0xc9a7ff, 0x6b3dd6),
            Literal => (0xf3b695, 0x9b4619),
            Frame => (0xa5badd, 0x465b82),
        };
        SyntaxSpan {
            start,
            end,
            color: if light { bright } else { dark },
            bold: matches!(self, Debug | Info | Warning | Error | Exception),
            italic: matches!(self, Frame),
        }
    }
}

// Named log4net threads, timestamps and levels may all appear in brackets.
// Only reclassify the complete field, never a substring of a message.
fn field_value(value: &str, fallback: Token) -> Token {
    if let Some(m) = TOKENS.find(value)
        && m.start() == 0
        && m.end() == value.len()
        && let field @ (Trace | Debug | Info | Warning | Error | Timestamp) =
            RULES[m.pattern().as_usize()].0
    {
        return field;
    }
    fallback
}

fn classify(line: &str, m: regex_automata::Match, light: bool) -> Option<SyntaxSpan> {
    let token = RULES[m.pattern().as_usize()].0;
    let raw = &line[m.range()];
    let kind = match token {
        Word => {
            let rest = &line[m.end()..];
            if !rest.starts_with(['[', '|']) && !rest.starts_with(" - ") {
                return None;
            }
            Source
        }
        Value if raw.starts_with('[') => field_value(&raw[1..raw.len() - 1], Value),
        Literal if raw.starts_with('"') => {
            if line[m.end()..].trim_start().starts_with(':') {
                Source
            } else if let Some(key) = line[..m.start()].trim_end().strip_suffix(':') {
                match key.trim_end().rsplit('"').nth(1) {
                    Some("LogLevel" | "Level" | "level") => {
                        field_value(&raw[1..raw.len() - 1], Literal)
                    }
                    Some("Category" | "Logger" | "logger") => Source,
                    Some("Timestamp" | "timestamp") => Timestamp,
                    _ => Literal,
                }
            } else {
                Literal
            }
        }
        _ => token,
    };
    Some(kind.span(m.start(), m.end(), light))
}

pub(super) fn document_line(line: &str, light: bool) -> Vec<SyntaxSpan> {
    highlight_line(&TOKENS, line, light)
}

fn highlight_line(regex: &Regex, line: &str, light: bool) -> Vec<SyntaxSpan> {
    let line = truncate_to_char_boundary(line.trim_end_matches('\r'), MAX_SHAPED_LINE_BYTES);
    regex
        .find_iter(line)
        .filter_map(|m| classify(line, m, light))
        .collect()
}

/// Fill a visible cache miss without waiting for the background grammar initialization.
pub fn try_highlight_log_line(line: &str, light: bool) -> Option<Vec<SyntaxSpan>> {
    LazyLock::get(&TOKENS).map(|regex| highlight_line(regex, line, light))
}

pub(super) fn highlight<'a>(
    lines: impl Iterator<Item = &'a str>,
    light: bool,
    limit: usize,
    budget: Duration,
) -> Vec<Vec<SyntaxSpan>> {
    let regex = &*TOKENS;
    let started = Instant::now();
    lines
        .enumerate()
        .map(|(index, line)| {
            if index >= limit || started.elapsed() >= budget {
                return Vec::new();
            }
            highlight_line(regex, line, light)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{
        highlight_code_segments_for_theme, highlight_code_snippet_for_theme,
        highlight_document_for_theme, language_label,
    };

    fn tokens(line: &str, light: bool) -> Vec<(&str, SyntaxSpan)> {
        let rows = highlight_document_for_theme(Path::new("app.log"), line, light);
        rows[0]
            .iter()
            .map(|&s| (&line[s.start..s.end], s))
            .collect()
    }

    #[test]
    fn recognizes_logs_and_rotations() {
        for path in [
            "Default.log",
            "logs/Пример.LOG",
            "a.log.1",
            "trace.Log.100",
            "trace.log.2026-12-11",
        ] {
            assert_eq!(language_label(Path::new(path)), "Log");
        }
        for path in [
            "logs/log.txt",
            "log",
            "a.log.",
            "a.log.md",
            "a.log.gz",
            "a.log.0.txt",
        ] {
            assert!(!is_log_path(Path::new(path)));
        }
    }

    #[test]
    fn dotnet_headers_separate_time_level_source_and_event_id_in_both_themes() {
        let line = "2026-12-11 09:49:07.192  info: BatteryScan.ServiceTool.App [0]";
        for light in [false, true] {
            let spans = tokens(line, light);
            assert_eq!(
                spans.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
                [
                    "2026-12-11 09:49:07.192",
                    "info:",
                    "BatteryScan.ServiceTool.App",
                    "[0]"
                ]
            );
            assert!(spans[1].1.bold);
            assert_ne!(spans[1].1.color, spans[2].1.color);
            let colors =
                ["trce:", "dbug:", "info:", "warn:", "fail:"].map(|s| tokens(s, light)[0].1.color);
            for (i, color) in colors.iter().enumerate() {
                assert!(!colors[..i].contains(color));
            }
            for (alias, level) in [
                ("[DBG]", 1),
                ("[INF]", 2),
                ("WARNING", 3),
                ("[ERR]", 4),
                ("crit:", 4),
                ("FATAL", 4),
            ] {
                assert_eq!(tokens(alias, light)[0].1.color, colors[level]);
            }
        }
        assert_ne!(tokens(line, false), tokens(line, true));
    }

    #[test]
    fn log4net_and_nlog_preserve_thread_logger_and_severity_fields() {
        assert_eq!(
            tokens("[2026-12-11 09:49:07.192]", false)[0].1.color,
            tokens("2026-12-11 09:49:07.192", false)[0].1.color
        );
        for (line, expected) in [
            (
                "2026-12-11 09:49:07,192 [Worker #2] WARN  App.Service - timeout",
                [
                    "2026-12-11 09:49:07,192",
                    "[Worker #2]",
                    "WARN",
                    "App.Service",
                ],
            ),
            (
                "2026-12-11 09:49:07.1923|Warn|Worker|42|timeout",
                ["2026-12-11 09:49:07.1923", "Warn", "Worker", "42"],
            ),
        ] {
            let fields = tokens(line, false);
            assert_eq!(fields.iter().map(|(s, _)| *s).collect::<Vec<_>>(), expected);
            let level = fields.iter().find(|(_, span)| span.bold).unwrap();
            assert_eq!(level.1.color, tokens("warn:", false)[0].1.color);
        }
    }

    #[test]
    fn microsoft_console_and_json_use_the_same_level_without_coloring_the_message_as_an_error() {
        let console = tokens("fail: Program[42]", true);
        assert_eq!(
            console.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
            ["fail:", "Program", "[42]"]
        );
        let json = tokens(
            r#"{"LogLevel":"Error","Category":"Program","EventId":42,"Message":"ERROR"}"#,
            true,
        );
        assert_eq!(json[1].1.color, console[0].1.color);
        assert_eq!(json[3].1.color, console[1].1.color);
        assert_eq!(json[5].1.color, console[2].1.color);
        assert!(!json[7].1.bold);
        assert_ne!(json[1].1.color, json[7].1.color);
    }

    #[test]
    fn log_values_are_not_reinterpreted_as_levels_and_utf8_offsets_are_safe() {
        let line = r#"💡 Путь="ERROR" D:\Logs\WARN\app.log https://host/error ok=true 0xFF"#;
        let spans = tokens(line, false);
        assert!(spans.iter().all(|(_, span)| !span.bold));
        assert!(spans.iter().any(|(s, _)| *s == r#""ERROR""#));
        let long = format!("warn: {}🚀", "界".repeat(MAX_SHAPED_LINE_BYTES));
        assert_eq!(tokens(&long, false)[0].0, "warn:");
    }

    #[test]
    fn limits_long_records_without_losing_the_next_line() {
        let line = format!("info: {}💡ERROR", " ".repeat(MAX_SHAPED_LINE_BYTES - 7));
        let document = format!("{line}\r\ncrit: stop");
        let rows = highlight_document_for_theme(Path::new("app.log"), &document, false);
        assert_eq!(rows[0].len(), 1);
        assert_eq!(rows[1][0].color, tokens("ERROR", false)[0].1.color);
        assert!(
            highlight_code_snippet_for_theme("log", &document, true, Duration::ZERO)
                .iter()
                .all(Vec::is_empty)
        );
    }

    #[test]
    fn log_diff_and_markdown_keep_line_offsets_and_exception_frames() {
        let lines = [
            "2026-12-11T09:49:07.192Z [ERR] System.IO.IOException",
            "   at App.Main()",
            "",
        ];
        let doc = highlight_document_for_theme(Path::new("app.log.2"), &lines.join("\r\n"), false);
        let diff = highlight_code_segments_for_theme(
            Path::new("app.log"),
            &lines.map(|s| (s, true)),
            false,
        );
        let snippet = highlight_code_snippet_for_theme(
            "LOG",
            &lines.join("\n"),
            false,
            Duration::from_secs(1),
        );
        assert_eq!(doc, diff);
        assert_eq!(doc, snippet);
        assert_eq!(doc.len(), 3);
        assert_eq!(&lines[0][..doc[0][0].end], "2026-12-11T09:49:07.192Z");
        assert!(doc[0][2].bold);
        assert!(doc[1][0].italic);
        assert!(doc[2].is_empty());
    }
}
