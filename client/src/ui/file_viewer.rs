use super::panes;
use githalo::i18n::msg;
use githalo::image_diff::{Side, Version};
use githalo::tr;
use githalo::tr_format;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::rc::Rc;

use crate::ui::list_keys::ScrollKeys;
use githalo::i18n::MarkdownViewMode;
use githalo::markdown::{self, ResolvedLink};
use githalo::project_files::{FileVersion, GutterDiffHunk, GutterDiffKind, ProjectFileSave};
use githalo::workspace::{
    Action, ChangedFile, FileGitStatus, OpenProjectFile, Panel, ProjectFileContent,
};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, MouseButton,
    Pixels, Role, SharedString, Window, div, prelude::*, px, rgb,
};

use super::code_editor::{CodeEditor, EditorEvent};
use super::commands::FILE_LOG_SHORTCUT;
use super::components::*;
use super::file_icons::file_type_icon;
use super::markdown_preview::{MarkdownPreview, MarkdownPreviewEvent, TOC_WIDTH};
use super::operations::review_detail;
use super::overlay::{
    Dialog, MenuKind, Overlay, PendingDirtyAction, dialog_heading, menu_item, menu_rule,
};
use super::repo_tabs::CloseScope;
use super::{Confirm, DesktopView, TextField, text_field};
use githalo::project_files::filters::{Flags, Rule, file_key};
mod filters;
pub(super) mod selection;

pub(super) struct FileTabTarget {
    worktree: WorktreeTarget,
    path: Rc<Path>,
    active: bool,
}

/// Snapshot the other documents on the same strip before an unsaved-files prompt.
#[derive(Clone, Debug, Default)]
pub(super) struct RelatedTabs {
    custom: Vec<u64>,
    commit_diff: Option<(Option<String>, Option<String>, PathBuf)>,
}

impl RelatedTabs {
    fn capture(view: &DesktopView) -> Self {
        let workspace = &view.workspace;
        Self {
            custom: view.custom_tabs.tabs.iter().map(|tab| tab.id).collect(),
            commit_diff: workspace.selected_file.as_ref().map(|path| {
                (
                    workspace.selected_commit.clone(),
                    workspace.selected_file_parent.clone(),
                    path.clone(),
                )
            }),
        }
    }

    fn close(self, view: &mut DesktopView) {
        for id in self.custom {
            view.custom_tabs.close(id);
        }
        let workspace = &mut view.workspace;
        if let Some((commit, parent, path)) = self.commit_diff
            && workspace.selected_commit == commit
            && workspace.selected_file_parent == parent
            && workspace.selected_file.as_ref() == Some(&path)
        {
            view.commit_diff_expanded = false;
            workspace.dispatch(Action::CloseDiff);
        }
    }
}

impl FileTabTarget {
    fn index(&self, view: &DesktopView) -> Option<usize> {
        if view.active_worktree() != Some(&self.worktree) {
            return None;
        }
        view.workspace
            .open_project_files
            .iter()
            .position(|file| file.path == self.path.as_ref())
    }
}

struct MarkdownLayout {
    mode: MarkdownViewMode,
    editor_width: Pixels,
    editor_limits: std::ops::RangeInclusive<Pixels>,
}

fn markdown_layout(
    requested: MarkdownViewMode,
    available: Pixels,
    preferred: Option<Pixels>,
    scale: f32,
    show_toc: bool,
) -> MarkdownLayout {
    let pane_min = px(245. * scale);
    let width = (available - SPLITTER_THICKNESS).max(px(0.));
    // Reserve space for the outline, but keep the midpoint reachable in narrow splits.
    let preview_min = if show_toc {
        (pane_min + TOC_WIDTH).min(width * 0.5).max(pane_min)
    } else {
        pane_min
    };
    let editor_limits = pane_min..=width - preview_min;
    let split_fits = !editor_limits.is_empty();
    let mode = if !split_fits && requested == MarkdownViewMode::Split {
        MarkdownViewMode::Source
    } else {
        requested
    };
    let editor_width = if split_fits {
        preferred
            .unwrap_or(width * 0.5)
            .clamp(*editor_limits.start(), *editor_limits.end())
    } else {
        available
    };
    MarkdownLayout {
        mode,
        editor_width,
        editor_limits,
    }
}

pub(super) struct FileViewerUi {
    pub(super) tree_filter: Entity<TextField>,
    pub(super) find_input: Entity<TextField>,
    pub(super) replace_input: Entity<TextField>,
    pub(super) goto_input: Entity<TextField>,
    pub(super) find_bar_open: bool,
    pub(super) replace_bar_open: bool,
    find_flags: Flags,
    pub(super) saved_filters: BTreeMap<String, Vec<Rule>>,
    pub(super) filter_width: Pixels,
    pub(super) filter_height: Pixels,
    filter_draft: Option<filters::Draft>,
    filter_scrollbar: super::scrollbar::ListScrollbar,
    pub(super) goto_bar_open: bool,
    pub(super) selected_tree_path: Option<PathBuf>,
    pub(super) selection: Option<selection::Selection>,
    pub(super) pending_focus_path: Option<PathBuf>,
    pub(super) pending_inline_blame: BTreeSet<PathBuf>,
    pub(super) force_reload_paths: HashSet<PathBuf>,
    pub(super) markdown_editor_width: Option<Pixels>,
    svg_sources: HashSet<PathBuf>,
    editors: BTreeMap<PathBuf, Entity<CodeEditor>>,
    markdown_previews: BTreeMap<PathBuf, Entity<MarkdownPreview>>,
    pending_markdown_anchors: BTreeMap<PathBuf, String>,
    worktree: Option<WorktreeTarget>,
}

impl FileViewerUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DesktopView>) -> Self {
        let tree_filter = cx.new(|cx| {
            TextField::search(msg::EDITOR_FILTER_FILES_ACTION, cx)
                .with_search_suffix(super::file_search::MODE_BUTTONS_WIDTH)
                .with_char_limit(githalo::project_files::search::QUERY_LIMIT)
        });
        cx.subscribe(&tree_filter, |view, _, _: &text_field::LimitReached, cx| {
            view.notice = Some(tr_format!(
                FileSearchQueryLimit,
                limit = githalo::project_files::search::QUERY_LIMIT
            ));
            cx.notify();
        })
        .detach();
        cx.subscribe(&tree_filter, |view, _, _: &text_field::Changed, cx| {
            view.sync_file_search(cx);
            cx.notify();
        })
        .detach();

        let find_input = cx.new(|cx| TextField::search(msg::EDITOR_FIND_FILE_ACTION, cx));
        cx.subscribe_in(
            &find_input,
            window,
            |view, _, _: &text_field::Changed, window, cx| {
                view.sync_active_editor_find(window, cx);
                cx.notify();
            },
        )
        .detach();

        let replace_input =
            cx.new(|cx| TextField::new(msg::EDITOR_REPLACE_ACTION, String::new(), false, cx));
        cx.subscribe(&replace_input, |_, _, _: &text_field::Changed, cx| {
            cx.notify();
        })
        .detach();

        let goto_input =
            cx.new(|cx| TextField::new(msg::EDITOR_LINE_NUMBER_ACTION, String::new(), false, cx));
        cx.subscribe(&goto_input, |_, _, _: &text_field::Changed, cx| {
            cx.notify();
        })
        .detach();

        Self {
            tree_filter,
            find_input,
            replace_input,
            goto_input,
            find_bar_open: false,
            replace_bar_open: false,
            find_flags: Default::default(),
            saved_filters: Default::default(),
            filter_width: px(300.),
            filter_height: px(205.),
            filter_draft: None,
            filter_scrollbar: Default::default(),
            goto_bar_open: false,
            selected_tree_path: None,
            selection: None,
            pending_focus_path: None,
            pending_inline_blame: BTreeSet::new(),
            force_reload_paths: HashSet::new(),
            markdown_editor_width: None,
            svg_sources: HashSet::new(),
            editors: BTreeMap::new(),
            markdown_previews: BTreeMap::new(),
            pending_markdown_anchors: BTreeMap::new(),
            worktree: None,
        }
    }

    pub(super) fn rehighlight_all(&self, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.rehighlight(cx));
        }
        for preview in self.markdown_previews.values() {
            preview.update(cx, |p, cx| p.rehighlight(cx));
        }
    }

    pub(super) fn remeasure_previews(&self, cx: &mut Context<DesktopView>) {
        for preview in self.markdown_previews.values() {
            preview.update(cx, |p, cx| p.remeasure(cx));
        }
    }

    pub(super) fn invalidate_editor_layouts(&self, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.invalidate_layout_for_style_change(cx));
        }
    }

    pub(super) fn set_editors_soft_wrap(&self, on: bool, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_soft_wrap(on, cx));
        }
    }

    pub(super) fn set_editors_line_numbers(&self, on: bool, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_show_line_numbers(on, cx));
        }
    }

    pub(super) fn set_editors_git_markers(&self, on: bool, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_show_git_markers(on, cx));
        }
    }

    pub(super) fn set_editors_inline_blame(
        &self,
        on: bool,
        cx: &mut Context<DesktopView>,
    ) -> Vec<PathBuf> {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_show_inline_blame(on, cx));
        }
        self.editors.keys().cloned().collect()
    }

    pub(super) fn is_dirty(&self, path: &Path, cx: &App) -> bool {
        self.editors
            .get(path)
            .is_some_and(|editor| editor.read(cx).is_dirty())
    }

    fn previews_svg(&self, path: &Path) -> bool {
        githalo::project_files::is_svg(path) && !self.svg_sources.contains(path)
    }

    pub(super) fn has_dirty_editors(&self, cx: &App) -> bool {
        self.editors.values().any(|ed| ed.read(cx).is_dirty())
    }

    pub(super) fn dirty_editor_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.editors
            .iter()
            .filter(|(_, ed)| ed.read(cx).is_dirty())
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub(super) fn collect_dirty_saves(&self, cx: &App) -> Vec<ProjectFileSave> {
        self.editors
            .values()
            .filter_map(|ed| ed.read(cx).pending_save())
            .collect()
    }

    pub(super) fn collect_dirty_save_for_path(
        &self,
        path: &Path,
        cx: &App,
    ) -> Option<ProjectFileSave> {
        self.editors.get(path)?.read(cx).pending_save()
    }

    fn redirect_open(&mut self, from: &Path, to: &Path) {
        for path in [&mut self.pending_focus_path, &mut self.selected_tree_path] {
            if path.as_deref() == Some(from) {
                *path = Some(to.to_owned());
            }
        }
        if self.pending_inline_blame.remove(from) {
            self.pending_inline_blame.insert(to.to_owned());
        }
        if let Some(anchor) = self.pending_markdown_anchors.remove(from) {
            self.pending_markdown_anchors.insert(to.to_owned(), anchor);
        }
    }
}

#[derive(Clone)]
pub(super) enum ProjectEntryMenuTarget {
    Multiple(Rc<selection::Batch>),
    File(PathBuf),
    SearchFile {
        path: PathBuf,
        results: std::sync::Weak<githalo::project_files::search::SearchResults>,
    },
    Dir(PathBuf),
    Root,
}

