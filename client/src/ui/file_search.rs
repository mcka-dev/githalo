//! Search is a temporary flat list. Browsing, clearing or opening a result
//! never expands the directory tree. Only the explicit reveal action may do so.
use super::DesktopView;
use super::components::*;
use super::file_icons::file_type_icon;
use super::list_keys::Gesture;
use super::overlay::{marked_menu_item, menu_item, menu_rule};
use super::scrollbar::ListScrollbar;
use githalo::project_files::search::{
    FileFilter, FileGroup, FileGrouping, FileOptions, FileRow, FileSort, SearchMode,
};
use githalo::project_files::search::{FileHit, SearchError, SearchResults};
use githalo::workspace::{Action, FileGitStatus, Panel};
use githalo::{tr, tr_format};
use gpui::{
    AnyElement, Context, Div, Focusable, FontWeight, MouseButton, Role, ScrollStrategy, StyledText,
    Task, UniformListScrollHandle, Window, div, prelude::*, px, rems, rgb,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const MODE_BUTTON_SIZE: f32 = 1.375;
pub(super) const MODE_BUTTONS_WIDTH: f32 = 2. * MODE_BUTTON_SIZE;

#[derive(Default)]
pub(super) struct SearchUi {
    options: FileOptions,
    query: String,
    timer: Option<Task<()>>,
    reset_scroll: bool,
    scrollbar: ListScrollbar,
    scroll: UniformListScrollHandle,
    reveal: Option<PathBuf>,
}

impl SearchUi {
    pub(super) fn active(&self) -> bool {
        self.options.indexed(&self.query)
    }
}

impl DesktopView {
    pub(super) fn file_search_input(&self, cx: &mut Context<Self>) -> Div {
        let mut buttons = div()
            .absolute()
            .right(px(4.))
            .top_0()
            .bottom_0()
            .flex()
            .items_center();
        for (id, symbol, mode, label, hint) in [
            (
                "files-wildcard",
                "*?",
                SearchMode::Wildcard,
                tr!(FILE_SEARCH_WILDCARD),
                tr!(FILE_SEARCH_WILDCARD_HINT),
            ),
            (
                "files-regex",
                ".*",
                SearchMode::Regex,
                tr!(FILE_SEARCH_REGEX),
                tr!(FILE_SEARCH_REGEX_HINT),
            ),
        ] {
            let active = self.file_options.mode == mode;
            let button = div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(active)
                .tab_index(0)
                .size(rems(MODE_BUTTON_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .text_size(rems(0.85))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme().muted))
                .when(active, |b| {
                    b.bg(rgb(theme().active))
                        .text_color(rgb(theme().brand_text))
                })
                .selectable_button_feedback(active)
                .focus_visible(|s| s.border_1().border_color(rgb(theme().link)))
                .block_mouse_except_scroll()
                .tooltip(tooltip(format!("{label}\n{hint}")))
                .child(symbol)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.file_options.mode = if view.file_options.mode == mode {
                        SearchMode::Quick
                    } else {
                        mode
                    };
                    view.sync_file_search(cx);
                    view.file_viewer_ui
                        .tree_filter
                        .focus_handle(cx)
                        .focus(window, cx);
                    cx.notify();
                }));
            #[cfg(all(test, windows))]
            let button = super::repo_tabs::native_test::track(button);
            buttons = buttons.child(button);
        }
        div()
            .relative()
            .w_full()
            .child(self.file_viewer_ui.tree_filter.clone())
            .when(self.file_pattern_error().is_some(), |field| {
                field.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(theme().error)),
                )
            })
            .child(buttons)
    }

    fn file_pattern_error(&self) -> Option<&str> {
        match self.workspace.file_search.error() {
            Some(SearchError::InvalidPattern(error)) if self.file_search_ui.timer.is_none() => {
                Some(error)
            }
            _ => None,
        }
    }

    pub(super) fn file_tree_options(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let options = self.file_options;
        let item =
            |id: &'static str, label: &'static str, next: FileOptions, cx: &mut Context<Self>| {
                marked_menu_item(id, label, options == next, None, cx, move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    v.file_options = next;
                    v.sync_file_search(cx);
                    cx.notify();
                })
            };
        let mut menu = Vec::with_capacity(13);
        for (id, label, filter) in [
            ("files-all", tr!(FILE_TREE_ALL), FileFilter::All),
            (
                "files-changed",
                tr!(COMMON_CHANGED_FILES),
                FileFilter::Changed,
            ),
            ("files-ignored", tr!(FILE_TREE_IGNORED), FileFilter::Ignored),
        ] {
            menu.push(item(id, label, FileOptions { filter, ..options }, cx));
        }
        menu.push(menu_rule());
        for (id, label, sort) in [
            ("files-default", tr!(FILE_TREE_DEFAULT), FileSort::Default),
            ("files-path", tr!(FILE_TREE_PATH), FileSort::Path),
            ("files-name", tr!(FILE_TREE_NAME), FileSort::Name),
        ] {
            menu.push(item(id, label, FileOptions { sort, ..options }, cx));
        }
        menu.push(menu_rule());
        for (id, label, group) in [
            (
                "files-no-group",
                tr!(FILE_TREE_UNGROUPED),
                FileGrouping::None,
            ),
            (
                "files-group-state",
                tr!(FILE_TREE_STATE),
                FileGrouping::State,
            ),
            (
                "files-group-ext",
                tr!(FILE_TREE_EXTENSION),
                FileGrouping::Extension,
            ),
        ] {
            menu.push(item(id, label, FileOptions { group, ..options }, cx));
        }
        menu.push(menu_rule());
        menu.push(menu_item(
            "files-reset",
            tr!(FILE_TREE_RESET),
            None,
            cx,
            |v, _, w, cx| {
                v.close_overlay(w, cx);
                v.reset_file_view(w, cx);
                cx.notify();
            },
        ));
        menu
    }

    fn reset_file_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_options = FileOptions::default();
        self.file_viewer_ui
            .tree_filter
            .update(cx, |f, cx| f.clear(window, cx));
        self.sync_file_search(cx);
    }

    pub(super) fn sync_file_search(&mut self, cx: &mut Context<Self>) {
        if self.workspace.panel != Panel::ProjectFiles || self.workspace.active_target().is_none() {
            if self.file_search_ui.active() || self.file_search_ui.reveal.is_some() {
                self.file_search_ui = Default::default();
            }
            return;
        }
        let ui = &mut self.file_search_ui;
        if !self.workspace.tree_loading
            && let Some(path) = ui.reveal.take()
            && self.file_viewer_ui.selected_tree_path.as_ref() == Some(&path)
        {
            if let Some(row) = self.workspace.tree.iter().position(|e| e.path == path) {
                self.project_scroll
                    .scroll_to_item(row, ScrollStrategy::Center);
            } else {
                self.notice = Some(tr!(FILE_SEARCH_GONE).into());
            }
        }
        let query = self.file_viewer_ui.tree_filter.read(cx).text().trim();
        // A mode alone does not replace the tree or reset its selection.
        let options = if self.file_options.indexed(query) {
            self.file_options
        } else {
            FileOptions::default()
        };
        let search = &self.workspace.file_search;
        if query == ui.query
            && options == ui.options
            && (ui.timer.is_some() || (query == search.query() && options == search.options()))
        {
            return;
        }
        self.file_viewer_ui.selection = None;
        if !options.indexed(query) {
            self.file_search_ui = Default::default();
            self.workspace.set_file_search("", false);
            return;
        }
        ui.options = options;
        ui.query = query.to_owned();
        ui.reveal = None;
        self.workspace.file_search.defer_query();
        let delay = if self.workspace.file_search.has_index() {
            25
        } else {
            75
        };
        let timer = cx.background_executor().timer(Duration::from_millis(delay));
        // Replacing the task cancels the timer but keeps a valid index read
        // alive across rapid edits. Never pass typed strings to Git.
        ui.timer = Some(cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |view, cx| {
                let include = view.workspace.file_search.includes_ignored();
                view.apply_file_query(include, cx);
            });
        }));
    }

    fn apply_file_query(&mut self, include: bool, cx: &mut Context<Self>) {
        let ui = &mut self.file_search_ui;
        ui.timer = None;
        ui.reset_scroll |= ui.query != self.workspace.file_search.query();
        ui.reset_scroll |= ui.options != self.workspace.file_search.options();
        self.workspace.set_file_view(&ui.query, include, ui.options);
        cx.notify();
    }

    // Change the viewport only when its new rows are ready. While searching,
    // the previous rows stay at their previous scroll offset.
    pub(super) fn file_search_published(&mut self, previous_cursor: usize) {
        let ui = &mut self.file_search_ui;
        let cursor = self.workspace.file_search.cursor();
        let reset = std::mem::take(&mut ui.reset_scroll);
        if reset {
            ui.scrollbar = ListScrollbar::default();
            ui.scroll = UniformListScrollHandle::new();
        }
        if (cursor != previous_cursor || (reset && cursor > 0))
            && let Some(rows) = self.workspace.file_search.results()
        {
            ui.scroll
                .scroll_to_item(rows.hit_row(cursor), ScrollStrategy::Nearest);
        }
    }

    fn file_results_current(&self) -> bool {
        let state = &self.workspace.file_search;
        self.workspace.panel == Panel::ProjectFiles
            && self.file_search_ui.timer.is_none()
            && state.ready()
            && state.options() == self.file_options
            && state.query() == self.file_search_ui.query
    }

    pub(super) fn accepts_file_row(&self, rows: &Arc<SearchResults>) -> bool {
        self.file_results_current()
            && self
                .workspace
                .file_search
                .results()
                .is_some_and(|active| Arc::ptr_eq(active, rows))
    }

    pub(super) fn move_search_rows(
        &mut self,
        key: &super::list_keys::Move,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_search_selection(key, Gesture::Single, window, cx);
    }

    pub(super) fn move_search_selection(
        &mut self,
        key: &super::list_keys::Move,
        gesture: Gesture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::list_keys::{Move, page};
        if !self.file_results_current() || self.file_viewer_ui.tree_filter.read(cx).is_composing() {
            return;
        }
        if *key == Move::Open {
            if self.project_single_selection() {
                self.open_search_hit(window, cx);
            } else {
                self.open_project_selection(window, cx);
            }
            return;
        }
        let Some(rows) = self.workspace.file_search.results() else {
            return;
        };
        let scroll = &self.file_search_ui.scroll;
        let current = self.workspace.file_search.cursor();
        let pos = (current < rows.len()).then(|| rows.hit_row(current));
        if let Some(i) = key.selectable(pos, rows.row_count(), page(scroll), |i| {
            matches!(rows.row(i), Some(FileRow::Hit(_)))
        }) && let Some(FileRow::Hit(index)) = rows.row(i)
        {
            scroll.scroll_to_item(i, ScrollStrategy::Nearest);
            self.select_project_row(index, gesture, cx);
        }
    }

    pub(super) fn step_file_search(&mut self, down: bool, cx: &mut Context<Self>) {
        if !self.file_results_current() || self.file_viewer_ui.tree_filter.read(cx).is_composing() {
            return;
        }
        let count = self
            .workspace
            .file_search
            .results()
            .map_or(0, |rows| rows.len());
        let ui = &mut self.file_search_ui;
        let old = self.workspace.file_search.cursor();
        let Some(cursor) = super::search_nav::next(Some(old), count, down) else {
            return;
        };
        self.file_viewer_ui.selection = None;
        self.workspace.file_search.select(cursor);
        if let Some(rows) = self.workspace.file_search.results() {
            ui.scroll
                .scroll_to_item(rows.hit_row(cursor), ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    pub(super) fn selected_search_hit(
        &self,
        cx: &gpui::App,
    ) -> Option<(&Arc<SearchResults>, FileHit)> {
        if !self.file_results_current() || self.file_viewer_ui.tree_filter.read(cx).is_composing() {
            return None;
        }
        let rows = self.workspace.file_search.results()?;
        let hit = rows.get(self.workspace.file_search.cursor())?;
        Some((rows, hit))
    }

    pub(super) fn open_search_hit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_single_selection()
            && let Some((rows, hit)) = self.selected_search_hit(cx)
        {
            let rows = Arc::clone(rows);
            self.with_search_path(&rows, &hit.path, window, cx, |view, path, window, cx| {
                view.open_project_file_tab(path, true, window, cx);
            });
        }
    }

    pub(super) fn reveal_search_hit(
        &mut self,
        rows: &Arc<SearchResults>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_search_path(rows, path, window, cx, |view, path, window, cx| {
            view.reveal_project_path(&path, window, cx);
        });
    }

    // Resolve only the chosen result, before showing a loading tab. Resolving
    // the entire index would put filesystem I/O on every search.
    pub(super) fn with_search_path(
        &mut self,
        rows: &Arc<SearchResults>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.with_search_paths(
            rows,
            vec![path.to_owned()],
            window,
            cx,
            move |v, mut paths, w, cx| {
                if let Some(path) = paths.pop() {
                    apply(v, path, w, cx);
                }
            },
        );
    }

    pub(super) fn with_search_paths(
        &mut self,
        rows: &Arc<SearchResults>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        // A popup can outlive its query or worktree. Only act on the row
        // that originally opened it, never the current cursor or editor.
        if !self.accepts_file_row(rows) {
            return;
        }
        #[cfg(windows)]
        {
            let Some(target) = self.active_worktree().cloned() else {
                return;
            };
            let rows = rows.clone();
            cx.spawn_in(window, async move |weak, cx| {
                let root = target.root.clone();
                let paths = cx
                    .background_executor()
                    .spawn(async move {
                        let mut paths = paths;
                        for path in &mut paths {
                            *path = githalo::project_files::disk_spelling(&root, path);
                        }
                        paths
                    })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if view.active_worktree() == Some(&target) && view.accepts_file_row(&rows) {
                            apply(view, paths, window, cx);
                        }
                    });
                });
            })
            .detach();
        }
        #[cfg(not(windows))]
        apply(self, paths, window, cx);
    }

    fn reveal_project_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_file_view(window, cx);
        self.file_viewer_ui.selected_tree_path = Some(path.to_owned());
        let parent = path.parent().map(PathBuf::from).unwrap_or_default();
        self.file_search_ui.reveal = Some(path.to_owned());
        self.focus.focus(window, cx);
        self.dispatch(Action::ExpandProjectDir(parent), cx);
    }

    pub(super) fn file_search_panel(
        &self,
        tree: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let ui = &self.file_search_ui;
        let state = &self.workspace.file_search;
        let include = state.includes_ignored();
        let ready = self.file_results_current();
        let busy = ui.timer.is_some() || state.busy();
        let rows = state.results();
        let count = rows.map_or(0, |r| r.len());
        let limited = rows.is_some_and(|r| r.limited());
        let summary = if state.searching_ignored() {
            tr!(FILE_SEARCH_IGNORED_LOADING).to_owned()
        } else if busy && (count == 0 || !state.has_index()) {
            tr!(FILE_SEARCH_LOADING).to_owned()
        } else if rows.is_some() {
            tr_format!(CommonFiles, count)
        } else {
            String::new()
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .min_w_0()
            .flex_shrink_0()
            .px(px(9.))
            .pb(px(5.))
            .gap(px(5.))
            .text_size(rems(0.69))
            .text_color(rgb(theme().muted))
            .when(ready, |row| {
                row.child(super::search_nav::controls(
                    "project-nav",
                    super::search_nav::Status::at(Some(state.cursor()), count),
                    |view, forward, _, cx| view.step_file_search(forward, cx),
                    cx,
                ))
            })
            .when(!ready, |row| row.child(elide(summary).flex_1()))
            .when(self.file_options.filter != FileFilter::All, |row| {
                row.child(elide(if self.file_options.filter == FileFilter::Changed {
                    tr!(COMMON_CHANGED_FILES)
                } else {
                    tr!(FILE_TREE_IGNORED)
                }))
            })
            .when(self.file_options.filter == FileFilter::All, |row| {
                row.child(
                    div()
                        .id("include-ignored")
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(tr!(FILE_SEARCH_INCLUDE_IGNORED))
                        .aria_selected(include)
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(3.))
                        .px(px(5.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(if include {
                            theme().brand
                        } else {
                            theme().border
                        }))
                        .when(include, |el| {
                            el.bg(rgb(theme().active))
                                .text_color(rgb(theme().brand_text))
                        })
                        .selectable_button_feedback(include)
                        .focus_visible(|s| s.border_color(rgb(theme().link)))
                        .tooltip(tooltip(tr!(FILE_SEARCH_INCLUDE_HINT).into()))
                        .child(icon_sized(
                            if include { Icon::Eye } else { Icon::EyeOff },
                            if include {
                                theme().brand_text
                            } else {
                                theme().muted
                            },
                            12.,
                        ))
                        .child(tr!(FILE_SEARCH_INCLUDE_IGNORED))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.apply_file_query(!include, cx);
                            view.file_viewer_ui
                                .tree_filter
                                .focus_handle(cx)
                                .focus(window, cx);
                        })),
                )
            });
        let mut panel = div().flex().flex_col().flex_1().min_h_0().child(header);
        if let Some(error) = self.file_pattern_error() {
            return panel.child(
                div()
                    .id("files-pattern-error")
                    .px(px(10.))
                    .text_size(rems(0.75))
                    .text_color(rgb(theme().error))
                    .tooltip(tooltip(error.to_owned()))
                    .child(tr!(FILE_SEARCH_INVALID_PATTERN)),
            );
        }
        let warning = if ui.timer.is_some() {
            None
        } else if let Some(error) = state.error() {
            Some(
                if ready && include && self.file_options.filter == FileFilter::All {
                    tr!(FILE_SEARCH_EXTRA_FAILED)
                } else if *error == SearchError::Timeout {
                    tr!(FILE_SEARCH_TIMED_OUT)
                } else {
                    tr!(FILE_SEARCH_FAILED)
                },
            )
        } else if ready && limited {
            Some(tr!(FILE_SEARCH_LIMITED))
        } else {
            None
        };
        if let Some(message) = warning {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .pb(px(4.))
                    .gap(px(5.))
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().warning))
                    .child(div().flex_1().min_w_0().child(message))
                    .when(state.error().is_some(), |row| {
                        row.child(
                            icon_button("retry-file-search", Icon::Reload, tr!(COMMON_RETRY))
                                .size(px(22.))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.dispatch(Action::ReloadProjectTree, cx)
                                })),
                        )
                    }),
            );
        }
        if let Some(rows) = rows.filter(|r| !r.is_empty()) {
            // The matcher already holds the full order as compact IDs.
            // Only materialize the visible range, even when dragging to the end.
            let rows = Arc::clone(rows);
            let weak = cx.weak_entity();
            let list = gpui::uniform_list(
                "file-search-results",
                rows.row_count(),
                move |range, window, cx| {
                    let Some(entity) = weak.upgrade() else {
                        return Vec::new();
                    };
                    let view = entity.read(cx);
                    range
                        .filter_map(|i| match rows.row(i)? {
                            FileRow::Hit(hit) => Some(view.file_result_row(
                                hit,
                                rows.get(hit)?,
                                &rows,
                                &entity,
                                window,
                            )),
                            FileRow::Header(group, count) => {
                                let label = match group {
                                    FileGroup::Modified => tr!(COMMIT_MODIFIED),
                                    FileGroup::Added => tr!(COMMIT_ADDED),
                                    FileGroup::Conflicted => tr!(COMMIT_CONFLICTED),
                                    FileGroup::Untracked => tr!(COMMON_UNTRACKED),
                                    FileGroup::Ignored => tr!(FILE_TREE_IGNORED),
                                    FileGroup::Unchanged => tr!(FILE_TREE_UNCHANGED),
                                    FileGroup::Extension("") => tr!(FILE_TREE_NO_EXTENSION),
                                    FileGroup::Extension(ext) => ext,
                                };
                                Some(
                                    div()
                                        .flex()
                                        .items_center()
                                        .h(rems(2.65))
                                        .px(px(8.))
                                        .bg(rgb(theme().panel))
                                        .text_color(rgb(theme().subtle))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(elide(format!("{label} ({count})")))
                                        .into_any_element(),
                                )
                            }
                        })
                        .collect::<Vec<_>>()
                },
            )
            .track_scroll(&ui.scroll)
            .tab_index(0)
            .key_context("ProjectRows RowList RowOpen ContextMenuTarget")
            .on_action(cx.listener(Self::select_project_rows))
            .on_action(
                cx.listener(|view, _: &super::workflow::FilePopup, window, cx| {
                    if view.overlay.is_none()
                        && let Some((results, _)) = view.selected_search_hit(cx)
                        && view.project_row_selected(view.workspace.file_search.cursor())
                    {
                        let cursor = view.workspace.file_search.cursor();
                        let index = results.hit_row(cursor);
                        view.project_row_menu(
                            cursor,
                            row_menu_anchor(&view.file_search_ui.scroll, index),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .on_action(cx.listener(Self::move_search_rows))
            .flex_1()
            .min_w_0()
            .h_full()
            .when(!ready, |list| {
                list.opacity(if state.has_index() { 1. } else { 0.75 })
            });
            let track = div()
                .id("file-search-scrollbar")
                .w(px(12.))
                .flex_shrink_0()
                .h_full();
            panel = panel.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list)
                    .child(
                        ui.scrollbar
                            .render(track, ui.scroll.clone(), |_, _| {}, |_| None),
                    ),
            );
        } else if ready && !busy && warning.is_none() {
            panel = panel.child(empty(tr!(FILE_SEARCH_EMPTY)));
        } else if rows.is_none() && !self.workspace.tree.is_empty() {
            // On the initial read keep the previous tree, but block interaction
            // until we can show results for the current query.
            panel = panel.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(tree.opacity(0.55))
                    .child(div().absolute().inset_0().occlude()),
            );
        }
        panel
    }

    fn file_result_row(
        &self,
        index: usize,
        hit: FileHit,
        rows: &Arc<SearchResults>,
        entity: &gpui::Entity<Self>,
        window: &Window,
    ) -> AnyElement {
        let FileHit {
            path,
            ignored,
            untracked,
        } = hit;
        let selected = self.project_row_selected(index);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let parent = path.parent().unwrap_or(Path::new("")).to_string_lossy();
        let marks = rows.highlights(index);
        let parent = if parent.is_empty() {
            tr!(EDITOR_REPOSITORY_ROOT).to_owned()
        } else {
            parent.into_owned()
        };
        let status = self
            .workspace
            .project_file_status(&path)
            .filter(|_| !ignored)
            .or(untracked.then_some(FileGitStatus::Untracked));
        let color = match status {
            Some(FileGitStatus::Modified) => theme().link,
            Some(FileGitStatus::Added | FileGitStatus::Untracked) => theme().success,
            Some(FileGitStatus::Conflicted) => theme().error,
            None if ignored => theme().subtle,
            None => theme().text,
        };
        let label = path.to_string_lossy().into_owned();
        let mut row = div()
            .id(("file-search-hit", index))
            .group("file-search-hit")
            .role(Role::ListItem)
            .aria_label(label.clone())
            .aria_selected(selected)
            .flex()
            .relative()
            .w_full()
            .min_w_0()
            .items_center()
            .px(px(8.))
            .gap(px(6.))
            .h(rems(2.65))
            .rounded(px(5.))
            .when(selected, |r| {
                r.bg(rgb(theme().active)).child(selection_bar())
            })
            .child(file_type_icon(&path))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(rems(0.80))
                            .line_height(rems(1.12))
                            .text_color(rgb(color))
                            .child(highlight(name.into_owned(), marks.name)),
                    )
                    .child(
                        div()
                            .id("hit-path")
                            .truncate()
                            .text_ellipsis_start()
                            .text_size(rems(0.68))
                            .line_height(rems(1.0))
                            .text_color(rgb(theme().muted))
                            .tooltip(tooltip(label))
                            .child(highlight(parent, marks.parent)),
                    ),
            )
            .when_some(status, |r, s| {
                r.child(
                    div()
                        .text_size(rems(0.68))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(s.badge()),
                )
            })
            .when(ignored, |r| {
                r.aria_description(tr!(EDITOR_GIT_IGNORED_FILE)).child(
                    div()
                        .id("ignored-hit")
                        .tooltip(tooltip(tr!(EDITOR_GIT_IGNORED_FILE).into()))
                        .child(icon_sized(
                            Icon::EyeOff,
                            theme().muted,
                            14. * self.ui_scale as f32 / 100.,
                        )),
                )
            });
        if self.accepts_file_row(rows) {
            let open_rows = Arc::clone(rows);
            let reveal_rows = Arc::clone(rows);
            let menu_rows = Arc::clone(rows);
            let target = path.clone();
            row = row
                .hover(move |s| {
                    s.bg(rgb(if selected {
                        theme().active
                    } else {
                        theme().hover
                    }))
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        if !view.accepts_file_row(&open_rows) {
                            return;
                        }
                        let mods = event.modifiers();
                        let gesture = Gesture::click(mods.shift, mods.secondary(cx));
                        view.select_project_row(index, gesture, cx);
                        if gesture == Gesture::Single && event.click_count() >= 2 {
                            view.open_search_hit(window, cx);
                        }
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            if !view.accepts_file_row(&menu_rows) {
                                return;
                            }
                            view.project_row_menu(index, event.position, window, cx);
                            cx.stop_propagation();
                        },
                    ),
                )
                .child(
                    icon_button("reveal-file", Icon::Target, tr!(FILE_SEARCH_REVEAL))
                        .size(rems(1.35))
                        .block_mouse_except_scroll()
                        .when(!selected, |b| {
                            b.opacity(0.)
                                .group_hover("file-search-hit", |s| s.opacity(1.))
                                .focus_visible(|s| s.opacity(1.))
                        })
                        .on_click(window.listener_for(entity, move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.reveal_search_hit(&reveal_rows, &target, window, cx);
                        })),
                );
        } else {
            row = row.child(div().size(rems(1.35)).flex_shrink_0());
        }
        row.into_any_element()
    }
}

fn highlight(label: String, ranges: Vec<std::ops::Range<usize>>) -> StyledText {
    let text = StyledText::new(label);
    if ranges.is_empty() {
        return text;
    }
    text.with_highlights(ranges.into_iter().map(|range| {
        (
            range,
            gpui::HighlightStyle {
                color: Some(rgb(theme().brand_text).into()),
                background_color: Some(rgb(theme().brand_bg).into()),
                ..Default::default()
            },
        )
    }))
}
