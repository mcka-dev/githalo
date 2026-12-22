use super::*;
use crate::ui::list_keys::{Gesture, Move};
use githalo::project_files::search::SearchResults;
use gpui::KeyBinding;
use std::sync::{Arc, Weak};

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
pub(in crate::ui) struct SelectRows(Option<Move>);

pub(in crate::ui) fn bindings() -> impl IntoIterator<Item = KeyBinding> {
    let scope = Some("ProjectRows && !TextField && !CodeEditor");
    [
        KeyBinding::new(primary_keystroke!("a"), SelectRows(None), scope),
        KeyBinding::new("shift-up", SelectRows(Some(Move::Up)), scope),
        KeyBinding::new("shift-down", SelectRows(Some(Move::Down)), scope),
        KeyBinding::new("shift-home", SelectRows(Some(Move::First)), scope),
        KeyBinding::new("shift-end", SelectRows(Some(Move::Last)), scope),
        KeyBinding::new("shift-pageup", SelectRows(Some(Move::PageUp)), scope),
        KeyBinding::new("shift-pagedown", SelectRows(Some(Move::PageDown)), scope),
    ]
}

// Indices are only meaningful for one ordering. A new search or a rebuilt
// tree must never transfer selection to unrelated rows at the same offsets.
#[derive(Clone)]
enum Source {
    Tree(u64),
    Search(Weak<SearchResults>),
}

impl Source {
    fn current(&self, view: &DesktopView) -> bool {
        match self {
            Self::Tree(version) => {
                !view.file_search_ui.active() && *version == view.workspace.tree_version
            }
            Self::Search(rows) => {
                view.file_search_ui.active()
                    && view
                        .workspace
                        .file_search
                        .results()
                        .is_some_and(|active| rows.as_ptr() == Arc::as_ptr(active))
            }
        }
    }
}

pub(in crate::ui) struct Selection {
    source: Source,
    anchor: usize,
    indices: Vec<usize>,
}

impl Selection {
    fn contains(&self, index: usize) -> bool {
        self.indices.binary_search(&index).is_ok()
    }

    fn update(&mut self, index: usize, count: usize, gesture: Gesture) -> usize {
        match gesture {
            Gesture::All => {
                self.indices.clear();
                self.indices.extend(0..count);
                self.anchor = index;
            }
            Gesture::Toggle => {
                match self.indices.binary_search(&index) {
                    Ok(i) => {
                        self.indices.remove(i);
                        self.anchor = self
                            .indices
                            .get(i)
                            .or(self.indices.last())
                            .copied()
                            .unwrap_or(index);
                    }
                    Err(i) => {
                        self.indices.insert(i, index);
                        self.anchor = index;
                    }
                }
                return self.anchor;
            }
            Gesture::Range | Gesture::AddRange => {
                let start = index.min(self.anchor);
                let end = index.max(self.anchor);
                if gesture == Gesture::Range {
                    self.indices.clear();
                }
                let first = self.indices.partition_point(|&i| i < start);
                let last = self.indices.partition_point(|&i| i <= end);
                self.indices.splice(first..last, start..=end);
            }
            Gesture::Single => unreachable!(),
        }
        index
    }
}

pub(in crate::ui) struct Batch {
    repo: WorktreeTarget,
    source: Source,
    pub(in crate::ui) paths: Rc<[PathBuf]>,
    folders: bool,
    tracked_candidates: bool,
}

impl Batch {
    pub(in crate::ui) fn current(&self, view: &DesktopView) -> bool {
        view.active_worktree() == Some(&self.repo)
            && self.source.current(view)
            && match &self.source {
                Source::Tree(_) => true,
                Source::Search(rows) => rows
                    .upgrade()
                    .is_some_and(|rows| view.accepts_file_row(&rows)),
            }
    }
}

impl DesktopView {
    fn project_selection(&self) -> Option<&Selection> {
        self.file_viewer_ui
            .selection
            .as_ref()
            .filter(|s| s.source.current(self))
    }

    pub(in crate::ui) fn project_single_selection(&self) -> bool {
        self.project_selection()
            .is_none_or(|s| s.indices.len() == 1)
    }

    pub(in crate::ui) fn project_row_selected(&self, index: usize) -> bool {
        if let Some(selection) = self.project_selection() {
            return selection.contains(index);
        }
        if self.file_search_ui.active() {
            self.workspace.file_search.cursor() == index
        } else {
            self.workspace.tree.get(index).is_some_and(|row| {
                Some(&row.path) == self.file_viewer_ui.selected_tree_path.as_ref()
            })
        }
    }

    pub(in crate::ui) fn project_tree_cursor(&self) -> Option<usize> {
        let path = self.file_viewer_ui.selected_tree_path.as_ref()?;
        self.workspace.tree.iter().position(|row| &row.path == path)
    }