impl ProjectEntryMenuTarget {
    pub(super) fn from_tree(path: PathBuf, folder: bool) -> Self {
        if folder {
            Self::Dir(path)
        } else {
            Self::File(path)
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ProjectEntryFormKind {
    NewFile,
    NewDir,
    Rename,
}

pub(super) struct ProjectEntryForm {
    pub(super) kind: ProjectEntryFormKind,
    pub(super) base_dir: PathBuf,
    pub(super) original_path: Option<PathBuf>,
    pub(super) input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DeleteProjectEntryDialog {
    repo: WorktreeTarget,
    paths: Rc<[PathBuf]>,
    summary: SharedString,
    folders: bool,
}

pub(super) struct GutterHunkPreviewDialog {
    pub(super) path: PathBuf,
    pub(super) hunk: GutterDiffHunk,
}

#[cfg(windows)]
pub(super) fn reveal_in_file_manager(abs_path: &Path, cx: &App) -> Result<(), String> {
    let path = githalo::platform::shell_path(abs_path);
    if path.parent().is_some() {
        cx.reveal_path(&path);
    } else {
        cx.open_with_system(&path);
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn open_with_default_app(abs_path: &Path, cx: &App) -> Result<(), String> {
    cx.open_with_system(&githalo::platform::shell_path(abs_path));
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn reveal_in_file_manager(abs_path: &Path, _cx: &App) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(abs_path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(abs_path.parent().unwrap_or(abs_path));
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| tr_format!(EditorFailedLaunchFileManager, e))
}

#[cfg(not(windows))]
pub(super) fn open_with_default_app(abs_path: &Path, _cx: &App) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(abs_path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(abs_path);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| tr_format!(EditorFailedOpenDefaultApp, e))
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

impl DesktopView {
    pub(super) fn sync_file_viewer(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let worktree = self.active_worktree().cloned();
        if self.file_viewer_ui.worktree != worktree {
            self.panes.cancel_if("markdown-split-divider");
            self.panes.cancel_if("filters-divider");
            self.panes.cancel_if("results-divider");
            self.file_search_ui = Default::default();
            self.file_viewer_ui.worktree = worktree;
            self.file_viewer_ui.selection = None;
            self.file_viewer_ui.selected_tree_path = None;
            self.file_viewer_ui.pending_focus_path = None;
            self.file_viewer_ui.pending_inline_blame.clear();
            self.file_viewer_ui.force_reload_paths.clear();
            self.file_viewer_ui.svg_sources.clear();
            self.file_viewer_ui.filter_draft = None;
            self.file_viewer_ui.find_flags = Flags::default();
            self.file_viewer_ui.editors.clear();
            self.file_viewer_ui.markdown_previews.clear();
            self.file_viewer_ui.pending_markdown_anchors.clear();
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.replace_bar_open = false;
            self.file_viewer_ui.goto_bar_open = false;
            if let Some(window) = window {
                self.file_viewer_ui
                    .tree_filter
                    .update(cx, |f, cx| f.clear(window, cx));
                self.file_viewer_ui
                    .find_input
                    .update(cx, |f, cx| f.clear(window, cx));
                self.file_viewer_ui
                    .replace_input
                    .update(cx, |f, cx| f.clear(window, cx));
                self.file_viewer_ui
                    .goto_input
                    .update(cx, |f, cx| f.clear(window, cx));
            }
        }

        if let Some((from, to)) = self.workspace.project_file_redirect.take() {
            if self.file_viewer_ui.svg_sources.remove(&from) {
                self.file_viewer_ui.svg_sources.insert(to.clone());
            }
            self.file_viewer_ui.redirect_open(&from, &to);
        }
        self.sync_file_search(cx);

        let open_paths: HashSet<&PathBuf> = self
            .workspace
            .open_project_files
            .iter()
            .map(|f| &f.path)
            .collect();
        self.file_viewer_ui
            .editors
            .retain(|p, _| open_paths.contains(p));
        self.file_viewer_ui
            .markdown_previews
            .retain(|p, _| open_paths.contains(p));
        self.file_viewer_ui
            .svg_sources
            .retain(|p| open_paths.contains(p));

        for open in &self.workspace.open_project_files {
            if let Some(editor) = self.file_viewer_ui.editors.get(&open.path).cloned() {
                let force = !open.loading
                    && self.file_viewer_ui.force_reload_paths.remove(&open.path)
                    && open.error.is_none()
                    && !open.from_save;
                let gutter = open.gutter_diff.clone();
                let blame = open.inline_blame.clone();
                let blame_loading = open.inline_blame_loading;
                let mut text_synced = false;
                editor.update(cx, |ed, cx| {
                    ed.set_gutter_diff(gutter, cx);
                    ed.set_inline_blame(blame, blame_loading, cx);
                    if let Some(ProjectFileContent::Text {
                        content, truncated, ..
                    }) = &open.content
                        && (force || open.revision > ed.base_revision())
                        && (force || !ed.keep_file_page(open.page.as_ref(), open.revision))
                    {
                        if force || !ed.is_dirty() || open.from_save {
                            ed.set_read_only(*truncated, cx);
                            ed.set_file_page(open.page.clone());
                            text_synced = true;
                        }
                        ed.sync_saved_revision(
                            content,
                            open.revision,
                            open.version,
                            open.from_save,
                            force,
                            cx,
                        );
                    }
                });
                if text_synced
                    && let Some(preview) = self
                        .file_viewer_ui
                        .markdown_previews
                        .get(&open.path)
                        .cloned()
                {
                    let latest = editor.read(cx).text().to_owned();
                    preview.update(cx, |p, cx| p.update_source(latest, 0, cx));
                }
            }
        }
    }

    /// Delay creating the SVG editor until Source is requested. Keep it across mode switches.
    pub(super) fn ensure_project_file_editors(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        struct PendingEditor {
            page: Option<githalo::project_files::large::Page>,
            path: PathBuf,
            content: String,
            revision: u64,
            version: Option<FileVersion>,
            read_only: bool,
            gutter: std::sync::Arc<githalo::project_files::GutterDiffMap>,
            blame: Option<std::sync::Arc<Vec<githalo::workspace::BlameLine>>>,
            blame_loading: bool,
        }
        let pending: Vec<PendingEditor> = self
            .workspace
            .open_project_files
            .iter()
            .filter_map(|open| {
                if self.file_viewer_ui.editors.contains_key(&open.path)
                    || self.file_viewer_ui.previews_svg(&open.path)
                {
                    return None;
                }
                let Some(ProjectFileContent::Text {
                    content, truncated, ..
                }) = &open.content
                else {
                    return None;
                };
                Some(PendingEditor {
                    page: open.page.clone(),
                    path: open.path.clone(),
                    content: content.clone(),
                    revision: open.revision,
                    version: open.version,
                    read_only: *truncated,
                    gutter: open.gutter_diff.clone(),
                    blame: open.inline_blame.clone(),
                    blame_loading: open.inline_blame_loading,
                })
            })
            .collect();

        for PendingEditor {
            page,
            path,
            content,
            revision,
            version,
            read_only,
            gutter,
            blame,
            blame_loading,
        } in pending
        {
            let root = self.active_worktree().map(|t| t.root.clone());
            let editor = cx.new(|cx| {
                let mut ed =
                    CodeEditor::new(path.clone(), content, revision, version, read_only, cx)
                        .with_file_edit_menu()
                        .with_gutter_menu();
                ed.set_file_page(page);
                if let Some(root) = root {
                    let key = file_key(&root, &path);
                    let rules = self
                        .file_viewer_ui
                        .saved_filters
                        .get(&key)
                        .cloned()
                        .unwrap_or_default();
                    ed.init_filters(root, key, rules, cx);
                }
                ed.set_gutter_diff(gutter, cx);
                ed.set_inline_blame(blame, blame_loading, cx);
                ed
            });
            let event_path = path.clone();
            cx.subscribe_in(
                &editor,
                window,
                move |view, _, event: &EditorEvent, window, cx| match event {
                    EditorEvent::Changed => {
                        // Discard only the edits the user saw when confirming
                        // reload. New typing while the read is pending wins.
                        view.file_viewer_ui.force_reload_paths.remove(&event_path);
                        view.retain_active_tab();
                        if markdown::is_markdown_path(&event_path)
                            && view.markdown_view_mode != MarkdownViewMode::Source
                            && let Some(preview) = view
                                .file_viewer_ui
                                .markdown_previews
                                .get(&event_path)
                                .cloned()
                            && let Some(ed) = view.file_viewer_ui.editors.get(&event_path).cloned()
                        {
                            let latest = ed.read(cx).text().to_owned();
                            preview.update(cx, |p, cx| p.update_source(latest, 80, cx));
                        }
                        cx.notify();
                    }
                    EditorEvent::CursorMoved => {
                        cx.notify();
                    }
                    EditorEvent::GutterContextMenu { line_idx, position } => {
                        view.open_menu(
                            MenuKind::EditorGutter {
                                path: event_path.clone(),
                                line_idx: *line_idx,
                            },
                            *position,
                            window,
                            cx,
                        );
                    }
                    EditorEvent::GutterHunkClick { line_idx } => {
                        view.open_gutter_hunk_dialog(event_path.clone(), *line_idx, window, cx);
                    }
                    EditorEvent::BlameLineClick {
                        commit_oid,
                        line_idx,
                        position,
                    } => {
                        view.open_menu(
                            MenuKind::EditorBlameCommit {
                                oid: commit_oid.clone(),
                                path: event_path.clone(),
                                line_idx: *line_idx,
                            },
                            *position,
                            window,
                            cx,
                        );
                    }
                    EditorEvent::OpenFind {
                        replace,
                        initial_query,
                    } => {
                        view.open_editor_find_bar(*replace, initial_query.clone(), window, cx);
                    }
                    EditorEvent::OpenGotoLine => {
                        view.open_editor_goto_bar(window, cx);
                    }
                },
            )
            .detach();
            self.file_viewer_ui
                .editors
                .insert(path.clone(), editor.clone());
            if self.file_viewer_ui.pending_inline_blame.remove(&path)
                || githalo::code_style::editor_show_inline_blame()
            {
                editor.update(cx, |ed, cx| ed.set_show_inline_blame(true, cx));
                let needs_load = self
                    .workspace
                    .open_project_files
                    .iter()
                    .find(|f| f.path == path)
                    .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
                if needs_load {
                    self.dispatch(Action::LoadProjectFileBlame(path.clone()), cx);
                }
            }
        }
        if let Some(path) = self.file_viewer_ui.pending_focus_path.clone()
            && self.workspace.active_project_file.as_ref() == Some(&path)
            && let Some(editor) = self.file_viewer_ui.editors.get(&path)
        {
            self.file_viewer_ui.pending_focus_path = None;
            if !markdown::is_markdown_path(&path)
                || self.markdown_view_mode != MarkdownViewMode::Preview
            {
                editor.focus_handle(cx).focus(window, cx);
            }
        }

        // The find bar is shared across tabs. Keep its options and the active
        // editor in sync even when a file finishes loading after a tab switch.
        if let Some(editor) = self.active_editor() {
            let (query, flags) = if self.file_viewer_ui.find_bar_open {
                (
                    self.file_viewer_ui.find_input.read(cx).text(),
                    self.file_viewer_ui.find_flags,
                )
            } else {
                ("", Flags::default())
            };
            if !editor.read(cx).matches_file_query(query, flags) {
                let query = query.to_owned();
                editor.update(cx, |ed, cx| ed.update_file_find(query, flags, None, cx));
            }
        }
        if self.markdown_view_mode != MarkdownViewMode::Source
            && let Some(active_path) = self.workspace.active_project_file.clone()
            && markdown::is_markdown_path(&active_path)
            && self.file_viewer_ui.editors.contains_key(&active_path)
        {
            self.ensure_markdown_preview_for_path(&active_path, window, cx);
        }
    }

    pub(super) fn ensure_markdown_preview_for_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !markdown::is_markdown_path(path) {
            return;
        }
        let Some(ed) = self.file_viewer_ui.editors.get(path).cloned() else {
            return;
        };
        let pending_anchor = self.file_viewer_ui.pending_markdown_anchors.remove(path);

        if let Some(existing) = self.file_viewer_ui.markdown_previews.get(path).cloned() {
            let latest = (!existing.read(cx).matches_source(ed.read(cx).text()))
                .then(|| ed.read(cx).text().to_owned());
            existing.update(cx, |p, cx| {
                p.set_toc_visible(self.markdown_show_toc, cx);
                if let Some(latest) = latest {
                    p.update_source(latest, 0, cx);
                }
                if let Some(anchor) = pending_anchor {
                    p.set_pending_anchor(Some(anchor), cx);
                }
            });
            return;
        }

        let initial_text = ed.read(cx).text().to_owned();
        let worktree_root = self.active_worktree().map(|t| t.root.clone());
        let preview = cx.new(|cx| {
            let mut p = MarkdownPreview::new(
                path.to_path_buf(),
                worktree_root,
                initial_text,
                self.markdown_show_toc,
                cx,
            );
            if let Some(anchor) = pending_anchor {
                p.set_pending_anchor(Some(anchor), cx);
            }
            p
        });

        let link_path = path.to_path_buf();
        cx.subscribe_in(
            &preview,
            window,
            move |view, _, event: &MarkdownPreviewEvent, window, cx| match event {
                MarkdownPreviewEvent::SourceClicked { byte } => {
                    if view.markdown_view_mode == MarkdownViewMode::Split
                        && !view.markdown_scroll_sync
                        && view.workspace.active_project_file.as_ref() == Some(&link_path)
                        && let Some(editor) = view.file_viewer_ui.editors.get(&link_path)
                    {
                        editor.update(cx, |ed, cx| ed.reveal_byte(*byte, cx));
                    }
                }
                MarkdownPreviewEvent::OpenLink { raw_url } => {
                    view.handle_markdown_link(&link_path, raw_url, window, cx);
                }
                MarkdownPreviewEvent::HoverLink { hint } => {
                    view.set_hovered_hint(hint.clone(), cx);
                }
                MarkdownPreviewEvent::HideToc => view.set_markdown_toc(false, cx),
                MarkdownPreviewEvent::TocAvailabilityChanged => cx.notify(),
            },
        )
        .detach();

        self.file_viewer_ui
            .markdown_previews
            .insert(path.to_path_buf(), preview);
    }

    fn handle_markdown_link(
        &mut self,
        current_path: &Path,
        raw_url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = raw_url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:")
        {
            cx.open_url(trimmed);
            return;
        }
        let Some(root) = self.active_worktree().map(|t| t.root.clone()) else {
            return;
        };
        match markdown::resolve_link_target(&root, current_path, trimmed) {
            ResolvedLink::ExternalUrl(url) => {
                cx.open_url(&url);
            }
            ResolvedLink::HeadingAnchor(anchor) => {
                if let Some(preview) = self
                    .file_viewer_ui
                    .markdown_previews
                    .get(current_path)
                    .cloned()
                {
                    let found = preview.update(cx, |p, cx| p.scroll_to_anchor(&anchor, cx));
                    if !found {
                        self.notice = Some(tr_format!(EditorHeadingAnchorNotFound, anchor));
                        cx.notify();
                    }
                }
            }
            ResolvedLink::RepoFile { relative, anchor } => {
                if let Some(anchor) = anchor
                    && markdown::is_markdown_path(&relative)
                {
                    if let Some(preview) = self
                        .file_viewer_ui
                        .markdown_previews
                        .get(&relative)
                        .cloned()
                    {
                        preview.update(cx, |p, cx| p.set_pending_anchor(Some(anchor), cx));
                    } else {
                        self.file_viewer_ui
                            .pending_markdown_anchors
                            .insert(relative.clone(), anchor);
                    }
                }
                self.open_project_file_tab(relative, false, window, cx);
            }
            ResolvedLink::RepoDir(relative) => {
                self.dispatch(Action::ShowPanel(Panel::ProjectFiles), cx);
                self.file_viewer_ui.selection = None;
                self.file_viewer_ui.selected_tree_path = Some(relative.clone());
                self.dispatch(Action::ExpandProjectDir(relative), cx);
                self.refresh_app_menus(cx);
            }
            ResolvedLink::Unsupported(reason) => {
                self.notice = Some(reason);
                cx.notify();
            }
        }
    }

    pub(super) fn active_open_project_file(&self) -> Option<&OpenProjectFile> {
        let active = self.workspace.active_project_file.as_ref()?;
        self.workspace
            .open_project_files
            .iter()
            .find(|f| &f.path == active)
    }

    pub(super) fn active_code_editor(&self) -> Option<Entity<CodeEditor>> {
        self.active_editor()
    }

    fn active_editor(&self) -> Option<Entity<CodeEditor>> {
        let active = self.workspace.active_project_file.as_ref()?;
        self.file_viewer_ui.editors.get(active).cloned()
    }

    pub(super) fn open_project_file_tab(
        &mut self,
        path: PathBuf,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_diff_expanded = false;
        self.custom_tabs.active_id = None;
        if self.working_patch_open() {
            self.show_working_patch(false, cx);
        }
        if self.stash_patch_open() {
            self.show_stash_patch(false, cx);
        }
        if self.shelf_patch_open() {
            self.show_shelf_patch(false, cx);
        }
        self.file_viewer_ui.selection = None;
        self.file_viewer_ui.selected_tree_path = Some(path.clone());
        let show_image =
            githalo::image_diff::supported(&path) || self.file_viewer_ui.previews_svg(&path);
        if show_image {
            self.file_viewer_ui.pending_focus_path = None;
            self.focus.focus(window, cx);
        } else if focus_editor {
            self.file_viewer_ui.pending_focus_path = Some(path.clone());
        }
        self.dispatch(Action::OpenProjectFile(path.clone()), cx);
        if focus_editor
            && !show_image
            && let Some(editor) = self.file_viewer_ui.editors.get(&path).cloned()
        {
            self.file_viewer_ui.pending_focus_path = None;
            editor.focus_handle(cx).focus(window, cx);
        }
    }

    pub(super) fn save_active_project_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(save) = self
            .active_editor()
            .and_then(|ed| ed.read(cx).pending_save())
        {
            self.save_editor_changes(vec![save], None, window, cx);
        }
    }

    pub(super) fn dismiss_editor_bars(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_viewer_ui.goto_bar_open {
            self.file_viewer_ui.goto_bar_open = false;
            if let Some(ed) = self.active_editor() {
                ed.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if self.file_viewer_ui.find_bar_open {
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.replace_bar_open = false;
            if let Some(ed) = self.active_editor() {
                ed.update(cx, |ed, cx| {
                    ed.set_find_query(String::new(), false, window, cx);
                });
                ed.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn open_editor_find_bar(
        &mut self,
        replace: bool,
        initial_query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_viewer_ui.find_bar_open = true;
        if replace {
            self.file_viewer_ui.replace_bar_open = true;
        }
        self.file_viewer_ui.goto_bar_open = false;
        if let Some(q) = initial_query
            && !q.is_empty()
        {
            self.file_viewer_ui
                .find_input
                .update(cx, |f, cx| f.set_text(q, cx));
        }
        self.sync_active_editor_find(window, cx);
        self.file_viewer_ui
            .find_input
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_editor_goto_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_viewer_ui.goto_bar_open = true;
        let cur_line = self.active_editor().map_or(1, |ed| {
            ed.read(cx).filters.base + ed.read(cx).cursor_line_col().0
        });
        self.file_viewer_ui
            .goto_input
            .update(cx, |f, cx| f.set_text(cur_line.to_string(), cx));
        self.file_viewer_ui
            .goto_input
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    fn step_editor_match(&self, forward: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.file_viewer_ui.find_input.read(cx).is_composing()
            && !self.file_viewer_ui.replace_input.read(cx).is_composing()
            && let Some(ed) = self.active_editor()
        {
            ed.update(cx, |e, cx| {
                e.step_find_match(if forward { 1 } else { -1 }, window, cx)
            });
        }
    }

    fn sync_active_editor_find(&mut self, window: &Window, cx: &mut Context<Self>) {
        let query = self.file_viewer_ui.find_input.read(cx).text().to_owned();
        let flags = self.file_viewer_ui.find_flags;
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |ed, cx| {
                ed.update_file_find(query, flags, Some(window), cx);
            });
        }
    }

    fn submit_editor_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .file_viewer_ui
            .goto_input
            .read(cx)
            .text()
            .trim()
            .to_owned();
        if let Ok(line) = raw.parse::<usize>()
            && line >= 1
            && let Some(editor) = self.active_editor()
        {
            editor.update(cx, |ed, cx| {
                ed.goto_line(line.saturating_sub(ed.filters.base), window, cx)
            });
            self.file_viewer_ui.goto_bar_open = false;
            editor.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_file_tab_menu(
        &mut self,
        path: Rc<Path>,
        active: bool,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.active_worktree().cloned() else {
            return;
        };
        let tab = FileTabTarget {
            worktree,
            path,
            active,
        };
        self.open_menu(MenuKind::FileTab(Rc::new(tab)), position, window, cx);
    }

    pub(super) fn file_tab_menu(
        &self,
        tab: &Rc<FileTabTarget>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(anchor) = tab.index(self) else {
            return Vec::new();
        };
        let copy = Rc::clone(tab);
        let mut items = Vec::with_capacity(7);
        items.extend([
            menu_item(
                "copy-file-tab-path",
                tr!(COMMON_COPY_FILE_PATH),
                None,
                cx,
                move |view, _, window, cx| {
                    super::commands::copy_path(
                        super::commands::Command::CopyPath,
                        &copy.worktree.root,
                        &copy.path,
                        cx,
                    );
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
        ]);
        let count = self.workspace.open_project_files.len();
        for (key, label, scope) in CloseScope::menu("close-file", tr!(LOG_CLOSE_FILE_TAB)) {
            if !(0..count).any(|index| scope.includes(index, anchor)) {
                items.push(super::commands::disabled_item(key, label.into(), "", false));
                continue;
            }
            let hint = match (scope, tab.active) {
                (CloseScope::This, true) if cfg!(target_os = "macos") => "Cmd+W",
                (CloseScope::This, true) => "Ctrl+W",
                _ => "",
            };
            let tab = Rc::clone(tab);
            items.push(super::branches::menu_item_shortcut(
                key,
                label,
                hint,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    let Some(anchor) = tab.index(view) else {
                        return;
                    };
                    let paths = view
                        .workspace
                        .open_project_files
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| scope.includes(*index, anchor))
                        .map(|(_, file)| file.path.clone())
                        .collect();
                    let related = if scope == CloseScope::All {
                        RelatedTabs::capture(view)
                    } else {
                        RelatedTabs::default()
                    };
                    view.request_close_project_files(paths, related, window, cx);
                },
            ));
        }
        items
    }

    pub(super) fn request_close_project_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_close_project_files(vec![path], RelatedTabs::default(), window, cx);
    }

    fn request_close_project_files(
        &mut self,
        paths: Vec<PathBuf>,
        related: RelatedTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        if paths
            .iter()
            .any(|path| self.file_viewer_ui.is_dirty(path, cx))
        {
            let Some(target) = self.active_worktree().cloned() else {
                return;
            };
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::CloseFiles {
                    target,
                    paths: paths.into(),
                    related,
                }),
                window,
                cx,
            );
            return;
        }
        self.force_close_project_files(&paths, related, cx);
    }

    pub(super) fn force_close_project_files(
        &mut self,
        paths: &[PathBuf],
        related: RelatedTabs,
        cx: &mut Context<Self>,
    ) {
        related.close(self);
        // Close the active file last so the workspace selects a single surviving tab.
        let mut active = None;
        for path in paths.iter().rev() {
            self.file_viewer_ui.pending_inline_blame.remove(path);
            self.file_viewer_ui.force_reload_paths.remove(path);
            self.file_viewer_ui.pending_markdown_anchors.remove(path);
            if self.file_viewer_ui.pending_focus_path.as_ref() == Some(path) {
                self.file_viewer_ui.pending_focus_path = None;
            }
            if self.workspace.active_project_file.as_ref() == Some(path) {
                active = Some(path);
            } else {
                self.workspace
                    .dispatch(Action::CloseProjectFile(path.clone()));
            }
        }
        if let Some(path) = active {
            self.workspace
                .dispatch(Action::CloseProjectFile(path.clone()));
            if self.file_viewer_ui.selected_tree_path.as_ref() == Some(path) {
                self.file_viewer_ui.selection = None;
                self.file_viewer_ui.selected_tree_path = self.workspace.active_project_file.clone();
            }
        }
        self.sync_after_dispatch(cx);
    }

    pub(super) fn request_reload_project_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_viewer_ui.is_dirty(&path, cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::ReloadFile(path)),
                window,
                cx,
            );
            return;
        }
        self.force_reload_project_file(path, cx);
    }

    pub(super) fn force_reload_project_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.file_viewer_ui.editors.contains_key(&path) {
            self.file_viewer_ui.force_reload_paths.insert(path.clone());
        }
        self.dispatch(Action::ReloadProjectFile(path), cx);
    }

    pub(super) fn enable_inline_blame_for_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() else {
            self.file_viewer_ui
                .pending_inline_blame
                .insert(path.to_path_buf());
            return;
        };
        if !editor.read(cx).show_inline_blame() {
            editor.update(cx, |ed, cx| ed.set_show_inline_blame(true, cx));
        }
        let needs_load = self
            .workspace
            .open_project_files
            .iter()
            .find(|f| f.path == path)
            .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
        if needs_load {
            self.dispatch(Action::LoadProjectFileBlame(path.to_path_buf()), cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_inline_blame_for_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() else {
            return;
        };
        let next = !editor.read(cx).show_inline_blame();
        if next && !self.active_git_ready() {
            return;
        }
        editor.update(cx, |ed, cx| ed.set_show_inline_blame(next, cx));
        self.record_editor_default_inline_blame(next);
        if next {
            let needs_load = self
                .workspace
                .open_project_files
                .iter()
                .find(|f| f.path == path)
                .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
            if needs_load {
                self.dispatch(Action::LoadProjectFileBlame(path.to_path_buf()), cx);
            }
        }
        cx.notify();
    }

    fn open_gutter_hunk_dialog(
        &mut self,
        path: PathBuf,
        line_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.file_viewer_ui.editors.get(&path) else {
            return;
        };
        let Some(hunk) = editor
            .read(cx)
            .gutter_diff()
            .hunk_for_line(line_idx)
            .cloned()
        else {
            return;
        };
        self.open_confirmation(
            Dialog::GutterHunkPreview(GutterHunkPreviewDialog { path, hunk }),
            window,
            cx,
        );
    }

    fn rollback_gutter_hunk(
        &mut self,
        path: &Path,
        hunk: &GutterDiffHunk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() {
            let applied = editor.update(cx, |ed, cx| ed.apply_rollback_hunk(hunk, window, cx));
            if applied {
                self.notice = Some(tr!(EDITOR_ROLLED_BACK_HUNK_EDITOR_PRESS_SAVE).to_owned());
                editor.focus_handle(cx).focus(window, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn project_file_viewer(
        &self,
        open: &OpenProjectFile,
        available: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let path = open.path.clone();
        let editor = self.file_viewer_ui.editors.get(&path).cloned();
        let svg_preview = self.file_viewer_ui.previews_svg(&path);
        let is_markdown = markdown::is_markdown_path(&path);
        let preview = is_markdown
            .then(|| self.file_viewer_ui.markdown_previews.get(&path).cloned())
            .flatten();
        let has_toc = preview.as_ref().is_some_and(|p| p.read(cx).has_toc());
        let show_toc = has_toc && self.markdown_show_toc;
        let filter_range = panes::Range::pixels(
            px(235.),
            (available - px(150.) - SPLITTER_THICKNESS).min(px(640.)),
        );
        let filter_width = filter_range.clamp(self.file_viewer_ui.filter_width);
        let side = editor.as_ref().is_some_and(|e| e.read(cx).filters.side);
        let layout = markdown_layout(
            self.markdown_view_mode,
            if side {
                (available - filter_width - SPLITTER_THICKNESS).max(px(0.))
            } else {
                available
            },
            self.file_viewer_ui.markdown_editor_width,
            self.ui_scale as f32 / 100.,
            show_toc,
        );
        let md_mode = layout.mode;
        let split = is_markdown && md_mode == MarkdownViewMode::Split;
        let linked = split && self.markdown_scroll_sync;
        if !linked && let Some(preview) = &preview {
            preview.read(cx).reset_scroll_sync(
                self.markdown_scroll_sync && md_mode == MarkdownViewMode::Preview,
            );
        }
        let show_editor = !svg_preview && (!is_markdown || md_mode != MarkdownViewMode::Preview);
        let show_preview = is_markdown && md_mode != MarkdownViewMode::Source;
        let is_dirty = editor.as_ref().is_some_and(|e| e.read(cx).is_dirty());
        let is_read_only = editor.as_ref().is_some_and(|e| e.read(cx).is_read_only());
        let (git_status, ignored) = self.workspace.project_file_decoration(&path);
        let target = self.active_worktree().cloned();
        let abs_path = target.as_ref().map(|t| t.root.join(&path));

        let breadcrumbs = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" / ");

        let p_history = path.clone();
        let abs_open = abs_path.clone();

        let save_label = if cfg!(target_os = "macos") {
            tr!(EDITOR_SAVE)
        } else {
            tr!(EDITOR_SAVE_CTRL)
        };

        let file_name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        let context = if breadcrumbs == file_name {
            self.workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .map(|repo| repo.name.clone())
                .unwrap_or_default()
        } else {
            breadcrumbs
        };
        let ignore_badge = ignored.then(|| {
            let t = theme();
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(gpui::rems(0.25))
                .px(gpui::rems(0.4))
                .py(gpui::rems(0.125))
                .rounded(px(5.))
                .bg(rgb(t.ignored_bg))
                .text_color(rgb(t.ignored_fg))
                .text_size(gpui::rems(0.7))
                .line_height(gpui::rems(1.))
                .font_weight(FontWeight::MEDIUM)
                .child(icon_sized(
                    Icon::EyeOff,
                    t.ignored_fg,
                    14. * self.ui_scale as f32 / 100.,
                ))
                .child(tr!(EDITOR_GIT_IGNORED))
        });
        let page_heading = workspace_header_with_badge(file_name, context, ignore_badge)
            .when_some(git_status, |bar, status| {
                let (bg, border, fg) = match status {
                    FileGitStatus::Modified => {
                        (theme().accent_bg, theme().accent_border, theme().link)
                    }
                    FileGitStatus::Added | FileGitStatus::Untracked => {
                        (theme().success_bg, theme().success_border, theme().success)
                    }
                    FileGitStatus::Conflicted => {
                        (theme().danger_bg, theme().danger_border, theme().error)
                    }
                };
                bar.child(pill(status.badge(), bg, border, fg))
            })
            .when(is_read_only, |bar| {
                bar.child(pill(
                    tr!(EDITOR_READ_ONLY_LARGE),
                    theme().card,
                    theme().border,
                    theme().subtle,
                ))
            })
            .when(is_dirty, |bar| {
                bar.child(pill(
                    tr!(EDITOR_MODIFIED),
                    theme().warn_bg,
                    theme().warn_border,
                    theme().warning,
                ))
                .child(
                    command_button("save-project-file", save_label, true, true)
                        .h(px(23.))
                        .text_size(px(11.5))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.save_active_project_file(window, cx);
                        })),
                )
            });
        let (image_tools, image_body) =
            if ((svg_preview && open.content.is_some() && open.error.is_none())
                || matches!(open.content, Some(ProjectFileContent::Image)))
                && let Some(target) = &target
            {
                let (tools, body) = self.file_image_preview(
                    target,
                    Side {
                        version: Version::Worktree,
                        path: path.clone(),
                    },
                    open.revision,
                    cx,
                );
                (Some(tools), Some(body))
            } else {
                (None, None)
            };
        let header = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_shrink_0()
            .h(gpui::rems(2.25))
            .px(gpui::rems(1.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .when(githalo::project_files::is_svg(&path), |bar| {
                let source_path = path.clone();
                let preview_path = path.clone();
                bar.child(
                    text_button("svg-source", tr!(EDITOR_SOURCE), !svg_preview).on_click(
                        cx.listener(move |view, _, _, cx| {
                            view.file_viewer_ui.svg_sources.insert(source_path.clone());
                            view.file_viewer_ui.pending_focus_path = Some(source_path.clone());
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    text_button("svg-preview", tr!(EDITOR_PREVIEW), svg_preview).on_click(
                        cx.listener(move |view, _, window, cx| {
                            view.file_viewer_ui.svg_sources.remove(&preview_path);
                            view.file_viewer_ui.pending_focus_path = None;
                            view.focus.focus(window, cx);
                            cx.notify();
                        }),
                    ),
                )
                .when(svg_preview && is_dirty, |bar| {
                    bar.child(elide(tr!(IMAGE_SVG_SAVED_PREVIEW)).text_color(rgb(theme().muted)))
                })
            })
            .when(is_markdown && editor.is_some(), |bar| {
                let modes = [
                    (MarkdownViewMode::Source, tr!(EDITOR_SOURCE)),
                    (MarkdownViewMode::Split, tr!(EDITOR_SPLIT)),
                    (MarkdownViewMode::Preview, tr!(EDITOR_PREVIEW)),
                ];
                bar.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .bg(rgb(theme().chrome))
                        .p(px(1.5))
                        .children(
                            modes
                                .into_iter()
                                .filter(|(mode, _)| {
                                    *mode != MarkdownViewMode::Split
                                        || !layout.editor_limits.is_empty()
                                })
                                .enumerate()
                                .map(|(idx, (mode, label))| {
                                    let active = md_mode == mode;
                                    div()
                                        .id(("md-view-mode", idx))
                                        .role(Role::Button)
                                        .aria_selected(active)
                                        .aria_label(label)
                                        .tab_index(0)
                                        .h(px(21.))
                                        .px(px(8.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .bg(rgb(if active {
                                            theme().active
                                        } else {
                                            theme().chrome
                                        }))
                                        .text_color(rgb(if active {
                                            theme().brand_text
                                        } else {
                                            theme().subtle
                                        }))
                                        .when(active, |s| s.font_weight(FontWeight::MEDIUM))
                                        .selectable_button_feedback(active)
                                        .child(label)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.set_markdown_view_mode(mode, window, cx);
                                        }))
                                }),
                        ),
                )
            })
            .when(split && editor.is_some(), |bar| {
                let label = if linked {
                    tr!(EDITOR_DISABLE_SCROLL_SYNC)
                } else {
                    tr!(EDITOR_ENABLE_SCROLL_SYNC)
                };
                bar.child(
                    command_icon_button("md-scroll-sync", Icon::Chain, label, true)
                        .size(px(24.))
                        .aria_selected(linked)
                        .when(linked, |button| {
                            button
                                .bg(rgb(theme().active))
                                .border_1()
                                .border_color(rgb(theme().active_border))
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.markdown_scroll_sync = !view.markdown_scroll_sync;
                            view.save_preferences();
                            cx.notify();
                        })),
                )
            })
            .child(image_tools.unwrap_or_else(|| div().flex_1()))
            .when(image_body.is_some(), |bar| {
                bar.when_some(abs_open.clone(), |bar, full| {
                    bar.child(
                        icon_button(
                            "image-open-default",
                            Icon::Eye,
                            tr!(EDITOR_OPEN_DEFAULT_APP),
                        )
                        .size(px(24.))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Err(err) = open_with_default_app(&full, cx) {
                                view.notice = Some(err);
                                cx.notify();
                            }
                        })),
                    )
                })
            })
            .when(show_preview && editor.is_some(), |bar| {
                let label = if show_toc {
                    tr!(MARKDOWN_PREVIEW_HIDE_OUTLINE)
                } else {
                    tr!(MARKDOWN_PREVIEW_SHOW_OUTLINE)
                };
                bar.child(
                    command_icon_button("md-toggle-toc", Icon::ListTree, label, has_toc)
                        .size(px(24.))
                        .aria_expanded(show_toc)
                        .when(show_toc, |button| {
                            button
                                .bg(rgb(theme().active))
                                .border_1()
                                .border_color(rgb(theme().active_border))
                        })
                        .when(has_toc, |button| {
                            button.on_click(cx.listener(|view, _, _, cx| {
                                view.toggle_markdown_toc(cx);
                            }))
                        }),
                )
            })
            .when_some(editor.as_ref().filter(|_| !svg_preview), |bar, ed| {
                bar.child(self.filters_button(ed, cx))
            })
            .when(editor.is_some() && show_editor, |bar| {
                bar.child(
                    icon_button(
                        "editor-toggle-find",
                        Icon::Search,
                        tr!(EDITOR_FIND_REPLACE_F),
                    )
                    .size(px(24.))
                    .when(self.file_viewer_ui.find_bar_open, |b| {
                        b.bg(rgb(theme().active))
                    })
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.file_viewer_ui.find_bar_open {
                            view.dismiss_editor_bars(window, cx);
                        } else {
                            let initial = view
                                .active_editor()
                                .and_then(|e| e.read(cx).selected_text_single_line());
                            view.open_editor_find_bar(false, initial, window, cx);
                        }
                    })),
                )
            })
            .child(
                command_button(
                    "file-viewer-history",
                    tr!(EDITOR_HISTORY),
                    false,
                    self.active_git_ready(),
                )
                .h(px(23.))
                .text_size(px(11.5))
                .when(self.active_git_ready(), |b| {
                    b.on_click(cx.listener(move |view, _, window, cx| {
                        view.open_file_inspect_dialog_mode(
                            "HEAD".to_owned(),
                            p_history.clone(),
                            false,
                            window,
                            cx,
                        );
                    }))
                }),
            )
            .child(
                icon_button("editor-tools", Icon::More, tr!(COMMON_MORE_FILE_ACTIONS)).on_click(
                    cx.listener(|v, e: &gpui::ClickEvent, w, cx| {
                        v.open_menu(MenuKind::EditorTools, e.position(), w, cx)
                    }),
                ),
            );

