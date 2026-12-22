//! Repository-level navigation. A tab owns only a bookmark; mutable Git state
//! always goes through Workspace and is validated again on activation.
use super::*;

#[cfg(all(test, windows))]
pub(super) mod native_test;
use gpui::{
    Bounds, ScrollEvent, canvas, fill, linear_color_stop, linear_gradient, point, rgba, size,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct Switch {
    pub target: Option<WorktreeTarget>,
    pub group: Option<Option<GroupId>>,
    pub keep: bool,
    pub closing: Arc<[WorktreeTarget]>,
    pub locate: Option<String>,
    pub panel: Option<Panel>,
    sync: Option<RepoSyncRequest>,
}

#[derive(Clone, Debug)]
pub(super) struct RepoSyncRequest {
    pub direction: SyncDirection,
    pub branch_ref: OsString,
    pub upstream: Option<String>,
}

impl RepoSyncRequest {
    fn matches(&self, repo: &githalo::workspace::RepoRow) -> bool {
        repo.branch_ref() == Some(self.branch_ref.as_os_str())
            && repo.upstream == self.upstream
            && remote_sync_counts(repo).is_some_and(|counts| self.direction.count(counts) > 0)
    }
}

#[derive(Clone)]
struct ViewState {
    panel: Panel,
    filter: Option<String>,
    selected: Option<String>,
    limit: usize,
    query: String,
    files_query: String,
    other_history: super::history::InactiveHistory,
    file_options: githalo::project_files::search::FileOptions,
    branches: String,
    collapsed: HashSet<String>,
    branch_key: Option<String>,
    only_favorites: bool,
    log_scroll: UniformListScrollHandle,
    branch_scroll: UniformListScrollHandle,
    working_filter: daily::WorkingFilter,
    working_selection: Option<(githalo::staging::DiffSide, PathBuf)>,
    working_query: String,
    working_collapsed: HashSet<String>,
    before_filter: Option<HashSet<String>>,
    working_scroll: UniformListScrollHandle,
    split_scroll: [UniformListScrollHandle; 2],
    stash: StashSubTab,
    task_active: bool,
    graph_worktree: bool,
    project_path: Option<PathBuf>,
    project_filter: String,
    project_scroll: UniformListScrollHandle,
    diff_path: Option<PathBuf>,
    diff_parent: Option<String>,
    expanded: bool,
}
impl Default for ViewState {
    fn default() -> Self {
        Self {
            panel: Panel::Repositories,
            filter: Some("HEAD".to_owned()),
            selected: None,
            limit: githalo::history::RECENT_LIMIT,
            query: String::new(),
            files_query: String::new(),
            other_history: Default::default(),
            file_options: Default::default(),
            branches: String::new(),
            collapsed: Default::default(),
            branch_key: Some("head".to_owned()),
            only_favorites: false,
            log_scroll: Default::default(),
            branch_scroll: Default::default(),
            working_filter: Default::default(),
            working_selection: None,
            working_query: String::new(),
            working_collapsed: Default::default(),
            before_filter: None,
            working_scroll: Default::default(),
            split_scroll: Default::default(),
            stash: Default::default(),
            task_active: false,
            graph_worktree: false,
            project_path: None,
            project_filter: String::new(),
            project_scroll: Default::default(),
            diff_path: None,
            diff_parent: None,
            expanded: false,
        }
    }
}
struct Bookmark {
    target: WorktreeTarget,
    view: ViewState,
    return_to: Option<ViewState>,
}

struct PendingTabFile {
    target: WorktreeTarget,
    oid: String,
    path: PathBuf,
    parent: Option<String>,
    expanded: bool,
}

impl PendingTabFile {
    fn take_ready(pending: &mut Option<Self>, workspace: &Workspace) -> Option<Self> {
        let file = pending.as_ref()?;
        if workspace.active_target() != Some(&file.target) {
            *pending = None;
            return None;
        }
        // Returning from a search keeps the located commit visible until the
        // original history arrives. A matching cached selection is usable now.
        if workspace.selected_commit.as_ref() != Some(&file.oid) {
            if !workspace.history_loading {
                *pending = None;
            }
            return None;
        }
        pending.take_if(|_| !workspace.changes_loading)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CloseScope {
    This,
    Others,
    All,
    Left,
    Right,
}

impl CloseScope {
    pub(super) fn includes(self, index: usize, anchor: usize) -> bool {
        match self {
            Self::This => index == anchor,
            Self::Others => index != anchor,
            Self::All => true,
            Self::Left => index < anchor,
            Self::Right => index > anchor,
        }
    }

    pub(super) fn menu(
        close_id: &'static str,
        close_label: &'static str,
    ) -> [(&'static str, &'static str, Self); 5] {
        [
            (close_id, close_label, Self::This),
            ("close-others", tr!(NAV_CLOSE_OTHERS), Self::Others),
            ("close-all", tr!(NAV_CLOSE_ALL), Self::All),
            ("close-left", tr!(NAV_CLOSE_LEFT), Self::Left),
            ("close-right", tr!(NAV_CLOSE_RIGHT), Self::Right),
        ]
    }
}

#[derive(Default)]
struct Rail {
    ids: Vec<WorktreeId>,
    preview: Option<WorktreeId>,
    positions: HashMap<WorktreeId, usize>,
    recency: Vec<WorktreeId>,
}
impl Rail {
    fn is_pinned(&self, id: WorktreeId) -> bool {
        self.preview != Some(id)
    }

    fn needs_close_confirmation(&self, id: WorktreeId, has_draft: bool) -> bool {
        self.is_pinned(id) || has_draft
    }

    fn close_ids(
        &self,
        anchor: WorktreeId,
        scope: CloseScope,
    ) -> impl Iterator<Item = WorktreeId> + '_ {
        let position = self.positions.get(&anchor).copied();
        self.ids
            .iter()
            .enumerate()
            .filter_map(move |(index, id)| scope.includes(index, position?).then_some(*id))
    }

    fn rebuild(&mut self) {
        self.positions = self
            .ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        self.recency.retain(|id| self.positions.contains_key(id));
        self.preview = self.preview.filter(|id| self.positions.contains_key(id));
    }
    fn open(&mut self, id: WorktreeId, keep: bool) -> Option<WorktreeId> {
        let mut old = None;
        if !self.positions.contains_key(&id) {
            if !keep
                && let Some(temp) = self.preview.take()
                && let Some(&n) = self.positions.get(&temp)
            {
                self.ids[n] = id;
                old = Some(temp);
            } else {
                self.ids.push(id)
            }
            if !keep {
                self.preview = Some(id);
            }
            self.rebuild();
        } else if keep && self.preview == Some(id) {
            self.preview = None
        }
        self.recency.retain(|v| v != &id);
        self.recency.push(id);
        old
    }
    fn remove(&mut self, ids: impl IntoIterator<Item = WorktreeId>) {
        for id in ids {
            self.positions.remove(&id);
        }
        self.ids.retain(|id| self.positions.contains_key(id));
        self.rebuild();
    }

    fn close_anchor(&self, id: WorktreeId, scope: CloseScope) -> Option<WorktreeId> {
        match scope {
            CloseScope::This => self.last_other(id),
            CloseScope::All => None,
            CloseScope::Others | CloseScope::Left | CloseScope::Right => Some(id),
        }
    }

    fn last_other(&self, id: WorktreeId) -> Option<WorktreeId> {
        self.recency
            .iter()
            .rev()
            .find(|&&v| v != id)
            .copied()
            .or_else(|| self.ids.iter().copied().find(|&v| v != id))
    }
}

#[derive(Clone, Copy)]
struct Slide {
    start: Instant,
    from: f32,
    to: f32,
    fade: bool,
}
impl Slide {
    fn sample(self, now: Instant) -> (f32, f32, f32, bool) {
        let t = (now.saturating_duration_since(self.start).as_secs_f32()
            / if self.fade { 0.12 } else { 0.18 })
        .min(1.);
        let u = 1. - (1. - t).powi(3);
        if self.fade {
            return (self.to, 0.72 + 0.28 * u, 0.25 + 0.75 * u, t < 1.);
        }
        let stretch = (self.to - self.from).abs().min(1.23) * 0.13;
        (
            self.from + (self.to - self.from) * u,
            1. + stretch * (u * std::f32::consts::PI).sin(),
            1.,
            t < 1.,
        )
    }
}

pub(super) struct RepoTabs {
    rail: Rail,
    views: BTreeMap<WorktreeId, Bookmark>,
    startup: Option<Vec<WorktreeId>>,
    scroll: f32,
    slide: Option<Slide>,
    room: f32,
    reveal: bool,
    pub focus: FocusHandle,
    pub reduce_motion: bool,
    pub system_reduce_motion: bool,
    pub prefer_column: bool,
    pending_file: Option<PendingTabFile>,
    pub drawer: bool,
    pub narrow: bool,
    last_catalog: u64,
}
impl RepoTabs {
    pub fn new(prefs: &AppPreferences, cx: &mut Context<DesktopView>) -> Self {
        Self {
            rail: Rail::default(),
            views: Default::default(),
            startup: Some(
                prefs
                    .open_tabs
                    .iter()
                    .copied()
                    .filter_map(WorktreeId::new)
                    .collect(),
            ),
            scroll: 0.,
            slide: None,
            room: 0.,
            reveal: true,
            focus: cx.focus_handle(),
            reduce_motion: prefs.reduce_motion,
            system_reduce_motion: false,
            prefer_column: prefs.show_branches_panel
                || !prefs.show_branches_drawer && prefs.prefer_branches_column.unwrap_or(false),
            pending_file: None,
            drawer: false,
            narrow: false,
            last_catalog: u64::MAX,
        }
    }
    pub fn ids(&self) -> &[WorktreeId] {
        &self.rail.ids
    }
    pub fn pinned(&self) -> Vec<i64> {
        self.startup
            .as_ref()
            .unwrap_or(&self.rail.ids)
            .iter()
            .filter(|&&id| self.rail.is_pinned(id))
            .map(|id| id.get())
            .collect()
    }
    pub fn contains(&self, id: WorktreeId) -> bool {
        self.rail.positions.contains_key(&id)
    }
    fn location(&self, id: WorktreeId) -> Option<&Bookmark> {
        self.views.get(&id)
    }
    fn remove(&mut self, tabs: &[WorktreeTarget]) {
        self.rail.remove(tabs.iter().map(|t| t.id));
        for tab in tabs {
            self.views.remove(&tab.id);
        }
        self.slide = None;
        self.reveal = true;
    }
    fn activate(&mut self, old: Option<WorktreeId>, id: WorktreeId, keep: bool) {
        self.reveal = true;
        let before = old.and_then(|v| self.rail.positions.get(&v)).copied();
        if let Some(expired) = self.rail.open(id, keep) {
            self.views.remove(&expired);
        }
        if old != Some(id) {
            let now = Instant::now();
            let to = self.rail.positions[&id] as f32;
            self.slide = before.map(|i| {
                let from = self.slide.map(|s| s.sample(now).0).unwrap_or(i as f32);
                Slide {
                    start: now,
                    from,
                    to,
                    fade: (from - to).abs() > 2.05 || (from - to).abs() < 0.01,
                }
            });
        }
    }
}
#[derive(Clone, Copy)]
struct Layout {
    width: f32,
    visible: f32,
    overflow: bool,
    offset: f32,
    max: f32,
}
impl Layout {
    fn new(available: f32, count: usize, offset: f32) -> Self {
        let overflow = count as f32 * 128. > available;
        let room = (available - if overflow { 104. } else { 0. }).max(1.);
        let width = (room / count.max(1) as f32).floor().clamp(128., 202.);
        let total = count as f32 * width;
        let max = (total - room).max(0.);
        Self {
            width,
            visible: room.min(total),
            overflow,
            offset: offset.clamp(0., max),
            max,
        }
    }
    fn reveal(self, idx: usize) -> f32 {
        let x = self.width * idx as f32;
        self.offset
            .max(x + self.width - self.visible)
            .min(x)
            .clamp(0., self.max)
    }
    fn range(self, count: usize) -> std::ops::Range<usize> {
        ((self.offset / self.width).floor() as usize).min(count)
            ..(((self.offset + self.visible) / self.width).ceil() as usize).min(count)
    }
}

impl DesktopView {
    pub(super) fn sync_catalog_tabs(&mut self) {
        if !self.workspace.ready {
            return;
        }
        if self.repo_tabs.last_catalog == self.workspace.catalog_version
            && self.repo_tabs.startup.is_none()
        {
            return;
        }
        self.repo_tabs.last_catalog = self.workspace.catalog_version;
        let rail = &mut self.repo_tabs.rail;
        if let Some(saved) = self.repo_tabs.startup.take() {
            rail.ids = saved
                .into_iter()
                .filter(|id| self.workspace.repo(*id).is_some())
                .collect();
            rail.rebuild();
            rail.recency = self
                .recent_repos
                .iter()
                .rev()
                .copied()
                .filter_map(WorktreeId::new)
                .filter(|id| rail.positions.contains_key(id))
                .collect();
        }
        let before = rail.ids.len();
        rail.ids.retain(|id| self.workspace.repo(*id).is_some());
        if before != rail.ids.len() {
            rail.rebuild();
            self.repo_tabs.slide = None;
        }
        self.repo_tabs.views.retain(|id, b| {
            self.workspace
                .repo(*id)
                .is_some_and(|r| r.target == b.target)
        });
        if let Some(id) = self.workspace.selected
            && !rail.positions.contains_key(&id)
            && let Some(expired) = rail.open(id, false)
        {
            self.repo_tabs.views.remove(&expired);
        }
    }
    pub(super) fn retain_active_tab(&mut self) {
        if let Some(id) = self.workspace.selected
            && self.repo_tabs.rail.preview == Some(id)
        {
            self.repo_tabs.rail.preview = None;
            self.save_preferences();
        }
    }
    fn capture_tab(&self, cx: &App) -> ViewState {
        ViewState {
            panel: self.workspace.panel,
            filter: self.workspace.branch_filter.clone(),
            selected: self.workspace.selected_commit.clone(),
            limit: self.workspace.history_limit,
            query: self.search.read(cx).text().to_owned(),
            files_query: self.files_search.read(cx).text().to_owned(),
            other_history: self.other_history.clone(),
            file_options: self.file_options,
            branches: self.branches_ui.search.read(cx).text().to_owned(),
            collapsed: self.branches_ui.collapsed.clone(),
            branch_key: self.branches_ui.selected_key.clone(),
            only_favorites: self.branches_only_favorites,
            log_scroll: self.log_scroll.clone(),
            branch_scroll: self.branches_ui.scroll.clone(),
            working_filter: self.daily_ui.filter.clone(),
            working_selection: self.workspace.daily.selection.clone(),
            working_query: self.working_filter.read(cx).text().to_owned(),
            working_collapsed: self.daily_ui.collapsed.clone(),
            before_filter: self.daily_ui.before_filter.clone(),
            working_scroll: self.daily_ui.files_scroll.clone(),
            split_scroll: self.daily_ui.split_files_scroll.clone(),
            stash: self.stash_sub_tab,
            task_active: self.task_workspace_active,
            graph_worktree: self.graph_worktree,
            project_path: self.workspace.active_project_file.clone(),
            project_filter: self.file_viewer_ui.tree_filter.read(cx).text().to_owned(),
            project_scroll: self.project_scroll.clone(),
            diff_path: self.workspace.selected_file.clone(),
            diff_parent: self.workspace.selected_file_parent.clone(),
            expanded: self.commit_diff_expanded,
        }
    }
    fn restore_tab_ui(&mut self, view: ViewState, cx: &mut Context<Self>) {
        self.task_workspace_active = view.task_active;
        self.graph_worktree = view.graph_worktree;
        self.stash_sub_tab = view.stash;
        self.compact_history_details = false;
        self.search
            .update(cx, |s, cx| s.restore_text(view.query, cx));
        self.files_search
            .update(cx, |s, cx| s.restore_text(view.files_query, cx));
        self.other_history = view.other_history;
        self.file_options = view.file_options;
        self.branches_ui
            .search
            .update(cx, |s, cx| s.restore_text(view.branches, cx));
        if self.branches_ui.collapsed != view.collapsed {
            self.branches_ui.collapsed = view.collapsed;
            self.branches_ui.collapsed_version = self.branches_ui.collapsed_version.wrapping_add(1);
        }
        self.branches_ui.selected_key = view.branch_key;
        self.branches_only_favorites = view.only_favorites;
        self.log_scroll = view.log_scroll;
        self.branches_ui.scroll = view.branch_scroll;
        self.working_filter
            .update(cx, |f, cx| f.restore_text(view.working_query, cx));
        self.daily_ui.filter = view.working_filter;
        self.daily_ui.collapsed = view.working_collapsed;
        self.daily_ui.before_filter = view.before_filter;
        self.daily_ui.files_scroll = view.working_scroll;
        self.daily_ui.split_files_scroll = view.split_scroll;
        self.reset_working_tree_cache();
        // A tab can outlive the bounded preview cache. The pending read validates
        // the side and path against the new snapshot before opening a diff.
        if self.workspace.panel == Panel::Commit
            && self.workspace.daily.changes_loading
            && self.workspace.daily.selection != view.working_selection
        {
            self.workspace
                .dispatch(Action::Daily(DailyAction::CloseChange));
            self.workspace.daily.selection = view.working_selection;
        }
        self.project_scroll = view.project_scroll;
        self.file_viewer_ui
            .tree_filter
            .update(cx, |f, cx| f.restore_text(view.project_filter, cx));
        self.sync_file_search(cx);
        if let Some(path) = view.project_path {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                self.workspace
                    .dispatch(Action::ExpandProjectDir(parent.into()));
            }
            self.workspace
                .dispatch(Action::ActivateProjectFile(Some(path)));
            self.sync_file_viewer(None, cx);
        }
        self.repo_tabs.pending_file = match (
            self.workspace.active_target().cloned(),
            view.selected,
            view.diff_path,
        ) {
            (Some(target), Some(oid), Some(path)) => Some(PendingTabFile {
                target,
                oid,
                path,
                parent: view.diff_parent,
                expanded: view.expanded,
            }),
            _ => None,
        };
        self.restore_tab_file();
        self.sync_history_view(cx);
    }
    pub(super) fn restore_tab_file(&mut self) {
        let Some(file) =
            PendingTabFile::take_ready(&mut self.repo_tabs.pending_file, &self.workspace)
        else {
            return;
        };
        self.workspace.dispatch(match file.parent {
            Some(parent_oid) => Action::SelectParentFile {
                parent_oid,
                path: file.path,
            },
            None => Action::SelectFile(file.path),
        });
        self.commit_diff_expanded = file.expanded && self.workspace.selected_file.is_some();
    }
    pub(super) fn open_repo_panel(
        &mut self,
        id: WorktreeId,
        group: Option<GroupId>,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.workspace.repo(id).map(|r| r.target.clone()) {
            self.guard_tab_switch(
                Switch {
                    target: Some(target),
                    group: Some(group),
                    keep: false,
                    closing: Arc::default(),
                    locate: None,
                    panel: Some(panel),
                    sync: None,
                },
                window,
                cx,
            );
        }
    }
    pub(super) fn request_tab(
        &mut self,
        id: WorktreeId,
        group: Option<Option<GroupId>>,
        keep: bool,
        locate: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.workspace.repo(id).map(|r| r.target.clone()) else {
            return;
        };
        let request = Switch {
            target: Some(target),
            group,
            keep,
            locate,
            panel: None,
            sync: None,
            closing: Arc::default(),
        };
        self.guard_tab_switch(request, window, cx);
    }
    pub(super) fn request_repo_sync(
        &mut self,
        target: WorktreeTarget,
        group: Option<GroupId>,
        sync: RepoSyncRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.guard_tab_switch(
            Switch {
                target: Some(target),
                group: Some(group),
                keep: false,
                closing: Arc::default(),
                locate: None,
                panel: None,
                sync: Some(sync),
            },
            window,
            cx,
        );
    }

    fn guard_tab_switch(&mut self, request: Switch, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.active_target() != request.target.as_ref()
            && self.file_viewer_ui.has_dirty_editors(cx)
        {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::SwitchRepo(request)),
                window,
                cx,
            );
            return;
        }
        self.apply_tab_switch(request, window, cx);
    }
    pub(super) fn close_repo_tab(
        &mut self,
        id: WorktreeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_close_tabs(id, CloseScope::This, window, cx);
    }

    fn request_close_tabs(
        &mut self,
        id: WorktreeId,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rail = &self.repo_tabs.rail;
        let Some(tabs): Option<Arc<[_]>> = rail
            .close_ids(id, scope)
            .map(|tab| self.workspace.repo(tab).map(|r| r.target.clone()))
            .collect()
        else {
            return;
        };
        if tabs.is_empty() {
            return;
        }
        let anchor = rail.close_anchor(id, scope);
        if tabs
            .iter()
            .any(|t| rail.needs_close_confirmation(t.id, self.has_repo_draft(t, cx)))
        {
            self.open_confirmation(Dialog::CloseRepoTabs { tabs, anchor }, window, cx);
        } else {
            self.confirm_close_tabs(tabs, anchor, window, cx);
        }
    }

    pub(super) fn confirm_close_tabs(
        &mut self,
        tabs: Arc<[WorktreeTarget]>,
        anchor: Option<WorktreeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if anchor.is_some_and(|id| !self.repo_tabs.contains(id))
            || tabs.iter().any(|t| {
                !self.repo_tabs.contains(t.id)
                    || self.workspace.repo(t.id).is_none_or(|r| r.target != *t)
            })
        {
            self.notice = Some(tr!(CROSS_STALE).into());
            cx.notify();
            return;
        }
        if !self
            .workspace
            .selected
            .is_some_and(|id| tabs.iter().any(|t| t.id == id))
        {
            self.repo_tabs.remove(&tabs);
            self.save_preferences();
            cx.notify();
            return;
        }
        let next = anchor
            .and_then(|v| self.workspace.repo(v))
            .map(|r| r.target.clone());
        // Keep the entire batch intact until the editor's unsaved-changes guard succeeds.
        self.guard_tab_switch(
            Switch {
                target: next,
                group: None,
                closing: tabs,
                keep: false,
                locate: None,
                panel: None,
                sync: None,
            },
            window,
            cx,
        );
    }
    pub(super) fn apply_tab_switch(
        &mut self,
        request: Switch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Switch {
            target,
            group,
            keep,
            closing,
            locate,
            panel,
            sync,
        } = request;
        if target
            .iter()
            .chain(closing.iter())
            .any(|t| self.workspace.repo(t.id).is_none_or(|r| r.target != *t))
            || sync.as_ref().is_some_and(|s| {
                target
                    .as_ref()
                    .and_then(|t| self.workspace.repo(t.id))
                    .is_none_or(|repo| !s.matches(repo))
            })
        {
            self.notice = Some(tr!(CROSS_STALE).into());
            cx.notify();
            return;
        }
        let old = self.workspace.selected;
        if !closing.is_empty() && !closing.iter().any(|t| old == Some(t.id)) {
            return;
        }
        self.repo_tabs.pending_file = None;
        let id = target.as_ref().map(|t| t.id);
        let same = id == old
            && (self.workspace.active_linked.is_none() || (locate.is_none() && sync.is_none()));
        let returning = locate.is_some();
        if self.workspace.active_linked.is_none()
            && let Some(previous) = old
            && let Some(repo) = self.workspace.repo(previous)
        {
            let bookmark = Bookmark {
                target: repo.target.clone(),
                view: self.capture_tab(cx),
                return_to: self
                    .repo_tabs
                    .views
                    .remove(&previous)
                    .and_then(|b| b.return_to),
            };
            self.repo_tabs.views.insert(previous, bookmark);
        }
        if !closing.is_empty() {
            self.repo_tabs.remove(&closing);
        }
        if let Some(id) = id {
            self.repo_tabs.activate(
                old,
                id,
                keep || self.has_repo_draft(target.as_ref().unwrap(), cx),
            );
        }
        self.repo_tabs.drawer = false;
        if group.is_some() || !same {
            self.preferred_group = group;
        }
        if !same || returning {
            let mut state = id
                .and_then(|id| self.repo_tabs.location(id))
                .map(|b| b.view.clone())
                .unwrap_or_default();
            if let (Some(oid), Some(t)) = (locate, target.as_ref()) {
                let previous = state.clone();
                let slot = self
                    .repo_tabs
                    .views
                    .entry(t.id)
                    .or_insert_with(|| Bookmark {
                        target: t.clone(),
                        view: previous.clone(),
                        return_to: None,
                    });
                slot.return_to.get_or_insert(previous);
                state = ViewState {
                    filter: Some(oid.clone()),
                    selected: Some(oid),
                    ..Default::default()
                };
            }
            self.reset_tab_transients(!same, window, cx);
            if same {
                self.workspace.navigate_history(
                    state.filter.clone(),
                    state.selected.clone(),
                    state.limit,
                );
            } else {
                self.workspace.activate_tab_with_auto_fetch(
                    target.as_ref(),
                    state.panel,
                    state.filter.clone(),
                    state.selected.clone(),
                    state.limit,
                    // Give the requested Pull or Push preview precedence over auto-fetch.
                    sync.is_none(),
                );
            }
            self.stash_sub_tab = state.stash;
            self.task_workspace_active = state.task_active;
            self.graph_worktree = state.graph_worktree;
            self.sync_after_dispatch(cx);
            self.restore_tab_ui(state, cx);
        }
        if let Some(panel) = panel {
            self.show_repo_view(panel, cx);
        }
        if let Some(id) = id {
            self.remember_repo_switch(old, id);
        } else {
            self.save_preferences();
        }
        self.focus.focus(window, cx);
        self.refresh_app_menus(cx);
        if let Some(sync) = sync
            && self.active_worktree() == target.as_ref()
        {
            if self.daily_can_write() {
                self.prepare_remote_for_branch(
                    sync.direction.operation(),
                    Some(sync.branch_ref),
                    window,
                    cx,
                );
            } else {
                self.notice = Some(tr!(WORKFLOW_UNAVAILABLE).into());
            }
        }
        cx.notify();
    }
    fn reset_tab_transients(&mut self, clear: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_hovered_hint(None, cx);
        self.commit_diff_expanded = false;
        self.fullscreen_diff = None;
        self.fullscreen_restore_full_context = None;
        self.fullscreen_pending_line = None;
        self.pending_open_new_branch = false;
        self.pending_open_stash_save = false;
        self.custom_tabs.active_id = None;
        if clear {
            self.custom_tabs.clear();
            self.file_viewer_ui
                .tree_filter
                .update(cx, |s, cx| s.clear(window, cx));
            self.file_viewer_ui
                .find_input
                .update(cx, |s, cx| s.clear(window, cx));
        } else {
            self.workspace.dispatch(Action::ActivateProjectFile(None));
        }
    }
    pub(super) fn can_restore_location(&self) -> bool {
        self.workspace.active_target().is_some_and(|t| {
            self.repo_tabs
                .location(t.id)
                .is_some_and(|b| b.target == *t && b.return_to.is_some())
        })
    }
    pub(super) fn restore_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_restore_location() {
            return;
        }
        let Some(state) = self
            .workspace
            .selected
            .and_then(|id| self.repo_tabs.views.get_mut(&id))
            .and_then(|b| b.return_to.take())
        else {
            return;
        };
        self.workspace
            .navigate_history(state.filter.clone(), state.selected.clone(), state.limit);
        self.stash_sub_tab = state.stash;
        // navigate_history already installed the bookmarked scope.
        self.reset_panel_state(state.panel, cx);
        self.workspace.dispatch(Action::ShowPanel(state.panel));
        self.sync_after_dispatch(cx);
        self.restore_tab_ui(state, cx);
        // The focused return button disappears with the location banner.
        self.focus.focus(window, cx);
        cx.notify();
    }
}

