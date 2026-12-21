//! Multi-language TextMate syntax highlighting powered by `syntect`.
//!
//! Provides stateful multi-line highlighting for the integrated code editor
//! (including embedded languages like `<style>` CSS and `<script>` JS inside HTML)
//! as well as lightweight line-stream highlighting for side-by-side and unified Diff views.

use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use syntect::highlighting::{
    FontStyle, HighlightIterator, HighlightState, Highlighter, Theme, ThemeSet,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

mod log;
pub use log::{is_log_path, try_highlight_log_line};

/// Keep the log tokenizer and editor layout on the same bounded UTF-8 prefix.
pub const MAX_SHAPED_LINE_BYTES: usize = 8 * 1024;

/// A fenced Markdown snippet shares its caller's rendering budget.
const MAX_HIGHLIGHT_LINES: usize = 8_000;
/// Cap per-line tokenizing at 4 KiB so minified single-line bundles never stall regex engines.
const MAX_LINE_BYTES: usize = 4_096;
/// Reset `syntect`'s parser when scope nesting exceeds this depth; `syntect` 5.3 can enter
/// pathological backtracking / non-consuming loops near its internal stack cap (100) on
/// fragmented diff hunks or unmatched brackets.
const MAX_SCOPE_DEPTH: usize = 24;
/// If consecutive lines take longer than this to parse, the internal `with_prototype` stack is
/// bloated even without deep scopes — reset state before the next line can stall. Using a
/// two-line streak avoids false resets when `syntect` lazily compiles regexes on first entry
/// into an embedded syntax (e.g. `<style>` CSS or `<script>` JS).
const SLOW_LINE_RESET_THRESHOLD: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntaxSpan {
    pub start: usize,
    pub end: usize,
    pub color: u32,
    pub bold: bool,
    pub italic: bool,
}

struct Engine {
    syntaxes: SyntaxSet,
    dark_theme: Theme,
    light_theme: Theme,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| {
        let syntaxes = SyntaxSet::load_defaults_newlines();
        let themes = ThemeSet::load_defaults();
        let dark_theme = themes
            .themes
            .get("base16-ocean.dark")
            .or_else(|| themes.themes.get("base16-eighties.dark"))
            .or_else(|| themes.themes.values().next())
            .cloned()
            .unwrap_or_default();
        let light_theme = themes
            .themes
            .get("InspiredGitHub")
            .or_else(|| themes.themes.get("base16-ocean.light"))
            .or_else(|| themes.themes.get("Solarized (light)"))
            .or_else(|| themes.themes.values().next())
            .cloned()
            .unwrap_or_default();
        Engine {
            syntaxes,
            dark_theme,
            light_theme,
        }
    })
}

/// XML file names that can be recognized without reading a file from the tree.
pub fn is_xml_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if ext.eq_ignore_ascii_case("config") {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        return ["app", "web", "machine", "nuget"]
            .iter()
            .any(|base| stem.eq_ignore_ascii_case(base))
            || stem.rsplit_once('.').is_some_and(|(_, ext)| {
                ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("exe")
            });
    }
    [
        "xml", "plist", "xsd", "xsl", "xslt", "xaml", "resx", "csproj", "vbproj", "fsproj",
        "props", "targets",
    ]
    .iter()
    .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