        // Collapsible Find / Replace bar
        let find_bar: Option<Div> =
            (self.file_viewer_ui.find_bar_open && editor.is_some() && show_editor).then(|| {
                let status = if self.file_viewer_ui.find_input.read(cx).text().is_empty() {
                    super::search_nav::Status::Idle
                } else {
                    editor
                        .as_ref()
                        .map_or(super::search_nav::Status::Idle, |ed| {
                            super::search_nav::Status::editor(ed.read(cx))
                        })
                };
                let case_on = self.file_viewer_ui.find_flags.case;
                let replace_open = self.file_viewer_ui.replace_bar_open;
                let can_replace = !is_read_only
                    && matches!(status, super::search_nav::Status::Matches(_, total) if total > 0);

                div()
                    .key_context("GroupNameDialog FileFind")
                    .on_action(
                        cx.listener(|view, _: &super::workflow::FindPrevious, w, cx| {
                            view.step_editor_match(false, w, cx)
                        }),
                    )
                    .on_action(cx.listener(|view, _: &super::workflow::FindNext, w, cx| {
                        view.step_editor_match(true, w, cx)
                    }))
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        if view.file_viewer_ui.find_input.read(cx).is_composing()
                            || view.file_viewer_ui.replace_input.read(cx).is_composing()
                        {
                            return;
                        }
                        if view.file_viewer_ui.replace_bar_open
                            && view
                                .file_viewer_ui
                                .replace_input
                                .focus_handle(cx)
                                .is_focused(window)
                        {
                            let rep = view.file_viewer_ui.replace_input.read(cx).text().to_owned();
                            if let Some(ed) = view.active_editor() {
                                ed.update(cx, |e, cx| {
                                    e.replace_current_match(&rep, window, cx);
                                });
                            }
                        } else {
                            view.step_editor_match(true, window, cx);
                        }
                    }))
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(6.))
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .bg(rgb(theme().editor_chrome_bg))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                text_button(
                                    "toggle-replace-row",
                                    if replace_open { "▾" } else { "▸" },
                                    false,
                                )
                                .h(px(23.))
                                .px(px(5.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.file_viewer_ui.replace_bar_open =
                                            !view.file_viewer_ui.replace_bar_open;
                                        if view.file_viewer_ui.replace_bar_open {
                                            view.file_viewer_ui
                                                .replace_input
                                                .focus_handle(cx)
                                                .focus(window, cx);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .w(px(230.))
                                    .min_w_0()
                                    .child(self.file_viewer_ui.find_input.clone()),
                            )
                            .child(
                                super::search_nav::case_button(case_on).on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.file_viewer_ui.find_flags.case =
                                            !view.file_viewer_ui.find_flags.case;
                                        view.sync_active_editor_find(window, cx);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(self.filter_find_controls(cx))
                            .child(super::search_nav::controls(
                                "file-find-nav",
                                status,
                                |v, forward, w, cx| v.step_editor_match(forward, w, cx),
                                cx,
                            ))
                            .child(div().flex_1())
                            .child(
                                icon_button(
                                    "close-editor-find",
                                    Icon::Close,
                                    tr!(EDITOR_CLOSE_FIND_BAR_ESC),
                                )
                                .size(px(22.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.dismiss_editor_bars(window, cx);
                                    },
                                )),
                            ),
                    )
                    .when(replace_open, |col| {
                        col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .pl(px(28.))
                                .child(
                                    div()
                                        .w(px(230.))
                                        .h(px(24.))
                                        .px(px(6.))
                                        .flex()
                                        .items_center()
                                        .rounded(px(4.))
                                        .bg(rgb(theme().panel))
                                        .border_1()
                                        .border_color(rgb(theme().border))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(self.file_viewer_ui.replace_input.clone()),
                                        ),
                                )
                                .child(
                                    command_button(
                                        "editor-replace-one",
                                        tr!(EDITOR_REPLACE),
                                        false,
                                        can_replace,
                                    )
                                    .h(px(23.))
                                    .text_size(px(11.5))
                                    .when(can_replace, |b| {
                                        b.on_click(cx.listener(|view, _, window, cx| {
                                            let rep = view
                                                .file_viewer_ui
                                                .replace_input
                                                .read(cx)
                                                .text()
                                                .to_owned();
                                            if let Some(ed) = view.active_editor() {
                                                ed.update(cx, |e, cx| {
                                                    e.replace_current_match(&rep, window, cx);
                                                });
                                            }
                                        }))
                                    }),
                                )
                                .child(
                                    command_button(
                                        "editor-replace-all",
                                        tr!(EDITOR_REPLACE_ALL),
                                        false,
                                        can_replace,
                                    )
                                    .h(px(23.))
                                    .text_size(px(11.5))
                                    .when(can_replace, |b| {
                                        b.on_click(cx.listener(|view, _, window, cx| {
                                            let rep = view
                                                .file_viewer_ui
                                                .replace_input
                                                .read(cx)
                                                .text()
                                                .to_owned();
                                            if let Some(ed) = view.active_editor() {
                                                let count = ed.update(cx, |e, cx| {
                                                    e.replace_all_matches(&rep, window, cx)
                                                });
                                                if count > 0 {
                                                    view.notice = Some(tr_format!(
                                                        EditorReplacedOccurrencesZUndo,
                                                        count,
                                                        shortcut = primary_key!()
                                                    ));
                                                    cx.notify();
                                                }
                                            }
                                        }))
                                    }),
                                ),
                        )
                    })
            });

        // Collapsible Go to Line bar
        let goto_bar: Option<Div> =
            (self.file_viewer_ui.goto_bar_open && editor.is_some() && show_editor).then(|| {
                let base = editor.as_ref().map_or(0, |e| e.read(cx).filters.base);
                let max_lines = base + editor.as_ref().map_or(1, |e| e.read(cx).line_count());
                div()
                    .key_context("GroupNameDialog")
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(8.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .bg(rgb(theme().editor_chrome_bg))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        view.submit_editor_goto_line(window, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted))
                            .child(if base == 0 {
                                tr_format!(EditorGoLine1, max_lines)
                            } else {
                                tr_format!(
                                    EditorFilterLineRange,
                                    first = base + 1,
                                    last = max_lines
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .h(px(24.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .bg(rgb(theme().panel))
                            .border_1()
                            .border_color(rgb(theme().link))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.file_viewer_ui.goto_input.clone()),
                            ),
                    )
                    .child(
                        text_button("editor-goto-go", tr!(EDITOR_GO), true)
                            .h(px(23.))
                            .text_size(px(11.5))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.submit_editor_goto_line(window, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        icon_button(
                            "close-editor-goto",
                            Icon::Close,
                            tr!(EDITOR_CLOSE_GO_LINE_ESC),
                        )
                        .size(px(22.))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.dismiss_editor_bars(window, cx);
                        })),
                    )
            });

        let body: AnyElement = if let Some(image) = image_body {
            image
        } else if open.loading && open.content.is_none() {
            empty(tr!(EDITOR_LOADING_FILE_CONTENTS_ACTION)).into_any_element()
        } else if let Some(err) = &open.error
            && !is_dirty
        {
            empty(err.clone()).into_any_element()
        } else if let Some(editor) = editor.clone() {
            if is_markdown && md_mode == MarkdownViewMode::Preview {
                if let Some(preview_entity) = preview {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(preview_entity)
                        .into_any_element()
                } else {
                    empty(tr!(EDITOR_INITIALIZING_MARKDOWN_PREVIEW_ACTION)).into_any_element()
                }
            } else if split {
                let sync = preview
                    .as_ref()
                    .filter(|_| linked)
                    .map(|p| MarkdownPreview::scroll_observer(editor.clone(), p.clone()));
                let source = editor.clone();
                let target = preview.as_ref().filter(|_| !linked).cloned();
                let left_pane = div()
                    .min_h_0()
                    .w(layout.editor_width)
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .on_mouse_up(MouseButton::Left, move |event, _, cx| {
                        if let Some(preview) = &target
                            && let Some(byte) = source.read(cx).clicked_text_byte(event.position)
                        {
                            preview.update(cx, |preview, cx| preview.reveal_source(byte, cx));
                        }
                    })
                    .child(editor);

                let limits = panes::Range::pixels(
                    *layout.editor_limits.start(),
                    *layout.editor_limits.end(),
                );
                let splitter = panes::bound(
                    "markdown-split-divider",
                    tr!(ACTION_MARKDOWN_SPLIT_PREVIEW),
                    panes::Edge::Right,
                    move || Some((layout.editor_width, limits)),
                    self.file_viewer_ui.markdown_editor_width.map(panes::pixels),
                    |v, value, _| {
                        v.file_viewer_ui.markdown_editor_width = value.map(|n| px(f32::from(n)))
                    },
                    cx,
                );

                let right_pane: AnyElement = if let Some(preview_entity) = preview {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .child(preview_entity)
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .child(empty(tr!(EDITOR_INITIALIZING_MARKDOWN_PREVIEW_ACTION)))
                        .into_any_element()
                };

                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .child(left_pane)
                    .child(splitter)
                    .child(right_pane)
                    .children(sync)
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(editor)
                    .into_any_element()
            }
        } else {
            match &open.content {
                Some(ProjectFileContent::Directory) => workspace_empty(
                    Icon::Folder,
                    tr!(EDITOR_DIRECTORY_SELECTED),
                    path.display().to_string(),
                )
                .when_some(abs_path.clone(), |d, full| {
                    d.child(
                        text_button(
                            "reveal-project-directory",
                            if cfg!(target_os = "macos") {
                                tr!(COMMON_REVEAL_FINDER)
                            } else {
                                tr!(EDITOR_REVEAL_FILE_MANAGER)
                            },
                            false,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Err(e) = reveal_in_file_manager(&full, cx) {
                                v.notice = Some(e);
                                cx.notify();
                            }
                        })),
                    )
                })
                .into_any_element(),
                Some(ProjectFileContent::Binary { total_bytes }) => {
                    let abs_open_btn = abs_open.clone();
                    let abs_reveal_btn = abs_path.clone();
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .p(px(24.))
                        .child(file_type_icon(&path))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme().text))
                                .child(
                                    path.file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(tr!(EDITOR_BINARY_FILE))
                                        .to_owned(),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme().subtle))
                                .child(tr_format!(
                                    EditorBinaryFileTextEditingUnavailable,
                                    value = format_bytes(*total_bytes)
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .when_some(abs_open_btn, |row, full| {
                                    row.child(
                                        text_button(
                                            "open-binary-default",
                                            tr!(EDITOR_OPEN_DEFAULT_APP),
                                            true,
                                        )
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Err(err) = open_with_default_app(&full, cx) {
                                                    view.notice = Some(err);
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .when_some(abs_reveal_btn, |row, full| {
                                    row.child(
                                        text_button(
                                            "reveal-binary-finder",
                                            tr!(COMMON_REVEAL_FILE_MANAGER),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Err(err) = reveal_in_file_manager(&full, cx)
                                                {
                                                    view.notice = Some(err);
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .into_any_element()
                }
                _ => empty(tr!(EDITOR_INITIALIZING_EDITOR_ACTION)).into_any_element(),
            }
        };

        // Rebased-inspired bottom editor status bar
        let body = if let Some(ed) = editor.as_ref().filter(|_| show_editor) {
            self.with_filter_panels(body, ed, filter_width, filter_range, cx)
        } else {
            body
        };
        let page_error = editor
            .as_ref()
            .and_then(|e| e.read(cx).page_error().map(str::to_owned));
        let find_error = editor
            .as_ref()
            .filter(|_| find_bar.is_some())
            .and_then(|e| e.read(cx).find_error.clone())
            .or(page_error);
        let status_bar: Option<Div> = show_editor.then_some(editor).flatten().map(|ed_entity| {
            let ed = ed_entity.read(cx);
            let lang_label = ed.language_label();
            let (ln, col) = ed.cursor_line_col();
            let ln = ln + ed.filters.base;
            let sel_len = ed.selection_size();
            let eol_label = if ed.uses_crlf() { "CRLF" } else { "LF" };
            let indent_label = format!("{} spaces", ed.indent_spaces());
            let wrap_on = ed.soft_wrap();
            let bm_count = ed.bookmark_count();
            let total_bytes = match &open.content {
                Some(ProjectFileContent::Text { total_bytes, .. }) => Some(*total_bytes),
                _ => None,
            };
            let rel_display = path.display().to_string();

            div()
                .h(px(24.))
                .px(px(10.))
                .gap(px(10.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .bg(rgb(theme().editor_chrome_bg))
                .border_t_1()
                .border_color(rgb(theme().border))
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
                .child(elide(rel_display).flex_1().min_w_0())
                .when(bm_count > 0, |bar| {
                    bar.child(
                        div()
                            .id("editor-status-bookmarks")
                            .px(px(5.))
                            .rounded(px(3.))
                            .text_color(rgb(theme().editor_bookmark_color))
                            .button_feedback()
                            .child(format!("★ {bm_count}"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(ed) = view.active_editor() {
                                    ed.update(cx, |e, cx| e.jump_next_bookmark(window, cx));
                                }
                            })),
                    )
                })
                .when_some(sel_len, |bar, sel_len| {
                    bar.child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme().muted))
                            .child(tr_format!(EditorSelected, sel_len)),
                    )
                })
                .child(
                    div()
                        .id("editor-status-ln-col")
                        .flex_shrink_0()
                        .px(px(5.))
                        .rounded(px(3.))
                        .text_color(rgb(theme().muted))
                        .button_feedback()
                        .child(ed.location_label(ln, col))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_editor_goto_bar(window, cx);
                        })),
                )
                .child(div().flex_shrink_0().child(eol_label))
                .child(div().flex_shrink_0().child("UTF-8"))
                .child(div().flex_shrink_0().child(indent_label))
                .child(
                    div()
                        .id("editor-status-wrap")
                        .flex_shrink_0()
                        .px(px(5.))
                        .rounded(px(3.))
                        .text_color(rgb(if wrap_on {
                            theme().link
                        } else {
                            theme().subtle
                        }))
                        .selectable_button_feedback(wrap_on)
                        .child(if wrap_on {
                            tr!(EDITOR_WRAP)
                        } else {
                            tr!(EDITOR_WRAP_OFF)
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(ed) = view.active_editor() {
                                let next = !ed.read(cx).soft_wrap();
                                ed.update(cx, |e, cx| {
                                    e.set_soft_wrap(next, cx);
                                });
                                view.record_editor_default_soft_wrap(next);
                                cx.notify();
                            }
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(theme().muted))
                        .child(lang_label),
                )
                .when_some(total_bytes, |bar, bytes| {
                    bar.child(div().flex_shrink_0().child(format_bytes(bytes)))
                })
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(page_heading)
            .child(header)
            .children(find_bar)
            .when_some(find_error, |bar, error| {
                bar.child(
                    elide(error.replace('\n', " "))
                        .px(px(10.))
                        .text_color(rgb(theme().error)),
                )
            })
            .children(goto_bar)
            .child(body)
            .children(status_bar)
    }

    pub(super) fn editor_tools(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use super::overlay::menu_item;
        let (Some(path), Some(repo)) = (
            self.workspace.active_project_file.clone(),
            self.active_worktree(),
        ) else {
            return vec![];
        };
        let mut items = Vec::new();
        if let Some(ed) = self
            .active_editor()
            .filter(|_| !self.file_viewer_ui.previews_svg(&path))
        {
            let p = path.clone();
            let blame_on = ed.read(cx).show_inline_blame();
            let label = if blame_on {
                tr!(EDITOR_HIDE_INLINE_BLAME)
            } else {
                tr!(EDITOR_SHOW_INLINE_BLAME)
            };
            items.push(self.git_menu_item(
                "editor-blame",
                label,
                "",
                move |view| blame_on || view.active_git_ready(),
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    v.toggle_inline_blame_for_path(&p, cx);
                },
            ));
        }
        let abs = repo.root.join(&path);
        items.push(menu_item(
            "editor-reveal",
            if cfg!(target_os = "macos") {
                tr!(COMMON_REVEAL_FINDER)
            } else {
                tr!(EDITOR_REVEAL_FILE_MANAGER)
            },
            None,
            cx,
            move |v, _, w, cx| {
                v.close_overlay(w, cx);
                if let Err(e) = reveal_in_file_manager(&abs, cx) {
                    v.notice = Some(e);
                    cx.notify();
                }
            },
        ));
        items.push(menu_item(
            "editor-reload",
            tr!(EDITOR_RELOAD_DISK_ACTION),
            None,
            cx,
            move |v, _, w, cx| {
                v.close_overlay(w, cx);
                v.request_reload_project_file(path.clone(), w, cx);
            },
        ));
        items
    }
    /// Context menu when right-clicking the line-number / git-marker gutter in the code editor.
    pub(super) fn editor_gutter_menu_items(
        &self,
        path: &Path,
        line_idx: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() else {
            return Vec::new();
        };
        let ed = editor.read(cx);
        let blame_on = ed.show_inline_blame();
        let has_bookmark = ed.has_bookmark(line_idx);
        let bookmark_count = ed.bookmark_count();
        let soft_wrap = ed.soft_wrap();
        let show_lines = ed.show_line_numbers();
        let show_markers = ed.show_git_markers();
        let hunk = ed.gutter_diff().hunk_for_line(line_idx).cloned();
        let is_read_only = ed.is_read_only();

        let line_1based = line_idx + 1;
        let line_ref = format!("{}:{line_1based}", path.display());
        let p_blame = path.to_path_buf();
        let p_bm = path.to_path_buf();
        let p_bm_next = path.to_path_buf();
        let p_wrap = path.to_path_buf();
        let p_lines = path.to_path_buf();
        let p_markers = path.to_path_buf();

        let mut items = vec![
            if !blame_on && !self.active_git_ready() {
                super::commands::disabled_item(
                    "gutter-blame",
                    tr!(EDITOR_ANNOTATE_GIT_BLAME_EDITOR).into(),
                    "",
                    false,
                )
            } else {
                super::overlay::marked_menu_item(
                    "gutter-blame",
                    tr!(EDITOR_ANNOTATE_GIT_BLAME_EDITOR),
                    blame_on,
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        view.toggle_inline_blame_for_path(&p_blame, cx);
                    },
                )
            },
            menu_item(
                "gutter-bookmark",
                if has_bookmark {
                    tr!(EDITOR_REMOVE_BOOKMARK_F3)
                } else {
                    tr!(EDITOR_ADD_BOOKMARK_F3)
                },
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Some(ed) = view.file_viewer_ui.editors.get(&p_bm).cloned() {
                        ed.update(cx, |e, cx| {
                            e.toggle_bookmark(line_idx, cx);
                        });
                        cx.notify();
                    }
                },
            ),
        ];

        if bookmark_count > 0 {
            items.push(menu_item(
                "gutter-next-bookmark",
                tr!(EDITOR_NEXT_BOOKMARK),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Some(ed) = view.file_viewer_ui.editors.get(&p_bm_next).cloned() {
                        ed.update(cx, |e, cx| e.jump_next_bookmark(window, cx));
                    }
                },
            ));
        }

        items.push(menu_item(
            "gutter-copy-ref",
            tr!(EDITOR_COPY_LINE_REFERENCE),
            Some(line_ref.clone()),
            cx,
            move |view, _, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(line_ref.clone()));
                view.notice = Some(tr_format!(EditorCopied, line_ref));
                view.close_overlay(window, cx);
            },
        ));

        items.push(menu_rule());
        items.push(super::overlay::marked_menu_item(
            "gutter-soft-wrap",
            tr!(EDITOR_SOFT_WRAP_EDITOR),
            soft_wrap,
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !soft_wrap;
                if let Some(ed) = view.file_viewer_ui.editors.get(&p_wrap).cloned() {
                    ed.update(cx, |e, cx| e.set_soft_wrap(next, cx));
                    view.record_editor_default_soft_wrap(next);
                    cx.notify();
                }
            },
        ));
        items.push(super::overlay::marked_menu_item(
            "gutter-show-lines",
            tr!(EDITOR_SHOW_LINE_NUMBERS_EDITOR),
            show_lines,
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !show_lines;
                if let Some(ed) = view.file_viewer_ui.editors.get(&p_lines).cloned() {
                    ed.update(cx, |e, cx| e.set_show_line_numbers(next, cx));
                    view.record_editor_default_line_numbers(next);
                    cx.notify();
                }
            },
        ));
        items.push(super::overlay::marked_menu_item(
            "gutter-show-markers",
            tr!(EDITOR_SHOW_GIT_GUTTER_MARKERS_EDITOR),
            show_markers,
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !show_markers;
                if let Some(ed) = view.file_viewer_ui.editors.get(&p_markers).cloned() {
                    ed.update(cx, |e, cx| e.set_show_git_markers(next, cx));
                    view.record_editor_default_git_markers(next);
                    cx.notify();
                }
            },
        ));

        if let Some(hunk) = hunk {
            let p_diff = path.to_path_buf();
            let p_rb = path.to_path_buf();
            let hunk_rb = hunk.clone();
            items.push(menu_rule());
            items.push(menu_item(
                "gutter-show-diff",
                tr!(EDITOR_SHOW_LINE_DIFF),
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_confirmation(
                        Dialog::GutterHunkPreview(GutterHunkPreviewDialog {
                            path: p_diff.clone(),
                            hunk: hunk.clone(),
                        }),
                        window,
                        cx,
                    );
                },
            ));
            if !is_read_only {
                items.push(menu_item(
                    "gutter-rollback-hunk",
                    tr!(EDITOR_ROLLBACK_CHANGE),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        view.rollback_gutter_hunk(&p_rb, &hunk_rb, window, cx);
                    },
                ));
            }
        }

        items
    }

    /// Context menu when clicking a commit row in the inline Git Blame gutter.
    pub(super) fn editor_blame_commit_menu_items(
        &self,
        oid: &str,
        path: &Path,
        line_idx: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let short_hash: String = oid.chars().take(8).collect();
        let oid_locate = oid.to_owned();
        let oid_copy = oid.to_owned();
        let p_hist = path.to_path_buf();
        let line_ref = format!("{}:{}", path.display(), line_idx + 1);
        vec![
            self.active_git_menu_item(
                "blame-locate-log",
                tr!(EDITOR_LOCATE_COMMIT_LOG),
                Some(short_hash),
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch(Action::ActivateProjectFile(None), cx);
                    view.jump_to_commit_oid(&oid_locate, cx);
                },
            ),
            menu_item(
                "blame-copy-oid",
                tr!(EDITOR_COPY_COMMIT_HASH),
                None,
                cx,
                move |view, _, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(oid_copy.clone()));
                    view.notice = Some(format!(
                        "{} {}",
                        tr!(EDITOR_COPIED_COMMIT_HASH),
                        &oid_copy[..oid_copy.len().min(8)]
                    ));
                    view.close_overlay(window, cx);
                },
            ),
            self.active_git_menu_item(
                "blame-file-history",
                tr!(EDITOR_SHOW_FILE_HISTORY),
                Some(line_ref),
                cx,
                move |view, _, window, cx| {
                    view.open_file_inspect_dialog_mode(
                        "HEAD".to_owned(),
                        p_hist.clone(),
                        false,
                        window,
                        cx,
                    );
                },
            ),
        ]
    }

    pub(super) fn gutter_hunk_preview_dialog(
        &self,
        dialog: &GutterHunkPreviewDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let kind_label = match dialog.hunk.kind {
            GutterDiffKind::Added => tr!(EDITOR_ADDED_LINES),
            GutterDiffKind::Modified => tr!(EDITOR_MODIFIED_LINES),
            GutterDiffKind::DeletedAbove => tr!(EDITOR_DELETED_LINES_ABOVE),
        };
        let range_label = if dialog.hunk.new_count <= 1 {
            format!("Line {}", dialog.hunk.new_start + 1)
        } else {
            format!(
                "Lines {}-{}",
                dialog.hunk.new_start + 1,
                dialog.hunk.new_start + dialog.hunk.new_count
            )
        };
        let old_code = dialog.hunk.old_lines.join("\n");
        let has_old = !dialog.hunk.old_lines.is_empty();
        let is_read_only = self
            .file_viewer_ui
            .editors
            .get(&dialog.path)
            .is_some_and(|e| e.read(cx).is_read_only());
        let path_rb = dialog.path.clone();
        let hunk_rb = dialog.hunk.clone();
        const MAX_PREVIEW_LINES: usize = 200;
        let old_omitted = dialog
            .hunk
            .old_lines
            .len()
            .saturating_sub(MAX_PREVIEW_LINES);
        let new_omitted = dialog
            .hunk
            .new_lines
            .len()
            .saturating_sub(MAX_PREVIEW_LINES);

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(COMMON_LINE_CHANGE_DIFF)))
            .child(review_detail(
                tr!(EDITOR_LOCATION),
                format!("{} · {range_label} · {kind_label}", dialog.path.display()),
            ))
            .child(
                div()
                    .id("gutter-hunk-diff-body")
                    .max_h(px(340.))
                    .overflow_y_scroll()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .py(px(4.))
                    .font_family(super::history::code_font())
                    .text_size(px(githalo::code_style::font_size_px()))
                    .children(
                        dialog
                            .hunk
                            .old_lines
                            .iter()
                            .take(MAX_PREVIEW_LINES)
                            .enumerate()
                            .map(|(i, line)| {
                                div()
                                    .id(("hunk-old", i))
                                    .px(px(8.))
                                    .py(px(1.))
                                    .bg(rgb(theme().diff_removed_bg))
                                    .text_color(rgb(theme().diff_removed_fg))
                                    .whitespace_nowrap()
                                    .child(format!("- {line}"))
                            }),
                    )
                    .when(old_omitted > 0, |body| {
                        body.child(
                            div()
                                .px(px(8.))
                                .py(px(2.))
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr_format!(EditorMoreRemovedLinesOmitted, old_omitted)),
                        )
                    })
                    .children(
                        dialog
                            .hunk
                            .new_lines
                            .iter()
                            .take(MAX_PREVIEW_LINES)
                            .enumerate()
                            .map(|(i, line)| {
                                div()
                                    .id(("hunk-new", i))
                                    .px(px(8.))
                                    .py(px(1.))
                                    .bg(rgb(theme().diff_added_bg))
                                    .text_color(rgb(theme().diff_added_fg))
                                    .whitespace_nowrap()
                                    .child(format!("+ {line}"))
                            }),
                    )
                    .when(new_omitted > 0, |body| {
                        body.child(
                            div()
                                .px(px(8.))
                                .py(px(2.))
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr_format!(EditorMoreAddedLinesOmitted, new_omitted)),
                        )
                    })
                    .keyboard_scroll(),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .when(has_old, |row| {
                        row.child(
                            text_button("copy-hunk-old", tr!(EDITOR_COPY_OLD_CODE), false)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        old_code.clone(),
                                    ));
                                    view.notice = Some(tr!(EDITOR_COPIED_OLD_LINES).to_owned());
                                    view.close_overlay(window, cx);
                                })),
                        )
                    })
                    .child(
                        text_button("close-hunk-preview", tr!(COMMON_CLOSE), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .when(!is_read_only, |row| {
                        row.child(
                            danger_button("confirm-hunk-rollback", tr!(EDITOR_ROLLBACK_HUNK), true)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.rollback_gutter_hunk(&path_rb, &hunk_rb, window, cx);
                                })),
                        )
                    }),
            )
    }

    fn open_project_entry(
        &mut self,
        target: &ProjectEntryMenuTarget,
        blame: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        let open =
            move |view: &mut Self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>| {
                if blame && githalo::project_files::is_svg(&path) {
                    view.file_viewer_ui.svg_sources.insert(path.clone());
                }
                view.open_project_file_tab(path.clone(), true, window, cx);
                if blame {
                    view.enable_inline_blame_for_path(&path, cx);
                }
            };
        match target {
            ProjectEntryMenuTarget::File(path) => open(self, path.clone(), window, cx),
            ProjectEntryMenuTarget::SearchFile { path, results } => {
                if let Some(rows) = results.upgrade() {
                    self.with_search_path(&rows, path, window, cx, open);
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_selected_project_file_log(&mut self, cx: &mut Context<Self>) {
        if self.workspace.panel != Panel::ProjectFiles
            || self.overlay.is_some()
            || !self.project_single_selection()
        {
            return;
        }
        let path = if self.file_search_ui.active() {
            self.selected_search_hit(cx).map(|(_, hit)| hit.path)
        } else {
            self.file_viewer_ui
                .selected_tree_path
                .as_ref()
                .filter(|path| {
                    self.workspace
                        .tree
                        .iter()
                        .any(|entry| !entry.is_dir && &entry.path == *path)
                })
                .cloned()
        };
        if let Some(path) = path {
            self.open_file_log(path, cx);
        }
    }

    /// Context menu for files and folders in the Project Files sidebar.
    pub(super) fn project_entry_menu_items(
        &self,
        target: &ProjectEntryMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(repo) = self.active_worktree().cloned() else {
            return Vec::new();
        };
        let mut items = Vec::new();
        match target {
            ProjectEntryMenuTarget::Multiple(batch) => return self.project_batch_menu(batch, cx),
            ProjectEntryMenuTarget::File(path)
            | ProjectEntryMenuTarget::SearchFile { path, .. } => {
                let open = target.clone();
                let log_path = path.clone();
                let search = match target {
                    ProjectEntryMenuTarget::SearchFile { results, .. } => Some(results.clone()),
                    _ => None,
                };
                let log_repo = repo.clone();
                let p_hist = path.clone();
                let blame = target.clone();
                let p_new_file = path.parent().map(Path::to_path_buf).unwrap_or_default();
                let p_new_dir = p_new_file.clone();
                let p_rename = path.clone();
                let p_delete = path.clone();
                let rel_str = path.to_string_lossy().into_owned();
                let abs_path = repo.root.join(path);
                let abs_str = githalo::platform::path_text(&abs_path);
                let abs_reveal = abs_path.clone();
                let abs_default = abs_path;

                items.push(menu_item(
                    "pf-open",
                    tr!(EDITOR_OPEN_EDITOR),
                    None,
                    cx,
                    move |view, _, window, cx| view.open_project_entry(&open, false, window, cx),
                ));
                if let ProjectEntryMenuTarget::SearchFile { results, .. } = target {
                    let results = results.clone();
                    let path = path.clone();
                    items.push(menu_item(
                        "pf-reveal-in-tree",
                        tr!(FILE_SEARCH_REVEAL),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if let Some(rows) = results.upgrade() {
                                view.reveal_search_hit(&rows, &path, window, cx);
                            }
                        },
                    ));
                }
                items.push(menu_rule());
                items.push(self.git_menu_item(
                    "pf-log",
                    tr!(WORKFLOW_HISTORY),
                    FILE_LOG_SHORTCUT,
                    Self::active_git_ready,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if view.active_worktree() == Some(&log_repo)
                            && search.as_ref().is_none_or(|rows| {
                                rows.upgrade()
                                    .is_some_and(|rows| view.accepts_file_row(&rows))
                            })
                        {
                            view.open_file_log(log_path.clone(), cx);
                        }
                    },
                ));
                items.push(self.active_git_menu_item(
                    "pf-history",
                    tr!(EDITOR_SHOW_FILE_HISTORY_EDITOR),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_file_inspect_dialog_mode(
                            "HEAD".to_owned(),
                            p_hist.clone(),
                            false,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(self.active_git_menu_item(
                    "pf-blame",
                    tr!(EDITOR_ANNOTATE_GIT_BLAME_DETAIL),
                    None,
                    cx,
                    move |view, _, window, cx| view.open_project_entry(&blame, true, window, cx),
                ));
                self.append_local_file_items(&mut items, &repo, target, cx);
                self.append_lfs_items(&mut items, Some(path), cx);
                if let Some(head_oid) = self
                    .active_branch_snapshot()
                    .and_then(|s| s.head_oid().map(ToOwned::to_owned))
                {
                    let diff_repo = repo.clone();
                    let diff_path = path.clone();
                    items.push(self.active_git_menu_item(
                        "pf-diff-head",
                        tr!(EDITOR_SHOW_DIFF_HEAD),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_local_compare_tab(
                                diff_repo.clone(),
                                vec![head_oid.clone()],
                                ChangedFile {
                                    path: diff_path.clone(),
                                    status: "M".to_owned(),
                                    previous_path: None,
                                },
                                false,
                                None,
                                cx,
                            );
                        },
                    ));
                }
                items.push(menu_rule());
                items.push(menu_item(
                    "pf-new-file-sibling",
                    tr!(COMMON_NEW_FILE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewFile,
                            p_new_file.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-new-dir-sibling",
                    tr!(COMMON_NEW_FOLDER_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewDir,
                            p_new_dir.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-rename",
                    tr!(COMMON_RENAME_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::Rename,
                            p_rename.parent().map(Path::to_path_buf).unwrap_or_default(),
                            Some(p_rename.clone()),
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-delete",
                    tr!(EDITOR_DELETE_FILE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_delete_project_entry_dialog(
                            Rc::from([p_delete.clone()]),
                            false,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pf-copy-rel",
                    tr!(COMMON_COPY_RELATIVE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(rel_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pf-copy-abs",
                    tr!(COMMON_COPY_ABSOLUTE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pf-reveal",
                    if cfg!(target_os = "macos") {
                        tr!(COMMON_REVEAL_FINDER)
                    } else {
                        tr!(COMMON_REVEAL_FILE_MANAGER)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_reveal, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
                items.push(menu_item(
                    "pf-open-default",
                    tr!(EDITOR_OPEN_DEFAULT_APP_EDITOR),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = open_with_default_app(&abs_default, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
            ProjectEntryMenuTarget::Dir(dir_path) => {
                self.submodule_menu(dir_path, &mut items, cx);
                let p_new_file = dir_path.clone();
                let p_new_dir = dir_path.clone();
                let p_rename = dir_path.clone();
                let p_delete = dir_path.clone();
                let rel_str = dir_path.to_string_lossy().into_owned();
                let abs_path = repo.root.join(dir_path);
                let abs_str = githalo::platform::path_text(&abs_path);
                let abs_reveal = abs_path;

                items.push(menu_item(
                    "pd-new-file",
                    tr!(EDITOR_NEW_FILE_HERE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewFile,
                            p_new_file.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pd-new-dir",
                    tr!(EDITOR_NEW_FOLDER_HERE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewDir,
                            p_new_dir.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pd-rename",
                    tr!(EDITOR_RENAME_FOLDER_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::Rename,
                            p_rename.parent().map(Path::to_path_buf).unwrap_or_default(),
                            Some(p_rename.clone()),
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pd-delete",
                    tr!(EDITOR_DELETE_FOLDER_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_delete_project_entry_dialog(
                            Rc::from([p_delete.clone()]),
                            true,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pd-copy-rel",
                    tr!(COMMON_COPY_RELATIVE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(rel_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pd-copy-abs",
                    tr!(COMMON_COPY_ABSOLUTE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pd-reveal",
                    if cfg!(target_os = "macos") {
                        tr!(COMMON_REVEAL_FINDER)
                    } else {
                        tr!(COMMON_REVEAL_FILE_MANAGER)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_reveal, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
            ProjectEntryMenuTarget::Root => {
                let abs_root = repo.root;
                let abs_str = githalo::platform::path_text(&abs_root);
                items.push(menu_item(
                    "pr-new-file",
                    tr!(COMMON_NEW_FILE_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewFile,
                            PathBuf::new(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pr-new-dir",
                    tr!(COMMON_NEW_FOLDER_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewDir,
                            PathBuf::new(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pr-copy-root",
                    tr!(COMMON_COPY_REPOSITORY_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pr-reveal-root",
                    if cfg!(target_os = "macos") {
                        tr!(EDITOR_REVEAL_REPOSITORY_FINDER)
                    } else {
                        tr!(EDITOR_REVEAL_FILE_MANAGER_EDITOR)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_root, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
        }
        items
    }

    pub(super) fn open_project_entry_form(
        &mut self,
        kind: ProjectEntryFormKind,
        base_dir: PathBuf,
        original_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = original_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let placeholder = match kind {
            ProjectEntryFormKind::NewFile => msg::EDITOR_NEW_FILE_NAME_E_G_SRC_FOO_RS,
            ProjectEntryFormKind::NewDir => msg::EDITOR_NEW_FOLDER_NAME,
            ProjectEntryFormKind::Rename => msg::EDITOR_NEW_NAME,
        };
        let input = cx.new(|cx| TextField::new(placeholder, initial, true, cx));
        self.open_confirmation(
            Dialog::ProjectEntryName(ProjectEntryForm {
                kind,
                base_dir,
                original_path,
                input: input.clone(),
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn project_entry_form_dialog(
        &self,
        form: &ProjectEntryForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let title = match form.kind {
            ProjectEntryFormKind::NewFile => tr!(EDITOR_NEW_FILE),
            ProjectEntryFormKind::NewDir => tr!(EDITOR_NEW_FOLDER),
            ProjectEntryFormKind::Rename => tr!(EDITOR_RENAME),
        };
        let confirm_label = match form.kind {
            ProjectEntryFormKind::NewFile => tr!(EDITOR_CREATE_OPEN),
            ProjectEntryFormKind::NewDir => tr!(EDITOR_CREATE_FOLDER),
            ProjectEntryFormKind::Rename => tr!(EDITOR_RENAME_EDITOR),
        };
        let location = if form.base_dir.as_os_str().is_empty() {
            tr!(EDITOR_REPOSITORY_ROOT).to_owned()
        } else {
            form.base_dir.display().to_string()
        };
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                view.submit_project_entry_form(window, cx);
            }))
            .child(dialog_heading(title))
            .child(review_detail(tr!(EDITOR_DIRECTORY), location))
            .child(form.input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-project-entry",
                confirm_label,
                true,
                Self::submit_project_entry_form,
                cx,
            ))
    }

    fn submit_project_entry_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let Some(Overlay::Dialog(Dialog::ProjectEntryName(form))) = &mut self.overlay else {
            return;
        };
        if form.input.read(cx).is_composing() {
            return;
        }
        let name = form.input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            form.error = Some(tr!(EDITOR_NAME_CANNOT_BE_EMPTY).into());
            cx.notify();
            return;
        }
        let target_path = if form.base_dir.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            form.base_dir.join(&name)
        };
        let action = match form.kind {
            ProjectEntryFormKind::NewFile => Action::CreateProjectFile(target_path),
            ProjectEntryFormKind::NewDir => Action::CreateProjectDir(target_path),
            ProjectEntryFormKind::Rename => {
                let Some(from) = form.original_path.clone() else {
                    return;
                };
                Action::RenameProjectEntry {
                    from,
                    to: target_path,
                }
            }
        };
        self.close_overlay(window, cx);
        self.dispatch(action, cx);
    }

    pub(super) fn open_delete_project_entry_dialog(
        &mut self,
        paths: Rc<[PathBuf]>,
        folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::DeleteProjectEntry(DeleteProjectEntryDialog {
                repo,
                summary: selection::paths_text(&paths, None).into(),
                paths,
                folders,
            }),
            window,
            cx,
        );
    }

    pub(super) fn delete_project_entry_dialog(
        &self,
        dialog: &DeleteProjectEntryDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let paths = dialog.paths.clone();
        let repo = dialog.repo.clone();
        let count = paths.len();
        let title: SharedString = if count > 1 {
            tr_format!(EditorDeleteSelectionTitle, count).into()
        } else if dialog.folders {
            tr!(EDITOR_DELETE_FOLDER).into()
        } else {
            tr!(EDITOR_DELETE_FILE).into()
        };
        let enabled =
            self.active_worktree() == Some(&repo) && self.can_delete_project_paths(&paths, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(title))
            .child(
                div()
                    .id("delete-project-paths")
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .child(review_detail(tr!(EDITOR_PATH), dialog.summary.clone())),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().warning))
                    .child(if count > 1 {
                        tr!(EDITOR_DELETE_SELECTION_WARNING)
                    } else if dialog.folders {
                        tr!(EDITOR_PERMANENTLY_DELETES_FOLDER_ALL_ITS_CONTENTS_DISK)
                    } else {
                        tr!(EDITOR_PERMANENTLY_DELETES_FILE_DISK_COMMITTED_HISTORY_CAN)
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-delete-entry", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-delete-entry", tr!(EDITOR_DELETE), enabled)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                if view.active_worktree() == Some(&repo)
                                    && view.can_delete_project_paths(&paths, cx)
                                {
                                    view.dispatch(Action::DeleteProjectEntries(paths.to_vec()), cx);
                                }
                            })),
                    ),
            )
    }
}
