use super::change_menu::{CommitChangeFileTarget, FileAction, FileState};
use super::edit_menu::{EditCommand, EditMenuHost};
use super::file_status::{revision_status, state_cell};
use super::window_menu::{Item, MenuHost};
use super::*;
use githalo::history::{self as git_history, ChangedFile, Commit, HistoryMove, HistoryWindow};
use githalo::staging::DiffSide;
use githalo::stash::{StashGraph, StashSnapshot, read_stashes};
use githalo::worktree::WorktreeTarget;
use gpui::{TitlebarOptions, WindowOptions, size, uniform_list};
use std::sync::Arc;
mod edit;
mod find;
mod graph_view;
#[cfg(all(test, windows))]
mod native_paging;
mod stashes;

pub(super) fn options(
    title: String,
    placement: Option<&WindowPlacement>,
    cx: &App,
) -> WindowOptions {
    let (bounds, display_id) = window_placement::restore(placement, size(px(1160.), px(760.)), cx);
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_bounds: Some(bounds),
        display_id,
        window_min_size: Some(size(px(680.), px(420.))),
        ..Default::default()
    }
}

impl DesktopView {
    pub(super) fn open_compare(&mut self, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let daily = &self.workspace.daily;
        let source = if self.working_patch_open() {
            daily
                .diff
                .as_ref()
                .filter(|_| !daily.diff_loading && !daily.awaiting_validation())
                .map(|diff| {
                    let labels = match diff.side {
                        DiffSide::Staged => (tr!(COMMIT_HEAD), tr!(COMMIT_INDEX)),
                        DiffSide::Unstaged => (tr!(COMMIT_INDEX), tr!(COMMIT_WORKING_TREE)),
                    };
                    (
                        diff.file.path.clone(),
                        (labels.0.to_owned(), labels.1.to_owned()),
                        Source::Working(diff.clone()),
                    )
                })
        } else if self.workspace.panel == Panel::Repositories
            && self.custom_tabs.active().is_none()
            && self.workspace.active_project_file.is_none()
            && !self.workspace.diff_loading
            && !self.workspace.changes_loading
        {
            self.workspace
                .selected_file
                .clone()
                .zip(self.workspace.diff.clone())
                .map(|(path, diff)| {
                    let labels = self.commit_diff_column_labels(Some(&path));
                    (path, labels, Source::History(diff))
                })
        } else {
            None
        };
        let Some((path, labels, source)) = source else {
            self.notice = Some(tr!(WORKFLOW_SELECT).into());
            cx.notify();
            return;
        };
        self.show_comparison(path, labels, source, cx);
    }