fn uses_xml_syntax(path: &Path, text: &str) -> bool {
    if is_xml_path(path) {
        return true;
    }
    // The status bar also runs this on large buffers. Only inspect the start,
    // without stripping bytes from the text passed to the highlighter.
    let header = truncate_to_char_boundary(text, 1024)
        .trim_start_matches('\u{feff}')
        .trim_start();
    if !header.starts_with('<') {
        return false;
    }
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["svg", "html", "htm", "xhtml", "md", "markdown", "mdx"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
    {
        return false;
    }
    header
        .strip_prefix("<?xml")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        || header.strip_prefix("<configuration").is_some_and(|rest| {
            rest.starts_with(['>', ' ', '\t', '\r', '\n']) || rest.starts_with("/>")
        })
}

fn find_syntax<'a>(syntaxes: &'a SyntaxSet, path: &Path, text: &str) -> &'a SyntaxReference {
    if uses_xml_syntax(path, text)
        && let Some(xml) = syntaxes.find_syntax_by_extension("xml")
    {
        return xml;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let lower_name = name.to_ascii_lowercase();

    match lower_name.as_str() {
        "cargo.toml" => {
            if let Some(s) = syntaxes
                .find_syntax_by_extension("toml")
                .or_else(|| syntaxes.find_syntax_by_extension("ini"))
            {
                return s;
            }
        }
        "makefile" | "gnumakefile" => {
            if let Some(s) = syntaxes.find_syntax_by_name("Makefile") {
                return s;
            }
        }
        "dockerfile" | ".gitignore" | ".gitattributes" | ".ignore" | ".dockerignore" | ".env"
        | ".zshrc" | ".bashrc" => {
            if let Some(s) = syntaxes.find_syntax_by_extension("sh") {
                return s;
            }
        }
        _ => {}
    }

    if lower_name.starts_with(".env.")
        && let Some(s) = syntaxes.find_syntax_by_extension("sh")
    {
        return s;
    }

    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower_ext = ext.to_ascii_lowercase();
        if let Some(s) = syntaxes.find_syntax_by_extension(&lower_ext) {
            return s;
        }
        let fallback_ext = match lower_ext.as_str() {
            "ts" | "tsx" | "mts" | "cts" | "jsx" | "mjs" | "cjs" => Some("js"),
            "toml" | "conf" | "cfg" | "properties" => Some("ini"),
            "jsonc" | "jsonl" | "geojson" => Some("json"),
            "kt" | "kts" | "gradle" => Some("java"),
            "vue" | "svelte" | "xhtml" => Some("html"),
            "svg" => Some("xml"),
            "scss" | "sass" | "less" => Some("css"),
            "mdx" | "markdown" => Some("md"),
            "zsh" | "fish" | "bash" => Some("sh"),
            _ => None,
        };
        if let Some(ext) = fallback_ext
            && let Some(s) = syntaxes.find_syntax_by_extension(ext)
        {
            return s;
        }
    }

    syntaxes.find_syntax_plain_text()
}

fn find_syntax_by_language_hint<'a>(syntaxes: &'a SyntaxSet, token: &str) -> &'a SyntaxReference {
    if token.is_empty() {
        return syntaxes.find_syntax_plain_text();
    }
    let mapped_path = match token {
        "rs" | "rust" => Some("a.rs"),
        "ts" | "typescript" | "mts" | "cts" => Some("a.ts"),
        "tsx" => Some("a.tsx"),
        "js" | "javascript" | "mjs" | "cjs" => Some("a.js"),
        "jsx" => Some("a.jsx"),
        "sh" | "bash" | "zsh" | "fish" | "shell" | "console" | "shellsession" => Some("a.sh"),
        "py" | "python" | "py3" | "pyi" => Some("a.py"),
        "yml" | "yaml" => Some("a.yml"),
        "json" | "jsonc" | "json5" | "jsonl" => Some("a.json"),
        "toml" => Some("a.toml"),
        "ini" | "conf" | "cfg" | "properties" => Some("a.ini"),
        "md" | "markdown" | "mdx" => Some("a.md"),
        "html" | "htm" | "xhtml" => Some("a.html"),
        "css" => Some("a.css"),
        "scss" | "sass" | "less" => Some("a.scss"),
        "xml" | "svg" | "plist" => Some("a.xml"),
        "go" | "golang" => Some("a.go"),
        "java" => Some("a.java"),
        "kt" | "kotlin" | "kts" => Some("a.kt"),
        "swift" => Some("a.swift"),
        "c" => Some("a.c"),
        "cpp" | "c++" | "cxx" | "cc" | "hpp" => Some("a.cpp"),
        "cs" | "csharp" => Some("a.cs"),
        "sql" | "postgres" | "postgresql" | "mysql" | "sqlite" => Some("a.sql"),
        "rb" | "ruby" => Some("a.rb"),
        "php" => Some("a.php"),
        "lua" => Some("a.lua"),
        "r" => Some("a.r"),
        "dockerfile" | "docker" => Some("Dockerfile"),
        "makefile" | "make" => Some("Makefile"),
        "diff" | "patch" => Some("a.diff"),
        _ => None,
    };
    if let Some(pseudo) = mapped_path {
        let s = find_syntax(syntaxes, Path::new(pseudo), "");
        if s.name != syntaxes.find_syntax_plain_text().name {
            return s;
        }
    }
    syntaxes
        .find_syntax_by_token(token)
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text())
}

