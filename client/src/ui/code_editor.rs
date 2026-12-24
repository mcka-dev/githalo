use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use githalo::code_style;
use githalo::project_files::{
    FileVersion, GutterDiffHunk, GutterDiffKind, GutterDiffMap, ProjectFileSave,
    rollback_hunk_in_text,
};
use githalo::syntax::{self, MAX_SHAPED_LINE_BYTES, SyntaxSpan};
use githalo::workspace::BlameLine;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementInputHandler,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, FontStyle, FontWeight,
    KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Role, ScrollEvent,
    SharedString, Task, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, canvas, div, fill, point, prelude::*, px, rgb, rgba, size,
};

use super::components::theme;
use super::edit_menu::{EditCommand, EditMenu, EditMenuHost};
use super::scrollbar::{
    compute_vscroll_thumb_geometry, horizontal_thumb, thumb_rgba, track_click_offset,
};

mod edit_menu;
pub(super) mod filters;
mod paging;
use githalo::project_files::filters::{Flags, SearchFilter};
#[cfg(all(test, windows))]
mod native_paging;
mod wrap;

actions!(
    code_editor,
    [
        Backspace,
        DeleteForward,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Up,
        Down,
        SelectUp,
        SelectDown,
        LineHome,
        LineEnd,
        SelectLineHome,
        SelectLineEnd,
        DocStart,
        DocEnd,
        SelectDocStart,
        SelectDocEnd,
        PageUp,
        PageDown,
        SelectPageUp,
        SelectPageDown,
        Newline,
        Indent,
        Outdent,
        SelectAll,
        Cut,
        Copy,
        Paste,
        Undo,
        Redo,
        ToggleBookmark,
        OpenFind,
        OpenReplace,
        OpenGotoLine,
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
}

fn bindings() -> impl IntoIterator<Item = KeyBinding> {
    const CTX: Option<&str> = Some("CodeEditor");
    const EDITING: Option<&str> = Some("CodeEditor && !EditMenuOpen");
    const INDENTING: Option<&str> = Some("CodeEditor && !EditMenuOpen && !DetailText");
    let (
        word_left,
        word_right,
        sel_word_left,
        sel_word_right,
        line_home,
        line_end,
        sel_line_home,
        sel_line_end,
        doc_start,
        doc_end,
        sel_doc_start,
        sel_doc_end,
        open_replace,
    ) = if cfg!(target_os = "macos") {
        (
            "alt-left",
            "alt-right",
            "alt-shift-left",
            "alt-shift-right",
            "cmd-left",
            "cmd-right",
            "cmd-shift-left",
            "cmd-shift-right",
            "cmd-up",
            "cmd-down",
            "cmd-shift-up",
            "cmd-shift-down",
            "alt-cmd-f",
        )
    } else {
        (
            "ctrl-left",
            "ctrl-right",
            "ctrl-shift-left",
            "ctrl-shift-right",
            "home",
            "end",
            "shift-home",
            "shift-end",
            "ctrl-home",
            "ctrl-end",
            "ctrl-shift-home",
            "ctrl-shift-end",
            "ctrl-h",
        )
    };
    [
        KeyBinding::new("backspace", Backspace, CTX),
        KeyBinding::new("delete", DeleteForward, CTX),
        KeyBinding::new("left", Left, CTX),
        KeyBinding::new("right", Right, CTX),
        KeyBinding::new("shift-left", SelectLeft, CTX),
        KeyBinding::new("shift-right", SelectRight, CTX),
        KeyBinding::new(word_left, WordLeft, CTX),
        KeyBinding::new(word_right, WordRight, CTX),
        KeyBinding::new(sel_word_left, SelectWordLeft, CTX),
        KeyBinding::new(sel_word_right, SelectWordRight, CTX),
        KeyBinding::new("up", Up, EDITING),
        KeyBinding::new("down", Down, EDITING),
        KeyBinding::new("shift-up", SelectUp, CTX),
        KeyBinding::new("shift-down", SelectDown, CTX),
        KeyBinding::new(line_home, LineHome, CTX),
        KeyBinding::new(line_end, LineEnd, CTX),
        KeyBinding::new(sel_line_home, SelectLineHome, CTX),
        KeyBinding::new(sel_line_end, SelectLineEnd, CTX),
        KeyBinding::new("home", LineHome, CTX),
        KeyBinding::new("end", LineEnd, CTX),
        KeyBinding::new("shift-home", SelectLineHome, CTX),
        KeyBinding::new("shift-end", SelectLineEnd, CTX),
        KeyBinding::new(doc_start, DocStart, CTX),
        KeyBinding::new(doc_end, DocEnd, CTX),
        KeyBinding::new(sel_doc_start, SelectDocStart, EDITING),
        KeyBinding::new(sel_doc_end, SelectDocEnd, EDITING),
        KeyBinding::new("pageup", PageUp, EDITING),
        KeyBinding::new("pagedown", PageDown, EDITING),
        KeyBinding::new("shift-pageup", SelectPageUp, EDITING),
        KeyBinding::new("shift-pagedown", SelectPageDown, EDITING),
        KeyBinding::new("enter", Newline, EDITING),
        KeyBinding::new("tab", Indent, INDENTING),
        KeyBinding::new("shift-tab", Outdent, INDENTING),
        KeyBinding::new(primary_keystroke!("a"), SelectAll, CTX),
        KeyBinding::new(primary_keystroke!("x"), Cut, CTX),
        KeyBinding::new(primary_keystroke!("c"), Copy, CTX),
        KeyBinding::new(primary_keystroke!("v"), Paste, CTX),
        KeyBinding::new(primary_keystroke!("z"), Undo, CTX),
        KeyBinding::new(primary_keystroke!("shift-z"), Redo, CTX),
        KeyBinding::new(primary_keystroke!("y"), Redo, CTX),
        KeyBinding::new("f3", ToggleBookmark, CTX),
        KeyBinding::new(primary_keystroke!("f"), OpenFind, CTX),
        KeyBinding::new(open_replace, OpenReplace, CTX),
        KeyBinding::new(primary_keystroke!("g"), OpenGotoLine, CTX),
    ]
}

#[derive(Clone, Debug)]
pub(super) enum EditorEvent {
    Changed,
    CursorMoved,
    GutterContextMenu {
        line_idx: usize,
        position: Point<Pixels>,
    },
    GutterHunkClick {
        line_idx: usize,
    },
    BlameLineClick {
        commit_oid: String,
        line_idx: usize,
        position: Point<Pixels>,
    },
    OpenFind {
        replace: bool,
        initial_query: Option<String>,
    },
    OpenGotoLine,
}

#[inline]
fn line_height_px() -> f32 {
    code_style::row_height_px()
}
const TOP_PADDING: f32 = 6.0;
const CODE_LEFT_PADDING: f32 = 10.0;
const CODE_RIGHT_PADDING: f32 = 28.0;
const BLAME_COL_WIDTH: f32 = 196.0;
const MARKER_COL_WIDTH: f32 = 9.0;
const INLINE_SEARCH_BYTES: usize = 64 * 1024;
pub(super) const MAX_FIND_RESULTS: usize = 100_000;
const MAX_UNDO_STEPS: usize = 200;
const MAX_UNDO_BYTES: usize = 24 * 1024 * 1024;
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(450);
const MAX_EXACT_WRAP_LINES: usize = 2_500;

#[derive(Clone)]
struct UndoSnapshot {
    text: String,
    anchor: usize,
    caret: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ScrollDrag {
    Vertical {
        start_y: Pixels,
        start_scroll: Pixels,
    },
    Horizontal {
        start_x: Pixels,
        start_scroll: Pixels,
    },
}

struct RenderedLine {
    display_number: usize,
    filter_bg: Option<u32>,
    line_idx: usize,
    byte_start: usize,
    byte_len: usize,
    text: SharedString,
    top: Pixels,
    height: Pixels,
    shaped: WrappedLine,
    is_current: bool,
    is_bookmarked: bool,
    git_marker: Option<GutterDiffKind>,
    blame_bar_color: Option<u32>,
    blame_label: Option<(String, String)>,
}

struct PageMotion {
    index: usize,
    row: usize,
    delta: isize,
    x: Pixels,
    format: LineFormat,
}

#[derive(Clone)]
struct LineFormat {
    font: Font,
    size: Pixels,
    wrap_width: Option<Pixels>,
}

struct EditorLayout {
    text_version: u64,
    format: LineFormat,
    bounds: Bounds<Pixels>,
    blame_width: Pixels,
    gutter_width: Pixels,
    marker_width: Pixels,
    inline_blame_loading: bool,
    code_bounds: Bounds<Pixels>,
    visible_lines: Vec<RenderedLine>,
    total_height: Pixels,
    max_line_width: Pixels,
    scroll_x: Pixels,
    scroll_y: Pixels,
    v_thumb: Option<(Bounds<Pixels>, f32)>,
    h_thumb: Option<(Bounds<Pixels>, f32)>,
}

struct WrapHeightCache {
    version: u64,
    wrap_width_px: i32,
    font_size_tenths: i32,
    style_revision: u64,
    rows: wrap::WrapHeights,
}

#[derive(Default)]
struct EditorHighlights {
    rows: Vec<Vec<SyntaxSpan>>,
    // Keep published positions independent of the range currently being fetched.
    start: usize,
    log_window: Option<Range<usize>>,
    generation: u64,
}

impl EditorHighlights {
    fn new(path: &Path) -> Self {
        Self {
            log_window: syntax::is_log_path(path).then_some(0..0),
            ..Self::default()
        }
    }

    fn request_log_window(&mut self, visible: Range<usize>, count: usize) -> bool {
        let Some(window) = &mut self.log_window else {
            return false;
        };
        let margin = visible.len().max(32);
        // Start prefetching before scrolling runs out of cached rows.
        let near_start = window.start > 0 && visible.start < window.start + margin / 2;
        let near_end = window.end < count && visible.end.saturating_add(margin / 2) > window.end;
        if window.start < window.end && !near_start && !near_end {
            return false;
        }
        *window =
            visible.start.saturating_sub(margin)..visible.end.saturating_add(margin).min(count);
        true
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn sample(&self, text: &str, starts: &[usize]) -> (usize, String) {
        match &self.log_window {
            Some(range) => (range.start, log_window_text(text, starts, range.clone())),
            None => (0, text.to_owned()),
        }
    }

    fn publish(&mut self, generation: u64, start: usize, rows: Vec<Vec<SyntaxSpan>>) -> bool {
        if self.generation != generation {
            return false;
        }
        self.start = start;
        self.rows = rows;
        true
    }

    fn line(&self, index: usize, text: &str, light: bool) -> Cow<'_, [SyntaxSpan]> {
        if let Some(row) = index.checked_sub(self.start).and_then(|i| self.rows.get(i)) {
            return Cow::Borrowed(row);
        }
        // A scrollbar jump can bypass the entire prefetch margin in one frame.
        if self.log_window.is_some()
            && let Some(spans) = syntax::try_highlight_log_line(text, light)
        {
            return Cow::Owned(spans);
        }
        Cow::Borrowed(&[])
    }
}

/// Logical line at the viewport top, including progress through a wrapped line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SourceScroll {
    Line(f32),
    End,
}

pub(super) struct CodeEditor {
    pager: paging::Pager,
    focus: FocusHandle,
    path: PathBuf,
    read_only: bool,
    file_edit_menu_enabled: bool,
    gutter_menu_enabled: bool,
    gutter_selection: Option<(usize, u64)>,
    edit_menu: Option<EditMenu>,
    uses_crlf: bool,
    indent_spaces: usize,
    text: String,
    original_text: String,
    dirty: bool,
    base_revision: u64,
    disk_version: Option<FileVersion>,
    text_version: u64,
    line_starts: Vec<usize>,
    highlights: EditorHighlights,
    detail_foreground: Option<u32>,
    highlight_task: Option<Task<()>>,
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
    preferred_x: Option<Pixels>,
    undo_stack: Vec<UndoSnapshot>,
    undo_bytes: usize,
    redo_stack: Vec<UndoSnapshot>,
    redo_bytes: usize,
    last_typing_undo: Option<(Instant, usize)>,
    gutter_diff: Arc<GutterDiffMap>,
    inline_blame: Option<Arc<Vec<BlameLine>>>,
    inline_blame_loading: bool,
    soft_wrap: bool,
    show_line_numbers: bool,
    show_git_markers: bool,
    show_inline_blame: bool,
    bookmarks: BTreeSet<usize>,
    find_query: String,
    pub(super) filters: filters::FileFilters,
    find_flags: Flags,
    pub(super) find_error: Option<String>,
    find_matches: Vec<Range<usize>>,
    find_task: Option<gpui::Task<()>>,
    find_generation: u64,
    search_pending: bool,
    active_match: usize,
    scroll_x: Pixels,
    scroll_y: Pixels,
    follow_caret: bool,
    reveal_byte: Option<usize>,
    dragging: bool,
    scroll_drag: Option<ScrollDrag>,
    v_scroll_hovered: bool,
    wrap_cache: Option<WrapHeightCache>,
    layout: Option<EditorLayout>,
}

impl CodeEditor {
    pub(super) fn new(
        path: PathBuf,
        raw_content: String,
        revision: u64,
        disk_version: Option<FileVersion>,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor =
            Self::from_content(path, raw_content, revision, disk_version, read_only, cx);
        editor.schedule_highlight(false, cx);
        editor
    }

    pub(super) fn for_details(
        text: String,
        foreground: u32,
        colors: &[SyntaxSpan],
        cx: &mut Context<Self>,
    ) -> Self {
        let colors = if !colors.is_empty() && text.contains("\r\n") {
            // The editor uses LF offsets while Copy Details retains the source text.
            let offset = |end: usize| {
                end - text.as_bytes()[..end]
                    .windows(2)
                    .filter(|pair| *pair == b"\r\n")
                    .count()
            };
            Cow::Owned(
                colors
                    .iter()
                    .map(|color| SyntaxSpan {
                        start: offset(color.start),
                        end: offset(color.end),
                        ..*color
                    })
                    .collect(),
            )
        } else {
            Cow::Borrowed(colors)
        };
        let mut editor =
            Self::from_content(PathBuf::new(), text, 0, None, true, cx).with_file_edit_menu();
        editor.detail_foreground = Some(foreground);
        editor.soft_wrap = true;
        editor.show_line_numbers = false;
        editor.show_git_markers = false;
        editor.show_inline_blame = false;
        if !colors.is_empty() {
            editor.highlights.rows = (0..editor.line_starts.len())
                .map(|line| {
                    let range = editor.line_byte_range(line);
                    colors
                        .iter()
                        .filter_map(|color| {
                            let start = range.start.max(color.start);
                            let end = range.end.min(color.end);
                            (start < end).then(|| SyntaxSpan {
                                start: start - range.start,
                                end: end - range.start,
                                ..*color
                            })
                        })
                        .collect()
                })
                .collect();
        }
        editor
    }

    fn from_content(
        path: PathBuf,
        raw_content: String,
        revision: u64,
        disk_version: Option<FileVersion>,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let uses_crlf = raw_content.contains("\r\n");
        let normalized = normalize_newlines(&raw_content);
        let indent_spaces = detect_indent_spaces_with_default(
            &path,
            &normalized,
            usize::from(code_style::tab_size()),
        );
        let line_starts = compute_line_starts(&normalized);

        Self {
            pager: paging::Pager::default(),
            focus: cx.focus_handle(),
            highlights: EditorHighlights::new(&path),
            detail_foreground: None,
            path,
            read_only,
            file_edit_menu_enabled: false,
            gutter_menu_enabled: false,
            gutter_selection: None,
            edit_menu: None,
            uses_crlf,
            indent_spaces,
            original_text: normalized.clone(),
            text: normalized,
            dirty: false,
            base_revision: revision,
            disk_version,
            text_version: 1,
            line_starts,
            highlight_task: None,
            anchor: 0,
            caret: 0,
            marked: None,
            preferred_x: None,
            undo_stack: Vec::new(),
            undo_bytes: 0,
            redo_stack: Vec::new(),
            redo_bytes: 0,
            last_typing_undo: None,
            gutter_diff: Arc::default(),
            inline_blame: None,
            inline_blame_loading: false,
            soft_wrap: code_style::editor_soft_wrap(),
            show_line_numbers: code_style::editor_show_line_numbers(),
            show_git_markers: code_style::editor_show_git_markers(),
            show_inline_blame: code_style::editor_show_inline_blame(),
            bookmarks: BTreeSet::new(),
            find_query: String::new(),
            filters: Default::default(),
            find_flags: Flags::default(),
            find_error: None,
            find_matches: Vec::new(),
            find_task: None,
            find_generation: 0,
            search_pending: false,
            active_match: 0,
            scroll_x: px(0.),
            scroll_y: px(0.),
            follow_caret: false,
            reveal_byte: None,
            dragging: false,
            scroll_drag: None,
            v_scroll_hovered: false,
            wrap_cache: None,
            layout: None,
        }
    }

    pub(super) fn caret_menu_anchor(&self) -> Option<Point<Pixels>> {
        if self.marked.is_some() {
            return None;
        }
        let layout = self.layout.as_ref()?;
        let bounds = layout.code_bounds;
        Some(
            layout
                .position_for_byte(self.caret)
                .map_or(bounds.bottom_left(), |caret| {
                    point(
                        caret.x.clamp(bounds.left(), bounds.right()),
                        (caret.y + px(line_height_px())).clamp(bounds.top(), bounds.bottom()),
                    )
                }),
        )
    }

    pub(super) fn with_gutter_menu(mut self) -> Self {
        self.gutter_menu_enabled = true;
        self
    }

    fn selected_gutter_line(&self) -> Option<usize> {
        let (line, version) = self.gutter_selection?;
        let start = *self.line_starts.get(line)?;
        let end = self
            .line_starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.text.len());
        (version == self.text_version
            && self.anchor == start
            && self.caret == end
            && self.marked.is_none())
        .then_some(line)
    }

    pub(super) fn with_file_edit_menu(mut self) -> Self {
        self.file_edit_menu_enabled = true;
        self
    }

    pub(super) fn base_revision(&self) -> u64 {
        self.base_revision
    }

    pub(super) fn sync_saved_revision(
        &mut self,
        raw_content: &str,
        revision: u64,
        disk_version: Option<FileVersion>,
        from_save: bool,
        force_replace: bool,
        cx: &mut Context<Self>,
    ) {
        self.base_revision = revision;
        // A background refresh can observe somebody else's edit while a draft
        // is open. Only a successful save or explicit reload can rebase it.
        if !from_save && !should_replace_on_external_sync(self.is_dirty(), force_replace) {
            return;
        }
        self.disk_version = disk_version;
        let uses_crlf = raw_content.contains("\r\n");
        let normalized = normalize_newlines(raw_content);
        self.uses_crlf = uses_crlf;
        self.original_text = normalized.clone();
        // The user may have continued typing or undone edits during the write.
        if !from_save {
            self.filters.base = 0;
            self.filters.paged = false;
            if self.text != normalized {
                self.text = normalized;
                self.anchor = self.anchor.min(self.text.len());
                self.caret = self.caret.min(self.text.len());
                self.snap_caret_to_char_boundary();
                self.marked = None;
                self.rebuild_text_caches(false, cx);
            }
            if force_replace {
                self.undo_stack.clear();
                self.undo_bytes = 0;
                self.redo_stack.clear();
                self.redo_bytes = 0;
                self.last_typing_undo = None;
            }
            self.refresh_filters(cx);
        }
        self.refresh_dirty();
        cx.notify();
    }

    pub(super) fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            self.refresh_dirty();
            cx.notify();
        }
    }

    pub(super) fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub(super) fn is_dirty(&self) -> bool {
        !self.read_only && self.dirty
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    fn refresh_dirty(&mut self) {
        self.dirty = !self.read_only && self.text != self.original_text;
    }

    pub(super) fn pending_save(&self) -> Option<ProjectFileSave> {
        if !self.is_dirty() {
            return None;
        }
        let expected = self.disk_version?;
        let content = if self.uses_crlf {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        };
        Some(ProjectFileSave {
            path: self.path.clone(),
            expected,
            content,
        })
    }

    pub(super) fn uses_crlf(&self) -> bool {
        self.pager.first.as_ref().map_or(self.uses_crlf, |p| p.crlf)
    }

    pub(super) fn language_label(&self) -> &'static str {
        // A byte seek can put the XML declaration outside the visible page.
        let header = if self.pager.first.is_some() {
            &self.original_text
        } else {
            &self.text
        };
        syntax::language_label_for_text(&self.path, header)
    }

    pub(super) fn indent_spaces(&self) -> usize {
        self.indent_spaces
    }

    pub(super) fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    pub(super) fn cursor_line_col(&self) -> (usize, usize) {
        let line_idx = self.line_index_at(self.caret);
        let line_start = self.line_starts[line_idx];
        let col = self.text[line_start..self.caret].chars().count() + 1;
        (line_idx + 1, col)
    }

    pub(super) fn selection_size(&self) -> Option<String> {
        if let Some(bytes) = self.selection_bytes() {
            return Some(super::file_viewer::format_bytes(bytes));
        }
        let chars = self.pager.hidden_chars() + self.selected_text().chars().count();
        (chars != 0).then(|| chars.to_string())
    }

    pub(super) fn selected_text_single_line(&self) -> Option<String> {
        let sel = self.selection();
        if sel.is_empty() || self.pager.has_hidden_anchor() {
            return None;
        }
        let s = &self.text[sel];
        (!s.contains('\n') && s.len() <= 200).then(|| s.to_owned())
    }

    pub(super) fn set_gutter_diff(&mut self, map: Arc<GutterDiffMap>, cx: &mut Context<Self>) {
        if !Arc::ptr_eq(&self.gutter_diff, &map) {
            self.gutter_diff = map;
            cx.notify();
        }
    }

    pub(super) fn gutter_diff(&self) -> &GutterDiffMap {
        &self.gutter_diff
    }

    pub(super) fn set_inline_blame(
        &mut self,
        lines: Option<Arc<Vec<BlameLine>>>,
        loading: bool,
        cx: &mut Context<Self>,
    ) {
        if self.inline_blame.as_ref().map(Arc::as_ptr) != lines.as_ref().map(Arc::as_ptr)
            || self.inline_blame_loading != loading
        {
            self.inline_blame = lines;
            self.inline_blame_loading = loading;
            cx.notify();
        }
    }

    pub(super) fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    pub(super) fn set_soft_wrap(&mut self, soft_wrap: bool, cx: &mut Context<Self>) {
        if self.soft_wrap != soft_wrap {
            self.soft_wrap = soft_wrap;
            self.scroll_x = px(0.);
            self.wrap_cache = None;
            self.follow_caret = true;
            cx.notify();
        }
    }

    pub(super) fn show_line_numbers(&self) -> bool {
        self.show_line_numbers
    }

    pub(super) fn set_show_line_numbers(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_line_numbers != show {
            self.show_line_numbers = show;
            cx.notify();
        }
    }

    pub(super) fn show_git_markers(&self) -> bool {
        self.show_git_markers
    }

    pub(super) fn set_show_git_markers(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_git_markers != show {
            self.show_git_markers = show;
            cx.notify();
        }
    }

    pub(super) fn show_inline_blame(&self) -> bool {
        self.show_inline_blame
    }

    pub(super) fn set_show_inline_blame(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_inline_blame != show {
            self.show_inline_blame = show;
            self.wrap_cache = None;
            cx.notify();
        }
    }

    pub(super) fn invalidate_layout_for_style_change(&mut self, cx: &mut Context<Self>) {
        self.wrap_cache = None;
        self.indent_spaces = detect_indent_spaces_with_default(
            &self.path,
            &self.text,
            usize::from(code_style::tab_size()),
        );
        cx.notify();
    }

    pub(super) fn has_bookmark(&self, line_idx: usize) -> bool {
        self.bookmarks.contains(&self.bookmark_key(line_idx))
    }

    pub(super) fn bookmark_count(&self) -> usize {
        self.bookmarks
            .range(self.bookmark_key(0)..self.bookmark_key(self.line_starts.len()))
            .count()
    }

    pub(super) fn toggle_bookmark(&mut self, line_idx: usize, cx: &mut Context<Self>) -> bool {
        let clamped = self.bookmark_key(line_idx.min(self.line_starts.len().saturating_sub(1)));
        let added = if self.bookmarks.contains(&clamped) {
            self.bookmarks.remove(&clamped);
            false
        } else {
            self.bookmarks.insert(clamped);
            true
        };
        cx.notify();
        added
    }

    pub(super) fn jump_next_bookmark(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.bookmarks.is_empty() {
            return;
        }
        let base = self.bookmark_key(0);
        let end = self.bookmark_key(self.line_starts.len());
        let cur_line = self.bookmark_key(self.line_index_at(self.caret));
        let next = self
            .bookmarks
            .range((cur_line + 1)..end)
            .next()
            .or_else(|| self.bookmarks.range(base..end).next())
            .copied();
        if let Some(line_idx) = next {
            let local = self.pager.current.as_ref().map_or(line_idx - base, |p| {
                p.offsets.partition_point(|&b| b < line_idx as u64)
            });
            self.goto_line(local + 1, window, cx);
        }
    }

    pub(super) fn clicked_text_byte(&self, position: Point<Pixels>) -> Option<usize> {
        if self.layout.is_some()
            && self.selection().is_empty()
            && let HitZone::Code { byte_offset, .. } = self.hit_test_zone(position)
            && byte_offset == self.caret
        {
            return Some(byte_offset);
        }
        None
    }

    pub(super) fn source_scroll(&self) -> Option<SourceScroll> {
        let layout = self.layout.as_ref()?;
        if self.filters.paged || layout.text_version != self.text_version {
            return None;
        }
        let max = layout.total_height - layout.bounds.size.height;
        if max > px(0.) && layout.scroll_y >= max {
            return Some(SourceScroll::End);
        }
        let index = layout
            .visible_lines
            .partition_point(|line| line.top <= layout.scroll_y);
        let Some(line) = layout.visible_lines.get(index.saturating_sub(1)) else {
            return Some(SourceScroll::Line(0.));
        };
        let fraction = ((layout.scroll_y - line.top) / line.height).clamp(0., 1.);
        Some(SourceScroll::Line(line.line_idx as f32 + fraction))
    }

    pub(super) fn scroll_to_source(&mut self, top: SourceScroll, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else { return };
        let max = (layout.total_height - layout.bounds.size.height).max(px(0.));
        let y = match top {
            SourceScroll::End => max,
            SourceScroll::Line(line) if line <= 0. => px(0.),
            SourceScroll::Line(line) => {
                let index = (line as usize).min(self.line_starts.len().saturating_sub(1));
                let start = self.line_top(index);
                start + (self.line_top(index + 1) - start) * line.fract()
            }
        };
        self.follow_caret = false;
        self.scroll_y = y.clamp(px(0.), max);
        cx.notify();
    }

    // Reveal a preview click without moving the editor's caret, focus or selection.
    pub(super) fn reveal_byte(&mut self, byte: usize, cx: &mut Context<Self>) {
        self.reveal_byte = Some(self.text.floor_char_boundary(byte));
        self.follow_caret = false;
        cx.notify();
    }

    pub(super) fn goto_line(
        &mut self,
        line_1based: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let line_idx = line_1based
            .saturating_sub(1)
            .min(self.line_starts.len().saturating_sub(1));
        let byte_offset = self.line_starts[line_idx];
        self.pager.reset_selection();
        self.anchor = byte_offset;
        self.caret = byte_offset;
        self.preferred_x = None;
        self.follow_caret = true;
        // Center target line vertically when jumping
        if let Some(layout) = &self.layout {
            let line_top = self.line_top(line_idx);
            let center = (line_top - layout.code_bounds.size.height * 0.35).max(px(0.));
            let max_y = (layout.total_height - layout.code_bounds.size.height).max(px(0.));
            self.scroll_y = center.min(max_y);
            self.follow_caret = false;
        }
        window.notify_text_selection_changed(&self.focus);
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    pub(super) fn matches_query(&self, query: &str, case: bool) -> bool {
        self.matches_file_query(
            query,
            Flags {
                case,
                ..Default::default()
            },
        )
    }

    pub(super) fn matches_file_query(&self, query: &str, flags: Flags) -> bool {
        self.find_query == query && self.find_flags == flags
    }

    pub(super) fn set_find_query(
        &mut self,
        query: String,
        case_sensitive: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.update_find(query, case_sensitive, Some(window), cx);
    }

    pub(super) fn update_find(
        &mut self,
        query: String,
        case_sensitive: bool,
        jump: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        self.update_file_find(
            query,
            Flags {
                case: case_sensitive,
                ..Default::default()
            },
            jump,
            cx,
        );
    }

    pub(super) fn update_file_find(
        &mut self,
        query: String,
        flags: Flags,
        jump: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.find_query != query || self.find_flags != flags;
        self.find_flags = flags;
        self.find_query = query;
        if changed {
            self.recompute_find_matches(jump, cx);
        }
        cx.notify();
    }

    pub(super) fn find_pending(&self) -> bool {
        self.search_pending
    }

    pub(super) fn find_overflow(&self) -> bool {
        self.find_matches.len() > MAX_FIND_RESULTS
    }

    pub(super) fn find_match_status(&self) -> (usize, usize) {
        if self.find_matches.is_empty() || self.find_overflow() {
            (0, 0)
        } else {
            (
                self.active_match.min(self.find_matches.len() - 1) + 1,
                self.find_matches.len(),
            )
        }
    }

    pub(super) fn step_find_match(
        &mut self,
        delta: isize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_matches.is_empty() || self.find_overflow() {
            return;
        }
        let len = self.find_matches.len() as isize;
        self.active_match = ((self.active_match as isize + delta).rem_euclid(len)) as usize;
        self.focus_active_match(window, cx);
    }

    fn focus_active_match(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(range) = self.find_matches.get(self.active_match).cloned() else {
            return;
        };
        self.pager.reset_selection();
        self.anchor = range.start;
        self.caret = range.end;
        self.preferred_x = None;
        let line_idx = self.line_index_at(range.start);
        if let Some(layout) = &self.layout {
            let line_top = self.line_top(line_idx);
            let center = (line_top - layout.code_bounds.size.height * 0.4).max(px(0.));
            let max_y = (layout.total_height - layout.code_bounds.size.height).max(px(0.));
            self.scroll_y = center.min(max_y);
        }
        self.follow_caret = true;
        window.notify_text_selection_changed(&self.focus);
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    pub(super) fn replace_current_match(
        &mut self,
        replacement: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only || self.find_matches.is_empty() || self.find_overflow() {
            return false;
        }
        let idx = self.active_match.min(self.find_matches.len() - 1);
        let range = self.find_matches[idx].clone();
        self.push_undo();
        let previous = self.line_starts.len();
        update_line_starts(&mut self.line_starts, range.clone(), replacement);
        self.text.replace_range(range.clone(), replacement);
        let new_pos = range.start + replacement.len();
        self.anchor = new_pos;
        self.caret = new_pos;
        self.marked = None;
        self.finish_edit(previous, true, cx);
        if !self.find_matches.is_empty() {
            self.active_match = self
                .find_matches
                .iter()
                .position(|r| r.start >= new_pos)
                .unwrap_or(0);
            self.focus_active_match(window, cx);
        }
        self.emit_changed(window, cx);
        true
    }

    pub(super) fn replace_all_matches(
        &mut self,
        replacement: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if self.read_only || self.find_matches.is_empty() || self.find_overflow() {
            return 0;
        }
        let count = self.find_matches.len();
        self.push_undo();
        let mut out = String::with_capacity(self.text.len());
        let mut cursor = 0usize;
        for range in &self.find_matches {
            if range.start >= cursor && range.end <= self.text.len() {
                out.push_str(&self.text[cursor..range.start]);
                out.push_str(replacement);
                cursor = range.end;
            }
        }
        out.push_str(&self.text[cursor..]);
        self.text = out;
        self.anchor = self.anchor.min(self.text.len());
        self.caret = self.caret.min(self.text.len());
        self.snap_caret_to_char_boundary();
        self.marked = None;
        self.rebuild_text_caches(true, cx);
        self.emit_changed(window, cx);
        count
    }

    /// Apply a single-hunk Git rollback directly to the editor buffer so it can be undone via `⌘Z`.
    pub(super) fn apply_rollback_hunk(
        &mut self,
        hunk: &GutterDiffHunk,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only {
            return false;
        }
        let updated = rollback_hunk_in_text(&self.text, hunk);
        if updated == self.text {
            return false;
        }
        self.push_undo();
        self.text = updated;
        self.rebuild_text_caches(true, cx);
        let target_line = hunk.new_start.min(self.line_starts.len().saturating_sub(1));
        let offset = self.line_starts[target_line];
        self.anchor = offset;
        self.caret = offset;
        self.marked = None;
        self.follow_caret = true;
        self.emit_changed(window, cx);
        true
    }

    pub(super) fn rehighlight(&mut self, cx: &mut Context<Self>) {
        self.wrap_cache = None;
        self.schedule_highlight(false, cx);
        cx.notify();
    }

    fn schedule_highlight(&mut self, debounce: bool, cx: &mut Context<Self>) {
        if self.detail_foreground.is_some() {
            return;
        }
        if let Some(window) = &mut self.highlights.log_window {
            // The next layout will request only the visible portion of the new text/theme.
            *window = 0..0;
            self.highlights.rows.clear();
            self.highlight_task = None;
            self.highlights.next_generation();
            return;
        }
        self.start_highlight(debounce, cx);
    }

    /// Delay copying the buffer until after the typing debounce. Logs are line-local,
    /// so scrolling never needs to copy or tokenize the entire document.
    fn start_highlight(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let generation = self.highlights.next_generation();
        let version = self.text_version;
        let light = githalo::theme::is_light();
        let executor = cx.background_executor().clone();
        self.highlight_task = Some(cx.spawn(async move |entity, cx| {
            if debounce {
                executor.timer(Duration::from_millis(40)).await;
            }
            let payload = entity
                .read_with(cx, |editor, _| {
                    (editor.highlights.generation == generation && editor.text_version == version)
                        .then(|| {
                            let (start, text) =
                                editor.highlights.sample(&editor.text, &editor.line_starts);
                            let path = if editor.pager.first.is_some()
                                && editor.language_label() == "XML"
                            {
                                editor.path.with_extension("xml")
                            } else {
                                editor.path.clone()
                            };
                            (path, start, text)
                        })
                })
                .ok()
                .flatten();
            let Some((path, start, text)) = payload else {
                return;
            };
            let (tx, rx) = async_channel::bounded(2);
            let _worker = executor.spawn(async move {
                syntax::highlight_document_batches(&path, &text, light, |rows| {
                    tx.send_blocking(rows).is_ok()
                });
            });
            let mut next = start;
            while let Ok(rows) = rx.recv().await {
                if entity
                    .update(cx, |editor, cx| {
                        if editor.text_version != version
                            || editor.highlights.generation != generation
                        {
                            return false;
                        }
                        let end = next + rows.len();
                        if editor.highlights.log_window.is_some() && next == start {
                            editor.highlights.publish(generation, start, rows);
                        } else {
                            // Keep the remaining valid rows while a new parse catches up.
                            let cached = &mut editor.highlights.rows;
                            let from = next - start;
                            let to = (end - start).min(cached.len());
                            cached.splice(from..to, rows);
                        }
                        if editor.layout.as_ref().is_none_or(|layout| {
                            layout
                                .visible_lines
                                .iter()
                                .any(|r| (next..end).contains(&r.line_idx))
                        }) {
                            cx.notify();
                        }
                        next = end;
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        }));
    }

    fn rebuild_text_caches(&mut self, debounce_highlight: bool, cx: &mut Context<Self>) {
        let previous = self.line_starts.len();
        self.line_starts = compute_line_starts(&self.text);
        self.finish_edit(previous, debounce_highlight, cx);
    }

    fn finish_edit(
        &mut self,
        prev_line_count: usize,
        debounce_highlight: bool,
        cx: &mut Context<Self>,
    ) {
        self.text_version = self.text_version.wrapping_add(1);
        self.refresh_dirty();
        if self.highlights.log_window.is_none() && !self.highlights.rows.is_empty() {
            let caret_line = self.line_index_at(self.caret.min(self.text.len()));
            if self.line_starts.len() != prev_line_count {
                // Keep highlights above the edited line intact to avoid flicker while background
                // re-highlighting catches up on shifted lines below.
                self.highlights.rows.truncate(caret_line);
            } else if let Some(slot) = self.highlights.rows.get_mut(caret_line) {
                slot.clear();
            }
        }
        self.wrap_cache = None;
        self.recompute_find_matches(None, cx);
        if debounce_highlight {
            self.refresh_filters(cx);
        }
        let max_line = self.line_starts.len().saturating_sub(1);
        if !self.read_only {
            self.bookmarks.retain(|&idx| idx <= max_line);
        }
        self.schedule_highlight(debounce_highlight, cx);
    }

    fn install_matches(
        &mut self,
        matches: Vec<Range<usize>>,
        jump: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        self.search_pending = false;
        self.find_matches = matches;
        if self.find_overflow() || self.active_match >= self.find_matches.len() {
            self.active_match = 0;
        }
        if let Some(window) = jump
            && !self.find_matches.is_empty()
            && !self.find_overflow()
        {
            let start = self.anchor.min(self.caret);
            let next = self.find_matches.partition_point(|r| r.start < start);
            self.active_match = if next == self.find_matches.len() {
                0
            } else {
                next
            };
            self.focus_active_match(window, cx);
        } else {
            cx.emit(EditorEvent::CursorMoved);
            cx.notify();
        }
    }

    fn recompute_find_matches(&mut self, jump: Option<&Window>, cx: &mut Context<Self>) {
        self.find_error = None;
        self.find_task = None;
        self.find_generation = self.find_generation.wrapping_add(1);
        self.search_pending = false;
        if self.find_query.is_empty() {
            self.find_matches.clear();
            self.active_match = 0;
            return;
        }
        if self.text.len() <= INLINE_SEARCH_BYTES && !self.find_flags.regex && !self.find_flags.word
        {
            let matches = find_all_ranges(&self.text, &self.find_query, self.find_flags.case);
            self.install_matches(matches, jump, cx);
            return;
        }
        // A stale range must not be usable for Replace while a new search runs.
        self.find_matches.clear();
        self.search_pending = true;
        let token = (self.text_version, self.find_generation);
        let caret = (self.anchor, self.caret);
        let window = jump.map(Window::window_handle);
        self.find_task = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(45))
                .await;
            let Ok(Some((text, query, flags))) = editor.read_with(cx, |ed, _| {
                ((ed.text_version, ed.find_generation) == token)
                    .then(|| (ed.text.clone(), ed.find_query.clone(), ed.find_flags))
            }) else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    if flags.word || flags.regex {
                        SearchFilter {
                            value: query,
                            flags,
                        }
                        .ranges(&text, MAX_FIND_RESULTS)
                    } else {
                        Ok(find_all_ranges(&text, &query, flags.case))
                    }
                })
                .await;
            let result = match result {
                Ok(m) => m,
                Err(error) => {
                    let _ = editor.update(cx, |ed, cx| {
                        if (ed.text_version, ed.find_generation) == token {
                            ed.find_error = Some(error);
                            ed.install_matches(Vec::new(), None, cx);
                        }
                    });
                    return;
                }
            };
            if let Some(handle) = window {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = editor.update(cx, |ed, cx| {
                        if (ed.text_version, ed.find_generation) == token {
                            let jump = ((ed.anchor, ed.caret) == caret).then_some(&*window);
                            ed.install_matches(result, jump, cx);
                        }
                    });
                });
            } else {
                let _ = editor.update(cx, |ed, cx| {
                    if (ed.text_version, ed.find_generation) == token {
                        ed.install_matches(result, None, cx);
                    }
                });
            }
        }));
    }

    fn push_undo(&mut self) {
        self.push_undo_maybe_coalesce(None);
    }

    fn push_undo_maybe_coalesce(&mut self, coalesce_caret: Option<usize>) {
        let now = Instant::now();
        if let Some(pos) = coalesce_caret
            && let Some((last_time, last_pos)) = self.last_typing_undo
            && now.duration_since(last_time) <= UNDO_COALESCE_WINDOW
            && !self.undo_stack.is_empty()
            && (pos == last_pos
                || pos == last_pos.saturating_add(1)
                || pos.saturating_add(1) == last_pos)
        {
            self.last_typing_undo = Some((now, pos));
            self.redo_stack.clear();
            self.redo_bytes = 0;
            return;
        }
        let snap = UndoSnapshot {
            text: self.text.clone(),
            anchor: self.anchor,
            caret: self.caret,
        };
        let bytes = snap.text.len();
        self.undo_bytes = self.undo_bytes.saturating_add(bytes);
        self.undo_stack.push(snap);
        while self.undo_stack.len() > 1
            && (self.undo_stack.len() > MAX_UNDO_STEPS || self.undo_bytes > MAX_UNDO_BYTES)
        {
            let removed = self.undo_stack.remove(0);
            self.undo_bytes = self.undo_bytes.saturating_sub(removed.text.len());
        }
        self.redo_stack.clear();
        self.redo_bytes = 0;
        self.last_typing_undo = coalesce_caret.map(|pos| (now, pos));
    }

    fn undo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(prev) = self.undo_stack.pop() else {
            return;
        };
        self.undo_bytes = self.undo_bytes.saturating_sub(prev.text.len());
        self.last_typing_undo = None;
        let redo_snap = UndoSnapshot {
            text: self.text.clone(),
            anchor: self.anchor,
            caret: self.caret,
        };
        self.redo_bytes = self.redo_bytes.saturating_add(redo_snap.text.len());
        self.redo_stack.push(redo_snap);
        while self.redo_stack.len() > 1
            && (self.redo_stack.len() > MAX_UNDO_STEPS || self.redo_bytes > MAX_UNDO_BYTES)
        {
            let removed = self.redo_stack.remove(0);
            self.redo_bytes = self.redo_bytes.saturating_sub(removed.text.len());
        }
        self.text = prev.text;
        self.anchor = prev.anchor.min(self.text.len());
        self.caret = prev.caret.min(self.text.len());
        self.snap_caret_to_char_boundary();
        self.marked = None;
        self.follow_caret = true;
        self.rebuild_text_caches(true, cx);
        self.emit_changed(window, cx);
    }

    fn redo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        self.redo_bytes = self.redo_bytes.saturating_sub(next.text.len());
        self.last_typing_undo = None;
        let undo_snap = UndoSnapshot {
            text: self.text.clone(),
            anchor: self.anchor,
            caret: self.caret,
        };
        self.undo_bytes = self.undo_bytes.saturating_add(undo_snap.text.len());
        self.undo_stack.push(undo_snap);
        while self.undo_stack.len() > 1
            && (self.undo_stack.len() > MAX_UNDO_STEPS || self.undo_bytes > MAX_UNDO_BYTES)
        {
            let removed = self.undo_stack.remove(0);
            self.undo_bytes = self.undo_bytes.saturating_sub(removed.text.len());
        }
        self.text = next.text;
        self.anchor = next.anchor.min(self.text.len());
        self.caret = next.caret.min(self.text.len());
        self.snap_caret_to_char_boundary();
        self.marked = None;
        self.follow_caret = true;
        self.rebuild_text_caches(true, cx);
        self.emit_changed(window, cx);
    }

    fn snap_caret_to_char_boundary(&mut self) {
        while self.anchor > 0 && !self.text.is_char_boundary(self.anchor) {
            self.anchor -= 1;
        }
        while self.caret > 0 && !self.text.is_char_boundary(self.caret) {
            self.caret -= 1;
        }
    }

    fn emit_changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        cx.emit(EditorEvent::Changed);
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    pub(super) fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    pub(super) fn replace_draft(
        &mut self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_text_in_range(Some(0..self.text.encode_utf16().count()), value, window, cx);
    }

    pub(super) fn insert_selection(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_text_in_range(None, text, window, cx);
    }

    pub(super) fn replace_byte_range(
        &mut self,
        range: Range<usize>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(replaced) = self.text.get(range.clone()) else {
            return;
        };
        let start = self.text[..range.start].encode_utf16().count();
        self.replace_text_in_range(
            Some(start..start + replaced.encode_utf16().count()),
            text,
            window,
            cx,
        );
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn line_index_at(&self, byte_offset: usize) -> usize {
        self.line_starts
            .partition_point(|&start| start <= byte_offset)
            .saturating_sub(1)
    }

    fn line_byte_range(&self, line_idx: usize) -> Range<usize> {
        let start = self.line_starts[line_idx];
        let end = if line_idx + 1 < self.line_starts.len() {
            self.line_starts[line_idx + 1].saturating_sub(1)
        } else {
            self.text.len()
        };
        start..end.max(start)
    }

    fn line_top(&self, line_idx: usize) -> Pixels {
        if self.soft_wrap
            && let Some(cache) = &self.wrap_cache
        {
            return cache.rows.top(line_idx);
        }
        px(TOP_PADDING + line_idx as f32 * line_height_px())
    }

    fn prev_char(&self, idx: usize) -> usize {
        self.text[..idx]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_char(&self, idx: usize) -> usize {
        self.text[idx..]
            .chars()
            .next()
            .map_or(idx, |c| idx + c.len_utf8())
    }

    fn prev_word(&self, idx: usize) -> usize {
        if idx == 0 {
            return 0;
        }
        let mut iter = self.text[..idx].char_indices().rev().peekable();
        // Skip trailing whitespace / newlines first
        while let Some(&(_, ch)) = iter.peek() {
            if ch.is_whitespace() && ch != '\n' {
                iter.next();
            } else {
                break;
            }
        }
        let Some((first_pos, first_ch)) = iter.next() else {
            return 0;
        };
        let mut out = first_pos;
        if first_ch == '\n' {
            return out;
        }
        let kind = char_word_class(first_ch);
        for (pos, ch) in iter {
            if char_word_class(ch) != kind {
                break;
            }
            out = pos;
        }
        out
    }

    fn next_word(&self, mut idx: usize) -> usize {
        if idx >= self.text.len() {
            return self.text.len();
        }
        let mut iter = self.text[idx..].char_indices().peekable();
        while let Some(&(_, ch)) = iter.peek() {
            if ch.is_whitespace() && ch != '\n' {
                idx += ch.len_utf8();
                iter.next();
            } else {
                break;
            }
        }
        let Some((_, first_ch)) = iter.next() else {
            return self.text.len();
        };
        idx += first_ch.len_utf8();
        if first_ch == '\n' {
            return idx;
        }
        let kind = char_word_class(first_ch);
        for (_, ch) in iter {
            if char_word_class(ch) != kind {
                break;
            }
            idx += ch.len_utf8();
        }
        idx
    }

    fn word_range_at(&self, byte_offset: usize) -> Range<usize> {
        if self.text.is_empty() {
            return 0..0;
        }
        let idx = byte_offset.min(self.text.len());
        let probe = if idx == self.text.len() {
            self.prev_char(idx)
        } else {
            idx
        };
        let Some(ch) = self.text[probe..].chars().next() else {
            return idx..idx;
        };
        if ch == '\n' {
            return probe..probe;
        }
        let kind = char_word_class(ch);
        let mut start = probe;
        for (pos, c) in self.text[..probe].char_indices().rev() {
            if char_word_class(c) != kind {
                break;
            }
            start = pos;
        }
        let mut end = probe + ch.len_utf8();
        for (rel, c) in self.text[end..].char_indices() {
            if char_word_class(c) != kind {
                break;
            }
            end = probe + ch.len_utf8() + rel + c.len_utf8();
        }
        start..end
    }

    fn move_caret(
        &mut self,
        target: usize,
        extend: bool,
        reset_preferred_x: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_menu = None;
        self.gutter_selection = None;
        let target = target.min(self.text.len());
        self.pager.cancel_extension();
        if !extend {
            self.pager.reset_selection();
            self.anchor = target;
        }
        self.caret = target;
        if reset_preferred_x {
            self.preferred_x = None;
        }
        self.follow_caret = true;
        window.notify_text_selection_changed(&self.focus);
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    fn step_horizontal(
        &mut self,
        right: bool,
        extend: bool,
        by_word: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.selection();
        let target = if by_word {
            if right {
                self.next_word(self.caret)
            } else {
                self.prev_word(self.caret)
            }
        } else {
            match (right, extend || selection.is_empty()) {
                (true, true) => self.next_char(self.caret),
                (false, true) => self.prev_char(self.caret),
                (true, false) => selection.end,
                (false, false) => selection.start,
            }
        };
        self.move_caret(target, extend, true, window, cx);
    }

    fn move_vertical_lines(
        &mut self,
        delta: isize,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let cur_line = self.line_index_at(self.caret);
        if !extend
            && ((delta < 0 && cur_line == 0)
                || (delta > 0 && cur_line + 1 == self.line_starts.len()))
            && self.adjacent_page(delta > 0, window, cx)
        {
            return;
        }
        let cur_range = self.line_byte_range(cur_line);
        let col_chars = self.text[cur_range.start..self.caret].chars().count();

        // Remember horizontal column visually if available
        let desired_x = self.preferred_x.or_else(|| {
            self.layout
                .as_ref()
                .and_then(|l| l.caret_x_in_line(cur_line, self.caret))
        });
        self.preferred_x = desired_x;

        let target_line = (cur_line as isize + delta)
            .clamp(0, self.line_starts.len().saturating_sub(1) as isize)
            as usize;
        let target_range = self.line_byte_range(target_line);
        let target_byte = desired_x
            .and_then(|x| {
                let layout = self.layout.as_ref()?;
                let rl = layout
                    .visible_lines
                    .iter()
                    .find(|l| l.line_idx == target_line)?;
                let idx = rl
                    .shaped
                    .closest_index_for_position(point(x, px(0.)), px(line_height_px()))
                    .unwrap_or_else(|i| i);
                Some((rl.byte_start + idx).min(target_range.end))
            })
            .unwrap_or_else(|| {
                let target_text = &self.text[target_range.clone()];
                target_range.start
                    + target_text
                        .char_indices()
                        .nth(col_chars)
                        .map_or(target_text.len(), |(i, _)| i)
            });
        self.move_caret(target_byte, extend, false, window, cx);
    }

    fn move_page(&mut self, forward: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        if !extend {
            self.pager.cancel_extension();
        }
        let Some(layout) = &self.layout else { return };
        let height = line_height_px();
        let delta =
            super::scrollbar::page_rows(f32::from(layout.bounds.size.height), height, forward);
        if extend && self.pager.queue_extension(delta) {
            return;
        }
        let index = self.line_index_at(self.caret);
        let line_h = px(height);
        let origin = if let Some(line) = self.page_line(index) {
            line.shaped
                .position_for_index(self.caret.saturating_sub(line.byte_start), line_h)
        } else {
            self.shape_editor_line(index, true, &layout.format, window)
                .and_then(|(line, start, _)| {
                    line.position_for_index(self.caret.saturating_sub(start), line_h)
                })
        }
        .unwrap_or_default();
        let motion = PageMotion {
            index,
            row: (f32::from(origin.y) / height).round() as usize,
            delta,
            x: self.preferred_x.unwrap_or(origin.x),
            format: layout.format.clone(),
        };
        self.move_page_rows(motion, extend, window, cx);
    }

    fn page_line(&self, index: usize) -> Option<&RenderedLine> {
        // Edits can reach the input handler before the next paint.
        let layout = self
            .layout
            .as_ref()
            .filter(|l| l.text_version == self.text_version)?;
        layout
            .visible_lines
            .iter()
            .find(|line| line.line_idx == index)
    }

    fn move_page_rows(
        &mut self,
        motion: PageMotion,
        extend: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let height = line_height_px();
        let line_h = px(height);
        let shape = |index| self.shape_editor_line(index, true, &motion.format, window);
        let (index, row, remaining) = visual_page_target(
            motion.index,
            motion.row,
            motion.delta,
            self.line_starts.len(),
            |index| {
                if !self.soft_wrap {
                    return 1;
                }
                let h = self
                    .page_line(index)
                    .map(|line| line.height)
                    .or_else(|| shape(index).map(|(line, _, _)| line.size(line_h).height))
                    .unwrap_or(line_h);
                (f32::from(h) / height).round() as usize
            },
        );
        if remaining != 0 && extend && self.can_extend_page(remaining > 0) {
            self.extend_page(motion, remaining, window, cx);
            return;
        }
        let target = if remaining != 0 && (index, row) == (motion.index, motion.row) {
            if !extend && self.adjacent_page(remaining > 0, window, cx) {
                return;
            }
            if remaining > 0 { self.text.len() } else { 0 }
        } else {
            let hit = |line: &WrappedLine, start: usize| {
                let y = line_h * (row as f32 + 0.5);
                start
                    + line
                        .closest_index_for_position(point(motion.x, y), line_h)
                        .unwrap_or_else(|i| i)
            };
            if let Some(line) = self.page_line(index) {
                hit(&line.shaped, line.byte_start)
            } else {
                shape(index).map_or(self.line_starts[index], |(line, start, _)| {
                    hit(&line, start)
                })
            }
        };
        self.preferred_x = Some(motion.x);
        if self.layout.is_some() {
            self.scroll_y = (self.scroll_y + line_h * motion.delta as f32).max(px(0.));
        }
        self.move_caret(target, extend, false, window, cx);
    }

    fn move_line_edge(&mut self, end: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let line_idx = self.line_index_at(self.caret);
        let range = self.line_byte_range(line_idx);
        let target = if end {
            range.end
        } else {
            // Smart Home: jump to first non-whitespace char, or toggle to column 0
            let line_str = &self.text[range.clone()];
            let indent_bytes = line_str.len() - line_str.trim_start_matches([' ', '\t']).len();
            let first_non_ws = range.start + indent_bytes;
            if self.caret != first_non_ws && first_non_ws < range.end {
                first_non_ws
            } else {
                range.start
            }
        };
        self.move_caret(target, extend, true, window, cx);
    }

    fn insert_newline_with_indent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.marked.is_some() {
            return;
        }
        let sel = self.selection();
        let line_idx = self.line_index_at(sel.start);
        let line_start = self.line_starts[line_idx];
        let before_caret = &self.text[line_start..sel.start];
        let leading: String = before_caret
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .collect();
        let insert = format!("\n{leading}");
        self.replace_text_in_range(None, &insert, window, cx);
    }

    fn indent_selection(&mut self, outdent: bool, window: &Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let sel = self.selection();
        let indent_unit = " ".repeat(self.indent_spaces);
        let start_line = self.line_index_at(sel.start);
        let end_probe = if !sel.is_empty() && sel.end > sel.start {
            self.prev_char(sel.end)
        } else {
            sel.end
        };
        let end_line = self.line_index_at(end_probe);

        if !outdent && sel.is_empty() {
            // Single cursor Tab -> insert spaces up to next tab stop
            let col = self.text[self.line_starts[start_line]..self.caret]
                .chars()
                .count();
            let spaces = self.indent_spaces - (col % self.indent_spaces);
            let pad = " ".repeat(spaces);
            self.push_undo();
            self.text.insert_str(self.caret, &pad);
            self.caret += pad.len();
            self.anchor = self.caret;
            self.rebuild_text_caches(true, cx);
            self.follow_caret = true;
            self.emit_changed(window, cx);
            return;
        }

        let (updated, new_anchor, new_caret) = apply_block_indent(
            &self.text,
            &self.line_starts,
            start_line..=end_line,
            &indent_unit,
            outdent,
            self.anchor,
            self.caret,
        );
        if updated != self.text {
            self.push_undo();
            self.text = updated;
            self.anchor = new_anchor;
            self.caret = new_caret;
            self.rebuild_text_caches(true, cx);
            self.follow_caret = true;
            self.emit_changed(window, cx);
        }
    }

    fn delete(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        if self.selection().is_empty() {
            self.anchor = if forward {
                self.next_char(self.caret)
            } else {
                self.prev_char(self.caret)
            };
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.copy_paged_selection(cx) {
            return;
        }
        let sel = self.selection();
        if !sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[sel].to_owned()));
        } else {
            // Copy current line when selection is empty (VS Code / IntelliJ style)
            let line_idx = self.line_index_at(self.caret);
            let range = self.line_byte_range(line_idx);
            let mut line = self.text[range].to_owned();
            line.push('\n');
            cx.write_to_clipboard(ClipboardItem::new_string(line));
        }
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let sel = self.selection();
        if !sel.is_empty() {
            self.copy(cx);
            self.replace_text_in_range(None, "", window, cx);
        } else {
            // Cut entire current line when selection is empty
            let line_idx = self.line_index_at(self.caret);
            let start = self.line_starts[line_idx];
            let end = if line_idx + 1 < self.line_starts.len() {
                self.line_starts[line_idx + 1]
            } else {
                self.text.len()
            };
            let cut_start = if end == self.text.len()
                && start > 0
                && self.text.as_bytes()[start - 1] == b'\n'
            {
                start - 1
            } else {
                start
            };
            let mut clip = self.text[self.line_byte_range(line_idx)].to_owned();
            clip.push('\n');
            cx.write_to_clipboard(ClipboardItem::new_string(clip));
            self.push_undo();
            self.text.replace_range(cut_start..end, "");
            self.anchor = cut_start.min(self.text.len());
            self.caret = self.anchor;
            self.rebuild_text_caches(true, cx);
            self.follow_caret = true;
            self.emit_changed(window, cx);
        }
    }

    fn select_whole_line(&mut self, line_idx: usize, window: &Window, cx: &mut Context<Self>) {
        let line_idx = line_idx.min(self.line_starts.len().saturating_sub(1));
        let start = self.line_starts[line_idx];
        let end = if line_idx + 1 < self.line_starts.len() {
            self.line_starts[line_idx + 1]
        } else {
            self.text.len()
        };
        self.pager.reset_selection();
        self.anchor = start;
        self.caret = end;
        self.preferred_x = None;
        window.notify_text_selection_changed(&self.focus);
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    fn as_utf16(&self, bytes: Range<usize>) -> Range<usize> {
        self.text[..bytes.start].encode_utf16().count()
            ..self.text[..bytes.end].encode_utf16().count()
    }

    fn byte_range(&self, range: Range<usize>) -> Range<usize> {
        let end_or_next_char = |offset| {
            let mut units = 0;
            for (byte, c) in self.text.char_indices() {
                if units >= offset {
                    return byte;
                }
                units += c.len_utf16();
            }
            self.text.len()
        };
        end_or_next_char(range.start)..end_or_next_char(range.end)
    }

    fn gutter_width_px(&self) -> Pixels {
        if !self.show_line_numbers {
            return px(0.);
        }
        let digits = (self.filters.base + self.line_starts.len())
            .to_string()
            .len()
            .max(3);
        px(code_style::editor_gutter_width_px(
            digits + usize::from(self.pager.relative()),
        ))
    }

    fn ensure_wrap_cache(&mut self, wrap_width: Pixels, window: &Window) {
        if !self.soft_wrap {
            return;
        }
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let font_size_tenths = (f32::from(font_size) * 10.0).round() as i32;
        let width_px = f32::from(wrap_width).round() as i32;
        let style_rev = code_style::style_revision();
        if let Some(cache) = &self.wrap_cache
            && cache.version == self.text_version
            && cache.wrap_width_px == width_px
            && cache.font_size_tenths == font_size_tenths
            && cache.style_revision == style_rev
        {
            return;
        }
        let line_h_px = line_height_px();
        let line_h = px(line_h_px);
        let mut line_heights = Vec::with_capacity(self.line_starts.len());

        let exact = self.pager.current.is_none() && self.line_starts.len() <= MAX_EXACT_WRAP_LINES;
        let chars_per_row =
            ((f32::from(wrap_width) / code_style::mono_char_width_px()).floor() as usize).max(16);

        for line_idx in 0..self.line_starts.len() {
            let range = self.line_byte_range(line_idx);
            let line_str = clamp_shaped_line(&self.text[range]);
            let h = if line_str.is_empty() {
                line_h
            } else if exact {
                let run = TextRun {
                    len: line_str.len(),
                    font: font.clone(),
                    color: rgb(theme().text).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                if let Ok(mut shaped) = window.text_system().shape_text(
                    SharedString::new(line_str),
                    font_size,
                    &[run],
                    Some(wrap_width),
                    None,
                ) && let Some(wrapped) = shaped.pop()
                {
                    wrapped.size(line_h).height.max(line_h)
                } else {
                    line_h
                }
            } else {
                let rows = line_str.chars().count().div_ceil(chars_per_row).max(1);
                px(rows as f32 * line_h_px)
            };
            line_heights.push(h);
        }

        self.wrap_cache = Some(WrapHeightCache {
            version: self.text_version,
            wrap_width_px: width_px,
            font_size_tenths,
            style_revision: style_rev,
            rows: wrap::WrapHeights::new(line_heights, line_h),
        });
    }

    fn build_line_runs(
        &self,
        line_idx: usize,
        line_str: &str,
        byte_start: usize,
        focused: bool,
        base_font: &Font,
        filter: Option<(usize, githalo::project_files::filters::Colors)>,
    ) -> Vec<TextRun> {
        if line_str.is_empty() {
            return Vec::new();
        }
        let line_len = line_str.len();
        let byte_end = byte_start + line_len;
        let sel = self.selection();
        let sel_local =
            if focused && !sel.is_empty() && sel.start < byte_end && sel.end > byte_start {
                Some(sel.start.saturating_sub(byte_start)..(sel.end - byte_start).min(line_len))
            } else {
                None
            };
        let mark_local = self.marked.as_ref().and_then(|m| {
            if m.start < byte_end && m.end > byte_start {
                Some(m.start.saturating_sub(byte_start)..(m.end - byte_start).min(line_len))
            } else {
                None
            }
        });

        let syntax_spans = if let Some((index, colors)) = filter
            && let Some(result) = &self.filters.result
        {
            let offset = byte_start - self.line_starts[line_idx];
            Cow::Owned(
                result
                    .matcher
                    .visible_marks(
                        index,
                        &self.text[self.line_byte_range(line_idx)],
                        offset..offset + line_len,
                    )
                    .into_iter()
                    .map(|r| SyntaxSpan {
                        start: r.start,
                        end: r.end,
                        color: colors.foreground,
                        bold: true,
                        italic: false,
                    })
                    .collect(),
            )
        } else {
            self.highlights
                .line(line_idx, line_str, githalo::theme::is_light())
        };

        // Collect find matches intersecting this line via binary search
        let first_match = self.find_matches.partition_point(|r| r.end <= byte_start);
        let mut line_matches: Vec<(Range<usize>, bool)> = Vec::new();
        for (offset, m) in self.find_matches[first_match..].iter().enumerate() {
            if m.start >= byte_end {
                break;
            }
            let local_start = m.start.saturating_sub(byte_start);
            let local_end = (m.end - byte_start).min(line_len);
            if local_start < local_end
                && line_str.is_char_boundary(local_start)
                && line_str.is_char_boundary(local_end)
            {
                let is_active = first_match + offset == self.active_match;
                line_matches.push((local_start..local_end, is_active));
            }
        }

        let mut cuts: Vec<usize> = Vec::with_capacity(syntax_spans.len() * 2 + 8);
        cuts.push(0);
        cuts.push(line_len);
        for span in syntax_spans.iter() {
            let s = span.start.min(line_len);
            let e = span.end.min(line_len);
            if s < e && line_str.is_char_boundary(s) && line_str.is_char_boundary(e) {
                cuts.push(s);
                cuts.push(e);
            }
        }
        if let Some(r) = &sel_local
            && line_str.is_char_boundary(r.start)
            && line_str.is_char_boundary(r.end)
        {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        if let Some(r) = &mark_local
            && line_str.is_char_boundary(r.start)
            && line_str.is_char_boundary(r.end)
        {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        for (r, _) in &line_matches {
            cuts.push(r.start);
            cuts.push(r.end);
        }
        cuts.sort_unstable();
        cuts.dedup();

        let mut runs = Vec::with_capacity(cuts.len().saturating_sub(1));
        let mut span_cursor = 0usize;
        let mut match_cursor = 0usize;
        for win in cuts.windows(2) {
            let (a, b) = (win[0], win[1]);
            if a >= b {
                continue;
            }
            let mut color = filter
                .map_or(self.detail_foreground.unwrap_or(theme().text), |(_, c)| {
                    c.foreground
                });
            let mut bold = false;
            let mut italic = false;
            while span_cursor < syntax_spans.len() && syntax_spans[span_cursor].end <= a {
                span_cursor += 1;
            }
            if let Some(span) = syntax_spans
                .get(span_cursor)
                .filter(|s| s.start <= a && b <= s.end)
            {
                color = span.color;
                bold = span.bold;
                italic = span.italic;
            }
            while match_cursor < line_matches.len() && line_matches[match_cursor].0.end <= a {
                match_cursor += 1;
            }
            let in_sel = sel_local
                .as_ref()
                .is_some_and(|r| r.start <= a && b <= r.end);
            let match_hit = line_matches
                .get(match_cursor)
                .filter(|(r, _)| r.start <= a && b <= r.end)
                .map(|(_, active)| *active);
            let in_mark = mark_local
                .as_ref()
                .is_some_and(|r| r.start <= a && b <= r.end);

            let background_color = if in_sel {
                color = theme().editor_selection_fg;
                Some(rgb(theme().editor_selection_bg).into())
            } else if let Some((_, colors)) = filter
                && match_hit.is_none()
                && bold
            {
                Some(rgba((colors.foreground << 8) | 0x28).into())
            } else {
                if match_hit.is_some() && filter.is_some() {
                    color = theme().text;
                }
                match_hit.map(|active| {
                    rgb(if active {
                        theme().editor_match_active_bg
                    } else {
                        theme().editor_match_bg
                    })
                    .into()
                })
            };

            let mut font = base_font.clone();
            if bold {
                font.weight = FontWeight::SEMIBOLD;
            }
            if italic {
                font.style = FontStyle::Italic;
            }

            runs.push(TextRun {
                len: b - a,
                font,
                color: rgb(color).into(),
                background_color,
                underline: in_mark.then(|| UnderlineStyle {
                    color: Some(rgb(theme().link).into()),
                    thickness: px(1.),
                    wavy: false,
                }),
                strikethrough: None,
            });
        }
        runs
    }

    // Keep both edges of an in-line match in view whenever it fits.
    fn selection_positions(
        &self,
        line: &WrappedLine,
        start: usize,
        line_h: Pixels,
        reveal_byte: Option<usize>,
    ) -> Option<(Point<Pixels>, Point<Pixels>)> {
        if let Some(byte) = reveal_byte {
            let pos =
                line.position_for_index(byte.saturating_sub(start).min(line.text.len()), line_h)?;
            return Some((pos, pos));
        }
        let caret = line.position_for_index(self.caret.saturating_sub(start), line_h)?;
        let anchor = if self.anchor != self.caret
            && (start..=start + line.text.len()).contains(&self.anchor)
        {
            line.position_for_index(self.anchor - start, line_h)
                .unwrap_or(caret)
        } else {
            caret
        };
        Some((caret, anchor))
    }

    fn shape_editor_line(
        &self,
        index: usize,
        focused: bool,
        format: &LineFormat,
        window: &Window,
    ) -> Option<(WrappedLine, usize, Option<u32>)> {
        let range = self.line_byte_range(index);
        let line = &self.text[range.clone()];
        let (start, filter) = self.filters.line_style(line);
        let text = clamp_shaped_line(&line[start..]);
        let runs = self.build_line_runs(
            index,
            text,
            range.start + start,
            focused,
            &format.font,
            filter,
        );
        let shaped = window
            .text_system()
            .shape_text(
                SharedString::new(text),
                format.size,
                &runs,
                format.wrap_width,
                None,
            )
            .ok()?
            .pop()?;
        Some((
            shaped,
            range.start + start,
            filter.map(|(_, c)| c.background),
        ))
    }

    fn compute_layout(
        &mut self,
        bounds: Bounds<Pixels>,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> EditorLayout {
        let blame_width = if self.show_inline_blame && !self.filters.paged {
            px(BLAME_COL_WIDTH)
        } else {
            px(0.)
        };
        let gutter_width = self.gutter_width_px();
        let marker_width = if self.show_git_markers && !self.filters.paged {
            px(MARKER_COL_WIDTH)
        } else {
            px(0.)
        };
        let left_chrome = blame_width + gutter_width + marker_width;
        let code_origin = point(
            bounds.origin.x + left_chrome + px(CODE_LEFT_PADDING),
            bounds.origin.y,
        );
        let code_width = (bounds.size.width - left_chrome - px(CODE_LEFT_PADDING)).max(px(40.));
        let code_bounds = Bounds::new(code_origin, size(code_width, bounds.size.height));
        // Reflow invalidates pixel offsets. Only follow a previously visible
        // caret so resizing does not undo a manual scroll away from a match.
        if let Some(previous) = &self.layout
            && previous.code_bounds.size != code_bounds.size
            && previous
                .position_for_byte(self.caret)
                .is_some_and(|p| previous.code_bounds.contains(&p))
        {
            self.follow_caret = true;
        }
        let wrap_width = self
            .soft_wrap
            .then_some((code_width - px(CODE_RIGHT_PADDING)).max(px(80.)));

        if let Some(w) = wrap_width {
            self.ensure_wrap_cache(w, window);
        }

        let line_h_px = line_height_px();
        let line_h = px(line_h_px);
        let mut total_height = if let Some(cache) = &self.wrap_cache
            && self.soft_wrap
        {
            cache.rows.total()
        } else {
            px(TOP_PADDING + (self.line_starts.len() as f32 + 2.0) * line_h_px)
        };

        let mut max_scroll_y = (total_height - bounds.size.height).max(px(0.));
        let caret_line = self.line_index_at(self.caret);
        let reveal_byte = self.reveal_byte.take();
        let reveal_line = reveal_byte.map_or(caret_line, |byte| self.line_index_at(byte));
        if reveal_byte.is_some() && !self.soft_wrap {
            self.scroll_y = self.line_top(reveal_line) - bounds.size.height * 0.35;
        } else if self.follow_caret && !self.soft_wrap {
            let caret_top = self.line_top(caret_line);
            self.scroll_y = wrap::reveal_selection(
                self.scroll_y,
                bounds.size.height,
                caret_top,
                caret_top,
                line_h,
                line_h,
            );
        }
        self.scroll_y = self.scroll_y.clamp(px(0.), max_scroll_y);

        let style = window.text_style();
        let format = LineFormat {
            font: style.font(),
            size: style.font_size.to_pixels(window.rem_size()),
            wrap_width,
        };
        let shape_line =
            |editor: &Self, index| editor.shape_editor_line(index, focused, &format, window);

        // Measure with the same styled lines we paint, including any font changes.
        let mut wrapped = None;
        let (first_line, last_line) = if self.soft_wrap
            && let Some(mut cache) = self.wrap_cache.take()
        {
            let mut scroll = self.scroll_y;
            let mut target = None;
            let reveal = (self.follow_caret || reveal_byte.is_some()).then(|| {
                target = shape_line(self, reveal_line);
                let (caret, anchor) = target
                    .as_ref()
                    .and_then(|(line, start, _)| {
                        self.selection_positions(line, *start, line_h, reveal_byte)
                    })
                    .map_or((px(0.), px(0.)), |(caret, anchor)| (caret.y, anchor.y));
                if reveal_byte.is_some() {
                    scroll = (cache.rows.top(reveal_line) + caret - bounds.size.height * 0.35)
                        .max(px(0.));
                }
                (reveal_line, caret, anchor)
            });
            let (visible, lines) =
                cache
                    .rows
                    .measure_visible(&mut scroll, bounds.size.height, reveal, |index| {
                        let shaped = if index == reveal_line && reveal.is_some() {
                            target.take()
                        } else {
                            shape_line(self, index)
                        };
                        let height = shaped
                            .as_ref()
                            .map_or(line_h, |(line, _, _)| line.size(line_h).height.max(line_h));
                        (height, shaped)
                    });
            self.scroll_y = scroll;
            total_height = cache.rows.total();
            max_scroll_y = (total_height - bounds.size.height).max(px(0.));
            self.wrap_cache = Some(cache);
            wrapped = Some(lines);
            (visible.start, visible.end)
        } else {
            let view_top = (self.scroll_y - px(line_h_px * 2.0)).max(px(0.));
            let view_bottom = self.scroll_y + bounds.size.height + px(line_h_px * 2.0);
            let first = ((f32::from(view_top) - TOP_PADDING).max(0.0) / line_h_px).floor() as usize;
            let last =
                (((f32::from(view_bottom) - TOP_PADDING).max(0.0) / line_h_px).ceil() as usize + 1)
                    .min(self.line_starts.len());
            (
                first.min(self.line_starts.len().saturating_sub(1)),
                last.max(1).min(self.line_starts.len()),
            )
        };

        if self
            .highlights
            .request_log_window(first_line..last_line, self.line_starts.len())
        {
            self.start_highlight(false, cx);
        }
        let mut prev_blame_oid: Option<&str> = None;
        let mut visible_lines = Vec::with_capacity(last_line.saturating_sub(first_line));
        let mut max_line_width = px(0.);
        for line_idx in first_line..last_line {
            let top = self.line_top(line_idx);
            let line = match &mut wrapped {
                Some(lines) => lines.pop_front().flatten(),
                None => shape_line(self, line_idx),
            };
            if let Some((shaped, byte_start, filter_bg)) = line {
                let h = shaped.size(line_h).height.max(line_h);
                if !self.soft_wrap {
                    max_line_width = max_line_width.max(shaped.width());
                }
                let (blame_bar_color, blame_label) = if self.show_inline_blame
                    && !self.filters.paged
                    && let Some(blame_lines) = &self.inline_blame
                    && let Some(blame) = blame_lines.get(line_idx)
                {
                    let same_as_prev = prev_blame_oid == Some(blame.oid.as_str());
                    prev_blame_oid = Some(blame.oid.as_str());
                    let color = blame_age_color(&blame.oid, &blame.date);
                    let label = if !same_as_prev {
                        let date_short = blame.date.get(..10).unwrap_or(&blame.date).to_owned();
                        let author_trim = truncate_chars(&blame.author, 13);
                        Some((date_short, format!("  {author_trim}")))
                    } else {
                        None
                    };
                    (Some(color), label)
                } else {
                    (None, None)
                };
                visible_lines.push(RenderedLine {
                    display_number: self.filters.base + line_idx + 1,
                    filter_bg,
                    line_idx,
                    byte_start,
                    byte_len: shaped.text.len(),
                    text: shaped.text.clone(),
                    top,
                    height: h,
                    shaped,
                    is_current: line_idx == caret_line,
                    is_bookmarked: self.has_bookmark(line_idx),
                    git_marker: if self.filters.paged {
                        None
                    } else {
                        self.gutter_diff.line_kinds.get(&line_idx).copied()
                    },
                    blame_bar_color,
                    blame_label,
                });
            }
        }

        // Follow horizontal caret position when not wrapping
        if self.soft_wrap {
            self.scroll_x = px(0.);
        } else {
            let max_scroll_x =
                (max_line_width + px(CODE_RIGHT_PADDING) - code_bounds.size.width).max(px(0.));
            if (self.follow_caret || reveal_byte.is_some())
                && let Some(rl) = visible_lines.iter().find(|l| l.line_idx == reveal_line)
                && let Some((caret, anchor)) =
                    self.selection_positions(&rl.shaped, rl.byte_start, line_h, reveal_byte)
            {
                self.scroll_x = wrap::reveal_selection(
                    self.scroll_x,
                    code_bounds.size.width,
                    caret.x,
                    anchor.x,
                    px(0.),
                    px(CODE_RIGHT_PADDING),
                );
            }
            self.scroll_x = self.scroll_x.clamp(px(0.), max_scroll_x);
        }
        self.follow_caret &= bounds.size.height < line_h;

        // Compute scrollbar thumbs
        let height = f32::from(bounds.size.height);
        let (offset, extent) =
            if let Some(progress) = self.pager.position(self.scroll_y, max_scroll_y) {
                let size = self.pager.current.as_ref().unwrap().size() as f32;
                (progress * size, size)
            } else {
                (f32::from(self.scroll_y), f32::from(max_scroll_y))
            };
        let v_thumb = compute_vscroll_thumb_geometry(offset, extent, height, height)
            .filter(|_| bounds.size.width >= px(12.))
            .map(|(top, thumb_h, travel)| {
                let thumb = Bounds::new(
                    point(bounds.right() - px(9.), bounds.top() + px(top)),
                    size(px(6.), px(thumb_h)),
                );
                (thumb, travel)
            });

        let max_scroll_x =
            (max_line_width + px(CODE_RIGHT_PADDING) - code_bounds.size.width).max(px(0.));
        let h_thumb = if !self.soft_wrap && max_scroll_x > px(2.) && height >= 12. {
            // Text layout keeps a minimum width, even when the visible pane is narrower.
            let track = bounds.right() - code_bounds.left() - px(16.);
            horizontal_thumb(
                f32::from(self.scroll_x),
                f32::from(max_scroll_x),
                f32::from(max_line_width + px(CODE_RIGHT_PADDING)),
                f32::from(track),
            )
            .map(|(x, width, travel)| {
                let thumb = Bounds::new(
                    point(code_bounds.left() + px(4. + x), bounds.bottom() - px(7.)),
                    size(px(width), px(5.)),
                );
                (thumb, travel)
            })
        } else {
            None
        };

        EditorLayout {
            text_version: self.text_version,
            format,
            bounds,
            blame_width,
            gutter_width,
            marker_width,
            inline_blame_loading: self.inline_blame_loading,
            code_bounds,
            visible_lines,
            total_height,
            max_line_width,
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
            v_thumb,
            h_thumb,
        }
    }

    fn hit_test_zone(&self, position: Point<Pixels>) -> HitZone {
        let Some(layout) = &self.layout else {
            return HitZone::Code {
                byte_offset: self.text.len(),
                line_idx: 0,
            };
        };
        if layout.over_vertical_track(position) {
            return HitZone::VScrollbar;
        }
        if layout.h_thumb.is_some()
            && layout.bounds.contains(&position)
            && position.x >= layout.code_bounds.left()
            && position.y >= layout.bounds.bottom() - px(12.)
        {
            return HitZone::HScrollbar;
        }
        let local_y = position.y - layout.bounds.origin.y + layout.scroll_y;
        let line_idx = layout.line_at_y(local_y, self.line_starts.len());
        let x_rel = position.x - layout.bounds.origin.x;
        if x_rel < layout.blame_width {
            return HitZone::Blame { line_idx };
        }
        if x_rel < layout.blame_width + layout.gutter_width {
            return HitZone::Gutter { line_idx };
        }
        if x_rel < layout.blame_width + layout.gutter_width + layout.marker_width {
            return HitZone::GitMarker { line_idx };
        }
        let byte_offset = layout.byte_at(position, self.text.len());
        HitZone::Code {
            byte_offset,
            line_idx,
        }
    }

    fn handle_left_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        window.request_virtual_keyboard();

        let hit = self.hit_test_zone(event.position);
        self.gutter_selection = match &hit {
            HitZone::Gutter { line_idx } | HitZone::GitMarker { line_idx }
                if self.gutter_menu_enabled =>
            {
                Some((*line_idx, self.text_version))
            }
            _ => None,
        };
        match hit {
            HitZone::VScrollbar => {
                if let Some(layout) = &self.layout
                    && let Some((thumb, travel)) = layout.v_thumb
                    && let Some(progress) = self.pager.position(
                        self.scroll_y,
                        layout.total_height - layout.bounds.size.height,
                    )
                {
                    let outside =
                        event.position.y < thumb.top() || event.position.y > thumb.bottom();
                    let at = if outside {
                        track_click_offset(
                            f32::from(event.position.y - layout.bounds.top()),
                            f32::from(thumb.size.height),
                            travel,
                            1.,
                        )
                    } else {
                        progress
                    };
                    self.scroll_drag = Some(ScrollDrag::Vertical {
                        start_y: event.position.y,
                        start_scroll: px(at),
                    });
                    if outside {
                        self.seek_fraction(at, window, cx);
                    }
                    cx.notify();
                    return;
                }
                if let Some(layout) = &self.layout
                    && let Some((thumb, travel)) = layout.v_thumb
                    && (event.position.y < thumb.top() || event.position.y > thumb.bottom())
                {
                    self.scroll_y = px(track_click_offset(
                        f32::from(event.position.y - layout.bounds.top()),
                        f32::from(thumb.size.height),
                        travel,
                        f32::from(layout.total_height - layout.bounds.size.height),
                    ));
                }
                self.follow_caret = false;
                self.scroll_drag = Some(ScrollDrag::Vertical {
                    start_y: event.position.y,
                    start_scroll: self.scroll_y,
                });
                cx.notify();
            }
            HitZone::HScrollbar => {
                self.scroll_drag = Some(ScrollDrag::Horizontal {
                    start_x: event.position.x,
                    start_scroll: self.scroll_x,
                });
            }
            HitZone::Blame { line_idx } => {
                if let Some(lines) = &self.inline_blame
                    && let Some(blame) = lines.get(line_idx)
                    && !blame.oid.is_empty()
                {
                    cx.emit(EditorEvent::BlameLineClick {
                        commit_oid: blame.oid.clone(),
                        line_idx,
                        position: event.position,
                    });
                }
            }
            HitZone::Gutter { line_idx } => {
                self.select_whole_line(line_idx, window, cx);
            }
            HitZone::GitMarker { line_idx } => {
                if self.gutter_diff.hunk_for_line(line_idx).is_some() {
                    cx.emit(EditorEvent::GutterHunkClick { line_idx });
                } else {
                    self.select_whole_line(line_idx, window, cx);
                }
            }
            HitZone::Code {
                byte_offset,
                line_idx,
            } => {
                if event.click_count >= 3 {
                    self.dragging = false;
                    self.select_whole_line(line_idx, window, cx);
                } else if event.click_count == 2 {
                    self.dragging = false;
                    let range = self.word_range_at(byte_offset);
                    self.pager.reset_selection();
                    self.anchor = range.start;
                    self.move_caret(range.end, true, true, window, cx);
                } else {
                    self.dragging = true;
                    self.move_caret(byte_offset, event.modifiers.shift, true, window, cx);
                }
            }
        }
    }

    fn handle_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        self.gutter_selection = None;
        let zone = self.hit_test_zone(event.position);
        match zone {
            HitZone::Gutter { line_idx }
            | HitZone::GitMarker { line_idx }
            | HitZone::Blame { line_idx } => {
                cx.emit(EditorEvent::GutterContextMenu {
                    line_idx,
                    position: event.position,
                });
                cx.stop_propagation();
            }
            HitZone::Code { byte_offset, .. }
                if self.file_edit_menu_enabled
                    && (self.show_line_numbers
                        || self.layout.as_ref().is_none_or(|layout| {
                            event.position.x >= layout.code_bounds.left()
                        })) =>
            {
                cx.stop_propagation();
                if self.marked.is_none() {
                    self.dragging = false;
                    if self.selection().is_empty() {
                        self.move_caret(byte_offset, false, true, window, cx);
                    }
                    self.open_edit_menu(event.position, window, cx);
                }
            }
            // The padding to the left of the text still opens the gutter menu when it is hidden.
            HitZone::Code { line_idx, .. } if !self.show_line_numbers => {
                cx.emit(EditorEvent::GutterContextMenu {
                    line_idx,
                    position: event.position,
                });
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn handle_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hovered = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.over_vertical_track(event.position));
        if self.v_scroll_hovered != hovered {
            self.v_scroll_hovered = hovered;
            cx.notify();
        }
        if let Some(drag) = self.scroll_drag {
            if let Some(layout) = &self.layout {
                match drag {
                    ScrollDrag::Vertical {
                        start_y,
                        start_scroll,
                    } => {
                        let max_scroll =
                            (layout.total_height - layout.bounds.size.height).max(px(0.));
                        let Some((_, travel)) = layout.v_thumb else {
                            self.scroll_drag = None;
                            return;
                        };
                        let movable = px(travel.max(1.));
                        if self.pager.current.is_some() {
                            self.seek_fraction(
                                f32::from(start_scroll) + (event.position.y - start_y) / movable,
                                window,
                                cx,
                            );
                            return;
                        }
                        let delta = (event.position.y - start_y) / movable * max_scroll;
                        self.scroll_y = (start_scroll + delta).clamp(px(0.), max_scroll);
                        self.follow_caret = false;
                        cx.notify();
                    }
                    ScrollDrag::Horizontal {
                        start_x,
                        start_scroll,
                    } => {
                        let max_scroll = (layout.max_line_width + px(CODE_RIGHT_PADDING)
                            - layout.code_bounds.size.width)
                            .max(px(0.));
                        let Some((_, travel)) = layout.h_thumb else {
                            self.scroll_drag = None;
                            return;
                        };
                        let delta = (event.position.x - start_x) / px(travel.max(1.)) * max_scroll;
                        self.scroll_x = (start_scroll + delta).clamp(px(0.), max_scroll);
                        self.follow_caret = false;
                        cx.notify();
                    }
                }
            }
            return;
        }
        if self.dragging
            && let Some(layout) = &self.layout
        {
            let target = layout.byte_at(event.position, self.text.len());
            self.move_caret(target, true, true, window, cx);
        }
    }

    fn handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_menu = None;
        let delta = event.delta.pixel_delta(px(line_height_px()));
        if delta.y != px(0.) {
            self.pager.cancel_opposite_scroll(delta.y < px(0.));
        }
        self.follow_caret = false;
        let max_y = self.layout.as_ref().map_or(px(0.), |l| {
            (l.total_height - l.bounds.size.height).max(px(0.))
        });
        if ((delta.y < px(0.) && self.scroll_y >= max_y)
            || (delta.y > px(0.) && self.scroll_y <= px(0.)))
            && self.adjacent_page(delta.y < px(0.), window, cx)
        {
            return;
        }
        self.scroll_y = (self.scroll_y - delta.y).clamp(px(0.), max_y);
        if !self.soft_wrap && delta.x != px(0.) {
            let max_x = self.layout.as_ref().map_or(px(0.), |l| {
                (l.max_line_width + px(CODE_RIGHT_PADDING) - l.code_bounds.size.width).max(px(0.))
            });
            self.scroll_x = (self.scroll_x - delta.x).clamp(px(0.), max_x);
        }
        cx.notify();
    }
}

enum HitZone {
    Blame { line_idx: usize },
    Gutter { line_idx: usize },
    GitMarker { line_idx: usize },
    Code { byte_offset: usize, line_idx: usize },
    VScrollbar,
    HScrollbar,
}

impl EditorLayout {
    fn over_vertical_track(&self, position: Point<Pixels>) -> bool {
        self.v_thumb.is_some()
            && self.bounds.contains(&position)
            && position.x >= self.bounds.right() - px(12.)
    }

    fn caret_x_in_line(&self, line_idx: usize, byte_offset: usize) -> Option<Pixels> {
        let rl = self.visible_lines.iter().find(|l| l.line_idx == line_idx)?;
        let pos = rl.shaped.position_for_index(
            byte_offset.saturating_sub(rl.byte_start),
            px(line_height_px()),
        )?;
        Some(pos.x)
    }

    fn position_for_byte(&self, byte_offset: usize) -> Option<Point<Pixels>> {
        let rl = self
            .visible_lines
            .iter()
            .find(|l| byte_offset >= l.byte_start && byte_offset <= l.byte_start + l.byte_len)?;
        let local = byte_offset - rl.byte_start;
        let pos = rl.shaped.position_for_index(local, px(line_height_px()))?;
        Some(point(
            self.code_bounds.origin.x - self.scroll_x + pos.x,
            self.bounds.origin.y - self.scroll_y + rl.top + pos.y,
        ))
    }

    fn line_at_y(&self, local_y: Pixels, total_lines: usize) -> usize {
        if let Some(rl) = self
            .visible_lines
            .iter()
            .find(|l| local_y >= l.top && local_y < l.top + l.height)
        {
            return rl.line_idx;
        }
        if let Some(first) = self.visible_lines.first()
            && local_y < first.top
        {
            return first.line_idx;
        }
        if let Some(last) = self.visible_lines.last()
            && local_y >= last.top + last.height
        {
            return last.line_idx;
        }
        (((f32::from(local_y) - TOP_PADDING).max(0.0) / line_height_px()).floor() as usize)
            .min(total_lines.saturating_sub(1))
    }

    fn byte_at(&self, position: Point<Pixels>, text_len: usize) -> usize {
        let local_y = position.y - self.bounds.origin.y + self.scroll_y;
        let local_x = (position.x - self.code_bounds.origin.x + self.scroll_x).max(px(0.));
        if self.visible_lines.is_empty() {
            return 0;
        }
        let rl = self
            .visible_lines
            .iter()
            .find(|l| local_y >= l.top && local_y < l.top + l.height)
            .unwrap_or_else(|| {
                if local_y < self.visible_lines[0].top {
                    &self.visible_lines[0]
                } else {
                    self.visible_lines.last().unwrap()
                }
            });
        let y_in_line = (local_y - rl.top).clamp(px(0.), (rl.height - px(1.)).max(px(0.)));
        let idx = rl
            .shaped
            .closest_index_for_position(point(local_x, y_in_line), px(line_height_px()))
            .unwrap_or_else(|i| i);
        (rl.byte_start + idx).min(text_len)
    }
}

impl EventEmitter<EditorEvent> for CodeEditor {}

impl Focusable for CodeEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for CodeEditor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.byte_range(range);
        actual_range.replace(self.as_utf16(bytes.clone()));
        Some(self.text[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.as_utf16(self.selection()),
            reversed: self.caret < self.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.byte_range(range);
        self.pager.reset_selection();
        self.anchor = bytes.start;
        self.move_caret(bytes.end, true, true, window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.as_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.emit_changed(window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_edit_menu(cx);
        if self.read_only {
            return;
        }
        let target = range
            .map(|r| self.byte_range(r))
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection());
        let normalized = normalize_newlines(text);
        let is_single_char_edit =
            !normalized.contains('\n') && normalized.chars().count() <= 1 && target.len() <= 4;
        self.push_undo_maybe_coalesce(
            is_single_char_edit.then_some(target.start + normalized.len()),
        );
        let previous = self.line_starts.len();
        update_line_starts(&mut self.line_starts, target.clone(), &normalized);
        self.text.replace_range(target.clone(), &normalized);
        self.anchor = target.start + normalized.len();
        self.caret = self.anchor;
        self.marked = None;
        self.preferred_x = None;
        self.follow_caret = true;
        self.finish_edit(previous, true, cx);
        self.emit_changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_edit_menu(cx);
        if self.read_only {
            return;
        }
        if self.marked.is_none() {
            self.push_undo();
        }
        let target = range
            .map(|r| self.byte_range(r))
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection());
        let start_utf16 = self.text[..target.start].encode_utf16().count();
        let previous = self.line_starts.len();
        update_line_starts(&mut self.line_starts, target.clone(), text);
        self.text.replace_range(target.clone(), text);
        let end = target.start + text.len();
        self.marked = (!text.is_empty()).then_some(target.start..end);
        let inserted_units = text.encode_utf16().count();
        let bytes = selected
            .map(|sel| {
                self.byte_range(
                    start_utf16 + sel.start.min(inserted_units)
                        ..start_utf16 + sel.end.min(inserted_units),
                )
            })
            .unwrap_or(end..end);
        self.anchor = bytes.start;
        self.caret = bytes.end;
        self.follow_caret = true;
        self.finish_edit(previous, true, cx);
        window.notify_text_input_changed(&self.focus);
        cx.emit(EditorEvent::CursorMoved);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let bytes = self.byte_range(range);
        let start_pt = layout.position_for_byte(bytes.start)?;
        let end_pt = layout.position_for_byte(bytes.end).unwrap_or(start_pt);
        let left = start_pt.x.clamp(bounds.left(), bounds.right());
        let right = if (end_pt.y - start_pt.y).abs() < px(1.) {
            end_pt.x.clamp(left, bounds.right())
        } else {
            bounds.right()
        };
        let top = start_pt.y.clamp(bounds.top(), bounds.bottom());
        Some(Bounds::from_corners(
            point(left, top),
            point(right, (top + px(line_height_px())).min(bounds.bottom())),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        layout.bounds.localize(&position)?;
        let offset = layout.byte_at(position, self.text.len());
        Some(self.text[..offset].encode_utf16().count())
    }
}

impl Render for CodeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let measure_entity = cx.entity();
        let paint_entity = cx.entity();

        let vertical_drag = matches!(self.scroll_drag, Some(ScrollDrag::Vertical { .. }));
        let vertical_hover = self.v_scroll_hovered;
        let editor_canvas = canvas(
            move |bounds, window, cx| {
                measure_entity.update(cx, |editor, cx| {
                    editor.compute_layout(bounds, focused, window, cx)
                })
            },
            move |bounds, layout, window, cx| {
                let (focus, caret_pos, soft_wrap) = {
                    let editor = paint_entity.read(cx);
                    let caret_pos = (focused && editor.selection().is_empty())
                        .then(|| layout.position_for_byte(editor.caret))
                        .flatten();
                    (editor.focus.clone(), caret_pos, editor.soft_wrap)
                };

                window.handle_input(
                    &focus,
                    ElementInputHandler::new(layout.code_bounds, paint_entity.clone()),
                    cx,
                );

                let style = window.text_style();
                let mono_font = style.font();
                let line_h = px(line_height_px());
                let meta_font_size = px(code_style::diff_gutter_font_size_px().min(13.0));
                let gutter_font_size = px(code_style::diff_gutter_font_size_px());
                let show_ws = code_style::show_whitespace();
                let left_chrome_w = layout.blame_width + layout.gutter_width + layout.marker_width;

                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let t = theme();
                    // 1. Left gutter & blame column background
                    if left_chrome_w > px(0.) {
                        window.paint_quad(fill(
                            Bounds::new(bounds.origin, size(left_chrome_w, bounds.size.height)),
                            rgb(t.editor_gutter_bg),
                        ));
                        // Separator between blame and line numbers
                        if layout.blame_width > px(0.) {
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(
                                        bounds.origin.x + layout.blame_width - px(1.),
                                        bounds.origin.y,
                                    ),
                                    size(px(1.), bounds.size.height),
                                ),
                                rgb(t.editor_gutter_border),
                            ));
                        }
                        // Separator between gutter chrome and code area
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + left_chrome_w - px(1.), bounds.origin.y),
                                size(px(1.), bounds.size.height),
                            ),
                            rgb(t.editor_gutter_border),
                        ));
                    }

                    // 2. Current line highlight across code area
                    for rl in layout
                        .visible_lines
                        .iter()
                        .filter(|l| l.is_current || l.filter_bg.is_some())
                    {
                        let top = bounds.origin.y - layout.scroll_y + rl.top;
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + left_chrome_w, top),
                                size(bounds.size.width - left_chrome_w, rl.height),
                            ),
                            rgb(rl.filter_bg.unwrap_or(t.editor_current_line_bg)),
                        ));
                    }

                    // 3. Paint Blame + Line Numbers + Git Gutter Markers
                    let first_visible_idx = layout.visible_lines.first().map(|l| l.line_idx);
                    for rl in &layout.visible_lines {
                        let y = bounds.origin.y - layout.scroll_y + rl.top;
                        if y >= bounds.bottom() || y + rl.height <= bounds.top() {
                            continue;
                        }
                        let is_current = rl.is_current;
                        let is_bookmarked = rl.is_bookmarked;

                        // 3a. Inline Git Blame column
                        if layout.blame_width > px(0.) {
                            if let Some(age_color) = rl.blame_bar_color {
                                window.paint_quad(fill(
                                    Bounds::new(point(bounds.origin.x, y), size(px(3.), rl.height)),
                                    rgb(age_color),
                                ));
                                if let Some((date_short, author_suffix)) = &rl.blame_label {
                                    if rl.line_idx > 0 {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(bounds.origin.x + px(3.), y),
                                                size(layout.blame_width - px(4.), px(1.)),
                                            ),
                                            rgba(t.editor_blame_divider_rgba),
                                        ));
                                    }
                                    let label = format!("{date_short}{author_suffix}");
                                    let runs = [
                                        TextRun {
                                            len: date_short.len(),
                                            font: mono_font.clone(),
                                            color: rgb(t.subtle).into(),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        },
                                        TextRun {
                                            len: author_suffix.len(),
                                            font: mono_font.clone(),
                                            color: rgb(if is_current {
                                                t.text
                                            } else {
                                                t.editor_blame_author
                                            })
                                            .into(),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        },
                                    ];
                                    let shaped = window.text_system().shape_line(
                                        SharedString::new(label),
                                        meta_font_size,
                                        &runs,
                                        None,
                                    );
                                    let _ = shaped.paint(
                                        point(bounds.origin.x + px(8.), y + px(1.)),
                                        line_h,
                                        TextAlign::Left,
                                        None,
                                        window,
                                        cx,
                                    );
                                }
                            } else if layout.inline_blame_loading
                                && Some(rl.line_idx) == first_visible_idx
                            {
                                let label = "Blame…";
                                let runs = [TextRun {
                                    len: label.len(),
                                    font: mono_font.clone(),
                                    color: rgb(t.subtle).into(),
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                }];
                                let shaped = window.text_system().shape_line(
                                    SharedString::new(label),
                                    meta_font_size,
                                    &runs,
                                    None,
                                );
                                let _ = shaped.paint(
                                    point(bounds.origin.x + px(10.), y + px(1.)),
                                    line_h,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        }

                        // 3b. Line number + bookmark marker
                        if layout.gutter_width > px(0.) {
                            let gx = bounds.origin.x + layout.blame_width;
                            if is_bookmarked {
                                window.paint_quad(fill(
                                    Bounds::new(point(gx, y), size(layout.gutter_width, rl.height)),
                                    rgb(t.editor_bookmark_gutter_bg),
                                ));
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(gx + px(2.), y + px(3.)),
                                        size(px(3.), (line_h - px(6.)).max(px(6.))),
                                    ),
                                    rgb(t.editor_bookmark_color),
                                ));
                            }
                            let num_str = if paint_entity.read(cx).pager.relative() {
                                format!("+{}", rl.display_number)
                            } else {
                                rl.display_number.to_string()
                            };
                            let num_color = if is_bookmarked {
                                t.editor_bookmark_color
                            } else if is_current {
                                t.link
                            } else {
                                t.editor_line_num
                            };
                            let mut num_font = mono_font.clone();
                            if is_current || is_bookmarked {
                                num_font.weight = FontWeight::MEDIUM;
                            }
                            let runs = [TextRun {
                                len: num_str.len(),
                                font: num_font,
                                color: rgb(num_color).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            }];
                            let shaped = window.text_system().shape_line(
                                SharedString::new(num_str),
                                gutter_font_size,
                                &runs,
                                None,
                            );
                            let right_edge = gx + layout.gutter_width - px(8.);
                            let draw_x = (right_edge - shaped.width()).max(gx + px(6.));
                            let _ = shaped.paint(
                                point(draw_x, y + px(1.)),
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }

                        // 3c. Git change gutter marker
                        if layout.marker_width > px(0.)
                            && let Some(kind) = rl.git_marker
                        {
                            let mx = bounds.origin.x + layout.blame_width + layout.gutter_width;
                            match kind {
                                GutterDiffKind::Added => {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(mx + px(2.), y + px(1.)),
                                            size(px(3.), (rl.height - px(2.)).max(px(4.))),
                                        ),
                                        rgb(t.editor_git_added),
                                    ));
                                }
                                GutterDiffKind::Modified => {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(mx + px(2.), y + px(1.)),
                                            size(px(3.), (rl.height - px(2.)).max(px(4.))),
                                        ),
                                        rgb(t.editor_git_modified),
                                    ));
                                }
                                GutterDiffKind::DeletedAbove => {
                                    window.paint_quad(fill(
                                        Bounds::new(point(mx + px(1.), y), size(px(6.), px(3.))),
                                        rgb(t.editor_git_deleted),
                                    ));
                                }
                            }
                        }
                    }

                    // 4. Paint syntax-highlighted code lines inside code clip mask
                    window.with_content_mask(
                        Some(ContentMask {
                            bounds: layout.code_bounds,
                        }),
                        |window| {
                            for rl in &layout.visible_lines {
                                let y = bounds.origin.y - layout.scroll_y + rl.top;
                                if y >= bounds.bottom() || y + rl.height <= bounds.top() {
                                    continue;
                                }
                                let anchor =
                                    point(layout.code_bounds.origin.x - layout.scroll_x, y);
                                let _ = rl.shaped.paint_background(
                                    anchor,
                                    line_h,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                                let _ = rl.shaped.paint(
                                    anchor,
                                    line_h,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                                if show_ws && !rl.text.is_empty() {
                                    let line_text = rl.text.as_ref();
                                    let (scan_start, scan_end) = if soft_wrap {
                                        (0, line_text.len())
                                    } else {
                                        let s = rl
                                            .shaped
                                            .closest_index_for_position(
                                                point(
                                                    (layout.scroll_x - px(16.)).max(px(0.)),
                                                    px(0.),
                                                ),
                                                line_h,
                                            )
                                            .unwrap_or_else(|e| e)
                                            .min(line_text.len());
                                        let e = rl
                                            .shaped
                                            .closest_index_for_position(
                                                point(
                                                    layout.scroll_x
                                                        + layout.code_bounds.size.width
                                                        + px(16.),
                                                    px(0.),
                                                ),
                                                line_h,
                                            )
                                            .unwrap_or_else(|e| e)
                                            .min(line_text.len());
                                        (s, e)
                                    };
                                    super::history::paint_whitespace_markers(
                                        window,
                                        layout.code_bounds,
                                        line_h,
                                        line_text,
                                        0,
                                        &[],
                                        scan_start,
                                        scan_end,
                                        |byte| {
                                            rl.shaped
                                                .position_for_index(byte, line_h)
                                                .map(|p| point(anchor.x + p.x, anchor.y + p.y))
                                        },
                                    );
                                }
                            }
                            // Caret
                            if let Some(caret) = caret_pos {
                                window.paint_quad(fill(
                                    Bounds::new(caret, size(px(1.5), line_h)),
                                    rgb(t.link),
                                ));
                            }
                        },
                    );

                    // 5. Scrollbar thumbs
                    if let Some((thumb, _)) = layout.v_thumb {
                        window.paint_quad(
                            fill(thumb, rgba(thumb_rgba(vertical_hover, vertical_drag)))
                                .corner_radii(gpui::Corners::all(px(3.))),
                        );
                    }
                    if let Some((h_thumb, _)) = layout.h_thumb {
                        window.paint_quad(fill(h_thumb, rgba(t.scrollbar_thumb_rgba)));
                    }
                });

                paint_entity.update(cx, |editor, _| editor.layout = Some(layout));
            },
        )
        .w_full()
        .h_full()
        .flex_1();

        let gutter_line = self.selected_gutter_line();
        let surface = div()
            .id("code-editor-surface")
            .flex()
            .flex_1()
            .w_full()
            .h_full()
            .min_w_0()
            .min_h_0()
            .bg(rgb(theme().panel))
            .font_family(super::history::code_font())
            .text_size(px(code_style::font_size_px()))
            .cursor(if vertical_hover || vertical_drag {
                CursorStyle::Arrow
            } else {
                CursorStyle::IBeam
            })
            .key_context(if self.detail_foreground.is_some() {
                if self.edit_menu.is_some() {
                    "CodeEditor DetailText EditMenuTarget EditMenuOpen"
                } else {
                    "CodeEditor DetailText EditMenuTarget"
                }
            } else if self.edit_menu.is_some() {
                "CodeEditor EditMenuTarget EditMenuOpen"
            } else if gutter_line.is_some() {
                "CodeEditor ContextMenuTarget"
            } else if self.file_edit_menu_enabled {
                "CodeEditor EditMenuTarget"
            } else {
                "CodeEditor"
            })
            .role(Role::TextInput)
            .track_focus(&self.focus)
            .tab_index(0)
            .on_scroll(cx.listener(Self::handle_scroll_wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_left_mouse_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(Self::handle_right_mouse_down),
            )
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_hover(cx.listener(|editor, hovered: &bool, _, cx| {
                if !hovered && editor.v_scroll_hovered {
                    editor.v_scroll_hovered = false;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|editor, _, _, cx| {
                    editor.dragging = false;
                    if editor.scroll_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|editor, _, _, cx| {
                    editor.dragging = false;
                    if editor.scroll_drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_action(cx.listener(|ed, _: &Backspace, w, cx| ed.delete(false, w, cx)))
            .on_action(cx.listener(|ed, _: &DeleteForward, w, cx| {
                ed.run_edit_command(EditCommand::Delete, w, cx)
            }))
            .on_action(
                cx.listener(|ed, _: &Left, w, cx| ed.step_horizontal(false, false, false, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &Right, w, cx| ed.step_horizontal(true, false, false, w, cx)),
            )
            .on_action(cx.listener(|ed, _: &SelectLeft, w, cx| {
                ed.step_horizontal(false, true, false, w, cx)
            }))
            .on_action(cx.listener(|ed, _: &SelectRight, w, cx| {
                ed.step_horizontal(true, true, false, w, cx)
            }))
            .on_action(
                cx.listener(|ed, _: &WordLeft, w, cx| {
                    ed.step_horizontal(false, false, true, w, cx)
                }),
            )
            .on_action(
                cx.listener(|ed, _: &WordRight, w, cx| {
                    ed.step_horizontal(true, false, true, w, cx)
                }),
            )
            .on_action(cx.listener(|ed, _: &SelectWordLeft, w, cx| {
                ed.step_horizontal(false, true, true, w, cx)
            }))
            .on_action(cx.listener(|ed, _: &SelectWordRight, w, cx| {
                ed.step_horizontal(true, true, true, w, cx)
            }))
            .on_action(cx.listener(|ed, _: &Up, w, cx| ed.move_vertical_lines(-1, false, w, cx)))
            .on_action(cx.listener(|ed, _: &Down, w, cx| ed.move_vertical_lines(1, false, w, cx)))
            .on_action(
                cx.listener(|ed, _: &SelectUp, w, cx| ed.move_vertical_lines(-1, true, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &SelectDown, w, cx| ed.move_vertical_lines(1, true, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &LineHome, w, cx| ed.move_line_edge(false, false, w, cx)),
            )
            .on_action(cx.listener(|ed, _: &LineEnd, w, cx| ed.move_line_edge(true, false, w, cx)))
            .on_action(
                cx.listener(|ed, _: &SelectLineHome, w, cx| ed.move_line_edge(false, true, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &SelectLineEnd, w, cx| ed.move_line_edge(true, true, w, cx)),
            )
            .on_action(cx.listener(|ed, _: &DocStart, w, cx| ed.document_edge(false, w, cx)))
            .on_action(cx.listener(|ed, _: &DocEnd, w, cx| ed.document_edge(true, w, cx)))
            .on_action(
                cx.listener(|ed, _: &SelectDocStart, w, cx| ed.select_document_edge(false, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &SelectDocEnd, w, cx| ed.select_document_edge(true, w, cx)),
            )
            .on_action(cx.listener(|ed, _: &PageUp, w, cx| ed.move_page(false, false, w, cx)))
            .on_action(cx.listener(|ed, _: &PageDown, w, cx| ed.move_page(true, false, w, cx)))
            .on_action(cx.listener(|ed, _: &SelectPageUp, w, cx| ed.move_page(false, true, w, cx)))
            .on_action(cx.listener(|ed, _: &SelectPageDown, w, cx| ed.move_page(true, true, w, cx)))
            .on_action(cx.listener(|ed, _: &Newline, w, cx| ed.insert_newline_with_indent(w, cx)))
            .on_action(cx.listener(|ed, _: &Indent, w, cx| ed.indent_selection(false, w, cx)))
            .on_action(cx.listener(|ed, _: &Outdent, w, cx| ed.indent_selection(true, w, cx)))
            .on_action(cx.listener(|ed, _: &SelectAll, w, cx| {
                ed.run_edit_command(EditCommand::SelectAll, w, cx)
            }))
            .on_action(
                cx.listener(|ed, _: &Copy, w, cx| ed.run_edit_command(EditCommand::Copy, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &Cut, w, cx| ed.run_edit_command(EditCommand::Cut, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &Paste, w, cx| ed.run_edit_command(EditCommand::Paste, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &Undo, w, cx| ed.run_edit_command(EditCommand::Undo, w, cx)),
            )
            .on_action(
                cx.listener(|ed, _: &Redo, w, cx| ed.run_edit_command(EditCommand::Redo, w, cx)),
            )
            .on_action(cx.listener(|ed, _: &ToggleBookmark, _, cx| {
                let line_idx = ed.line_index_at(ed.caret);
                ed.toggle_bookmark(line_idx, cx);
            }))
            .on_action(cx.listener(|ed, _: &OpenFind, _, cx| {
                cx.emit(EditorEvent::OpenFind {
                    replace: false,
                    initial_query: ed.selected_text_single_line(),
                });
            }))
            .on_action(cx.listener(|ed, _: &OpenReplace, _, cx| {
                cx.emit(EditorEvent::OpenFind {
                    replace: true,
                    initial_query: ed.selected_text_single_line(),
                });
            }))
            .on_action(cx.listener(|_, _: &OpenGotoLine, _, cx| {
                cx.emit(EditorEvent::OpenGotoLine);
            }))
            .child(editor_canvas);
        if self.file_edit_menu_enabled {
            let surface = surface.when_some(gutter_line, |surface, line_idx| {
                surface.on_action(cx.listener(
                    move |editor, _: &super::workflow::FilePopup, _, cx| {
                        if let Some(layout) = &editor.layout {
                            let bounds = layout.code_bounds;
                            let y = layout
                                .position_for_byte(editor.anchor)
                                .map_or(bounds.bottom(), |pos| pos.y + px(line_height_px()));
                            let position =
                                point(bounds.left(), y.clamp(bounds.top(), bounds.bottom()));
                            cx.emit(EditorEvent::GutterContextMenu { line_idx, position });
                        }
                    },
                ))
            });
            self.attach_edit_menu(surface, window, cx)
        } else {
            surface
        }
    }
}

fn log_window_text(text: &str, starts: &[usize], lines: Range<usize>) -> String {
    let mut sample = String::new();
    for (offset, line) in lines.enumerate() {
        if offset != 0 {
            sample.push('\n');
        }
        let end = starts.get(line + 1).map_or(text.len(), |next| next - 1);
        sample.push_str(clamp_shaped_line(&text[starts[line]..end]));
    }
    sample
}

// Walk only the rows crossed by this key press. Cached offscreen wrap heights can be estimates.
fn visual_page_target(
    mut line: usize,
    subrow: usize,
    delta: isize,
    count: usize,
    mut rows: impl FnMut(usize) -> usize,
) -> (usize, usize, isize) {
    let mut row = subrow as isize + delta;
    while row < 0 && line > 0 {
        line -= 1;
        row += rows(line).max(1) as isize;
    }
    if delta < 0 {
        return (line, row.max(0) as usize, row.min(0));
    }
    loop {
        let height = rows(line).max(1) as isize;
        if row < height || line + 1 == count {
            return (
                line,
                row.min(height - 1) as usize,
                (row - height + 1).max(0),
            );
        }
        row -= height;
        line += 1;
    }
}

fn clamp_shaped_line(line: &str) -> &str {
    if line.len() <= MAX_SHAPED_LINE_BYTES {
        return line;
    }
    let mut end = MAX_SHAPED_LINE_BYTES;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

fn normalize_newlines(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_owned()
    }
}

fn update_line_starts(starts: &mut Vec<usize>, replaced: Range<usize>, inserted: &str) {
    // Only newlines inside the replaced byte range change membership. A line
    // starting at the insertion point still starts there, even for an IME edit.
    let first = starts.partition_point(|&s| s <= replaced.start);
    let tail = starts.partition_point(|&s| s <= replaced.end);
    if replaced.len() != inserted.len() {
        for pos in &mut starts[tail..] {
            *pos = *pos - replaced.len() + inserted.len();
        }
    }
    if first != tail || inserted.contains('\n') {
        starts.splice(
            first..tail,
            inserted
                .match_indices('\n')
                .map(|(i, _)| replaced.start + i + 1),
        );
    }
}

fn compute_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn detect_indent_spaces_with_default(path: &Path, text: &str, default_tab: usize) -> usize {
    let mut two_count = 0usize;
    let mut four_count = 0usize;
    for line in text.lines().take(80) {
        let trimmed = line.trim_start_matches(' ');
        let spaces = line.len() - trimmed.len();
        if spaces == 0 || trimmed.is_empty() {
            continue;
        }
        if spaces % 4 == 0 {
            four_count += 1;
        } else if spaces % 2 == 0 {
            two_count += 1;
        }
    }
    if two_count > 0 && two_count >= four_count {
        return 2;
    }
    if four_count > 0 {
        return 4;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "css" | "scss" | "less" | "js" | "jsx" | "ts" | "tsx" | "json"
        | "jsonc" | "yml" | "yaml" | "vue" | "svelte" | "xml" | "svg" | "md" => {
            if matches!(default_tab, 2 | 4 | 8) {
                default_tab
            } else {
                2
            }
        }
        _ => {
            if matches!(default_tab, 2 | 4 | 8) {
                default_tab
            } else {
                4
            }
        }
    }
}

#[cfg(test)]
fn detect_indent_spaces(path: &Path, text: &str) -> usize {
    let mut two_count = 0usize;
    let mut four_count = 0usize;
    for line in text.lines().take(80) {
        let trimmed = line.trim_start_matches(' ');
        let spaces = line.len() - trimmed.len();
        if spaces == 0 || trimmed.is_empty() {
            continue;
        }
        if spaces % 4 == 0 {
            four_count += 1;
        } else if spaces % 2 == 0 {
            two_count += 1;
        }
    }
    if two_count > 0 && two_count >= four_count {
        return 2;
    }
    if four_count > 0 {
        return 4;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" | "css" | "scss" | "less" | "js" | "jsx" | "ts" | "tsx" | "json"
        | "jsonc" | "yml" | "yaml" | "vue" | "svelte" | "xml" | "svg" | "md" => 2,
        _ => 4,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum WordClass {
    Ident,
    Space,
    Punct,
}

fn char_word_class(c: char) -> WordClass {
    if c.is_alphanumeric() || c == '_' {
        WordClass::Ident
    } else if c.is_whitespace() {
        WordClass::Space
    } else {
        WordClass::Punct
    }
}

fn find_all_ranges(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut search = LiteralSearch::new(query, case_sensitive);
    search.visit(text, |range| {
        out.push(range);
        out.len() <= MAX_FIND_RESULTS
    });
    out
}

/// Reuse the folded query and ASCII scratch space across diff rows.
pub(super) struct LiteralSearch<'a> {
    needle: std::borrow::Cow<'a, str>,
    case: bool,
    buffer: String,
}

impl<'a> LiteralSearch<'a> {
    pub(super) fn new(query: &'a str, case: bool) -> Self {
        Self {
            needle: if case {
                query.into()
            } else {
                query.to_lowercase().into()
            },
            case,
            buffer: String::new(),
        }
    }

    pub(super) fn visit(&mut self, text: &str, mut emit: impl FnMut(Range<usize>) -> bool) {
        if self.needle.is_empty() || text.is_empty() {
            return;
        }
        let direct = self.case || text.is_ascii();
        let haystack = if self.case {
            text
        } else if direct {
            self.buffer.clear();
            self.buffer.push_str(text);
            self.buffer.make_ascii_lowercase();
            &self.buffer
        } else {
            self.buffer = text.to_lowercase();
            &self.buffer
        };
        let needle = &self.needle;
        // Advance through the original string once. Lowercasing may expand or
        // shrink individual scalars, even when total byte counts happen to agree.
        let (mut src, mut folded) = (0, 0);
        let mut boundary = |offset: usize| {
            if direct {
                return Some(offset);
            }
            while folded < offset {
                let ch = text.get(src..)?.chars().next()?;
                src += ch.len_utf8();
                folded += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            }
            (folded == offset).then_some(src)
        };
        for (pos, _) in haystack.match_indices(needle.as_ref()) {
            if let (Some(start), Some(end)) = (boundary(pos), boundary(pos + needle.len()))
                && !emit(start..end)
            {
                break;
            }
        }
    }
}

fn apply_block_indent(
    text: &str,
    line_starts: &[usize],
    lines: std::ops::RangeInclusive<usize>,
    indent_unit: &str,
    outdent: bool,
    anchor: usize,
    caret: usize,
) -> (String, usize, usize) {
    let start_line = *lines.start();
    let end_line = *lines.end();
    let mut out =
        String::with_capacity(text.len() + indent_unit.len() * (end_line - start_line + 1));
    let mut new_anchor = anchor;
    let mut new_caret = caret;
    let mut delta_total: isize = 0;

    let prefix_end = line_starts[start_line];
    out.push_str(&text[..prefix_end]);

    for idx in start_line..=end_line {
        let l_start = line_starts[idx];
        let l_end = if idx + 1 < line_starts.len() {
            line_starts[idx + 1]
        } else {
            text.len()
        };
        let slice = &text[l_start..l_end];
        let line_delta: isize = if outdent {
            let remove = if slice.starts_with('\t') {
                1
            } else {
                slice
                    .bytes()
                    .take(indent_unit.len())
                    .take_while(|&b| b == b' ')
                    .count()
            };
            out.push_str(&slice[remove..]);
            -(remove as isize)
        } else {
            out.push_str(indent_unit);
            out.push_str(slice);
            indent_unit.len() as isize
        };

        if anchor >= l_start && anchor < l_end {
            let shifted = (anchor as isize + delta_total + line_delta)
                .max((l_start as isize + delta_total).max(0));
            new_anchor = shifted as usize;
        }
        if caret >= l_start && caret <= l_end && (idx == end_line || caret < l_end) {
            let shifted = (caret as isize + delta_total + line_delta)
                .max((l_start as isize + delta_total).max(0));
            new_caret = shifted as usize;
        }
        delta_total += line_delta;
    }

    let suffix_start = if end_line + 1 < line_starts.len() {
        line_starts[end_line + 1]
    } else {
        text.len()
    };
    out.push_str(&text[suffix_start..]);
    if anchor > suffix_start {
        new_anchor = (anchor as isize + delta_total).max(0) as usize;
    }
    if caret > suffix_start {
        new_caret = (caret as isize + delta_total).max(0) as usize;
    }
    let out_len = out.len();
    (out, new_anchor.min(out_len), new_caret.min(out_len))
}

fn blame_age_color(oid: &str, date: &str) -> u32 {
    let palette = theme().editor_blame_palette;
    let mut hash: usize = 0;
    for b in oid.bytes().take(8).chain(date.bytes().take(7)) {
        hash = hash.wrapping_mul(31).wrapping_add(usize::from(b));
    }
    palette[hash % palette.len()]
}

fn should_replace_on_external_sync(was_dirty: bool, force_replace: bool) -> bool {
    force_replace || !was_dirty
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_keys_route_by_focus_and_leave_alt_shortcuts_alone() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let map = Keymap::new(
            crate::ui::main_bindings()
                .into_iter()
                .chain(bindings())
                .collect(),
        );
        let resolve = |focus: &str, key: &'static str| {
            let context = KeyContext::parse(focus).unwrap();
            map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &[context])
                .0
        };
        for focus in ["CommitLog", "InspectorGraph", "MessageLog", "DiffList"] {
            for (key, end, extend) in [
                ("home", false, false),
                ("end", true, false),
                ("ctrl-shift-home", false, true),
                ("ctrl-shift-end", true, true),
            ] {
                let keys = resolve(focus, key);
                let edge = keys
                    .iter()
                    .find_map(|k| k.action().as_any().downcast_ref::<crate::ui::LogEdge>());
                if focus == "DiffList" {
                    assert!(edge.is_none());
                } else {
                    assert_eq!(edge, Some(&crate::ui::LogEdge { end, extend }));
                    assert_eq!(edge.unwrap().position(0), None);
                    assert_eq!(edge.unwrap().position(4), Some(if end { 3 } else { 0 }));
                }
            }
            assert!(
                resolve(focus, "pageup")[0]
                    .action()
                    .as_any()
                    .is::<crate::ui::ListPageUp>()
            );
            assert!(
                resolve(focus, "pagedown")[0]
                    .action()
                    .as_any()
                    .is::<crate::ui::ListPageDown>()
            );
            assert!(resolve(focus, "alt-pageup").is_empty());
            assert!(resolve(focus, "alt-pagedown").is_empty());
        }
        for focus in [
            "TextField",
            "DiffSearch",
            "InspectorGraph MenuOpen",
            "CodeEditor EditMenuOpen",
        ] {
            assert!(resolve(focus, "pageup").is_empty());
            assert!(resolve(focus, "pagedown").is_empty());
        }
        for focus in ["CodeEditor", "CodeEditor EditMenuTarget"] {
            let (start, end) = if cfg!(target_os = "macos") {
                ("cmd-shift-up", "cmd-shift-down")
            } else {
                ("ctrl-shift-home", "ctrl-shift-end")
            };
            assert!(
                resolve(focus, start)[0]
                    .action()
                    .as_any()
                    .is::<SelectDocStart>()
            );
            assert!(
                resolve(focus, end)[0]
                    .action()
                    .as_any()
                    .is::<SelectDocEnd>()
            );
            assert!(resolve(focus, "pageup")[0].action().as_any().is::<PageUp>());
            assert!(
                resolve(focus, "pagedown")[0]
                    .action()
                    .as_any()
                    .is::<PageDown>()
            );
            assert!(
                resolve(focus, "shift-pageup")[0]
                    .action()
                    .as_any()
                    .is::<SelectPageUp>()
            );
            assert!(
                resolve(focus, "shift-pagedown")[0]
                    .action()
                    .as_any()
                    .is::<SelectPageDown>()
            );
        }
    }

    #[test]
    fn wrapped_pages_follow_visual_rows_in_both_directions() {
        let heights = [1, 3, 1, 22, 1, 4];
        assert_eq!(
            visual_page_target(1, 1, -8, heights.len(), |i| heights[i]),
            (0, 0, -6)
        );
        assert_eq!(
            visual_page_target(5, 2, 8, heights.len(), |i| heights[i]),
            (5, 3, 7)
        );
        let page = |(line, row), delta| {
            let (line, row, _) =
                visual_page_target(line, row, delta, heights.len(), |i| heights[i]);
            (line, row)
        };
        let down = page((1, 1), 8);
        assert_eq!(down, (3, 5));
        assert_eq!(page(down, -8), (1, 1));
        assert_eq!(page(down, 8), (3, 13));
        assert_eq!(page((3, 21), 8), (5, 3));
        assert_eq!(page((1, 0), -8), (0, 0));
    }

    #[test]
    fn wrapped_log_preserves_logical_rows_and_colors_during_scroll_and_reflow() {
        let path = Path::new("large.log");
        let long = format!(
            "info: App[42] {} 🔋 System.IO.IOException",
            "запись ".repeat(410)
        );
        let text = format!(
            "{}\n{long}\n\nwarn: next\n{long}",
            "dbug: row\n".repeat(62_700)
        );
        let starts = compute_line_starts(&text);
        let count = starts.len();
        let records = text.split('\n').collect::<Vec<_>>();
        let first_long = count - 4;
        let line_h = px(20.);
        let viewport = line_h * 6.;
        for light in [false, true] {
            let expected = syntax::highlight_document_for_theme(path, &long, light);
            let tail = expected[0].last().unwrap();
            assert!(tail.start > 4096);
            assert_eq!(&long[tail.start..tail.end], "System.IO.IOException");
            let mut cache = EditorHighlights::new(path);
            // Reflow to a narrower width while keeping the same syntax cache.
            for actual_rows in [45., 93.] {
                let mut estimates = vec![line_h; count];
                estimates[first_long] = line_h * 4.;
                estimates[count - 1] = line_h * 4.;
                let mut geometry = wrap::WrapHeights::new(estimates, line_h);
                for (target, offset) in [
                    (first_long, 0.),
                    (first_long, 8.5),
                    (first_long, actual_rows - 2.),
                    (0, 0.),
                    (count - 1, 0.),
                    (first_long, 5.),
                    (first_long + 2, 0.),
                ] {
                    let at_end = target == count - 1;
                    let mut scroll = if at_end {
                        geometry.total() - viewport
                    } else {
                        geometry.top(target) + line_h * offset
                    };
                    let (visible, lines) =
                        geometry.measure_visible(&mut scroll, viewport, None, |i| {
                            let height = if records[i] == long {
                                line_h * actual_rows
                            } else {
                                line_h
                            };
                            (height, (i, cache.line(i, records[i], light).into_owned()))
                        });
                    assert!(visible.contains(&target), "{target} outside {visible:?}");
                    assert_eq!(lines.len(), visible.len());
                    if at_end {
                        assert_eq!(scroll, geometry.total() - viewport);
                    } else {
                        assert_eq!(scroll, geometry.top(target) + line_h * offset);
                    }
                    if cache.request_log_window(visible.clone(), count) {
                        let generation = cache.next_generation();
                        let (start, sample) = cache.sample(&text, &starts);
                        let rows = syntax::highlight_document_for_theme(path, &sample, light);
                        assert!(cache.publish(generation, start, rows));
                    }
                    for (index, (shaped_index, spans)) in visible.zip(lines) {
                        assert_eq!(shaped_index, index);
                        let record = records[index];
                        let expected = syntax::highlight_document_for_theme(path, record, light);
                        assert_eq!(spans, expected[0]);
                        assert_eq!(cache.line(index, record, light).as_ref(), expected[0]);
                    }
                }
            }
        }
    }

    #[test]
    fn wrapped_viewport_has_no_overlaps_or_gaps_when_estimates_change() {
        let line_h = px(18.);
        let viewport = line_h * 20.;
        let mut rows = wrap::WrapHeights::new(vec![line_h * 3.; 62_701], line_h);
        let measured = |i: usize| line_h * [1., 9., 2., 1., 4.][i % 5];
        for index in [40_003, 40_000, 12, 0, 62_693, 31_001] {
            let mut scroll = rows.top(index) + px(5.);
            let (visible, lines) =
                rows.measure_visible(&mut scroll, viewport, None, |i| (measured(i), i));
            assert_eq!(rows.top(index) - scroll, px(-5.));
            assert!(visible.start == 0 || rows.top(visible.start) <= scroll);
            assert!(rows.top(visible.end) >= scroll + viewport);
            for (i, line) in visible.zip(lines) {
                assert_eq!(line, i);
                assert_eq!(rows.top(i + 1), rows.top(i) + measured(i));
            }
        }
    }

    #[test]
    fn wrapped_jump_inside_overestimated_line_keeps_its_last_row_visible() {
        let line_h = px(20.);
        let viewport = line_h * 12.;
        let mut estimates = vec![line_h; 10_000];
        estimates[9000] = line_h * 40.;
        let mut rows = wrap::WrapHeights::new(estimates, line_h);
        let mut scroll = rows.top(9000) + line_h * 32.;
        let (visible, _) = rows.measure_visible(&mut scroll, viewport, None, |i| {
            (if i == 9000 { line_h * 8. } else { line_h }, ())
        });
        assert_eq!(scroll, rows.top(9001) - line_h);
        assert!(visible.contains(&9000));
        assert!(rows.top(visible.end) >= scroll + viewport);
    }

    #[test]
    fn log_scroll_and_end_jump_keep_exact_spans_even_when_results_arrive_out_of_order() {
        let path = Path::new("Default.log");
        let records = [
            "info: App.Start[1]",
            "",
            "   🔋 значение=42",
            "2026-12-11 09:49:07,192 [Worker] WARN  App.Log - retry",
            "2026-12-11 09:49:07.198|Debug|App.Log|ready",
            "fail: System.IO.IOException",
            "   at App.Main()",
        ];
        let text = records.join("\n") + "\n";
        let text = text.repeat(9_000) + "crit: last";
        let starts = compute_line_starts(&text);
        let count = starts.len();
        let lines: Vec<_> = text.split('\n').collect();
        for light in [false, true] {
            let mut cache = EditorHighlights::new(path);
            let mut pending = Vec::new();
            let check = |cache: &EditorHighlights, visible: Range<usize>| {
                for index in visible {
                    let line = lines[index];
                    let expected = syntax::highlight_document_for_theme(path, line, light);
                    assert_eq!(
                        cache.line(index, line, light).as_ref(),
                        expected[0],
                        "line {index}"
                    );
                }
            };
            // Hold back all results after the first frame, including a reverse scroll.
            for first in [0, 12_345, 43_215, 8_001, 4, count - 30] {
                let visible = first..first + 30;
                assert!(cache.request_log_window(visible.clone(), count));
                let generation = cache.next_generation();
                let (start, sample) = cache.sample(&text, &starts);
                let rows = syntax::highlight_document_for_theme(path, &sample, light);
                if first == 0 {
                    assert!(cache.publish(generation, start, rows));
                } else {
                    pending.push((generation, start, rows));
                }
                check(&cache, visible);
            }
            let (generation, start, rows) = pending.pop().unwrap();
            assert_eq!(start + rows.len(), count);
            assert!(cache.publish(generation, start, rows));
            for (stale, start, rows) in pending.into_iter().rev() {
                assert!(!cache.publish(stale, start, rows));
            }
            assert!(!cache.request_log_window(count - 30..count, count));
            assert!(matches!(
                cache.line(count - 1, lines[count - 1], light),
                Cow::Borrowed(_)
            ));
            check(&cache, count - 30..count);
        }
    }

    #[test]
    fn log_prefetch_preserves_overlapping_rows_and_final_blank_line() {
        let path = Path::new("app.log.1");
        let text = "warn: odd\ninfo: even\n".repeat(100);
        let starts = compute_line_starts(&text);
        let mut cache = EditorHighlights::new(path);
        for first in [0, 24, 50, 80, 120, 151, 181, 125, 100, 0] {
            let visible = first..first + 20;
            if first == 181 {
                assert!(!cache.request_log_window(visible, starts.len()));
                assert!(matches!(cache.line(200, "", false), Cow::Borrowed([])));
                continue;
            }
            assert!(cache.request_log_window(visible.clone(), starts.len()));
            let generation = cache.next_generation();
            let (start, sample) = cache.sample(&text, &starts);
            let rows = syntax::highlight_document_for_theme(path, &sample, false);
            for i in visible.clone() {
                let line = &text[starts[i]..starts.get(i + 1).map_or(text.len(), |n| n - 1)];
                assert_eq!(cache.line(i, line, false).as_ref(), rows[i - start]);
            }
            assert!(cache.publish(generation, start, rows));
            assert!(!cache.request_log_window(visible, starts.len()));
        }
        let mut plain = EditorHighlights::new(Path::new("app.txt"));
        assert!(!plain.request_log_window(0..20, starts.len()));
        assert!(plain.line(0, "ERROR", false).is_empty());
    }

    #[test]
    fn log_viewport_highlights_past_the_document_limit_and_keeps_empty_lines() {
        let text = format!("{}dbug: 🚀\n\nfail: ошибка\n", "info: old\n".repeat(62_700));
        let starts = compute_line_starts(&text);
        let sample = log_window_text(&text, &starts, 62_700..starts.len());
        assert_eq!(sample, "dbug: 🚀\n\nfail: ошибка\n");
        let spans = syntax::highlight_document_for_theme(Path::new("Default.log"), &sample, false);
        assert_eq!(spans.len(), 4);
        assert_ne!(spans[0][0].color, spans[2][0].color);
        assert!(spans[1].is_empty() && spans[3].is_empty());
        assert_eq!(log_window_text(&text, &starts, 1..2), "info: old");
    }

    #[test]
    fn incremental_line_offsets_handle_unicode_and_line_joins() {
        let source = "α\n\n日本語\nlast";
        for (from, _) in source
            .char_indices()
            .chain(std::iter::once((source.len(), ' ')))
        {
            for (to, _) in source
                .char_indices()
                .chain(std::iter::once((source.len(), ' ')))
                .filter(|(end, _)| *end >= from)
            {
                for replacement in ["", "简体", "\n", "one\ntwo\n"] {
                    let mut text = source.to_owned();
                    let mut starts = compute_line_starts(source);
                    update_line_starts(&mut starts, from..to, replacement);
                    text.replace_range(from..to, replacement);
                    assert_eq!(starts, compute_line_starts(&text));
                }
            }
        }
    }

    #[test]
    fn search_retains_original_offsets_and_bounds_dense_results() {
        let text = "İ中文 soUrCe ΣΣ\nsource";
        let ranges = find_all_ranges(text, "source", false);
        assert_eq!(
            ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["soUrCe", "source"]
        );
        assert!(find_all_ranges("İ", "i", false).is_empty());
        assert_eq!(
            find_all_ranges(&"a".repeat(MAX_FIND_RESULTS + 10), "a", true).len(),
            MAX_FIND_RESULTS + 1
        );
    }

    #[test]
    fn line_starts_find_and_block_indent_work_on_utf8() {
        let text = "fn main() {\n    println!(\"你好世界\");\n    println!(\"Hello\");\n}\n";
        let starts = compute_line_starts(text);
        assert_eq!(starts.len(), 5);
        assert_eq!(starts[0], 0);
        assert_eq!(&text[starts[1]..starts[2]], "    println!(\"你好世界\");\n");

        // Case-insensitive search with Chinese & ASCII
        let matches = find_all_ranges(text, "PRINTLN", false);
        assert_eq!(matches.len(), 2);
        assert_eq!(&text[matches[0].clone()], "println");

        let zh = find_all_ranges(text, "你好", false);
        assert_eq!(zh.len(), 1);
        assert_eq!(&text[zh[0].clone()], "你好");

        // Block indent & outdent round-trip
        let (indented, _, _) =
            apply_block_indent(text, &starts, 1..=2, "  ", false, starts[1], starts[2] + 5);
        assert!(indented.contains("      println!(\"你好世界\");"));
        let ind_starts = compute_line_starts(&indented);
        let (restored, _, _) = apply_block_indent(
            &indented,
            &ind_starts,
            1..=2,
            "  ",
            true,
            ind_starts[1],
            ind_starts[2] + 5,
        );
        assert_eq!(restored, text);
    }

    #[test]
    fn detects_indent_spaces_from_content_and_extension() {
        assert_eq!(
            detect_indent_spaces(
                Path::new("index.html"),
                "<html>\n  <body>\n  </body>\n</html>"
            ),
            2
        );
        assert_eq!(
            detect_indent_spaces(Path::new("main.rs"), "fn main() {\n    let x = 1;\n}\n"),
            4
        );
        assert_eq!(detect_indent_spaces(Path::new("empty.ts"), ""), 2);
        assert_eq!(detect_indent_spaces(Path::new("empty.rs"), ""), 4);
        assert_eq!(
            detect_indent_spaces_with_default(Path::new("empty.rs"), "", 2),
            2
        );
        assert_eq!(
            detect_indent_spaces_with_default(Path::new("empty.ts"), "", 8),
            8
        );
    }

    #[test]
    fn sync_saved_revision_external_refresh_decision_never_false_dirties() {
        // 模拟：缓冲原本未修改（text == original），磁盘被外部更新为 new_text
        let mut text = "v1\n".to_owned();
        let mut original = "v1\n".to_owned();
        let disk_v2 = "v2\n".to_owned();

        let was_dirty = text != original;
        assert!(!was_dirty);
        let replace = should_replace_on_external_sync(was_dirty, false);
        assert!(replace);
        original = disk_v2.clone();
        if replace {
            text = disk_v2.clone();
        }
        assert_eq!(text, "v2\n");
        assert_eq!(
            text, original,
            "external refresh on clean buffer must stay clean"
        );

        // 模拟：用户已有本地未保存修改，普通外部刷新应保留用户输入且继续标脏
        text = "user-edit\n".to_owned();
        let disk_v3 = "v3\n".to_owned();
        let was_dirty = text != original;
        assert!(was_dirty);
        let replace = should_replace_on_external_sync(was_dirty, false);
        assert!(!replace);
        original = disk_v3.clone();
        assert_eq!(text, "user-edit\n");
        assert_ne!(text, original);

        // 强制重载（force_replace = true）应覆盖为磁盘内容并恢复干净
        let replace_force = should_replace_on_external_sync(true, true);
        assert!(replace_force);
        text = disk_v3;
        assert_eq!(text, original);
    }
}