    pub(super) fn compare_working_file(
        &mut self,
        snapshot: Arc<githalo::staging::ChangesSnapshot>,
        side: DiffSide,
        file: githalo::staging::FileChange,
        cx: &mut Context<Self>,
    ) {
        let daily = &self.workspace.daily;
        if self.overlay.is_none()
            && self.working_patch_open()
            && !daily.diff_loading
            && daily.diff.as_ref().is_some_and(|d| {
                d.file == file
                    && d.side == side
                    && d.head == snapshot.head
                    && d.worktree == snapshot.worktree
            })
        {
            self.open_compare(cx);
            return;
        }
        let task =
            cx.background_spawn(async move { githalo::staging::diff(&snapshot, side, &file) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |v, cx| match result {
                Ok(diff) if Some(&diff.worktree) == v.active_worktree() => {
                    let labels = match side {
                        DiffSide::Staged => (tr!(COMMIT_HEAD), tr!(COMMIT_INDEX)),
                        DiffSide::Unstaged => (tr!(COMMIT_INDEX), tr!(COMMIT_WORKING_TREE)),
                    };
                    v.show_comparison(
                        diff.file.path.clone(),
                        (labels.0.to_owned(), labels.1.to_owned()),
                        Source::Working(Arc::new(diff)),
                        cx,
                    );
                }
                Err(e) => {
                    v.notice = Some(e);
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    fn show_comparison(
        &mut self,
        path: PathBuf,
        labels: (String, String),
        source: Source,
        cx: &mut Context<Self>,
    ) {
        let title = format!("{} · {} · GitHalo", path.display(), tr!(WORKFLOW_COMPARE));
        let labels = (
            format!("{} ({})", path.display(), labels.0),
            format!("{} ({})", path.display(), labels.1),
        );
        let split = self
            .compare_window_diff_side_by_side
            .unwrap_or(self.diff_side_by_side);
        let options = options(title, self.window_placements.get(&WindowKind::Compare), cx);
        let owner = cx.weak_entity();
        let editing = match &source {
            Source::Working(diff)
                if diff.side == DiffSide::Unstaged
                    && diff.file.kind == githalo::staging::ChangeKind::Modified =>
            {
                Some(edit::Working::new(cx.weak_entity(), diff.clone()))
            }
            _ => None,
        };
        let opened = cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let mut view = Inspector::new(owner, None, split, window, cx);
                view.edit = editing;
                view.load_patch(path, labels, move || Ok(source), cx);
                view
            })
        });
        cx.spawn(async move |owner, cx| {
            let result = opened.await;
            let _ = owner.update(cx, |view, cx| match result {
                Ok(handle) => {
                    if let Ok(entity) = handle.entity(cx) {
                        view.compare_windows.retain(|w| w.upgrade().is_some());
                        view.compare_windows.push(entity.downgrade());
                    }
                }
                Err(error) => {
                    view.notice = Some(error.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn open_log(&mut self, cx: &mut Context<Self>) {
        self.show_log(None, None, cx);
    }

    pub(super) fn open_file_log(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.show_log(Some(path), None, cx);
    }

    pub(super) fn open_file_log_at(&mut self, path: PathBuf, oid: String, cx: &mut Context<Self>) {
        self.show_log(Some(path), Some(oid), cx);
    }

    pub(super) fn compare_commit_path(
        &mut self,
        oids: Vec<String>,
        parent: Option<String>,
        file: ChangedFile,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let Some(oid) = oids.first().cloned() else {
            return;
        };
        let labels = (
            parent.clone().unwrap_or_else(|| format!("{oid}^")),
            oid.clone(),
        );
        let task = cx.background_spawn(async move {
            let result = if let Some(parent) = parent {
                git_history::file_diff_to_parent(&target.root, &parent, &oid, &file)
            } else {
                git_history::file_diff_for_commits(&target.root, &oids, &file)
            };
            (target, file.path, result)
        });
        cx.spawn(async move |weak, cx| {
            let (target, path, result) = task.await;
            let _ = weak.update(cx, |v, cx| {
                if v.active_worktree() != Some(&target) {
                    return;
                }
                match result {
                    Ok(text) => v.show_comparison(path, labels, Source::Log(text), cx),
                    Err(e) => {
                        v.notice = Some(e);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn open_branch_log(&mut self, branch: String, cx: &mut Context<Self>) {
        self.show_log(None, Some(branch), cx);
    }

    fn show_log(&mut self, path: Option<PathBuf>, branch: Option<String>, cx: &mut Context<Self>) {
        if !self.active_git_ready() || self.overlay.is_some() {
            return;
        }
        let Some(repo) = self.active_worktree().cloned() else {
            return;
        };
        let mut log = Log::new(repo, path);
        if log.path.is_none() && branch.is_none() {
            log.revision = self.workspace.branch_filter.clone();
            log.limit = self.workspace.history_limit;
            // The main list may still show the previous branch while a read is pending.
            if !self.workspace.history_loading && !self.workspace.stashes.loading {
                log.branch_page = self.workspace.branch_history().clone();
                log.stashes = self.workspace.stashes.graph.clone();
                log.stash_tree.snapshot = self.stash_snapshot().cloned();
                log.commits = self.workspace.commits.clone();
                log.window = self.workspace.history_window.clone();
                log.graph = self.cached_commit_graph(false);
                log.selection.extend(
                    self.workspace
                        .selected_commits
                        .iter()
                        .filter_map(|oid| self.workspace.commit_position(oid)),
                );
            }
        }
        let initial = self
            .workspace
            .selected_commit
            .as_deref()
            .and_then(|oid| log.commits.iter().position(|c| c.oid == oid))
            .unwrap_or(0);
        self.open_log_window(log, branch, initial, cx);
    }

    fn open_log_window(
        &self,
        mut log: Log,
        revision: Option<String>,
        initial: usize,
        cx: &mut Context<Self>,
    ) {
        let path = log
            .path
            .as_ref()
            .map_or_else(|| log.target.root.clone(), |p| log.target.root.join(p));
        #[cfg(windows)]
        let path = githalo::platform::shell_path(&path);
        let target = path.display();
        let title = format!("{target} · {} · GitHalo", tr!(WORKFLOW_GRAPH));
        if revision.is_some() {
            log.revision = revision;
        }
        if log.path.is_none()
            && let Some(snapshot) = self
                .active_branch_snapshot()
                .filter(|s| s.worktree() == &log.target)
        {
            log.update_refs(&snapshot);
        }
        let load = log.path.is_some() || log.commits.is_empty() || log.refs.is_empty();
        if initial < log.commits.len() {
            log.selected = Some(initial);
            log.selection.insert(initial);
            log.anchor = Some(initial);
        }
        let split = self
            .log_window_diff_side_by_side
            .unwrap_or(self.diff_side_by_side);
        let options = options(title, self.window_placements.get(&WindowKind::LogGraph), cx);
        let owner = cx.weak_entity();
        let opened = cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let mut view = Inspector::new(owner, Some(log), split, window, cx);
                if load {
                    view.reload_log(false, cx);
                } else {
                    view.load_selection(None, None, cx);
                }
                view
            })
        });
        cx.spawn(async move |owner, cx| {
            if let Err(error) = opened.await {
                let _ = owner.update(cx, |view, cx| {
                    view.notice = Some(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

enum Source {
    Working(Arc<githalo::staging::ChangeDiff>),
    History(Arc<str>),
    Log(String),
}

enum LoadedHistory {
    File(Vec<git_history::FileLogEntry>),
    Repository(
        HistoryWindow,
        Vec<Commit>,
        Option<(Arc<StashSnapshot>, Arc<StashGraph>)>,
    ),
}

const LOG_REFS_FRACTION: f32 = 0.20;
const LOG_DETAILS_FRACTION: f32 = 0.34;

struct Log {
    window: HistoryWindow,
    paging: Option<(HistoryMove, Arc<()>, gpui::Task<()>)>,
    page_failed: bool,
    refs: Vec<branches::BranchTreeRow>,
    tag_groups: Arc<std::collections::BTreeMap<String, githalo::repository_settings::TagDisplay>>,
    revision: Option<String>,
    limit: usize,
    selection: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
    range: bool,
    path: Option<PathBuf>,
    file_paths: Option<Vec<PathBuf>>,
    visible: Option<Vec<usize>>,
    target: WorktreeTarget,
    selected_file: Option<CommitChangeFileTarget>,
    commits: Arc<Vec<Commit>>,
    branch_page: Arc<Vec<Commit>>,
    stashes: Arc<StashGraph>,
    stash_tree: stashes::StashTree,
    graph: Option<graph::Graph>,
    selected: Option<usize>,
    files: Vec<ChangedFile>,
    parents: Vec<git_history::ParentChangesGroup>,
    parent: usize,
    missing_parent: Option<git_history::MissingCommitParent>,
    file: Option<usize>,
}

impl Log {
    fn set_page(&mut self, window: HistoryWindow, commits: Vec<Commit>) {
        self.window = window;
        self.branch_page = Arc::new(commits);
        self.rebuild_graph();
    }

    fn rebuild_graph(&mut self) {
        self.commits = self
            .stashes
            .insert_visible_into(&self.branch_page, |i| self.stash_tree.visible(i))
            .map(Arc::new)
            .unwrap_or_else(|| self.branch_page.clone());
        self.graph = Some(graph::Graph::from_commits(&self.commits));
    }

    fn files(&self) -> &[ChangedFile] {
        self.parents
            .get(self.parent)
            .map_or(&self.files, |p| &p.files)
    }

    fn new(target: WorktreeTarget, path: Option<PathBuf>) -> Self {
        Self {
            window: Default::default(),
            paging: None,
            page_failed: false,
            refs: Vec::new(),
            tag_groups: Arc::default(),
            revision: None,
            limit: 1000,
            selection: Default::default(),
            anchor: None,
            range: false,
            target,
            path,
            selected_file: None,
            file_paths: None,
            visible: None,
            commits: Arc::default(),
            branch_page: Arc::default(),
            stashes: Arc::default(),
            stash_tree: Default::default(),
            graph: None,
            selected: None,
            files: Vec::new(),
            parents: Vec::new(),
            parent: 0,
            missing_parent: None,
            file: None,
        }
    }
}

pub(super) struct Inspector {
    panes: panes::Layout<Self>,
    owner: gpui::WeakEntity<DesktopView>,
    menu: Option<window_menu::Popup>,
    menu_bounds: window_menu::MenuBounds,
    find: Entity<TextField>,
    results: find::Results,
    find_case: bool,
    edit: Option<edit::Working>,
    query: Entity<TextField>,
    focus: FocusHandle,
    log_graph_focus: FocusHandle,
    log_file_focus: FocusHandle,
    log: Option<Log>,
    labels: (String, String),
    patch: Option<Rc<history::ParsedPatch>>,
    split: bool,
    block: Option<usize>,
    scroll: UniformListScrollHandle,
    log_scroll: UniformListScrollHandle,
    log_file_scroll: UniformListScrollHandle,
    log_refs_scroll: UniformListScrollHandle,
    log_ref_cursor: Option<usize>,
    message: String,
    pending: Option<gpui::Task<()>>,
}

impl panes::Host for Inspector {
    fn layout(&mut self) -> &mut panes::Layout<Self> {
        &mut self.panes
    }
    fn save_split(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.panes.save_to(&self.owner, id, cx);
    }
}

impl Inspector {
    fn new(
        owner: gpui::WeakEntity<DesktopView>,
        log: Option<Log>,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kind = if log.is_some() {
            WindowKind::LogGraph
        } else {
            WindowKind::Compare
        };
        window_placement::observe(kind, owner.clone(), window, cx);
        if log.is_some()
            && let Some(view) = owner.upgrade()
        {
            cx.subscribe(
                &view,
                |_, _, _: &super::git_access::GitAccessChanged, cx| cx.notify(),
            )
            .detach();
            if log.as_ref().is_some_and(|log| log.path.is_none()) {
                cx.observe(&view, |inspector, owner, cx| {
                    inspector.sync_stashes(owner, cx);
                })
                .detach();
            }
        }
        let focus = cx.focus_handle();
        let log_graph_focus = cx.focus_handle().tab_index(0).tab_stop(true);
        if log.is_some() {
            log_graph_focus.focus(window, cx);
        } else {
            focus.focus(window, cx);
        }
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |v, cx| v.can_close(cx)).unwrap_or(true)
        });
        let query = cx.new(|cx| TextField::search(msg::WINDOW_SEARCH_COMMITS_OR_HASHES_ACTION, cx));
        cx.subscribe(&query, |view, _, _: &text_field::Changed, cx| {
            view.filter_log(cx)
        })
        .detach();
        let placeholder = if log.is_some() {
            msg::FIND_DIFF_OR_LOG
        } else {
            msg::WORKFLOW_FIND
        };
        let find = cx.new(|cx| TextField::search(placeholder, cx));
        cx.subscribe_in(&find, window, |view, _, _: &text_field::Changed, w, cx| {
            view.search(None, w, cx);
        })
        .detach();
        Self {
            panes: panes::Layout::detached(&owner, cx),
            owner,
            menu: None,
            menu_bounds: Default::default(),
            find,
            results: Default::default(),
            find_case: false,
            edit: None,
            query,
            focus,
            log_graph_focus,
            log_file_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            log,
            labels: Default::default(),
            patch: None,
            split,
            block: None,
            scroll: UniformListScrollHandle::new(),
            log_scroll: UniformListScrollHandle::new(),
            log_file_scroll: UniformListScrollHandle::new(),
            log_refs_scroll: UniformListScrollHandle::new(),
            log_ref_cursor: None,
            message: tr!(LOG_NO_COMMITS_YET_REPOSITORY).into(),
            pending: None,
        }
    }

    fn reload_log(&mut self, more: bool, cx: &mut Context<Self>) {
        if self.graph_state(cx).git_unavailable {
            return;
        }
        if more {
            self.page_log(HistoryMove::Older, cx);
            return;
        }
        let Some(log) = self.log.as_mut() else { return };
        let refresh_refs = log.path.is_none();
        self.load_log(refresh_refs, cx);
    }

    fn page_log(&mut self, direction: HistoryMove, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        if log.path.is_some()
            || !log.window.can_move(direction)
            || log.paging.as_ref().is_some_and(|(active, _, _)| {
                *active == direction || matches!(direction, HistoryMove::Older | HistoryMove::Newer)
            })
        {
            return;
        }
        let token = Arc::new(());
        let cancel = Arc::downgrade(&token);
        let window = log.window.clone();
        let commits = log.branch_page.clone();
        let root = log.target.root.clone();
        let branch = log.history_revision().map(str::to_owned);
        let task = cx.background_spawn(async move {
            window.load(&root, branch.as_deref(), &commits, direction, || {
                cancel.strong_count() == 0
            })
        });
        log.paging = Some((
            direction,
            token,
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |v, cx| {
                    let Some(log) = v.log.as_mut() else { return };
                    log.paging = None;
                    cx.notify();
                    let (window, commits) = match result {
                        Ok(page) => page,
                        Err(error) => {
                            log.page_failed = true;
                            v.message = error;
                            return;
                        }
                    };
                    let previous = log.commits.clone();
                    let old_start = log.window.start;
                    let mark = log.bookmark();
                    log.page_failed = false;
                    log.limit = commits.len();
                    log.set_page(window, commits);
                    match direction {
                        HistoryMove::First => v.select_commit(0, cx),
                        HistoryMove::Last => {
                            let last = log.commits.len().saturating_sub(1);
                            v.select_commit(last, cx);
                        }
                        HistoryMove::Older | HistoryMove::Newer => {
                            if log.visible.is_some() {
                                v.filter_log_at(Some(&mark), cx);
                                return;
                            }
                            let top = v.log_scroll.0.borrow().base_handle.logical_scroll_top().0;
                            let new_top = previous
                                .get(top)
                                .and_then(|row| log.commits.iter().position(|c| c.oid == row.oid))
                                .unwrap_or_else(|| {
                                    (top + old_start).saturating_sub(log.window.start)
                                });
                            history::preserve_top(&v.log_scroll, previous.len(), new_top);
                            log.selected = None;
                            log.selection.clear();
                            log.anchor = None;
                            if !log.restore_selection(&mark) {
                                let next = log.selected.unwrap_or_else(|| {
                                    new_top.min(log.commits.len().saturating_sub(1))
                                });
                                v.select_commit(next, cx);
                                v.log_scroll.0.borrow_mut().deferred_scroll_to_item = None;
                            }
                        }
                    }
                });
            }),
        ));
        cx.notify();
    }

    fn load_log(&mut self, refresh_refs: bool, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        let preferred = log.bookmark();
        let target = log.target.clone();
        let path = log.path.clone();
        let branch = log.history_revision().map(str::to_owned);
        let previous = log.stash_tree.snapshot.clone();
        let read_list = refresh_refs || previous.is_none();
        let limit = log.limit;
        log.paging = None;
        log.page_failed = false;
        log.window = Default::default();
        log.commits = Arc::default();
        log.branch_page = Arc::default();
        log.graph = None;
        log.file_paths = None;
        self.filter_log(cx);
        self.message = tr!(LOG_LOADING_RECENT_COMMITS_ACTION).into();
        let task = cx.background_spawn(async move {
            let root = target.root.clone();
            let refs = refresh_refs.then(|| githalo::branch_ops::read_branches(&target));
            let history = match path {
                Some(path) => {
                    git_history::file_log_at(&root, branch.as_deref().unwrap_or("HEAD"), &path)
                        .map(LoadedHistory::File)
                }
                None => HistoryWindow::first(&root, branch.as_deref(), limit).map(
                    |(window, commits)| {
                        let stashes = read_list.then(|| read_stashes(&target).ok()).flatten().map(
                            |snapshot| {
                                let graph = StashGraph::read(&snapshot).unwrap_or_default();
                                (Arc::new(snapshot), Arc::new(graph))
                            },
                        );
                        LoadedHistory::Repository(window, commits, stashes)
                    },
                ),
            };
            (refs, history)
        });
        self.pending = Some(cx.spawn(async move |weak, cx| {
            let (refs, result) = task.await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(Ok(snapshot)) = refs {
                    v.log.as_mut().unwrap().update_refs(&snapshot);
                }
                match result {
                    Ok(LoadedHistory::File(entries)) => {
                        let log = v.log.as_mut().unwrap();
                        log.graph = Some(graph::Graph::from_file_log(&entries));
                        let (commits, paths) = entries
                            .into_iter()
                            .map(|entry| (entry.commit, entry.change.path))
                            .unzip();
                        log.commits = Arc::new(commits);
                        log.file_paths = Some(paths);
                        v.filter_log_at(Some(&preferred), cx);
                    }
                    Ok(LoadedHistory::Repository(window, commits, stashes)) => {
                        let log = v.log.as_mut().unwrap();
                        if let Some((snapshot, graph)) = stashes
                            && log.stash_tree.snapshot == previous
                        {
                            log.install_stashes(snapshot, graph);
                        }
                        log.set_page(window, commits);
                        let mark = log
                            .stash_tree
                            .jump
                            .take()
                            .map(graph_view::Bookmark::single)
                            .unwrap_or(preferred);
                        v.filter_log_at(Some(&mark), cx);
                    }
                    Err(e) => v.message = e,
                }
                cx.notify();
            });
        }));
    }

    fn filter_log(&mut self, cx: &mut Context<Self>) {
        self.filter_log_at(None, cx);
    }

    fn filter_log_at(&mut self, preferred: Option<&graph_view::Bookmark>, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        log.paging = None;
        self.menu = None;
        let query = self.query.read(cx).text().trim().to_lowercase();
        log.visible = (!query.is_empty()).then(|| {
            log.commits
                .iter()
                .enumerate()
                .filter_map(|(i, c)| {
                    (c.subject.to_lowercase().contains(&query)
                        || c.author.to_lowercase().contains(&query)
                        || c.oid.contains(&query))
                    .then_some(i)
                })
                .collect()
        });
        if !log.commits.is_empty() {
            self.pending = None;
        }
        log.selected = None;
        log.selection.clear();
        log.anchor = None;
        log.file = None;
        log.selected_file = None;
        log.missing_parent = None;
        log.files.clear();
        log.parents.clear();
        self.patch = None;
        self.message = if log.path.is_some() && log.commits.is_empty() {
            tr!(LOG_NO_FILE_COMMITS).into()
        } else if log.visible.is_some() {
            tr!(LOG_NO_MATCHING_COMMITS).into()
        } else {
            tr!(LOG_NO_COMMITS_YET_REPOSITORY).into()
        };
        let complete = preferred.is_some_and(|mark| log.restore_selection(mark));
        let first = log.visible.as_ref().map_or(Some(0), |v| v.first().copied());
        if log.selected.is_some() {
            let mark = preferred.filter(|_| complete);
            self.load_selection(
                mark.and_then(|m| m.path.clone()),
                mark.and_then(|m| m.parent.clone()),
                cx,
            );
        } else if let Some(index) = first.filter(|i| *i < log.commits.len()) {
            self.select_commit(index, cx);
        } else {
            self.refresh_diff(cx);
        }
        cx.notify();
    }

    fn select_commit(&mut self, index: usize, cx: &mut Context<Self>) {
        self.select_nodes(index, false, false, cx);
    }

    fn select_nodes(&mut self, index: usize, toggle: bool, extend: bool, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        if matches!(
            log.paging,
            Some((HistoryMove::First | HistoryMove::Last, _, _))
        ) {
            log.paging = None;
        }
        if index >= log.commits.len() {
            return;
        }
        log.pick(index, toggle, extend);
        self.load_selection(None, None, cx);
    }

    fn load_selection(
        &mut self,
        restore_path: Option<PathBuf>,
        restore_parent: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(log) = self.log.as_mut() else { return };
        let Some(index) = log.selected else { return };
        self.menu = None;
        self.results.in_history = false;
        log.files.clear();
        log.parents.clear();
        log.parent = 0;
        log.missing_parent = None;
        log.file = None;
        log.selected_file = None;
        let visible_index = log
            .visible
            .as_ref()
            .and_then(|v| v.binary_search(&index).ok())
            .unwrap_or(index);
        self.log_scroll
            .scroll_to_item(visible_index, ScrollStrategy::Nearest);
        self.patch = None;
        self.message = tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION).into();
        let preferred_path = log
            .file_paths
            .as_ref()
            .and_then(|paths| paths.get(index))
            .cloned();
        let root = log.target.root.clone();
        let oids = log.oids();
        let preferred_path = preferred_path.filter(|_| oids.len() == 1);
        let merge = oids.len() == 1 && log.commits[index].parents.len() > 1;
        let range = log.range;
        self.refresh_diff(cx);
        let task = cx.background_spawn(async move {
            if !range && let [newer, older] = &oids[..] {
                let files = git_history::compare_revisions(&root, older, newer)?;
                Ok(git_history::CommitChangesView {
                    bundle: git_history::CommitChangesBundle {
                        files,
                        ..Default::default()
                    },
                    missing_parent: None,
                })
            } else {
                git_history::changes_for_display(&root, &oids, merge)
            }
        });
        self.pending = Some(cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                match result {
                    Ok(details) => {
                        let log = view.log.as_mut().unwrap();
                        log.missing_parent = details.missing_parent;
                        log.parents = details.bundle.parent_groups;
                        if log.parents.is_empty() {
                            log.files = details.bundle.files;
                        } else if let Some(parent) = restore_parent
                            .and_then(|oid| log.parents.iter().position(|p| p.parent_oid == oid))
                        {
                            log.parent = parent;
                        } else if let Some(path) = &preferred_path {
                            log.parent = log
                                .parents
                                .iter()
                                .position(|p| p.files.iter().any(|f| f.path == *path))
                                .unwrap_or(0);
                        }
                        view.message = if log.files().is_empty() && log.selection.len() > 1 {
                            tr!(LOG_NO_NET_FILE_CHANGES_ACROSS_SELECTED_COMMITS).into()
                        } else {
                            tr!(WORKFLOW_LOG_EMPTY).into()
                        };
                        let initial_file = preferred_path.as_ref().map_or(Some(0), |path| {
                            log.files().iter().position(|file| file.path == *path)
                        });
                        let initial_file = restore_path
                            .and_then(|path| log.files().iter().position(|f| f.path == path))
                            .or(initial_file);
                        if let Some(index) = initial_file {
                            view.select_file(index, cx);
                        }
                    }
                    Err(e) => view.message = e,
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn select_log_parent(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        if index == log.parent || index >= log.parents.len() {
            return;
        }
        log.parent = index;
        self.menu = None;
        self.pending = None;
        self.patch = None;
        self.message = tr!(WORKFLOW_LOG_EMPTY).into();
        let previous = log.selected_file.take();
        log.file = None;
        let next = previous
            .and_then(|selected| {
                log.files()
                    .iter()
                    .position(|f| f.path == selected.file.path)
            })
            .unwrap_or(0);
        self.select_file(next, cx);
        cx.notify();
    }

    fn select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_mut() else { return };
        let Some(file) = log.files().get(index).cloned() else {
            return;
        };
        let Some(commit) = log.selection.first().and_then(|&i| log.commits.get(i)) else {
            return;
        };
        self.menu = None;
        log.file = Some(index);
        let mut oids = log.oids();
        let parent_oid = if !log.range && oids.len() == 2 {
            oids.pop()
        } else {
            log.parents.get(log.parent).map(|p| p.parent_oid.clone())
        };
        let selected = CommitChangeFileTarget {
            worktree: log.target.clone(),
            local: Default::default(),
            oids: oids.clone(),
            file: file.clone(),
            parent_oid: parent_oid.clone(),
            total_commit_files: log.files().len(),
            merge: log.selection.len() == 1 && commit.parents.len() > 1,
            missing_parent: log.missing_parent.is_some(),
        };
        let local = Rc::downgrade(&selected.local);
        let path = log.target.root.join(&file.path);
        let old = file.previous_path.as_ref().map(|p| log.target.root.join(p));
        log.selected_file = Some(selected);
        let probe =
            cx.background_spawn(async move { (path.is_file(), old.is_some_and(|p| p.is_file())) });
        cx.spawn(async move |weak, cx| {
            let paths = probe.await;
            if let Some(local) = local.upgrade() {
                local.set(paths);
                let _ = weak.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        self.log_file_scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        let root = log.target.root.clone();
        let oid = commit.oid.clone();
        let parent = if oids.len() > 1 {
            tr_format!(LogCommitsSelected, count = oids.len())
        } else {
            parent_oid
                .clone()
                .or_else(|| commit.parents.first().cloned())
                .unwrap_or_else(|| tr!(COMMON_BEFORE).into())
        };
        self.load_patch(
            file.path.clone(),
            (parent, oid.clone()),
            move || {
                match parent_oid {
                    Some(parent) => git_history::file_diff_to_parent(&root, &parent, &oid, &file),
                    None => git_history::file_diff_for_commits(&root, &oids, &file),
                }
                .map(Source::Log)
            },
            cx,
        );
    }

    #[cfg(all(test, windows))]
    pub(super) fn test_log_step(
        &mut self,
        phase: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if phase >= 49 {
            return self.test_graph_step(phase, w, cx);
        }
        let Some(file) = self.log.as_ref().and_then(|l| l.selected_file.as_ref()) else {
            return false;
        };
        if phase >= 45 {
            let log = self.log.as_ref().unwrap();
            if phase == 48 {
                if file.merge {
                    return false;
                }
                assert_eq!(self.query.read(cx).text(), "TEST");
                assert!(self.find.read(cx).text().is_empty());
                assert_eq!(log.filtered_position(), Some(0));
                assert_eq!(file.file.path, std::path::Path::new("file.txt"));
                return true;
            }
            if !file.merge || self.patch.is_none() {
                return false;
            }
            assert!(self.query.read(cx).text().is_empty());
            assert_eq!(log.parents.len(), 2);
            let parent = usize::from(phase != 45);
            assert_eq!(log.parent, parent);
            assert_eq!(
                file.parent_oid.as_ref(),
                Some(&log.parents[parent].parent_oid)
            );
            assert_eq!(
                file.file.path,
                std::path::Path::new(["nested/second.txt", "file.txt"][parent])
            );
            match phase {
                45 => self.select_log_parent(1, cx),
                46 => self.find.update(cx, |f, cx| f.set_text("BASE".into(), cx)),
                _ => assert_eq!(
                    self.patch.as_ref().unwrap().selected_text().as_deref(),
                    Some("base")
                ),
            }
            return true;
        }
        assert_eq!(file.file.path, std::path::Path::new("file.txt"));
        let key = match phase {
            21 => {
                w.activate_window();
                self.log_file_focus.focus(w, cx);
                "menu"
            }
            22 => {
                assert!(self.menu.is_some());
                "down"
            }
            23 => "up",
            24 => {
                assert!(self.menu.is_some());
                "escape"
            }
            25 => {
                assert!(self.menu.is_none());
                "shift-f10"
            }
            26 => "enter",
            28 => {
                assert!(self.menu.is_none());
                w.activate_window();
                self.log_file_focus.focus(w, cx);
                "ctrl-d"
            }
            30 => {
                w.activate_window();
                self.log_file_focus.focus(w, cx);
                "f10"
            }
            31 => {
                assert_eq!(self.menu.as_ref().and_then(|m| m.section), Some(0));
                let buttons = self.menu_bounds.borrow();
                assert_eq!(buttons.len(), 5);
                assert!(buttons[0].size.width < buttons[4].size.width);
                let position = buttons[1].center();
                w.defer(cx, move |w, cx| {
                    w.dispatch_event(
                        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position,
                            ..Default::default()
                        }),
                        cx,
                    );
                });
                return true;
            }
            32 => {
                assert_eq!(self.menu.as_ref().and_then(|m| m.section), Some(1));
                "right"
            }
            33 => {
                assert_eq!(self.menu.as_ref().and_then(|m| m.section), Some(2));
                "alt-g"
            }
            34 => {
                assert_eq!(self.menu.as_ref().and_then(|m| m.section), Some(3));
                "down"
            }
            35 => "enter",
            36 => {
                assert!(self.menu.is_none());
                assert!(self.query.focus_handle(cx).is_focused(w));
                "ctrl-f"
            }
            37 => {
                assert!(self.find.focus_handle(cx).is_focused(w));
                self.find.update(cx, |f, cx| f.set_text("BASE".into(), cx));
                return true;
            }
            38 => {
                assert!(matches!(
                    self.search_status(cx),
                    search_nav::Status::Matches(1, 1)
                ));
                assert_eq!(
                    self.patch.as_ref().unwrap().selected_text().as_deref(),
                    Some("base")
                );
                "shift-enter"
            }
            39 => {
                assert!(matches!(
                    self.search_status(cx),
                    search_nav::Status::Matches(1, 1)
                ));
                self.execute(Item::Split, w, cx);
                assert_eq!(
                    self.patch.as_ref().unwrap().selected_text().as_deref(),
                    Some("base")
                );
                self.find.update(cx, |f, cx| f.set_text("TEST".into(), cx));
                return true;
            }
            40 => {
                assert!(self.history_hits());
                assert!(matches!(
                    self.search_status(cx),
                    search_nav::Status::Matches(1, 1)
                ));
                "enter"
            }
            41 => {
                if self.patch.is_none() {
                    return false;
                }
                assert!(self.history_hits());
                self.find.update(cx, TextField::reset);
                self.query.focus_handle(cx).focus(w, cx);
                self.query.update(cx, |f, cx| f.set_text("TEST".into(), cx));
                return true;
            }
            42 => {
                assert!(matches!(self.search_status(cx), search_nav::Status::Idle));
                assert_eq!(self.log.as_ref().unwrap().filtered_position(), Some(0));
                "shift-f3"
            }
            43 => {
                assert_eq!(self.log.as_ref().unwrap().filtered_position(), Some(0));
                return true;
            }
            _ => unreachable!(),
        };
        w.defer(cx, move |w, cx| {
            assert!(
                w.dispatch_keystroke(gpui::Keystroke::parse(key).unwrap(), cx),
                "{key}"
            );
        });
        true
    }

    fn selected_commit(&self) -> Option<&Commit> {
        let log = self.log.as_ref()?;
        log.commits.get(log.selected?)
    }

    fn focused_search(&self, window: &Window, cx: &App) -> Option<&Entity<TextField>> {
        [&self.query, &self.find]
            .into_iter()
            .find(|field| field.focus_handle(cx).is_focused(window))
    }

    fn file_state(&self, cx: &App) -> Option<FileState> {
        let log = self.log.as_ref()?;
        let file = log.selected_file.as_ref()?;
        let owner = self.owner.upgrade()?;
        let view = owner.read(cx);
        let mut state = file.state(view);
        state.active = view.active_worktree() == Some(&log.target) && view.overlay.is_none();
        state.writable &= log.selection.len() == 1;
        Some(state)
    }

    fn run_diff_command(
        &self,
        command: EditCommand,
        side: Option<history::DiffSelectionSide>,
        cx: &mut Context<Self>,
    ) {
        let Some(patch) = &self.patch else { return };
        match command {
            EditCommand::Copy => {
                if let Some(text) = patch.selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            EditCommand::SelectAll => {
                if let Some(side) = side {
                    patch.select_all_for_side(side);
                } else {
                    patch.select_all_diff(self.split);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn open_editor_menu(&mut self, side: usize, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.set_search_side(side, cx);
        if let Some(editor) = self.edit.as_ref().and_then(|edit| edit.pane(side)) {
            self.menu = Some(window_menu::Popup::for_editor(
                side,
                position,
                editor.read(cx),
                &[Item::TakeLeft, Item::TakeRight, Item::Find, Item::Save],
                cx,
            ));
            cx.notify();
        }
    }

    fn show_file_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(state) = self.file_state(cx) {
            self.menu = Some(window_menu::Popup::for_log_file(position, state));
            cx.notify();
        }
    }

    fn run_file_action(&self, action: FileAction, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_ref() else { return };
        let Some(file) = log.selected_file.as_ref() else {
            return;
        };
        if !self.file_state(cx).is_some_and(|s| action.enabled(s)) {
            return;
        }
        if let Some(command) = action.copy_command() {
            commands::copy_path(command, &log.target.root, &file.file.path, cx);
            return;
        }
        if action == FileAction::Log {
            let next = Log::new(log.target.clone(), Some(file.file.path.clone()));
            let revision = file.oids.first().cloned();
            let _ = self
                .owner
                .update(cx, |owner, cx| owner.open_log_window(next, revision, 0, cx));
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let Some(handle) = owner.read(cx).main_window else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            owner.update(cx, |view, cx| {
                if view.overlay.is_none() && view.active_worktree() == Some(&log.target) {
                    if action != FileAction::Show {
                        window.activate_window();
                    }
                    file.run(action, view, window, cx);
                }
            });
        });
    }

    fn move_file(&mut self, key: super::list_keys::Move, cx: &mut Context<Self>) {
        let Some(log) = self.log.as_ref() else { return };
        let Some(next) = key.reveal(&self.log_file_scroll, log.file, log.files().len()) else {
            return;
        };
        if log.file != Some(next) {
            self.results.in_history = false;
            self.select_file(next, cx);
        } else {
            cx.notify();
        }
    }

    fn load_patch(
        &mut self,
        path: PathBuf,
        labels: (String, String),
        read: impl FnOnce() -> Result<Source, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.patch = None;
        self.labels = labels;
        if self
            .menu
            .as_ref()
            .and_then(window_menu::Popup::diff_side)
            .is_some()
        {
            self.menu = None;
        }
        self.patch_loaded(cx);
        self.block = None;
        self.scroll = UniformListScrollHandle::new();
        self.message = tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION).into();
        let task = cx.background_spawn(async move {
            let source = read()?;
            let text: &str = match &source {
                Source::Working(diff) => &diff.text,
                Source::History(text) => text,
                Source::Log(text) => text,
            };
            Ok::<_, String>(history::PatchData::parse(
                text,
                Some(&path),
                code_style::tab_size(),
            ))
        });
        self.pending = Some(cx.spawn(async move |weak, cx| {
            let data = task.await;
            let _ = weak.update(cx, |view, cx| {
                match data {
                    Ok(data) => {
                        let (patch, job) = data.finish();
                        let patch = Rc::new(patch);
                        if let Some(job) = job {
                            job.schedule(&patch, cx);
                        }
                        view.patch = Some(patch);
                        view.patch_loaded(cx);
                    }
                    Err(error) => view.message = error,
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn jump(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(patch) = &self.patch else { return };
        let blocks = if self.split {
            &patch.visible_diff_blocks
        } else {
            &patch.unified_diff_blocks
        };
        if blocks.is_empty() {
            return;
        }
        let i = match (self.block, next) {
            (None, true) => 0,
            (None, false) => blocks.len() - 1,
            (Some(i), true) => (i + 1) % blocks.len(),
            (Some(i), false) => (i + blocks.len() - 1) % blocks.len(),
        };
        self.block = Some(i);
        self.scroll
            .scroll_to_item(blocks[i].start_row, ScrollStrategy::Center);
        cx.notify();
    }

    fn log_panel(&self, log: &Log, viewport: Pixels, cx: &mut Context<Self>) -> Div {
        let file_state_cell = |text| state_cell(text, px(144.), 0.34);
        let (refs, details) = if log.refs.is_empty() {
            (
                None,
                self.panes.column(
                    "inspector-files-width",
                    viewport,
                    viewport * LOG_DETAILS_FRACTION,
                    px(188.),
                    px(248.),
                ),
            )
        } else {
            let (left, right) = self.panes.columns(
                viewport,
                ("inspector-refs", LOG_REFS_FRACTION, px(144.)),
                ("inspector-details", LOG_DETAILS_FRACTION, px(188.)),
                px(248.),
            );
            (Some(left), right)
        };
        let width = viewport
            - refs.map_or(px(0.), |r| r.width + SPLITTER_THICKNESS)
            - details.width
            - SPLITTER_THICKNESS;
        let (format, refs_right) = self
            .owner
            .upgrade()
            .map(|owner| {
                let view = owner.read(cx);
                (view.commit_time_format, view.graph_refs_right)
            })
            .unwrap_or_default();
        let graph = if log.visible.is_none() {
            log.graph.clone()
        } else {
            None
        };
        let mut columns =
            history::LogColumns::new(width, graph, format, refs_right, log.stashes.clone());
        if let Some(owner) = self.owner.upgrade() {
            columns.review_info(&owner.read(cx).workspace.repo_ops, Some(&log.target));
        }
        columns.tag_groups = Some(log.tag_groups.clone());
        let header = columns.header(
            cx,
            |view, format, cx| {
                let _ = view
                    .owner
                    .update(cx, |v, cx| v.set_commit_time_format(format, cx));
                cx.notify();
            },
            |view, cx| {
                let _ = view
                    .owner
                    .update(cx, DesktopView::toggle_graph_refs_position);
            },
        );
        let commits = columns
            .list(
                "inspector-history",
                &log.commits,
                log.visible.as_ref().map_or(log.commits.len(), Vec::len),
                &self.log_scroll,
                cx,
                |view, index, row| {
                    let log = view.log.as_ref()?;
                    let source = match &log.visible {
                        Some(visible) => *visible.get(index)?,
                        None => index,
                    };
                    let commit = log.commits.get(source)?;
                    Some(row.commit(
                        commit,
                        source,
                        log.selection.contains(&source),
                        log.visible_refs(commit),
                    ))
                },
            )
            .h_full();
        let files = uniform_list(
            "inspector-files",
            log.files().len(),
            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                let log = view.log.as_ref().unwrap();
                range
                    .map(|i| {
                        let f = &log.files()[i];
                        let (status, color) = revision_status(&f.status);
                        let path = f.previous_path.as_ref().map_or_else(
                            || f.path.display().to_string(),
                            |previous| format!("{} → {}", previous.display(), f.path.display()),
                        );
                        let state = file_state_cell(gpui::SharedString::from(status.clone()))
                            .text_color(rgb(color))
                            .id(("inspect-file-state", i))
                            .tooltip(tooltip(status.clone()));
                        #[cfg(all(test, windows))]
                        let state = state.when(i == 0, |cell| {
                            super::repo_tabs::native_test::track_as(
                                cell,
                                "inspect-first-file-state".into(),
                            )
                        });
                        div()
                            .id(("inspect-file", i))
                            .role(Role::ListItem)
                            .aria_label(format!("{path} {status}"))
                            .aria_selected(log.file == Some(i))
                            .h(px(26.))
                            .w_full()
                            .px(px(8.))
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .when(log.file == Some(i), |r| r.bg(rgb(theme().active)))
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(super::file_icons::file_type_icon(&f.path))
                                    .child(
                                        elide(path.clone())
                                            .flex_1()
                                            .text_color(rgb(color))
                                            .when(f.status.starts_with('D'), |name| {
                                                name.line_through()
                                            })
                                            .id(("inspect-file-name", i))
                                            .tooltip(tooltip(path)),
                                    ),
                            )
                            .child(state)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.log_file_focus.focus(w, cx);
                                v.results.in_history = false;
                                v.select_file(i, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |v, event: &gpui::MouseDownEvent, w, cx| {
                                    if !v.log.as_ref().is_some_and(|log| i < log.files().len()) {
                                        return;
                                    }
                                    v.log_file_focus.focus(w, cx);
                                    if v.log.as_ref().and_then(|log| log.file) != Some(i) {
                                        v.results.in_history = false;
                                        v.select_file(i, cx);
                                    }
                                    v.show_file_menu(event.position, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scrollbar(&self.log_file_scroll)
        .flex_1()
        .w_full()
        .min_h_0();
        let summary = div()
            .id("inspector-summary-scroll")
            .flex_1()
            .min_h_0()
            .scrollable_y()
            .when(log.selection.len() > 1, |col| {
                col.child(self.selection_summary(log))
            })
            .when_some(
                log.selected.filter(|_| log.selection.len() == 1),
                |col, i| {
                    let commit = &log.commits[i];
                    col.child(
                        div()
                            .px(px(8.))
                            .py(px(4.))
                            .flex_shrink_0()
                            .min_w_0()
                            .child(elide(commit.subject.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        text_button(
                                            "log-copy-hash",
                                            history::short_oid(&commit.oid).to_owned(),
                                            false,
                                        )
                                        .aria_label(tr!(LOG_COPY_COMMIT_HASH))
                                        .tooltip(tooltip(commit.oid.clone()))
                                        .on_click(
                                            cx.listener(|view, _, w, cx| {
                                                view.execute(Item::CopyHash, w, cx)
                                            }),
                                        ),
                                    )
                                    .child(super::history::author_avatar(commit, 18.))
                                    .child(
                                        elide(format!("{} · {}", commit.author, commit.date))
                                            .text_color(rgb(theme().muted)),
                                    ),
                            ),
                    )
                },
            )
            .when(!log.parents.is_empty(), |col| {
                col.child(div().flex().flex_wrap().gap(px(4.)).px(px(8.)).children(
                    log.parents.iter().enumerate().map(|(i, parent)| {
                        text_button(
                            ("log-parent", i),
                            tr_format!(
                                CommonParent,
                                num = parent.parent_index,
                                commit = history::short_oid(&parent.parent_oid)
                            ),
                            log.parent == i,
                        )
                        .h(px(24.))
                        .on_click(cx.listener(move |view, _, _, cx| view.select_log_parent(i, cx)))
                    }),
                ))
            });
        let state_header =
            file_state_cell(tr!(WORKFLOW_FILE_STATE).into()).id("inspect-state-header");
        #[cfg(all(test, windows))]
        let state_header = super::repo_tabs::native_test::track(state_header);
        let changed = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(rgb(theme().muted))
                    .child(tr!(LOG_CHANGED_FILES)),
            )
            .when(!log.files().is_empty(), |panel| {
                panel.child(
                    div()
                        .h(px(26.))
                        .pl(px(8.))
                        .pr(px(8.) + super::scrollbar::WIDTH)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_color(rgb(theme().muted))
                        .bg(rgb(theme().panel))
                        .child(elide(tr!(COMMIT_FORM_NAME)).flex_1())
                        .child(state_header),
                )
            })
            .child(
                div()
                    .id("inspector-changed-files")
                    .role(Role::List)
                    .aria_label(tr!(LOG_CHANGED_FILES))
                    .key_context(if self.menu.is_some() {
                        "InspectorFiles MenuOpen"
                    } else {
                        "InspectorFiles RowEdges"
                    })
                    .track_focus(&self.log_file_focus)
                    .tab_index(0)
                    .on_action(
                        cx.listener(|v, key: &super::list_keys::Move, _, cx| v.move_file(*key, cx)),
                    )
                    .on_action(cx.listener(|v, _: &workflow::NextFile, _, cx| {
                        v.move_file(super::list_keys::Move::Down, cx)
                    }))
                    .on_action(cx.listener(|v, _: &workflow::PreviousFile, _, cx| {
                        v.move_file(super::list_keys::Move::Up, cx)
                    }))
                    .on_action(cx.listener(|v, _: &workflow::FilePopup, _, cx| {
                        let Some(index) = v.log.as_ref().and_then(|l| l.file) else {
                            return;
                        };
                        v.show_file_menu(row_menu_anchor(&v.log_file_scroll, index), cx);
                    }))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(files),
            );
        let detail_content = if log.selection.is_empty() {
            changed
        } else {
            let height = if log.parents.is_empty() && log.selection.len() != 2 {
                px(60.)
            } else {
                px(88.)
            };
            self.panes.rows(
                "inspector-summary",
                tr!(LOG_DETAILS),
                height,
                summary,
                changed,
                cx,
            )
        };
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .when_some(refs, |row, refs| {
                row.child(self.ref_panel(log, cx).w(refs.width))
                    .child(refs.after(tr!(BRANCH_MENU_BRANCHES_TAGS), cx))
            })
            .child(
                div()
                    .id("log-graph-list")
                    .role(Role::List)
                    .key_context(if self.menu.is_some() {
                        "InspectorGraph MenuOpen"
                    } else {
                        "InspectorGraph"
                    })
                    .track_focus(&self.log_graph_focus)
                    .on_action(cx.listener(|v, edge: &LogEdge, _, cx| {
                        let Some(log) = v.log.as_mut() else {
                            return;
                        };
                        let direction = if edge.end {
                            HistoryMove::Last
                        } else {
                            HistoryMove::First
                        };
                        if !edge.extend && log.visible.is_none() && log.window.can_move(direction) {
                            v.page_log(direction, cx);
                        } else if let Some(target) = log.edge_target(edge) {
                            log.paging = None;
                            v.select_nodes(target, false, edge.extend, cx);
                        }
                    }))
                    .on_action(cx.listener(|v, _: &LogSelectAll, _, cx| {
                        let Some(log) = v.log.as_mut() else { return };
                        let Some(first) =
                            log.visible.as_ref().map_or(Some(0), |r| r.first().copied())
                        else {
                            return;
                        };
                        let Some(last) = log.visible.as_ref().map_or_else(
                            || log.commits.len().checked_sub(1),
                            |r| r.last().copied(),
                        ) else {
                            return;
                        };
                        log.anchor = Some(first);
                        v.select_nodes(last, false, true, cx);
                    }))
                    .on_action(
                        cx.listener(|v, _: &LogExtendNext, _, cx| v.step_commit(1, true, cx)),
                    )
                    .on_action(
                        cx.listener(|v, _: &LogExtendPrev, _, cx| v.step_commit(-1, true, cx)),
                    )
                    .on_action(
                        cx.listener(|v, _: &LogSelectNext, _, cx| v.step_commit(1, false, cx)),
                    )
                    .on_action(
                        cx.listener(|v, _: &LogSelectPrev, _, cx| v.step_commit(-1, false, cx)),
                    )
                    .on_action(cx.listener(|v, _: &ListPageUp, w, cx| {
                        v.step_commit(history::log_page(&v.log_scroll, w, false), false, cx)
                    }))
                    .on_action(cx.listener(|v, _: &ListPageDown, w, cx| {
                        v.step_commit(history::log_page(&v.log_scroll, w, true), false, cx)
                    }))
                    .on_action(cx.listener(|v, _: &workflow::FilePopup, _, cx| {
                        let Some(log) = &v.log else { return };
                        let Some(index) = log.filtered_position().or(log.selected) else {
                            return;
                        };
                        v.show_commit_menu(row_menu_anchor(&v.log_scroll, index), None, cx)
                    }))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(header)
                    .child(commits),
            )
            .child(details.before(tr!(LOG_DETAILS), cx))
            .child(
                div()
                    .w(details.width)
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(detail_content),
            )
    }
}

impl MenuHost for Inspector {
    fn active_menu(&mut self) -> &mut Option<window_menu::Popup> {
        &mut self.menu
    }
    fn run_item(
        &mut self,
        item: Item,
        menu: Option<window_menu::Popup>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match item {
            Item::Editor(side, command, true) => {
                if let Some(editor) = self.edit.as_ref().and_then(|edit| edit.pane(side)) {
                    window_menu::run_editor_command(editor, command, w, cx);
                }
            }
            Item::Diff(side, command, true) => self.run_diff_command(command, Some(side), cx),
            Item::CopyLine(side, row) => {
                if let Some(text) = self.patch.as_ref().and_then(|p| p.code_line_at(side, row)) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            Item::LogStash(action, true) => {
                if let Some(entry) = menu.as_ref().and_then(|m| m.stash.as_deref()) {
                    self.run_stash_action(entry, action, cx);
                }
            }
            Item::LogStash(_, false) => {}
            Item::HiddenRef(index) => {
                if let (Some(menu), Some(log)) = (menu, &self.log)
                    && let Some((position, reference)) = log.hidden_menu_target(&menu, index)
                {
                    self.show_commit_menu(position, reference, cx);
                }
            }
            Item::Changed(action) => self.run_file_action(action, cx),
            Item::Save => self.save_compare(w, cx),
            Item::Reload if self.log.is_some() => self.reload_log(false, cx),
            Item::Reload => self.reload_working(cx),
            Item::Close => {
                if self.can_close(cx) {
                    w.remove_window();
                }
            }
            Item::CopyHash
            | Item::CopyMessage
            | Item::LogWorking
            | Item::LogAt
            | Item::LogCompare
            | Item::LogSelectBase
            | Item::LogCompareBase
            | Item::LogPick
            | Item::LogRevert
            | Item::LogReset
            | Item::LogReuseMessage
            | Item::LogComments
            | Item::LogAuthor
            | Item::LogRebase
            | Item::LogTag
            | Item::LogBranch
            | Item::LogUndo
            | Item::LogPush
            | Item::LogRef(_, _) => {
                self.run_graph_action(item, menu.as_ref().and_then(|m| m.branch_for(item)), cx)
            }
            Item::FindCommit => self.query.focus_handle(cx).focus(w, cx),
            Item::Find => self.find.focus_handle(cx).focus(w, cx),
            Item::FindNext | Item::FindPrevious => self.search(Some(item == Item::FindNext), w, cx),
            Item::TakeLeft => self.take_draft_block(0, w, cx),
            Item::TakeRight => self.take_draft_block(1, w, cx),
            Item::Copy | Item::SelectAll if self.log.is_some() || self.edit.is_none() => {
                let command = if item == Item::Copy {
                    EditCommand::Copy
                } else {
                    EditCommand::SelectAll
                };
                if let Some(field) = self.focused_search(w, cx) {
                    field.update(cx, |field, cx| field.run_edit_command(command, w, cx));
                } else {
                    self.run_diff_command(command, None, cx);
                }
            }
            Item::Undo | Item::Redo | Item::Cut | Item::Paste | Item::SelectAll => {
                if let Some(editor) = self.edit.as_ref().and_then(|edit| edit.pane(edit.active)) {
                    editor.focus_handle(cx).focus(w, cx);
                    item.dispatch_editor(w, cx);
                }
            }
            Item::Copy => {
                if self
                    .edit
                    .as_ref()
                    .and_then(|edit| edit.pane(edit.active))
                    .is_some_and(|e| e.focus_handle(cx).is_focused(w))
                {
                    w.dispatch_action(Box::new(code_editor::Copy), cx);
                } else {
                    self.run_diff_command(EditCommand::Copy, None, cx);
                }
            }
            Item::Previous | Item::Next => {
                if !self.jump_draft_block(item == Item::Next, w, cx) {
                    self.jump(item == Item::Next, cx);
                }
            }
            Item::Split => {
                self.split = !self.split;
                let _ = self.owner.update(cx, |view, _| {
                    let preference = if self.log.is_some() {
                        &mut view.log_window_diff_side_by_side
                    } else {
                        &mut view.compare_window_diff_side_by_side
                    };
                    *preference = Some(self.split);
                    view.save_preferences();
                });
                self.block = None;
                if let Some(patch) = &self.patch {
                    patch.selection.clear();
                }
                self.refresh_diff(cx);
            }
            _ => {}
        }
    }
}

impl Render for Inspector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(menu) = &mut self.menu
            && let Some(owner) = self.owner.upgrade()
        {
            let view = owner.read(cx);
            menu.refresh_branch_actions(|target, action| target.enabled(action, view));
        }
        let weak = cx.weak_entity();
        let selection = self.patch.as_ref().map(|patch| history::DiffSelectionHost {
            focus: patch.focus_handle(cx).clone(),
            on_activate: Rc::new(move |patch, w, cx| patch.focus_handle(cx).focus(w, cx)),
            on_context_menu: Rc::new(move |patch, side, row, position, _, cx| {
                let _ = weak.update(cx, |v, cx| {
                    v.menu = Some(window_menu::Popup::for_diff(position, &patch, side, row));
                    cx.notify();
                });
            }),
        });
        let log = self.log.is_some();
        let search = self.focused_search(window, cx);
        let root = div()
            .key_context(if log {
                "Inspector InspectorLog"
            } else if self.focus.is_focused(window) && self.patch.is_some() && self.menu.is_none() {
                "Inspector DiffList RowLines ContextMenuTarget"
            } else {
                "Inspector"
            })
            .track_focus(&self.focus)
            .when(!log && self.focus.is_focused(window), |root| {
                root.when_some(
                    selection.clone().zip(self.patch.clone()),
                    |root, (host, patch)| {
                        let split = self.split;
                        root.on_action(move |_: &workflow::FilePopup, w, cx| {
                            host.open_keyboard_menu(&patch, split, w, cx);
                        })
                    },
                )
                .on_action(
                    cx.listener(|v, key: &super::list_keys::Move, w, _| key.scroll(&v.scroll, w)),
                )
                .on_action(cx.listener(|v, _: &ListPageUp, w, _| {
                    history::scroll_diff_page(&v.scroll, false, w)
                }))
                .on_action(cx.listener(|v, _: &ListPageDown, w, _| {
                    history::scroll_diff_page(&v.scroll, true, w)
                }))
            })
            .flex()
            .flex_col()
            .size_full()
            .text_size(px(13.))
            .bg(rgb(theme().panel))
            .text_color(rgb(theme().text))
            .on_action(cx.listener(|v, _: &Quit, w, cx| {
                if v.can_close(cx) {
                    w.remove_window()
                }
            }))
            .on_action(cx.listener(|v, _: &Dismiss, w, cx| {
                if v.menu.take().is_some() {
                    cx.notify();
                } else if v.find.focus_handle(cx).is_focused(w)
                    || v.query.focus_handle(cx).is_focused(w)
                {
                    if v.log.is_some() {
                        v.log_graph_focus.focus(w, cx);
                    } else {
                        v.focus.focus(w, cx);
                    }
                } else if v.can_close(cx) {
                    w.remove_window()
                }
            }))
            .on_action(cx.listener(|v, _: &SaveFile, w, cx| v.save_compare(w, cx)))
            .on_action(cx.listener(|v, _: &workflow::FocusDiffSearch, w, cx| {
                v.find.focus_handle(cx).focus(w, cx)
            }))
            .on_action(cx.listener(|v, _: &workflow::FindNext, w, cx| v.search(Some(true), w, cx)))
            .on_action(
                cx.listener(|v, _: &workflow::FindPrevious, w, cx| v.search(Some(false), w, cx)),
            )
            .on_action(cx.listener(|view, _: &DiffSelectAll, _, cx| {
                let side = view.menu.take().and_then(|menu| menu.diff_side());
                view.run_diff_command(EditCommand::SelectAll, side, cx);
            }))
            .on_action(cx.listener(|view, _: &DiffCopy, _, cx| {
                if view.menu.take().is_some() {
                    cx.notify();
                }
                view.run_diff_command(EditCommand::Copy, None, cx);
            }));
        let root = window_menu::with_menu(
            panes::track(root, cx),
            self.menu.clone(),
            window.viewport_size(),
            if log {
                WindowKind::LogGraph
            } else {
                WindowKind::Compare
            },
            &self.menu_bounds,
            window_menu::Availability {
                log,
                has_commit: self.selected_commit().is_some(),
                has_diff: self.patch.is_some(),
                can_copy: search.map_or_else(
                    || {
                        self.patch
                            .as_ref()
                            .is_some_and(|patch| patch.selection.has_selection())
                    },
                    |field| field.read(cx).edit_command_enabled(EditCommand::Copy),
                ),
                can_select_all: search.map_or_else(
                    || self.patch.is_some(),
                    |field| field.read(cx).edit_command_enabled(EditCommand::SelectAll),
                ),
                file: self.menu.as_ref().and_then(|_| self.file_state(cx)),
                save: self.edit.as_ref().is_some_and(|edit| edit.can_save(cx)),
                graph: self.graph_state(cx),
                reload: log || self.can_reload_working(cx),
                take_block: self.can_take_block(),
                edit_text: self.edit.as_ref().is_some_and(|edit| edit.index.is_some()),
            },
            cx,
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .p(px(6.))
                .gap(px(8.))
                .when(self.log.is_none(), |bar| {
                    bar.child(
                        command_button(
                            "compare-save",
                            tr!(COMMON_SAVE),
                            false,
                            self.edit.as_ref().is_some_and(|edit| edit.can_save(cx)),
                        )
                        .on_click(cx.listener(|view, _, w, cx| view.save_compare(w, cx))),
                    )
                    .child(
                        command_button(
                            "compare-reload",
                            tr!(WORKFLOW_RELOAD),
                            false,
                            self.can_reload_working(cx),
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.reload_working(cx))),
                    )
                })
                .child(
                    text_button("inspector-prev", tr!(COMMON_PREVIOUS_DIFFERENCE), false)
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Previous, w, cx))),
                )
                .child(
                    text_button("inspector-next", tr!(COMMON_NEXT_DIFFERENCE), false)
                        .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Next, w, cx))),
                )
                .when(
                    self.edit.as_ref().is_none_or(|edit| edit.index.is_none()),
                    |bar| {
                        bar.child(
                            text_button(
                                "inspector-split",
                                tr!(ACTION_TOGGLE_SPLIT_UNIFIED_DIFF),
                                self.split,
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.execute(Item::Split, w, cx))),
                        )
                    },
                )
                .when_some(
                    self.edit.as_ref().filter(|edit| edit.index.is_some()),
                    |bar, edit| {
                        let can_take = self.can_take_block();
                        bar.child(
                            command_button(
                                "compare-take-left",
                                tr!(COMPARE_TAKE_LEFT),
                                false,
                                can_take,
                            )
                            .when(can_take, |button| {
                                button.on_click(
                                    cx.listener(|v, _, w, cx| v.execute(Item::TakeLeft, w, cx)),
                                )
                            }),
                        )
                        .child(
                            command_button(
                                "compare-take-right",
                                tr!(COMPARE_TAKE_RIGHT),
                                false,
                                can_take,
                            )
                            .when(can_take, |button| {
                                button.on_click(
                                    cx.listener(|v, _, w, cx| v.execute(Item::TakeRight, w, cx)),
                                )
                            }),
                        )
                        .when_some(edit.current_block, |bar, index| {
                            bar.child(format!("{}/{}", index + 1, edit.blocks.len()))
                        })
                    },
                )
                .child(
                    div()
                        .key_context("DiffSearch")
                        .flex_1()
                        .min_w_0()
                        .child(self.find.clone()),
                )
                .child(
                    search_nav::case_button(self.find_case).on_click(cx.listener(|v, _, w, cx| {
                        v.find_case = !v.find_case;
                        v.search(None, w, cx);
                    })),
                )
                .when(self.history_hits(), |row| {
                    row.child(div().text_size(px(12.)).child(tr!(WORKFLOW_HISTORY)))
                })
                .child(search_nav::controls(
                    "diff-nav",
                    self.search_status(cx),
                    |v, forward, w, cx| v.search(Some(forward), w, cx),
                    cx,
                )),
        )
        .when_some(self.log.as_ref(), |root, log| {
            let git_ready = !self.graph_state(cx).git_unavailable;
            root.child(
                div()
                    .h(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px(px(6.))
                    .gap(px(8.))
                    .key_context("DiffSearch")
                    .on_action(cx.listener(|v, _: &workflow::FindNext, _, cx| {
                        v.step_commit_filter(true, cx)
                    }))
                    .on_action(cx.listener(|v, _: &workflow::FindPrevious, _, cx| {
                        v.step_commit_filter(false, cx)
                    }))
                    .when_some(self.working_count(cx), |row, count| {
                        row.child(
                            command_button(
                                "log-working-tree",
                                format!("{} ({count})", tr!(COMMIT_WORKING_TREE)),
                                false,
                                git_ready,
                            )
                            .when(git_ready, |b| {
                                b.on_click(
                                    cx.listener(|v, _, w, cx| v.execute(Item::LogWorking, w, cx)),
                                )
                            }),
                        )
                    })
                    .when(log.path.is_none() && log.window.more, |row| {
                        let git_ready = git_ready && log.paging.is_none();
                        row.child(
                            command_button("log-more", tr!(LOG_LOAD_EARLIER), false, git_ready)
                                .when(git_ready, |b| {
                                    b.on_click(cx.listener(|v, _, _, cx| v.reload_log(true, cx)))
                                }),
                        )
                    })
                    .when_some(
                        if log.paging.is_some() {
                            Some(tr!(COMMON_LOADING_ACTION).to_owned())
                        } else {
                            history::history_range(&log.window, log.branch_page.len())
                        },
                        |row, status| {
                            row.child(
                                elide(status)
                                    .max_w(gpui::relative(0.25))
                                    .text_color(rgb(theme().muted)),
                            )
                        },
                    )
                    .when_some(log.history_revision(), |row, refs| {
                        let names = refs
                            .lines()
                            .map(branches::short_branch_display)
                            .collect::<Vec<_>>()
                            .join(", ");
                        row.child(
                            elide(names)
                                .max_w(gpui::relative(0.25))
                                .text_color(rgb(theme().muted)),
                        )
                    })
                    .child(div().flex_1().min_w_0().child(self.query.clone()))
                    .when_some(log.visible.as_ref(), |row, visible| {
                        row.child(search_nav::controls(
                            "log-nav",
                            search_nav::Status::at(log.filtered_position(), visible.len()),
                            |v, forward, _, cx| v.step_commit_filter(forward, cx),
                            cx,
                        ))
                    }),
            )
        })
        .children(self.edit_controls(cx));
        let viewport = window.viewport_size().width;
        let diff = self
            .render_draft_comparison(viewport, cx)
            .unwrap_or_else(|| {
                div().flex().flex_1().min_h_0().min_w_0().child(
                    div().flex().flex_col().flex_1().min_w_0().min_h_0().child(
                        if let Some(patch) = &self.patch {
                            history::render_patch_view_with_options(
                                "inspector-diff",
                                patch.clone(),
                                self.split,
                                &self.scroll,
                                &self.labels.0,
                                &self.labels.1,
                                None,
                                None,
                                selection,
                            )
                        } else if let Some(parent) = self
                            .log
                            .as_ref()
                            .and_then(|log| log.missing_parent.as_ref())
                        {
                            history::missing_parent_panel(parent, cx, |view, cx| {
                                if let Some(index) = view.log.as_ref().and_then(|log| log.selected)
                                {
                                    view.select_commit(index, cx);
                                }
                            })
                            .into_any_element()
                        } else {
                            empty(self.message.clone()).into_any_element()
                        },
                    ),
                )
            });
        root.child(if let Some(log) = self.log.as_ref() {
            self.panes.rows(
                "inspector-graph",
                tr!(LOG_GRAPH),
                gpui::relative(0.46),
                self.log_panel(log, viewport, cx),
                diff,
                cx,
            )
        } else {
            diff
        })
    }
}