// The tab strip has no per-tab timers. Width and scroll live in logical pixels,
// so scale changes don't change the meaning of a tab index.
impl RepoTabs {
    pub fn geometry_changed(&mut self) {
        self.slide = None;
        self.reveal = true;
    }
}
impl DesktopView {
    pub(super) fn repo_tab_strip(&mut self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let collapsed = !self.sidebar_visible || self.repo_tabs.narrow;
        let room = f32::from(width) / scale - if collapsed { 92. } else { 56. };
        let tabs = &mut self.repo_tabs;
        let mut layout = Layout::new(room, tabs.rail.ids.len(), tabs.scroll);
        let selected = self
            .workspace
            .selected
            .and_then(|id| tabs.rail.positions.get(&id).copied());
        if tabs.room != room {
            tabs.geometry_changed();
            tabs.room = room;
        }
        if tabs.reveal
            && let Some(index) = selected
        {
            let previous = layout.offset;
            layout.offset = layout.reveal(index);
            if (previous - layout.offset).abs() >= layout.visible {
                tabs.slide = None
            }
            tabs.reveal = false;
        }
        tabs.scroll = layout.offset;
        let motion = tabs.slide.filter(|s| {
            s.sample(Instant::now()).3
                && !tabs.reduce_motion
                && !tabs.system_reduce_motion
                && !cx.reduce_motion()
        });
        let focus = tabs.focus.clone();
        let t = theme();
        let mut track = div()
            .id("repository-tabs")
            .role(Role::TabList)
            .aria_label(tr!(NAV_TABS))
            .track_focus(&focus)
            .key_context("ContextMenuTarget")
            .on_menu_key(cx.listener(move |view, anchor, window, cx| {
                if let Some(id) = view.workspace.selected
                    && let Some(&index) = view.repo_tabs.rail.positions.get(&id)
                {
                    let x = (index as f32 * layout.width - layout.offset).clamp(0., layout.visible);
                    view.open_menu(
                        MenuKind::RepoTab(id),
                        *anchor + point(px(x * scale), px(0.)),
                        window,
                        cx,
                    );
                }
            }))
            .w(px(layout.visible * scale))
            .h_full()
            .relative()
            .overflow_hidden()
            .flex_shrink_0()
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, _, cx| {
                if layout.overflow {
                    let delta = event.delta.pixel_delta(px(30.));
                    let d = if delta.x.abs() > delta.y.abs() {
                        delta.x
                    } else {
                        delta.y
                    };
                    view.repo_tabs.scroll =
                        (view.repo_tabs.scroll - f32::from(d) / scale).clamp(0., layout.max);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let Some(id) = view.workspace.selected else {
                    return;
                };
                let rail = &view.repo_tabs.rail;
                let Some(&pos) = rail.positions.get(&id) else {
                    return;
                };
                let idx = match event.keystroke.key.as_str() {
                    "left" => pos.checked_sub(1).unwrap_or(rail.ids.len() - 1),
                    "right" => (pos + 1) % rail.ids.len(),
                    "home" => 0,
                    "end" => rail.ids.len() - 1,
                    _ => return,
                };
                let id = rail.ids[idx];
                view.select_repo(id, None, window, cx);
                if view.overlay.is_none() {
                    view.repo_tabs.focus.focus(window, cx);
                }
                cx.stop_propagation();
            }));
        for idx in layout.range(self.repo_tabs.ids().len()) {
            let id = self.repo_tabs.ids()[idx];
            let Some(repo) = self.workspace.repo(id) else {
                continue;
            };
            let active = Some(idx) == selected;
            let pinned = self.repo_tabs.rail.is_pinned(id);
            let tab_state = if pinned {
                tr!(NAV_PINNED_TIP)
            } else {
                tr!(NAV_PREVIEW_TIP)
            };
            let marker = repo_marker(repo);
            let tab_state = if marker == RepoMarker::Conflict {
                format!("{tab_state}{}", tr!(SIDEBAR_UNRESOLVED_CONFLICTS))
            } else {
                tab_state.to_owned()
            };
            let draft = self.has_repo_draft(&repo.target, cx);
            let name = repo.name.clone();
            let tip = format!(
                "{}\n{} · {}\n{}{}",
                githalo::platform::display_path(&repo.target.root).display(),
                name,
                repo.branch,
                tab_state,
                if draft {
                    format!("\n{}", tr!(NAV_DRAFT))
                } else {
                    String::new()
                }
            );
            let color = if active { t.text } else { t.muted };
            let bg = linear_gradient(
                180.,
                linear_color_stop(rgb(t.panel), 0.),
                linear_color_stop(rgb(t.active), 1.),
            );
            track = track.child(
                div()
                    .absolute()
                    .left(px((idx as f32 * layout.width - layout.offset) * scale))
                    .bottom_0()
                    .w(px(layout.width * scale))
                    .h(rems(2.19))
                    .flex()
                    .items_center()
                    .rounded_t(px(6.))
                    .id(("repo-tab", id.get() as usize))
                    .role(Role::Tab)
                    .aria_label(name.clone())
                    .aria_description(tab_state)
                    .aria_selected(active)
                    .tab_index(0)
                    .pl(px(if layout.width < 175. { 6. } else { 11. }))
                    .pr(px(4.))
                    .gap(px(5.))
                    .text_color(rgb(color))
                    .when(active, |b| b.bg(bg).font_weight(FontWeight::SEMIBOLD))
                    .selectable_button_feedback(active)
                    .tooltip(tooltip(tip))
                    .focus_visible(|s| s.border_1().border_color(rgb(theme().brand)))
                    .when(layout.width >= 175., |row| {
                        row.child(repository_icon(
                            Icon::RepoBook,
                            if active { t.brand } else { t.muted },
                            marker,
                        ))
                    })
                    .child(elide(name).flex_1().when(!pinned, |l| l.italic()))
                    .when(draft, |row| {
                        row.child(
                            div()
                                .size(px(6.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(t.link)),
                        )
                    })
                    .when(pinned, |row| {
                        row.child(icon(Icon::Lock, if active { t.brand } else { t.muted }))
                    })
                    .map(|tab| {
                        closable_tab(
                            tab,
                            icon_button(
                                ("close-repo-tab", id.get() as usize),
                                Icon::Close,
                                tr!(NAV_CLOSE),
                            )
                            .size(rems(1.25)),
                            cx,
                            move |view, window, cx| view.close_repo_tab(id, window, cx),
                        )
                    })
                    .on_click(
                        cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                            view.request_tab(id, None, event.click_count() >= 2, None, window, cx);
                            if view.overlay.is_none() {
                                view.repo_tabs.focus.focus(window, cx);
                            }
                        }),
                    )
                    .on_menu_key(cx.listener(move |view, anchor, window, cx| {
                        view.open_menu(MenuKind::RepoTab(id), *anchor, window, cx);
                    }))
                    .on_aux_click(cx.listener(
                        move |view, event: &gpui::ClickEvent, window, cx| {
                            if event.is_right_click() {
                                view.open_menu(MenuKind::RepoTab(id), event.position(), window, cx)
                            }
                        },
                    )),
            );
        }
        if let Some(index) = selected {
            let brand = t.brand;
            track = track.child(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let (at, stretch, opacity, running) = motion
                            .map(|m| m.sample(Instant::now()))
                            .unwrap_or((index as f32, 1., 1., false));
                        let mid = (at + 0.5) * layout.width - layout.offset;
                        let half = layout.width * 0.5 * stretch;
                        // Two mirrored gradients keep the ends transparent without raster assets.
                        for (h, a) in [(7., 0.075), (4., 0.1), (2., 1.)] {
                            let bright = rgba((brand << 8) | ((255. * opacity * a) as u32));
                            let clear = rgba(brand << 8);
                            for (start, angle) in [(mid - half, 90.), (mid, 270.)] {
                                let bounds = Bounds::new(
                                    point(b.left() + px(start * scale), b.bottom() - px(h * scale)),
                                    size(px(half * scale), px(h * scale)),
                                );
                                window.paint_quad(fill(
                                    bounds,
                                    linear_gradient(
                                        angle,
                                        linear_color_stop(clear, 0.),
                                        linear_color_stop(bright, 0.88),
                                    ),
                                ));
                            }
                        }
                        if running {
                            window.request_animation_frame()
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        let arrow = |right: bool, cx: &mut Context<Self>| {
            icon_button(
                if right { "repo-next" } else { "repo-prev" },
                if right {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronLeft
                },
                if right {
                    tr!(NAV_NEXT)
                } else {
                    tr!(NAV_PREVIOUS)
                },
            )
            .size(rems(1.45))
            .on_click(cx.listener(move |view, _, _, cx| {
                let shift = (layout.visible - layout.width).max(layout.width);
                view.repo_tabs.scroll =
                    (layout.offset + if right { shift } else { -shift }).clamp(0., layout.max);
                cx.notify()
            }))
        };
        let add_bounds = Rc::new(Cell::new(None));
        let add_anchor = Rc::clone(&add_bounds);
        div()
            .flex()
            .items_center()
            .h(rems(2.44))
            .flex_shrink_0()
            .overflow_hidden()
            .px(px(5.))
            .bg(rgb(t.chrome))
            .border_b_1()
            .border_color(rgb(t.border))
            .when(collapsed, |b| {
                b.child(
                    icon_button("repo-show-board", Icon::PanelLeft, tr!(NAV_SIDE))
                        .on_click(cx.listener(|v, _, _, cx| v.toggle_library(cx))),
                )
            })
            .when(layout.overflow, |b| b.child(arrow(false, cx)))
            .child(track)
            .when(layout.overflow, |b| b.child(arrow(true, cx)))
            .child(
                div()
                    .ml(px(6.))
                    .flex_shrink_0()
                    .on_children_prepainted(move |children, _, _| {
                        add_bounds.set(children.first().copied());
                    })
                    .child(
                        icon_button("repo-new-tab", Icon::Add, tr!(NAV_OPEN))
                            .bg(rgb(t.card))
                            .rounded_full()
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.open_toolbar_picker_at(
                                    PickerKind::Repositories,
                                    add_anchor.get(),
                                    w,
                                    cx,
                                )
                            })),
                    ),
            )
            .when(layout.overflow, |bar| {
                bar.child(
                    div()
                        .id("repo-visible-tabs")
                        .flex()
                        .items_center()
                        .ml(px(5.))
                        .gap(px(2.))
                        .text_color(rgb(t.muted))
                        .text_size(rems(0.72))
                        .child(self.repo_tabs.ids().len().to_string())
                        .child(icon(Icon::ChevronDown, t.muted))
                        .tooltip(tooltip(tr!(NAV_TABS).into()))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.open_toolbar_picker(PickerKind::OpenTabs, w, cx)
                        })),
                )
            })
    }

    pub(super) fn repo_tab_menu(&self, id: WorktreeId, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(repo) = self.workspace.repo(id) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if self.repo_tabs.rail.preview == Some(id) {
            items.push(overlay::menu_item(
                "keep-repo",
                tr!(NAV_KEEP),
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.repo_tabs.rail.preview == Some(id) {
                        v.repo_tabs.rail.preview = None;
                        v.save_preferences();
                        cx.notify()
                    }
                },
            ));
        }
        let path = githalo::platform::path_text(&repo.target.root);
        items.push(overlay::menu_item(
            "copy-repo-tab-path",
            tr!(COMMON_COPY_REPOSITORY_PATH),
            None,
            cx,
            move |v, _, w, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
                v.close_overlay(w, cx);
            },
        ));
        items.push(overlay::menu_rule());
        for (key, label, scope) in CloseScope::menu("close-repo", tr!(NAV_CLOSE)) {
            let hint = commands::close_repository_hint(
                self.workflow_keys
                    && scope == CloseScope::This
                    && self.workspace.selected == Some(id),
            );
            if self.repo_tabs.rail.close_ids(id, scope).next().is_none() {
                items.push(commands::disabled_item(key, label.into(), hint, false));
            } else {
                items.push(super::branches::menu_item_shortcut(
                    key,
                    label,
                    hint,
                    cx,
                    move |v, _, w, cx| {
                        v.close_overlay(w, cx);
                        v.request_close_tabs(id, scope, w, cx);
                    },
                ));
            }
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: i64) -> WorktreeId {
        WorktreeId::new(n).unwrap()
    }

    #[test]
    fn returning_from_search_restores_the_file_once_the_original_commit_is_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (mut workspace, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        let target = WorktreeTarget {
            id: id(1),
            root: dir.path().to_owned(),
            path_revision: 1,
        };
        workspace.selected = Some(target.id);
        workspace
            .repos
            .push(githalo::workspace::RepoRow::test_stub(target.clone()));
        let bookmark = || {
            Some(PendingTabFile {
                target: target.clone(),
                oid: "original".into(),
                path: "image.png".into(),
                parent: Some("parent".into()),
                expanded: true,
            })
        };
        let mut pending = bookmark();
        workspace.selected_commit = Some("located".into());
        workspace.history_loading = true;
        assert!(PendingTabFile::take_ready(&mut pending, &workspace).is_none());
        workspace.selected_commit = Some("original".into());
        workspace.history_loading = false;
        workspace.changes_loading = true;
        assert!(PendingTabFile::take_ready(&mut pending, &workspace).is_none());
        workspace.changes_loading = false;
        let file = PendingTabFile::take_ready(&mut pending, &workspace).unwrap();
        assert_eq!(file.path, PathBuf::from("image.png"));
        assert_eq!(file.parent.as_deref(), Some("parent"));
        assert!(file.expanded && pending.is_none());

        // Warm tab switches need not wait for the background history refresh.
        workspace.history_loading = true;
        assert!(PendingTabFile::take_ready(&mut bookmark(), &workspace).is_some());
        // Never replay an old bookmark after a path change or a different selection.
        let mut stale = bookmark();
        workspace.repos[0].target.path_revision += 1;
        assert!(PendingTabFile::take_ready(&mut stale, &workspace).is_none());
        assert!(stale.is_none());
        workspace.repos[0].target = target.clone();
        workspace.history_loading = false;
        workspace.selected_commit = Some("other".into());
        let mut superseded = bookmark();
        assert!(PendingTabFile::take_ready(&mut superseded, &workspace).is_none());
        assert!(superseded.is_none());
    }

    #[test]
    fn tab_close_scopes_follow_the_clicked_tab_and_ignore_missing_targets() {
        let mut rail = Rail::default();
        for n in [5, 2, 4, 1, 3] {
            rail.open(id(n), n != 1);
        }
        let close = |n, scope| rail.close_ids(id(n), scope).collect::<Vec<_>>();
        assert_eq!(close(4, CloseScope::This), [id(4)]);
        assert_eq!(close(4, CloseScope::Others), [id(5), id(2), id(1), id(3)]);
        assert_eq!(close(4, CloseScope::All), rail.ids);
        assert!(close(9, CloseScope::All).is_empty());
        assert_eq!(close(4, CloseScope::Left), [id(5), id(2)]);
        assert_eq!(close(4, CloseScope::Right), [id(1), id(3)]);
        assert!(close(5, CloseScope::Left).is_empty());
        assert!(close(3, CloseScope::Right).is_empty());
        assert!(close(9, CloseScope::Others).is_empty());
        // Opening and canceling a menu leaves both order and preview unchanged.
        assert_eq!(rail.ids, [id(5), id(2), id(4), id(1), id(3)]);
        assert_eq!(rail.preview, Some(id(1)));
    }

    #[test]
    fn close_all_includes_the_clicked_tab_and_never_reopens_a_recent_tab() {
        for count in [1, 3] {
            let mut rail = Rail::default();
            for n in 1..=count {
                rail.open(id(n), n != count);
            }
            assert_eq!(rail.close_anchor(id(1), CloseScope::All), None);
            let tabs: Vec<_> = rail.close_ids(id(1), CloseScope::All).collect();
            assert_eq!(tabs.len(), count as usize);
            assert_eq!(
                tabs.iter()
                    .any(|&t| rail.needs_close_confirmation(t, false)),
                count > 1
            );
            rail.remove(tabs);
            assert!(rail.ids.is_empty() && rail.positions.is_empty() && rail.recency.is_empty());
            assert_eq!(rail.preview, None);
        }
    }

    #[test]
    fn both_tab_menus_offer_close_all_even_for_a_single_document() {
        for (key, title) in [
            ("close-file", tr!(LOG_CLOSE_FILE_TAB)),
            ("close-repo", tr!(NAV_CLOSE)),
        ] {
            let menu = CloseScope::menu(key, title);
            let mut all = menu
                .iter()
                .filter(|(_, _, scope)| *scope == CloseScope::All);
            let (_, label, scope) = all.next().unwrap();
            assert_eq!(*label, "Close all tabs");
            assert!(scope.includes(0, 0));
            assert!(all.next().is_none());
        }
    }

    #[test]
    fn batch_close_keeps_the_anchor_and_rebuilds_tab_navigation() {
        let mut rail = Rail::default();
        for n in 1..=4 {
            rail.open(id(n), n != 2);
        }
        let right = rail.close_ids(id(2), CloseScope::Right).collect::<Vec<_>>();
        rail.remove(right);
        assert_eq!(rail.ids, [id(1), id(2)]);
        assert_eq!(rail.last_other(id(2)), Some(id(1)));
        assert_eq!(rail.preview, Some(id(2)));

        let others = rail
            .close_ids(id(1), CloseScope::Others)
            .collect::<Vec<_>>();
        rail.remove(others);
        assert_eq!(rail.ids, [id(1)]);
        assert_eq!(rail.last_other(id(1)), None);
        assert_eq!(rail.preview, None);
        assert!(rail.close_ids(id(1), CloseScope::Others).next().is_none());
    }

    #[test]
    fn closing_a_pinned_tab_or_a_tab_with_a_draft_requires_confirmation() {
        let mut rail = Rail::default();
        rail.open(id(1), true);
        rail.open(id(2), false);
        assert!(rail.needs_close_confirmation(id(1), false));
        assert!(rail.needs_close_confirmation(id(1), true));
        assert!(!rail.needs_close_confirmation(id(2), false));
        assert!(rail.needs_close_confirmation(id(2), true));

        rail.open(id(2), true);
        assert!(rail.needs_close_confirmation(id(2), false));
        assert_eq!(rail.ids, [id(1), id(2)]);
    }

    #[test]
    fn preview_is_unique_and_permanent_tabs_never_demote() {
        let mut r = Rail::default();
        r.open(id(1), true);
        r.open(id(2), false);
        assert_eq!(r.open(id(3), false), Some(id(2)));
        r.open(id(1), false);
        assert_eq!(r.preview, Some(id(3)));
        assert!(r.is_pinned(id(1)));
        assert!(!r.is_pinned(id(3)));
        r.open(id(3), true);
        assert!(r.is_pinned(id(3)));
        r.open(id(4), false);
        assert!(r.is_pinned(id(3)));
        assert!(!r.is_pinned(id(4)));
        r.open(id(1), false);
        assert_eq!(r.last_other(id(1)), Some(id(4)));
        r.remove([id(4)]);
        assert_eq!(r.preview, None);
        assert_eq!(r.ids, vec![id(1), id(3)]);
    }
    #[test]
    fn rail_clamps_and_reveals_without_rendering_hidden_rows() {
        assert_eq!(Layout::new(1050., 8, 0.).width, 131.);
        for n in [1, 3, 8, 24, 100, 10_000] {
            let mut layout = Layout::new(711., n, 0.);
            layout.offset = layout.reveal(n - 1);
            assert!(layout.range(n).contains(&(n - 1)));
            assert!(layout.range(n).len() <= 7);
            assert_eq!(layout.reveal(0), 0.);
        }
    }
    #[test]
    fn motion_has_finite_endpoint() {
        let start = Instant::now();
        let slide = Slide {
            start,
            from: 1.,
            to: 2.,
            fade: false,
        };
        let mid = slide.sample(start + Duration::from_millis(60));
        assert!(mid.0 > 1. && mid.0 < 2. && mid.1 > 1. && mid.3);
        assert_eq!(slide.sample(start + Duration::from_millis(190)).0, 2.);
        assert!(!slide.sample(start + Duration::from_millis(190)).3);
    }
}