/// Human-readable display label for the detected language of `path`.
pub fn language_label(path: &Path) -> &'static str {
    language_label_for_text(path, "")
}

/// Use the live editor buffer so unsaved changes to an XML header are reflected too.
pub fn language_label_for_text(path: &Path, text: &str) -> &'static str {
    if is_log_path(path) {
        return "Log";
    }
    if uses_xml_syntax(path, text) {
        return "XML";
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match name.as_str() {
        "dockerfile" => return "Dockerfile",
        "makefile" | "gnumakefile" => return "Makefile",
        ".gitignore" | ".gitattributes" | ".ignore" => return "Git Ignore",
        "cargo.toml" => return "TOML",
        "cargo.lock" => return "TOML (Lock)",
        _ => {}
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "Rust",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JSX",
        "html" | "htm" => "HTML",
        "svg" => "SVG",
        "css" => "CSS",
        "scss" | "sass" => "SCSS",
        "less" => "Less",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "json" | "jsonc" | "jsonl" => "JSON",
        "yml" | "yaml" => "YAML",
        "toml" => "TOML",
        "ini" | "conf" | "cfg" | "properties" => "Config",
        "md" | "markdown" | "mdx" => "Markdown",
        "py" | "pyi" => "Python",
        "go" => "Go",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "swift" => "Swift",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" => "C++",
        "cs" => "C#",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "sql" => "SQL",
        _ => "Plain Text",
    }
}