    pub(in crate::ui) fn select_project_row(
        &mut self,
        index: usize,
        gesture: Gesture,
        cx: &mut Context<Self>,
    ) {
        let search = self.file_search_ui.active();
        let mut focus = index;
        if gesture == Gesture::Single {
            self.file_viewer_ui.selection = None;
        } else {
            let (source, count) = if search {
                let Some(rows) = self.workspace.file_search.results() else {
                    return;
                };
                (Source::Search(Arc::downgrade(rows)), rows.len())
            } else {
                (
                    Source::Tree(self.workspace.tree_version),
                    self.workspace.tree.len(),
                )
            };
            if index >= count {
                return;
            }
            if self.project_selection().is_none() {
                let current = if search {
                    Some(self.workspace.file_search.cursor())
                } else {
                    self.project_tree_cursor()
                }
                .filter(|&i| i < count);
                self.file_viewer_ui.selection = Some(Selection {
                    source,
                    anchor: current.unwrap_or(index),
                    indices: current.into_iter().collect(),
                });
            }
            if let Some(selection) = &mut self.file_viewer_ui.selection {
                focus = selection.update(index, count, gesture);
            }
        }
        if search {
            self.workspace.file_search.select(focus);
        } else {
            self.file_viewer_ui.selected_tree_path =
                self.workspace.tree.get(focus).map(|row| row.path.clone());
        }
        cx.notify();
    }

    pub(in crate::ui) fn select_project_rows(
        &mut self,
        action: &SelectRows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            return;
        }
        if self.file_search_ui.active() {
            if let Some(key) = action.0 {
                self.move_search_selection(&key, Gesture::Range, window, cx);
            } else if self.selected_search_hit(cx).is_some() {
                self.select_project_row(self.workspace.file_search.cursor(), Gesture::All, cx);
            }
        } else if let Some(key) = action.0 {
            self.move_tree_selection(&key, Gesture::Range, window, cx);
        } else {
            self.select_project_row(self.project_tree_cursor().unwrap_or(0), Gesture::All, cx);
        }
    }

    pub(in crate::ui) fn project_row_menu(
        &mut self,
        index: usize,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_row_selected(index) {
            self.select_project_row(index, Gesture::Single, cx);
        }
        let Some(target) = self.project_menu_target(index) else {
            return;
        };
        self.open_menu(MenuKind::ProjectEntry(target), position, window, cx);
    }

    fn project_menu_target(&self, index: usize) -> Option<ProjectEntryMenuTarget> {
        let tree = &self.workspace.tree;
        let search = if self.file_search_ui.active() {
            Some(self.workspace.file_search.results()?)
        } else {
            None
        };
        let Some(selection) = self.project_selection().filter(|s| s.indices.len() > 1) else {
            return Some(if let Some(rows) = search {
                ProjectEntryMenuTarget::SearchFile {
                    path: rows.get(index)?.path,
                    results: Arc::downgrade(rows),
                }
            } else {
                let row = tree.get(index)?;
                ProjectEntryMenuTarget::from_tree(row.path.clone(), row.is_dir)
            });
        };
        let mut folders = false;
        let mut tracked_candidates = true;
        let mut paths = Vec::with_capacity(selection.indices.len());
        for &i in &selection.indices {
            if let Some(rows) = search {
                let hit = rows.get(i)?;
                tracked_candidates &= rows.regular_index_file(i);
                paths.push(hit.path);
            } else {
                let row = tree.get(i)?;
                folders |= row.is_dir;
                tracked_candidates =
                    tracked_candidates && self.workspace.project_index_candidate(row);
                paths.push(row.path.clone());
            }
        }
        Some(ProjectEntryMenuTarget::Multiple(Rc::new(Batch {
            repo: self.active_worktree()?.clone(),
            source: selection.source.clone(),
            paths: paths.into(),
            folders,
            tracked_candidates,
        })))
    }
}

pub(super) fn paths_text(paths: &[PathBuf], root: Option<&Path>) -> String {
    let mut text = String::new();
    for (i, path) in paths.iter().enumerate() {
        if i != 0 {
            text.push('\n');
        }
        if let Some(root) = root {
            text.push_str(&githalo::platform::path_text(root.join(path)));
        } else {
            text.push_str(&path.to_string_lossy());
        }
    }
    text
}

impl Batch {
    pub(in crate::ui) fn can_index(&self, view: &DesktopView) -> bool {
        // All project index operations share the same eligibility check.
        self.tracked_candidates
            && !self.folders
            && self.current(view)
            && view.active_git_ready()
            && view.daily_can_write()
            && view.local_snapshot().is_some()
    }
}

impl DesktopView {
    pub(super) fn can_delete_project_paths(&self, paths: &[PathBuf], cx: &App) -> bool {
        self.active_worktree()
            .is_some_and(|repo| !self.workspace.writing(repo.id))
            && !self.file_viewer_ui.editors.iter().any(|(path, editor)| {
                editor.read(cx).is_dirty() && paths.iter().any(|parent| path.starts_with(parent))
            })
    }