/// Brighten very dark foreground colors slightly so every token stays crisp on `#191a1c`.
#[inline]
fn adjust_dark_fg(r: u8, g: u8, b: u8) -> u32 {
    let luma = (0.299 * f32::from(r)) + (0.587 * f32::from(g)) + (0.114 * f32::from(b));
    let (r, g, b) = if luma < 92.0 {
        let boost = (92.0 - luma) * 0.65;
        (
            (f32::from(r) + boost).min(255.0) as u8,
            (f32::from(g) + boost).min(255.0) as u8,
            (f32::from(b) + boost).min(255.0) as u8,
        )
    } else {
        (r, g, b)
    };
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

/// Deepen overly bright foreground tokens so comments and yellows remain crisp on `#ffffff`
/// as well as soft green/red diff backgrounds.
#[inline]
fn adjust_light_fg(r: u8, g: u8, b: u8) -> u32 {
    let luma = (0.299 * f32::from(r)) + (0.587 * f32::from(g)) + (0.114 * f32::from(b));
    let (r, g, b) = if luma > 152.0 {
        let scale = 148.0 / luma.max(1.0);
        (
            (f32::from(r) * scale).clamp(0.0, 255.0) as u8,
            (f32::from(g) * scale).clamp(0.0, 255.0) as u8,
            (f32::from(b) * scale).clamp(0.0, 255.0) as u8,
        )
    } else {
        (r, g, b)
    };
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

fn truncate_to_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

struct SafeLineHighlighter<'a> {
    highlighter: Highlighter<'a>,
    syntax: &'a SyntaxReference,
    parse_state: ParseState,
    highlight_state: HighlightState,
    slow_streak: u8,
}

impl<'a> SafeLineHighlighter<'a> {
    fn new(syntax: &'a SyntaxReference, theme: &'a Theme) -> Self {
        let highlighter = Highlighter::new(theme);
        let highlight_state = HighlightState::new(&highlighter, ScopeStack::new());
        Self {
            highlighter,
            syntax,
            parse_state: ParseState::new(syntax),
            highlight_state,
            slow_streak: 0,
        }
    }

    fn reset(&mut self) {
        self.parse_state = ParseState::new(self.syntax);
        self.highlight_state = HighlightState::new(&self.highlighter, ScopeStack::new());
        self.slow_streak = 0;
    }

    fn highlight_line(
        &mut self,
        syntaxes: &SyntaxSet,
        raw_line: &str,
        content_len: usize,
        light: bool,
    ) -> Vec<SyntaxSpan> {
        let owned_sample: Option<String>;
        let sample: &str = if raw_line.len() > MAX_LINE_BYTES {
            let truncated = truncate_to_char_boundary(raw_line, MAX_LINE_BYTES);
            if raw_line.ends_with('\n') && !truncated.ends_with('\n') {
                let mut s = String::with_capacity(truncated.len() + 1);
                s.push_str(truncated);
                s.push('\n');
                owned_sample = Some(s);
                owned_sample.as_deref().unwrap_or(truncated)
            } else {
                truncated
            }
        } else {
            raw_line
        };
        let effective_len = content_len.min(sample.trim_end_matches(['\r', '\n']).len());
        let line_start = Instant::now();
        let Ok(ops) = self.parse_state.parse_line(sample, syntaxes) else {
            self.reset();
            return Vec::new();
        };
        let iter = HighlightIterator::new(
            &mut self.highlight_state,
            &ops[..],
            sample,
            &self.highlighter,
        );
        let mut spans = Vec::new();
        let mut offset = 0usize;
        for (style, segment) in iter {
            let seg_len = segment.len();
            let start = offset;
            let end = (offset + seg_len).min(effective_len);
            offset += seg_len;
            if effective_len == 0 || start >= effective_len || start >= end {
                continue;
            }
            let color = if light {
                adjust_light_fg(style.foreground.r, style.foreground.g, style.foreground.b)
            } else {
                adjust_dark_fg(style.foreground.r, style.foreground.g, style.foreground.b)
            };
            let bold = style.font_style.contains(FontStyle::BOLD);
            let italic = style.font_style.contains(FontStyle::ITALIC);
            spans.push(SyntaxSpan {
                start,
                end,
                color,
                bold,
                italic,
            });
        }
        if line_start.elapsed() > SLOW_LINE_RESET_THRESHOLD {
            self.slow_streak = self.slow_streak.saturating_add(1);
        } else {
            self.slow_streak = 0;
        }
        if self.highlight_state.path.len() > MAX_SCOPE_DEPTH || self.slow_streak >= 2 {
            self.reset();
        }
        spans
    }
}

/// Highlight an entire document preserving multi-line syntax state (e.g. HTML `<style>` CSS,
/// `<script>` JS, multi-line comments, and multi-line strings).
///
/// Returns one `Vec<SyntaxSpan>` per line (indices match `text.split('\n')` with trailing `\r`
/// excluded from byte offsets).
pub fn highlight_document(path: &Path, text: &str) -> Vec<Vec<SyntaxSpan>> {
    highlight_document_for_theme(path, text, crate::theme::is_light())
}

/// Highlight an entire document with an explicit light/dark theme selection.
pub fn highlight_document_for_theme(path: &Path, text: &str, light: bool) -> Vec<Vec<SyntaxSpan>> {
    let mut result = Vec::new();
    highlight_document_batches(path, text, light, |rows| {
        result.extend(rows);
        true
    });
    result
}

/// Publish partial results while retaining the parser state across batches.
/// Returning false stops work when a tab closes or a newer revision wins.
pub fn highlight_document_batches(
    path: &Path,
    text: &str,
    light: bool,
    mut publish: impl FnMut(Vec<Vec<SyntaxSpan>>) -> bool,
) {
    let mut parser = document_parser(path, text, light);
    let mut batch = Vec::new();
    let mut started = Instant::now();
    for line in LinesWithEndings::from(text) {
        let len = line.trim_end_matches(['\r', '\n']).len();
        batch.push(match &mut parser {
            Some(highlighter) => highlighter.highlight_line(&engine().syntaxes, line, len, light),
            None => log::document_line(&line[..len], light),
        });
        if batch.len() >= 256 || started.elapsed() >= Duration::from_millis(32) {
            if !publish(std::mem::take(&mut batch)) {
                return;
            }
            started = Instant::now();
        }
    }
    if text.is_empty() || text.ends_with('\n') {
        batch.push(Vec::new());
    }
    if !batch.is_empty() {
        publish(batch);
    }
}

/// Highlight a sequence of code lines (without trailing newlines), suitable for Diff viewers.
pub fn highlight_code_lines(path: &Path, lines: &[&str]) -> Vec<Vec<SyntaxSpan>> {
    highlight_code_lines_for_theme(path, lines, crate::theme::is_light())
}

/// Highlight a Markdown fenced code snippet using a language hint and bounded wall-clock budget.
///
/// Returns one `Vec<SyntaxSpan>` per line matching `code.split('\n')` (with trailing `\r` excluded).
pub fn highlight_code_snippet_for_theme(
    language_hint: &str,
    code: &str,
    light: bool,
    budget: Duration,
) -> Vec<Vec<SyntaxSpan>> {
    let token = language_hint
        .trim_start()
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if token == "log" {
        return log::highlight(code.split('\n'), light, MAX_HIGHLIGHT_LINES, budget);
    }
    let eng = engine();
    let syntax = find_syntax_by_language_hint(&eng.syntaxes, &token);
    let theme = if light {
        &eng.light_theme
    } else {
        &eng.dark_theme
    };
    let mut highlighter = SafeLineHighlighter::new(syntax, theme);
    let mut result = Vec::new();
    if code.is_empty() {
        result.push(Vec::new());
        return result;
    }

    let started = Instant::now();
    let mut budget_exceeded = false;
    let mut processed = 0usize;
    for (idx, line_with_ending) in LinesWithEndings::from(code).enumerate() {
        let content_len = line_with_ending.trim_end_matches(['\r', '\n']).len();
        if idx >= MAX_HIGHLIGHT_LINES || budget_exceeded {
            result.push(Vec::new());
            continue;
        }
        if processed > 0 && processed.is_multiple_of(16) && started.elapsed() >= budget {
            budget_exceeded = true;
            result.push(Vec::new());
            continue;
        }
        processed += 1;
        result.push(highlighter.highlight_line(
            &eng.syntaxes,
            line_with_ending,
            content_len,
            light,
        ));
    }
    if code.ends_with('\n') {
        result.push(Vec::new());
    }
    result
}

/// Highlight a sequence of code lines with an explicit light/dark theme selection.
pub fn highlight_code_lines_for_theme(
    path: &Path,
    lines: &[&str],
    light: bool,
) -> Vec<Vec<SyntaxSpan>> {
    let segments: Vec<(&str, bool)> = lines.iter().map(|&line| (line, false)).collect();
    highlight_code_segments_for_theme(path, &segments, light)
}

/// Highlight a sequence of segmented code lines (without trailing newlines) where each entry is
/// `(line, reset_state_before)`. Resetting parser state at diff hunk boundaries prevents
/// unmatched brackets from accumulating across disconnected hunks.
pub fn highlight_code_segments(path: &Path, lines: &[(&str, bool)]) -> Vec<Vec<SyntaxSpan>> {
    highlight_code_segments_for_theme(path, lines, crate::theme::is_light())
}

/// Highlight segmented code lines with an explicit light/dark theme selection.
pub fn highlight_code_segments_for_theme(
    path: &Path,
    lines: &[(&str, bool)],
    light: bool,
) -> Vec<Vec<SyntaxSpan>> {
    let mut parser = SegmentHighlighter::new(path, lines.iter().map(|entry| entry.0), light);
    lines
        .iter()
        .map(|&(line, reset)| parser.highlight(line, reset))
        .collect()
}

fn document_parser(path: &Path, text: &str, light: bool) -> Option<SafeLineHighlighter<'static>> {
    if is_log_path(path) {
        return None;
    }
    let eng = engine();
    let syntax = find_syntax(&eng.syntaxes, path, text);
    let theme = if light {
        &eng.light_theme
    } else {
        &eng.dark_theme
    };
    Some(SafeLineHighlighter::new(syntax, theme))
}

/// One side of a diff. Keep the parser alive across UI updates, resetting only at hunk boundaries.
pub struct SegmentHighlighter {
    parser: Option<SafeLineHighlighter<'static>>,
    buffer: String,
    light: bool,
}

impl SegmentHighlighter {
    pub fn new<'a>(path: &Path, mut lines: impl Iterator<Item = &'a str>, light: bool) -> Self {
        let first_line = lines.find(|line| !line.trim().is_empty()).unwrap_or("");
        Self {
            parser: document_parser(path, first_line, light),
            buffer: String::new(),
            light,
        }
    }

    pub fn highlight(&mut self, line: &str, reset_before: bool) -> Vec<SyntaxSpan> {
        let Some(parser) = &mut self.parser else {
            return log::document_line(line, self.light);
        };
        if reset_before {
            parser.reset();
        }
        let sample = truncate_to_char_boundary(line, MAX_LINE_BYTES);
        self.buffer.clear();
        self.buffer.push_str(sample);
        self.buffer.push('\n');
        parser.highlight_line(&engine().syntaxes, &self.buffer, sample.len(), self.light)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_matches_editor_for_registered_extensions_and_special_paths() {
        let mut files = std::collections::BTreeSet::new();
        for syntax in engine().syntaxes.syntaxes() {
            for ext in &syntax.file_extensions {
                files.insert(format!("test.{ext}"));
            }
        }
        files.extend(
            [
                "Cargo.toml",
                "Makefile",
                "Dockerfile",
                ".gitignore",
                ".env.local",
                "test.ts",
                "test.tsx",
                "test.jsonc",
                "test.kt",
                "test.vue",
                "test.scss",
                "test.mdx",
                "test.zsh",
                "test.csproj",
                "test.dll.config",
                "test.xaml",
                "test.log",
                "test.log.1",
                "test.txt",
                "test.unknown",
            ]
            .map(str::to_owned),
        );
        for file in files {
            let path = Path::new(&file);
            let lines = if is_log_path(path) {
                [
                    "2026-12-11 09:49:07.192 info: ready",
                    "ERROR: retry",
                    "WARN: timeout",
                ]
            } else if is_xml_path(path) {
                [
                    "<configuration>",
                    "  <add key=\"имя\" />",
                    "</configuration>",
                ]
            } else {
                ["/* comment", "end */", "value = \"пример\" + 123"]
            };
            let text = format!("{}\n", lines.join("\n"));
            for light in [false, true] {
                let expected = highlight_document_for_theme(path, &text, light);
                assert_eq!(
                    highlight_code_lines_for_theme(path, &lines, light),
                    &expected[..lines.len()],
                    "{file}, light={light}"
                );
            }
        }
    }

    #[test]
    fn diff_segments_keep_highlighting_after_five_thousand_lines() {
        for (file, line) in [
            ("app.log.1", "2026-12-11 09:49:07.192 ERROR: сбой"),
            ("app.dll.config", "<add key=\"имя\" value=\"1\" />"),
            ("app.cs", "public int Count = 42;"),
        ] {
            let mut lines = vec![("", false); 5100];
            lines[0] = (line, true);
            lines[5099] = (line, false);
            let result = highlight_code_segments_for_theme(Path::new(file), &lines, false);
            assert!(!result[0].is_empty(), "{file}");
            assert_eq!(result[0], result[5099], "{file}");
        }
    }

    #[test]
    fn document_batches_keep_csharp_state_and_color_the_tail_in_both_themes() {
        let text = format!(
            "/*\n{}*/\npublic int Count = 42;\n",
            "still a comment\n".repeat(8192)
        );
        for light in [false, true] {
            let mut rows = Vec::new();
            let mut batches = 0;
            highlight_document_batches(Path::new("Service.cs"), &text, light, |batch| {
                assert!((1..=256).contains(&batch.len()));
                batches += 1;
                rows.extend(batch);
                true
            });
            assert!(batches > 32);
            assert_eq!(rows.len(), 8196);
            assert!(!rows[1].is_empty());
            for i in [288, 8000, 8192] {
                assert_eq!(rows[i], rows[1]);
            }
            assert!(rows[8194].windows(2).any(|s| s[0].color != s[1].color));
            assert!(rows[8195].is_empty());
        }
    }

    #[test]
    fn streaming_documents_can_cancel_and_keep_log_rows_aligned_after_8000_lines() {
        let text = "2026-12-11 09:49:07.192 info: запись 🚀\r\n".repeat(8100);
        for file in ["app.cs", "app.log"] {
            let mut calls = 0;
            highlight_document_batches(Path::new(file), &text, false, |_| {
                calls += 1;
                false
            });
            assert_eq!(calls, 1);
        }
        let rows = highlight_document_for_theme(Path::new("app.log"), &text, false);
        assert_eq!(rows.len(), 8101);
        assert!(!rows[0].is_empty());
        assert!(rows[..8100].iter().all(|r| r == &rows[0]));
        assert!(rows[8100].is_empty());
    }

    #[test]
    fn xml_dotnet_configs_match_xml_even_in_partial_diffs_without_a_header() {
        let line = r#"<assemblyIdentity name="System.IO.Ports" culture="neutral" />"#;
        for light in [false, true] {
            let xml = highlight_document_for_theme(Path::new("sample.xml"), line, light);
            let color_at = |token: &str| {
                let offset = line.find(token).unwrap();
                xml[0]
                    .iter()
                    .find(|s| s.start <= offset && offset < s.end)
                    .unwrap()
                    .color
            };
            assert_ne!(color_at("assemblyIdentity"), color_at("name"));
            assert_ne!(color_at("name"), color_at("System.IO.Ports"));
            for name in [
                "BatteryScan.dll.config",
                "CLIENT.EXE.CONFIG",
                "App.config",
                "Web.config",
                "project.csproj",
                "Window.xaml",
            ] {
                let path = Path::new(name);
                assert_eq!(language_label(path), "XML", "{name}");
                assert_eq!(
                    highlight_document_for_theme(path, line, light),
                    xml,
                    "{name}"
                );
                assert_eq!(
                    highlight_code_segments_for_theme(path, &[(line, true)], light),
                    xml,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn xml_header_drives_the_label_and_highlighting_without_an_xml_extension() {
        for header in [
            "\u{feff}  <?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<?xml version='1.0'?>",
            "<configuration>",
            "<configuration xmlns=\"urn:test\">",
        ] {
            let text = format!(
                "{header}\r\n  <!-- Проверка -->\r\n  <add key=\"порт\" value=\"COM1\" />\r\n"
            );
            let lines = text.lines().collect::<Vec<_>>();
            let xml = Path::new("sample.xml");
            let expected = highlight_document_for_theme(xml, &text, false);
            let diff = highlight_code_lines_for_theme(xml, &lines, true);
            for name in ["settings.config", "data.txt", "manifest", "settings.custom"] {
                let path = Path::new(name);
                assert_eq!(language_label_for_text(path, &text), "XML");
                assert_eq!(highlight_document_for_theme(path, &text, false), expected);
                assert_eq!(highlight_code_lines_for_theme(path, &lines, true), diff);
            }
        }
    }

    #[test]
    fn xml_detection_ignores_embedded_markup_and_preserves_specialized_formats() {
        let path = Path::new("settings.config");
        for text in [
            "",
            "[server]\nport=80",
            "{\"value\":\"<configuration>\"}",
            "Report\n<?xml version=\"1.0\"?>",
            "<?xml-stylesheet type=\"text/css\"?>",
            "<configurationErrors>",
        ] {
            assert_eq!(language_label_for_text(path, text), "Plain Text", "{text}");
        }
        let header = "<?xml version=\"1.0\"?>";
        for name in ["icon.svg", "page.html", "notes.md", "events.log"] {
            let path = Path::new(name);
            assert_eq!(language_label_for_text(path, header), language_label(path));
        }
    }

    #[test]
    fn highlights_html_with_embedded_style_css_and_chinese() {
        let html = "<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n<style>\n:root { --bg: #f4f6fa; }\nbody { margin: 0; /* 中文注释 */ }\n</style>\n</head>\n</html>";
        let lines = highlight_document(Path::new("index.html"), html);
        let raw_lines: Vec<&str> = html.split('\n').collect();
        assert_eq!(lines.len(), raw_lines.len());
        // Check every span stays strictly inside UTF-8 char boundaries
        for (line_text, spans) in raw_lines.iter().zip(&lines) {
            assert!(!spans.is_empty(), "expected spans for {line_text}");
            for span in spans {
                assert!(span.start < span.end);
                assert!(span.end <= line_text.len());
                assert!(line_text.is_char_boundary(span.start));
                assert!(line_text.is_char_boundary(span.end));
            }
        }
        // Embedded CSS line should produce multiple distinct token colors
        let css_colors: std::collections::BTreeSet<u32> =
            lines[4].iter().map(|s| s.color).collect();
        assert!(css_colors.len() >= 2);
    }

    #[test]
    fn highlights_rust_multiline_comment_and_minified_line_safely() {
        let rust =
            "/* 跨行中文注释\n   第二行仍然在注释中 */\npub fn main() { println!(\"你好 🚀\"); }";
        let lines = highlight_document(Path::new("src/main.rs"), rust);
        assert_eq!(lines.len(), 3);
        assert!(!lines[0].is_empty());
        assert!(!lines[1].is_empty());
        assert!(!lines[2].is_empty());

        // Minified 6KB line with Chinese characters must never panic
        let long_line = "const a = \"中文\"; ".repeat(400);
        let res = highlight_code_lines(Path::new("bundle.js"), &[&long_line]);
        assert_eq!(res.len(), 1);
        for span in &res[0] {
            assert!(long_line.is_char_boundary(span.start));
            assert!(long_line.is_char_boundary(span.end));
        }
    }

    #[test]
    fn deeply_unclosed_js_fragments_never_hang_syntect() {
        // Simulate dozens of disconnected hunks opening blocks/parens without closing them,
        // followed by arrow functions inside `useMemo(...)` — the exact pattern that previously
        // drove `syntect`'s parser stack to 100 and triggered an infinite loop.
        let mut lines: Vec<String> = Vec::new();
        for i in 0..80 {
            lines.push(format!("  if (cond_{i} && check({i})) {{"));
            lines.push(format!("    const fn_{i} = (arg = {{}}) => {{"));
        }
        lines.push("    const quickButtonMessage = useMemo(".to_owned());
        lines.push(
            "      () => showRecommendQuickButton && this.getLastRecommendQuickButtonSourceMessage(validMessages),"
                .to_owned(),
        );
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let started = Instant::now();
        let spans = highlight_code_lines(Path::new("pages/room/index.js"), &refs);
        assert_eq!(spans.len(), refs.len());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "highlighting unclosed JS fragments took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn segmented_highlighting_resets_unclosed_multiline_comment_across_hunks() {
        let segments = [
            ("/* unclosed comment from hunk 1", true),
            ("   still comment in hunk 1", false),
            ("const value = 42;", true),
        ];
        let res = highlight_code_segments(Path::new("app.js"), &segments);
        assert_eq!(res.len(), 3);
        // After reset on hunk 2, `const value = 42;` must be tokenized as code (multiple colors),
        // not swallowed into the unclosed comment from hunk 1.
        let colors: std::collections::BTreeSet<u32> = res[2].iter().map(|s| s.color).collect();
        assert!(colors.len() >= 2);
    }

    #[test]
    fn light_theme_highlights_with_crisp_contrast_and_differs_from_dark() {
        let code = "// comment\npub fn greet(name: &str) -> String { format!(\"hi {name}\") }";
        let dark = highlight_document_for_theme(Path::new("lib.rs"), code, false);
        let light = highlight_document_for_theme(Path::new("lib.rs"), code, true);
        assert_eq!(dark.len(), 2);
        assert_eq!(light.len(), 2);
        assert!(!light[0].is_empty());
        assert!(!light[1].is_empty());

        // Light mode foreground tokens should stay dark enough to read cleanly on #ffffff
        for line in &light {
            for span in line {
                let r = ((span.color >> 16) & 0xff) as f32;
                let g = ((span.color >> 8) & 0xff) as f32;
                let b = (span.color & 0xff) as f32;
                let luma = 0.299 * r + 0.587 * g + 0.114 * b;
                assert!(
                    luma <= 155.0,
                    "expected crisp light-theme luma <= 155, got {luma} for #{:06x}",
                    span.color
                );
            }
        }
        assert_ne!(dark[1], light[1]);
    }

    #[test]
    fn highlights_code_snippets_by_language_hint_safely() {
        let budget = Duration::from_millis(400);
        for (lang, snippet) in [
            (
                "rust",
                "pub fn add(a: i32, b: i32) -> i32 { a + b } // 中文",
            ),
            (
                "typescript",
                "const msg: string = '你好';\nexport default msg;",
            ),
            ("bash", "#!/usr/bin/env bash\necho \"hello\" && exit 0"),
            ("unknown-lang-xyz", "plain text 中文内容"),
        ] {
            for light in [false, true] {
                let spans = highlight_code_snippet_for_theme(lang, snippet, light, budget);
                let lines: Vec<&str> = snippet.split('\n').collect();
                assert_eq!(spans.len(), lines.len(), "lang={lang}");
                for (line, line_spans) in lines.iter().zip(&spans) {
                    for span in line_spans {
                        assert!(span.start < span.end);
                        assert!(span.end <= line.len());
                        assert!(line.is_char_boundary(span.start));
                        assert!(line.is_char_boundary(span.end));
                    }
                }
                if lang != "unknown-lang-xyz" {
                    assert!(
                        spans.iter().any(|s| !s.is_empty()),
                        "expected non-empty spans for lang={lang}"
                    );
                }
            }
        }
    }
}