    pub(super) fn project_batch_menu(
        &self,
        batch: &Rc<Batch>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if !batch.current(self) {
            return items;
        }
        if !batch.folders {
            let open = batch.clone();
            items.push(menu_item(
                "pf-open",
                tr!(EDITOR_OPEN_SELECTED),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_project_batch(&open, window, cx);
                },
            ));
            self.append_local_file_items(
                &mut items,
                &batch.repo,
                &ProjectEntryMenuTarget::Multiple(batch.clone()),
                cx,
            );
            items.push(menu_rule());
        }
        if self.can_delete_project_paths(&batch.paths, cx) {
            let delete = batch.clone();
            items.push(menu_item(
                "pf-delete",
                tr!(EDITOR_DELETE_SELECTION),
                None,
                cx,
                move |view, _, window, cx| {
                    if delete.current(view) && view.can_delete_project_paths(&delete.paths, cx) {
                        view.open_delete_project_entry_dialog(
                            delete.paths.clone(),
                            delete.folders,
                            window,
                            cx,
                        );
                    }
                },
            ));
            items.push(menu_rule());
        }
        for (id, label, absolute) in [
            ("pf-copy-rel", tr!(EDITOR_COPY_RELATIVE_PATHS), false),
            ("pf-copy-abs", tr!(EDITOR_COPY_ABSOLUTE_PATHS), true),
        ] {
            let batch = batch.clone();
            items.push(menu_item(
                id,
                label,
                None,
                cx,
                move |view, _, window, cx| {
                    if batch.current(view) {
                        let root = absolute.then_some(batch.repo.root.as_path());
                        cx.write_to_clipboard(ClipboardItem::new_string(paths_text(
                            &batch.paths,
                            root,
                        )));
                    }
                    view.close_overlay(window, cx);
                },
            ));
        }
        items
    }

    pub(in crate::ui) fn open_project_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(selection) = self.project_selection()
            && let Some(&first) = selection.indices.first()
            && let Some(ProjectEntryMenuTarget::Multiple(batch)) = self.project_menu_target(first)
        {
            self.open_project_batch(&batch, window, cx);
        }
    }

    fn open_project_batch(&mut self, batch: &Batch, window: &mut Window, cx: &mut Context<Self>) {
        if !batch.current(self) || batch.folders {
            return;
        }
        match &batch.source {
            Source::Tree(_) => self.open_selected_files(batch.paths.to_vec(), window, cx),
            Source::Search(rows) => {
                if let Some(rows) = rows.upgrade() {
                    self.with_search_paths(
                        &rows,
                        batch.paths.to_vec(),
                        window,
                        cx,
                        Self::open_selected_files,
                    );
                }
            }
        }
    }

    fn open_selected_files(
        &mut self,
        mut paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(last) = paths.pop() {
            for path in paths {
                self.workspace.dispatch(Action::OpenProjectFile(path));
            }
            self.open_project_file_tab(last, true, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn selected(index: usize) -> Selection {
        Selection {
            source: Source::Tree(1),
            anchor: index,
            indices: vec![index],
        }
    }

    #[test]
    fn ranges_follow_the_original_anchor_when_reversing_direction() {
        let mut rows = selected(3);
        assert_eq!(rows.update(6, 8, Gesture::Range), 6);
        assert_eq!(rows.indices, [3, 4, 5, 6]);
        rows.update(1, 8, Gesture::Range);
        assert_eq!(rows.indices, [1, 2, 3]);
        rows.update(3, 8, Gesture::Range);
        assert_eq!(rows.indices, [3]);
    }

    #[test]
    fn toggles_and_additive_ranges_keep_visible_order_and_focus() {
        let mut rows = selected(6);
        rows.update(1, 8, Gesture::Toggle);
        rows.update(3, 8, Gesture::AddRange);
        assert_eq!(rows.indices, [1, 2, 3, 6]);
        rows.update(7, 8, Gesture::AddRange);
        assert_eq!(rows.indices, [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(rows.update(7, 8, Gesture::Toggle), 6);
        assert_eq!(rows.update(3, 8, Gesture::Toggle), 4);
        assert!(!rows.contains(3));
        assert!(rows.contains(4));
    }

    #[test]
    fn toggle_last_clears_and_select_all_covers_only_visible_rows() {
        let mut rows = selected(1);
        rows.update(1, 3, Gesture::Toggle);
        assert!(rows.indices.is_empty());
        rows.update(1, 3, Gesture::All);
        assert_eq!(rows.indices, [0, 1, 2]);
        rows.update(0, 3, Gesture::Range);
        assert_eq!(rows.indices, [0, 1]);
    }

    #[test]
    fn clipboard_preserves_display_order_without_trailing_newline() {
        let paths = ["z file", "a.txt"].map(PathBuf::from);
        assert_eq!(paths_text(&paths, None), "z file\na.txt");
        let root = Path::new("repo");
        let expected = paths
            .iter()
            .map(|p| githalo::platform::path_text(root.join(p)))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(paths_text(&paths, Some(root)), expected);
    }
}
